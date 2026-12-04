; Registers LinkLane as a browser, so Windows lists it under
; Settings > Apps > Default apps and can send it http and https links.
;
; Tauri's own deep-link registration would take over the `http` and `https`
; classes themselves (tauri.windows.conf.json turns it off). Windows wants a
; browser to register a ProgId and its capabilities instead, and leaves the
; choice of default to the person.
;
; SHCTX is HKCU for the default per-user install and HKLM for a per-machine one.

!define LINKLANE_PROGID "LinkLaneURL"
!define LINKLANE_CLIENT "Software\Clients\StartMenuInternet\LinkLane"

!macro NSIS_HOOK_POSTINSTALL
  ; The ProgId links and .html files open with.
  WriteRegStr SHCTX "Software\Classes\${LINKLANE_PROGID}" "" "LinkLane URL"
  WriteRegStr SHCTX "Software\Classes\${LINKLANE_PROGID}" "FriendlyTypeName" "LinkLane URL"
  WriteRegStr SHCTX "Software\Classes\${LINKLANE_PROGID}\Application" "ApplicationName" "LinkLane"
  WriteRegStr SHCTX "Software\Classes\${LINKLANE_PROGID}\Application" "ApplicationIcon" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr SHCTX "Software\Classes\${LINKLANE_PROGID}\DefaultIcon" "" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr SHCTX "Software\Classes\${LINKLANE_PROGID}\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'

  ; The registered browser and what it can open.
  WriteRegStr SHCTX "${LINKLANE_CLIENT}" "" "LinkLane"
  WriteRegStr SHCTX "${LINKLANE_CLIENT}\DefaultIcon" "" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr SHCTX "${LINKLANE_CLIENT}\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe"'
  WriteRegStr SHCTX "${LINKLANE_CLIENT}\Capabilities" "ApplicationName" "LinkLane"
  WriteRegStr SHCTX "${LINKLANE_CLIENT}\Capabilities" "ApplicationDescription" "Every link finds its lane to the right browser"
  WriteRegStr SHCTX "${LINKLANE_CLIENT}\Capabilities" "ApplicationIcon" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr SHCTX "${LINKLANE_CLIENT}\Capabilities\StartMenu" "StartMenuInternet" "LinkLane"
  WriteRegStr SHCTX "${LINKLANE_CLIENT}\Capabilities\URLAssociations" "http" "${LINKLANE_PROGID}"
  WriteRegStr SHCTX "${LINKLANE_CLIENT}\Capabilities\URLAssociations" "https" "${LINKLANE_PROGID}"
  WriteRegStr SHCTX "${LINKLANE_CLIENT}\Capabilities\FileAssociations" ".htm" "${LINKLANE_PROGID}"
  WriteRegStr SHCTX "${LINKLANE_CLIENT}\Capabilities\FileAssociations" ".html" "${LINKLANE_PROGID}"
  WriteRegStr SHCTX "Software\RegisteredApplications" "LinkLane" "${LINKLANE_CLIENT}\Capabilities"

  ; SHCNE_ASSOCCHANGED, so Settings sees the new browser right away.
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue SHCTX "Software\RegisteredApplications" "LinkLane"
  DeleteRegKey SHCTX "${LINKLANE_CLIENT}"
  DeleteRegKey SHCTX "Software\Classes\${LINKLANE_PROGID}"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend
