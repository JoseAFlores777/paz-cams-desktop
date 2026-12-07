# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Idioma

El código y los comentarios están en español. README, mensajes de log y errores están en español. Mantén ese estilo.

## Comandos comunes

```bash
# Dev: arranca Vite + ventana Tauri con hot-reload del frontend.
# beforeDevCommand en tauri.conf.json ya lanza `npm run dev`, no lo corras aparte.
npm run tauri:dev

# Build de producción → instaladores en src-tauri/target/release/bundle/
# (.msi/.exe en Windows, .dmg en Mac, .AppImage/.deb en Linux)
npm run tauri:build

# Solo frontend (sin Tauri) — útil para iterar UI rápido contra mocks
npm run dev
npm run build      # tsc + vite build, valida types

# Tests del backend Rust (incluye verificación byte-por-byte de comandos VISCA)
cd src-tauri && cargo test
cargo test pan_tilt   # un test específico

# Sidecars (no son JS — se descargan/empaquetan aparte)
./scripts/fetch-go2rtc.sh                    # binario go2rtc en src-tauri/sidecar/
./scripts/fetch-model.sh                     # modelo yolov8n.pt en src-tauri/sidecar/ (recurso de la app)
cd src-tauri/sidecar/tracker && ./build.sh   # PyInstaller del tracker YOLOv8 (~5-10 min, ~220 MB)
```

Antes de `tauri:dev` por primera vez tienen que existir AMBOS sidecars con nombre `<name>-<target-triple>(.exe)` en `src-tauri/sidecar/` (`tracker-aarch64-apple-darwin`, `go2rtc-aarch64-apple-darwin`, etc.) y el modelo `src-tauri/sidecar/yolov8n.pt` (Tauri falla al compilar si falta, porque está en `bundle.resources`). Sin los sidecars, Tauri arranca pero `start_tracker` y go2rtc fallarán en runtime.

## Arquitectura

**Una sola app de escritorio que orquesta tres procesos en la misma máquina LAN, sin servidor ni internet.**

```
React (WebView)  ──IPC──>  Rust (Tauri host)  ──spawn──>  go2rtc + tracker.py
     ▲                        │                              │
     │                        └─ offer/answer SDP ──> API go2rtc 127.0.0.1:1984
     │                                                       │
     └──── video WebRTC (puerto 8555) ─────── go2rtc         │
                                                        RTSP + stdout JSON
                                                             │
        Cámaras PTZOptics  <── VISCA UDP/1259 ──  Rust
```

### Backend Rust (`src-tauri/src/`)

