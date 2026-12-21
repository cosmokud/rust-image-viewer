$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $repoRoot

. (Join-Path $repoRoot "scripts\gstreamer-runtime.ps1")

$manifestDirName = "LICENSES"
$manifestPath = Join-Path $repoRoot "$manifestDirName\THIRD-PARTY.md"
$sectionBegin = "<!-- gstreamer-runtime:begin -->"
$sectionEnd = "<!-- gstreamer-runtime:end -->"
$dxcSectionBegin = "<!-- dxc-runtime:begin -->"
$dxcSectionEnd = "<!-- dxc-runtime:end -->"
$jpegSectionBegin = "<!-- libjpeg-turbo:begin -->"
$jpegSectionEnd = "<!-- libjpeg-turbo:end -->"

# Every third-party text lives under LICENSES/, so the manifest's links stay relative to it:
# notices/ carries what crates ship (cargo-tribute's `notices-dir`), extra/ the texts nothing
# in the dependency tree references. extra/ is a subfolder and not a flat file because
# cargo-tribute prunes any file in LICENSES/ named after an SPDX id it does not itself use
# (verified: a flat LGPL-2.1-or-later.txt is deleted on the next run).
$noticesDir = "$manifestDirName/notices"
$extraDir = "$manifestDirName/extra"
$lgplText = "$extraDir/LGPL-2.1-or-later.txt"
$dxcLicenseText = "$extraDir/DirectXShaderCompiler-LICENSE.txt"
$dxcNoticesText = "$extraDir/DirectXShaderCompiler-ThirdPartyNotices.txt"
$jpegLicenseText = "$extraDir/libjpeg-turbo-LICENSE.md"

function Get-ManifestLink {
    # cargo-tribute emits links relative to the repository root; the manifest sits inside
    # LICENSES/, so everything it points at drops that prefix ("LICENSES/MIT.txt" -> "MIT.txt").
    param(
        [Parameter(Mandatory = $true)]
        [string]$RepoRelative
    )

    $prefix = "$manifestDirName/"
    if ($RepoRelative.StartsWith($prefix)) {
        return $RepoRelative.Substring($prefix.Length)
    }

    return $RepoRelative
}

function Convert-ManifestLinks {
    # Rewrites cargo-tribute's root-relative links to be relative to the manifest's own folder,
    # since the manifest now sits inside it. Runs on the manifest alone and is idempotent, so a
    # rerun stays byte-identical.
    $text = [System.IO.File]::ReadAllText($manifestPath)
    $rewritten = $text

    # The generated intro names the folder from outside it; state it from the inside instead.
    $rewritten = $rewritten.Replace(
        'full texts are in [`LICENSES/`](LICENSES), NOTICE files shipped by dependencies in [`LICENSES/notices/`](LICENSES/notices)',
        'full texts are in this folder, NOTICE files shipped by dependencies in [`notices/`](notices)')

    $rewritten = $rewritten.Replace('](LICENSES/)', '](.)')
    $rewritten = $rewritten.Replace('](LICENSES/', '](')
    $rewritten = $rewritten.Replace('[`LICENSES/', '[`')

    if ($rewritten -ne $text) {
        [System.IO.File]::WriteAllText($manifestPath, $rewritten, (New-Object System.Text.UTF8Encoding($false)))
    }
}

# The runtime's own `License` field is a bare string, not an SPDX expression: this is how
# each one is attributed and which shipped text it points at. `BSD` names no variant and
# the three plugins that declare it do not say which, so both variants ship.
$gstreamerLicenseMap = @{
    "LGPL"    = @{ Spdx = "LGPL-2.1-or-later"; Texts = @($lgplText) }
    "MPL"     = @{ Spdx = "MPL-2.0"; Texts = @("LICENSES/MPL-2.0.txt") }
    "MPL-2.0" = @{ Spdx = "MPL-2.0"; Texts = @("LICENSES/MPL-2.0.txt") }
    "MIT/X11" = @{ Spdx = "MIT"; Texts = @("LICENSES/MIT.txt") }
    "BSD"     = @{ Spdx = "BSD-2-Clause OR BSD-3-Clause"; Texts = @("LICENSES/BSD-2-Clause.txt", "LICENSES/BSD-3-Clause.txt") }
}

function Get-GLibVersion {
    param(
        [Parameter(Mandatory = $true)]
        [string]$GStreamerPrefix
    )

    $versionsFile = Join-Path $GStreamerPrefix "share\versions.txt"
    if (Test-Path -LiteralPath $versionsFile) {
        foreach ($line in Get-Content -LiteralPath $versionsFile) {
            if ($line -match '^glib\s+(\S+)\s*$') {
                return $Matches[1]
            }
        }
    }

    return "version not reported"
}

