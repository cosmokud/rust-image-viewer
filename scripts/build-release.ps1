# Release build that guarantees the exe at the shared target dir is *this* checkout's.
#
# With `git config riv.targetDir` set, every checkout on the machine links into one directory.
# Cargo keys this unit by the checkout's own source path: each checkout keeps its own
# fingerprint, considers it fresh against its own last build, and never relinks. So the single
# `release/rust-image-viewer.exe` there is whoever linked last -- launching it after a
# `cargo build --release` in another tree runs that tree's code.
#
# `build.rs` stamps the commit into the exe's version block, readable as
# `(Get-Item <exe>).VersionInfo.Comments`. If the stamp is not this checkout's HEAD, this script
# dirties this checkout's fingerprint (`src/main.rs` + `build.rs`, see inline comment) and builds.
# After the build it reads the stamp again and throws on mismatch rather than launch a foreign
# exe: an exe that cannot say it is this checkout's is the bug this script exists for.
#
# Stopping a running copy so the link can replace its exe lives here (and in
# `build-installers.ps1`), not `build.rs`: a build script cannot tell this build from
# `cargo test --release`, and tests must not kill the app.
#
# Non-interactive: `cargo metadata` and `git` answer into variables, cargo's output goes to the
# console, and `-Run` starts the verified app in place of a shell one-liner.
[CmdletBinding()]
param(
    # After verification, start the exe. Replaces a `start` shell one-liner.
    [switch]$Run,
    # Everything after the switches goes to `cargo build --release` unchanged.
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$Rest
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
if (Get-Variable -Name PSStyle -ErrorAction SilentlyContinue) {
    $PSStyle.OutputRendering = "PlainText"
}
$env:CARGO_TERM_COLOR = "never"
$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

# Seconds with one decimal and a dot, whatever the machine's culture.
function Format-Elapsed([TimeSpan]$Span) {
    $seconds = $Span.TotalSeconds.ToString("0.0", [System.Globalization.CultureInfo]::InvariantCulture)
    return "$seconds" + "s"
}

# Same answer as build.rs's `the_commit()`, byte for byte: short `git rev-parse --short HEAD`,
# or `unknown` where git cannot say, so a source tarball and a repo agree on the no-commit stamp.
function Get-Commit {
    $commit = $null
    try {
        $commit = & git rev-parse --short HEAD 2>$null
    }
    catch {
        return "unknown"
    }
    if ($LASTEXITCODE -ne 0 -or -not $commit) {
        return "unknown"
    }
    return "$commit".Trim()
}

# Stamp the exe carries, or "" if it is missing: "" never equals HEAD, so a first build is
# dirtied and compiled like a mismatch.
function Get-Stamp([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) {
        return ""
    }
    return "" + (Get-Item -LiteralPath $Path).VersionInfo.Comments
}

# Kill a running copy so the link can replace its exe: Windows will not overwrite a running
# binary, so the link fails with "Access is denied" at the end of the build. Silent when none
# runs (taskkill non-zero), the usual case.
function Stop-RunningApp {
    $null = & taskkill /F /IM rust-image-viewer.exe 2>$null
    if ($LASTEXITCODE -eq 0) {
        Write-Host "build-release: stopped the running rust-image-viewer.exe so the link can replace it"
    }
}

$metadata = & cargo metadata --format-version 1 --no-deps | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
$exe = Join-Path (Join-Path $metadata.target_directory "release") "rust-image-viewer.exe"
$head = Get-Commit
$stamp = Get-Stamp $exe
if ($stamp -ne $head) {
    Write-Host ("build-release: the exe was '{0}' and this checkout is '{1}', so it is rebuilt" -f $stamp, $head)
    # Dirty this checkout's own fingerprint so cargo compiles again: artifact mtime does not count,
    # nor does another checkout's recorded inputs. Touch two files because the stamp is the *build
    # script's* output while the crate only carries it: another checkout's build may have recorded
    # this `build.rs` as unchanged, and recompiling the crate alone would relink the resource of
    # that older script -- an exe with no stamp, the mismatch this block clears.
    (Get-Item -LiteralPath (Join-Path $repoRoot "src\main.rs")).LastWriteTime = Get-Date
    (Get-Item -LiteralPath (Join-Path $repoRoot "build.rs")).LastWriteTime = Get-Date
}
Stop-RunningApp
$clock = [System.Diagnostics.Stopwatch]::StartNew()
& cargo build --release @Rest | Out-Host
$code = $LASTEXITCODE
$clock.Stop()
if ($code -ne 0) {
    Write-Host ("build-release: cargo build --release failed after {0}" -f (Format-Elapsed $clock.Elapsed))
    exit $code
}
$stamp = Get-Stamp $exe
if ($stamp -ne $head) {
    throw ("the build left an exe stamped '{0}' where this checkout is '{1}': it is not this tree's binary, so it is not launched" -f $stamp, $head)
}
Write-Host ("build-release: {0} is '{1}', built in {2}" -f $exe, $stamp, (Format-Elapsed $clock.Elapsed))
if ($Run) {
    Start-Process -FilePath $exe
}
exit 0
