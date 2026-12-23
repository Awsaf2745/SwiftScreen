; Per-user installer. It asks for administrator rights only to add what is missing:
; the driver for the extra screen (host), and Microsoft's media components, which
; the N editions of Windows come without.
; Built by build-installers.ps1, which passes KIND (host/client), NAME and VERSION.
Unicode true
!include "MUI2.nsh"
!include "x64.nsh"
!include "WinVer.nsh"

!define EXE "swiftscreen-${KIND}.exe"
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${NAME}"

Name "${NAME}"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\${NAME}"
InstallDirRegKey HKCU "${UNKEY}" "InstallLocation"
RequestExecutionLevel user
ManifestDPIAware true
; Plain zlib: heavily packed installers look suspicious to virus scanners.
SetCompressor zlib
BrandingText "SwiftScreen ${VERSION}"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "SwiftScreen"
VIAddVersionKey "FileDescription" "${NAME} Setup"
VIAddVersionKey "CompanyName" "Awsaf2745"
VIAddVersionKey "LegalCopyright" "MIT License"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

!define MUI_ICON "${ROOT}\assets\${KIND}.ico"
!define MUI_UNICON "${ROOT}\assets\${KIND}.ico"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "Install ${NAME}"
!define MUI_WELCOMEPAGE_TEXT "${INTRO}"
!define MUI_FINISHPAGE_TITLE "${NAME} is installed"
!define MUI_FINISHPAGE_TEXT "It starts with Windows and stays in the notification area when you close its window. You can change that in its settings."
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Open ${NAME}"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  ${IfNot} ${RunningX64}
  ${OrIfNot} ${AtLeastWin10}
    MessageBox MB_ICONSTOP "${NAME} needs 64-bit Windows 10 or 11."
    Abort
  ${EndIf}
FunctionEnd

Section
  SetOutPath "$INSTDIR"
  ; Ask a running copy to close; it returns once that copy has gone.
  IfFileExists "$INSTDIR\${EXE}" 0 +2
    ExecWait '"$INSTDIR\${EXE}" --quit'
  File "${ROOT}\target\release\${EXE}"
  File "/oname=Licenses.txt" "${ROOT}\THIRD-PARTY.txt"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${UNKEY}" "DisplayName" "${NAME}"
  WriteRegStr HKCU "${UNKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNKEY}" "Publisher" "Awsaf2745"
  WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${UNKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNKEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegStr HKCU "${UNKEY}" "URLInfoAbout" "https://github.com/Awsaf2745/SwiftScreen"
  WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNKEY}" "EstimatedSize" 1100
  ${DisableX64FSRedirection}
  ${IfNot} ${FileExists} "$WINDIR\System32\mfplat.dll"
    DetailPrint "Getting Microsoft's Media Feature Pack, which this edition of Windows lacks. This takes a few minutes..."
    ExecShellWait "runas" "$WINDIR\System32\Dism.exe" "/Online /Add-Capability /CapabilityName:Media.MediaFeaturePack~~~~0.0.1.0 /Quiet /NoRestart" SW_HIDE
    SetRebootFlag true
  ${EndIf}
  !if "${KIND}" == "host"
    ; Without the media components the app can't start yet. It offers the driver later.
    ${If} ${FileExists} "$WINDIR\System32\mfplat.dll"
      DetailPrint "Checking the driver for the extra screen. If it is missing, Windows asks for your permission to install it..."
      ; Says by itself what went wrong.
      ${If} ${Silent}
        ExecWait '"$INSTDIR\${EXE}" --install-driver 0 --quiet' $0
      ${Else}
        ExecWait '"$INSTDIR\${EXE}" --install-driver $HWNDPARENT' $0
      ${EndIf}
      ${If} $0 = 0
        DetailPrint "The driver is installed."
      ${Else}
        DetailPrint "The driver is not installed. You can try again in ${NAME}."
      ${EndIf}
    ${EndIf}
  !endif
  ${EnableX64FSRedirection}
SectionEnd

Section "Uninstall"
  ExecWait '"$INSTDIR\${EXE}" --quit'
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\Licenses.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${NAME}.lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${NAME}"
  DeleteRegKey HKCU "${UNKEY}"
  ; Settings and pairing secrets of this app only; the other one may remain.
  Delete "$APPDATA\SwiftScreen\${KIND}.ini"
  Delete "$APPDATA\SwiftScreen\${KIND}.log"
  Delete "$APPDATA\SwiftScreen\${KIND}.old.log"
  RMDir "$APPDATA\SwiftScreen"
SectionEnd
