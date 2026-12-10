//! Interfaz gráfica con egui: drag & drop real, preview (dry-run), undo,
//! watch mode (organización automática en vivo) y bandeja del sistema.

use eframe::egui;
use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use crate::organizer::{self, Options, Report};
use crate::winreg as registry;

const WATCH_QUIET: Duration = Duration::from_secs(2);
const WATCH_COOLDOWN: Duration = Duration::from_secs(5);

// ---------- Instancia única ----------
// La primera instancia crea un evento con nombre y escucha; si alguien abre
// el programa de nuevo, ese segundo proceso solo señala el evento (la primera
// ventana se muestra/enfoca) y sale. Así nunca hay dos apps corriendo.
#[cfg(windows)]
fn become_primary_or_signal_show(show_tx: std::sync::mpsc::Sender<()>) -> bool {
    use windows_sys::Win32::System::Threading::{
        CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, INFINITE,
    };
    // SYNCHRONIZE (0x00100000) | EVENT_MODIFY_STATE (0x0002)
    const EVENT_ACCESS: u32 = 0x0010_0002;
    // HANDLE crudo no es Send: envoltorio mínimo para moverlo al hilo oyente.
    #[repr(transparent)]
    struct SendHandle(*mut core::ffi::c_void);
    unsafe impl Send for SendHandle {}
    unsafe {
        use windows_sys::Win32::Foundation::*;

        let mut name: Vec<u16> =
            "Local\\OrganizadorDescargasShow\0".encode_utf16().collect();
        let h = CreateEventW(std::ptr::null(), 0, 0, name.as_ptr());
        if h.is_null() {
            return true; // si falla algo del API, fallar abierto
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let open = OpenEventW(EVENT_ACCESS, 0, name.as_ptr());
            if !open.is_null() {
                SetEvent(open);
                CloseHandle(open);
            }
            CloseHandle(h);
            return false; // ya hay otra instancia
        }

        // Instancia primaria: escuchar la señal en segundo plano.
        let h_atomic = std::sync::atomic::AtomicIsize::new(h as isize);
        std::thread::spawn(move || {
            let h = h_atomic.load(std::sync::atomic::Ordering::Relaxed);
            loop {
                unsafe { WaitForSingleObject(h as *mut core::ffi::c_void, INFINITE) };
                let _ = show_tx.send(());
            }
        });
        true
    }
}

#[cfg(not(windows))]
fn become_primary_or_signal_show(_show_tx: std::sync::mpsc::Sender<()>) -> bool {
    true
}

enum JobResult {
    Done(Report),
    Undo(String),
    Dead,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
#[serde(default)]
struct GuiState {
    path: String,
    dry_run: bool,
    recursive: bool,
    dedup: bool,
    dedup_to_trash: bool,
    min_age_days: u64,
    by_date: bool,
    /// Arrancar oculto (bandeja) y vigilando — se activa con el toggle de auto-arranque.
    start_hidden: bool,
    /// Cerrar la ventana la minimiza a la bandeja (si hay vigilancia activa).
    close_to_tray: bool,
    /// Notificaciones del sistema cuando la vigilancia organiza algo.
    notify: bool,
}

fn state_path() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("Organizador").join("gui.json"))
}

fn load_state() -> GuiState {
    state_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_state(st: &GuiState) {
    if let Some(p) = state_path() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(st) {
            let _ = std::fs::write(p, json);
        }
    }
}

struct TrayIds {
    show: tray_icon::menu::MenuId,
    hide: tray_icon::menu::MenuId,
    organize: tray_icon::menu::MenuId,
    watch: tray_icon::menu::MenuId,
    quit: tray_icon::menu::MenuId,
}

struct App {
    st: GuiState,
    /// Contexto de egui para poder ocultar/mostrar la ventana desde on_close_event.
    ctx: Option<egui::Context>,
    force_quit: bool,
    /// Ocultar la ventana tras el primer frame (arranque oculto).
    hide_on_start: bool,
    /// Auto-vigilar en la primera actualización (arranque oculto).
    auto_watch_pending: bool,
    initialized: bool,
    running: bool,
    result_rx: Option<Receiver<JobResult>>,
    progress_rx: Option<Receiver<(usize, usize)>>,
    progress: Option<(usize, usize)>,
    report: Option<Report>,
    summary: Option<String>,
    message: Option<String>,
    table_filter: String,

