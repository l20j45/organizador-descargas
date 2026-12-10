# Organizador de Descargas

Organizador de archivos con GUI (egui), drag & drop real, dry-run, undo,
deduplicación por hash SHA-256, **watch mode** (organización automática en vivo)
y bandeja del sistema. Binario único, sin dependencias externas.

## Uso

| Cómo lo abres | Qué pasa |
|---|---|
| Doble clic al `.exe` | Abre la GUI con tu carpeta **Descargas** |
| Arrastras carpeta al `.exe` | Abre la GUI con esa carpeta cargada |
| Arrastras carpeta **a la ventana** | Drag & drop real dentro de la GUI |
| Consola con flags | Modo CLI (ver abajo) |

En la GUI:
- **Simular (dry-run)** — analiza y muestra el reporte sin mover nada. Desmárcalo para organizar de verdad.
- **Recursivo** — organiza también el contenido de subcarpetas; las que quedan vacías van a `directory`.
- **Duplicados por hash** — compara por contenido SHA-256 usando un **índice
  persistente** (`.organizador_hashes.jsonl`): cada archivo se hashea una sola
  vez al organizarse, así que el dedup no re-hashea el historial en cada
  corrida. Los archivos de más de 2 GB no se hashean (pasan con renombrado
  único). Con **"Duplicados → papelera"** además se mandan a la papelera.
- **Organizar por fecha** — crea subcarpetas `AAAA-MM` dentro de cada categoría.
- **Antigüedad mínima** — solo organiza archivos con más de N días (0 = todo). Ideal para no tocar descargas recientes aún en uso.
- **👁 Vigilar esta carpeta** — *watch mode*: detecta cambios en vivo y organiza 2 s después de que la carpeta se queda quieta. Hay icono en la **bandeja del sistema** con menú: Mostrar ventana / Organizar ahora / Vigilar carpeta / Salir.
- **↩ Deshacer última corrida** — revierte todos los movimientos del último organize (log en `.organizador_log.jsonl` dentro de la carpeta).
- Las opciones y la última carpeta se **recuerdan entre sesiones** (guardo en `%APPDATA%\Organizador\gui.json`).

### Configuración de categorías (`organizador.toml`)

Junto al ejecutable se genera un `organizador.toml` con todas las categorías y
extensiones. Edítalo para crear categorías propias (p. ej. `Torrents`,
`Facturas`) y usa el botón **↻ Recargar** de la GUI — sin recompilar:

```toml
[categories]
Torrents = ["torrent", "magnet"]
Facturas = ["xml", "pdf"]
```

También admite exclusiones por nombre (nunca se mueven):

```toml
[exclude]
patterns = ["*factura*", "*backup*"]
```

### Integración con Windows

Desde la GUI (sección *🪟 Integración con Windows*):
- **Iniciar con Windows** — arranca oculto en la bandeja y ya vigilando.
- **Clic derecho en carpeta: «Organizar con Organizador»** — menú contextual del explorador.
- **Cerrar → bandeja** y **notificaciones** al organizar automáticamente.

### Modo CLI

```
organizador.exe C:\ruta --dry-run          # simular
organizador.exe C:\ruta --recursive        # organizar con recursividad
organizador.exe C:\ruta --by-date          # subcarpetas AAAA-MM
organizador.exe C:\ruta --min-age 7        # solo archivos con más de 7 días
organizador.exe C:\ruta --trash-dups       # duplicados a la papelera
organizador.exe C:\ruta --no-dedup         # desactivar dedup por hash
organizador.exe C:\ruta --undo             # deshacer la última corrida
organizador.exe C:\ruta --no-pause         # para menú contextual / scripts
```

> Con flags el programa se adjunta a la consola desde donde lo llames.

## Comportamiento de seguridad

- Ignora descargas en curso: `.crdownload`, `.part`, `.tmp`, `.opdownload`.
- Ignora carpetas ocultas y de sistema (`.git`, `$RECYCLE.BIN`, etc.).
- Nunca mueve el propio ejecutable, ni su log, ni su config.
- Colisiones de nombre se renombran `archivo (1).ext`; si dedup está activo y el
  contenido es idéntico, se omite (o se manda a la papelera).
- No hashea archivos de más de 2 GB (el dedup los deja pasar con renombrado único).
- El log de undo se poda a las últimas 50 corridas.

## Compilar y probar

```
cargo build --release
cargo test
```

Para el instalador: `& "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe" setup.iss`
(produce `installer/OrganizadorDescargas-Setup-*.exe`).

Cada tag `v*` genera una release con el `.exe` portable **y el instalador**
vía GitHub Actions.

