; GlassDesk Per-User Inno Setup 6 Installer Script (WP-5.4)
; Zero-UAC installation under {localappdata}\Programs\GlassDesk.

#define MyAppName "GlassDesk"
#define MyAppVersion "1.0.0"
#define MyAppPublisher "GlassDesk Contributors"
#define MyAppExeName "glassdesk.exe"

[Setup]
AppId={{8E744B2F-6B2C-4E19-B7D5-2F7C8A6D9101}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\Programs\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=GlassDesk-v{#MyAppVersion}-win64-setup
SetupIconFile=..\..\assets\windows\glassdesk.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "autostart"; Description: "Start GlassDesk automatically when signing in to Windows"; GroupDescription: "Startup:"

[Files]
Source: "..\..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\GlassDesk — Khôi phục biểu tượng desktop"; Filename: "{app}\{#MyAppExeName}"; Parameters: "--restore-desktop-icons"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "GlassDesk"; ValueData: """{app}\{#MyAppExeName}"" --minimized"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\{#MyAppExeName}"; Parameters: "--restore-desktop-icons"; Flags: runhidden waituntilterminated; RunOnceId: "RestoreDesktopIcons"