    // Watch mode
    watching: bool,
    watched_path: String,
    watcher: Option<RecommendedWatcher>,
    watch_rx: Option<Receiver<()>>,
    pending_since: Option<Instant>,
    cooldown_until: Instant,

    // Bandeja
    tray: Option<tray_icon::TrayIcon>,
    tray_ids: Option<TrayIds>,
    watch_item: Option<tray_icon::menu::CheckMenuItem>,

    // Estado de integraciones (leído del registro al arrancar)
    autostart_checked: bool,
    ctxmenu_checked: bool,
    job_auto: bool,
    /// Señal de "otra instancia pidió mostrar la ventana".
    show_rx: Option<Receiver<()>>,
}

impl App {
    fn new(mut st: GuiState, initial: Option<PathBuf>, tray_mode: bool, show_rx: Option<Receiver<()>>) -> Self {
        // Modo bandeja (--tray, usado por el auto-arranque de Windows): arranca
        // oculto y vigilando. El doble-clic normal siempre muestra la ventana.
        let hide_on_start = tray_mode;
        let auto_watch = tray_mode;
        if let Some(p) = &initial {
            st.path = p.to_string_lossy().to_string();
        }
        if st.path.is_empty() {
            st.path = dirs::download_dir()
                .map(|d| d.to_string_lossy().to_string())
                .unwrap_or_default();
        }
        if !st.dry_run && !st.recursive && !st.by_date && st.min_age_days == 0 && !st.close_to_tray {
            // Primera ejecución: valores iniciales razonables.
            st.dry_run = true;
            st.dedup = true;
            st.close_to_tray = true;
        }

        Self {
            st,
            ctx: None,
            force_quit: false,
            hide_on_start,
            auto_watch_pending: auto_watch,
            initialized: false,
            running: false,
            result_rx: None,
            progress_rx: None,
            progress: None,
            report: None,
            summary: None,
            message: None,
            table_filter: String::new(),
            watching: false,
            watched_path: String::new(),
            watcher: None,
            watch_rx: None,
            pending_since: None,
            cooldown_until: Instant::now(),
            tray: None,
            tray_ids: None,
            watch_item: None,
            autostart_checked: registry::is_autostart_enabled(),
            ctxmenu_checked: registry::is_context_menu_enabled(),
            job_auto: false,
            show_rx,
        }
    }

    fn target(&self) -> PathBuf {
        PathBuf::from(self.st.path.trim().trim_matches('"'))
    }

    fn persist(&self) {
        save_state(&self.st);
    }

    // ---------- Watch mode ----------

    fn set_watching(&mut self, on: bool) {
        if on {
            let path = self.target();
            if !path.is_dir() {
                self.message = Some("⚠ No se puede vigilar: la ruta no es un directorio válido".into());
                return;
            }
            let (tx, rx) = channel::<()>();
            let watcher = match notify::recommended_watcher(
                move |res: Result<notify::Event, notify::Error>| {
                    if res.is_ok() {
                        let _ = tx.send(());
                    }
                },
            ) {
                Ok(w) => w,
                Err(e) => {
                    self.message = Some(format!("⚠ No se pudo iniciar la vigilancia: {}", e));
                    return;
                }
            };
            let mut watcher = watcher;
            if let Err(e) = watcher.watch(&path, RecursiveMode::NonRecursive) {
                self.message = Some(format!("⚠ No se pudo vigilar la carpeta: {}", e));
                return;
            }
            self.watcher = Some(watcher);
            self.watch_rx = Some(rx);
            self.watched_path = self.st.path.clone();
            self.watching = true;
            self.pending_since = None;
            self.message =
                Some("👁 Vigilancia activada: se organizará automáticamente al detectar cambios".into());
        } else {
            self.watcher = None;
            self.watch_rx = None;
            self.watching = false;
            self.pending_since = None;
        }
        if let Some(item) = &self.watch_item {
            item.set_checked(on);
        }
        // El icono de la bandeja refleja el estado de la vigilancia.
        if let Some(t) = &self.tray {
            let _ = t.set_tooltip(Some(if on {
                "Organizador — 👁 vigilando cambios".to_string()
            } else {
                "Organizador de Descargas".to_string()
            }));
        }
    }