- **`lib.rs`** es el bootstrap: abre SQLite en app-data-dir, arranca `Go2rtcManager`, instancia `TrackerManager`, y lanza una task que conecta el bus broadcast del tracker → `AutoTracker` → comandos VISCA. Todo se gestiona vía `tauri::Manager::manage`. Los sidecars se detienen en `stop_sidecars`, que corre al cerrar la ventana y otra vez en `RunEvent::Exit`: Cmd+Q en Mac no pasa por `CloseRequested`, y sin el segundo go2rtc quedaba vivo. Si la app muere por un crash o un `kill`, go2rtc sí puede quedar huérfano.
- **`commands.rs`**: superficie expuesta al frontend con `#[tauri::command]`. Todo lo que llame `invoke()` desde React entra por aquí. La lista canónica de comandos vive en `tauri::generate_handler![...]` al final de `lib.rs::run` — debe estar sincronizada con `src/lib/api.ts`.
- **`db.rs`**: SQLite con `rusqlite` (bundled, sin libsqlite del sistema). Tres tablas: `cameras`, `camera_presets`, `detection_events`. La conexión está envuelta en `Arc<Mutex<Connection>>` y `Db` es `Clone` cheap. La DB se crea sola al primer arranque en `app_data_dir/paz-cams.db`.
- **`visca.rs`** + **`visca_client.rs`**: builders puros de bytes VISCA y cliente UDP async. Los tests en `visca.rs` validan cada comando byte-por-byte contra la spec oficial de PTZOptics — **si tocas estos bytes, los tests son tu contrato con el hardware**. PTZOptics usa siempre camera ID `0x81`. Pan speed clamp 1-24, tilt 1-20.
- **`tracker.rs`**: gestor del sidecar Python. Por cámara con tracking activo lanza un proceso, parsea su stdout línea-por-línea como `TrackerMessage` (enum `serde(tag="type")`), y publica cada mensaje en (1) un `broadcast::Sender` interno, (2) `app.emit("tracker-event", ...)` para la UI, y (3) persistencia en SQLite si es `Detection`. Al lanzarlo le pasa `--model` con la ruta del `yolov8n.pt` empaquetado y lo arranca en app data (una app abierta desde Finder trabaja en `/`). Lee el stream `/2` cuando la cámara usa `/1`: en 1080p el tracker no alcanza los 30 fps y se atrasa hasta que la cámara corta. `--tracking` va siempre en 1; quien decide si la cámara se mueve es `AutoTracker`, con `tracking_enabled` de la base. Para detenerlo usa `terminate` (SIGTERM, y a la fuerza a los 3 s): el binario de PyInstaller es un lanzador con Python como hijo, y `CommandChild::kill` dejaba al hijo huérfano y detectando. Cuando el proceso termina, lo saca del mapa y emite `Stopped` (y `Error` si salió con código distinto de 0 sin avisar); los errores van a la UI sin credenciales RTSP.
- **`autotrack.rs`**: consume `TrackOffset` del bus, aplica zona muerta del 10%, rate-limit de 120 ms por cámara, calcula dirección dominante (ej. `UpRight`) y velocidad proporcional al offset, manda VISCA `pan_tilt`. Cuando vuelve a la zona muerta manda `pan_tilt_stop`.
- **`go2rtc.rs`**: spawnea el sidecar `go2rtc` con un YAML que generamos a partir de la lista de cámaras activas. En ediciones de cámaras se llama `reload()` que (a) reescribe el YAML y (b) hace PUT/DELETE a la API HTTP de go2rtc en `127.0.0.1:1984` para sincronizar streams sin reiniciar el proceso. También negocia el WebRTC del frontend (`webrtc_offer`): recibe el offer SDP por IPC, lo manda a `/api/webrtc` y devuelve el answer, porque go2rtc no manda cabeceras CORS y el WebView no puede llamarlo directo. La API y el RTSP de go2rtc van atados a `127.0.0.1` (lo cubre un test): la API no pide contraseña y expone las credenciales RTSP. WebRTC (8555) sí escucha en todas las interfaces: con `127.0.0.1` el WebView no conecta, porque no ofrece candidatos ICE de loopback. Hay un cliente HTTP minimal hand-rolled en el módulo `reqwest_lite` — no agregues `reqwest` entera salvo necesidad real.

**Bus de eventos del tracker**: `tokio::sync::broadcast` con capacidad 256. Si un consumer se atrasa Tauri loggea `Lagged(n)` pero no aborta. Cualquier consumidor nuevo debe usar `tracker.subscribe()` en `lib.rs::run` setup.

### Frontend (`src/`)

