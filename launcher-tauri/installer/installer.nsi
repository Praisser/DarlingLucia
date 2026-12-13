!include "MUI2.nsh"

!ifndef APP_VERSION
  !define APP_VERSION "2.2.0"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "DarlingLucia-v${APP_VERSION}-Setup.exe"
!endif
!ifndef LAUNCHER_EXE
  !define LAUNCHER_EXE "..\src-tauri\target\release\darlinglucia-launcher.exe"
!endif
!ifndef RUNTIME_EXE
  !define RUNTIME_EXE "..\src-tauri\resources\bin\DarlingLucia.exe"
!endif
!ifndef ICON_FILE
  !define ICON_FILE "..\src-tauri\icons\icon.ico"
!endif

Name "DarlingLucia Launcher v${APP_VERSION}"
OutFile "${OUT_FILE}"
Unicode True
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\DarlingLucia"
InstallDirRegKey HKCU "Software\DarlingLucia" "InstallDir"
SetCompressor /SOLID lzma

!define MUI_ICON "${ICON_FILE}"
!define MUI_UNICON "${ICON_FILE}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\DarlingLucia Launcher.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch DarlingLucia Launcher"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Section "DarlingLucia Launcher & Runtime" SecMain
  SetOutPath "$INSTDIR"
  File "/oname=DarlingLucia Launcher.exe" "${LAUNCHER_EXE}"

  SetOutPath "$INSTDIR\bin"
  File "/oname=DarlingLucia.exe" "${RUNTIME_EXE}"
  ; SDL3 (zlib license): DualShock 4 / DualSense support; staged by the release workflow.
  File /nonfatal "/oname=SDL3.dll" "..\src-tauri\resources\bin\SDL3.dll"

  ; Shortcuts
  CreateDirectory "$SMPROGRAMS\DarlingLucia"
  CreateShortcut "$SMPROGRAMS\DarlingLucia\DarlingLucia Launcher.lnk" "$INSTDIR\DarlingLucia Launcher.exe" "" "$INSTDIR\DarlingLucia Launcher.exe" 0
  CreateShortcut "$SMPROGRAMS\DarlingLucia\Uninstall DarlingLucia.lnk" "$INSTDIR\Uninstall.exe"
  CreateShortcut "$DESKTOP\DarlingLucia Launcher.lnk" "$INSTDIR\DarlingLucia Launcher.exe" "" "$INSTDIR\DarlingLucia Launcher.exe" 0

  ; Per-user Apps & Features registration (zero UAC)
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\DarlingLucia" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia" "DisplayName" "DarlingLucia Launcher"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia" "Publisher" "Praisser"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia" "DisplayIcon" "$INSTDIR\DarlingLucia Launcher.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Delete "$DESKTOP\DarlingLucia Launcher.lnk"
  Delete "$SMPROGRAMS\DarlingLucia\DarlingLucia Launcher.lnk"
  Delete "$SMPROGRAMS\DarlingLucia\Uninstall DarlingLucia.lnk"
  RMDir "$SMPROGRAMS\DarlingLucia"

  Delete "$INSTDIR\DarlingLucia Launcher.exe"
  Delete "$INSTDIR\bin\DarlingLucia.exe"
  Delete "$INSTDIR\bin\SDL3.dll"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR\bin"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia"
  DeleteRegKey HKCU "Software\DarlingLucia"
SectionEnd
