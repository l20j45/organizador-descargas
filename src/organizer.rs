//! Núcleo del organizador: configuración, planificación, ejecución, undo y reportes.
//!
//! El flujo es siempre: `build_plan()` (no toca nada) -> `execute()` (mueve).
//! En dry-run solo se construye el plan y se reporta.

use chrono::{DateTime, Duration as ChronoDuration, Local, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use walkdir::WalkDir;

pub const LOG_FILE: &str = ".organizador_log.jsonl";
pub const CONFIG_FILE: &str = "organizador.toml";

// ============================ CATEGORÍAS ============================

/// Extensiones por defecto, agrupadas por categoría. Sirven de plantilla
/// para generar `organizador.toml` la primera vez.
const GROUPS: &[(&str, &[&str])] = &[
    (
        "Documents",
        &[
            "htm", "html", "php", "txt", "css", "doc", "docx", "pdf", "ppt", "pptx", "xlsx",
            "xls", "xlsm", "csv", "tsv", "djvu", "ttf", "otf", "woff", "woff2", "epub", "mobi",
            "azw3", "cbz", "cbr", "md", "markdown", "rtf", "odt", "ods", "odp", "json", "xml",
            "yaml", "yml", "toml", "ini", "log",
        ],
    ),
    (
        "Images",
        &[
            "jpg", "jpeg", "png", "gif", "svg", "ico", "jfif", "webp", "bmp", "tiff", "tif",
            "heic", "heif", "raw", "cr2", "nef", "psd", "ai", "eps",
        ],
    ),
    (
        "Music",
        &["mp3", "aac", "wma", "m4a", "ogg", "wav", "flac", "opus", "aiff", "mid", "midi"],
    ),
    (
        "Videos",
        &["mp4", "mkv", "flv", "avi", "webm", "wmv", "mov", "m4v", "3gp", "mpeg", "mpg", "ts"],
    ),
    (
        "Programs",
        &[
            "exe", "msi", "msix", "appx", "iso", "img", "dmg", "7z", "rar", "zip", "tar", "gz",
            "bz2", "xz", "zst", "tgz", "torrent", "deb", "rpm",
        ],
    ),
    (
        "Work",
        &[
            "swf", "apk", "aab", "sql", "sqlite", "sqlite3", "db", "cdr", "fla", "dwg", "dxf",
            "stl", "obj", "blend", "ino", "hex", "jar", "war",
        ],
    ),
    (
        "Scripting",
        &[
            "sh", "bash", "zsh", "fish", "ps1", "psm1", "psd1", "bat", "cmd", "py", "js", "ts",
            "jsx", "tsx", "rs", "go", "java", "c", "cpp", "h", "cs", "rb", "lua",
        ],
    ),
    ("AccesoDirecto", &["lnk", "url", "desktop", "webloc"]),
];

/// Configuración cargada desde `organizador.toml` (o la de por defecto).
#[derive(Debug, Clone, Default)]
pub struct Config {
    /// (nombre de categoría, extensiones)
    pub categories: Vec<(String, Vec<String>)>,
    /// Patrones de nombre que nunca se mueven (comodines * y ?).
    pub excludes: Vec<String>,
}

static CONFIG_CACHE: RwLock<Option<Config>> = RwLock::new(None);
static CATS_CACHE: RwLock<Option<HashMap<String, String>>> = RwLock::new(None);

/// Ruta del `organizador.toml` junto al ejecutable.
pub fn config_file_path() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(|p| p.join(CONFIG_FILE))
}

fn default_toml(cfg: &Config) -> String {
    let mut out = String::from(
        "# Categorías del organizador: cada entrada es una carpeta con su lista de\n\
         # extensiones. Edita este archivo y reinicia o usa el botón 'Recargar'.\n\n\
         [categories]\n",
    );
    for (cat, exts) in &cfg.categories {
        out.push_str(&format!("{} = [\n", cat));
        for chunk in exts.chunks(8) {
            out.push_str("    ");
            for e in chunk {
                out.push_str(&format!("\"{}\", ", e));
            }
            out.push('\n');
        }
        out.push_str("]\n");
    }
    out.push_str(
        "\n# Nombres que NUNCA se mueven (comodines: * cualquier texto, ? un carácter).\n\
         # Ejemplo: patterns = [\"*factura*\", \"*backup*\"]\n\
         [exclude]\n\
         patterns = []\n",
    );
    out
}

/// Carga (o recarga) la configuración desde el .toml junto al ejecutable.
pub fn load_config() -> Config {
    let cfg = config_file_path()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|s| parse_config(&s))
        .unwrap_or_else(default_config);

    // Si no existe el .toml, generarlo con los valores por defecto (best-effort).
    if let Some(path) = config_file_path() {
        if !path.exists() {
            let _ = fs::write(&path, default_toml(&cfg));
        }
    }
    cfg
}

fn parse_config(s: &str) -> Option<Config> {
    #[derive(Deserialize)]
    struct Excl {
        patterns: Vec<String>,
    }
    #[derive(Deserialize)]
    struct Raw {
        categories: BTreeMap<String, Vec<String>>,
        #[serde(default)]
        exclude: Option<Excl>,
    }
    let raw: Raw = toml::from_str(s).ok()?;
    if raw.categories.is_empty() {
        return None;
    }
    Some(Config {
        categories: raw.categories.into_iter().collect(),
        excludes: raw.exclude.map(|e| e.patterns).unwrap_or_default(),
    })
}

fn default_config() -> Config {
    Config {
        categories: GROUPS
            .iter()
            .map(|(c, exts)| (c.to_string(), exts.iter().map(|s| s.to_string()).collect()))
            .collect(),
        excludes: Vec::new(),
    }
}

/// Fuerza a recargar el `organizador.toml` en la próxima consulta.
pub fn reload_config() {
    *CONFIG_CACHE.write().unwrap() = None;
    *CATS_CACHE.write().unwrap() = None;
}

