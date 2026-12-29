; Default /SOLID lzma; packager overrides with {{compression}} when set.
!if "{{compression}}" == ""
  SetCompressor /SOLID lzma
!else
  SetCompressor /SOLID "{{compression}}"
!endif

Unicode true

!include MUI2.nsh
!include FileFunc.nsh
!include x64.nsh
!include WordFunc.nsh
!include "FileAssociation.nsh"
!include "StrFunc.nsh"
!include "StrFunc.nsh"
${StrCase}
${StrLoc}

!define MANUFACTURER "{{manufacturer}}"
!define PRODUCTNAME "{{product_name}}"
!define VERSION "{{version}}"
!define VERSIONWITHBUILD "{{version_with_build}}"
!define SHORTDESCRIPTION "{{short_description}}"
!define INSTALLMODE "{{install_mode}}"
!define LICENSE "{{license}}"
!define INSTALLERICON "{{installer_icon}}"
!define SIDEBARIMAGE "{{sidebar_image}}"
!define HEADERIMAGE "{{header_image}}"
!define MAINBINARYNAME "{{main_binary_name}}"
!define MAINBINARYSRCPATH "{{main_binary_path}}"
!define IDENTIFIER "{{identifier}}"
!define COPYRIGHT "{{copyright}}"
!define OUTFILE "{{out_file}}"
!define ARCH "{{arch}}"
!define PLUGINSPATH "{{additional_plugins_path}}"
!define ALLOWDOWNGRADES "{{allow_downgrades}}"
!define DISPLAYLANGUAGESELECTOR "{{display_language_selector}}"
!define UNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${PRODUCTNAME}"
!define MANUPRODUCTKEY "Software\${MANUFACTURER}\${PRODUCTNAME}"
!define LEGACYWIXDISPLAYNAME "Rust Image Viewer"
!define LEGACYWIXPUBLISHER "cosmokud"
!define LEGACYWIXINSTALLDIRHINT "rust-image-viewer"
!define UNINSTALLERSIGNCOMMAND "{{uninstaller_sign_cmd}}"
!define ESTIMATEDSIZE "{{estimated_size}}"

Name "${PRODUCTNAME}"
BrandingText "${COPYRIGHT}"
OutFile "${OUTFILE}"

VIProductVersion "${VERSIONWITHBUILD}"
VIAddVersionKey "ProductName" "${PRODUCTNAME}"
VIAddVersionKey "FileDescription" "${SHORTDESCRIPTION}"
VIAddVersionKey "LegalCopyright" "${COPYRIGHT}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

; Linux-host builds: packager supplies its NSIS plugin dir here (empty on native Windows).
!if "${PLUGINSPATH}" != ""
    !addplugindir "${PLUGINSPATH}"
!endif

!if "${UNINSTALLERSIGNCOMMAND}" != ""
  !uninstfinalize '${UNINSTALLERSIGNCOMMAND}'
!endif

; INSTALLMODE is currentUser / perMachine / both (not "perUser"): currentUser requests user
; level, perMachine requests highest, and both includes MultiUser.nsh below.
!if "${INSTALLMODE}" == "perMachine"
  RequestExecutionLevel highest
!endif

!if "${INSTALLMODE}" == "currentUser"
  RequestExecutionLevel user
!endif

!if "${INSTALLMODE}" == "both"
  !define MULTIUSER_MUI
  !define MULTIUSER_INSTALLMODE_INSTDIR "${PRODUCTNAME}"
  !define MULTIUSER_INSTALLMODE_COMMANDLINE
  !if "${ARCH}" == "x64"
    !define MULTIUSER_USE_PROGRAMFILES64
  !else if "${ARCH}" == "arm64"
    !define MULTIUSER_USE_PROGRAMFILES64
  !endif
  !define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_KEY "${UNINSTKEY}"
  !define MULTIUSER_INSTALLMODE_DEFAULT_REGISTRY_VALUENAME "CurrentUser"
  !define MULTIUSER_INSTALLMODEPAGE_SHOWUSERNAME
  !define MULTIUSER_INSTALLMODE_FUNCTION RestorePreviousInstallLocation
  !define MULTIUSER_EXECUTIONLEVEL Highest
  !include MultiUser.nsh
!endif

!if "${INSTALLERICON}" != ""
  !define MUI_ICON "${INSTALLERICON}"
  ; MUI_UNICON must be set too: the uninstaller is a separate exe and otherwise keeps MUI's stock icon.
  !define MUI_UNICON "${INSTALLERICON}"
!endif

!if "${SIDEBARIMAGE}" != ""
  !define MUI_WELCOMEFINISHPAGE_BITMAP "${SIDEBARIMAGE}"
!endif

!if "${HEADERIMAGE}" != ""
  !define MUI_HEADERIMAGE
  !define MUI_HEADERIMAGE_BITMAP  "${HEADERIMAGE}"
!endif

; Language persists at HKCU\<MANUPRODUCTKEY>\Installer Language (shared with MUI_UNGETLANGUAGE;
; uninstall deletes it from HKCU, so this root must stay HKCU).
!define MUI_LANGDLL_REGISTRY_ROOT "HKCU"
!define MUI_LANGDLL_REGISTRY_KEY "${MANUPRODUCTKEY}"
!define MUI_LANGDLL_REGISTRY_VALUENAME "Installer Language"

