//! Build script: stamps `RIV_COMMIT` and `cfg(riv_legacy_build)`, embeds the Windows icon and
//! VersionInfo via winres (MSVC only), and /DELAYLOADs the GStreamer DLLs.

use std::env;
use std::process::{Command, Stdio};

/// Sets `cfg(riv_legacy_build)` when RUSTFLAGS/CARGO_ENCODED_RUSTFLAGS ask for
/// `target-cpu=x86-64-v2` or `generic`; `src/updater.rs` reads the cfg to install the matching
/// legacy artifact. `.cargo/config.toml` sets x86-64-v3 for every build; `build-installers.ps1`
/// builds the legacy set with `RUSTFLAGS`, which replaces that list rather than adding to it.
fn emit_legacy_build_flag() {
    println!("cargo:rustc-check-cfg=cfg(riv_legacy_build)");
    println!("cargo:rerun-if-env-changed=RUSTFLAGS");
    println!("cargo:rerun-if-env-changed=CARGO_ENCODED_RUSTFLAGS");

    let encoded = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let plain = env::var("RUSTFLAGS").unwrap_or_default();
    let flags = format!("{encoded}\u{1f}{plain}");

    if flags.contains("target-cpu=x86-64-v2") || flags.contains("target-cpu=generic") {
        println!("cargo:rustc-cfg=riv_legacy_build");
    }
}

fn main() {
    emit_legacy_build_flag();

    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src");
    // No process-killing here: killing a running app belongs to the scripts that produce the
    // final binary (`scripts/build-release.ps1`, `build-installers.ps1`). A build script cannot
    // tell `cargo test --release` from `cargo build --release` — both arrive as
    // `PROFILE=release` — so killing here would murder the app on tests too.
    // Commit stamp: with a shared target dir (`git config riv.targetDir`), the exe is whichever
    // checkout linked last, and `scripts/build-release.ps1` reads this stamp back
    // (`VersionInfo.Comments`) to reject a foreign one. `cargo:rerun-if-changed=src` above is
    // what re-runs this script on every relink, so the stamp cannot disagree with the crate.
    let commit = the_commit();
    println!("cargo:rustc-env=RIV_COMMIT={commit}");

    // PE icon (Explorer/shortcuts) + VersionInfo via winres; MSVC only. A compile failure is
    // downgraded to a cargo warning.
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=assets/icon.ico");
        let target = env::var("TARGET").unwrap_or_default();
        if target.contains("windows") {
            if target.contains("msvc") {
                let mut res = winres::WindowsResource::new();
                res.set_icon("assets/icon.ico");
                res.set("ProductName", "Rust Image Viewer");
                res.set("FileDescription", "Rust Image Viewer");
                res.set("LegalCopyright", "Copyright 2026");
                // Read back as `(Get-Item <exe>).VersionInfo.Comments` by
                // scripts/build-release.ps1 to detect an exe another checkout linked over.
                res.set("Comments", commit.as_str());
                if let Err(e) = res.compile() {
                    println!("cargo:warning=Failed to embed assets/icon.ico: {}", e);
                }

                // ---- Idle RAM (Windows/MSVC): delay-load the GStreamer DLLs ----
                // Linking gstreamer-sys would otherwise make Windows map every imported DLL at
                // process start even if no video is ever opened. `/DELAYLOAD` moves the map to
                // first call into GStreamer (when a video opens); image/video output is unchanged.
                // `delayimp` (delayimp.lib) provides the load stubs. Any imported DLL missing
                // from the list below still loads eagerly at startup. gstaudio/gstpbutils are
                // listed ahead of any gstreamer-audio/-pbutils dep (none in Cargo.lock today).
                println!("cargo:rustc-link-lib=delayimp");

                // Core GStreamer runtime (gstreamer-sys / -base-sys / -app-sys / -video-sys)
                for dll in [
                    "gstreamer-1.0-0.dll",
                    "gstbase-1.0-0.dll",
                    "gstapp-1.0-0.dll",
                    "gstvideo-1.0-0.dll",
                    "gstaudio-1.0-0.dll",
                    "gstpbutils-1.0-0.dll",
                    // GLib/GObject stack pulled in by the GStreamer crates
                    "glib-2.0-0.dll",
                    "gobject-2.0-0.dll",
                    "gmodule-2.0-0.dll",
                    "gthread-2.0-0.dll",
                    "gio-2.0-0.dll",
                ] {
                    println!("cargo:rustc-link-arg=/DELAYLOAD:{}", dll);
                }
            } else {
                // Non-MSVC Windows target (gnu): no winres PE resource stamping here.
            }
        }
    }
}

/// Commit this build is of (`git rev-parse --short HEAD` from CARGO_MANIFEST_DIR), or
/// `"unknown"` where git can't say (source tarball, git missing/failing). A source tarball
/// still has to build, and a stamp nobody can read must compare unequal to every real HEAD so
/// scripts/build-release.ps1 rebuilds rather than shipping a foreign binary.
fn the_commit() -> String {
    let commit = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default();
    if commit.is_empty() {
        "unknown".to_owned()
    } else {
        commit
    }
}
