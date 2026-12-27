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
  File /r /REBOOTOK "${STAGE_DIR}\*"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  IfErrors 0 +2
    MessageBox MB_OK|MB_ICONEXCLAMATION "部分文件被正在运行的进程占用。已安排重启后替换；若使用 TUN 服务，请在「设置 → TUN 系统服务」点击「安装」以升级服务。"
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
