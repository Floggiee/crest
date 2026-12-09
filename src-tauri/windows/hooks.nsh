; Installer hooks (tauri.conf.json, bundle.windows.nsis.installerHooks).

; The optional Win-key task is offered by the interactive installer. Passive and silent updates keep the protected
; helper installed by the user's original approval, and never request administrator rights in the background.
!macro NSIS_HOOK_POSTINSTALL
  ${IfNot} ${Silent}
  ${AndIf} $PassiveMode <> 1
    IfFileExists "$INSTDIR\crest-win-key.exe" 0 +2
    ExecWait '"$INSTDIR\crest-win-key.exe" --offer-install'
  ${EndIf}
!macroend

; Windows' notification banners that Crest turned off, and the volume and brightness indicator and the taskbar it keeps
; hidden, come back, and so do the Windows keys the bar took (banners.rs, osd.rs, taskbar/explorer.rs, taskbar/keys.rs). Runs before the uninstaller closes Crest through the Restart
; Manager, which ends Crest with WM_ENDSESSION (tao turns that into RunEvent::Exit, where Crest restores again).
!macro NSIS_HOOK_PREUNINSTALL
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --restore-banners'
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --restore-osd'
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --restore-taskbar'
  ; Tauri's manual reinstall runs the old uninstaller in place with _?=. A standalone uninstall runs from a temp copy.
  ${If} $UpdateMode <> 1
  ${AndIfNot} ${Silent}
  ${AndIf} $PassiveMode <> 1
  ${AndIf} $EXEDIR != $INSTDIR
    IfFileExists "$INSTDIR\crest-win-key.exe" 0 +2
    ExecWait '"$INSTDIR\crest-win-key.exe" --offer-remove'
  ${EndIf}
!macroend