; MUI page order is load-bearing: pages render in the order their macros are inserted here.
; MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive hides these wizard pages for /P passive mode (InstFiles still shows).
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_WELCOME

!if "${LICENSE}" != ""
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !insertmacro MUI_PAGE_LICENSE "${LICENSE}"
!endif

!if "${INSTALLMODE}" == "both"
  !define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
  !insertmacro MULTIUSER_PAGE_INSTALLMODE
!endif


; Reinstall page (custom; hides itself when no previous install exists). Register contract shared
; with PageReinstall/PageLeaveReinstall/PageReinstallUpdateSelection/EarlyChecks -- do not renumber:
;   $R5 = "2" same version, "1" different (upgrade/downgrade); $R0 = SemverCompare(VERSION, installed)
;   (0 same, 1 installed older, -1 installed newer); $ReinstallPageCheck = last radio (1 or 2).
Var ReinstallPageCheck
Var LegacyWixDetected
Var LegacyWixUninstallString
Var LegacyWixInstallLocation
Var LegacyWixDisplayVersion
Var LegacyWixProductCode
{{#if file_associations}}
Var RegisterFileAssociationsCheckbox
Var RegisterFileAssociationsState
{{/if}}
Page custom PageReinstall PageLeaveReinstall
; Legacy WiX MSI detection: scan HKCU+HKLM Uninstall keys (native + WOW6432Node) for MSI-shaped
; entries (key is {GUID} or UninstallString contains "MsiExec") whose DisplayName/Publisher/
; InstallLocation hits the LEGACYWIX* hints. Captures UninstallString/InstallLocation/
; DisplayVersion/ProductCode; $R7 is the key name and $R1-$R8 are clobbered.
Function DetectLegacyWixInstall
  StrCpy $LegacyWixDetected 0
  StrCpy $LegacyWixUninstallString ""
  StrCpy $LegacyWixInstallLocation ""
  StrCpy $LegacyWixDisplayVersion ""
  StrCpy $LegacyWixProductCode ""

  StrCpy $R6 0
  legacy_wix_enum_hkcu_native:
    EnumRegKey $R7 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall" $R6
    StrCmp $R7 "" legacy_wix_enum_hkcu_wow_start
    ReadRegStr $R8 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "UninstallString"
    StrCmp $R8 "" legacy_wix_enum_hkcu_native_next
    ${StrLoc} $R2 "$R8" "MsiExec" ">"
    StrCpy $R1 $R7 1
    StrCmp $R1 "{" legacy_wix_hkcu_native_is_msi 0
    StrCmp $R2 "" legacy_wix_enum_hkcu_native_next 0
  legacy_wix_hkcu_native_is_msi:
    ReadRegStr $R5 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "DisplayName"
    ReadRegStr $R4 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "Publisher"
    ReadRegStr $R3 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "InstallLocation"
    ${StrLoc} $R2 "$R5" "${LEGACYWIXDISPLAYNAME}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hkcu_native
    ${StrLoc} $R2 "$R4" "${LEGACYWIXPUBLISHER}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hkcu_native
    ${StrLoc} $R2 "$R3" "${LEGACYWIXINSTALLDIRHINT}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hkcu_native
    Goto legacy_wix_enum_hkcu_native_next
  legacy_wix_match_hkcu_native:
    StrCpy $LegacyWixDetected 1
    StrCpy $LegacyWixUninstallString "$R8"
    ReadRegStr $LegacyWixInstallLocation HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "InstallLocation"
    ReadRegStr $LegacyWixDisplayVersion HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "DisplayVersion"
    StrCpy $LegacyWixProductCode "$R7"
    Return
  legacy_wix_enum_hkcu_native_next:
    IntOp $R6 $R6 + 1
    Goto legacy_wix_enum_hkcu_native

  legacy_wix_enum_hkcu_wow_start:
    StrCpy $R6 0
  legacy_wix_enum_hkcu_wow:
    EnumRegKey $R7 HKCU "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall" $R6
    StrCmp $R7 "" legacy_wix_enum_hklm_native_start
    ReadRegStr $R8 HKCU "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "UninstallString"
    StrCmp $R8 "" legacy_wix_enum_hkcu_wow_next
    ${StrLoc} $R2 "$R8" "MsiExec" ">"
    StrCpy $R1 $R7 1
    StrCmp $R1 "{" legacy_wix_hkcu_wow_is_msi 0
    StrCmp $R2 "" legacy_wix_enum_hkcu_wow_next 0
  legacy_wix_hkcu_wow_is_msi:
    ReadRegStr $R5 HKCU "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "DisplayName"
    ReadRegStr $R4 HKCU "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "Publisher"
    ReadRegStr $R3 HKCU "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "InstallLocation"
    ${StrLoc} $R2 "$R5" "${LEGACYWIXDISPLAYNAME}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hkcu_wow
    ${StrLoc} $R2 "$R4" "${LEGACYWIXPUBLISHER}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hkcu_wow
    ${StrLoc} $R2 "$R3" "${LEGACYWIXINSTALLDIRHINT}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hkcu_wow
    Goto legacy_wix_enum_hkcu_wow_next
  legacy_wix_match_hkcu_wow:
    StrCpy $LegacyWixDetected 1
    StrCpy $LegacyWixUninstallString "$R8"
    ReadRegStr $LegacyWixInstallLocation HKCU "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "InstallLocation"
    ReadRegStr $LegacyWixDisplayVersion HKCU "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "DisplayVersion"
    StrCpy $LegacyWixProductCode "$R7"
    Return
  legacy_wix_enum_hkcu_wow_next:
    IntOp $R6 $R6 + 1
    Goto legacy_wix_enum_hkcu_wow

  legacy_wix_enum_hklm_native_start:
    StrCpy $R6 0
  legacy_wix_enum_hklm_native:
    EnumRegKey $R7 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall" $R6
    StrCmp $R7 "" legacy_wix_enum_hklm_wow_start
    ReadRegStr $R8 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "UninstallString"
    StrCmp $R8 "" legacy_wix_enum_hklm_native_next
    ${StrLoc} $R2 "$R8" "MsiExec" ">"
    StrCpy $R1 $R7 1
    StrCmp $R1 "{" legacy_wix_hklm_native_is_msi 0
    StrCmp $R2 "" legacy_wix_enum_hklm_native_next 0
  legacy_wix_hklm_native_is_msi:
    ReadRegStr $R5 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "DisplayName"
    ReadRegStr $R4 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "Publisher"
    ReadRegStr $R3 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "InstallLocation"
    ${StrLoc} $R2 "$R5" "${LEGACYWIXDISPLAYNAME}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hklm_native
    ${StrLoc} $R2 "$R4" "${LEGACYWIXPUBLISHER}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hklm_native
    ${StrLoc} $R2 "$R3" "${LEGACYWIXINSTALLDIRHINT}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hklm_native
    Goto legacy_wix_enum_hklm_native_next
  legacy_wix_match_hklm_native:
    StrCpy $LegacyWixDetected 1
    StrCpy $LegacyWixUninstallString "$R8"
    ReadRegStr $LegacyWixInstallLocation HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "InstallLocation"
    ReadRegStr $LegacyWixDisplayVersion HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "DisplayVersion"
    StrCpy $LegacyWixProductCode "$R7"
    Return
  legacy_wix_enum_hklm_native_next:
    IntOp $R6 $R6 + 1
    Goto legacy_wix_enum_hklm_native

  legacy_wix_enum_hklm_wow_start:
    StrCpy $R6 0
  legacy_wix_enum_hklm_wow:
    EnumRegKey $R7 HKLM "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall" $R6
    StrCmp $R7 "" legacy_wix_not_found
    ReadRegStr $R8 HKLM "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "UninstallString"
    StrCmp $R8 "" legacy_wix_enum_hklm_wow_next
    ${StrLoc} $R2 "$R8" "MsiExec" ">"
    StrCpy $R1 $R7 1
    StrCmp $R1 "{" legacy_wix_hklm_wow_is_msi 0
    StrCmp $R2 "" legacy_wix_enum_hklm_wow_next 0
  legacy_wix_hklm_wow_is_msi:
    ReadRegStr $R5 HKLM "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "DisplayName"
    ReadRegStr $R4 HKLM "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "Publisher"
    ReadRegStr $R3 HKLM "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "InstallLocation"
    ${StrLoc} $R2 "$R5" "${LEGACYWIXDISPLAYNAME}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hklm_wow
    ${StrLoc} $R2 "$R4" "${LEGACYWIXPUBLISHER}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hklm_wow
    ${StrLoc} $R2 "$R3" "${LEGACYWIXINSTALLDIRHINT}" ">"
    StrCmp $R2 "" +2 0
      Goto legacy_wix_match_hklm_wow
    Goto legacy_wix_enum_hklm_wow_next
  legacy_wix_match_hklm_wow:
    StrCpy $LegacyWixDetected 1
    StrCpy $LegacyWixUninstallString "$R8"
    ReadRegStr $LegacyWixInstallLocation HKLM "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "InstallLocation"
    ReadRegStr $LegacyWixDisplayVersion HKLM "Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\$R7" "DisplayVersion"
    StrCpy $LegacyWixProductCode "$R7"
    Return
  legacy_wix_enum_hklm_wow_next:
    IntOp $R6 $R6 + 1
    Goto legacy_wix_enum_hklm_wow

  legacy_wix_not_found:
FunctionEnd
; Remove a detected legacy WiX install (msiexec /x for {GUID} codes, else the stored UninstallString).
; 0/1605/1614/1641/3010 succeed then re-detect; $0 = 0 removed, 1603 still present, 2 ExecWait error,
; otherwise the uninstaller exit code.
Function ForceUninstallLegacyWix
  ClearErrors
  StrCpy $0 2

  StrCpy $R0 $LegacyWixProductCode 1
  ${If} $R0 == "{"
    ExecWait '"$SYSDIR\msiexec.exe" /x "$LegacyWixProductCode" /passive /norestart' $0
  ${Else}
    ExecWait '$LegacyWixUninstallString /passive /norestart' $0
  ${EndIf}

  ${IfThen} ${Errors} ${|} StrCpy $0 2 ${|}

  ${If} $0 == 0
  ${OrIf} $0 == 1605
  ${OrIf} $0 == 1614
  ${OrIf} $0 == 1641
  ${OrIf} $0 == 3010
    Call DetectLegacyWixInstall
    ${If} $LegacyWixDetected == 1
      StrCpy $0 1603
    ${Else}
      StrCpy $0 0
    ${EndIf}
  ${EndIf}
FunctionEnd
Function PageReinstall
  ; Abort the page (hides it) unless an NSIS install key or legacy WiX MSI exists.
  ReadRegStr $R0 SHCTX "${UNINSTKEY}" ""
  ReadRegStr $R1 SHCTX "${UNINSTKEY}" "UninstallString"
  StrCpy $LegacyWixDetected 0
  ${If} "$R0$R1" == ""
    Call DetectLegacyWixInstall
    ${If} $LegacyWixDetected == 0
      Abort
    ${EndIf}
  ${EndIf}

  ; compare_version has no goto target and $R4 is overwritten by nsDialogs::Create below -- dead code.
  compare_version:
  StrCpy $R4 "$(older)"
  ${If} $LegacyWixDetected == 1
    StrCpy $R0 "$LegacyWixDisplayVersion"
    StrCpy $R1 "$LegacyWixUninstallString"
  ${Else}
    ReadRegStr $R0 SHCTX "${UNINSTKEY}" "DisplayVersion"
  ${EndIf}
  ${IfThen} $R0 == "" ${|} StrCpy $R4 "$(unknown)" ${|}

  nsis_tauri_utils::SemverCompare "${VERSION}" $R0
  Pop $R0
  ${If} $R0 == 0
    StrCpy $R1 "$(alreadyInstalledLong)"
    StrCpy $R2 "$(addOrReinstall)"
    StrCpy $R3 "$(uninstallApp)"
    !insertmacro MUI_HEADER_TEXT "$(alreadyInstalled)" "$(chooseMaintenanceOption)"
    StrCpy $R5 "2"
  ${ElseIf} $R0 == 1
    StrCpy $R1 "$(olderOrUnknownVersionInstalled)"
    StrCpy $R2 "$(uninstallBeforeInstalling)"
    StrCpy $R3 "$(dontUninstall)"
    !insertmacro MUI_HEADER_TEXT "$(alreadyInstalled)" "$(choowHowToInstall)"
    StrCpy $R5 "1"
  ${ElseIf} $R0 == -1
    StrCpy $R1 "$(newerVersionInstalled)"
    StrCpy $R2 "$(uninstallBeforeInstalling)"
    !if "${ALLOWDOWNGRADES}" == "true"
      StrCpy $R3 "$(dontUninstall)"
    !else
      StrCpy $R3 "$(dontUninstallDowngrade)"
    !endif
    !insertmacro MUI_HEADER_TEXT "$(alreadyInstalled)" "$(choowHowToInstall)"
    StrCpy $R5 "1"
  ${Else}
    Abort
  ${EndIf}

  Call SkipIfPassive

  nsDialogs::Create 1018
  Pop $R4
  ${IfThen} $(^RTL) == 1 ${|} nsDialogs::SetRTL $(^RTL) ${|}

  ${NSD_CreateLabel} 0 0 100% 24u $R1
  Pop $R1

  ${NSD_CreateRadioButton} 30u 50u -30u 8u $R2
  Pop $R2
  ${NSD_OnClick} $R2 PageReinstallUpdateSelection

  ${NSD_CreateRadioButton} 30u 70u -30u 8u $R3
  Pop $R3
  !if "${ALLOWDOWNGRADES}" == "false"
    ${IfThen} $R0 == -1 ${|} EnableWindow $R3 0 ${|}
  !endif
  ${NSD_OnClick} $R3 PageReinstallUpdateSelection

  ${If} $ReinstallPageCheck != 2
    SendMessage $R2 ${BM_SETCHECK} ${BST_CHECKED} 0
  ${Else}
    SendMessage $R3 ${BM_SETCHECK} ${BST_CHECKED} 0
  ${EndIf}

  ${NSD_SetFocus} $R2
  nsDialogs::Show
FunctionEnd
Function PageReinstallUpdateSelection
  ${NSD_GetState} $R2 $R1
  ${If} $R1 == ${BST_CHECKED}
    StrCpy $ReinstallPageCheck 1
  ${Else}
    StrCpy $ReinstallPageCheck 2
  ${EndIf}
FunctionEnd
Function PageLeaveReinstall
  ${NSD_GetState} $R2 $R1

  ; $R5 = "1" different versions, "2" same version. $R1 = 1 (first radio) / 0 (second); the
  ; radio labels swap meaning between those branches (see inline comments below).
  StrCmp $R5 "1" 0 +2 ; Existing install is not the same version?
    StrCmp $R1 "1" reinst_uninstall reinst_done ; $R1 == "1", then user chose to uninstall existing version, otherwise skip uninstalling
  StrCmp $R1 "1" reinst_done ; Same version? skip uninstalling

  reinst_uninstall:
    HideWindow
    ClearErrors

    ; Legacy WiX -> ForceUninstallLegacyWix; NSIS -> run registered uninstaller in place with
    ; /P and _?=$4 ($4 = MANUPRODUCTKEY saved install dir), then delete its exe below.
    ${If} $LegacyWixDetected == 1
      Call ForceUninstallLegacyWix
    ${Else}
      ReadRegStr $4 SHCTX "${MANUPRODUCTKEY}" ""
      ReadRegStr $R1 SHCTX "${UNINSTKEY}" "UninstallString"
      ExecWait '$R1 /P _?=$4' $0
    ${EndIf}

    BringToFront

    ${IfThen} ${Errors} ${|} StrCpy $0 2 ${|} ; ExecWait failed, set fake exit code

    ${If} $0 <> 0
    ${OrIf} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
      ${If} $0 = 1 ; User aborted uninstaller?
        StrCmp $R5 "2" 0 +2 ; Is the existing install the same version?
          Quit ; ...yes, already installed, we are done
        Abort
      ${EndIf}
      MessageBox MB_ICONEXCLAMATION "$(unableToUninstall)"
      Abort
    ${Else}
      ${If} $LegacyWixDetected == 1
        Goto reinst_done
      ${EndIf}
      StrCpy $0 $R1 1
      ${IfThen} $0 == '"' ${|} StrCpy $R1 $R1 -1 1 ${|} ; Strip quotes from UninstallString
      Delete $R1
      RMDir $INSTDIR
    ${EndIf}
  reinst_done:
FunctionEnd

!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_DIRECTORY

!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
Var AppStartMenuFolder
!insertmacro MUI_PAGE_STARTMENU Application $AppStartMenuFolder

{{#if file_associations}}
; Optional associations page (opt out); defaults to checked in .onInit, consumed by Section Install.
Page custom PageFileAssociations PageLeaveFileAssociations
Function PageFileAssociations
  Call SkipIfPassive

  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}

  !insertmacro MUI_HEADER_TEXT "File Associations" "Choose whether supported media files open with ${PRODUCTNAME}."

  ${NSD_CreateLabel} 0 0 100% 30u "This controls Open with and default association registration for supported image and video file types."
  Pop $1

  ${NSD_CreateCheckbox} 0 36u 100% 14u "Register ${PRODUCTNAME} for supported image and video file types"
  Pop $RegisterFileAssociationsCheckbox
  ${NSD_SetState} $RegisterFileAssociationsCheckbox $RegisterFileAssociationsState

  nsDialogs::Show
FunctionEnd

Function PageLeaveFileAssociations
  ${NSD_GetState} $RegisterFileAssociationsCheckbox $RegisterFileAssociationsState
FunctionEnd
{{/if}}

!insertmacro MUI_PAGE_INSTFILES

; Keep install details visible until Next (NOAUTOCLOSE) so failures can be read.
; SHOWREADME is repurposed as the "create desktop shortcut" checkbox (no readme opens).
; RUN opens third-party notices with notepad; RUN_NOTCHECKED keeps it opt-in.
; $INSTDIR\LICENSES\THIRD-PARTY.md exists only when build-installers.ps1 staged LICENSES;
; ShowThirdPartyNotices checks FileExists at runtime, so nothing here needs a compile-time guard.
!define MUI_FINISHPAGE_NOAUTOCLOSE
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "$(createDesktop)"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcut
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "View third-party licenses"
!define MUI_FINISHPAGE_RUN_FUNCTION ShowThirdPartyNotices
!define MUI_FINISHPAGE_RUN_NOTCHECKED
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipIfPassive
!insertmacro MUI_PAGE_FINISH

; Uninstaller pages: confirm (plus optional appdata checkbox below) then uninstalling.
{{#if appdata_paths}}
; MUI unconfirm has no nsDialogs: raw CreateWindowEx on inner #32770 (RTL-aware) in un.ConfirmShow;
; un.ConfirmLeave reads BM_GETCHECK into $DeleteAppDataCheckboxState for Section Uninstall.
Var DeleteAppDataCheckbox
Var DeleteAppDataCheckboxState
!define /ifndef WS_EX_LAYOUTRTL         0x00400000
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.ConfirmShow
Function un.ConfirmShow
    FindWindow $1 "#32770" "" $HWNDPARENT ; Find inner dialog
    ${If} $(^RTL) == 1
      System::Call 'USER32::CreateWindowEx(i${__NSD_CheckBox_EXSTYLE}|${WS_EX_LAYOUTRTL},t"${__NSD_CheckBox_CLASS}",t "$(deleteAppData)",i${__NSD_CheckBox_STYLE},i 50,i 100,i 400, i 25,i$1,i0,i0,i0)i.s'
    ${Else}
      System::Call 'USER32::CreateWindowEx(i${__NSD_CheckBox_EXSTYLE},t"${__NSD_CheckBox_CLASS}",t "$(deleteAppData)",i${__NSD_CheckBox_STYLE},i 0,i 100,i 400, i 25,i$1,i0,i0,i0)i.s'
    ${EndIf}
    Pop $DeleteAppDataCheckbox
    SendMessage $HWNDPARENT ${WM_GETFONT} 0 0 $1
    SendMessage $DeleteAppDataCheckbox ${WM_SETFONT} $1 1
FunctionEnd
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE un.ConfirmLeave
Function un.ConfirmLeave
    SendMessage $DeleteAppDataCheckbox ${BM_GETCHECK} 0 0 $DeleteAppDataCheckboxState
FunctionEnd
{{/if}}
!insertmacro MUI_UNPAGE_CONFIRM

!insertmacro MUI_UNPAGE_INSTFILES

; Packager expands languages (MUI_LANGUAGE) and language_files (!include) here.
{{#each languages}}
!insertmacro MUI_LANGUAGE "{{this}}"
{{/each}}
!insertmacro MUI_RESERVEFILE_LANGDLL
{{#each language_files}}
  !include "{{this}}"
{{/each}}

!macro SetContext
  ; Used in .onInit/un.onInit before any SHCTX or registry work: sets shell context + registry view.
  ; For INSTALLMODE both, MULTIUSER_INIT/MULTIUSER_UNINIT runs after and overrides the context.
  !if "${INSTALLMODE}" == "currentUser"
    SetShellVarContext current
  !else if "${INSTALLMODE}" == "perMachine"
    SetShellVarContext all
  !endif

  ${If} ${RunningX64}
    !if "${ARCH}" == "x64"
      SetRegView 64
    !else if "${ARCH}" == "arm64"
      SetRegView 64
    !else
      SetRegView 32
    !endif
  ${EndIf}
!macroend

Var PassiveMode
Function .onInit
  ; /P = passive mode: SkipIfPassive aborts pages and InstFiles auto-closes (/S is NSIS silent).
  ${GetOptions} $CMDLINE "/P" $PassiveMode
  IfErrors +2 0
    StrCpy $PassiveMode 1

  {{#if file_associations}}
  StrCpy $RegisterFileAssociationsState ${BST_CHECKED}
  {{/if}}

  !if "${DISPLAYLANGUAGESELECTOR}" == "true"
    !insertmacro MUI_LANGDLL_DISPLAY
  !endif

  !insertmacro SetContext

  ; Remove any legacy WiX MSI before the NSIS install; $0 != 0 aborts (message box in GUI,
  ; plain Abort in silent mode).
  Call DetectLegacyWixInstall
  ${If} $LegacyWixDetected == 1
    Call ForceUninstallLegacyWix
    ${If} $0 <> 0
      IfSilent legacy_msi_uninstall_fail_silent 0
        MessageBox MB_ICONSTOP|MB_OK "Failed to uninstall legacy MSI install (exit code $0). Please uninstall 'Rust Image Viewer' manually, then rerun this installer."
      legacy_msi_uninstall_fail_silent:
      Abort
    ${EndIf}
  ${EndIf}

  ${If} $INSTDIR == ""
    !if "${INSTALLMODE}" == "perMachine"
      ${If} ${RunningX64}
        !if "${ARCH}" == "x64"
          StrCpy $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}"
        !else if "${ARCH}" == "arm64"
          StrCpy $INSTDIR "$PROGRAMFILES64\${PRODUCTNAME}"
        !else
          StrCpy $INSTDIR "$PROGRAMFILES\${PRODUCTNAME}"
        !endif
      ${Else}
        StrCpy $INSTDIR "$PROGRAMFILES\${PRODUCTNAME}"
      ${EndIf}
    !else if "${INSTALLMODE}" == "currentUser"
      StrCpy $INSTDIR "$LOCALAPPDATA\rust-image-viewer"
    !endif

    Call RestorePreviousInstallLocation
  ${EndIf}


  !if "${INSTALLMODE}" == "both"
    !insertmacro MULTIUSER_INIT
  !endif
FunctionEnd


Section EarlyChecks
  ; Silent only: when ALLOWDOWNGRADES=false, abort instead of installing over a newer build.
  ; Relies on $R0 left by PageReinstall's SemverCompare (-1 = installed version is newer);
  ; keep that contract if page callbacks/sections are reordered.
  !if "${ALLOWDOWNGRADES}" == "false"
  IfSilent 0 silent_downgrades_done
    ${If} $R0 == -1
      System::Call 'kernel32::AttachConsole(i -1)i.r0'
      ${If} $0 != 0
        System::Call 'kernel32::GetStdHandle(i -11)i.r0'
        System::call 'kernel32::SetConsoleTextAttribute(i r0, i 0x0004)' ; set red color
        FileWrite $0 "$(silentDowngrades)"
      ${EndIf}
      Abort
    ${EndIf}
  silent_downgrades_done:
  !endif

SectionEnd

{{#if preinstall_section}}
; Raw sections injected from the packager preinstall-section (build-installers.ps1: PreInstallPathOverride).
{{unescape_newlines preinstall_section}}
{{/if}}

; Kills a running exe before install/uninstall: silent/passive kill automatically, GUI asks; on
; failure silent writes red text to the parent console (AttachConsole) + aborts, GUI/passive shows a dialog.
!macro CheckIfAppIsRunning
  nsis_tauri_utils::FindProcess "${MAINBINARYNAME}.exe"
  Pop $R0
  ${If} $R0 = 0
      IfSilent kill 0
      ${IfThen} $PassiveMode != 1 ${|} MessageBox MB_OKCANCEL "$(appRunningOkKill)" IDOK kill IDCANCEL cancel ${|}
      kill:
        nsis_tauri_utils::KillProcess "${MAINBINARYNAME}.exe"
        Pop $R0
        Sleep 500
        ${If} $R0 = 0
          Goto app_check_done
        ${Else}
          IfSilent silent ui
          silent:
            System::Call 'kernel32::AttachConsole(i -1)i.r0'
            ${If} $0 != 0
              System::Call 'kernel32::GetStdHandle(i -11)i.r0'
              System::call 'kernel32::SetConsoleTextAttribute(i r0, i 0x0004)' ; set red color
              FileWrite $0 "$(appRunning)$\n"
            ${EndIf}
            Abort
          ui:
            Abort "$(failedToKillApp)"
        ${EndIf}
      cancel:
        Abort "$(appRunning)"
  ${EndIf}
  app_check_done:
!macroend

Section Install
  SetOutPath $INSTDIR

  !insertmacro CheckIfAppIsRunning

  File "${MAINBINARYSRCPATH}"

  {{#each resources_dirs}}
    CreateDirectory "$INSTDIR\\{{this}}"
  {{/each}}

  ; resources = packager-expanded files (gstreamer/ when bundled, LICENSES/, LICENSE);
  ; binaries = extra binaries beside MAINBINARYSRCPATH (none in the current config).
  {{#each resources}}
    File /a "/oname={{this}}" "{{@key}}"
  {{/each}}

  {{#each binaries}}
    File /a "/oname={{this}}" "{{@key}}"
  {{/each}}

  ; Associations run only when the PageFileAssociations checkbox is checked (default: checked in .onInit).
  {{#if file_associations}}
  ${If} $RegisterFileAssociationsState == ${BST_CHECKED}
    {{#each file_associations as |association| ~}}
      {{#each association.extensions as |ext| ~}}
         !insertmacro APP_ASSOCIATE "{{ext}}" "{{or association.name ext}}" "{{association-description association.description ext}}" "$INSTDIR\${MAINBINARYNAME}.exe,0" "Open with ${PRODUCTNAME}" "$INSTDIR\${MAINBINARYNAME}.exe $\"%1$\""
      {{/each}}
    {{/each}}
  ${EndIf}
  {{/if}}

  ; Deep-link handlers under Software\Classes; loop is empty unless packager config defines deep-link-protocols.
  {{#each deep_link_protocols as |protocol| ~}}
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}" "URL Protocol" ""
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}" "" "URL:${BUNDLEID} protocol"
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}\DefaultIcon" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\",0"
    WriteRegStr SHCTX "Software\Classes\\{{protocol}}\shell\open\command" "" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
  {{/each}}

  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; MANUPRODUCTKEY default value = $INSTDIR (read by RestorePreviousInstallLocation and PageLeaveReinstall's _?=$4).
  WriteRegStr SHCTX "${MANUPRODUCTKEY}" "" $INSTDIR

  !if "${INSTALLMODE}" == "both"
    ; Remember chosen mode for next install/uninstall: value name = mode, data 1, read by MultiUser.nsh.
    WriteRegStr SHCTX "${UNINSTKEY}" $MultiUser.InstallMode 1
  !endif

  ; Add/Remove Programs entries; PageReinstall reads DisplayVersion + UninstallString.
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayIcon" "$\"$INSTDIR\${MAINBINARYNAME}.exe$\""
  WriteRegStr SHCTX "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr SHCTX "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"
  WriteRegStr SHCTX "${UNINSTKEY}" "InstallLocation" "$\"$INSTDIR$\""
  WriteRegStr SHCTX "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoModify" "1"
  WriteRegDWORD SHCTX "${UNINSTKEY}" "NoRepair" "1"
  WriteRegDWORD SHCTX "${UNINSTKEY}" "EstimatedSize" "${ESTIMATEDSIZE}"

  !insertmacro MUI_STARTMENU_WRITE_BEGIN Application
    Call CreateStartMenuShortcut
  !insertmacro MUI_STARTMENU_WRITE_END

  ; Silent/passive have no finish page: auto-create desktop + start menu shortcuts unless
  ; /NS is passed. (Updater omits /NS on purpose: it suppresses both shortcuts.)
  IfSilent check_ns_flag 0
  ${IfThen} $PassiveMode == 1 ${|} Goto check_ns_flag ${|}
  Goto shortcuts_done
  check_ns_flag:
    ${GetOptions} $CMDLINE "/NS" $R0
    IfErrors 0 shortcuts_done
      Call CreateDesktopShortcut
      Call CreateStartMenuShortcut
  shortcuts_done:

  ; /P passive: auto-close InstFiles.
  ${IfThen} $PassiveMode == 1 ${|} SetAutoClose true ${|}
SectionEnd

Function .onInstSuccess
  ; /R is handled only for silent/passive installs (the updater's path); the GUI finish page has no
  ; app-launch checkbox (its RUN checkbox was repurposed to open third-party notices).
  ; `/R=<path>` opens that file in the restarted app; bare `/R` restarts with no argument.
  ; updater.rs passes the path raw with only the value quoted (GetOptions ignores an option inside quotes).
  IfSilent check_r_flag 0
  ${IfThen} $PassiveMode == 1 ${|} Goto check_r_flag ${|}
  Goto run_done
  check_r_flag:
    ${GetOptions} $CMDLINE "/R=" $R0
    IfErrors run_bare 0
      Exec '"$INSTDIR\${MAINBINARYNAME}.exe" "$R0"'
      Goto run_done
    run_bare:
    ${GetOptions} $CMDLINE "/R" $R0
    IfErrors run_done 0
      Exec '"$INSTDIR\${MAINBINARYNAME}.exe"'
  run_done:
FunctionEnd

Function un.onInit
  !insertmacro SetContext

  !if "${INSTALLMODE}" == "both"
    !insertmacro MULTIUSER_UNINIT
  !endif

  !insertmacro MUI_UNGETLANGUAGE
FunctionEnd

Section Uninstall
  !insertmacro CheckIfAppIsRunning

  ; Delete installed payload files before removing their directories (RMDir below is non-recursive).
  Delete "$INSTDIR\${MAINBINARYNAME}.exe"

  {{#each resources}}
    Delete "$INSTDIR\\{{this}}"
  {{/each}}

  {{#each binaries}}
    Delete "$INSTDIR\\{{this}}"
  {{/each}}

  ; NOTE: association.ext is not in cargo-packager's file_associations data (Install uses
  ; association.extensions), so this loop emits nothing and file associations survive uninstall.
  {{#each file_associations as |association| ~}}
    {{#each association.ext as |ext| ~}}
      !insertmacro APP_UNASSOCIATE "{{ext}}" "{{or association.name ext}}"
    {{/each}}
  {{/each}}

  ; Remove deep links only when their open command still points at this $INSTDIR exe (ownership check).
  {{#each deep_link_protocols as |protocol| ~}}
    ReadRegStr $R7 SHCTX "Software\Classes\\{{protocol}}\shell\open\command" ""
    !if $R7 == "$\"$INSTDIR\${MAINBINARYNAME}.exe$\" $\"%1$\""
      DeleteRegKey SHCTX "Software\Classes\\{{protocol}}"
    !endif
  {{/each}}

  Delete "$INSTDIR\uninstall.exe"

  {{#each resources_dirs}}
  RMDir /REBOOTOK "$INSTDIR\\{{this}}"
  {{/each}}
  RMDir "$INSTDIR"

  !insertmacro MUI_STARTMENU_GETFOLDER Application $AppStartMenuFolder
  Delete "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk"
  RMDir "$SMPROGRAMS\$AppStartMenuFolder"

  Delete "$DESKTOP\${PRODUCTNAME}.lnk"

  ; Remove ARP key (SHCTX for both, HKLM for perMachine, HKCU for currentUser).
  !if "${INSTALLMODE}" == "both"
    DeleteRegKey SHCTX "${UNINSTKEY}"
  !else if "${INSTALLMODE}" == "perMachine"
    DeleteRegKey HKLM "${UNINSTKEY}"
  !else
    DeleteRegKey HKCU "${UNINSTKEY}"
  !endif

  DeleteRegValue HKCU "${MANUPRODUCTKEY}" "Installer Language"

  ; Optional appdata purge (state from un.ConfirmLeave): switch shell context to current so
  ; $APPDATA/$LOCALAPPDATA resolve to the uninstalling user even on perMachine uninstalls.
  {{#if appdata_paths}}
  ${If} $DeleteAppDataCheckboxState == 1
      SetShellVarContext current
      {{#each appdata_paths}}
      RmDir /r "{{unescape_dollar_sign this}}"
      {{/each}}
  ${EndIf}
  {{/if}}

  ${GetOptions} $CMDLINE "/P" $R0
  IfErrors +2 0
    SetAutoClose true
SectionEnd

Function RestorePreviousInstallLocation
  ReadRegStr $4 SHCTX "${MANUPRODUCTKEY}" ""
  StrCmp $4 "" +2 0
    StrCpy $INSTDIR $4
FunctionEnd

Function SkipIfPassive
  ${IfThen} $PassiveMode == 1  ${|} Abort ${|}
FunctionEnd

; ApplicationID::Set stamps ${IDENTIFIER} as the shortcut AppUserModelID; it must match the id the
; app sets on its own window (src/windows_env.rs APP_USER_MODEL_ID) so taskbar pinning/grouping unifies.
Function CreateDesktopShortcut
  CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  ApplicationID::Set "$DESKTOP\${PRODUCTNAME}.lnk" "${IDENTIFIER}"
FunctionEnd

Function CreateStartMenuShortcut
  CreateDirectory "$SMPROGRAMS\$AppStartMenuFolder"
  CreateShortcut "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
  ApplicationID::Set "$SMPROGRAMS\$AppStartMenuFolder\${PRODUCTNAME}.lnk" "${IDENTIFIER}"
FunctionEnd

Function ShowThirdPartyNotices
  ${If} ${FileExists} "$INSTDIR\LICENSES\THIRD-PARTY.md"
    ; Use notepad: a .md file has no default handler on a clean Windows.
    ExecShell "open" "$SYSDIR\notepad.exe" '"$INSTDIR\LICENSES\THIRD-PARTY.md"'
  ${EndIf}
FunctionEnd
