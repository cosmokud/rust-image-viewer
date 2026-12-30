//! Auto-update: latest release version from `releases/latest/download/version.txt`, and the
//! matching installer for that version, fetched only when the user asks from the update chip.
//!
//! `version.txt` is GitHub's stable `latest/download` asset address: one fixed URL and a line
//! of text — no release JSON to parse and no API rate limit. The installer is asked for
//! in the release its version names (`releases/download/v<version>/`), under the packager's
//! asset name.
//!
//! Each release carries four installers: AVX2 or x86-64-v2 legacy, each with or without the
//! bundled GStreamer runtime. `current_install_variant` picks this build's variant:
//! `cfg(riv_legacy_build)` (set by `build.rs` for RUSTFLAGS `target-cpu=x86-64-v2` or
//! `generic`) selects AVX2 vs legacy, and a `gstreamer` folder beside the exe selects bundled
//! vs separate.

use parking_lot::Mutex;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Host, repository release paths, and release-asset name used by checks and downloads.
const RELEASE_HOST: &str = "github.com";
const LATEST_PATH: &str = "/cosmokud/rust-image-viewer/releases/latest/download";
const RELEASE_PATH: &str = "/cosmokud/rust-image-viewer/releases/download";
const VERSION_ASSET: &str = "version.txt";

/// The release page a manual update opens in the user's own browser.
const LATEST_PAGE: &str = "/cosmokud/rust-image-viewer/releases/latest";

/// What this app calls itself on the wire.
const USER_AGENT: &str = concat!("RustImageViewer/", env!("CARGO_PKG_VERSION"));

/// Local temp filename for the downloaded installer; not a release asset name.
const INSTALLER_FILE: &str = "rust-image-viewer-setup.exe";

/// Nothing smaller than this is this app's installer, so a truncated download is
/// refused rather than run.
const MIN_INSTALLER_BYTES: u64 = 256 * 1024;

const READ_CHUNK_BYTES: u32 = 64 * 1024;

/// Automatic check interval from the user's hours setting, clamped to at least 1 hour.
pub(crate) fn check_interval(config: &crate::config::Config) -> Duration {
    Duration::from_secs(
        config
            .update_check_interval_hours
            .max(1)
            .saturating_mul(3600),
    )
}

/// How long until the next automatic check: interval minus the age of the saved stamp, so a
/// relaunch inside the interval waits out the rest. Zero means due now; a future stamp (clock
/// moved backwards) yields the full interval.
pub(crate) fn time_until_check(config: &crate::config::Config) -> Duration {
    let interval = check_interval(config);
    match config.state_last_update_check_unix {
        Some(stamp) => {
            interval.saturating_sub(Duration::from_secs(unix_now().saturating_sub(stamp)))
        }
        None => Duration::ZERO,
    }
}

/// Stamp the check at `unix_now()` and save state so a relaunch inside the interval skips it.
pub(crate) fn note_check(config: &mut crate::config::Config) {
    config.state_last_update_check_unix = Some(unix_now());
    config.save_state();
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Newest release version when newer than the running one; `None` when there is no offer.
static OFFER: Mutex<Option<String>> = Mutex::new(None);

/// Last download-failure message, shown by the dialog.
static ERROR: Mutex<Option<String>> = Mutex::new(None);

/// Installer finished by a download. The UI thread takes it and starts it, so no process is
/// spawned from a worker.
static READY: Mutex<Option<PathBuf>> = Mutex::new(None);

static CHECKING: AtomicBool = AtomicBool::new(false);
static CHECK_FAILED: AtomicBool = AtomicBool::new(false);
static DOWNLOADING: AtomicBool = AtomicBool::new(false);
static INSTALLING: AtomicBool = AtomicBool::new(false);

static DOWNLOADED: AtomicU64 = AtomicU64::new(0);
/// Zero while the server has not said how large the installer is.
static DOWNLOAD_TOTAL: AtomicU64 = AtomicU64::new(0);

/// The four installers a release carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstallVariant {
    ModernBundled,
    ModernSeparate,
    LegacyBundled,
    LegacySeparate,
}

