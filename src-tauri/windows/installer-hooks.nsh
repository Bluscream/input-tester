; Input Tester's additions to Tauri's NSIS installer (bundle.windows.nsis.installerHooks).
;
; Closing the app: before files are replaced or removed, an installed copy that is running is
; asked to quit (`--quit`), so it gives the keyboard its own lighting back. Tauri's installer
; would otherwise close it by force.
;
; Shortcuts: "Input Tester.lnk" in the Start Menu, on the desktop or in the Startup folder may
; be the user's own (another copy, extra arguments). One that exists is never replaced: all
; three are copied when the installer opens and put back after the install, since both Tauri's
; Start Menu step and the uninstaller that the "already installed" page runs change them. The
; uninstaller removes only those that start the installed app.
;
; "Start with Windows" is opt-in: a first interactive install (or reinstalling the same version)
; asks, default No, and on yes puts a shortcut in the Startup folder that starts the app
; minimized. An update keeps the earlier answer, yes or no; /S, /P and /UPDATE never ask.
;
; This file is included before Tauri defines PRODUCTNAME and the rest: only the macros below,
; which it inserts later, can use them.

Var ItShortcutsSaved   ; 1 once the existing shortcuts are copied
Var ItWasInstalled     ; 1 if an installation existed when the installer opened
Var ItOldExe           ; the app of that installation (the install folder can be changed)
Var ItResult           ; answer of a check macro
Var ItWait             ; rounds waited for the app to quit

!define MUI_CUSTOMFUNCTION_GUIINIT ItSaveShortcuts

; ---- shortcuts ------------------------------------------------------------------------------

!macro ItSaveShortcut shortcut copy
  ${If} ${FileExists} "${shortcut}"
    CopyFiles /SILENT /FILESONLY "${shortcut}" "$PLUGINSDIR\${copy}"
  ${EndIf}
!macroend

!macro ItRestoreShortcut shortcut copy
  ${If} ${FileExists} "$PLUGINSDIR\${copy}"
    CopyFiles /SILENT /FILESONLY "$PLUGINSDIR\${copy}" "${shortcut}"
    ; Ours, and the app moved to another folder: point it there, arguments kept.
    ${If} $ItOldExe != "$INSTDIR\${MAINBINARYNAME}.exe"
      !insertmacro IsShortcutTarget "${shortcut}" "$ItOldExe"
      Pop $ItResult
      ${If} $ItResult = 1
        !insertmacro SetShortcutTarget "${shortcut}" "$INSTDIR\${MAINBINARYNAME}.exe"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

; ---- closing the app ------------------------------------------------------------------------

; Sets $ItResult to 1 if a process runs from `exe`, the way Tauri's own check does.
; Uses $0 to $3.
!macro ItCheckRunning exe
  StrCpy $ItResult 0
  !insertmacro RestartManager_StartSession $RestartManagerSession
  ${If} $RestartManagerSession != ""
    !insertmacro RestartManager_RegisterFile $RestartManagerSession "${exe}"
    ${If} $0 = 0
      System::Call 'RSTRTMGR::RmGetList(p $RestartManagerSession, *i .r1, *i .r2, p 0, *i .r3) i .r0'
      ${If} $0 = ${ERROR_MORE_DATA}
        StrCpy $ItResult 1
      ${EndIf}
    ${EndIf}
    !insertmacro RestartManager_EndSession $RestartManagerSession
  ${EndIf}
!macroend

; Asks the app installed as `exe` to quit if it is running, and waits up to 10 s for it to be gone (the
; app allows itself 5.5 s to restore the lighting). What still runs then is left to Tauri's
; check, which follows. `--quit` never opens a window: with nothing open it just exits.
;
; Versions before 0.1.15 do not know `--quit`: they would show an error box, or start. So the
; installed exe's version decides; Tauri's check closes the old ones as before.
!macro ItQuitApp exe
  ${If} ${FileExists} "${exe}"
    !insertmacro ItCheckRunning "${exe}"
    ${If} $ItResult = 1
      ClearErrors
      GetDLLVersion "${exe}" $0 $1
      ${If} ${Errors}
        StrCpy $0 0
        StrCpy $1 0
      ${EndIf}
      ; $0 is major * 65536 + minor, $1 is patch * 65536 + build. 983040 = 15 * 65536.
      ${If} $0 = 1
      ${AndIf} $1 U>= 983040
        StrCpy $0 2
      ${EndIf}
      ${If} $0 U> 1
        DetailPrint "Asking ${PRODUCTNAME} to close (it restores the keyboard lighting first)"
        Exec '"${exe}" --quit'
        ${For} $ItWait 1 40
          Sleep 250
          !insertmacro ItCheckRunning "${exe}"
          ${If} $ItResult = 0
            ${ExitFor}
          ${EndIf}
        ${Next}
      ${EndIf}
    ${EndIf}
    ClearErrors
  ${EndIf}
