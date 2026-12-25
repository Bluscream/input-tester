; Input Tester's additions to Tauri's NSIS installer (bundle.windows.nsis.installerHooks).
;
; "Start with Windows" is opt-in: an interactive install asks once (default No) and, on yes,
; puts a shortcut in the user's Startup folder that starts the app minimized. A shortcut from an
; earlier install is refreshed without asking; a silent install (/S) never adds one. The
; uninstaller removes it again, along with the install-folder key Tauri's installer leaves.

!macro NSIS_HOOK_POSTINSTALL
  IfFileExists "$SMSTARTUP\${PRODUCTNAME}.lnk" it_startup_create 0
  IfSilent it_startup_done 0
  MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 \
    "Start ${PRODUCTNAME} automatically (minimized) when you sign in to Windows?$\r$\n$\r$\nIt captures input and drives the keyboard lighting while it runs." \
    /SD IDNO IDNO it_startup_done
  it_startup_create:
    CreateShortcut "$SMSTARTUP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe" "--minimized" \
      "$INSTDIR\${MAINBINARYNAME}.exe" 0 SW_SHOWNORMAL "" "${PRODUCTNAME}"
  it_startup_done:
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  Delete "$SMSTARTUP\${PRODUCTNAME}.lnk"
  ; Tauri's installer remembers the install folder here and its uninstaller leaves the key
  ; behind; an update writes it again.
  DeleteRegKey HKCU "Software\${MANUFACTURER}\${PRODUCTNAME}"
  DeleteRegKey /ifempty HKCU "Software\${MANUFACTURER}"
!macroend