    fn poll_watch(&mut self, ctx: &egui::Context) {
        if !self.watching {
            return;
        }

        // La carpeta cambió: re-apuntar el watcher.
        if self.watched_path != self.st.path {
            self.set_watching(false);
            self.set_watching(true);
        }

        if let Some(rx) = &self.watch_rx {
            while let Ok(_) = rx.try_recv() {
                if !self.running && Instant::now() >= self.cooldown_until && self.pending_since.is_none() {
                    self.pending_since = Some(Instant::now());
                }
            }
        }

        // Espera a que la carpeta esté 2 s sin cambios y organiza.
        if let Some(p) = self.pending_since {
            if !self.running && p.elapsed() >= WATCH_QUIET {
                self.pending_since = None;
                self.message = Some("👁 Cambios detectados: organizando…".into());
                self.start_job_with(false, true);
            }
        }

        ctx.request_repaint_after(Duration::from_millis(300));
    }

    // ---------- Bandeja ----------

    fn ensure_tray(&mut self) {
        if self.tray.is_some() {
            return;
        }
        use tray_icon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};

        let icon_rgba = tray_icon_rgba();
        let Ok(icon) = tray_icon::Icon::from_rgba(icon_rgba, 32, 32) else {
            return;
        };

        let menu = Menu::new();
        let m_show = MenuItem::new("Mostrar ventana", true, None);
        let m_hide = MenuItem::new("Ocultar ventana", true, None);
        let m_organize = MenuItem::new("Organizar ahora", true, None);
        let m_watch = CheckMenuItem::new("Vigilar carpeta", true, false, None);
        let m_quit = MenuItem::new("Salir", true, None);
        let ids = TrayIds {
            show: m_show.id().clone(),
            hide: m_hide.id().clone(),
            organize: m_organize.id().clone(),
            watch: m_watch.id().clone(),
            quit: m_quit.id().clone(),
        };
        self.watch_item = Some(m_watch.clone());
        let _ = menu.append_items(&[
            &m_show,
            &m_hide,
            &m_organize,
            &m_watch,
            &PredefinedMenuItem::separator(),
            &m_quit,
        ]);

        let tray = match tray_icon::TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .with_tooltip("Organizador de Descargas")
            .build()
        {
            Ok(t) => t,
            Err(_) => return,
        };

