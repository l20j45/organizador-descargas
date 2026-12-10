; Inno Setup: instalador de Organizador de Descargas
; Compilar con: ISCC setup.iss

#define MyAppName "Organizador de Descargas"
#define MyAppVersion "0.4.8"
#define MyAppExe "organizar_descargas.exe"
#define MyAppGuid "{3922A019-5059-430F-9329-52B24A658E29}"

[Setup]
AppId={{#MyAppGuid}}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppName}
DefaultDirName={autopf}\OrganizadorDescargas
DefaultGroupName={#MyAppName}
OutputBaseFilename=OrganizadorDescargas-Setup-{#MyAppVersion}
OutputDir=installer
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
; Instalación por usuario: no pide UAC y {autopf} apunta a %LOCALAPPDATA%\Programs
PrivilegesRequired=lowest
UninstallDisplayIcon={app}\{#MyAppExe}
CloseApplications=yes
RestartApplications=no
LicenseFile=LICENSE.txt

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"

[Tasks]
Name: "desktopicon"; Description: "Crear icono en el escritorio"; \
    GroupDescription: "Accesos directos:"

[Files]
Source: "target\release\{#MyAppExe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExe}"
Name: "{group}\Desinstalar {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExe}"; Tasks: desktopicon

; Limpieza de integraciones (por si estaban activas al desinstalar)
[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; \
    ValueType: none; ValueName: "OrganizadorDescargas"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\Directory\shell\OrganizarDescargas"; \
    Flags: uninsdeletekey

[Run]
Filename: "{app}\{#MyAppExe}"; Description: "Ejecutar {#MyAppName} ahora"; \
    Flags: nowait postinstall skipifsilent

[UninstallDelete]
; El log y la config viven junto al exe; se limpian al desinstalar.
Type: filesandordirs; Name: "{app}\.organizador_log.jsonl"
Type: filesandordirs; Name: "{app}\organizador.toml"

[Code]
// Si ya hay una instalación previa (mismo AppId), devuelve su desinstalador.
function GetPrevUninstallString: String;
var
  UnInstPath: String;
  UnInstStr: String;
begin
  Result := '';
  // Ruta literal: los GUID con llaves no deben pasar por ExpandConstant.
  UnInstPath := 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{3922A019-5059-430F-9329-52B24A658E29}_is1';
  if RegQueryStringValue(HKCU, UnInstPath, 'UninstallString', UnInstStr) then
    Result := UnInstStr
  else if RegQueryStringValue(HKLM, UnInstPath, 'UninstallString', UnInstStr) then
    Result := UnInstStr;
end;

function StripQuotes(const S: String): String;
begin
  Result := S;
  if (Length(Result) >= 2) and (Result[1] = '"') and (Result[Length(Result)] = '"') then
    Result := Copy(Result, 2, Length(Result) - 2);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  UnInst: String;
  Res: Integer;
  ConfigSrc, ConfigBak: String;
begin
  if CurStep = ssInstall then
  begin
    // Aviso al usuario (solo en modo con asistente).
    if not WizardSilent() then
      MsgBox('Se cerrará el Organizador si está abierto y se eliminará por completo ' +
             'la versión anterior antes de continuar con la instalación nueva.',
             mbInformation, MB_OK);

    // Cerrar la app si estuviera corriendo (bandeja).
    Exec(ExpandConstant('{cmd}'), '/C taskkill /IM organizar_descargas.exe /F', '',
         SW_HIDE, ewWaitUntilTerminated, Res);

    // Respaldo de la configuración personalizada antes de desinstalar.
    ConfigSrc := ExpandConstant('{app}\organizador.toml');
    ConfigBak := ExpandConstant('{tmp}\organizador.toml.bak');
    if FileExists(ConfigSrc) then
      CopyFile(ConfigSrc, ConfigBak, False);

    // Desinstalar la versión anterior en silencio, si existe.
    UnInst := StripQuotes(GetPrevUninstallString());
    if (UnInst <> '') and (Pos('unins', LowerCase(UnInst)) > 0) then
    begin
      Exec(UnInst, '/VERYSILENT /NORESTART /SUPPRESSMSGBOXES', '',
           SW_SHOW, ewWaitUntilTerminated, Res);
    end;

    // Borrado completo de los restos de la carpeta de instalación anterior.
    Exec(ExpandConstant('{cmd}'),
         Format('/C rmdir /S /Q "%s"', [ExpandConstant('{app}')]),
         '', SW_HIDE, ewWaitUntilTerminated, Res);
  end;

  if CurStep = ssPostInstall then
  begin
    // Restaurar la configuración respaldada.
    ConfigBak := ExpandConstant('{tmp}\organizador.toml.bak');
    if FileExists(ConfigBak) then
      CopyFile(ConfigBak, ExpandConstant('{app}\organizador.toml'), False);
  end;
end;