impl InstallVariant {
    /// The suffix the packager's own file name carries for this variant.
    fn suffix(self) -> &'static str {
        match self {
            Self::ModernBundled => "",
            Self::ModernSeparate => "-no-gstreamer",
            Self::LegacyBundled => "-legacy",
            Self::LegacySeparate => "-legacy-no-gstreamer",
        }
    }

    /// What the dialog says this running copy is.
    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::ModernBundled => "AVX2 build with bundled GStreamer",
            Self::ModernSeparate => "AVX2 build without bundled GStreamer",
            Self::LegacyBundled => "Legacy build (x86-64-v2) with bundled GStreamer",
            Self::LegacySeparate => "Legacy build (x86-64-v2) without bundled GStreamer",
        }
    }
}

/// The version of the update on offer, where one is.
pub(crate) fn available() -> Option<String> {
    OFFER.lock().clone()
}

pub(crate) fn is_checking() -> bool {
    CHECKING.load(Ordering::Acquire)
}

pub(crate) fn is_downloading() -> bool {
    DOWNLOADING.load(Ordering::Acquire)
}

pub(crate) fn is_installing() -> bool {
    INSTALLING.load(Ordering::Acquire)
}

/// Bytes downloaded and the total the server promised, where it did.
pub(crate) fn download_progress() -> Option<(u64, Option<u64>)> {
    if !is_downloading() {
        return None;
    }
    let total = DOWNLOAD_TOTAL.load(Ordering::Relaxed);
    Some((
        DOWNLOADED.load(Ordering::Relaxed),
        (total > 0).then_some(total),
    ))
}

pub(crate) fn error() -> Option<String> {
    ERROR.lock().clone()
}

pub(crate) fn clear_error() {
    *ERROR.lock() = None;
}

pub(crate) fn set_error(message: &str) {
    *ERROR.lock() = Some(message.to_string());
}

/// Whether the last check could not reach GitHub. "Nothing newer" and a failed request both
/// leave no offer, so the manual check path reports them differently.
pub(crate) fn check_failed() -> bool {
    CHECK_FAILED.load(Ordering::Acquire)
}

/// Ask for a check, without waiting for one. Nothing is asked where one is
/// already running.
pub(crate) fn request_check() {
    if CHECKING.swap(true, Ordering::SeqCst) {
        return;
    }

    std::thread::spawn(|| {
        match published_version() {
            // A check that reached GitHub answers for the offer, so a version
            // that is no longer newer drops it.
            Some(published) => {
                *OFFER.lock() = newer_release_from_text(&published, env!("CARGO_PKG_VERSION"));
                CHECK_FAILED.store(false, Ordering::SeqCst);
            }
            None => CHECK_FAILED.store(true, Ordering::SeqCst),
        }
        CHECKING.store(false, Ordering::SeqCst);
    });
}

/// Fetch the installer for `version` on a thread of its own. The UI thread takes
/// the finished file and starts it (see `take_ready_installer`).
pub(crate) fn download_and_install(version: &str) {
    if is_installing() || DOWNLOADING.swap(true, Ordering::SeqCst) {
        return;
    }

    clear_error();
    DOWNLOADED.store(0, Ordering::Relaxed);
    DOWNLOAD_TOTAL.store(0, Ordering::Relaxed);

    let version = version.to_owned();
    std::thread::spawn(move || {
        finish_download(fetch_installer(&version));
    });
}

/// Publish the download outcome before clearing `DOWNLOADING` so `poll_updates`
/// cannot observe `is_downloading() == false` while `READY`/`ERROR` is still empty.
fn finish_download(result: Option<PathBuf>) {
    match result {
        Some(path) => *READY.lock() = Some(path),
        None => {
            *ERROR.lock() = Some(
                "The update could not be downloaded. Check your connection and try again."
                    .to_string(),
            );
        }
    }
    DOWNLOADING.store(false, Ordering::SeqCst);
}

