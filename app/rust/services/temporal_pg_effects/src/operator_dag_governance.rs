//! Platform-scoped, separately credentialed issuance of a generic native DAG
//! run. Housed in the PG operator binary only as an opt-in pilot command: it
//! does NOT use PostgreSQL effect-owner credentials, decode PG/Qdrant commands
//! or authorize any provider Activity. Neither a submitted plan nor a
//! Temporal Workflow Type string is a bearer capability.

use std::{collections::BTreeSet, env, fs, path::Path};

use anyhow::{bail, ensure, Context, Result};
use operation_protocol::{
    operation_dag_parent_workflow_id, OperationContract, OperationDagRunV6, PinnedOwnerRouteV1,
    TrustedRouteCatalog, OPERATION_DAG_PARENT_QUEUE, OPERATION_DAG_PARENT_TYPE,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::operator_v4::{fetch_exact_history, first_started_payload};

const MAX_GOVERNANCE_SECONDS: u32 = 3_600;

// Security fixtures need genuinely private ancestors. A container's checkout
// mount can belong to the outer runner; production checks must reject it.
// Create test-only inputs below a separately provisioned private root instead.
#[cfg(all(test, unix))]
pub(super) fn private_operator_test_dir(prefix: &str) -> std::path::PathBuf {
    use std::os::unix::fs::DirBuilderExt;

    let parent = env::var_os("ALEGRIA_TEST_PRIVATE_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| env::current_dir().expect("test working directory"));
    let path = parent.join(format!("{prefix}-{}", Uuid::new_v4()));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&path)
        .expect("create isolated private operator test directory");
    path
}


pub(super) fn read_private_operator_file(path: &Path, purpose: &str) -> Result<Vec<u8>> {
    ensure!(path.is_absolute(), "{purpose} path must be absolute");
    ensure!(
        path.components().all(|component| !matches!(
            component,
            std::path::Component::ParentDir | std::path::Component::CurDir
        )),
        "{purpose} path cannot traverse untrusted relative components"
    );
    #[cfg(unix)]
    {
        use std::{
            ffi::CString,
            io::Read,
            os::{
                fd::{AsRawFd, FromRawFd},
                unix::{
                    ffi::OsStrExt,
                    fs::{MetadataExt, PermissionsExt},
                },
            },
            path::Component,
        };

        // Traversing with openat under pinned directory FDs prevents a
        // rename/symlink race between metadata checks and file reads.
        // Every component is independently opened with O_NOFOLLOW.
        let root = CString::new("/")?;
        // SAFETY: root is valid C string, opened fd transferred to File once.
        let fd = unsafe {
            libc::open(
                root.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        ensure!(fd >= 0, "cannot open {purpose} filesystem root");
        // SAFETY: open succeeded; File uniquely owns and closes fd.
        let mut directory = unsafe { fs::File::from_raw_fd(fd) };
        let mut parents = vec![directory.metadata()?];
        let components: Vec<_> = path
            .components()
            .filter_map(|component| match component {
                Component::Normal(name) => Some(name),
                _ => None,
            })
            .collect();
        ensure!(!components.is_empty(), "{purpose} must be a file path");
        let mut file = None;
        for (index, name) in components.iter().enumerate() {
            let final_component = index + 1 == components.len();
            let name = CString::new(name.as_bytes())?;
            let flags = if final_component {
                // Non-blocking open avoids hanging on a malicious FIFO.
                libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC
            } else {
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC
            };
            // SAFETY: directory fd and C string are valid; on success fd is
            // uniquely transferred to File, which closes it on drop.
            let fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
            ensure!(
                fd >= 0,
                "{purpose} path contains unsafe or inaccessible components"
            );
            // SAFETY: openat succeeded and this is the only owner of fd.
            let opened = unsafe { fs::File::from_raw_fd(fd) };
            let meta = opened.metadata()?;
            if final_component {
                ensure!(
                    meta.file_type().is_file(),
                    "{purpose} must be regular, never symlink"
                );
                ensure!(
                    meta.permissions().mode() & 0o077 == 0,
                    "{purpose} file must be private (0600/0400)"
                );
                ensure!(
                    meta.len() <= 2 * 1024 * 1024,
                    "{purpose} private file exceeds limit"
                );
                file = Some((opened, meta.uid()));
            } else {
                ensure!(
                    meta.file_type().is_dir(),
                    "{purpose} parent is not a directory"
                );
                parents.push(meta);
                directory = opened;
            }
        }
        let (mut file, file_owner) = file.context("private file descriptor missing")?;
        ensure!(
            parents.iter().all(|meta| {
                meta.file_type().is_dir()
                    && meta.permissions().mode() & 0o022 == 0
                    && (meta.uid() == 0 || meta.uid() == file_owner)
            }),
            "{purpose} parent is writable by group/world or unowned"
        );
        let mut bytes = Vec::new();
        file.by_ref()
            .take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= 2 * 1024 * 1024,
            "{purpose} private file grew past limit"
        );
        return Ok(bytes);
    }
    #[cfg(windows)]
    {
        return windows_private::read_private_file(path, purpose);
    }
    #[cfg(not(any(unix, windows)))]
    {
        bail!("private operator file access unsupported on this platform")
    }
}

#[cfg(windows)]
pub(super) fn checked_private_operator_directory(path: &Path) -> Result<()> {
    windows_private::checked_private_directory(path)
}

/// Windows uses NTFS DACLs rather than Unix mode bits. Opening the final file
/// with OPEN_REPARSE_POINT and checking security on that *handle* prevents a
/// path-based ACL check from authenticating a different opened file. Every
/// ancestor is checked for reparse points and untrusted write principals.
/// Operators must install files in a private NTFS directory; broad inherited
/// file read ACLs are intentionally refused. No shell commands or ACL repairs.
#[cfg(windows)]
pub(super) mod windows_private {
    use std::{
        ffi::c_void,
        fs::{File, OpenOptions},
        io::Read,
        os::windows::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        },
        path::{Component, Path, Prefix},
    };

    use anyhow::{ensure, Context, Result};

    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
    const OWNER_SECURITY_INFORMATION: u32 = 1;
    const DACL_SECURITY_INFORMATION: u32 = 4;
    const SE_FILE_OBJECT: u32 = 1;
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER: u32 = 1;
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_DENIED_ACE_TYPE: u8 = 1;
    const MAX_ACES: u16 = 256;
    const MAX_PRIVATE_BYTES: u64 = 2 * 1024 * 1024;
    // Relevant directory mutation rights, including generic write/all and
    // MAXIMUM_ALLOWED. A read-only ACE on a parent is not a file secret leak.
    const DIR_WRITE_RIGHTS: u32 = 0x000D_0156 | 0x1000_0000 | 0x4000_0000 | 0x0200_0000;

    fn untrusted_directory_ace_is_read_only(mask: u32) -> bool {
        mask & DIR_WRITE_RIGHTS == 0
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn GetSecurityInfo(
            handle: *mut c_void,
            object_type: u32,
            security_info: u32,
            owner: *mut *mut c_void,
            group: *mut *mut c_void,
            dacl: *mut *mut c_void,
            sacl: *mut *mut c_void,
            descriptor: *mut *mut c_void,
        ) -> u32;
        fn GetAce(acl: *mut c_void, index: u32, ace: *mut *mut c_void) -> i32;
        fn EqualSid(first: *const c_void, second: *const c_void) -> i32;
        fn IsValidSid(sid: *const c_void) -> i32;
        fn GetLengthSid(sid: *const c_void) -> u32;
        fn OpenProcessToken(process: *mut c_void, access: u32, token: *mut *mut c_void) -> i32;
        fn GetTokenInformation(
            token: *mut c_void,
            info_class: u32,
            info: *mut c_void,
            length: u32,
            returned: *mut u32,
        ) -> i32;
        fn CreateWellKnownSid(
            kind: u32,
            domain: *const c_void,
            buffer: *mut c_void,
            length: *mut u32,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn LocalFree(pointer: *mut c_void) -> *mut c_void;
    }

    struct OwnedHandle(*mut c_void);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: OpenProcessToken returned an owned kernel handle.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
    struct SecurityDescriptor(*mut c_void);
    impl Drop for SecurityDescriptor {
        fn drop(&mut self) {
            // SAFETY: GetSecurityInfo allocates its descriptor with LocalAlloc.
            unsafe {
                LocalFree(self.0);
            }
        }
    }

    fn current_user_sid() -> Result<Vec<u8>> {
        let mut raw_token = std::ptr::null_mut();
        // SAFETY: the process pseudo-handle and out pointer are valid.
        ensure!(
            unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) } != 0,
            "cannot inspect private file process token"
        );
        let token = OwnedHandle(raw_token);
        let mut required = 0u32;
        // SAFETY: first call obtains the size of TOKEN_USER.
        unsafe {
            GetTokenInformation(token.0, TOKEN_USER, std::ptr::null_mut(), 0, &mut required);
        }
        ensure!(
            required >= std::mem::size_of::<*const c_void>() as u32 && required <= 4096,
            "unexpected Windows process SID size"
        );
        let mut info = vec![0u8; required as usize];
        // SAFETY: the buffer is sized by the first call; TOKEN_USER begins
        // with SID_AND_ATTRIBUTES, whose first member is a SID pointer.
        ensure!(
            unsafe {
                GetTokenInformation(
                    token.0,
                    TOKEN_USER,
                    info.as_mut_ptr().cast(),
                    required,
                    &mut required,
                )
            } != 0,
            "cannot read private file process SID"
        );
        let sid = unsafe { std::ptr::read_unaligned(info.as_ptr().cast::<*const c_void>()) };
        ensure!(
            !sid.is_null() && unsafe { IsValidSid(sid) } != 0,
            "invalid current Windows process SID"
        );
        let sid_len = unsafe { GetLengthSid(sid) } as usize;
        ensure!(sid_len >= 8 && sid_len <= 68, "invalid process SID length");
        // SAFETY: token data owns the valid SID until copied to the result.
        Ok(unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), sid_len) }.to_vec())
    }

    fn well_known_sid(kind: u32) -> Result<Vec<u8>> {
        let mut sid = vec![0u8; 68];
        let mut length = sid.len() as u32;
        // SAFETY: 68 bytes is the Win32 maximum SID size; the function bounds
        // writes by length. Null domain uses the machine's well-known SID.
        ensure!(
            unsafe {
                CreateWellKnownSid(kind, std::ptr::null(), sid.as_mut_ptr().cast(), &mut length)
            } != 0,
            "cannot inspect well-known Windows SID"
        );
        sid.truncate(length as usize);
        Ok(sid)
    }

    fn is_trusted_sid(sid: *const c_void, principals: &[Vec<u8>; 3]) -> bool {
        principals.iter().any(|principal| {
            // SAFETY: GetAce/GetSecurityInfo return valid SIDs and the other
            // pointer refers to an owned non-empty well-formed SID buffer.
            unsafe { EqualSid(sid, principal.as_ptr().cast()) != 0 }
        })
    }

    fn checked_acl(file: &File, is_private_file: bool, principals: &[Vec<u8>; 3]) -> Result<()> {
        let mut owner = std::ptr::null_mut();
        let mut dacl = std::ptr::null_mut();
        let mut raw_descriptor = std::ptr::null_mut();
        // SAFETY: GetSecurityInfo reads the security descriptor of the held
        // handle; LocalFree below frees the returned allocation exactly once.
        ensure!(
            unsafe {
                GetSecurityInfo(
                    file.as_raw_handle().cast(),
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                    &mut owner,
                    std::ptr::null_mut(),
                    &mut dacl,
                    std::ptr::null_mut(),
                    &mut raw_descriptor,
                )
            } == 0,
            "cannot inspect private Windows ACL"
        );
        let _descriptor = SecurityDescriptor(raw_descriptor);
        ensure!(
            !owner.is_null() && !dacl.is_null() && is_trusted_sid(owner, principals),
            "private Windows file/directory has untrusted owner or null DACL"
        );
        // The standard ACL header contains AceCount at offset 4.
        let ace_count = unsafe { std::ptr::read_unaligned(dacl.cast::<u8>().add(4).cast::<u16>()) };
        ensure!(
            ace_count <= MAX_ACES,
            "private Windows ACL has excessive entries"
        );
        for index in 0..u32::from(ace_count) {
            let mut ace = std::ptr::null_mut();
            // SAFETY: GetAce validates index and returns an ACE within DACL.
            ensure!(
                unsafe { GetAce(dacl, index, &mut ace) } != 0 && !ace.is_null(),
                "invalid Windows access-control entry"
            );
            let bytes = ace.cast::<u8>();
            let kind = unsafe { *bytes };
            let size = unsafe { std::ptr::read_unaligned(bytes.add(2).cast::<u16>()) };
            ensure!(size >= 12, "short Windows access-control entry");
            // Denials cannot grant access; more complex/object/callback ACEs
            // are deliberately unsupported rather than guessed effective.
            if kind == ACCESS_DENIED_ACE_TYPE {
                continue;
            }
            ensure!(
                kind == ACCESS_ALLOWED_ACE_TYPE,
                "unsupported Windows ACL entry type on private operator path"
            );
            let mask = unsafe { std::ptr::read_unaligned(bytes.add(4).cast::<u32>()) };
            let sid = unsafe { bytes.add(8).cast::<c_void>() };
            ensure!(
                unsafe { IsValidSid(sid) } != 0
                    && 8 + unsafe { GetLengthSid(sid) } <= u32::from(size),
                "invalid Windows access-control SID"
            );
            if !is_trusted_sid(sid, principals) {
                ensure!(
                    !is_private_file && untrusted_directory_ace_is_read_only(mask),
                    "untrusted Windows principal may read a secret or mutate its ancestry"
                );
            }
        }
        Ok(())
    }

    fn checked_components(path: &Path) -> Result<()> {
        ensure!(path.is_absolute(), "private Windows path must be absolute");
        let mut parts = path.components();
        ensure!(
            matches!(parts.next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))),
            "private Windows path must be a local drive, not UNC/device/extended path"
        );
        ensure!(
            matches!(parts.next(), Some(Component::RootDir)),
            "private Windows path lacks drive root"
        );
        for part in parts {
            let Component::Normal(name) = part else {
                anyhow::bail!("private Windows path contains ambiguous components");
            };
            let name = name.to_string_lossy();
            ensure!(
                !name.contains(':') && !name.ends_with('.') && !name.ends_with(' '),
                "private Windows path cannot contain alternate streams or ambiguous DOS names"
            );
            let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
            ensure!(
                !matches!(
                    stem.as_str(),
                    "CON"
                        | "PRN"
                        | "AUX"
                        | "NUL"
                        | "COM1"
                        | "COM2"
                        | "COM3"
                        | "COM4"
                        | "COM5"
                        | "COM6"
                        | "COM7"
                        | "COM8"
                        | "COM9"
                        | "LPT1"
                        | "LPT2"
                        | "LPT3"
                        | "LPT4"
                        | "LPT5"
                        | "LPT6"
                        | "LPT7"
                        | "LPT8"
                        | "LPT9"
                ),
                "private Windows path cannot contain reserved device names"
            );
        }
        Ok(())
    }

    fn open_checked(
        path: &Path,
        directory: bool,
        private_read: bool,
        principals: &[Vec<u8>; 3],
    ) -> Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .with_context(|| format!("cannot open private Windows path {}", path.display()))?;
        let metadata = file.metadata()?;
        ensure!(
            metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Windows private path cannot contain a reparse point/junction"
        );
        ensure!(
            if directory {
                metadata.is_dir()
            } else {
                metadata.is_file()
            },
            "Windows private path object kind mismatch"
        );
        checked_acl(&file, private_read, principals)?;
        Ok(file)
    }

    fn check_ancestry(path: &Path, principals: &[Vec<u8>; 3]) -> Result<()> {
        for parent in path.ancestors().skip(1) {
            if parent.as_os_str().is_empty() {
                break;
            }
            open_checked(parent, true, false, principals)?;
        }
        Ok(())
    }

    fn principals() -> Result<[Vec<u8>; 3]> {
        // WinLocalSystemSid=22, WinBuiltinAdministratorsSid=26.
        Ok([
            current_user_sid()?,
            well_known_sid(22)?,
            well_known_sid(26)?,
        ])
    }

    pub(super) fn checked_private_directory(path: &Path) -> Result<()> {
        checked_components(path)?;
        let trusted = principals()?;
        check_ancestry(path, &trusted)?;
        // The ingress intent directory itself must also deny untrusted LIST.
        open_checked(path, true, true, &trusted)?;
        Ok(())
    }

    pub(super) fn read_private_file(path: &Path, purpose: &str) -> Result<Vec<u8>> {
        checked_components(path)?;
        let trusted = principals()?;
        check_ancestry(path, &trusted)?;
        let mut file = open_checked(path, false, true, &trusted)?;
        ensure!(
            file.metadata()?.len() <= MAX_PRIVATE_BYTES,
            "{purpose} exceeds private file limit"
        );
        let mut bytes = Vec::new();
        file.by_ref()
            .take(MAX_PRIVATE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= MAX_PRIVATE_BYTES,
            "{purpose} grew past private file limit"
        );
        // Revalidate all directory handles after reading; an untrusted writer
        // must never be able to replace ancestry during private-file access.
        check_ancestry(path, &trusted)?;
        Ok(bytes)
    }

    #[test]
    fn windows_operator_paths_reject_unc_and_relative_paths() {
        for path in [
            r"\\server\share\intent.json",
            r"\rooted\intent.json",
            r"relative\intent.json",
            r"C:\safe\..\intent.json",
            r"C:\safe\intent.json:stream",
            r"C:\safe\NUL.json",
            r"C:\safe\intent.",
        ] {
            assert!(checked_components(Path::new(path)).is_err());
        }
        assert!(checked_components(Path::new(r"C:\private\intent.json")).is_ok());
    }

    #[test]
    fn windows_untrusted_parent_aces_may_read_but_never_create_or_mutate() {
        assert!(untrusted_directory_ace_is_read_only(0x0012_0089)); // FILE_GENERIC_READ
        for mask in [
            0x2,
            0x4,
            0x40,
            0x100,
            0x0001_0000,
            0x0004_0000,
            0x4000_0000,
            0x1000_0000,
        ] {
            assert!(!untrusted_directory_ace_is_read_only(mask));
        }
    }
}