/// Mapa extensión -> categoría (cacheado; se invalida con `reload_config`).
fn cats() -> std::sync::RwLockReadGuard<'static, Option<HashMap<String, String>>> {
    if CATS_CACHE.read().unwrap().is_none() {
        let mut cfg_guard = CONFIG_CACHE.write().unwrap();
        if cfg_guard.is_none() {
            *cfg_guard = Some(load_config());
        }
        let map: HashMap<String, String> = cfg_guard
            .as_ref()
            .unwrap()
            .categories
            .iter()
            .flat_map(|(cat, exts)| exts.iter().map(move |e| (e.to_lowercase(), cat.clone())))
            .collect();
        *CATS_CACHE.write().unwrap() = Some(map);
    }
    CATS_CACHE.read().unwrap()
}

/// Nombres de todas las categorías conocidas.
fn category_names() -> Vec<String> {
    let mut names: Vec<String> = cats()
        .as_ref()
        .map(|m| m.values().cloned().collect())
        .unwrap_or_default();
    names.sort();
    names.dedup();
    names
}

pub fn get_category(ext: &str) -> String {
    cats()
        .as_ref()
        .and_then(|m| m.get(&ext.to_lowercase()).cloned())
        .unwrap_or_else(|| "Others".to_string())
}

pub fn is_protected_folder(name: &str) -> bool {
    name == "directory" || name == "Others" || category_names().iter().any(|c| c == name)
}

fn is_system_or_hidden(name: &str) -> bool {
    name.starts_with('.')
        || name.eq_ignore_ascii_case("$recycle.bin")
        || name.eq_ignore_ascii_case("system volume information")
}

fn is_temp_download(name: &str) -> bool {
    [".crdownload", ".part", ".tmp", ".opdownload", ".download"]
        .iter()
        .any(|suffix| name.to_lowercase().ends_with(suffix))
}

/// Patrones de exclusión del `organizador.toml` ([exclude] patterns).
fn excludes() -> Vec<String> {
    let mut cfg = CONFIG_CACHE.write().unwrap();
    if cfg.is_none() {
        *cfg = Some(load_config());
    }
    cfg.as_ref().map(|c| c.excludes.clone()).unwrap_or_default()
}

/// Comodín simple insensible a mayúsculas: * = cualquier texto, ? = 1 carácter.
pub fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();

    fn m(p: &[char], t: &[char]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some('*'), _) => {
                // '*' puede consumir 0 o más caracteres.
                m(&p[1..], t) || (!t.is_empty() && m(p, &t[1..]))
            }
            (Some('?'), Some(_)) => m(&p[1..], &t[1..]),
            (Some(a), Some(b)) => a == b && m(&p[1..], &t[1..]),
            _ => false,
        }
    }
    m(&p, &t)
}

fn is_excluded(name: &str) -> bool {
    excludes().iter().any(|pat| wildcard_match(pat, name))
}

/// No hashear archivos mayores que esto (2 GB): el dedup los deja pasar
/// con renombrado único para no congelar la app leyendo gigas.
pub const MAX_HASH_SIZE: u64 = 2 * 1024 * 1024 * 1024;

// ============================ TIPOS ============================

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub dry_run: bool,
    pub recursive: bool,
    pub dedup: bool,
    /// Enviar los duplicados detectados a la papelera (requiere `dedup`).
    pub dedup_to_trash: bool,
    /// Solo organizar archivos con más de N días de antigüedad (0 = sin filtro).
    pub min_age_days: u64,
    /// Subcarpeta AAAA-MM dentro de cada categoría según fecha de modificación.
    pub by_date: bool,
}

/// Callback de progreso: (elementos procesados, total estimado).
pub type Progress<'a> = &'a dyn Fn(usize, usize);

#[derive(Debug)]
pub struct FileStat {
    pub name: String,
    pub category: String,
    pub size: u64,
    pub date: DateTime<Local>,
}

/// Un movimiento planeado (no ejecutado todavía).
struct PlanMove {
    from: PathBuf,
    to: PathBuf,
    category: String,
    size: u64,
    date: DateTime<Local>,
    is_dir: bool,
}

#[derive(Serialize, Deserialize)]
struct MoveRecord {
    from: String,
    to: String,
    ts: i64,
}

/// Fila para la tabla visual de la GUI (origen → destino).
#[derive(Debug, Clone)]
pub struct PlanRow {
    pub from: String,
    pub to: String,
    pub category: String,
    pub size: u64,
    pub is_dir: bool,
}

pub struct Report {
    pub dry_run: bool,
    pub moved: Vec<FileStat>,
    /// Detalle de movimientos (ejecutados o planeados en dry-run).
    pub moves: Vec<PlanRow>,
    /// Ruta del reporte HTML generado en la carpeta objetivo.
    pub html_path: Option<String>,
    pub folders_moved: usize,
    /// Duplicados omitidos: (nombre, ruta original).
    pub duplicates: Vec<(String, PathBuf)>,
    /// Duplicados enviados a la papelera.
    pub trashed: usize,
    /// Archivos omitidos por ser más nuevos que `min_age_days`.
    pub skipped_young: usize,
    /// Archivos/carpetas omitidos por patrones de exclusión.
    pub excluded: usize,
    pub errors: Vec<String>,
    pub folder_summary: Vec<(String, usize, u64)>,
    pub total_size: u64,
    pub undo_count: usize,
}

// ============================ UTILIDADES ============================

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit_idx = 0;

    while size >= 1024.0 && unit_idx < UNITS.len() - 1 {
        size /= 1024.0;
        unit_idx += 1;
    }

    if unit_idx == 0 {
        format!("{:>7} B ", bytes)
    } else {
        format!("{:>6.2} {}", size, UNITS[unit_idx])
    }
}

pub fn get_unique_destination(dest_dir: &Path, file_name: &str, is_dir: bool) -> PathBuf {
    let mut candidate = dest_dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(file_name);
    let (stem, ext) = if is_dir {
        (file_name.to_string(), String::new())
    } else {
        let s = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(file_name)
            .to_string();
        let e = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e))
            .unwrap_or_default();
        (s, e)
    };

    let mut counter = 1;
    loop {
        let new_name = format!("{} ({}){}", stem, counter, ext);
        candidate = dest_dir.join(new_name);
        if !candidate.exists() {
            return candidate;
        }
        counter += 1;
    }
}