        self.tray = Some(tray);
        self.tray_ids = Some(ids);
    }

    fn poll_tray(&mut self, ctx: &egui::Context) {
        use tray_icon::menu::MenuEvent;
        use tray_icon::TrayIconEvent;
        let mut action: Option<u8> = None; // 0=show 1=hide 2=organize 3=watch 4=quit

        // Clic izquierdo en el icono: mostrar/enfocar la ventana.
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if matches!(
                ev,
                TrayIconEvent::Click { button: tray_icon::MouseButton::Left, .. }
                    | TrayIconEvent::DoubleClick { button: tray_icon::MouseButton::Left, .. }
            ) {
                action = Some(0);
            }
        }

        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            let Some(ids) = self.tray_ids.as_ref() else { continue };
            if ev.id == ids.show {
                action = Some(0);
            } else if ev.id == ids.hide {
                action = Some(1);
            } else if ev.id == ids.organize {
                action = Some(2);
            } else if ev.id == ids.watch {
                action = Some(3);
            } else if ev.id == ids.quit {
                action = Some(4);
            }
        }
        match action {
            Some(0) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            Some(1) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            }
            Some(2) => {
                if !self.running {
                    self.start_job_with(false, false);
                }
            }
            Some(3) => {
                self.set_watching(!self.watching);
            }
            Some(4) => {
                self.persist();
                self.force_quit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            _ => {}
        }
    }

    fn poll_show(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.show_rx {
            if rx.try_recv().is_ok() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
    }

    // ---------- Trabajos ----------

    fn start_job_with(&mut self, dry_run: bool, auto: bool) {
        let target = self.target();
        if !target.is_dir() {
            return;
        }
        self.job_auto = auto;
        let opts = Options {
            dry_run,
            recursive: self.st.recursive,
            dedup: self.st.dedup,
            dedup_to_trash: self.st.dedup_to_trash,
            min_age_days: self.st.min_age_days,
            by_date: self.st.by_date,
        };
        let (tx, rx) = channel();
        let (ptx, prx) = channel();
        self.result_rx = Some(rx);
        self.progress_rx = Some(prx);
        self.progress = Some((0, 0));
        self.running = true;
        self.message = None;
        self.summary = None;
        self.report = None;

        std::thread::spawn(move || {
            let cb = move |d: usize, t: usize| {
                let _ = ptx.send((d, t));
            };
            let rep = organizer::run(&target, &opts, Some(&cb));
            let _ = tx.send(JobResult::Done(rep));
        });
    }

    fn start_undo(&mut self) {
        let target = self.target();
        let (tx, rx) = channel();
        self.result_rx = Some(rx);
        self.running = true;
        self.message = None;
        self.summary = None;
        self.report = None;

        std::thread::spawn(move || {
            let msg = match organizer::undo_last_run(&target) {
                Ok((n, warns)) => {
                    let mut m = format!("↩ Se deshicieron {} movimientos.", n);
                    if !warns.is_empty() {
                        m.push_str(&format!("\nAvisos:\n- {}", warns.join("\n- ")));
                    }
                    m
                }
                Err(e) => format!("No se pudo deshacer: {}", e),
            };
            let _ = tx.send(JobResult::Undo(msg));
        });
    }

    fn poll_jobs(&mut self) {
        // Progreso
        if self.progress_rx.is_some() {
            let mut last = self.progress;
            let mut dead = false;
            {
                let rx = self.progress_rx.as_ref().unwrap();
                loop {
                    match rx.try_recv() {
                        Ok(p) => last = Some(p),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            dead = true;
                            break;
                        }
                    }
                }
            }
            self.progress = last;
            if dead {
                self.progress_rx = None;
            }
        }

        // Resultado
        let mut result: Option<JobResult> = None;
        if self.result_rx.is_some() {
            let rx = self.result_rx.as_ref().unwrap();
            loop {
                match rx.try_recv() {
                    Ok(r) => {
                        // Procesar un resultado por frame; NUNCA dejar que un
                        // Disconnected posterior lo pise (eso borraba el
                        // reporte y por eso la GUI "no mostraba nada").
                        result = Some(r);
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        if result.is_none() {
                            result = Some(JobResult::Dead);
                        }
                        break;
                    }
                }
            }
        }

        if let Some(r) = result {
            self.running = false;
            self.result_rx = None;
            self.progress_rx = None;
            self.progress = None;
            self.cooldown_until = Instant::now() + WATCH_COOLDOWN;
            match r {
                JobResult::Done(rep) => {
                    self.summary = Some(summarize(&rep));
                    self.report = Some(rep);
                    // Toast con el resumen en cada corrida (visible aunque la
                    // ventana o el navegador fallen). El watch mode lo usa
                    // para avisar lo que organizó automáticamente.
                    if self.st.notify {
                        if let Some(s) = &self.summary {
                            send_notification("Organizador de Descargas", s);
                        }
                    }
                    // Abrir el reporte HTML en el navegador (solo corridas manuales;
                    // el watch mode no abre ventanas cada pocos minutos).
                    if !self.job_auto {
                        if let Some(p) = &self.report.as_ref().and_then(|r| r.html_path.clone()) {
                            open_html(p);
                            self.message =
                                Some(format!("📄 Reporte HTML generado y abierto: {}", p));
                        }
                    }
                }
                JobResult::Undo(msg) => {
                    self.message = Some(msg);
                    self.report = None;
                    self.summary = None;
                }
                JobResult::Dead => {}
            }
        }
    }
}

