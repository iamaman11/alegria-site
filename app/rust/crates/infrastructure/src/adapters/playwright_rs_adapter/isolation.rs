//! Linux native Chromium admission: exact enforcing process identity plus
//! positive/negative kernel socket probes under the same installed profile.
//! Trust root-managed installation and policy; never trust a caller flag.
use super::{decode_cdp_reply, Failure};
use playwright_rs::Browser;
use serde::Deserialize;
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProcessList {
    process_info: Vec<ProcessIdentity>,
}

#[derive(Deserialize)]
struct ProcessIdentity {
    #[serde(rename = "type")]
    kind: String,
    id: u32,
}

fn profile_matches(label: &str, executable: &str) -> bool {
    let Some(stack) = label.trim().strip_suffix(" (enforce)") else {
        return false;
    };
    let mut matched = false;
    for component in stack.split("//&") {
        if component == executable && !matched {
            matched = true;
        } else if component != "unconfined" {
            return false;
        }
    }
    matched
}

fn protected_executable(path: &Path) -> bool {
    if !path.is_absolute()
        || !matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("chrome" | "chrome-headless-shell")
        )
    {
        #[cfg(test)]
        eprintln!("CI_BROWSER_IDENTITY_REJECTED stage=executable_name");
        return false;
    }
    protected_path(path)
}

fn protected_path(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    for component in path.ancestors() {
        let metadata = match std::fs::symlink_metadata(component) {
            Ok(metadata) => metadata,
            Err(error) => {
                tracing::warn!(kind = ?error.kind(), errno = ?error.raw_os_error(), "kernel path metadata unavailable");
                #[cfg(test)]
                eprintln!(
                    "CI_BROWSER_IDENTITY_REJECTED stage=path_metadata path={} kind={:?} errno={:?}",
                    component.display(),
                    error.kind(),
                    error.raw_os_error()
                );
                return false;
            }
        };
        if metadata.uid() != 0 || metadata.mode() & 0o022 != 0 || metadata.file_type().is_symlink()
        {
            #[cfg(test)]
            eprintln!(
                "CI_BROWSER_IDENTITY_REJECTED stage=path_permissions path={} uid={} mode={:o} symlink={}",
                component.display(),
                metadata.uid(),
                metadata.mode(),
                metadata.file_type().is_symlink()
            );
            return false;
        }
    }
    true
}

fn identity_error(stage: &'static str) -> Failure {
    // This module is compiled only for the CI fixture. Emit the stage
    // directly: the native test executable has no tracing subscriber.
    #[cfg(test)]
    eprintln!("CI_BROWSER_IDENTITY_REJECTED stage={stage}");
    tracing::warn!(stage, "Chromium kernel identity readback refused");
    Failure::BrowserSandboxUnavailable
}

fn verify_processes(list: ProcessList) -> Result<String, Failure> {
    let mut main = list.process_info.iter().filter(|p| p.kind == "browser");
    let browser = main.next().ok_or_else(|| identity_error("browser_pid"))?;
    if main.next().is_some() || browser.id == 0 {
        return Err(identity_error("browser_pid"));
    }
    let proc_dir = PathBuf::from(format!("/proc/{}", browser.id));
    let executable = std::fs::read_link(proc_dir.join("exe")).map_err(|error| {
        tracing::warn!(kind = ?error.kind(), errno = ?error.raw_os_error(), "browser executable identity unavailable");
        #[cfg(test)]
        eprintln!(
            "CI_BROWSER_IDENTITY_IO pid={} kind={:?} errno={:?}",
            browser.id,
            error.kind(),
            error.raw_os_error()
        );
        identity_error("browser_executable")
    })?;
    if !protected_executable(&executable) {
        return Err(identity_error("browser_executable_permissions"));
    }
    let expected = executable
        .to_str()
        .ok_or_else(|| identity_error("browser_executable_encoding"))?;
    let mut ids = BTreeSet::new();
    for process in &list.process_info {
        if process.id == 0 || !ids.insert(process.id) {
            return Err(identity_error("browser_process_identity"));
        }
        let label = std::fs::read_to_string(format!("/proc/{}/attr/current", process.id)).map_err(
            |error| {
                tracing::warn!(kind = ?error.kind(), errno = ?error.raw_os_error(), "browser process profile unavailable");
                #[cfg(test)]
                eprintln!(
                    "CI_BROWSER_IDENTITY_IO pid={} type={} kind={:?} errno={:?}",
                    process.id,
                    process.kind,
                    error.kind(),
                    error.raw_os_error()
                );
                identity_error("browser_process_profile_read")
            },
        )?;
        #[cfg(test)]
        eprintln!(
            "CI_BROWSER_IDENTITY_PROFILE pid={} type={} label={:?}",
            process.id,
            process.kind,
            label.trim()
        );
        if !profile_matches(&label, expected) {
            tracing::warn!(
                process_type = %process.kind,
                "Chromium process does not have the expected enforcing profile"
            );
            return Err(identity_error("browser_process_profile"));
        }
    }
    Ok(expected.to_owned())
}

