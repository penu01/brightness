Unicode true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "WinVer.nsh"
!include "x64.nsh"

!define AppName "DimKit"
!define AppMutex "Local\DimKit_SingleInstance_Mutex"
!define WriterMutex "Local\DimKit_DisplayWriter_Mutex"
!define UninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\${AppName}"
!define RunKey "Software\Microsoft\Windows\CurrentVersion\Run"
!define StartMenuDir "$SMPROGRAMS\${AppName}"
!define DataDir "$APPDATA\${AppName}"

Name "${AppName}"
OutFile "${SetupPath}"
InstallDir "$LOCALAPPDATA\${AppName}"
InstallDirRegKey HKCU "${UninstallKey}" "InstallLocation"

!define MUI_ICON "..\assets\dimkit.ico"
!define MUI_UNICON "..\assets\dimkit.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\DimKit.exe"
!define MUI_FINISHPAGE_RUN_TEXT "DimKit'i aç"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!define MUI_UNCONFIRMPAGE_TEXT_TOP "DimKit, Başlat Menüsü kısayolları ve kayıtlı DimKit ayarları bu bilgisayardan kaldırılacak."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Turkish"

VIProductVersion "${BinaryVersion}"
VIAddVersionKey /LANG=${LANG_TURKISH} "ProductName" "${AppName}"
VIAddVersionKey /LANG=${LANG_TURKISH} "FileDescription" "DimKit Kurulum Programı"
VIAddVersionKey /LANG=${LANG_TURKISH} "ProductVersion" "${ProductVersion}"
VIAddVersionKey /LANG=${LANG_TURKISH} "FileVersion" "${BinaryVersion}"
VIAddVersionKey /LANG=${LANG_TURKISH} "CompanyName" "DimKit"
VIAddVersionKey /LANG=${LANG_TURKISH} "LegalCopyright" "DimKit"

!macro CheckRunning PREFIX
Function ${PREFIX}CheckRunning
  System::Call 'kernel32::CreateMutexW(p 0, i 0, w "Local\${AppName}_Setup_Mutex") p.r0 ?e'
  Pop $1
  ${If} $0 == 0
  ${OrIf} $1 == 183
    MessageBox MB_OK|MB_ICONEXCLAMATION "Bir DimKit kurulum veya kaldırma işlemi zaten açık." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}

  ; Keep the setup mutex open until this process exits.
  retry:
    System::Call 'kernel32::OpenMutexW(i 0x00100000, i 0, w "${AppMutex}") p.r0'
    ${If} $0 != 0
      System::Call 'kernel32::CloseHandle(p r0)'
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Devam etmek için DimKit'i sistem tepsisinden kapatın." /SD IDCANCEL IDRETRY retry
      SetErrorLevel 1
      Abort
    ${EndIf}
FunctionEnd
!macroend

!insertmacro CheckRunning ""
!insertmacro CheckRunning "un."

Function .onInit
  ${IfNot} ${AtLeastWin10}
  ${OrIfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "Bu paket 64 bit Windows 10 veya Windows 11 gerektirir." /SD IDOK
    SetErrorLevel 1
    Abort
  ${EndIf}
  SetRegView 64
FunctionEnd

Function un.onInit
  SetRegView 64
FunctionEnd

Function un.LockDisplayWriter
  retry:
    ; DimKit also uses this mutex when a command-line brightness change writes a gamma journal.
    System::Call 'kernel32::CreateMutexW(p 0, i 0, w "${WriterMutex}") p.r0 ?e'
    Pop $1
    ${If} $0 != 0
      ${If} $1 != 183
        Return
      ${EndIf}
      System::Call 'kernel32::CloseHandle(p r0)'
    ${EndIf}
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "DimKit ekran denetimi kullanımda. Açık DimKit işlemlerini kapatıp yeniden deneyin." /SD IDCANCEL IDRETRY retry
    SetErrorLevel 1
    Abort
FunctionEnd

Section "DimKit"
  Call CheckRunning
  SetOutPath "$INSTDIR"
  File "${PayloadDir}\DimKit.exe"
  File "${PayloadDir}\libEGL.dll"
  File "${PayloadDir}\libGLESv2.dll"
  File "${PayloadDir}\libc++.dll"
  File "${PayloadDir}\libunwind.dll"
  File "${PayloadDir}\zlib1.dll"
  File "${PayloadDir}\README.md"

  SetOutPath "$INSTDIR\graphics-licenses"
  File "${PayloadDir}\graphics-licenses\angleproject.txt"
  File "${PayloadDir}\graphics-licenses\libc++-runtime.txt"
  File "${PayloadDir}\graphics-licenses\libunwind.txt"
  File "${PayloadDir}\graphics-licenses\zlib.txt"

  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateDirectory "${StartMenuDir}"
  CreateShortcut "${StartMenuDir}\${AppName}.lnk" "$INSTDIR\DimKit.exe"
  CreateShortcut "${StartMenuDir}\${AppName} Kaldır.lnk" "$INSTDIR\Uninstall.exe"
  Delete "$SMPROGRAMS\${AppName}.lnk"
  WriteRegStr HKCU "${UninstallKey}" "DisplayName" "${AppName}"
  WriteRegStr HKCU "${UninstallKey}" "DisplayVersion" "${ProductVersion}"
  WriteRegStr HKCU "${UninstallKey}" "DisplayIcon" "$INSTDIR\DimKit.exe"
  WriteRegStr HKCU "${UninstallKey}" "Publisher" "DimKit"
  WriteRegStr HKCU "${UninstallKey}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UninstallKey}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UninstallKey}" "NoModify" 1
  WriteRegDWORD HKCU "${UninstallKey}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  Call un.CheckRunning
  Call un.LockDisplayWriter
  retryCleanup:
    ClearErrors
    Delete "${DataDir}\config.json"
    Delete "${DataDir}\config.json.tmp"
    Delete "${DataDir}\cli-gamma-session-*.json"
    Delete "${DataDir}\cli-gamma-session-*.tmp"
    Delete "${StartMenuDir}\${AppName}.lnk"
    Delete "${StartMenuDir}\${AppName} Kaldır.lnk"
    Delete "$SMPROGRAMS\${AppName}.lnk"
    Delete "$INSTDIR\DimKit.exe"
    Delete "$INSTDIR\libEGL.dll"
    Delete "$INSTDIR\libGLESv2.dll"
    Delete "$INSTDIR\libc++.dll"
    Delete "$INSTDIR\libunwind.dll"
    Delete "$INSTDIR\zlib1.dll"
    Delete "$INSTDIR\README.md"
    Delete "$INSTDIR\graphics-licenses\angleproject.txt"
    Delete "$INSTDIR\graphics-licenses\libc++-runtime.txt"
    Delete "$INSTDIR\graphics-licenses\libunwind.txt"
    Delete "$INSTDIR\graphics-licenses\zlib.txt"
    ${If} ${Errors}
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Bazı DimKit dosyaları silinemedi. Dosyaları kullanan programları kapatıp yeniden deneyin." /SD IDCANCEL IDRETRY retryCleanup
      SetErrorLevel 1
      Abort
    ${EndIf}
  RMDir "${DataDir}"
  RMDir "${StartMenuDir}"
  RMDir "$INSTDIR\graphics-licenses"
  DeleteRegValue HKCU "${RunKey}" "${AppName}"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UninstallKey}"
SectionEnd
