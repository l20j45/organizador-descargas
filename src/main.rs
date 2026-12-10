//! Organizador de Descargas
//!
//! Modos de uso:
//!   * Doble clic en el .exe            -> abre la GUI (Descargas por defecto)
//!   * Arrastrar carpeta al .exe        -> abre la GUI con esa carpeta cargada
//!   * Arrastrar carpeta a la ventana   -> drag & drop real dentro de la GUI
//!   * Consola con flags                -> modo CLI:
//!        organizador.exe C:\ruta --dry-run --recursive --no-dedup --by-date
//!                        --trash-dups --min-age 7 --undo --cli

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::io::{self, Read, Write};
use std::path::PathBuf;

use organizar_descargas::{gui, organizer};

fn attach_console() {
    #[cfg(windows)]
    unsafe {
        const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
        windows_sys::Win32::System::Console::AttachConsole(ATTACH_PARENT_PROCESS);
        // Consolas viejas (cmd clásico) muestran los acentos con UTF-8.
        windows_sys::Win32::System::Console::SetConsoleOutputCP(65001);
    }
}

fn pause() {
    print!("\nPresiona ENTER para salir...");
    let _ = io::stdout().flush();
    // Si no hay consola real (lanzado desde el explorador), no bloquear.
    if io::stdin().read(&mut [0u8; 1]).is_err() {
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
}

struct CliArgs {
    dry_run: bool,
    recursive: bool,
    no_dedup: bool,
    by_date: bool,
    trash_dups: bool,
    undo: bool,
    no_pause: bool,
    /// Solo GUI: abrir oculto en la bandeja y vigilando (lo usa el auto-arranque).
    tray: bool,
    min_age: u64,
    paths: Vec<String>,
    has_flags: bool,
}

fn parse_args(args: &[String]) -> CliArgs {
    let mut a = CliArgs {
        dry_run: false,
        recursive: false,
        no_dedup: false,
        by_date: false,
        trash_dups: false,
        undo: false,
        no_pause: false,
        tray: false,
        min_age: 0,
        paths: Vec::new(),
        has_flags: false,
    };

    let mut it = args.iter().peekable();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dry-run" => {
                a.dry_run = true;
                a.has_flags = true;
            }
            "--recursive" => {
                a.recursive = true;
                a.has_flags = true;
            }
            "--no-dedup" => {
                a.no_dedup = true;
                a.has_flags = true;
            }
            "--by-date" => {
                a.by_date = true;
                a.has_flags = true;
            }
            "--trash-dups" => {
                a.trash_dups = true;
                a.has_flags = true;
            }
            "--undo" => {
                a.undo = true;
                a.has_flags = true;
            }
            "--no-pause" => {
                a.no_pause = true;
                a.has_flags = true;
            }
            // Flag solo de GUI: no activa el modo consola.
            "--tray" => {
                a.tray = true;
            }
            "--min-age" => {
                a.min_age = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                a.has_flags = true;
            }
            _ => a.paths.push(arg.trim_matches('"').to_string()),
        }
    }
    a
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = parse_args(&args);

    // Sin flags -> GUI (doble clic o arrastrar carpeta sobre el .exe).
    if !cli.has_flags {
        let initial = cli.paths.first().map(PathBuf::from);
        let _ = gui::run_gui(initial, cli.tray);
        return;
    }

    // ---- Modo consola ----
    attach_console();

    let target: PathBuf = cli
        .paths
        .first()
        .map(PathBuf::from)
        .or_else(|| dirs::download_dir())
        .unwrap_or_default();

    if cli.undo {
        println!("=========================================================================");
        println!(" Deshaciendo última corrida en: {}", target.display());
        println!("=========================================================================");
        match organizer::undo_last_run(&target) {
            Ok((n, warns)) => {
                println!(" * Movimientos revertidos: {}", n);
                for w in warns {
                    println!(" - {}", w);
                }
            }
            Err(e) => eprintln!("[ERROR] {}", e),
        }
        if !cli.no_pause {
            pause();
        }
        return;
    }

    let opts = organizer::Options {
        dry_run: cli.dry_run,
        recursive: cli.recursive,
        dedup: !cli.no_dedup,
        dedup_to_trash: cli.trash_dups,
        min_age_days: cli.min_age,
        by_date: cli.by_date,
    };

    if !target.exists() || !target.is_dir() {
        eprintln!("[ERROR] La ruta no es un directorio válido: {:?}", target);
        pause();
        return;
    }

    println!("=========================================================================");
    println!(
        " {} : {}",
        if opts.dry_run { "SIMULANDO" } else { "ORGANIZANDO" },
        target.display()
    );
    println!("=========================================================================");

    let report = organizer::run(&target, &opts, None);
    for line in organizer::format_report(&report) {
        println!("{}", line);
    }

    if !cli.no_pause {
        pause();
    }
}