fn file_hash(path: &Path) -> Option<[u8; 32]> {
    if fs::metadata(path).map(|m| m.len()).unwrap_or(u64::MAX) > MAX_HASH_SIZE {
        return None;
    }
    let mut f = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(hasher.finalize().into())
}

/// Decide el destino de un archivo cuando el nombre ya existe en destino.
/// Devuelve `None` si es un duplicado exacto (mismo contenido).
fn resolve_destination(
    source: &Path,
    cat_dir: &Path,
    file_name: &str,
    dedup: bool,
    duplicates: &mut Vec<(String, PathBuf)>,
) -> Option<PathBuf> {
    let candidate = cat_dir.join(file_name);
    if !candidate.exists() {
        return Some(candidate);
    }

    if dedup {
        let a = fs::metadata(source).ok()?.len();
        let b = fs::metadata(&candidate).ok()?.len();
        if a == b {
            if let (Some(h1), Some(h2)) = (file_hash(source), file_hash(&candidate)) {
                if h1 == h2 {
                    duplicates.push((file_name.to_string(), source.to_path_buf()));
                    return None;
                }
            }
        }
    }

    Some(get_unique_destination(cat_dir, file_name, false))
}

fn is_empty_dir(p: &Path) -> bool {
    fs::read_dir(p).map(|mut it| it.next().is_none()).unwrap_or(false)
}

fn has_special_ancestor(p: &Path, root: &Path) -> bool {
    for anc in p.ancestors().skip(1) {
        if anc == root {
            break;
        }
        if let Some(name) = anc.file_name().and_then(|n| n.to_str()) {
            if is_system_or_hidden(name) || is_protected_folder(name) {
                return true;
            }
        }
    }
    false
}

// ============================ PLANIFICACIÓN ============================

fn plan_file(
    source: &Path,
    target: &Path,
    opts: &Options,
    duplicates: &mut Vec<(String, PathBuf)>,
    errors: &mut Vec<String>,
    skipped_young: &mut usize,
) -> Option<PlanMove> {
    let file_name = source.file_name()?.to_str()?.to_string();
    let metadata = match fs::metadata(source) {
        Ok(m) => m,
        Err(e) => {
            errors.push(format!("Metadatos '{}': {}", file_name, e));
            return None;
        }
    };

    let date: DateTime<Local> = metadata
        .modified()
        .map(DateTime::from)
        .unwrap_or_else(|_| Local::now());

    // Filtro por antigüedad: solo archivos con más de N días.
    if opts.min_age_days > 0 {
        let age = ChronoDuration::days(opts.min_age_days as i64);
        if Local::now() - date < age {
            *skipped_young += 1;
            return None;
        }
    }

    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let category = get_category(&ext);
    let mut cat_dir = target.join(&category);
    if opts.by_date {
        cat_dir = cat_dir.join(date.format("%Y-%m").to_string());
    }

    let dest = resolve_destination(source, &cat_dir, &file_name, opts.dedup, duplicates)?;

    Some(PlanMove {
        from: source.to_path_buf(),
        to: dest,
        category,
        size: metadata.len(),
        date,
        is_dir: false,
    })
}

fn build_plan(
    target: &Path,
    opts: &Options,
) -> (
    Vec<PlanMove>,
    Vec<(String, PathBuf)>,
    Vec<String>,
    usize,
    usize,
) {
    let mut plan = Vec::new();
    let mut duplicates = Vec::new();
    let mut errors = Vec::new();
    let mut skipped_young = 0usize;
    let mut excluded = 0usize;

    let entries = match fs::read_dir(target) {
        Ok(e) => e,
        Err(e) => {
            errors.push(format!("No se pudo leer el directorio: {}", e));
            return (plan, duplicates, errors, skipped_young, excluded);
        }
    };

    // No tocar el propio ejecutable si vive dentro de la carpeta objetivo.
    let current_exe = std::env::current_exe().ok();

    for entry in entries.flatten() {
        let path = entry.path();
        let name = match path.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };

        if name == LOG_FILE || name == CONFIG_FILE || is_system_or_hidden(&name) {
            continue;
        }
        if let Some(ref exe) = current_exe {
            if &path == exe {
                continue;
            }
        }

        if path.is_dir() {
            if is_protected_folder(&name) {
                continue;
            }
            if is_excluded(&name) {
                excluded += 1;
                continue;
            }

            if opts.recursive {
                // Organizar el contenido de la subcarpeta hacia las categorías.
                for e in WalkDir::new(&path).min_depth(1).into_iter().filter_map(|e| e.ok()) {
                    if !e.file_type().is_file() {
                        continue;
                    }
                    let fp = e.path();
                    if has_special_ancestor(fp, &path) {
                        continue;
                    }
                    let fname = match fp.file_name().and_then(|n| n.to_str()) {
                        Some(n) => n,
                        None => continue,
                    };
                    if is_temp_download(fname) {
                        continue;
                    }
                    if is_excluded(fname) {
                        excluded += 1;
                        continue;
                    }
                    if let Some(mv) = plan_file(fp, target, opts, &mut duplicates, &mut errors, &mut skipped_young) {
                        plan.push(mv);
                    }
                }
            } else {
                // Modo clásico: la carpeta entera va a 'directory'.
                // Respeta el filtro de antigüedad según su fecha de modificación.
                if opts.min_age_days > 0 {
                    if let Ok(meta) = fs::metadata(&path) {
                        let date: DateTime<Local> = meta.modified().map(DateTime::from).unwrap_or_else(|_| Local::now());
                        if Local::now() - date < ChronoDuration::days(opts.min_age_days as i64) {
                            skipped_young += 1;
                            continue;
                        }
                    }
                }
                let dir_dest = target.join("directory");
                if let Err(e) = fs::create_dir_all(&dir_dest) {
                    errors.push(format!("Crear 'directory': {}", e));
                    continue;
                }
                let dest = get_unique_destination(&dir_dest, &name, true);
                plan.push(PlanMove {
                    from: path,
                    to: dest,
                    category: "directory".to_string(),
                    size: 0,
                    date: Local::now(),
                    is_dir: true,
                });
            }
        } else if path.is_file() {
            if is_temp_download(&name) {
                continue;
            }
            if is_excluded(&name) {
                excluded += 1;
                continue;
            }
            if let Some(mv) = plan_file(&path, target, opts, &mut duplicates, &mut errors, &mut skipped_young) {
                plan.push(mv);
            }
        }
    }

    (plan, duplicates, errors, skipped_young, excluded)
}

