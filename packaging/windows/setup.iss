; Installer for Windows, made with Inno Setup: iscc /DVersion=0.1.0 packaging\windows\setup.iss
; Expects the program with its libraries in dist\vlc-rust.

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
OutputDir=..\..\dist
OutputBaseFilename=vlc-rust-{#Version}-windows-x64-setup
SetupIconFile=..\..\assets\icon\vlc-rust.ico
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
Source: "..\..\dist\vlc-rust\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{group}\{#Name}"; Filename: "{app}\vlc-rust.exe"
Name: "{autodesktop}\{#Name}"; Filename: "{app}\vlc-rust.exe"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\VLCRust.Media"; ValueType: string; ValueData: "Media file"; Flags: uninsdeletekey; Tasks: associate
Root: HKA; Subkey: "Software\Classes\VLCRust.Media\DefaultIcon"; ValueType: string; ValueData: "{app}\vlc-rust.exe,0"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\VLCRust.Media\shell\open\command"; ValueType: string; ValueData: """{app}\vlc-rust.exe"" ""%1"""; Tasks: associate
Root: HKA; Subkey: "Software\Classes\VLCRust.Media\shell\enqueue"; ValueType: string; ValueData: "Add to the queue"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\VLCRust.Media\shell\enqueue\command"; ValueType: string; ValueData: """{app}\vlc-rust.exe"" --enqueue ""%1"""; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "{#Name}"; Flags: uninsdeletekey; Tasks: associate
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Plays videos and music"; Tasks: associate
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "{#Name}"; ValueData: "Software\VLC Rust Edition\Capabilities"; Flags: uninsdeletevalue; Tasks: associate

#define Kinds "mkv,mp4,m4v,avi,mov,wmv,webm,flv,mpg,mpeg,ts,m2ts,mts,vob,3gp,ogv,divx,rm,rmvb,asf,mxf,mp3,flac,m4a,aac,ogg,opus,wav,wma,ac3,dts,ape,aiff,m3u,m3u8,pls,xspf,cue"
#define Rest Kinds
#sub One
  #define Cut Pos(",", Rest)
  #define Kind (Cut > 0 ? Copy(Rest, 1, Cut - 1) : Rest)
Root: HKA; Subkey: "Software\VLC Rust Edition\Capabilities\FileAssociations"; ValueType: string; ValueName: ".{#Kind}"; ValueData: "VLCRust.Media"; Tasks: associate
Root: HKA; Subkey: "Software\Classes\.{#Kind}\OpenWithProgids"; ValueType: none; ValueName: "VLCRust.Media"; Flags: uninsdeletevalue; Tasks: associate
  #define Rest (Cut > 0 ? Copy(Rest, Cut + 1) : "")
#endsub
#for {0; Len(Rest) > 0; 0} One

[Run]
Filename: "{app}\vlc-rust.exe"; Description: "{cm:LaunchProgram,{#Name}}"; Flags: nowait postinstall skipifsilent
