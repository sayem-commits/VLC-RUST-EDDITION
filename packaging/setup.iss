; Installer for Windows, made with Inno Setup by package.sh, which puts the program and its
; libraries in dist\vlc-rust before.

#ifndef Version
  #define Version "0.0.0"
#endif
#define Name "VLC Rust Edition"

[Setup]
AppId={{6C1B4E0B-7E53-4F0A-9A43-2F7B6B0C6E11}
AppName={#Name}
AppVersion={#Version}
AppPublisher=sayem-commits
AppPublisherURL=https://github.com/sayem-commits/VLC-RUST-EDDITION
DefaultDirName={autopf}\{#Name}
DefaultGroupName={#Name}
DisableProgramGroupPage=yes
; Works without administrator rights, for the current user only.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=vlc-rust-{#Version}-windows-x64-setup
SetupIconFile=..\assets\icon\vlc-rust.ico
UninstallDisplayIcon={app}\vlc-rust.exe
UninstallDisplayName={#Name}
Compression=lzma2/max
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
ChangesAssociations=yes
WizardStyle=modern
MinVersion=10.0

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "associate"; Description: "Offer it for videos and music (choose it under Default apps in the Windows settings)"

[Files]
Source: "..\dist\vlc-rust\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{group}\{#Name}"; Filename: "{app}\vlc-rust.exe"; AppUserModelID: "sayem-commits.VLCRustEdition"
Name: "{autodesktop}\{#Name}"; Filename: "{app}\vlc-rust.exe"; AppUserModelID: "sayem-commits.VLCRustEdition"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\VLCRust.Media"; ValueType: string; ValueData: "Media file"; Flags: uninsdeletekey; Tasks: associate
Root: HKA; Subkey: "Software\Classes\VLCRust.Media\DefaultIcon"; ValueType: string; ValueData: "{app}\vlc-rust.exe,0"; Tasks: associate
; More than 15 files at a time.
Root: HKA; Subkey: "Software\Classes\VLCRust.Media\shell\open"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Player"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\VLCRust.Media\shell\open\command"; ValueType: string; ValueData: """{app}\vlc-rust.exe"" ""%1"""; Tasks: associate
Root: HKA; Subkey: "Software\Classes\VLCRust.Media\shell\enqueue"; ValueType: string; ValueData: "Add to the queue"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\VLCRust.Media\shell\enqueue"; ValueType: string; ValueName: "MultiSelectModel"; ValueData: "Player"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\VLCRust.Media\shell\enqueue\command"; ValueType: string; ValueData: """{app}\vlc-rust.exe"" --enqueue ""%1"""; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "{#Name}"; Flags: uninsdeletekey; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Plays videos and music"; Tasks: associate
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "{#Name}"; ValueData: "Software\VLC Rust Edition\Capabilities"; Flags: uninsdeletevalue; Tasks: associate

Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mkv"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.mkv\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mp4"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.mp4\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m4v"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.m4v\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".avi"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.avi\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mov"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.mov\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wmv"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.wmv\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".webm"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.webm\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".flv"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.flv\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mpg"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.mpg\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mpeg"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.mpeg\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ts"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.ts\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m2ts"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.m2ts\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mts"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.mts\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".vob"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.vob\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".3gp"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.3gp\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ogv"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.ogv\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".divx"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.divx\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".rm"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.rm\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".rmvb"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.rmvb\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".asf"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.asf\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mxf"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.mxf\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mp3"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.mp3\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".flac"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.flac\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m4a"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.m4a\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".aac"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.aac\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ogg"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.ogg\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".opus"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.opus\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wav"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.wav\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wma"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.wma\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ac3"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.ac3\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".dts"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.dts\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ape"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.ape\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".aiff"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.aiff\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m3u"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.m3u\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m3u8"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.m3u8\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".pls"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.pls\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".xspf"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.xspf\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".cue"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.cue\OpenWithProgids"; ValueType: string; ValueName: "VLCRust.Media"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate

[Run]
Filename: "{app}\vlc-rust.exe"; Description: "{cm:LaunchProgram,{#Name}}"; Flags: nowait postinstall skipifsilent