/// Take the installer a download finished with, if one did.
pub(crate) fn take_ready_installer() -> Option<PathBuf> {
    READY.lock().take()
}

/// Starts the installer silently (`/S`), asking it to restart the app with `reopen` as the
/// argument so the file on screen comes back; returns `false` when spawn fails.
///
/// The path rides on `/R` (`.onInstSuccess` in `packaging/nsis/installer.nsi`); it is passed
/// raw so only the value is quoted — `${GetOptions}` ignores an option inside a quoted
/// argument, and the installer's own argument survives MultiUser's UAC re-launch in
/// per-machine modes.
///
/// `/NS` is intentionally omitted: `installer.nsi` uses it to suppress both Desktop and Start
/// Menu shortcuts, not Desktop-only.
pub(crate) fn run_installer(installer: &Path, reopen: Option<&Path>) -> bool {
    INSTALLING.store(true, Ordering::SeqCst);
    let mut command = std::process::Command::new(installer);
    command.arg("/S");
    match reopen {
        #[cfg(target_os = "windows")]
        Some(path) => {
            use std::os::windows::process::CommandExt;
            command.raw_arg(format!("/R=\"{}\"", path.display()));
        }
        // No path to forward, or a platform without that installer parser: restart
        // anyway.
        _ => {
            command.arg("/R");
        }
    }
    let started = command.spawn().is_ok();
    if !started {
        INSTALLING.store(false, Ordering::SeqCst);
    }
    started
}

/// The other way to take the update: the release page, in the user's browser.
pub(crate) fn open_release_page() {
    let url = format!("https://{RELEASE_HOST}{LATEST_PAGE}");
    let _ = crate::app::platform::open_path_in_default_app(Path::new(&url));
}

/// Which installer this running copy should be updated with.
pub(crate) fn current_install_variant() -> InstallVariant {
    let legacy = cfg!(riv_legacy_build);
    let bundled = bundled_gstreamer_beside_exe();
    match (legacy, bundled) {
        (false, true) => InstallVariant::ModernBundled,
        (false, false) => InstallVariant::ModernSeparate,
        (true, true) => InstallVariant::LegacyBundled,
        (true, false) => InstallVariant::LegacySeparate,
    }
}

/// Whether a GStreamer runtime sits beside this exe (bundled installers target
/// `$INSTDIR/gstreamer`, which startup discovery reads): true when `lib/gstreamer-1.0` is a
/// dir or `bin/gstreamer-1.0-0.dll` is a file under it.
fn bundled_gstreamer_beside_exe() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let Some(directory) = exe.parent() else {
        return false;
    };
    let runtime = directory.join("gstreamer");
    runtime.join("lib").join("gstreamer-1.0").is_dir()
        || runtime.join("bin").join("gstreamer-1.0-0.dll").is_file()
}

/// The installer a release publishes for `version` and `variant`.
fn installer_name(version: &str, variant: InstallVariant) -> String {
    format!(
        "rust-image-viewer_{version}_x64-setup{}.exe",
        variant.suffix()
    )
}

/// The address of one release's installer, which is the release the version
/// names rather than the newest one.
fn installer_path(version: &str, variant: InstallVariant) -> String {
    format!(
        "{RELEASE_PATH}/v{version}/{}",
        installer_name(version, variant)
    )
}

/// Pre-0.5.7 releases published the legacy-separate installer as
/// `-setup-no-gstreamer-legacy.exe` (renamed in 0.5.7); `fetch_installer_body` retries this
/// URL for the legacy-separate variant when the current name is missing.
fn pre_rename_legacy_separate_path(version: &str) -> String {
    format!(
        "{RELEASE_PATH}/v{version}/rust-image-viewer_{version}_x64-setup-no-gstreamer-legacy.exe"
    )
}