// ============================ EJECUCIÓN ============================

/// Máximo de corridas que conserva el log de undo.
pub const MAX_LOG_RUNS: usize = 50;

fn append_log(target: &Path, records: &[MoveRecord]) -> std::io::Result<()> {
    let log_path = target.join(LOG_FILE);
    let mut f = OpenOptions::new().create(true).append(true).open(log_path)?;
    for r in records {
        writeln!(f, "{}", serde_json::to_string(r).unwrap_or_default())?;
    }
    Ok(())
}

/// Reescribe el log dejando solo las últimas `MAX_LOG_RUNS` corridas.
pub fn prune_log(target: &Path) {
    let log_path = target.join(LOG_FILE);
    let Ok(content) = fs::read_to_string(&log_path) else {
        return;
    };
    let records: Vec<MoveRecord> = content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    if records.is_empty() {
        return;
    }
    let mut ts_values: Vec<i64> = records.iter().map(|r| r.ts).collect();
    ts_values.sort_unstable();
    ts_values.dedup();
    if ts_values.len() <= MAX_LOG_RUNS {
        return;
    }
    let keep_from: i64 = ts_values[ts_values.len() - MAX_LOG_RUNS];
    if let Ok(mut f) = File::create(&log_path) {
        for r in records.iter().filter(|r| r.ts >= keep_from) {
            if let Ok(line) = serde_json::to_string(r) {
                let _ = writeln!(f, "{}", line);
            }
        }
    }
}

/// Tras organizar en modo recursivo, limpia subcarpetas vacías y
/// mueve la carpeta raíz (si quedó vacía) a `directory`.
fn tidy_folder(
    folder: &Path,
    target: &Path,
    ts: i64,
    folders_moved: &mut usize,
    records: &mut Vec<MoveRecord>,
    errors: &mut Vec<String>,
) -> Option<PlanRow> {
    for e in WalkDir::new(folder)
        .min_depth(1)
        .contents_first(true)
        .into_iter()
        .filter_map(|e| e.ok())
    {
        if e.file_type().is_dir() {
            let _ = fs::remove_dir(e.path());
        }
    }

    if !is_empty_dir(folder) {
        return None;
    }

    let dir_dest = target.join("directory");
    if let Err(e) = fs::create_dir_all(&dir_dest) {
        errors.push(format!("Crear 'directory': {}", e));
        return None;
    }
    let name = match folder.file_name().and_then(|n| n.to_str()) {
        Some(n) => n,
        None => return None,
    };
    let dest = get_unique_destination(&dir_dest, name, true);
    match fs::rename(folder, &dest) {
        Ok(_) => {
            *folders_moved += 1;
            records.push(MoveRecord {
                from: folder.to_string_lossy().to_string(),
                to: dest.to_string_lossy().to_string(),
                ts,
            });
            Some(PlanRow {
                from: folder.to_string_lossy().to_string(),
                to: dest.to_string_lossy().to_string(),
                category: "directory".to_string(),
                size: 0,
                is_dir: true,
            })
        }
        Err(e) => {
            errors.push(format!("Carpeta '{}': {}", name, e));
            None
        }
    }
}

pub fn get_folder_stats(folder: &Path) -> (usize, u64) {
    let mut count = 0;
    let mut total_size = 0;

    for entry in WalkDir::new(folder).into_iter().filter_map(|e| e.ok()) {
        if entry.file_type().is_file() {
            count += 1;
            if let Ok(meta) = entry.metadata() {
                total_size += meta.len();
            }
        }
    }
    (count, total_size)
}

/// Índice de hashes para el dedup: evita hashear el historial entero en cada
/// corrida. Un archivo solo se hashea cuando se organiza por primera vez.
pub const HASH_INDEX_FILE: &str = ".organizador_hashes.jsonl";

#[derive(Serialize, Deserialize)]
struct HashEntry {
    /// hash SHA-256 en hex
    h: String,
    /// tamaño en bytes
    s: u64,
    /// ruta del archivo organizado
    p: String,
}

/// Carga el índice; descarta entradas cuyo archivo ya no existe.
/// Devuelve (hash→(), entradas vivas, había entradas muertas).
fn load_hash_index(target: &Path) -> (HashMap<String, ()>, Vec<HashEntry>, bool) {
    let mut map = HashMap::new();
    let mut kept = Vec::new();
    let mut had_stale = false;

    if let Ok(content) = fs::read_to_string(target.join(HASH_INDEX_FILE)) {
        for line in content.lines().filter(|l| !l.trim().is_empty()) {
            match serde_json::from_str::<HashEntry>(line) {
                Ok(e) => {
                    if Path::new(&e.p).exists() {
                        map.insert(e.h.clone(), ());
                        kept.push(e);
                    } else {
                        had_stale = true;
                    }
                }
                Err(_) => had_stale = true,
            }
        }
    }
    (map, kept, had_stale)
}

/// Reescribe el índice completo con las entradas vivas + las nuevas.
fn save_hash_index(target: &Path, kept: &[HashEntry], new: &[HashEntry]) -> std::io::Result<()> {
    let mut f = File::create(target.join(HASH_INDEX_FILE))?;
    for e in kept.iter().chain(new.iter()) {
        if let Ok(line) = serde_json::to_string(e) {
            writeln!(f, "{}", line)?;
        }
    }
    Ok(())
}