/// Icono simple (carpeta ámbar) para la bandeja del sistema.
fn tray_icon_rgba() -> Vec<u8> {
    let (w, h) = (32u32, 32u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let set = |rgba: &mut [u8], x: u32, y: u32, c: [u8; 3], a: u8| {
        let i = ((y * w + x) * 4) as usize;
        rgba[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], a]);
    };
    for y in 10..28 {
        for x in 2..30 {
            set(&mut rgba, x, y, [235, 175, 60], 255);
        }
    }
    for y in 6..10 {
        for x in 2..16 {
            set(&mut rgba, x, y, [235, 175, 60], 255);
        }
    }
    for y in 10..28 {
        for x in 2..6 {
            set(&mut rgba, x, y, [255, 205, 110], 255);
        }
    }
    rgba
}

/// Mensaje de resumen para el banner tras cada corrida.
fn summarize(rep: &Report) -> String {
    let moved_size: u64 = rep.moves.iter().map(|r| r.size).sum();
    let total = organizer::format_size(moved_size).trim().to_string();

    if rep.moved.is_empty() && rep.folders_moved == 0 {
        if rep.duplicates.is_empty() && rep.skipped_young == 0 && rep.excluded == 0 {
            return "ℹ No hay nada que organizar: la carpeta ya está en orden (solo quedan carpetas de categorías).".to_string();
        }
        let mut r = "ℹ No hay movimientos que hacer.".to_string();
        if rep.skipped_young > 0 {
            r.push_str(&format!(" {} archivos son más nuevos que la antigüedad mínima.", rep.skipped_young));
        }
        if rep.excluded > 0 {
            r.push_str(&format!(" {} coinciden con patrones de exclusión.", rep.excluded));
        }
        if !rep.duplicates.is_empty() {
            r.push_str(&format!(" {} duplicados ya están organizados.", rep.duplicates.len()));
        }
        return r;
    }

    let mut out = if rep.dry_run {
        format!(
            "🔍 Simulación completada: se moverían {} archivos y {} carpetas ({}).",
            rep.moved.len(),
            rep.folders_moved,
            total
        )
    } else {
        format!(
            "✅ Listo: {} archivos y {} carpetas organizados ({}).",
            rep.moved.len(),
            rep.folders_moved,
            total
        )
    };

    let mut extras: Vec<String> = Vec::new();
    if !rep.duplicates.is_empty() {
        extras.push(format!(
            "{} duplicados {}",
            rep.duplicates.len(),
            if rep.trashed > 0 { "a la papelera" } else { "omitidos" }
        ));
    }
    if rep.skipped_young > 0 {
        extras.push(format!("{} omitidos por antigüedad", rep.skipped_young));
    }
    if rep.excluded > 0 {
        extras.push(format!("{} excluidos por patrón", rep.excluded));
    }
    if rep.errors.is_empty() && rep.dry_run {
        extras.push("revisa la tabla de abajo · para aplicarlo, desmarca «Simular» y pulsa Organizar".to_string());
    } else if rep.dry_run {
        extras.push(format!("{} con errores (ver reporte)", rep.errors.len()));
    }
    if !extras.is_empty() {
        out.push_str("\n");
        out.push_str(&extras.join(" · "));
    }
    out
}

/// Notificación del sistema (toast de Windows).
fn send_notification(summary: &str, body: &str) {
    let _ = notify_rust::Notification::new()
        .summary(summary)
        .body(body)
        .timeout(notify_rust::Timeout::from(Duration::from_secs(5)))
        .show();
}

fn open_html(path: &str) {    // explorer.exe respeta la asociación de archivos de forma fiable,
    // incluso con nombres de archivo que empiezan por punto.
    let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
}

