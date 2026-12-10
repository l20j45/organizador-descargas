//! Pruebas de integración del ciclo organizar -> undo y utilidades.

use organizar_descargas::organizer::{self, Options};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

fn base_opts() -> Options {
    Options {
        dry_run: false,
        recursive: false,
        dedup: true,
        dedup_to_trash: false,
        min_age_days: 0,
        by_date: false,
    }
}

fn touch(dir: &TempDir, name: &str, content: &str) -> PathBuf {
    let p = dir.path().join(name);
    fs::write(&p, content).unwrap();
    p
}

#[test]
fn categorias_por_defecto() {
    assert_eq!(organizer::get_category("pdf"), "Documents");
    assert_eq!(organizer::get_category("mkv"), "Videos");
    assert_eq!(organizer::get_category("ZIP"), "Programs");
    assert_eq!(organizer::get_category("extinexistente"), "Others");
    assert!(organizer::is_protected_folder("directory"));
    assert!(!organizer::is_protected_folder("MiCarpeta"));
}

#[test]
fn temporales_de_descarga() {
    // Los temporales de descargas en curso no se mueven.
    let dir = TempDir::new().unwrap();
    touch(&dir, "bajo.descarga.mp4.crdownload", "x");
    touch(&dir, "programa.zip.part", "x");
    let report = organizer::run(dir.path(), &base_opts(), None);
    assert!(report.moved.is_empty());
    assert!(dir.path().join("bajo.descarga.mp4.crdownload").exists());
    assert!(dir.path().join("programa.zip.part").exists());
}

#[test]
fn destino_unico() {
    let dir = TempDir::new().unwrap();
    let base = dir.path();
    fs::write(base.join("a.txt"), "uno").unwrap();
    fs::create_dir(base.join("carpeta")).unwrap();
    let d = organizer::get_unique_destination(base, "a.txt", false);
    assert!(d.to_string_lossy().ends_with("a (1).txt"));
    let d2 = organizer::get_unique_destination(base, "carpeta", true);
    assert!(d2.to_string_lossy().ends_with("carpeta (1)"));
}

#[test]
fn dry_run_no_mueve_nada() {
    let dir = TempDir::new().unwrap();
    touch(&dir, "doc.pdf", "contenido");
    let opts = Options {
        dry_run: true,
        ..base_opts()
    };
    let report = organizer::run(dir.path(), &opts, None);
    assert_eq!(report.moved.len(), 1);
    assert!(dir.path().join("doc.pdf").exists());
    assert!(!dir.path().join("Documents").exists());
}

#[test]
fn organiza_y_viceversa_undo() {
    let dir = TempDir::new().unwrap();
    touch(&dir, "doc.pdf", "contenido");
    touch(&dir, "song.mp3", "musica");
    fs::create_dir(dir.path().join("SubCarpeta")).unwrap();
    fs::write(dir.path().join("SubCarpeta").join("foto.png"), "png").unwrap();

    let opts = Options {
        recursive: true,
        ..base_opts()
    };
    let report = organizer::run(dir.path(), &opts, None);
    assert_eq!(report.moved.len(), 3);
    assert_eq!(report.folders_moved, 1);
    assert!(dir.path().join("Documents").join("doc.pdf").exists());
    assert!(dir.path().join("Music").join("song.mp3").exists());
    assert!(dir
        .path()
        .join("Images")
        .join("foto.png")
        .exists());
    assert!(dir.path().join("directory").join("SubCarpeta").exists());
    assert!(dir.path().join(organizer::LOG_FILE).exists());

    // Undo restaura todo.
    let (reverted, _) = organizer::undo_last_run(dir.path()).unwrap();
    assert_eq!(reverted, 4);
    assert!(dir.path().join("doc.pdf").exists());
    assert!(dir.path().join("song.mp3").exists());
    assert!(dir.path().join("SubCarpeta").join("foto.png").exists());
    assert!(!dir.path().join("Documents").exists());
    assert!(!dir.path().join(organizer::LOG_FILE).exists());
}

