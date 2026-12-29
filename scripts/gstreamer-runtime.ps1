# Shared by build-installers.ps1 (stages the runtime) and generate-attribution.ps1 (reports
# what ships): both must agree on the GStreamer prefix and exclusion lists, so neither keeps
# its own copy.

# Six GPL plugins in the 1.28 set: DVD source/playback (gstdvdread, gstresindvd), H.264/H.265
# encoders (gstx264, gstx265), AC-3/DTS audio decoders (gsta52dec, gstdtsdec). None is required
# by the player's pipeline (src/video_player/: playbin/playbin3 + d3d12 decode, zero-copy video
# sink, audio converters) or the required staged set in build-installers.ps1. Dropping them
# keeps the bundle LGPL-only, which an MIT-licensed installer can redistribute;
# Stage-GStreamerBundle copies every other plugin DLL and drops `$GStreamerExcludedLibraryDlls`
# from bin/.
$GStreamerExcludedPluginDlls = @(
    "gsta52dec.dll"   # a52dec   AC-3 decoder
    "gstdtsdec.dll"   # dtsdec   DTS decoder
    "gstdvdread.dll"  # dvdread  DVD source
    "gstresindvd.dll" # resindvd DVD playback
    "gstx264.dll"     # x264     H.264 encoder
    "gstx265.dll"     # x265     H.265 encoder
)

# Support libraries loaded only by those plugins: leaving them in bin/ would still ship GPL
# binaries (x264/x265 are GPL-2.0+; dvdread/dvdnav are GPL-2.0-or-later), and nothing else in
# the runtime imports them -- avcodec-61.dll does not (checked by scanning every staged DLL's
# imports for these names).
$GStreamerExcludedLibraryDlls = @(
    "x264-164.dll"  # x264
    "x265.dll"      # x265
    "dvdnav-4.dll"  # libdvdnav
    "dvdread-8.dll" # libdvdread
)

function Resolve-GStreamerPrefix {
    param(
        [string]$CandidateRoot
    )

    $roots = @()
    if ($CandidateRoot) {
        $roots += $CandidateRoot
    }
    if ($env:GSTREAMER_1_0_ROOT_X86_64) {
        $roots += $env:GSTREAMER_1_0_ROOT_X86_64
    }
    if ($env:GSTREAMER_1_0_ROOT_MSVC_X86_64) {
        $roots += $env:GSTREAMER_1_0_ROOT_MSVC_X86_64
    }

    foreach ($root in $roots) {
        try {
            $resolved = (Resolve-Path -LiteralPath $root).Path
            if (Test-Path -LiteralPath (Join-Path $resolved "bin\gstreamer-1.0-0.dll")) {
                return $resolved
            }
        }
        catch {
        }
    }

    $gstInspectCmd = Get-Command "gst-inspect-1.0.exe" -ErrorAction SilentlyContinue
    if (-not $gstInspectCmd) {
        throw "gst-inspect-1.0.exe was not found on PATH. Install/setup GStreamer first."
    }

    $gstBinDir = Split-Path -Parent $gstInspectCmd.Source
    $gstPrefix = Split-Path -Parent $gstBinDir
    if (-not (Test-Path -LiteralPath (Join-Path $gstPrefix "bin\gstreamer-1.0-0.dll"))) {
        throw "Detected GStreamer prefix is missing bin\gstreamer-1.0-0.dll: $gstPrefix"
    }

    return $gstPrefix
}

# Plugin details only, keyed by plugin DLL: `gst-inspect -a` repeats a plugin's section for
# every element it registers and prefixes each line with "<element>: ". Fields are
# column-aligned, so name and value are separated by two or more spaces. Plugins registering no
# elements (typefindfunctions, tracers, ...) print no section and stay absent from the map.
function Get-GStreamerPluginCensus {
    param(
        [Parameter(Mandatory = $true)]
        [string]$GStreamerPrefix
    )

    $gstInspect = Join-Path $GStreamerPrefix "bin\gst-inspect-1.0.exe"
    if (-not (Test-Path -LiteralPath $gstInspect)) {
        throw "gst-inspect-1.0.exe is missing from the detected GStreamer prefix: $gstInspect"
    }

    # gst-inspect warns on stderr about plugins it cannot load; redirected native stderr becomes
    # a terminating error under $ErrorActionPreference = "Stop", hence the temporary "Continue".
    $previousPreference = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    $lines = & $gstInspect -a 2>$null
    $exitCode = $LASTEXITCODE
    $ErrorActionPreference = $previousPreference

    if ($exitCode -ne 0) {
        throw "gst-inspect-1.0 -a failed with exit code $exitCode (prefix: $GStreamerPrefix)"
    }

    $byDll = @{}
    $version = $null
    $current = $null
    $inDetails = $false

    $flush = {
        if ($current -and $current.ContainsKey("Name")) {
            $dll = ""
            if ($current.ContainsKey("Filename")) {
                $dll = [System.IO.Path]::GetFileName($current["Filename"])
            }
            # "(null)" is gst-inspect's Filename for a plugin linked into the core library rather
            # than a DLL of its own; core attribution covers it and the bundle has no separate file
            # to list.
            if ($dll -and $dll -ne "(null)") {
                $license = ""
                if ($current.ContainsKey("License")) {
                    $license = $current["License"]
                }
                $module = ""
                if ($current.ContainsKey("Source module")) {
                    $module = $current["Source module"]
                }
                $byDll[$dll] = [pscustomobject]@{
                    Dll     = $dll
                    Name    = $current["Name"]
                    License = $license
                    Module  = $module
                }
            }
        }
    }

    foreach ($line in $lines) {
        $sep = $line.IndexOf(": ")
        if ($sep -lt 0) {
            continue
        }
        $body = $line.Substring($sep + 2)

        if ($body -eq "Plugin Details:") {
            $current = @{}
            $inDetails = $true
            continue
        }
        if (-not $inDetails) {
            continue
        }
        if ($body.Trim().Length -eq 0) {
            & $flush
            $current = $null
            $inDetails = $false
            continue
        }
        if ($body -match '^\s+(Name|Version|License|Filename|Source module)\s{2,}(\S.*?)\s*$') {
            $field = $Matches[1]
            $value = $Matches[2]
            $current[$field] = $value
            if ($field -eq "Version" -and -not $version) {
                $version = $value
            }
        }
    }
    & $flush

    return [pscustomobject]@{
        Version = $version
        ByDll   = $byDll
    }
}