/// Fetch the installer for a release, answering with the file it is in, ready to
/// be run.
fn fetch_installer(version: &str) -> Option<PathBuf> {
    let directory = installer_dir();
    fs::create_dir_all(&directory).ok()?;

    let installer = directory.join(INSTALLER_FILE);
    if fetch_installer_body(&installer, version).is_none() {
        let _ = fs::remove_file(&installer);
        return None;
    }

    Some(installer)
}

/// Write the installer's body to `path`, answering only where what arrived is a
/// whole file: the length the response promised, a size this app's installer
/// has, and the two bytes a Windows executable opens with.
fn fetch_installer_body(path: &Path, version: &str) -> Option<u64> {
    let variant = current_install_variant();
    let mut reply = http::request(RELEASE_HOST, &installer_path(version, variant));
    // Pre-0.5.7 releases only published the legacy-separate asset under the old suffix.
    if reply.is_none() && variant == InstallVariant::LegacySeparate {
        reply = http::request(RELEASE_HOST, &pre_rename_legacy_separate_path(version));
    }
    let reply = reply?;

    let total = reply.length.unwrap_or(0);
    DOWNLOAD_TOTAL.store(total, Ordering::Relaxed);

    let mut file = File::create(path).ok()?;
    let mut written = 0u64;
    let mut chunk = vec![0u8; READ_CHUNK_BYTES as usize];

    loop {
        let read = reply.read_chunk(&mut chunk)?;
        if read == 0 {
            break;
        }
        file.write_all(&chunk[..read]).ok()?;
        written += read as u64;
        DOWNLOADED.store(written, Ordering::Relaxed);
    }

    file.flush().ok()?;

    if let Some(length) = reply.length {
        if length != written {
            return None;
        }
    }

    (written >= MIN_INSTALLER_BYTES && starts_with_mz(path)).then_some(written)
}

/// Where the installer is written: this app's own folder under the temp folder.
fn installer_dir() -> PathBuf {
    std::env::temp_dir().join("rust-image-viewer")
}

/// Newest release version from `version.txt` (reads at most 4 KiB; invalid UTF-8 -> `None`).
fn published_version() -> Option<String> {
    let body = http::request(RELEASE_HOST, &format!("{LATEST_PATH}/{VERSION_ASSET}"))?
        .read_all(4 * 1024)?;
    String::from_utf8(body).ok()
}

/// Parse and normalize `version.txt` content, stripping a single leading `v`/`V`
/// so stored release versions never produce `vv` in `installer_path`.
fn newer_release_from_text(text: &str, running: &str) -> Option<String> {
    let trimmed = text.trim();
    is_newer(trimmed, running).then(|| {
        trimmed
            .strip_prefix(['v', 'V'])
            .unwrap_or(trimmed)
            .to_owned()
    })
}

/// Whether `published` is offerable: a parseable three-part version newer than `running`.
/// A hyphen in `running` marks a pre-release of the bare version it names, so the stable
/// release ending that cycle is offered (equal version counts as newer) while the previous
/// release is not a step backwards.
fn is_newer(published: &str, running: &str) -> bool {
    let Some(published) = parse_version(published) else {
        return false;
    };

    let (release, pre_release) = match running.split_once('-') {
        Some((release, _)) => (parse_version(release).unwrap_or((0, 0, 0)), true),
        None => (parse_version(running).unwrap_or((0, 0, 0)), false),
    };

    published > release || (published == release && pre_release)
}

/// Three dot-separated `u32`s (optional leading `v`/`V`, exactly three parts).
fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let text = text.trim();
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);

    let mut parts = text.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;

    parts.next().is_none().then_some((major, minor, patch))
}

/// Whether a file opens with the two bytes every Windows executable does. It is
/// not a signature — what makes the download trustworthy is the HTTPS connection
/// — but it does catch a download that is a page rather than a program.
fn starts_with_mz(path: &Path) -> bool {
    let mut signature = [0u8; 2];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut signature))
        .is_ok()
        && &signature == b"MZ"
}