fn to_hex(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// Dedup por contenido contra el índice persistente: solo hashea los archivos
/// nuevos que se van a organizar (nunca el historial). Si el hash ya existe en
/// el índice, el archivo se omite (duplicado) aunque el nombre sea distinto.
/// Devuelve (hash por ruta de origen, entradas vivas del índice, había muertas).
fn dedup_filter(
    target: &Path,
    plan: &mut Vec<PlanMove>,
    duplicates: &mut Vec<(String, PathBuf)>,
    progress: Option<Progress>,
) -> (HashMap<PathBuf, String>, Vec<HashEntry>, bool) {
    let (mut index, kept, had_stale) = load_hash_index(target);
    let total = plan.iter().filter(|m| !m.is_dir).count();    let mut done = 0usize;
    if let Some(p) = progress {
        p(done, total);
    }

    let mut hash_by_from: HashMap<PathBuf, String> = HashMap::new();
    let mut filtered = Vec::with_capacity(plan.len());

    for m in plan.drain(..) {
        if m.is_dir {
            filtered.push(m);
            continue;
        }
        match file_hash(&m.from) {
            Some(h) => {
                let hex = to_hex(&h);
                if index.contains_key(&hex) {
                    duplicates.push((
                        m.from
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("?")
                            .to_string(),
                        m.from.clone(),
                    ));
                } else {
                    index.insert(hex.clone(), ());
                    hash_by_from.insert(m.from.clone(), hex);
                    filtered.push(m);
                }
            }
            // Demasiado grande para hashear (> MAX_HASH_SIZE): se mueve normal.
            None => filtered.push(m),
        }
        done += 1;
        if let Some(p) = progress {
            p(done, total);
        }
    }
    *plan = filtered;
    (hash_by_from, kept, had_stale)
}

pub fn run(target: &Path, opts: &Options, progress: Option<Progress>) -> Report {
    let (mut plan, mut duplicates, mut errors, skipped_young, excluded) = build_plan(target, opts);

    let mut hash_by_from: HashMap<PathBuf, String> = HashMap::new();
    let mut hash_kept: Vec<HashEntry> = Vec::new();
    let mut hash_stale = false;
    if opts.dedup {
        let (by_from, kept, had_stale) =
            dedup_filter(target, &mut plan, &mut duplicates, progress);
        hash_by_from = by_from;
        hash_kept = kept;
        hash_stale = had_stale;
    }

    let mut moved: Vec<FileStat> = Vec::new();
    let mut rows: Vec<PlanRow> = Vec::new();
    let mut hash_index_new: Vec<HashEntry> = Vec::new();
    let mut folders_moved = 0;
    let mut trashed = 0usize;
    let mut records: Vec<MoveRecord> = Vec::new();
    let ts = Utc::now().timestamp();

    if !opts.dry_run {
        // Carpeta raíz de subcarpetas organizadas recursivamente (para tidy).
        let mut recursive_roots: Vec<PathBuf> = Vec::new();
        if opts.recursive {
            if let Ok(entries) = fs::read_dir(target) {
                for e in entries.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
                            if !is_protected_folder(n) && !is_system_or_hidden(n) && n != LOG_FILE && n != CONFIG_FILE {
                                recursive_roots.push(p);
                            }
                        }
                    }
                }
            }
        }

        // Progreso para la fase de movimientos (fase aparte del hashing).
        let total = plan.len();
        for (i, m) in plan.iter().enumerate() {
            if let Some(p) = progress {
                p(i, total);
            }

            // Re-validar destino: el plan pudo quedar desactualizado.
            let to = if m.to.exists() {
                let name = m
                    .to
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default()
                    .to_string();
                get_unique_destination(m.to.parent().unwrap_or(target), &name, m.is_dir)
            } else {
                m.to.clone()
            };

            if let Some(parent) = to.parent() {
                if let Err(e) = fs::create_dir_all(parent) {
                    errors.push(format!("Crear destino '{}': {}", parent.display(), e));
                    continue;
                }
            }

            match fs::rename(&m.from, &to) {
                Ok(_) => {
                    records.push(MoveRecord {
                        from: m.from.to_string_lossy().to_string(),
                        to: to.to_string_lossy().to_string(),
                        ts,
                    });
                    rows.push(PlanRow {
                        from: m.from.to_string_lossy().to_string(),
                        to: to.to_string_lossy().to_string(),
                        category: m.category.clone(),
                        size: m.size,
                        is_dir: m.is_dir,
                    });
                    if opts.dedup {
                        if let Some(hex) = hash_by_from.get(&m.from) {
                            hash_index_new.push(HashEntry {
                                h: hex.clone(),
                                s: m.size,
                                p: to.to_string_lossy().to_string(),
                            });
                        }
                    }
                    if m.is_dir {
                        folders_moved += 1;
                    } else {
                        moved.push(FileStat {
                            name: to
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or_default()
                                .to_string(),
                            category: m.category.clone(),
                            size: m.size,
                            date: m.date,
                        });
                    }
                }
                Err(e) => {
                    let name = m.from.file_name().and_then(|n| n.to_str()).unwrap_or("?");
                    errors.push(format!(
                        "{} '{}': {}",
                        if m.is_dir { "Carpeta" } else { "Archivo" },
                        name,
                        e
                    ));
                }
            }
        }
        if let Some(p) = progress {
            p(total, total);
        }

        if opts.recursive {
            for root in &recursive_roots {
                if root.exists() {
                    if let Some(row) = tidy_folder(root, target, ts, &mut folders_moved, &mut records, &mut errors) {
                        rows.push(row);
                    }
                }
            }
        }

        // Duplicados a la papelera.
        if opts.dedup_to_trash {
            for (_, src) in &duplicates {
                match trash::delete(src) {
                    Ok(_) => trashed += 1,
                    Err(e) => errors.push(format!("Papelera '{}': {}", src.display(), e)),
                }
            }
        }

        if !records.is_empty() {
            if let Err(e) = append_log(target, &records) {
                errors.push(format!(
                    "No se pudo escribir el log (undo no estará disponible): {}",
                    e
                ));
            }
            prune_log(target);
        }

        // Actualizar el índice de hashes con lo efectivamente movido.
        if opts.dedup && (!hash_index_new.is_empty() || hash_stale) {
            if let Err(e) = save_hash_index(target, &hash_kept, &hash_index_new) {
                errors.push(format!(
                    "No se pudo escribir el índice de hashes (dedup parcial): {}",
                    e
                ));
            }
        }
    }

    if opts.dry_run {
        // Dry-run: solo estadísticas del plan.
        for m in &plan {
            rows.push(PlanRow {
                from: m.from.to_string_lossy().to_string(),
                to: m.to.to_string_lossy().to_string(),
                category: m.category.clone(),
                size: m.size,
                is_dir: m.is_dir,
            });
            if m.is_dir {
                folders_moved += 1;
            } else {
                moved.push(FileStat {
                    name: m
                        .to
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default()
                        .to_string(),
                    category: m.category.clone(),
                    size: m.size,
                    date: m.date,
                });
            }
        }
    }

    // Peso total por carpeta en el directorio objetivo.
    let mut folder_summary: Vec<(String, usize, u64)> = Vec::new();
    let mut total_workspace_size = 0;
    if let Ok(entries) = fs::read_dir(target) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if is_system_or_hidden(name) {
                        continue;
                    }
                    let (count, size) = get_folder_stats(&path);
                    total_workspace_size += size;
                    folder_summary.push((name.to_string(), count, size));
                }
            }
        }
    }
    folder_summary.sort_by(|a, b| b.2.cmp(&a.2));

    moved.sort_by(|a, b| b.size.cmp(&a.size));

    // Reporte HTML persistente en la carpeta objetivo (se abre desde la GUI).
    let html_path = match save_html_report_for_run(target, &moved, &rows, &duplicates, &errors, opts.dry_run) {
        Ok(p) => Some(p),
        Err(e) => {
            errors.push(format!("No se pudo generar el reporte HTML: {}", e));
            None
        }
    };

    Report {
        dry_run: opts.dry_run,
        moved,
        moves: rows,
        html_path,
        folders_moved,
        duplicates,
        trashed,
        skipped_young,
        excluded,
        errors,
        folder_summary,
        total_size: total_workspace_size,
        undo_count: if opts.dry_run { 0 } else { records.len() },
    }
}

