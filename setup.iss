; Inno Setup: instalador de Organizador de Descargas
; Compilar con: ISCC setup.iss

#define MyAppName "Organizador de Descargas"
#define MyAppVersion "0.4.1"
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