function Get-PluginGroups {
    param(
        [Parameter(Mandatory = $true)]
        [string]$GStreamerPrefix,

        [Parameter(Mandatory = $true)]
        [object]$Census
    )

    $pluginDir = Join-Path $GStreamerPrefix "lib\gstreamer-1.0"
    if (-not (Test-Path -LiteralPath $pluginDir)) {
        throw "GStreamer plugin directory is missing: $pluginDir"
    }

    # The staged bundle is this directory minus the exclusions, so the notices list it the
    # same way rather than from gst-inspect alone: plugins that register no elements print
    # no section there and would otherwise drop out of the notices entirely.
    $groups = @{}
    $dlls = Get-ChildItem -LiteralPath $pluginDir -Filter "*.dll" -File
    foreach ($file in $dlls) {
        $excluded = $false
        foreach ($excludedDll in $GStreamerExcludedPluginDlls) {
            if ($file.Name -ieq $excludedDll) {
                $excluded = $true
            }
        }
        if ($excluded) {
            continue
        }

        $entry = $Census.ByDll[$file.Name]
        if (-not $entry) {
            $license = "not reported"
            $label = $file.Name
        }
        else {
            $license = $entry.License
            $label = $entry.Name
        }
        if (-not $license) {
            $license = "not reported"
        }

        if (-not $groups.ContainsKey($license)) {
            $groups[$license] = New-Object System.Collections.ArrayList
        }
        [void]$groups[$license].Add($label)
    }

    $result = @()
    foreach ($license in $groups.Keys) {
        $result += [pscustomobject]@{
            License = $license
            Labels  = @($groups[$license] | Sort-Object)
        }
    }

    return $result
}

function New-GStreamerSection {
    param(
        [Parameter(Mandatory = $true)]
        [string]$GStreamerPrefix,

        [Parameter(Mandatory = $true)]
        [object]$Census
    )

    # A stale exclusion list would quietly stop dropping a plugin that went GPL.
    foreach ($excludedDll in $GStreamerExcludedPluginDlls) {
        $entry = $Census.ByDll[$excludedDll]
        if (-not $entry) {
            Write-Warning "Excluded plugin not in this runtime (exclusion is inert): $excludedDll"
            continue
        }
        if ($entry.License -ne "GPL") {
            throw "build-installers.ps1 excludes $excludedDll, but the runtime declares it '$($entry.License)'."
        }
    }

    $groups = @(Get-PluginGroups -GStreamerPrefix $GStreamerPrefix -Census $Census |
        Sort-Object -Property @{ Expression = { $_.Labels.Count }; Descending = $true }, @{ Expression = { $_.License }; Descending = $false })

    $version = $Census.Version
    if (-not $version) {
        $version = "version not reported"
    }
    $glibVersion = Get-GLibVersion -GStreamerPrefix $GStreamerPrefix

    $excludedNames = @()
    foreach ($excludedDll in $GStreamerExcludedPluginDlls) {
        $entry = $Census.ByDll[$excludedDll]
        if ($entry) {
            $excludedNames += $entry.Name
        }
    }

    $lines = @(
        $sectionBegin,
        "## GStreamer runtime (bundled installer)",
        "",
        "The bundled-GStreamer installer carries a GStreamer runtime under ``gstreamer\`` beside",
        "the executable, and the app prefers it over a system-wide install. Versions and plugin",
        "lists below are read from that runtime. Generated by ``generate-attribution.ps1``; do not edit.",
        "",
        "- [GStreamer $version](https://gstreamer.freedesktop.org/) -- ``LGPL-2.1-or-later`` -- [``$(Get-ManifestLink $lgplText)``]($(Get-ManifestLink $lgplText))",
        "- [GLib $glibVersion](https://gitlab.gnome.org/GNOME/glib) -- ``LGPL-2.1-or-later`` -- [``$(Get-ManifestLink $lgplText)``]($(Get-ManifestLink $lgplText))",
        ""
    )

    if ($excludedNames.Count -gt 0) {
        $quoted = ($excludedNames | ForEach-Object { "``$_``" }) -join ", "
        $lines += "The runtime's GPL plugins ($quoted) are not shipped:"
        $lines += "``build-installers.ps1`` copies every other plugin DLL. Each plugin below ships as"
        $lines += "one ``gst*.dll`` in ``gstreamer\lib\gstreamer-1.0\``, grouped by the license it"
        $lines += "declares to ``gst-inspect-1.0``."
        $lines += ""
    }

    $referencedTexts = @($lgplText)
    foreach ($group in $groups) {
        $count = $group.Labels.Count
        $lines += "### $($group.License) ($count)"
        $lines += ""

        $mapping = $gstreamerLicenseMap[$group.License]
        if ($mapping) {
            $textRefs = @()
            foreach ($text in $mapping.Texts) {
                $link = Get-ManifestLink $text
                $textRefs += "[``$link``]($link)"
                $referencedTexts += $text
            }
            $lines += "License: ``$($mapping.Spdx)`` -- $($textRefs -join ", ")"
        }
        elseif ($group.License -eq "not reported") {
            $lines += "No license is reported: these DLLs register no elements, so ``gst-inspect-1.0``"
            $lines += "prints neither their plugin details nor their license. Listed by file name."
        }
        else {
            $lines += "Upstream declares these as ``$($group.License)``, which names no license text;"
            $lines += "listed as declared so the source module can be traced upstream."
        }
        $lines += ""

        foreach ($label in $group.Labels) {
            $lines += "- $label"
        }
        $lines += ""
    }

    while ($lines.Count -gt 0 -and $lines[$lines.Count - 1] -eq "") {
        $lines = $lines[0..($lines.Count - 2)]
    }
    $lines += $sectionEnd

    $missing = @()
    foreach ($text in ($referencedTexts | Sort-Object -Unique)) {
        if (-not (Test-Path -LiteralPath (Join-Path $repoRoot $text))) {
            $missing += $text
        }
    }
    if ($missing.Count -gt 0) {
        throw "Missing license texts referenced by the GStreamer section: $($missing -join ", ")"
    }

    return $lines
}