#[test]
fn dedup_por_contenido_aunque_el_nombre_difiere() {
    let dir = TempDir::new().unwrap();
    touch(&dir, "a.pdf", "mismo contenido");
    let r1 = organizer::run(dir.path(), &base_opts(), None);
    assert_eq!(r1.moved.len(), 1);

    // Corrida 2: mismo contenido, nombre distinto -> duplicado omitido.
    touch(&dir, "otro.pdf", "mismo contenido");
    // Contenido distinto -> se mueve.
    touch(&dir, "distinto.pdf", "otra cosa");
    let r2 = organizer::run(dir.path(), &base_opts(), None);
    assert_eq!(r2.moved.len(), 1); // solo distinto.pdf
    assert_eq!(r2.duplicates.len(), 1); // otro.pdf
    assert!(!dir.path().join("Documents").join("otro.pdf").exists());
}

#[test]
fn filtro_antiguedad() {
    let dir = TempDir::new().unwrap();
    touch(&dir, "nuevo.pdf", "recien creado"); // hoy: 0 días
    let opts = Options {
        min_age_days: 7,
        ..base_opts()
    };
    let report = organizer::run(dir.path(), &opts, None);
    assert!(report.moved.is_empty());
    assert_eq!(report.skipped_young, 1);
    assert!(dir.path().join("nuevo.pdf").exists());
}

#[test]
fn organizacion_por_fecha() {
    let dir = TempDir::new().unwrap();
    touch(&dir, "viejo.pdf", "x");
    // Fijar fecha de modificación a hace ~400 días.
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(400 * 24 * 3600);
    filetime_set(&dir.path().join("viejo.pdf"), old);

    let opts = Options {
        by_date: true,
        ..base_opts()
    };
    let report = organizer::run(dir.path(), &opts, None);
    assert_eq!(report.moved.len(), 1);
    // Debe existir Documents/AAAA-MM/viejo.pdf para algún AAAA-MM.
    let documents = dir.path().join("Documents");
    let subdirs: Vec<_> = fs::read_dir(&documents)
        .unwrap()
        .map(|e| e.unwrap())
        .collect();
    assert_eq!(subdirs.len(), 1);
    let inner = subdirs[0].path().join("viejo.pdf");
    assert!(inner.exists());
}

fn filetime_set(p: &std::path::Path, t: std::time::SystemTime) {
    let f = fs::File::options().write(true).open(p).unwrap();
    f.set_modified(t).unwrap();
}

#[cfg(windows)]
#[test]
fn registro_windows() {
    use organizar_descargas::winreg;
    use std::time::Duration;

    // La eliminación de claves/valores del registro puede completarse de forma
    // asíncrona: reintentar la verificación un momento.
    fn espera(cond: impl Fn() -> bool) -> bool {
        for _ in 0..20 {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        cond()
    }

    // El valor actual del auto-arranque es del USUARIO: se guarda y se
    // restaura tal cual (el test corre con el exe de prueba y NO debe dejar
    // su ruta en el registro).
    let antes_auto = winreg::is_autostart_enabled();
    let valor_original = winreg::autostart_value();
    winreg::set_autostart(true).unwrap();
    assert!(winreg::is_autostart_enabled());
    winreg::set_autostart(false).unwrap();
    assert!(espera(|| !winreg::is_autostart_enabled()));

    let antes_menu = winreg::is_context_menu_enabled();
    winreg::set_context_menu(true).unwrap();
    assert!(espera(|| winreg::is_context_menu_enabled()));
    winreg::set_context_menu(false).unwrap();
    assert!(espera(|| !winreg::is_context_menu_enabled()));

    // Restaurar el estado inicial del usuario.
    winreg::restore_autostart_value(antes_auto, valor_original);
    winreg::set_context_menu(antes_menu).unwrap();
}
