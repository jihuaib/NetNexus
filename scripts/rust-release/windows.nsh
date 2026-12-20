; electron-builder inserts customInit before any removal of a previous version.
!macro customInit
    ${IfNot} ${AtLeastWin10}
        MessageBox MB_OK|MB_ICONSTOP "NetNexus requires Windows 10 or later." /SD IDOK
        SetErrorLevel 1
        Quit
    ${EndIf}
!macroend

; The x64 installer uses the 64-bit registry view. An all-users install needs a machine-wide runtime.
!define WEBVIEW2_CLIENT "Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
!macro readWebViewVersion
    ReadRegStr $0 HKLM "Software\WOW6432Node\${WEBVIEW2_CLIENT}" "pv"
    ${If} $0 == ""
    ${OrIf} $0 == "0.0.0.0"
        ${If} $installMode == "CurrentUser"
            ReadRegStr $0 HKCU "Software\${WEBVIEW2_CLIENT}" "pv"
        ${EndIf}
    ${EndIf}
!macroend

!macro customHeader
    !ifndef BUILD_UNINSTALLER
        ManifestSupportedOS all
        ; Run after install-mode selection but before electron-builder's main section uninstalls the old app.
        Section "-WebView2"
            ; For silent machine upgrades the main section relaunches the installer elevated.
            ${If} ${Silent}
            ${AndIf} $hasPerMachineInstallation == "1"
            ${AndIfNot} ${UAC_IsAdmin}
                Return
            ${EndIf}
            !insertmacro readWebViewVersion
            ${If} $0 == ""
            ${OrIf} $0 == "0.0.0.0"
                InitPluginsDir
                SetCompress off
                File /oname=$PLUGINSDIR\WebView2.exe "${PROJECT_DIR}/MicrosoftEdgeWebView2RuntimeInstallerX64.exe"
                SetCompress auto
                ClearErrors
                ExecWait '"$PLUGINSDIR\WebView2.exe" /silent /install' $1
                IfErrors webViewFailed
                StrCmp $1 "0" 0 webViewFailed
                !insertmacro readWebViewVersion
                StrCmp $0 "" webViewFailed
                StrCmp $0 "0.0.0.0" webViewFailed
            ${EndIf}
            Return
            webViewFailed:
                MessageBox MB_OK|MB_ICONSTOP "Could not install Microsoft Edge WebView2 Runtime." /SD IDOK
                SetErrorLevel 1
                Quit
        SectionEnd
    !endif
!macroend
