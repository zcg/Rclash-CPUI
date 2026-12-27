Unicode true
Name "Rclash-CPUI"
OutFile "${OUT_PATH}"
InstallDir "$LOCALAPPDATA\Programs\Rclash-CPUI"
; Administrator rights: setup stops service & app before writing and restarts service after.
RequestExecutionLevel admin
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
!define MUI_FINISHPAGE_RUN_FUNCTION LaunchAppAsUser
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"

Function LaunchAppAsUser
  ; explorer.exe runs at Medium IL (desktop user) so the GUI is not launched elevated.
  ExecShell "open" "explorer.exe" "$INSTDIR\rclash-cpui.exe"
FunctionEnd

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "Rclash-CPUI requires 64-bit Windows."
    Abort
  ${EndIf}
FunctionEnd

Section "Rclash-CPUI"
  DetailPrint "Stopping RclashService and closing running app..."
  InitPluginsDir
  FileOpen $0 "$PLUGINSDIR\rclash_pre.cmd" w
  FileWrite $0 "@echo off$\r$\n"
  FileWrite $0 "sc.exe stop RclashService >nul 2>nul$\r$\n"
  FileWrite $0 "ping -n 2 -w 500 127.0.0.1 >nul 2>nul$\r$\n"
  FileWrite $0 "taskkill /F /IM rclash_service.exe >nul 2>nul$\r$\n"
  FileWrite $0 "taskkill /F /IM rclash-cpui.exe >nul 2>nul$\r$\n"
  FileWrite $0 "ping -n 2 -w 500 127.0.0.1 >nul 2>nul$\r$\n"
  FileWrite $0 "exit /b 0$\r$\n"
  FileClose $0
  nsExec::ExecToStack 'cmd.exe /C "$PLUGINSDIR\rclash_pre.cmd"'
  Pop $0
  Delete "$PLUGINSDIR\rclash_pre.cmd"

  DetailPrint "Installing files..."
  ClearErrors
  SetOutPath "$INSTDIR"
  File /r "${STAGE_DIR}\*"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  IfErrors 0 +3
    SetErrorLevel 1
    Abort

  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/RCLASHSTAGE" $1
  IfErrors +2
  Goto rclash_section_end

  CreateShortcut "$SMPROGRAMS\Rclash-CPUI.lnk" "$INSTDIR\rclash-cpui.exe"
  CreateShortcut "$DESKTOP\Rclash-CPUI.lnk" "$INSTDIR\rclash-cpui.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Rclash-CPUI"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\rclash-cpui.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1

  rclash_section_end:
  DetailPrint "Starting RclashService if installed..."
  InitPluginsDir
  FileOpen $0 "$PLUGINSDIR\rclash_post.cmd" w
  FileWrite $0 "@echo off$\r$\n"
  FileWrite $0 "sc.exe query RclashService >nul 2>nul$\r$\n"
  FileWrite $0 "if errorlevel 1 exit /b 0$\r$\n"
  FileWrite $0 "sc.exe query RclashService 2>nul | findstr RUNNING >nul 2>nul$\r$\n"
  FileWrite $0 "if not errorlevel 1 exit /b 0$\r$\n"
  FileWrite $0 "sc.exe start RclashService >nul 2>nul$\r$\n"
  FileWrite $0 "for /L %%i in (1,1,30) do ($\r$\n"
  FileWrite $0 "  ping -n 1 -w 300 127.0.0.1 >nul 2>nul$\r$\n"
  FileWrite $0 "  sc.exe query RclashService 2>nul | findstr RUNNING >nul 2>nul$\r$\n"
  FileWrite $0 "  if not errorlevel 1 goto done$\r$\n"
  FileWrite $0 ")$\r$\n"
  FileWrite $0 ":done$\r$\n"
  FileWrite $0 "exit /b 0$\r$\n"
  FileClose $0
  nsExec::ExecToStack 'cmd.exe /C "$PLUGINSDIR\rclash_post.cmd"'
  Pop $0
  Delete "$PLUGINSDIR\rclash_post.cmd"
SectionEnd

Section "Uninstall"
  InitPluginsDir
  FileOpen $0 "$PLUGINSDIR\rclash_un.cmd" w
  FileWrite $0 "@echo off$\r$\n"
  FileWrite $0 "taskkill /F /IM rclash-cpui.exe >nul 2>nul$\r$\n"
  FileWrite $0 "taskkill /F /IM concord.exe >nul 2>nul$\r$\n"
  FileWrite $0 "sc.exe stop RclashService >nul 2>nul$\r$\n"
  FileWrite $0 "taskkill /F /IM rclash_service.exe >nul 2>nul$\r$\n"
  FileWrite $0 "ping -n 2 -w 500 127.0.0.1 >nul 2>nul$\r$\n"
  FileWrite $0 "sc.exe delete RclashService >nul 2>nul$\r$\n"
  FileWrite $0 "exit /b 0$\r$\n"
  FileClose $0
  nsExec::ExecToStack 'cmd.exe /C "$PLUGINSDIR\rclash_un.cmd"'
  Pop $0
  Delete "$PLUGINSDIR\rclash_un.cmd"
  ClearErrors
  Delete "$INSTDIR\rclash-cpui.exe"
  Delete "$INSTDIR\rclash_script_runner.exe"
  Delete "$INSTDIR\rclash_service.exe"
  Delete "$INSTDIR\sidecar\concord.exe"
  Delete "$INSTDIR\sidecar\concord_tsnet.dll"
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
  RMDir /REBOOTOK "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