!macroend

; ---- Tauri's hooks --------------------------------------------------------------------------

; Inserted between the page definitions, outside any section: the place for functions.
!macro NSIS_HOOK_PREFINISHPAGE
  ; Runs when the window opens, before the page that can uninstall the old version; a silent
  ; install has no window and calls it from its section.
  Function ItSaveShortcuts
    ${If} $ItShortcutsSaved = 1
      Return
    ${EndIf}
    StrCpy $ItShortcutsSaved 1
    StrCpy $ItOldExe "$INSTDIR\${MAINBINARYNAME}.exe"
    ReadRegStr $ItResult SHCTX "${UNINSTKEY}" "UninstallString"
    ${If} $ItResult != ""
      StrCpy $ItWasInstalled 1
      ; Where that one is: with /D=, $INSTDIR is the new folder already. The value is quoted.
      StrCpy $ItResult $ItResult -1 1
      ${GetParent} "$ItResult" $ItResult
      StrCpy $ItOldExe "$ItResult\${MAINBINARYNAME}.exe"
    ${EndIf}
    InitPluginsDir
    !insertmacro ItSaveShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "it-startmenu.lnk"
    !insertmacro ItSaveShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "it-desktop.lnk"
    !insertmacro ItSaveShortcut "$SMSTARTUP\${PRODUCTNAME}.lnk" "it-startup.lnk"
    ClearErrors
  FunctionEnd

  ; The finish page's "Create desktop shortcut": not over one that exists.
  Function ItDesktopShortcut
    ${IfNot} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
      Call CreateOrUpdateDesktopShortcut
    ${EndIf}
  FunctionEnd
  !undef MUI_FINISHPAGE_SHOWREADME_FUNCTION
  !define MUI_FINISHPAGE_SHOWREADME_FUNCTION ItDesktopShortcut
!macroend

!macro NSIS_HOOK_PREINSTALL
  Call ItSaveShortcuts
  !insertmacro ItQuitApp "$INSTDIR\${MAINBINARYNAME}.exe"
  ; Another folder was picked: the copy in the old one may be running (only asked, not closed).
  ${If} $ItOldExe != "$INSTDIR\${MAINBINARYNAME}.exe"
    !insertmacro ItQuitApp "$ItOldExe"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro ItRestoreShortcut "$SMPROGRAMS\${PRODUCTNAME}.lnk" "it-startmenu.lnk"
  !insertmacro ItRestoreShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "it-desktop.lnk"
  !insertmacro ItRestoreShortcut "$SMSTARTUP\${PRODUCTNAME}.lnk" "it-startup.lnk"

  ; Ask on a first install, and when the same version is installed again ("0" is set by the
  ; "already installed" page; an update leaves the earlier answer alone).
  StrCpy $ItResult 1
  ${If} $ItWasInstalled = 1
  ${AndIf} $VersionCompareResult != "0"
    StrCpy $ItResult 0
  ${EndIf}
  ${If} ${Silent}
  ${OrIf} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
  ${OrIf} ${FileExists} "$SMSTARTUP\${PRODUCTNAME}.lnk"
    StrCpy $ItResult 0
  ${EndIf}
  ${If} $ItResult = 1
  ${AndIf} ${Cmd} `MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 \
    "Start ${PRODUCTNAME} automatically (minimized) when you sign in to Windows?$\r$\n$\r$\nIt captures input and drives the keyboard lighting while it runs." \
    /SD IDNO IDYES`
    CreateShortcut "$SMSTARTUP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe" "--minimized" \
      "$INSTDIR\${MAINBINARYNAME}.exe" 0 SW_SHOWNORMAL "" "${PRODUCTNAME}"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro ItQuitApp "$INSTDIR\${MAINBINARYNAME}.exe"
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Tauri's uninstaller treats the Start Menu and desktop shortcuts the same way.
  ${If} $UpdateMode <> 1
    !insertmacro IsShortcutTarget "$SMSTARTUP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $ItResult
    ${If} $ItResult = 1
      Delete "$SMSTARTUP\${PRODUCTNAME}.lnk"
    ${EndIf}
    ; Tauri's installer remembers the install folder here and its uninstaller leaves the key
    ; behind; an install writes it again.
    DeleteRegKey HKCU "Software\${MANUFACTURER}\${PRODUCTNAME}"
    DeleteRegKey /ifempty HKCU "Software\${MANUFACTURER}"
  ${EndIf}
!macroend
