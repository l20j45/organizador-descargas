//! Integración con Windows: auto-arranque con el sistema y menú contextual
//! del explorador ("Organizar esta carpeta") vía registro HKCU.

use std::path::PathBuf;

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const APP_NAME: &str = "OrganizadorDescargas";
const MENU_KEY: &str = r"Software\Classes\Directory\shell\OrganizarDescargas";

fn exe_path() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    // --tray: el arranque de Windows abre oculto y vigilando; el doble-clic
    // del usuario abre la ventana normal (ver main.rs).
    Some(format!("\"{}\" --tray", exe.display()))
}

/// Valor actual del auto-arranque (para respaldarlo/restaurarlo en tests).
pub fn autostart_value() -> Option<String> {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    hkcu.open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(APP_NAME))
        .ok()
}

/// Restaura el valor de auto-arranque (usado por los tests).
pub fn restore_autostart_value(enabled: bool, value: Option<String>) {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    if let Ok(key) = hkcu.open_subkey_with_flags(
        RUN_KEY,
        winreg::enums::KEY_WRITE | winreg::enums::KEY_READ,
    ) {
        match value {
            Some(v) => {
                let _ = key.set_value(APP_NAME, &v.as_str());
            }
            None => {
                let _ = key.delete_value(APP_NAME);
            }
        }
    }
    let _ = enabled;
}

/// ¿Está activado el auto-arranque?
pub fn is_autostart_enabled() -> bool {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    hkcu.open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(APP_NAME))
        .map(|v| !v.is_empty())
        .unwrap_or(false)
}

/// Activa o desactiva el arranque automático con Windows.
pub fn set_autostart(enable: bool) -> Result<(), String> {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    // create_subkey abre la clave si existe y la crea si no (más robusto
    // que abrir, por entornos donde la clave Run no existe todavía).
    let (key, _) = hkcu
        .create_subkey(RUN_KEY)
        .map_err(|e| e.to_string())?;

    if enable {
        let Some(cmd) = exe_path() else {
            return Err("No se pudo resolver la ruta del ejecutable".into());
        };
        key.set_value(APP_NAME, &cmd).map_err(|e| e.to_string())?;
    } else {
        let _ = key.delete_value(APP_NAME);
    }
    Ok(())
}

/// ¿Está instalada la opción del menú contextual?
pub fn is_context_menu_enabled() -> bool {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
    hkcu.open_subkey(MENU_KEY)
        .and_then(|k| k.get_value::<String, _>(""))
        .map(|v| !v.is_empty())
        .unwrap_or(false)
}

/// Instala/elimina "Organizar esta carpeta" en el menú contextual (clic derecho
/// sobre una carpeta). Ejecuta el organizador en modo silencioso.
pub fn set_context_menu(enable: bool) -> Result<(), String> {
    let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);

    if !enable {
        // Borrar el árbol completo.
        if let Ok(classes) = hkcu.open_subkey_with_flags(r"Software\Classes\Directory\shell", winreg::enums::KEY_WRITE) {
            let _ = classes.delete_subkey_all("OrganizarDescargas");
        }
        return Ok(());
    }

    let Some(cmd) = exe_path() else {
        return Err("No se pudo resolver la ruta del ejecutable".into());
    };
    let command = format!("{} \"%1\" --no-pause", cmd);

    let (key, _) = hkcu
        .create_subkey(MENU_KEY)
        .map_err(|e| e.to_string())?;
    key.set_value("", &"Organizar con Organizador")
        .map_err(|e| e.to_string())?;
    key.set_value("Icon", &cmd).map_err(|e| e.to_string())?;

    let (cmd_key, _) = hkcu
        .create_subkey(&format!("{}\\command", MENU_KEY))
        .map_err(|e| e.to_string())?;
    cmd_key
        .set_value("", &command.as_str())
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Verifica que el ejecutable siga donde estaba registrado (si se movió,
/// las integraciones apuntarían a un exe inexistente).
pub fn registrations_stale() -> bool {
    let current = match std::env::current_exe() {
        Ok(e) => e,
        Err(_) => return false,
    };
    if is_autostart_enabled() {
        let hkcu = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        if let Ok(Ok(v)) = hkcu
            .open_subkey(RUN_KEY)
            .map(|k| k.get_value::<String, _>(APP_NAME))
        {
            let registered = PathBuf::from(v.trim_matches('"'));
            if registered != current {
                return true;
            }
        }
    }
    false
}

