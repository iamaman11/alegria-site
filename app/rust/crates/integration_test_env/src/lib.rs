//! RAII environment overrides shared by independent integration-test owners.

use std::collections::BTreeMap;

#[derive(Debug)]
pub struct EnvOverrideGuard {
    previous: Vec<(String, Option<String>)>,
}

impl EnvOverrideGuard {
    pub fn apply(vars: impl IntoIterator<Item = (String, String)>) -> Self {
        let mut previous = Vec::new();
        for (key, value) in vars {
            previous.push((key.clone(), std::env::var(&key).ok()));
            unsafe {
                std::env::set_var(&key, value);
            }
        }
        Self { previous }
    }
}

impl Drop for EnvOverrideGuard {
    fn drop(&mut self) {
        for (key, previous) in self.previous.drain(..).rev() {
            match previous {
                Some(value) => unsafe {
                    std::env::set_var(&key, value);
                },
                None => unsafe {
                    std::env::remove_var(&key);
                },
            }
        }
    }
}

pub fn btree_env(vars: impl IntoIterator<Item = (String, String)>) -> BTreeMap<String, String> {
    vars.into_iter().collect()
}


/// Resolve the checked-out Rust workspace at test execution time.
/// Cargo starts tests in the package directory; CI runs exact precompiled
/// artifacts in the workspace directory. Neither depends on the compiler's
/// absolute checkout path.
pub fn rust_workspace_root() -> std::path::PathBuf {
    let current = std::env::current_dir().expect("integration test working directory");
    find_rust_workspace_root(&current).unwrap_or_else(|| {
        panic!(
            "integration test is not running inside a Rust workspace: {}",
            current.display()
        )
    })
}

fn find_rust_workspace_root(start: &std::path::Path) -> Option<std::path::PathBuf> {
    start
        .ancestors()
        .find(|path| {
            path.join("Cargo.toml").is_file()
                && path.join("Cargo.lock").is_file()
                && path.join("crates").is_dir()
                && path.join("services").is_dir()
        })
        .map(std::path::Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_runtime_workspace_and_package_working_directories() {
        let root = rust_workspace_root();
        assert_eq!(find_rust_workspace_root(&root), Some(root.clone()));
        assert_eq!(
            find_rust_workspace_root(&root.join("crates/integration_test_env")),
            Some(root.clone())
        );
        assert_eq!(find_rust_workspace_root(root.parent().unwrap()), None);
    }
}