#[cfg(target_os = "windows")]
mod http {
    use super::*;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Networking::WinHttp::{
        WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
        WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_FLAG_SECURE, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_FLAG_NUMBER64, WINHTTP_QUERY_STATUS_CODE,
    };

    /// Owned non-null WinHTTP handle, closed exactly once on drop.
    struct Handle(*mut c_void);

    impl Handle {
        fn new(raw: *mut c_void) -> Option<Self> {
            (!raw.is_null()).then_some(Handle(raw))
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a non-null HINTERNET from a successful WinHttpOpen/Connect/
            // OpenRequest (Handle::new rejects null), exclusively owned by this Handle;
            // Drop runs once and is the only close path, so the handle is closed exactly once.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }

    /// A response ready to be read: the request, the handles it hangs off (fields drop in
    /// declaration order: request, then connect, then session), and the Content-Length if sent.
    pub(super) struct Reply {
        request: Handle,
        _connect: Handle,
        _session: Handle,
        pub(super) length: Option<u64>,
    }

    /// Ask one host for one path over HTTPS (port 443, `WINHTTP_FLAG_SECURE`; WinHTTP follows
    /// redirects itself; timeouts 5/5/5/10s). A non-200 response returns `None`.
    pub(super) fn request(host: &str, path: &str) -> Option<Reply> {
        let agent = wide(USER_AGENT);
        let host = wide(host);
        let target = wide(path);

        // SAFETY: `agent`/`host`/`target` are NUL-terminated UTF-16 buffers alive through
        // the block; `w!("GET")` is a static NUL-terminated string; null PCWSTRs and
        // null extra params are documented optionals. Returned HINTERNETs are wrapped in
        // `Handle` immediately (null -> `?`), keeping parents alive while used and closing
        // every handle on early return. Out params are initialized stack locals with `size`
        // in bytes and `index = 0`; status is u32 with FLAG_NUMBER, length is u64 with
        // FLAG_NUMBER64, and a failed length query yields `None`.
        unsafe {
            let session = Handle::new(WinHttpOpen(
                PCWSTR(agent.as_ptr()),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;

            let _ = WinHttpSetTimeouts(session.0, 5_000, 5_000, 5_000, 10_000);

            let connect = Handle::new(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), 443, 0))?;

            let request = Handle::new(WinHttpOpenRequest(
                connect.0,
                w!("GET"),
                PCWSTR(target.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ))?;

            WinHttpSendRequest(request.0, None, None, 0, 0, 0).ok()?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut()).ok()?;

            let mut status = 0u32;
            let mut size = std::mem::size_of::<u32>() as u32;
            let mut index = 0u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut size,
                &mut index,
            )
            .ok()?;

            if status != 200 {
                return None;
            }

            let mut length = 0u64;
            let mut size = std::mem::size_of::<u64>() as u32;
            let mut index = 0u32;
            let length = WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
                PCWSTR::null(),
                Some(&mut length as *mut u64 as *mut c_void),
                &mut size,
                &mut index,
            )
            .is_ok()
            .then_some(length);

            Some(Reply {
                request,
                _connect: connect,
                _session: session,
                length,
            })
        }
    }

    impl Reply {
        /// The whole body, where it is no longer than the caller allows.
        pub(super) fn read_all(&self, cap: usize) -> Option<Vec<u8>> {
            let mut body = Vec::new();
            let mut chunk = vec![0u8; 4 * 1024];

            loop {
                let read = self.read_chunk(&mut chunk)?;
                if read == 0 {
                    return Some(body);
                }
                if body.len() + read > cap {
                    return None;
                }
                body.extend_from_slice(&chunk[..read]);
            }
        }

