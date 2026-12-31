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
!ifndef BIN_DIR
  !define BIN_DIR "..\src-tauri\resources\bin"
!endif
!ifndef RUNTIME_EXE
  !define RUNTIME_EXE "${BIN_DIR}\DarlingLucia.exe"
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

; Use one allowlist for installation and removal. Public builds may omit
; the SDKs and install them later. Never glob logs, caches or local settings.
!macro Companion Action Folder Name Source
  !if "${Action}" == "install"
    SetOutPath "$INSTDIR\bin${Folder}"
    File "/oname=${Name}" "${BIN_DIR}\${Source}"
  !else
    Delete "$INSTDIR\bin${Folder}\${Name}"
  !endif
!macroend

!macro Companions Action
  !insertmacro Companion ${Action} "" "SDL3.dll" "SDL3.dll"
  !if /FileExists "${BIN_DIR}\msvcp140.dll"
    !insertmacro Companion ${Action} "" "msvcp140.dll" "msvcp140.dll"
    !insertmacro Companion ${Action} "" "vcruntime140.dll" "vcruntime140.dll"
    !insertmacro Companion ${Action} "" "vcruntime140_1.dll" "vcruntime140_1.dll"
  !endif
  !if /FileExists "${BIN_DIR}\nvngx_latewarp.dll"
    !insertmacro Companion ${Action} "" "nvngx_latewarp.dll" "nvngx_latewarp.dll"
  !endif
  !if /FileExists "${BIN_DIR}\D3D12\D3D12Core.dll"
    !insertmacro Companion ${Action} "\D3D12" "D3D12Core.dll" "D3D12\D3D12Core.dll"
    !insertmacro Companion ${Action} "\D3D12" "d3d12SDKLayers.dll" "D3D12\d3d12SDKLayers.dll"
    !insertmacro Companion ${Action} "\D3D12" "microsoft-d3d12-license.txt" "D3D12\microsoft-d3d12-license.txt"
  !endif
  !if /FileExists "${BIN_DIR}\fsr\amd_fidelityfx_loader_dx12.dll"
    !insertmacro Companion ${Action} "\fsr" "amd_fidelityfx_loader_dx12.dll" "fsr\amd_fidelityfx_loader_dx12.dll"
    !insertmacro Companion ${Action} "\fsr" "amd_fidelityfx_upscaler_dx12.dll" "fsr\amd_fidelityfx_upscaler_dx12.dll"
    !insertmacro Companion ${Action} "\fsr" "amd_fidelityfx_framegeneration_dx12.dll" "fsr\amd_fidelityfx_framegeneration_dx12.dll"
  !endif
  !if /FileExists "${BIN_DIR}\mfg\MFGUnlocker.dll"
    !insertmacro Companion ${Action} "\mfg" "MFGUnlocker.dll" "mfg\MFGUnlocker.dll"
  !endif
  !if /FileExists "${BIN_DIR}\dlss\nvngx_dlss.dll"
    !insertmacro Companion ${Action} "\dlss" "nvngx_dlss.dll" "dlss\nvngx_dlss.dll"
    !if /FileExists "${BIN_DIR}\dlss\nvngx_dlssd.dll"
      !insertmacro Companion ${Action} "\dlss" "nvngx_dlssd.dll" "dlss\nvngx_dlssd.dll"
    !endif
    !if /FileExists "${BIN_DIR}\dlss\nvngx_dlssg.dll"
      !insertmacro Companion ${Action} "\dlss" "nvngx_dlssg.dll" "dlss\nvngx_dlssg.dll"
    !endif
  !endif
  !if /FileExists "${BIN_DIR}\streamline\sl.interposer.dll"
    ; A bundled interposer must see SR on the first NGX initialization.
    ; Use the same staged SR/RR files for both search paths.
    !if /FileExists "${BIN_DIR}\dlss\nvngx_dlss.dll"
      !insertmacro Companion ${Action} "\streamline" "nvngx_dlss.dll" "dlss\nvngx_dlss.dll"
    !else
      !insertmacro Companion ${Action} "\streamline" "nvngx_dlss.dll" "streamline\nvngx_dlss.dll"
    !endif
    !if /FileExists "${BIN_DIR}\dlss\nvngx_dlssd.dll"
      !insertmacro Companion ${Action} "\streamline" "nvngx_dlssd.dll" "dlss\nvngx_dlssd.dll"
    !else if /FileExists "${BIN_DIR}\streamline\nvngx_dlssd.dll"
      !insertmacro Companion ${Action} "\streamline" "nvngx_dlssd.dll" "streamline\nvngx_dlssd.dll"
    !endif
    !insertmacro Companion ${Action} "\streamline" "nvngx_dlssg.dll" "streamline\nvngx_dlssg.dll"
    !insertmacro Companion ${Action} "\streamline" "sl.common.dll" "streamline\sl.common.dll"
    !insertmacro Companion ${Action} "\streamline" "sl.dlss_g.dll" "streamline\sl.dlss_g.dll"
    !insertmacro Companion ${Action} "\streamline" "sl.interposer.dll" "streamline\sl.interposer.dll"
    !insertmacro Companion ${Action} "\streamline" "sl.pcl.dll" "streamline\sl.pcl.dll"
    !insertmacro Companion ${Action} "\streamline" "sl.reflex.dll" "streamline\sl.reflex.dll"
  !endif
  !if /FileExists "${BIN_DIR}\virage\VIrage-App.exe"
    !if "${Action}" == "install"
      SetOutPath "$INSTDIR\bin\virage"
      File /r "${BIN_DIR}\virage\*.*"
    !else
      RMDir /r "$INSTDIR\bin\virage"
    !endif
  !endif
!macroend

Section "DarlingLucia Launcher & Runtime" SecMain
  SetOutPath "$INSTDIR"
  File "/oname=DarlingLucia Launcher.exe" "${LAUNCHER_EXE}"

  SetOutPath "$INSTDIR\bin"
  File "/oname=DarlingLucia.exe" "${RUNTIME_EXE}"
  File "/oname=victory.exe" "${RUNTIME_EXE}"
  !insertmacro Companions install
  SetOutPath "$INSTDIR"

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
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia" "Publisher" "DarlingLucia"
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
  Delete "$INSTDIR\bin\victory.exe"
  !insertmacro Companions uninstall
  RMDir "$INSTDIR\bin\D3D12"
  RMDir "$INSTDIR\bin\dlss"
  RMDir "$INSTDIR\bin\fsr"
  RMDir "$INSTDIR\bin\mfg"
  RMDir "$INSTDIR\bin\streamline"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR\bin"
  RMDir "$INSTDIR"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DarlingLucia"
  DeleteRegKey HKCU "Software\DarlingLucia"
SectionEnd
