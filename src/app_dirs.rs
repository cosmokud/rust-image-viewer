// `BaseDirs` is only reached outside a test build: tests resolve to the sandbox below.
#[cfg_attr(test, allow(unused_imports))]
use directories::BaseDirs;
use std::path::PathBuf;

pub const APP_DIR_NAME: &str = "rust-image-viewer";

/// Where tests write instead of the real profile.
///
/// A test never gets the user's directory: `ImageViewer::default()` calls `Config::load()`,
/// and `Drop` saves the active preset straight back, so an unisolated test run overwrites the
/// live `presets/<name>.ini` with whatever values that test happened to mutate in memory.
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