function New-DxcSection {
    # Release builds enable wgpu's `static-dxc` feature, which links the DirectX Shader
    # Compiler statically through the `mach-dxcompiler-rs` crate's prebuilt
    # `machdxcompiler.lib`. The crate is attributed by cargo-tribute; the compiler binary it
    # links carries Microsoft's and upstream's notices, which no crate declares, so they
    # ship under extra/ the same way GStreamer's LGPL text does.
    $referencedTexts = @($dxcLicenseText, $dxcNoticesText)

    $missing = @()
    foreach ($text in $referencedTexts) {
        if (-not (Test-Path -LiteralPath (Join-Path $repoRoot $text))) {
            $missing += $text
        }
    }
    if ($missing.Count -gt 0) {
        throw "Missing license texts referenced by the DirectX Shader Compiler section: $($missing -join ", ")"
    }

    $licenseLink = Get-ManifestLink $dxcLicenseText
    $noticesLink = Get-ManifestLink $dxcNoticesText

    return @(
        $dxcSectionBegin,
        "## DirectX Shader Compiler (statically linked)",
        "",
        "Release builds enable ``wgpu``'s ``static-dxc`` feature, which links the DirectX",
        "Shader Compiler statically into the executable through the ``mach-dxcompiler-rs``",
        "crate's prebuilt ``machdxcompiler.lib`` ([mach-dxcompiler](https://github.com/hexops/mach-dxcompiler),",
        "a fork of Microsoft's [DirectX Shader Compiler](https://github.com/microsoft/DirectXShaderCompiler)).",
        "Generated by ``generate-attribution.ps1``; do not edit.",
        "",
        "- [DirectX Shader Compiler](https://github.com/microsoft/DirectXShaderCompiler) -- ``NCSA`` -- [``$licenseLink``]($licenseLink), [``$noticesLink``]($noticesLink)",
        "- [mach-dxcompiler](https://github.com/hexops/mach-dxcompiler) -- ``Apache-2.0 OR MIT`` -- Copyright 2021 Hexops Contributors -- [``Apache-2.0.txt``](Apache-2.0.txt), [``MIT.txt``](MIT.txt)",
        $dxcSectionEnd
    )
}