        /// One read of whatever the connection has, waiting for it when it has
        /// nothing yet.
        pub(super) fn read_chunk(&self, chunk: &mut [u8]) -> Option<usize> {
            let mut available = 0u32;

            // SAFETY: `self.request.0` is the live non-null request HINTERNET owned by
            // `Reply` (closed only in its Drop); `&mut available`/`&mut read` are valid u32
            // out slots; `chunk` is an exclusive initialized slice, `wanted <= chunk.len()`
            // fits its u32 length (callers use <= 64 KiB chunks), so WinHttpReadData writes
            // at most `wanted` bytes and callers only expose `read <= wanted` bytes.
            unsafe {
                WinHttpQueryDataAvailable(self.request.0, &mut available).ok()?;

                if available == 0 {
                    return Some(0);
                }

                let mut read = 0u32;
                let wanted = available.min(chunk.len() as u32);

                WinHttpReadData(
                    self.request.0,
                    chunk.as_mut_ptr() as *mut c_void,
                    wanted,
                    &mut read,
                )
                .ok()?;

                Some(read as usize)
            }
        }
    }

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(not(target_os = "windows"))]
mod http {
    use super::*;

    pub(super) struct Reply {
        pub(super) length: Option<u64>,
    }

    pub(super) fn request(_host: &str, _path: &str) -> Option<Reply> {
        None
    }

    impl Reply {
        pub(super) fn read_all(&self, _cap: usize) -> Option<Vec<u8>> {
            None
        }

        pub(super) fn read_chunk(&self, _chunk: &mut [u8]) -> Option<usize> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The gate at launch: the stamp the last run left decides how long the next
    /// check waits, so a relaunch inside the interval asks nothing.
    #[test]
    fn a_launch_inside_the_interval_waits_out_the_rest_of_it() {
        // The shipped default is a six-hour interval.
        let mut config = crate::config::Config::default();

        // Never checked: due now.
        assert!(time_until_check(&config).is_zero());

        let now = unix_now();
        config.state_last_update_check_unix = Some(now - 2 * 3600);
        let left = time_until_check(&config).as_secs_f64();
        assert!((left - 4.0 * 3600.0).abs() < 5.0, "{left}");

        // Older than the interval: due now.
        config.state_last_update_check_unix = Some(now - 7 * 3600);
        assert!(time_until_check(&config).is_zero());

        // A clock that moved backwards is not an excuse to check on every launch.
        config.state_last_update_check_unix = Some(now + 3600);
        let left = time_until_check(&config).as_secs_f64();
        assert!((left - 6.0 * 3600.0).abs() < 5.0, "{left}");

        // A shortened interval reaches the wait already running, not just the next one.
        config.update_check_interval_hours = 1;
        config.state_last_update_check_unix = Some(now - 2 * 3600);
        assert!(time_until_check(&config).is_zero());
    }

    #[test]
    fn a_version_is_the_three_numbers_it_is_made_of() {
        assert_eq!(parse_version("0.4.8"), Some((0, 4, 8)));
        assert_eq!(parse_version("v0.5.0"), Some((0, 5, 0)));
        assert_eq!(parse_version(" 1.10.2\n"), Some((1, 10, 2)));
        assert!(parse_version(env!("CARGO_PKG_VERSION")).is_some());
    }

