; Per-user setup for Image Viewer.
; makensis /DVERSION=<x.y.z> /DSRCDIR=<folder with exe and dlls> /DOUTFILE=<path> installer\ImageViewer.nsi

!ifndef VERSION | SRCDIR | OUTFILE
  !error "Define VERSION, SRCDIR and OUTFILE"
!endif

Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel user
; A file that cannot be written fails the setup instead of being skipped into a mixed install.
AllowSkipFiles off

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\ImageViewer"
!define VELOPACK_UPDATE "$LOCALAPPDATA\Dragon.ImageViewer\Update.exe"

Name "Image Viewer"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Image Viewer"

VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Image Viewer"
VIAddVersionKey "CompanyName" "DragonOfMercy"
VIAddVersionKey "FileDescription" "Image Viewer Setup"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "DragonOfMercy"

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

; makensis runs from the script folder, so this path is relative to it (${__FILEDIR__} breaks on a relative script path).
!define MUI_ICON "..\app\assets\ImageViewer.ico"
!define MUI_UNICON "..\app\assets\ImageViewer.ico"

!define MUI_FINISHPAGE_RUN "$INSTDIR\ImageViewer.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch Image Viewer"

; No directory page: the folder is always the default one, so updates and the app's install check find it.
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Function .onInit
  ; The updating app passes its pid: wait for it to exit so its exe and dlls can be replaced.
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/WAITPID=" $R1
  ${IfNot} ${Errors}
    IntOp $R1 $R1 + 0
    System::Call 'kernel32::OpenProcess(i 0x100000, i 0, i R1) p.r1'
    ${If} $1 P<> 0
      System::Call 'kernel32::WaitForSingleObject(p r1, i 30000) i.r2'
      System::Call 'kernel32::CloseHandle(p r1)'
      ; WAIT_TIMEOUT: the app still holds its files, leave the old install intact.
      ${If} $2 = 0x102
        Abort
      ${EndIf}
    ${EndIf}
  ${EndIf}
FunctionEnd

Section "Install"
  ; A Velopack copy (2.x up to 2.6) is removed first; its exit code does not matter.
  ${If} ${FileExists} "${VELOPACK_UPDATE}"
    ExecWait '"${VELOPACK_UPDATE}" uninstall --silent'
  ${EndIf}

  ; The app is not single-instance: another window still locks the exe and dlls, so check before replacing anything.
  ${If} ${FileExists} "$INSTDIR\ImageViewer.exe"
    retry:
    ClearErrors
    FileOpen $0 "$INSTDIR\ImageViewer.exe" a
    ${If} ${Errors}
      MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Close Image Viewer and click Retry." /SD IDCANCEL IDRETRY retry
      Abort
    ${EndIf}
    FileClose $0
  ${EndIf}

  SetOutPath "$INSTDIR"
  File "${SRCDIR}\ImageViewer.exe"
  File "${SRCDIR}\*.dll"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateShortcut "$SMPROGRAMS\Image Viewer.lnk" "$INSTDIR\ImageViewer.exe"

  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "Image Viewer"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "DragonOfMercy"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\ImageViewer.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" "$\"$INSTDIR\Uninstall.exe$\""
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" "$\"$INSTDIR\Uninstall.exe$\" /S"
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0

  ExecWait '"$INSTDIR\ImageViewer.exe" --register'

  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/RELAUNCH" $R1
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\ImageViewer.exe"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  ExecWait '"$INSTDIR\ImageViewer.exe" --unregister'

  Delete "$SMPROGRAMS\Image Viewer.lnk"
  Delete "$INSTDIR\ImageViewer.exe"
  Delete "$INSTDIR\*.dll"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  ; Only the app's own update cache, and its parent if that leaves it empty.
  RMDir /r "$LOCALAPPDATA\Image Viewer\updates"
  RMDir "$LOCALAPPDATA\Image Viewer"

  ; Settings under Software\Dragon Industries are kept on purpose.
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