function New-LibJpegTurboSection {
    # `turbojpeg` is a default Cargo feature, so the executable statically links
    # libjpeg-turbo (vendored by `turbojpeg-sys` and built with its x86 SIMD kernels). The
    # crates are attributed by cargo-tribute, but the C library's own IJG and Modified BSD
    # terms are not a crate's declared license, so its LICENSE.md ships under extra/ the same
    # way GStreamer's LGPL text does.
    $referencedTexts = @(
        $jpegLicenseText,
        "$manifestDirName/IJG.txt",
        "$manifestDirName/BSD-3-Clause.txt",
        "$manifestDirName/Zlib.txt"
    )

    $missing = @()
    foreach ($text in $referencedTexts) {
        if (-not (Test-Path -LiteralPath (Join-Path $repoRoot $text))) {
            $missing += $text
        }
    }
    if ($missing.Count -gt 0) {
        throw "Missing license texts referenced by the libjpeg-turbo section: $($missing -join `", `")"
    }

    $licenseLink = Get-ManifestLink $jpegLicenseText
    $ijgLink = Get-ManifestLink "$manifestDirName/IJG.txt"
    $bsdLink = Get-ManifestLink "$manifestDirName/BSD-3-Clause.txt"
    $zlibLink = Get-ManifestLink "$manifestDirName/Zlib.txt"

    return @(
        $jpegSectionBegin,
        "## libjpeg-turbo (statically linked)",
        "",
        "``turbojpeg`` is a default Cargo feature, so the executable links ``libjpeg-turbo``",
        "statically through the ``turbojpeg`` and ``turbojpeg-sys`` crates, which vendor and",
        "build it with its x86 SIMD kernels.",
        "Generated by ``generate-attribution.ps1``; do not edit.",
        "",
        "- [libjpeg-turbo](https://github.com/libjpeg-turbo/libjpeg-turbo) -- ``IJG`` and ``BSD-3-Clause`` (SIMD kernels ``Zlib``) -- Copyright (C) 2009-2024 D. R. Commander; Copyright (C) 2015 Viktor Szathm$([char]0xE1)ry; Copyright (C) 1991-1998 Thomas G. Lane -- [``$licenseLink``]($licenseLink), [``$ijgLink``]($ijgLink), [``$bsdLink``]($bsdLink), [``$zlibLink``]($zlibLink)",
        "",
        "This software is based in part on the work of the Independent JPEG Group.",
        $jpegSectionEnd
    )
}

function Write-ManifestSection {
    param(
        # not Mandatory: PowerShell 5.1 refuses to bind a mandatory [string[]] whose
        # blank separator lines are empty strings
        [string[]]$SectionLines
    )

    $existing = ""
    if (Test-Path -LiteralPath $manifestPath) {
        $existing = [System.IO.File]::ReadAllText($manifestPath)
    }

    # cargo-tribute rewrites the whole manifest, so its output stays untouched here: only
    # everything from our own marker onwards is replaced, which keeps reruns byte-identical.
    $cut = $existing.IndexOf($sectionBegin)
    if ($cut -ge 0) {
        $existing = $existing.Substring(0, $cut)
    }

    $text = $existing.TrimEnd() + "`n`n" + ($SectionLines -join "`n") + "`n"
    [System.IO.File]::WriteAllText($manifestPath, $text, (New-Object System.Text.UTF8Encoding($false)))
}

# LICENSES/ (texts, notices/, manifest) is generated from the dependency tree rather than
# kept by hand, so this is what refreshes it along with the sections for the GStreamer
# runtime the bundled installer ships, the statically linked DirectX Shader Compiler and
# the statically linked libjpeg-turbo: run it after anything changes Cargo.lock or that
# runtime, and commit what it writes. The script is idempotent, so a second run on a current
# checkout reports nothing to commit -- that, not `cargo tribute --check`, is the gate to
# use: the check compares against the unrewritten manifest and always reports it as stale.
if (-not (Get-Command cargo-tribute -ErrorAction SilentlyContinue)) {
    Write-Host "cargo-tribute not found. Installing with cargo..."
    cargo install cargo-tribute --locked
    if ($LASTEXITCODE -ne 0) {
        exit $LASTEXITCODE
    }
}

Write-Host "Generating third-party attribution..."
cargo tribute
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}
Convert-ManifestLinks

# cargo-tribute only writes what the dependency tree declares: the LGPL text GStreamer and
# GLib are attributed with is not a crate's license, so it is kept here and restored if a
# run ever removes it.
$lgplSource = Join-Path $repoRoot $lgplText
if (-not (Test-Path -LiteralPath $lgplSource)) {
    throw "Missing license text referenced by the GStreamer section: $lgplText"
}

Write-Host "Generating GStreamer runtime attribution..."
$gstPrefix = Resolve-GStreamerPrefix -CandidateRoot $null
$census = Get-GStreamerPluginCensus -GStreamerPrefix $gstPrefix
$section = New-GStreamerSection -GStreamerPrefix $gstPrefix -Census $census
Write-Host "Generating DirectX Shader Compiler attribution..."
$section += New-DxcSection
Write-Host "Generating libjpeg-turbo attribution..."
$section += New-LibJpegTurboSection
Write-ManifestSection -SectionLines $section

$changed = git status --short -- LICENSES

if ($changed) {
    Write-Host ""
    Write-Host "Changed, and to be committed:"
    $changed | ForEach-Object { Write-Host (" " + $_) }
}
else {
    Write-Host "Already current; nothing to commit."
}
