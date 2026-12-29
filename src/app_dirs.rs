// `BaseDirs` is only reached outside a test build: tests resolve to the sandbox below.
#[cfg_attr(test, allow(unused_imports))]
use directories::BaseDirs;
use std::path::PathBuf;

pub const APP_DIR_NAME: &str = "rust-image-viewer";

/// Where tests write instead of the real profile: `<temp>/riv-test-config/<pid>`.
/// `ImageViewer::default()` calls `Config::load()` and `Drop` can flush settings straight back
/// through `Config::save()` into the live `presets/<name>.ini`, clobbering user config.
/// Pid-keyed: parallel test *binaries* are isolated; threads inside one binary share this dir.
#[cfg(test)]
fn sandbox_dir() -> PathBuf {
    std::env::temp_dir()
        .join("riv-test-config")
        .join(std::process::id().to_string())
}

pub fn app_config_dir() -> Option<PathBuf> {
    #[cfg(test)]
    {
        Some(sandbox_dir())
    }
    #[cfg(not(test))]
    {
        BaseDirs::new().map(|dirs| dirs.config_dir().join(APP_DIR_NAME))
    }
}

pub fn app_local_data_dir() -> Option<PathBuf> {
    #[cfg(test)]
    {
        Some(sandbox_dir())
    }
    #[cfg(not(test))]
    {
        BaseDirs::new().map(|dirs| dirs.data_local_dir().join(APP_DIR_NAME))
    }
}
