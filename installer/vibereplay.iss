; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
;
; Установщик VibeReplay (Inno Setup 6). Собирается скриптом build.ps1,
; который готовит папку out\stage и передаёт версию через /DAppVersion.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#define Stage "out\stage"

[Setup]
AppId={{6F1C9B52-4E0B-4D7A-9C55-7B1E2A9D0E31}
AppName=VibeReplay
AppVersion={#AppVersion}
AppVerName=VibeReplay {#AppVersion}
AppPublisher=VibeReplay
AppPublisherURL=https://github.com/Doshcanran/vibereplay
AppSupportURL=https://github.com/Doshcanran/vibereplay/issues
AppUpdatesURL=https://github.com/Doshcanran/vibereplay/releases
; Без прав администратора: в %LOCALAPPDATA%\Programs, как у большинства
; современных программ; при желании можно поставить для всех пользователей.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DefaultDirName={autopf}\VibeReplay
DefaultGroupName=VibeReplay
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\vibereplay.exe
UninstallDisplayName=VibeReplay
SetupIconFile={#Stage}\app.ico
LicenseFile={#Stage}\LICENSE.txt
OutputDir=out
OutputBaseFilename=VibeReplay-Setup-{#AppVersion}
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.19041
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
; Запущенную копию из папки установки закрывает StopRunningCopy (ниже),
; Restart Manager — запасной вариант.
CloseApplications=force
RestartApplications=no

[Languages]
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "en"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
ru.DesktopIcon=Создать значок на рабочем столе
en.DesktopIcon=Create a desktop shortcut
ru.Launch=Запустить VibeReplay
en.Launch=Launch VibeReplay

[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopIcon}"; Flags: unchecked

[Files]
Source: "{#Stage}\vibereplay.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\ffmpeg.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\ffprobe.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\VibeReplay"; Filename: "{app}\vibereplay.exe"
Name: "{autodesktop}\VibeReplay"; Filename: "{app}\vibereplay.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\vibereplay.exe"; Description: "{cm:Launch}"; Flags: nowait postinstall skipifsilent

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

// Закрывает VibeReplay, запущенный именно из этой папки (его ffmpeg
// завершится сам: он в Job Object программы). Копии из других мест не трогает.
procedure StopRunningCopy(Dir: String);
var
  Code: Integer;
begin
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -Command "Get-Process vibereplay -ErrorAction SilentlyContinue | ' +
    'Where-Object { $_.Path -like ''' + Dir + '\*'' } | Stop-Process -Force; Start-Sleep -Milliseconds 800"',
    '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopRunningCopy(ExpandConstant('{app}'));
  Result := '';
end;

function InitializeUninstall(): Boolean;
begin
  StopRunningCopy(ExpandConstant('{app}'));
  Result := True;
end;

// Автозапуск включается в самой программе (HKCU\...\Run\VibeReplay).
// При удалении убираем его, только если он указывает на эту установку,
// чтобы не сломать копию программы, запущенную из другого места.
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Value: String;
begin
  if CurUninstallStep = usUninstall then
    if RegQueryStringValue(HKCU, RunKey, 'VibeReplay', Value) then
      if Pos(Lowercase(ExpandConstant('{app}\vibereplay.exe')), Lowercase(Value)) > 0 then
        RegDeleteValue(HKCU, RunKey, 'VibeReplay');
end;
