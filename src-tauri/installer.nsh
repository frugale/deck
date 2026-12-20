; Colours from src/renderer/tokens.css (paper 0D1013, paper-2 15191C, paper-3 06080B, ink ECEFF2); the art is in installer/.
!define MUI_BGCOLOR 0D1013
!define MUI_TEXTCOLOR ECEFF2
!define MUI_HEADERIMAGE_RIGHT
!define MUI_INSTFILESPAGE_COLORS "ECEFF2 06080B"

; installer/installer.nsi (Tauri's template) calls DarkPage on every page: dark title bar, window and controls.
!macro FRUGAL_DARK UN
Function ${UN}DarkChildren ; $0 parent window
  StrCpy $1 0
  loop:
    FindWindow $1 "" "" $0 $1
    StrCmp $1 0 done
    System::Call 'user32::GetClassNameW(p r1, w .r2, i 64)'
    StrCmp $2 "Button" button
    StrCmp $2 "Edit" edit
    StrCmp $2 "Static" static
    StrCmp $2 "SysListView32" themed
    Goto loop
  button:
    System::Call 'user32::GetWindowLongW(p r1, i -16) i .r2'
    IntOp $2 $2 & 0xF
    IntCmp $2 1 themed themed ; push buttons take the dark theme
    ; Themed check boxes, radio buttons and group boxes ignore text colours.
    System::Call 'uxtheme::SetWindowTheme(p r1, w "", w "")'
  static:
    SetCtlColors $1 ECEFF2 0D1013
    Goto loop
  edit:
    SetCtlColors $1 ECEFF2 15191C
  themed:
    System::Call 'uxtheme::SetWindowTheme(p r1, w "DarkMode_Explorer", p 0)'
    Goto loop
  done:
FunctionEnd

Function ${UN}DarkPage
  Push $0
  Push $1
  Push $2
  ; DWMWA_USE_IMMERSIVE_DARK_MODE, then DWMWA_CAPTION_COLOR (Windows 11) set to paper.
  System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i 20, *i 1, i 4)'
  System::Call 'dwmapi::DwmSetWindowAttribute(p $HWNDPARENT, i 35, *i 0x0013100D, i 4)'
  SetCtlColors $HWNDPARENT ECEFF2 0D1013
  StrCpy $0 $HWNDPARENT
  Call ${UN}DarkChildren
  FindWindow $0 "#32770" "" $HWNDPARENT
  SetCtlColors $0 ECEFF2 0D1013
  Call ${UN}DarkChildren
  Pop $2
  Pop $1
  Pop $0
FunctionEnd
!macroend
!insertmacro FRUGAL_DARK ""
!insertmacro FRUGAL_DARK "un."

; The Deck was called "Frugal Deck" (uninstall key, program folder and exe of that name). Its updater and Frugale Deck Setup run this
; installer silently, and the new name has its own uninstall key, so without this the old install would stay beside the new one.
; The old uninstaller runs first (shortcuts, registry entry, program files, administrator task); what it leaves of the key and the
; folder goes too, and only a folder named "Frugal Deck". The data folders are never touched.
!define OLD_DECK_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Frugal Deck"
!define OLD_DECK_EXE "frugal-deck.exe"

!macro REMOVE_OLD_DECK ROOT
  ReadRegStr $R0 ${ROOT} "${OLD_DECK_KEY}" "DisplayVersion"
  ${If} $R0 != ""
    ReadRegStr $R1 ${ROOT} "${OLD_DECK_KEY}" "InstallLocation"
    ; Stored with quotes around it.
    StrCpy $R2 $R1 1
    ${If} $R2 == "$\""
      StrCpy $R1 $R1 -1
      StrCpy $R1 $R1 "" 1
    ${EndIf}
    nsExec::Exec '"$SYSDIR\taskkill.exe" /F /T /IM ${OLD_DECK_EXE}'
    Pop $R2
    ${If} $R1 != ""
    ${AndIf} ${FileExists} "$R1\uninstall.exe"
      ; _?= keeps uninstall.exe in place instead of handing over to a copy, so ExecWait returns when it is done.
      ExecWait '"$R1\uninstall.exe" /S _?=$R1'
      Delete "$R1\uninstall.exe"
    ${EndIf}
    DeleteRegKey ${ROOT} "${OLD_DECK_KEY}"
    StrCpy $R2 $R1 "" -12
    ${If} $R2 == "\Frugal Deck"
    ${AndIf} ${FileExists} "$R1\${OLD_DECK_EXE}"
      RMDir /r "$R1"
    ${ElseIf} $R2 == "\Frugal Deck"
      RMDir "$R1"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro REMOVE_OLD_DECK HKCU
  !insertmacro REMOVE_OLD_DECK HKLM
!macroend

; Administrator chats register a scheduled task that starts this exe; uninstalling removes it (it fails quietly without the rights).
!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'schtasks.exe /Delete /TN "\Frugale Deck\Administrator helper" /F'
  nsExec::Exec 'schtasks.exe /Delete /TN "\Frugal Deck\Administrator helper" /F'
!macroend

; Frugale Deck Setup passes its own path in /SETUP=: a copy beside the Deck becomes the uninstaller Windows opens, in the
; Deck's style with the data choices; uninstall.exe stays as the quiet uninstaller.
!macro NSIS_HOOK_POSTINSTALL
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/SETUP=" $R1
  ${IfNot} ${Errors}
  ${AndIf} ${FileExists} "$R1"
    ${If} $R1 != "$INSTDIR\Frugale Deck Setup.exe"
      CopyFiles /SILENT "$R1" "$INSTDIR\Frugale Deck Setup.exe"
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\Frugale Deck Setup.exe"
      WriteRegStr SHCTX "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\Frugale Deck Setup.exe$\" --uninstall"
      WriteRegStr SHCTX "${UNINSTKEY}" "QuietUninstallString" "$\"$INSTDIR\uninstall.exe$\" /S"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  Delete "$INSTDIR\Frugale Deck Setup.exe"
  RMDir "$INSTDIR"
!macroend
