Unicode true
Name "Rclash-CPUI"
OutFile "${OUT_PATH}"
InstallDir "$LOCALAPPDATA\Programs\Rclash-CPUI"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rclash-CPUI"
!define MUI_ICON "rclash.ico"
!define MUI_UNICON "rclash.ico"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
!include "MUI2.nsh"
!include "x64.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\rclash-cpui.exe"
!define MUI_FINISHPAGE_RUN_NOTCHECKED
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "Rclash-CPUI requires 64-bit Windows."
    Abort
  ${EndIf}
FunctionEnd

Section "Rclash-CPUI"
  ClearErrors
  SetOutPath "$INSTDIR"
  File /r "${STAGE_DIR}\*"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  IfErrors 0 +3
    SetErrorLevel 1
    Abort
  ; Updater stages on the same volume. Keep live shortcuts and registry untouched.
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/RCLASHSTAGE" $1
  IfErrors +2
    Return
  CreateShortcut "$SMPROGRAMS\Rclash-CPUI.lnk" "$INSTDIR\rclash-cpui.exe"
  CreateShortcut "$DESKTOP\Rclash-CPUI.lnk" "$INSTDIR\rclash-cpui.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Rclash-CPUI"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\rclash-cpui.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1

  ; Automatically upgrade an existing RclashService to the new bundled service binary when
  ; the SHA-256 differs - no manual uninstall/reinstall needed across versions.
  IfFileExists "C:\ProgramData\Rclash\bin\rclash_service.exe" 0 rclash_no_svc_upgrade
  IfFileExists "$INSTDIR\rclash_service.exe" 0 rclash_no_svc_upgrade
    DetailPrint "Checking RclashService binary version..."
    nsExec::ExecToStack 'powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand JABzAHYAYwAgAD0AIAAnAEMAOgBcAFAAcgBvAGcAcgBhAG0ARABhAHQAYQBcAFIAYwBsAGEAcwBoAFwAYgBpAG4AXAByAGMAbABhAHMAaABfAHMAZQByAHYAaQBjAGUALgBlAHgAZQAnAAoAJABhAHAAcAAgAD0AIABKAG8AaQBuAC0AUABhAHQAaAAgACQAZQBuAHYAOgBMAE8AQwBBAEwAQQBQAFAARABBAFQAQQAgACcAUAByAG8AZwByAGEAbQBzAFwAUgBjAGwAYQBzAGgALQBDAFAAVQBJAFwAcgBjAGwAYQBzAGgAXwBzAGUAcgB2AGkAYwBlAC4AZQB4AGUAJwAKAGkAZgAgACgAVABlAHMAdAAtAFAAYQB0AGgAIAAnAEgASwBDAFUAOgBcAFMAbwBmAHQAdwBhAHIAZQBcAE0AaQBjAHIAbwBzAG8AZgB0AFwAVwBpAG4AZABvAHcAcwBcAEMAdQByAHIAZQBuAHQAVgBlAHIAcwBpAG8AbgBcAFUAbgBpAG4AcwB0AGEAbABsAFwAUgBjAGwAYQBzAGgALQBDAFAAVQBJACcAKQAgAHsACgAgACAAIAAgACQAbABvAGMAIAA9ACAAKABHAGUAdAAtAEkAdABlAG0AUAByAG8AcABlAHIAdAB5ACAAJwBIAEsAQwBVADoAXABTAG8AZgB0AHcAYQByAGUAXABNAGkAYwByAG8AcwBvAGYAdABcAFcAaQBuAGQAbwB3AHMAXABDAHUAcgByAGUAbgB0AFYAZQByAHMAaQBvAG4AXABVAG4AaQBuAHMAdABhAGwAbABcAFIAYwBsAGEAcwBoAC0AQwBQAFUASQAnACAALQBFAHIAcgBvAHIAQQBjAHQAaQBvAG4AIABTAGkAbABlAG4AdABsAHkAQwBvAG4AdABpAG4AdQBlACkALgBJAG4AcwB0AGEAbABsAEwAbwBjAGEAdABpAG8AbgAKACAAIAAgACAAaQBmACAAKAAkAGwAbwBjACkAIAB7ACAAJABhAHAAcAAgAD0AIABKAG8AaQBuAC0AUABhAHQAaAAgACQAbABvAGMAIAAnAHIAYwBsAGEAcwBoAF8AcwBlAHIAdgBpAGMAZQAuAGUAeABlACcAIAB9AAoAfQAKAGkAZgAgACgALQBuAG8AdAAgACgAVABlAHMAdAAtAFAAYQB0AGgAIAAkAHMAdgBjACkAIAAtAG8AcgAgAC0AbgBvAHQAIAAoAFQAZQBzAHQALQBQAGEAdABoACAAJABhAHAAcAApACkAIAB7ACAAZQB4AGkAdAAgADAAIAB9AAoAaQBmACAAKAAoAEcAZQB0AC0ARgBpAGwAZQBIAGEAcwBoACAALQBBAGwAZwBvAHIAaQB0AGgAbQAgAFMASABBADIANQA2ACAAJABzAHYAYwApAC4ASABhAHMAaAAgAC0AbgBlACAAKABHAGUAdAAtAEYAaQBsAGUASABhAHMAaAAgAC0AQQBsAGcAbwByAGkAdABoAG0AIABTAEgAQQAyADUANgAgACQAYQBwAHAAKQAuAEgAYQBzAGgAKQAgAHsAIABlAHgAaQB0ACAAMQAgAH0AIABlAGwAcwBlACAAewAgAGUAeABpAHQAIAAwACAAfQA='
    Pop $0
    ${If} $0 == "1"
      DetailPrint "Upgrading RclashService to the version bundled with this release..."
      ${If} ${Silent}
        nsExec::ExecToStack '"$INSTDIR\rclash_service.exe" --install-service'
        Pop $1
      ${Else}
        nsExec::ExecToStack 'powershell.exe -NoProfile -ExecutionPolicy Bypass -EncodedCommand JABzAHYAYwAgAD0AIAAnAEMAOgBcAFAAcgBvAGcAcgBhAG0ARABhAHQAYQBcAFIAYwBsAGEAcwBoAFwAYgBpAG4AXAByAGMAbABhAHMAaABfAHMAZQByAHYAaQBjAGUALgBlAHgAZQAnAAoAJABhAHAAcAAgAD0AIABKAG8AaQBuAC0AUABhAHQAaAAgACQAZQBuAHYAOgBMAE8AQwBBAEwAQQBQAFAARABBAFQAQQAgACcAUAByAG8AZwByAGEAbQBzAFwAUgBjAGwAYQBzAGgALQBDAFAAVQBJAFwAcgBjAGwAYQBzAGgAXwBzAGUAcgB2AGkAYwBlAC4AZQB4AGUAJwAKAGkAZgAgACgAVABlAHMAdAAtAFAAYQB0AGgAIAAnAEgASwBDAFUAOgBcAFMAbwBmAHQAdwBhAHIAZQBcAE0AaQBjAHIAbwBzAG8AZgB0AFwAVwBpAG4AZABvAHcAcwBcAEMAdQByAHIAZQBuAHQAVgBlAHIAcwBpAG8AbgBcAFUAbgBpAG4AcwB0AGEAbABsAFwAUgBjAGwAYQBzAGgALQBDAFAAVQBJACcAKQAgAHsACgAgACAAIAAgACQAbABvAGMAIAA9ACAAKABHAGUAdAAtAEkAdABlAG0AUAByAG8AcABlAHIAdAB5ACAAJwBIAEsAQwBVADoAXABTAG8AZgB0AHcAYQByAGUAXABNAGkAYwByAG8AcwBvAGYAdABcAFcAaQBuAGQAbwB3AHMAXABDAHUAcgByAGUAbgB0AFYAZQByAHMAaQBvAG4AXABVAG4AaQBuAHMAdABhAGwAbABcAFIAYwBsAGEAcwBoAC0AQwBQAFUASQAnACAALQBFAHIAcgBvAHIAQQBjAHQAaQBvAG4AIABTAGkAbABlAG4AdABsAHkAQwBvAG4AdABpAG4AdQBlACkALgBJAG4AcwB0AGEAbABsAEwAbwBjAGEAdABpAG8AbgAKACAAIAAgACAAaQBmACAAKAAkAGwAbwBjACkAIAB7ACAAJABhAHAAcAAgAD0AIABKAG8AaQBuAC0AUABhAHQAaAAgACQAbABvAGMAIAAnAHIAYwBsAGEAcwBoAF8AcwBlAHIAdgBpAGMAZQAuAGUAeABlACcAIAB9AAoAfQAKAGkAZgAgACgALQBuAG8AdAAgACgAVABlAHMAdAAtAFAAYQB0AGgAIAAkAHMAdgBjACkAIAAtAG8AcgAgAC0AbgBvAHQAIAAoAFQAZQBzAHQALQBQAGEAdABoACAAJABhAHAAcAApACkAIAB7ACAAZQB4AGkAdAAgADAAIAB9AAoAaQBmACAAKAAoAEcAZQB0AC0ARgBpAGwAZQBIAGEAcwBoACAALQBBAGwAZwBvAHIAaQB0AGgAbQAgAFMASABBADIANQA2ACAAJABzAHYAYwApAC4ASABhAHMAaAAgAC0AZQBxACAAKABHAGUAdAAtAEYAaQBsAGUASABhAHMAaAAgAC0AQQBsAGcAbwByAGkAdABoAG0AIABTAEgAQQAyADUANgAgACQAYQBwAHAAKQAuAEgAYQBzAGgAKQAgAHsAIABlAHgAaQB0ACAAMAAgAH0ACgAkAHAAcgBvAGMAIAA9ACAAUwB0AGEAcgB0AC0AUAByAG8AYwBlAHMAcwAgAC0ARgBpAGwAZQBQAGEAdABoACAAJABhAHAAcAAgAC0AQQByAGcAdQBtAGUAbgB0AEwAaQBzAHQAIAAnAC0ALQBpAG4AcwB0AGEAbABsAC0AcwBlAHIAdgBpAGMAZQAnACAALQBWAGUAcgBiACAAUgB1AG4AQQBzACAALQBXAGEAaQB0ACAALQBQAGEAcwBzAFQAaAByAHUACgBlAHgAaQB0ACAAJABwAHIAbwBjAC4ARQB4AGkAdABDAG8AZABlAA=='
        Pop $1
      ${EndIf}
      ${If} $1 != "0"
        DetailPrint "RclashService upgrade was not completed; the app will offer to update it on launch."
      ${EndIf}
    ${EndIf}
  rclash_no_svc_upgrade:
SectionEnd

Section "Uninstall"
  IfFileExists "$INSTDIR\rclash-cpui.exe" 0 +2
    ExecWait '"$INSTDIR\rclash-cpui.exe" --remove-autostart'
  ClearErrors
  Delete "$INSTDIR\rclash-cpui.exe"
  Delete "$INSTDIR\rclash_script_runner.exe"
  Delete "$INSTDIR\rclash_service.exe"
  Delete "$INSTDIR\sidecar\concord.exe"
  Delete "$INSTDIR\sidecar\concord_tsnet.dll"
  IfErrors 0 +3
    MessageBox MB_OK|MB_ICONSTOP "Close Rclash-CPUI from the system tray and retry uninstalling."
    Abort
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Rclash-CPUI"
  Delete "$SMPROGRAMS\Rclash-CPUI.lnk"
  Delete "$DESKTOP\Rclash-CPUI.lnk"
  RMDir "$INSTDIR\sidecar"
  Delete "$INSTDIR\geodb\Country.mmdb"
  Delete "$INSTDIR\geodb\geoip.dat"
  Delete "$INSTDIR\geodb\geosite.dat"
  Delete "$INSTDIR\geodb\ASN.mmdb"
  RMDir "$INSTDIR\geodb"
  Delete "$INSTDIR\Anton-OFL.txt"
  Delete "$INSTDIR\Concord-LICENSE"
  Delete "$INSTDIR\Concord-THIRD_PARTY_NOTICES.md"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