- **Router** en `App.tsx`: `/live` (grid), `/cameras/:id` (joystick + presets + tracker), `/events` (timeline), `/settings` (CRUD).
- **`lib/api.ts`** es el wrapper tipado de `invoke()`. Cuidado con los nombres de parámetros: Tauri serializa en camelCase por default, pero comandos que reciben un struct (ej. `ptz_move(args: MoveArgs)`, `save_preset(args: SavePresetArgs)`, `create_camera(camera: Camera)`) requieren envolver el payload en `{ args: {...} }` o `{ camera: {...} }`. El resto pasa keys camelCase plano (`{ cameraId: ... }`). Si agregas comando, sigue ese patrón o el build pasa pero el invoke falla en runtime.
- **`types/index.ts`** espeja a mano los structs Rust. Si cambias campos en `Camera`/`CameraPreset`/`DetectionEvent`/`TrackerMessage` en Rust, sincroniza este archivo o el frontend leerá `undefined`.
- **`WebRtcPlayer.tsx`**: cliente WHEP contra go2rtc; la negociación pasa por `api.webrtcOffer` (Rust), no por `fetch`, y la CSP no permite conectarse a go2rtc desde la interfaz. Usa `iceServers: []` a propósito (LAN sin NAT). Reintenta con backoff exponencial hasta 30s.
- **`useTrackerEvents.ts`** suscribe a Tauri events `"tracker-event"` (emitidos desde `tracker.rs`).

### Sidecar Python (`src-tauri/sidecar/tracker/tracker.py`)

Protocolo: una línea JSON por mensaje al stdout, flushed inmediatamente. Tipos: `started`, `detection`, `track_offset`, `error`, `stopped`. Logging va por stderr (no es protocolo, sólo debug). Si agregas un nuevo tipo de mensaje tienes que actualizar (a) la enum `TrackerMessage` en `tracker.rs`, (b) `TrackerMessage` en `src/types/index.ts`, y (c) probablemente `autotrack.rs` si afecta tracking.

YOLOv8 corre con frame skip 2, modelo `yolov8n.pt` (nano). Filtramos por `ALLOWED_LABELS` (person, car, motorcycle, etc.). El offset de tracking prioriza `person` y solo cae a otros labels si no hay persona.

### Convenciones de Tauri sidecars

- Nombre del archivo: **`<name>-<target-triple>(.exe)`** (ej. `tracker-x86_64-pc-windows-msvc.exe`). Tauri lo resuelve automáticamente en `app.shell().sidecar("tracker")`.
- Registrados en dos sitios: `tauri.conf.json::bundle.externalBin` (para empaquetado) y `tauri.conf.json::plugins.shell.scope` (para permitir su ejecución, con validators de args).
- Permisos del shell plugin están en `src-tauri/capabilities/default.json`.

## Cuando edites algo común

- **Agregar un comando Tauri**: define en `commands.rs`, regístralo en `tauri::generate_handler!` en `lib.rs`, agrégalo a `src/lib/api.ts` con el wrapping correcto de params, y consúmelo desde el componente.
- **Agregar columna a `cameras`**: edita el `CREATE TABLE` y todos los `SELECT`/`INSERT`/`UPDATE` en `db.rs`, los `params![...]`, las dos funciones `row_to_camera`/`build_rtsp_url`, el struct en Rust y en `src/types/index.ts`. SQLite no tiene migraciones — para deploy nuevo borrar la DB o agregar `ALTER TABLE` en `init()` (idempotente con `IF NOT EXISTS` o catch del error).
- **Agregar comando VISCA**: añade builder en `visca.rs` con un test de bytes que valide contra la spec PTZOptics, expónlo desde `commands.rs`, agrégalo a `api.ts`.
- **Edición de cámaras en runtime**: cualquier mutación de cámaras debería terminar llamando `go2rtc.reload(...)` para que los streams reflejen el cambio sin reiniciar la app (hoy lo hace `reload_streams` desde el frontend después de CRUD).

## Notas de la conf

- VISCA over IP **debe estar en modo UDP** en la cámara (algunos modelos PTZOptics tienen una opción TCP que rompe nuestro cliente).
- WebView no decodifica H.265 eficientemente: la cámara debe estar en H.264.
- Stream secundario `/2` (640×360) corre 4× más rápido en YOLO que `/1` (1080p) — preferir `/2` para tracking si el modelo de cámara expone dual-stream.
- DB en `<app_data_dir>/paz-cams.db`. En Mac: `~/Library/Application Support/hn.pazopticas.cams/paz-cams.db` (identifier viene de `tauri.conf.json`).
