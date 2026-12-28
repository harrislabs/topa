; Inno Setup script for the Windows installer. Built by scripts/package-windows.ps1,
; which passes /DAppVersion=<version>.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{252B7288-C4B5-4B5F-B563-50CE6988FD80}
AppName=Topa
SetupIconFile=..\..\assets\icon\topa.ico
AppVersion={#AppVersion}
AppPublisher=Topa
DefaultDirName={localappdata}\Programs\Topa
DefaultGroupName=Topa
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename=topa-{#AppVersion}-windows-x64-setup
UninstallDisplayIcon={app}\topa.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
; Refreshes the shell icon cache at the end of setup so the taskbar and Explorer pick up a new icon.
ChangesAssociations=yes

[Files]
Source: "..\..\target\release\topa.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-MIT"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE-APACHE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Topa"; Filename: "{app}\topa.exe"; AppUserModelID: "Topa"

[Run]
; Normal install: offer to start the app at the end.
Filename: "{app}\topa.exe"; Description: "Launch Topa"; Flags: nowait postinstall skipifsilent
; Silent install (used by the in-app updater): start the app again on its own.
Filename: "{app}\topa.exe"; Flags: nowait runasoriginaluser; Check: WizardSilent

[Code]
// Silent installs (the in-app updater): leftover Explorer-menu host processes are the same exe as the app and would
// keep it locked, so end every other topa.exe before files are replaced.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  Result := '';
  if WizardSilent then
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM topa.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;