fn open_config() {    if let Some(path) = organizer::config_file_path() {
        let arg = path.to_string_lossy().to_string();
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", &arg])
            .spawn();
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // ---- Cerrar la ventana: a la bandeja si hay vigilancia (o close_to_tray) ----
        if ctx.input(|i| i.viewport().close_requested())
            && !self.force_quit
            && (self.watching || self.st.close_to_tray)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        if self.ctx.is_none() {
            self.ctx = Some(ctx.clone());
        }

        // Arranque oculto: se oculta DESPUÉS del primer frame para garantizar
        // que el bucle de la GUI arranque (ventana, bandeja y vigilancia vivos).
        if self.hide_on_start {
            self.hide_on_start = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        // Auto-vigilar en el primer frame.
        if self.auto_watch_pending {
            self.auto_watch_pending = false;
            self.initialized = true;
            self.set_watching(true);
        }

        self.ensure_tray();
        self.poll_tray(ctx);
        self.poll_show(ctx);
        self.poll_jobs();

        // ---- Drag & drop de archivos/carpetas desde el explorador ----
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(f) = dropped.iter().find_map(|f| f.path.clone()) {
            let dir = if f.is_dir() {
                Some(f.clone())
            } else {
                f.parent().map(Path::to_path_buf)
            };
            if let Some(d) = dir {
                self.st.path = d.to_string_lossy().to_string();
                self.message = None;
                self.persist();
            }
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.add_space(8.0);
                ui.heading("🗂 Organizador de Descargas");
                ui.add_space(8.0);

                // ---- Ruta ----
                ui.horizontal(|ui| {
                    ui.label("Carpeta:");
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut self.st.path)
                            .desired_width(ui.available_width() - 340.0),
                    );
                    if resp.changed() {
                        self.report = None;
                        self.persist();
                    }
                    if ui.button("Examinar…").clicked() {
                        if let Some(dir) = rfd::FileDialog::new()
                            .set_title("Elige la carpeta a organizar")
                            .pick_folder()
                        {
                            self.st.path = dir.to_string_lossy().to_string();
                            self.report = None;
                            self.persist();
                        }
                    }
                    if ui.button("⚙ config.toml").clicked() {
                        open_config();
                    }
                    if ui.button("↻ Recargar").clicked() {
                        organizer::reload_config();
                        self.message =
                            Some("⚙ Configuración recargada desde organizador.toml".into());
                    }
                });
                ui.label(
                    egui::RichText::new("💡 Arrastra una carpeta aquí desde el explorador de archivos")
                        .small()
                        .weak(),
                );
                ui.add_space(4.0);

                // ---- Banner de resumen de la última corrida (siempre arriba) ----
                if let Some(s) = &self.summary {
                    let color = if s.starts_with("✅") {
                        egui::Color32::from_rgb(90, 205, 110)
                    } else if s.starts_with("🔍") {
                        egui::Color32::from_rgb(120, 180, 255)
                    } else {
                        egui::Color32::YELLOW
                    };
                    egui::Frame::default()
                        .fill(egui::Color32::from_rgba_unmultiplied(255, 255, 255, 8))
                        .stroke(egui::Stroke::new(1.0, color.gamma_multiply(0.6)))
                        .rounding(6.0)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(egui::RichText::new(s).color(color).size(14.0));
                        });
                    ui.add_space(4.0);
                }

                // ---- Opciones ----
                let mut st = self.st.clone();
                ui.checkbox(&mut st.dry_run, "Simular (dry-run, no mueve nada)");
                ui.checkbox(&mut st.recursive, "Recursivo (organizar dentro de subcarpetas)");
                ui.checkbox(&mut st.dedup, "Detectar duplicados por hash (SHA-256)");
                ui.add_enabled_ui(st.dedup, |ui| {
                    ui.checkbox(&mut st.dedup_to_trash, "Duplicados → enviar a la papelera");
                });
                ui.checkbox(
                    &mut st.by_date,
                    "Organizar por fecha (carpeta AAAA-MM dentro de la categoría)",
                );
                ui.horizontal(|ui| {
                    ui.label("Antigüedad mínima:");
                    ui.add(
                        egui::DragValue::new(&mut st.min_age_days)
                            .range(0..=3650)
                            .suffix(" días"),
                    );
                    ui.label("(0 = organizar todo)");
                });
                if st != self.st {
                    self.st = st;
                    self.persist();
                }
                let mut st = self.st.clone();
                ui.checkbox(&mut st.close_to_tray, "Cerrar → minimizar a la bandeja");
                ui.checkbox(&mut st.notify, "Notificar al organizar automáticamente");
                if st != self.st {
                    self.st = st;
                    self.persist();
                }

                // ---- Integración con Windows ----
                ui.add_space(4.0);
                egui::CollapsingHeader::new("🪟 Integración con Windows")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let mut auto = self.autostart_checked;
                            if ui
                                .checkbox(&mut auto, "Iniciar con Windows (oculto y vigilando)")
                                .changed()
                            {
                                match registry::set_autostart(auto) {
                                    Ok(()) => {
                                        self.autostart_checked = auto;
                                        self.st.start_hidden = auto;
                                        self.persist();
                                        self.message = Some(if auto {
                                            "🚀 Auto-arranque activado: arrancará oculto y vigilando".into()
                                        } else {
                                            "🚀 Auto-arranque desactivado".into()
                                        });
                                    }
                                    Err(e) => {
                                        self.message = Some(format!("⚠ No se pudo configurar: {}", e))
                                    }
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            let mut ctxm = self.ctxmenu_checked;
                            if ui
                                .checkbox(
                                    &mut ctxm,
                                    "Clic derecho en carpeta: «Organizar con Organizador»",
                                )
                                .changed()
                            {
                                match registry::set_context_menu(ctxm) {
                                    Ok(()) => {
                                        self.ctxmenu_checked = ctxm;
                                        self.message = Some(if ctxm {
                                            "📁 Menú contextual instalado".into()
                                        } else {
                                            "📁 Menú contextual eliminado".into()
                                        });
                                    }
                                    Err(e) => {
                                        self.message = Some(format!("⚠ No se pudo configurar: {}", e))
                                    }
                                }
                            }
                        });
                    });

                ui.add_space(8.0);

                // ---- Botones ----
                let valid = self.target().is_dir();
                ui.add_enabled_ui(valid && !self.running, |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(if self.st.dry_run {
                                    "🔍 Analizar"
                                } else {
                                    "🚀 Organizar"
                                })
                                .min_size(egui::vec2(140.0, 32.0)),
                            )
                            .clicked()
                        {
                            self.start_job_with(self.st.dry_run, false);
                        }
                        if ui.button("↩ Deshacer última corrida").clicked() {
                            self.start_undo();
                        }
                    });
                });
                if !valid {
                    ui.label(
                        egui::RichText::new("⚠ La ruta no es un directorio válido")
                            .color(egui::Color32::YELLOW),
                    );
                }

                // ---- Watch mode ----
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if self.watching {
                        if ui
                            .add(
                                egui::Button::new("⏹ Detener vigilancia")
                                    .min_size(egui::vec2(170.0, 28.0)),
                            )
                            .clicked()
                        {
                            self.set_watching(false);
                        }
                        ui.label(
                            egui::RichText::new(
                                "👁 Vigilando: se organiza automáticamente 2 s después de cada cambio",
                            )
                            .color(egui::Color32::from_rgb(120, 220, 120)),
                        );
                    } else if ui
                        .add(
                            egui::Button::new("👁 Vigilar esta carpeta")
                                .min_size(egui::vec2(170.0, 28.0)),
                        )
                        .clicked()
                    {
                        self.set_watching(true);
                    }
                });

                // ---- Estado ----
                ui.add_space(8.0);
                if self.running {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(18.0));
                        if let Some((d, t)) = self.progress {
                            if t > 0 {
                                ui.add(
                                    egui::ProgressBar::new(d as f32 / t as f32)
                                        .show_percentage()
                                        .desired_width(240.0),
                                );
                            }
                        }
                        ui.label("Procesando…");
                    });
                }
                if let Some(msg) = &self.message {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(msg).color(egui::Color32::LIGHT_BLUE));
                }

                // ---- Reporte ----
                if let Some(rep) = &self.report {
                    ui.add_space(12.0);
                    let title = if rep.dry_run {
                        "RESULTADO (SIMULACIÓN — nada se movió)"
                    } else {
                        "RESULTADO"
                    };
                    ui.separator();
                    ui.heading(title);

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("🔎 Filtrar:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.table_filter)
                                .desired_width(300.0)
                                .hint_text("nombre, categoría…"),
                        );
                        if ui.button("🌐 Abrir reporte HTML").clicked() {
                            if let Some(p) = &rep.html_path {
                                open_html(p);
                            }
                        }
                    });

                    // ---- Tabla de movimientos (el ScrollArea exterior se encarga del scroll) ----
                    let n_moves = rep.moves.len();
                    egui::CollapsingHeader::new(format!("📊 Movimientos ({})", n_moves))
                        .default_open(true)
                        .show(ui, |ui| {
                            egui::Grid::new("tabla_movimientos")
                                .striped(true)
                                .show(ui, |ui| {
                                        ui.strong("Cat.");
                                        ui.strong("Tamaño");
                                        ui.strong("Origen");
                                        ui.strong("");
                                        ui.strong("Destino");
                                        ui.end_row();

                                        let filtro = self.table_filter.to_lowercase();
                                        for row in &rep.moves {
                                            if !filtro.is_empty()
                                                && !row.from.to_lowercase().contains(&filtro)
                                                && !row.to.to_lowercase().contains(&filtro)
                                                && !row.category.to_lowercase().contains(&filtro)
                                            {
                                                continue;
                                            }
                                            ui.label(&row.category);
                                            ui.label(organizer::format_size(row.size).trim().to_string());
                                            ui.label(
                                                egui::RichText::new(&row.from)
                                                    .monospace()
                                                    .size(11.0),
                                            );
                                            ui.label("→");
                                            ui.label(
                                                egui::RichText::new(&row.to)
                                                    .monospace()
                                                    .size(11.0),
                                            );
                                            ui.end_row();
                                        }
                                    });
                                if n_moves == 0 {
                                    ui.label("Sin movimientos.");
                                }
                            });

                        // ---- Reporte de texto ----
                        egui::CollapsingHeader::new("📋 Resumen de texto")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(organizer::format_report(rep).join("\n"))
                                        .monospace()
                                        .size(12.0),
                                );
                            });
                }
            });
            });
        });

        self.poll_watch(ctx);

        // Repaint periódico SIEMPRE: con la ventana oculta en la bandeja es lo
        // único que mantiene vivos el polling del icono, el menú y los jobs.
        ctx.request_repaint_after(Duration::from_millis(300));

        if self.running {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }
}