    #[test]
    fn anything_else_is_not_a_version() {
        assert_eq!(parse_version("0.4"), None);
        assert_eq!(parse_version("0.4.8-beta"), None);
        assert_eq!(parse_version("main"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("v"), None);
    }

    /// The host answers, and a redirect is followed to the release it names. Run
    /// it by hand: `cargo test -- --ignored`.
    #[test]
    #[ignore = "asks the network"]
    fn a_release_page_answers() {
        assert!(http::request(RELEASE_HOST, LATEST_PAGE).is_some());
    }

    #[test]
    fn a_release_is_newer_only_when_it_is() {
        let newer = |published: &str| is_newer(published, "0.4.8");

        assert!(newer("0.4.9"));
        assert!(newer("0.5.0"));
        assert!(newer("1.0.0"));
        assert!(!newer("0.4.8"));
        assert!(!newer("0.4.7"));
    }

    #[test]
    fn a_pre_release_build_is_brought_back_onto_the_release_it_names() {
        assert!(is_newer("0.5.0", "0.5.0-rc.1"));
        assert!(is_newer("0.5.1", "0.5.0-rc.1"));
        assert!(!is_newer("0.4.9", "0.5.0-rc.1"));
        assert!(!is_newer("0.5.0", "0.5.0"));
    }

    /// The installer is asked for in the release its version names, under the
    /// name the packager gave that file there, and the variant decides which of
    /// the four names it is.
    #[test]
    fn every_variant_is_addressed_by_its_own_release_name() {
        assert_eq!(
            installer_path("0.5.0", InstallVariant::ModernBundled),
            "/cosmokud/rust-image-viewer/releases/download/v0.5.0/\
             rust-image-viewer_0.5.0_x64-setup.exe"
        );
        assert_eq!(
            installer_name("0.5.0", InstallVariant::ModernSeparate),
            "rust-image-viewer_0.5.0_x64-setup-no-gstreamer.exe"
        );
        assert_eq!(
            installer_name("0.5.0", InstallVariant::LegacyBundled),
            "rust-image-viewer_0.5.0_x64-setup-legacy.exe"
        );
        assert_eq!(
            installer_name("0.5.0", InstallVariant::LegacySeparate),
            "rust-image-viewer_0.5.0_x64-setup-legacy-no-gstreamer.exe"
        );
        assert_eq!(
            pre_rename_legacy_separate_path("0.5.0"),
            "/cosmokud/rust-image-viewer/releases/download/v0.5.0/\
             rust-image-viewer_0.5.0_x64-setup-no-gstreamer-legacy.exe"
        );
    }

    #[test]
    fn newer_release_strips_leading_v_prefix_for_installer_path() {
        assert_eq!(
            newer_release_from_text("v0.5.0\n", "0.4.8"),
            Some("0.5.0".to_string())
        );
        assert_eq!(
            newer_release_from_text(" V0.5.0 \r\n", "0.4.8"),
            Some("0.5.0".to_string())
        );
        assert_eq!(
            newer_release_from_text("0.5.0", "0.4.8"),
            Some("0.5.0".to_string())
        );
        assert_eq!(newer_release_from_text("vv0.5.0", "0.4.8"), None);
        assert_eq!(newer_release_from_text("v0.4.8", "0.4.8"), None);

        let offered = newer_release_from_text("v0.5.0", "0.4.8").unwrap();
        let path = installer_path(&offered, InstallVariant::ModernBundled);
        assert!(
            !path.contains("/vv"),
            "installer_path must never contain double v: {path}"
        );
        assert_eq!(
            path,
            "/cosmokud/rust-image-viewer/releases/download/v0.5.0/\
             rust-image-viewer_0.5.0_x64-setup.exe"
        );
    }

    #[test]
    fn finish_download_publishes_outcome_before_clearing_downloading() {
        // Success path: READY is visible as soon as DOWNLOADING becomes false.
        clear_error();
        let _ = take_ready_installer();
        DOWNLOADING.store(true, Ordering::SeqCst);
        let sample = PathBuf::from("rust-image-viewer-setup.exe");
        finish_download(Some(sample.clone()));
        assert!(!is_downloading());
        assert_eq!(take_ready_installer(), Some(sample));
        assert_eq!(error(), None);

        // Failure path: ERROR is visible as soon as DOWNLOADING becomes false.
        DOWNLOADING.store(true, Ordering::SeqCst);
        finish_download(None);
        assert!(!is_downloading());
        assert_eq!(take_ready_installer(), None);
        assert!(error().is_some());

        // Leave global state clean for any subsequent tests.
        clear_error();
    }
}