// ============================ UNDO ============================

/// Revierte el último grupo de movimientos registrado en el log.
pub fn undo_last_run(target: &Path) -> Result<(usize, Vec<String>), String> {
    let log_path = target.join(LOG_FILE);
    let content = fs::read_to_string(&log_path)
        .map_err(|_| "No hay registro de movimientos para deshacer.".to_string())?;

    let records: Vec<MoveRecord> = content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();

    if records.is_empty() {
        let _ = fs::remove_file(&log_path);
        return Err("No hay movimientos registrados.".to_string());
    }

    let last_ts = records.iter().map(|r| r.ts).max().unwrap();
    let to_revert: Vec<&MoveRecord> = records.iter().filter(|r| r.ts == last_ts).collect();

    let mut done = 0;
    let mut errors = Vec::new();

    for r in to_revert.iter().rev() {
        let from = PathBuf::from(&r.from);
        let to = PathBuf::from(&r.to);

        if !to.exists() {
            errors.push(format!("Ya no existe: {}", to.display()));
            continue;
        }
        if from.exists() {
            errors.push(format!("Destino original ya ocupado: {}", from.display()));
            continue;
        }
        // Si la carpeta origen fue movida/llevada a 'directory', recrear el padre.
        if let Some(parent) = from.parent() {
            if !parent.exists() {
                if let Err(e) = fs::create_dir_all(parent) {
                    errors.push(format!("Recrear '{}': {}", parent.display(), e));
                    continue;
                }
            }
        }
        match fs::rename(&to, &from) {
            Ok(_) => done += 1,
            Err(e) => errors.push(format!("Revertir '{}': {}", to.display(), e)),
        }
    }

    // Limpiar carpetas de categoría / subcarpetas de fecha que quedaron vacías.
    let mut parents: Vec<PathBuf> = to_revert
        .iter()
        .filter_map(|r| Some(PathBuf::from(&r.to).parent()?.to_path_buf()))
        .collect();
    parents.sort();
    parents.dedup();
    for p in parents {
        let mut cur = p;
        while cur != target && cur.starts_with(target) {
            if !is_empty_dir(&cur) {
                break;
            }
            let parent = cur.parent().map(|p| p.to_path_buf());
            if fs::remove_dir(&cur).is_err() {
                break;
            }
            cur = match parent {
                Some(p) => p,
                None => break,
            };
        }
    }

    // Reescribir el log sin el grupo revertido.
    let rest: Vec<&MoveRecord> = records.iter().filter(|r| r.ts != last_ts).collect();
    if rest.is_empty() {
        let _ = fs::remove_file(&log_path);
    } else if let Ok(mut f) = File::create(&log_path) {
        for r in rest {
            if let Ok(line) = serde_json::to_string(r) {
                let _ = writeln!(f, "{}", line);
            }
        }
    }

    if done == 0 && !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    Ok((done, errors))
}

// ============================ REPORTE HTML ============================

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

const MAX_HTML_ROWS: usize = 1000;

