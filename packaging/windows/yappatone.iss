; Inno Setup script for the Yappatone installer.
; Build: iscc /DAppVersion=0.1.1 packaging\windows\yappatone.iss  (after `cargo build --release`)

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
; Never change AppId: it's how Windows recognises updates and the uninstaller.
AppId={{19A84D8B-F940-49B7-BA75-6B2B4A435869}
AppName=Yappatone
AppVersion={#AppVersion}
AppVerName=Yappatone {#AppVersion}
AppPublisher=Yappatone contributors
AppPublisherURL=https://github.com/johnnydevelops/yappatone
AppSupportURL=https://github.com/johnnydevelops/yappatone/issues
; Installs for the current user: no administrator prompt.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DefaultDirName={autopf}\Yappatone
DisableProgramGroupPage=yes
DisableDirPage=auto
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=yappatone.ico
UninstallDisplayIcon={app}\yappatone.exe
UninstallDisplayName=Yappatone
; Close a running Yappatone before updating it.
CloseApplications=yes
RestartApplications=no
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
OutputDir=..\..\dist
OutputBaseFilename=yappatone-v{#AppVersion}-windows-x86_64-setup

[Tasks]
Name: "desktopicon"; Description: "Add a desktop shortcut"; Flags: unchecked

[Files]
Source: "..\..\target\release\yappatone.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\THIRD_PARTY.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\docs\*.md"; DestDir: "{app}\docs"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Yappatone"; Filename: "{app}\yappatone.exe"
Name: "{autodesktop}\Yappatone"; Filename: "{app}\yappatone.exe"; Tasks: desktopicon

[Registry]
; "Start when I log in" writes this value. Remove it on uninstall, never create it here.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Yappatone"; Flags: dontcreatekey uninsdeletevalue

[Run]
Filename: "{app}\yappatone.exe"; Description: "Start Yappatone"; Flags: nowait postinstall skipifsilent

; Settings, sounds and voices stay in %APPDATA%\Yappatone, so reinstalling keeps them.