pub(super) fn validate_local_temporal_endpoint(value: &str) -> Result<()> {
    let endpoint =
        url::Url::parse(value).context("parse independently configured governance Temporal URL")?;
    ensure!(
        endpoint.scheme() == "http"
            && matches!(endpoint.host_str(), Some("127.0.0.1" | "localhost"))
            && endpoint.port().is_some()
            && endpoint.username().is_empty()
            && endpoint.password().is_none()
            && endpoint.path() == "/"
            && endpoint.query().is_none()
            && endpoint.fragment().is_none(),
        "generic governance issuer requires exact local HTTP Temporal host/port without userinfo, path, query or fragment"
    );
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GovernanceLocator {
    pub(super) canonical_run_id: Uuid,
    pub(super) context_key: String,
    pub(super) parent_workflow_id: String,
    pub(super) parent_workflow_run_id: String,
    pub(super) expires_in_seconds: u32,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OperatorInstalledCatalog {
    contracts: Vec<OperationContract>,
    routes: Vec<PinnedOwnerRouteV1>,
}

pub(super) fn read_operator_owned_catalog(path: &Path) -> Result<TrustedRouteCatalog> {
    let bytes = read_private_operator_file(path, "installed governance catalog")?;
    let installed: OperatorInstalledCatalog = serde_json::from_slice(&bytes)
        .context("decode exact provider-neutral operator trust catalog")?;
    ensure!(
        serde_json::to_vec(&installed)? == bytes,
        "operator trust catalog is not canonical versioned JSON"
    );
    let mut catalog = TrustedRouteCatalog::default();
    let mut routes = installed.routes;
    routes.sort_by(|a, b| a.operation.cmp(&b.operation));
    ensure!(
        routes
            .windows(2)
            .all(|pair| pair[0].operation != pair[1].operation),
        "trusted owner routing catalog duplicated an operation"
    );
    for contract in installed.contracts {
        let position = routes
            .iter()
            .position(|route| route.operation == contract.reference)
            .context("operator-installed contract has no matching static owner route")?;
        catalog
            .register(contract, routes.remove(position))
            .context("operator-installed owner contract fingerprint/type/queue invalid")?;
    }
    ensure!(
        routes.is_empty(),
        "operator-installed owner route has no versioned contract"
    );
    Ok(catalog)
}

async fn prove_real_generic_parent(
    request: &GovernanceLocator,
    tenant: &str,
    catalog: &TrustedRouteCatalog,
) -> Result<Vec<u8>> {
    prove_real_generic_parent_for_type(
        request,
        tenant,
        catalog,
        OPERATION_DAG_PARENT_TYPE,
        OPERATION_DAG_PARENT_QUEUE,
    )
    .await
}

pub(super) async fn prove_real_generic_parent_for_type(
    request: &GovernanceLocator,
    tenant: &str,
    catalog: &TrustedRouteCatalog,
    workflow_type: &str,
    task_queue: &str,
) -> Result<Vec<u8>> {
    let url = env::var("OPERATION_DAG_GOVERNANCE_TEMPORAL_URL")
        .context("governance issuer requires separately configured Temporal endpoint")?;
    let namespace = env::var("OPERATION_DAG_GOVERNANCE_TEMPORAL_NAMESPACE")
        .context("governance issuer requires separately configured namespace")?;
    validate_local_temporal_endpoint(&url)?;
    ensure!(
        namespace == namespace.trim() && !namespace.is_empty(),
        "invalid independently configured Temporal governance namespace"
    );
    let client = crate::connect_client(
        &url,
        format!("alegria-platform-dag-governance-{}", std::process::id()),
        &namespace,
    )
    .await
    .context("connect independent Temporal governance proof client")?;
    let history = fetch_exact_history(
        &client,
        &namespace,
        &request.parent_workflow_id,
        &request.parent_workflow_run_id,
    )
    .await?;
    let bytes = first_started_payload(&history, workflow_type, task_queue)?;
    let run: OperationDagRunV6 = serde_json::from_slice(&bytes)
        .context("real Temporal parent History lacks typed OperationDagRunV6")?;
    ensure!(
        run.schema_revision == 6
            && serde_json::to_vec(&run)? == bytes
            && run.plan.scope.run_id == request.canonical_run_id.to_string()
            && run.plan.scope.tenant_id == tenant,
        "Temporal start input schema, scope or canonical bytes invalid"
    );
    run.plan
        .validate(catalog.catalog())
        .context("native Temporal parent plan is not validated against installed contracts")?;
    catalog
        .validate_run_routes(&run)
        .context("real Temporal parent pinned routes differ from installed trust catalog")?;
    let node_instances: BTreeSet<_> = run
        .plan
        .nodes
        .iter()
        .map(|node| node.instance.clone())
        .collect();
    ensure!(
        run.owner_commands.keys().cloned().collect::<BTreeSet<_>>() == node_instances,
        "generic parent command map must match all planned effect nodes"
    );
    for (instance, command) in &run.owner_commands {
        let node = run
            .plan
            .nodes
            .iter()
            .find(|node| &node.instance == instance)
            .context("generic owner command refers to absent DAG node")?;
        let contract = catalog
            .catalog()
            .contract(&command.operation)
            .context("generic owner command operation not installed")?;
        ensure!(
            command.operation == node.operation
                && command.owner == contract.owner
                && command.contract_hash == contract.fingerprint()?
                && !command.command_bytes.is_empty(),
            "parent start owner command not pinned to trusted static typed operation"
        );
    }
    Ok(bytes)
}

async fn governance_pool() -> Result<PgPool> {
    ensure!(
        env::var("ALEGRIA_ENABLE_OPERATION_DAG_GOVERNANCE_OPERATOR_V1")
            .ok()
            .as_deref()
            == Some("true"),
        "operator-issued generic run governance is explicitly disabled"
    );
    let inline = env::var("OPERATION_DAG_GOVERNANCE_OPERATOR_DATABASE_URL").ok();
    let secret_file = env::var("OPERATION_DAG_GOVERNANCE_OPERATOR_DATABASE_URL_FILE").ok();
    let url = match (inline, secret_file) {
        (Some(_), Some(_)) => bail!("configure exactly one governance DSN source, not both"),
        (Some(url), None) => url,
        (None, Some(path)) => String::from_utf8(read_private_operator_file(
            Path::new(&path),
            "governance operator DSN secret",
        )?)?
        .trim_end_matches(|c| c == '\r' || c == '\n')
        .to_owned(),
        (None, None) => {
            bail!("separate governance DSN (_FILE or inline) required; no PG effect fallback")
        }
    };
    ensure!(
        !url.trim().is_empty() && url == url.trim(),
        "governance operator DSN invalid"
    );
    let pool = PgPool::connect(&url)
        .await
        .context("connect dedicated generic run governance PostgreSQL LOGIN")?;
    let row = sqlx::query(
        "SELECT current_user::text AS effective,session_user::text AS login,
                r.rolcanlogin AS can_login,r.rolsuper AS super,
                r.rolbypassrls AS bypass,
                has_table_privilege(session_user,
                    'pipeline.operation_dag_run_governance_v1','INSERT') AS can_issue,
                has_table_privilege(session_user,
                    'pipeline.pg_effect_v3_admissions','INSERT') AS can_pg_issue,
                has_table_privilege(session_user,
                    'pipeline.qdrant_projection_v1_admissions','INSERT') AS can_qdrant_v1_issue,
                has_table_privilege(session_user,
                    'pipeline.qdrant_projection_v2_admissions','INSERT') AS can_qdrant_v2_issue,
                has_table_privilege(session_user,
                    'pipeline.qdrant_projection_v3_admissions','INSERT') AS can_qdrant_v3_issue
         FROM pg_roles r WHERE r.rolname = current_user",
    )
    .fetch_one(&pool)
    .await?;
    ensure!(
        row.get::<String, _>("effective") == row.get::<String, _>("login")
            && row.get::<bool, _>("can_login")
            && !row.get::<bool, _>("super")
            && !row.get::<bool, _>("bypass")
            && row.get::<bool, _>("can_issue")
            && !row.get::<bool, _>("can_pg_issue")
            && !row.get::<bool, _>("can_qdrant_v1_issue")
            && !row.get::<bool, _>("can_qdrant_v2_issue")
            && !row.get::<bool, _>("can_qdrant_v3_issue"),
        "governance issuer LOGIN must have ONLY separate generic admission write authority"
    );
    Ok(pool)
}

pub async fn issue_from_file(path: &Path) -> Result<()> {
    let bytes = fs::read(path).with_context(|| {
        format!(
            "read strict generic run governance locator {}",
            path.display()
        )
    })?;
    let req: GovernanceLocator = serde_json::from_slice(&bytes)
        .context("decode generic run governance locator; no supplied credentials or SHA")?;
    ensure!(
        !req.canonical_run_id.is_nil()
            && (1..=MAX_GOVERNANCE_SECONDS).contains(&req.expires_in_seconds)
            && req.parent_workflow_id
                == operation_dag_parent_workflow_id(&req.canonical_run_id.to_string())
            && Uuid::parse_str(&req.parent_workflow_run_id).is_ok()
            && !req.context_key.trim().is_empty()
            && req.context_key == req.context_key.trim(),
        "generic run governance locator has invalid canonical scope or Temporal identity"
    );
    let tenant = env::var("OPERATION_DAG_GOVERNANCE_TENANT_ID")
        .context("governance issuer requires configured authoritative tenant")?;
    ensure!(
        !tenant.trim().is_empty() && tenant == tenant.trim(),
        "invalid independent governance tenant policy"
    );
    let catalog_path = env::var("OPERATION_DAG_GOVERNANCE_TRUSTED_CATALOG_FILE").context(
        "governance issuer requires independently installed owner contract/route catalog",
    )?;
    let catalog = read_operator_owned_catalog(Path::new(&catalog_path))?;
    // IMPORTANT: do the independent Temporal server proof before obtaining
    // any PostgreSQL capability or reserving a governance identity.
    let parent_start_bytes = prove_real_generic_parent(&req, &tenant, &catalog).await?;
    let run: OperationDagRunV6 = serde_json::from_slice(&parent_start_bytes)?;
    let pool = governance_pool().await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL lock_timeout='5s'")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout='30s'")
        .execute(&mut *tx)
        .await?;
    // Operator issuance/owner first-start/revocation share this exact lock
    // order and cannot cross an active governance decision.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text,0))")
        .bind(format!("truth-run-status|{}", req.canonical_run_id))
        .execute(&mut *tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::text,0))")
        .bind(format!("operation-dag-canonical|{}", req.canonical_run_id))
        .execute(&mut *tx)
        .await?;
    let source_run: Option<String> =
        sqlx::query_scalar("SELECT pipeline.operation_dag_canonical_source_run_id_v1($1,$2,$3)")
            .bind(req.canonical_run_id)
            .bind(&tenant)
            .bind(&req.context_key)
            .fetch_one(&mut *tx)
            .await?;
    let source_run = source_run.context(
        "canonical site-build source absent, terminal or not owned by configured tenant",
    )?;
    ensure!(
        source_run != req.parent_workflow_run_id,
        "generic parent must be different from old canonical site-build Workflow run"
    );
    let sha: String = sqlx::query_scalar("SELECT encode(public.digest($1::bytea,'sha256'),'hex')")
        .bind(&parent_start_bytes)
        .fetch_one(&mut *tx)
        .await?;
    let inserted = sqlx::query(
        "INSERT INTO pipeline.operation_dag_run_governance_v1
            (canonical_run_id,tenant_id,context_key,parent_workflow_id,
             parent_workflow_run_id,parent_workflow_type,parent_task_queue,
             plan_hash,parent_start_sha256,canonical_source_workflow_run_id,
             expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,
             clock_timestamp() + ($11::integer * interval '1 second'))",
    )
    .bind(req.canonical_run_id)
    .bind(&tenant)
    .bind(&req.context_key)
    .bind(&req.parent_workflow_id)
    .bind(&req.parent_workflow_run_id)
    .bind(OPERATION_DAG_PARENT_TYPE)
    .bind(OPERATION_DAG_PARENT_QUEUE)
    .bind(run.plan.hash.as_str())
    .bind(&sha)
    .bind(&source_run)
    .bind(req.expires_in_seconds as i32)
    .execute(&mut *tx)
    .await?;
    ensure!(
        inserted.rows_affected() == 1,
        "generic run governance was not uniquely inserted"
    );
    tx.commit().await?;
    println!(
        "{}",
        serde_json::json!({
            "operation":"admit_operation_dag_run_v1",
            "status":"issued",
            "canonical_run_id":req.canonical_run_id,
            "parent_workflow_id":req.parent_workflow_id,
            "parent_workflow_run_id":req.parent_workflow_run_id,
            "plan_hash":run.plan.hash.as_str(),
            "parent_start_sha256":sha
        })
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_business_workflow_id_is_not_a_generic_parent() {
        let id = Uuid::new_v4();
        assert_ne!(
            id.to_string(),
            operation_dag_parent_workflow_id(&id.to_string())
        );
    }

    #[test]
    fn local_temporal_endpoint_rejects_userinfo_host_spoof_and_extra_components() {
        assert!(validate_local_temporal_endpoint("http://127.0.0.1:7233").is_ok());
        assert!(validate_local_temporal_endpoint("http://localhost:7233").is_ok());
        for spoof in [
            "http://127.0.0.1:pw@evil.example:7233",
            "http://user@127.0.0.1:7233",
            "http://localhost:7233/other",
            "http://localhost:7233?token=x",
            "http://localhost:7233#f",
            "https://localhost:7233",
            "http://localhost",
        ] {
            assert!(
                validate_local_temporal_endpoint(spoof).is_err(),
                "endpoint must fail closed: {spoof}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn private_operator_reader_pins_directory_inodes_and_refuses_unsafe_file_types() {
        use std::{
            ffi::CString,
            os::unix::{
                ffi::OsStrExt,
                fs::{symlink, PermissionsExt},
            },
        };

        let dir = private_operator_test_dir(".ci-private-openat");
        let nested = dir.join("owned");
        fs::create_dir(&nested).unwrap();
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o700)).unwrap();
        let exact = nested.join("intent.json");
        fs::write(&exact, b"private typed bytes").unwrap();
        fs::set_permissions(&exact, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            read_private_operator_file(&exact, "test intent").unwrap(),
            b"private typed bytes"
        );

        let symlinked_parent = dir.join("redirected");
        symlink(&nested, &symlinked_parent).unwrap();
        assert!(
            read_private_operator_file(&symlinked_parent.join("intent.json"), "test intent")
                .is_err()
        );
        let symlinked_file = nested.join("alias.json");
        symlink(&exact, &symlinked_file).unwrap();
        assert!(read_private_operator_file(&symlinked_file, "test intent").is_err());

        fs::set_permissions(&exact, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read_private_operator_file(&exact, "test intent").is_err());
        fs::set_permissions(&exact, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o777)).unwrap();
        assert!(read_private_operator_file(&exact, "test intent").is_err());
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o700)).unwrap();

        fs::write(&exact, vec![b'x'; 2 * 1024 * 1024 + 1]).unwrap();
        assert!(read_private_operator_file(&exact, "test intent").is_err());
        let pipe = nested.join("untrusted.pipe");
        let pipe_name = CString::new(pipe.as_os_str().as_bytes()).unwrap();
        // SAFETY: pipe_name is a valid NUL-terminated pathname in our test dir.
        assert_eq!(unsafe { libc::mkfifo(pipe_name.as_ptr(), 0o600) }, 0);
        assert!(read_private_operator_file(&pipe, "test intent").is_err());
        fs::remove_file(&pipe).unwrap();
        fs::remove_file(&symlinked_file).unwrap();
        fs::remove_file(&symlinked_parent).unwrap();
        fs::remove_file(&exact).unwrap();
        fs::remove_dir(&nested).unwrap();
        fs::remove_dir(&dir).unwrap();
    }
}