/// Genera el reporte HTML completo y lo guarda como archivo oculto
/// en la carpeta objetivo (empieza con punto, así que el organizador
/// nunca lo toca).
pub fn save_html_report_for_run(
    target: &Path,
    moved: &[FileStat],
    rows: &[PlanRow],
    duplicates: &[(String, PathBuf)],
    errors: &[String],
    dry_run: bool,
) -> Result<String, String> {
    let html = html_report(target, moved, rows, duplicates, errors, dry_run);
    let path = target.join(".organizador_reporte.html");
    fs::write(&path, html).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

fn html_report(
    target: &Path,
    moved: &[FileStat],
    rows: &[PlanRow],
    duplicates: &[(String, PathBuf)],
    errors: &[String],
    dry_run: bool,
) -> String {
    let moved_size: u64 = moved.iter().map(|f| f.size).sum();
    let folders = rows.iter().filter(|r| r.is_dir).count();
    let modo = if dry_run { "SIMULACIÓN — nada se movió" } else { "EJECUTADO" };
    let ahora = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    let mut out = String::with_capacity(64 * 1024);
    out.push_str("<!doctype html>\n<html lang=\"es\">\n<head>\n<meta charset=\"utf-8\">\n");
    out.push_str("<title>Organizador — Reporte</title>\n<style>\n");
    out.push_str(
        "body{font-family:'Segoe UI',system-ui,sans-serif;background:#f4f6f8;color:#1e2733;margin:24px}\n\
         h1{font-size:22px;margin:0 0 4px} h2{font-size:16px;margin:26px 0 8px;border-bottom:2px solid #e2e7ec;padding-bottom:4px}\n\
         .sub{color:#66707c;font-size:13px;margin-bottom:18px}\n\
         .modo{display:inline-block;padding:3px 10px;border-radius:12px;font-size:12px;font-weight:600;color:#fff}\n\
         .sim{background:#2f80ed}.ejec{background:#27ae60}\n\
         .cards{display:flex;gap:12px;flex-wrap:wrap;margin:14px 0}\n\
         .card{background:#fff;border:1px solid #e2e7ec;border-radius:10px;padding:12px 18px;min-width:130px}\n\
         .card b{display:block;font-size:22px;color:#2d3748}\n\
         .card span{font-size:12px;color:#66707c}\n\
         table{border-collapse:collapse;width:100%;background:#fff;font-size:13px}\n\
         th{background:#eef2f6;text-align:left;padding:7px 10px;border-bottom:2px solid #d9e1e8}\n\
         td{padding:6px 10px;border-bottom:1px solid #eef1f4;word-break:break-all}\n\
         tr:hover td{background:#f7fafc}\n\
         .cat{display:inline-block;padding:1px 8px;border-radius:10px;background:#e3f2fd;color:#1565c0;font-size:12px;font-weight:600}\n\
         ul{padding-left:20px;font-size:13px} li{margin:3px 0}\n\
         .ok{color:#27ae60}.warn{color:#e67e22}.err{color:#c0392b}\n\
         code{background:#eef2f6;padding:1px 5px;border-radius:4px;font-size:12px}\n",
    );
    out.push_str("</style>\n</head>\n<body>\n");

    // ---- Encabezado ----
    out.push_str(&format!(
        "<h1>🗂 Organizador de Descargas</h1>\n<div class=\"sub\">Carpeta: <code>{}</code> · {} · <span class=\"modo {}\">{}</span></div>\n",
        esc(&target.display().to_string()),
        ahora,
        if dry_run { "sim" } else { "ejec" },
        modo
    ));

    // ---- Tarjetas de resumen ----
    out.push_str("<div class=\"cards\">");
    let cards = [
        (moved.len().to_string(), "archivos".to_string()),
        (folders.to_string(), "carpetas".to_string()),
        (format_size(moved_size).trim().to_string(), "tamaño a mover".to_string()),
        (duplicates.len().to_string(), "duplicados".to_string()),
        (errors.len().to_string(), "errores".to_string()),
    ];
    for (v, l) in cards {
        out.push_str(&format!("<div class=\"card\"><b>{}</b><span>{}</span></div>", esc(&v), l));
    }
    out.push_str("</div>\n");

    // ---- Movimientos ----
    out.push_str(&format!(
        "<h2>📋 {} movimientos ({}{})</h2>\n<table><tr><th>Categoría</th><th>Tamaño</th><th>Origen</th><th></th><th>Destino</th></tr>\n",
        if dry_run { "Se moverían" } else { "Movimientos" },
        rows.len(),
        if rows.len() > MAX_HTML_ROWS { format!(" se muestran {})", MAX_HTML_ROWS) } else { String::new() }
    ));
    for (i, r) in rows.iter().enumerate() {
        if i >= MAX_HTML_ROWS {
            out.push_str(&format!(
                "<tr><td colspan=\"5\" style=\"color:#66707c\">… y {} más (ver la carpeta)</td></tr>\n",
                rows.len() - MAX_HTML_ROWS
            ));
            break;
        }
        out.push_str(&format!(
            "<tr><td><span class=\"cat\">{}</span></td><td>{}</td><td>{}</td><td>→</td><td>{}</td></tr>\n",
            esc(&r.category),
            esc(format_size(r.size).trim()),
            esc(&r.from),
            esc(&r.to)
        ));
    }
    out.push_str("</table>\n");

    // ---- Duplicados ----
    if !duplicates.is_empty() {
        out.push_str("<h2>♻ Duplicados omitidos (mismo contenido)</h2>\n<ul>\n");
        for (name, _) in duplicates.iter().take(100) {
            out.push_str(&format!("<li>{}</li>\n", esc(name)));
        }
        if duplicates.len() > 100 {
            out.push_str(&format!("<li class=\"warn\">… y {} más</li>\n", duplicates.len() - 100));
        }
        out.push_str("</ul>\n");
    }

    // ---- Errores ----
    if !errors.is_empty() {
        out.push_str("<h2 class=\"err\">⚠ Errores / archivos en uso</h2>\n<ul>\n");
        for e in errors.iter().take(100) {
            out.push_str(&format!("<li class=\"err\">{}</li>\n", esc(e)));
        }
        out.push_str("</ul>\n");
    }

    // ---- Top pesados ----
    if !moved.is_empty() {
        out.push_str("<h2>🏋 Top 10 archivos más pesados</h2>\n<table><tr><th>#</th><th>Tamaño</th><th>Fecha</th><th>Archivo</th><th>Categoría</th></tr>\n");
        for (i, f) in moved.iter().take(10).enumerate() {
            out.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td><span class=\"cat\">{}</span></td></tr>\n",
                i + 1,
                esc(format_size(f.size).trim()),
                f.date.format("%Y-%m-%d"),
                esc(&f.name),
                esc(&f.category)
            ));
        }
        out.push_str("</table>\n");
    }

    // ---- Peso por categoría ----
    out.push_str(&format!(
        "<div class=\"sub\" style=\"margin-top:20px\">Generado por Organizador de Descargas · archivo oculto <code>.organizador_reporte.html</code>, se regenera en cada análisis.</div>\n"
    ));

    out.push_str("</body>\n</html>\n");
    out
}