pub fn run_gui(initial: Option<PathBuf>, tray_mode: bool) -> eframe::Result {
    let (show_tx, show_rx) = channel();

    // Instancia única: si ya había una, la señalamos para que muestre su
    // ventana y este proceso termina.
    if !become_primary_or_signal_show(show_tx) {
        return Ok(());
    }

    let st = load_state();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Organizador de Descargas")
            .with_inner_size([900.0, 780.0])
            .with_drag_and_drop(true)
            .with_icon(load_window_icon()),
        ..Default::default()
    };

    eframe::run_native(
        "Organizador de Descargas",
        options,
        Box::new(move |_cc| Ok(Box::new(App::new(st, initial, tray_mode, Some(show_rx))))),
    )
}

/// Icono de la ventana (carpeta ámbar, generado en memoria).
fn load_window_icon() -> egui::IconData {
    let rgba = tray_icon_rgba();
    egui::IconData {
        width: 32,
        height: 32,
        rgba,
    }
}



#[cfg(test)]
#[ignore = "prueba manual local: puede colgar si notify-rust se bloquea"]
#[test]
fn toast_no_hang() {
    use std::time::Instant;
    let inicio = Instant::now();
    send_notification("Organizador test", "prueba de hang");
    let t = inicio.elapsed();
    println!("toast tardó {:?}", t);
    assert!(t < Duration::from_secs(15), "notify-rust colgó: {:?}", t);
}

