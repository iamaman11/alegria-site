//! Kernel identity readback for the isolated Chromium acceptance fixture.
//! This is deliberately not a certificate of the active policy's semantics;
//! the independent native socket and direct-navigation probes prove those.
use super::{decode_cdp_reply, Failure};
use playwright_rs::Browser;
use serde::Deserialize;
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
        eprintln!("CI_BROWSER_IDENTITY_REJECTED stage=executable_name");
        return false;
    }
    for component in path.ancestors() {
        let metadata = match std::fs::symlink_metadata(component) {
            Ok(metadata) => metadata,
            Err(error) => {
                eprintln!(
                    "CI_BROWSER_IDENTITY_REJECTED stage=path_metadata path={} kind={:?} errno={:?}",
                    component.display(),
                    error.kind(),
                    error.raw_os_error()
                );
                return false;
            }
        };
        if metadata.uid() != 0
            || metadata.mode() & 0o022 != 0
            || metadata.file_type().is_symlink()
        {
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
    eprintln!("CI_BROWSER_IDENTITY_REJECTED stage={stage}");
    tracing::warn!(stage, "Chromium kernel identity readback refused");
    Failure::BrowserSandboxUnavailable
}

fn verify_processes(list: ProcessList) -> Result<(), Failure> {
    let mut main = list.process_info.iter().filter(|p| p.kind == "browser");
    let browser = main.next().ok_or_else(|| identity_error("browser_pid"))?;
    if main.next().is_some() || browser.id == 0 {
        return Err(identity_error("browser_pid"));
    }
    let proc_dir = PathBuf::from(format!("/proc/{}", browser.id));
    let executable = std::fs::read_link(proc_dir.join("exe")).map_err(|error| {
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
        let label = std::fs::read_to_string(format!("/proc/{}/attr/current", process.id))
            .map_err(|error| {
                eprintln!(
                    "CI_BROWSER_IDENTITY_IO pid={} type={} kind={:?} errno={:?}",
                    process.id,
                    process.kind,
                    error.kind(),
                    error.raw_os_error()
                );
                identity_error("browser_process_profile_read")
            })?;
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
    Ok(())
}

pub(super) async fn verify_process_profiles(browser: &Browser) -> Result<(), Failure> {
    let session = browser
        .new_browser_cdp_session()
        .await
        .map_err(|_| identity_error("browser_cdp_session"))?;
    let result = match session.send("SystemInfo.getProcessInfo", None).await {
        Ok(response) => {
            let list = decode_cdp_reply(response).map_err(|_| {
                eprintln!("CI_BROWSER_IDENTITY_REJECTED stage=process_list_decode");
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