// ============================ REPORTE DE TEXTO ============================

pub fn format_report(rep: &Report) -> Vec<String> {
    let mut lines = Vec::new();
    let mode = if rep.dry_run { " [SIMULACIÓN]" } else { "" };
    lines.push(format!("[ RESUMEN GENERAL{} ]", mode));
    lines.push(format!("  * Archivos organizados : {}", rep.moved.len()));
    lines.push(format!("  * Carpetas agrupadas   : {}", rep.folders_moved));
    if rep.skipped_young > 0 {
        lines.push(format!("  * Omitidos por antigüedad: {}", rep.skipped_young));
    }
    if rep.excluded > 0 {
        lines.push(format!("  * Excluidos por patrón   : {}", rep.excluded));
    }
    if !rep.duplicates.is_empty() {
        let action = if rep.trashed > 0 {
            format!("({} a la papelera)", rep.trashed)
        } else if rep.dry_run {
            String::from("(se omitirán)")
        } else {
            String::from("(se omitieron)")
        };
        lines.push(format!("  * Duplicados           : {} {}", rep.duplicates.len(), action));
    }
    if !rep.errors.is_empty() {
        lines.push(format!("  * Errores / Omitidos   : {}", rep.errors.len()));
    }
    if rep.undo_count > 0 {
        lines.push(format!(
            "  * Movimientos deshacibles: {} (botón Deshacer)",
            rep.undo_count
        ));
    }

    if !rep.moved.is_empty() {
        lines.push(String::new());
        lines.push("[ TOP 10 ARCHIVOS MÁS PESADOS ]".to_string());
        for (idx, f) in rep.moved.iter().take(10).enumerate() {
            lines.push(format!(
                "  {:2}. {} | [{:<13}] | {} | {}",
                idx + 1,
                format_size(f.size),
                f.category,
                f.date.format("%Y-%m-%d"),
                f.name
            ));
        }

        lines.push(String::new());
        lines.push("[ DISTRIBUCIÓN POR FECHA (AÑO-MES) ]".to_string());
        let mut by_date: BTreeMap<String, (usize, u64)> = BTreeMap::new();
        for f in &rep.moved {
            let ym = f.date.format("%Y-%m").to_string();
            let e = by_date.entry(ym).or_insert((0, 0));
            e.0 += 1;
            e.1 += f.size;
        }
        for (ym, (count, size)) in by_date.iter().rev() {
            lines.push(format!(
                "  * {} : {:3} archivos  ({})",
                ym,
                count,
                format_size(*size).trim()
            ));
        }
    }

    lines.push(String::new());
    lines.push("[ PESO TOTAL POR CATEGORÍA ]".to_string());
    for (name, count, size) in &rep.folder_summary {
        lines.push(format!(
            "  * {:<15} : {:4} elementos | {}",
            name,
            count,
            format_size(*size)
        ));
    }
    lines.push("-".repeat(73));
    lines.push(format!(
        "  ESPACIO TOTAL OCUPADO EN CARPETA: {}",
        format_size(rep.total_size).trim()
    ));

    if !rep.duplicates.is_empty() {
        lines.push(String::new());
        let titulo = if rep.trashed > 0 {
            "[ DUPLICADOS ENVIADOS A LA PAPELERA (mismo contenido) ]"
        } else {
            "[ DUPLICADOS OMITIDOS (mismo contenido, no se movieron) ]"
        };
        lines.push(titulo.to_string());
        for (name, _) in rep.duplicates.iter().take(30) {
            lines.push(format!("  - {}", name));
        }
        if rep.duplicates.len() > 30 {
            lines.push(format!("  ... y {} más", rep.duplicates.len() - 30));
        }
    }

    if !rep.errors.is_empty() {
        lines.push(String::new());
        lines.push("[ DETALLE DE ERRORES / ARCHIVOS EN USO ]".to_string());
        for err in &rep.errors {
            lines.push(format!("  - {}", err));
        }
    }

    lines
}

#[cfg(test)]
mod unit_tests {
    use super::*;

    #[test]
    fn comodines() {
        assert!(wildcard_match("*factura*", "mi factura 2026.pdf"));
        assert!(wildcard_match("a*", "abc"));
        assert!(!wildcard_match("a*", "bac"));
        assert!(wildcard_match("foto???", "foto123"));
        assert!(!wildcard_match("foto???", "foto12"));
        assert!(wildcard_match("*", "cualquier cosa.exe"));
        assert!(wildcard_match("FAC*", "factura.pdf"));
        assert!(!wildcard_match("doc*", "odt.doc"));
    }

    #[test]
    fn parse_toml_con_exclusiones() {
        let cfg = parse_config(
            "[categories]\nCosas = [\"xyz\"]\n\n[exclude]\npatterns = [\"*backup*\", \"*factura*\"]\n",
        )
        .unwrap();
        assert_eq!(cfg.excludes.len(), 2);
        assert!(cfg.excludes.iter().any(|p| wildcard_match(p, "mi BACKUP viejo.zip")));
        assert!(!cfg.excludes.iter().any(|p| wildcard_match(p, "foto.png")));
    }

    #[test]
    fn limite_de_hash() {
        assert_eq!(MAX_HASH_SIZE, 2 * 1024 * 1024 * 1024);
    }
}
