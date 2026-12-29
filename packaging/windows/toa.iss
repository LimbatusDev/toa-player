[Setup]
AppId={{4FEF73A2-4C45-4232-B607-5360B49C6082}
AppName=Toa
AppVersion={#ToaVersion}
AppPublisher=Limbatus
AppPublisherURL=https://github.com/LimbatusDev/toa-player
AppSupportURL=https://github.com/LimbatusDev/toa-player/issues
AppUpdatesURL=https://github.com/LimbatusDev/toa-player/releases
VersionInfoVersion={#ToaVersion}.0
DefaultDirName={localappdata}\Programs\Toa
PrivilegesRequired=lowest
MinVersion=10.0
#if ToaArch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
#endif
SetupIconFile=toa.ico
UninstallDisplayIcon={app}\toa.exe
OutputDir=..\..\dist
OutputBaseFilename=Toa-{#ToaVersion}-windows-{#ToaArch}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes

[Files]
Source: "..\..\dist\toa.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\THIRD-PARTY-NOTICES"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Toa"; Filename: "{app}\toa.exe"