pub(super) async fn verify_process_profiles(browser: &Browser) -> Result<String, Failure> {
    let session = browser
        .new_browser_cdp_session()
        .await
        .map_err(|_| identity_error("browser_cdp_session"))?;
    let result = match session.send("SystemInfo.getProcessInfo", None).await {
        Ok(response) => {
            let list = decode_cdp_reply(response).map_err(|_| {
                identity_error("process_list_decode");
                Failure::BrowserProtocolMismatch
            });
            list.and_then(verify_processes)
        }
        Err(_) => Err(identity_error("browser_process_list")),
    };
    session
        .detach()
        .await
        .map_err(|_| identity_error("browser_cdp_detach"))?;
    result
}

fn ip_socket_kinds() -> [(Domain, Type, Protocol); 4] {
    [
        (Domain::IPV4, Type::STREAM, Protocol::TCP),
        (Domain::IPV4, Type::DGRAM, Protocol::UDP),
        (Domain::IPV6, Type::STREAM, Protocol::TCP),
        (Domain::IPV6, Type::DGRAM, Protocol::UDP),
    ]
}

/// Entrypoint of the existing worker's short, side-effect-free child probe.
/// No DB, provider, listener, network transfer or credential initialization.
pub fn probe_ip_socket_denial(profile: &str) -> Result<(), Failure> {
    if !protected_executable(Path::new(profile)) {
        return Err(identity_error("probe_profile_path"));
    }
    let label = std::fs::read_to_string("/proc/self/attr/current")
        .map_err(|_| identity_error("probe_current_profile"))?;
    if !profile_matches(&label, profile) {
        return Err(identity_error("probe_profile_mismatch"));
    }
    for (domain, kind, protocol) in ip_socket_kinds() {
        match Socket::new(domain, kind, Some(protocol)) {
            Err(error) if matches!(error.raw_os_error(), Some(1 | 13)) => {}
            _ => return Err(identity_error("probe_ip_socket_not_denied")),
        }
    }
    Ok(())
}

pub(super) async fn admit(browser: &Browser) -> Result<(), Failure> {
    let profile = verify_process_profiles(browser).await?;
    // The parent must actually be able to create every socket. A disabled
    // address family or unrelated system failure is not confinement proof.
    for (domain, kind, protocol) in ip_socket_kinds() {
        Socket::new(domain, kind, Some(protocol))
            .map_err(|_| identity_error("probe_positive_control"))?;
    }
    let aa_exec = Path::new("/usr/bin/aa-exec");
    if !protected_path(aa_exec) {
        return Err(identity_error("probe_launcher_path"));
    }
    let worker = std::env::current_exe().map_err(|_| identity_error("probe_worker_path"))?;
    let mut command = tokio::process::Command::new(aa_exec);
    command
        .arg("-p")
        .arg(&profile)
        .arg("--")
        .arg(worker)
        .arg("--browser-isolation-probe")
        .arg(&profile)
        .env_clear()
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let status = tokio::time::timeout(super::BROWSER_DEADLINE, command.status())
        .await
        .map_err(|_| identity_error("probe_deadline"))?
        .map_err(|_| identity_error("probe_launch"))?;
    if !status.success() {
        tracing::warn!(code = ?status.code(), "kernel socket denial probe failed");
        return Err(identity_error("probe_denial"));
    }
    // Root-managed policy is an operator trust boundary. Recheck actual
    // browser identity after the independently confined probe.
    if verify_process_profiles(browser).await? != profile {
        return Err(identity_error("probe_browser_identity_changed"));
    }
    Ok(())
}

#[test]
fn profile_identity_requires_exact_enforcing_component() {
    let executable = "/opt/alegria/chromium/chrome";
    assert!(profile_matches(
        "/opt/alegria/chromium/chrome (enforce)",
        executable
    ));
    assert!(profile_matches(
        "/opt/alegria/chromium/chrome//&unconfined (enforce)",
        executable
    ));
    for rejected in [
        "unconfined",
        "/opt/alegria/chromium/chrome (complain)",
        "/opt/alegria/chromium/chrome (unconfined)",
        "/opt/alegria/chromium/chrome-other (enforce)",
        "/opt/alegria/chromium/chrome//&different (enforce)",
    ] {
        assert!(!profile_matches(rejected, executable));
    }
}
