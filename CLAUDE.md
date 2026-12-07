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

# Tests del detector: la ropa que anota y qué cajas salen (con el venv del detector)
cd src-tauri/sidecar/tracker && .venv/bin/python -m unittest test_look test_shown -v

# Sidecars (no son JS — se descargan/empaquetan aparte)
./scripts/fetch-go2rtc.sh                    # binario go2rtc en src-tauri/sidecar/
./scripts/fetch-model.sh                     # modelo yolov8n.pt en src-tauri/sidecar/ (recurso de la app)
cd src-tauri/sidecar/tracker && ./build.sh   # PyInstaller del detector, en carpeta → src-tauri/sidecar/tracker-dist/ (~5-10 min, ~860 MB)
src-tauri/sidecar/tracker-dist/tracker --check --model src-tauri/sidecar/yolov8n.pt   # prueba el detector empaquetado, sin cámara

# Windows (PowerShell): todo lo anterior y los instaladores, de una vez
powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
```

Antes de `tauri:dev` por primera vez tienen que existir el sidecar `src-tauri/sidecar/go2rtc-<target-triple>(.exe)`, la carpeta del detector `src-tauri/sidecar/tracker-dist/` y el modelo `src-tauri/sidecar/yolov8n.pt`. Los dos últimos están en `bundle.resources`: si faltan, Tauri falla al compilar. Dentro de la app la carpeta se llama `detector/` y no `tracker/`: un archivo viejo `target/debug/tracker` (del sidecar de un solo archivo que había antes) chocaba con ese nombre y rompía el build con "Not a directory".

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

- **`lib.rs`** es el bootstrap: abre SQLite en app-data-dir, arranca `Go2rtcManager`, instancia `TrackerManager`, y lanza una task que con `tokio::select!` pasa cada mensaje del bus del tracker a `AutoTracker::handle` y cada 200 ms llama `AutoTracker::tick` (para notar que alguien dejó de verse aunque no lleguen cuadros). Todo se gestiona vía `tauri::Manager::manage`. Los sidecars se detienen en `stop_sidecars`, que primero suelta todo seguimiento (manda stop a las cámaras que se estén moviendo). Corre al cerrar la ventana y otra vez en `RunEvent::Exit`: Cmd+Q en Mac no pasa por `CloseRequested`, y sin el segundo go2rtc quedaba vivo. Si la app muere por un crash o un `kill`, go2rtc sí puede quedar huérfano.
- **`commands.rs`**: superficie expuesta al frontend con `#[tauri::command]`. Todo lo que llame `invoke()` desde React entra por aquí. La lista canónica de comandos vive en `tauri::generate_handler![...]` al final de `lib.rs::run` — debe estar sincronizada con `src/lib/api.ts`. `follow_target` / `set_follow_guide` / `release_target` / `get_follow_state` manejan "seguir a una persona". `ptz_move`, `ptz_home` y `recall_preset_cmd` llaman primero `take_manual_control`, que suelta el seguimiento: el operador siempre gana. El zoom no lo suelta, a propósito.
- **`db.rs`**: SQLite con `rusqlite` (bundled, sin libsqlite del sistema). Tres tablas: `cameras`, `camera_presets`, `detection_events`. La conexión está envuelta en `Arc<Mutex<Connection>>` y `Db` es `Clone` cheap. La DB se crea sola al primer arranque en `app_data_dir/paz-cams.db`. La columna `cameras.tracking_enabled` ya no la usa nadie (la interfaz la quitó); sigue ahí para no romper bases existentes.
- **`visca.rs`** + **`visca_client.rs`**: builders puros de bytes VISCA y cliente UDP async. Los tests en `visca.rs` validan cada comando byte-por-byte contra la spec oficial de PTZOptics — **si tocas estos bytes, los tests son tu contrato con el hardware**. PTZOptics usa siempre camera ID `0x81`. Pan speed clamp 1-24, tilt 1-20.
- **`tracker.rs`**: gestor del detector Python. Por cámara lanza `detector/tracker` (ruta resuelta con `BaseDirectory::Resource`, lanzado con `shell().command(ruta)`: ya no es un sidecar de `externalBin`), parsea su stdout línea-por-línea como `TrackerMessage` (enum `serde(tag="type")`), y publica cada mensaje en (1) un `broadcast::Sender` interno, (2) `app.emit("tracker-event", ...)` para la UI (los `Tracks` a lo más uno cada 66 ms, el bus los recibe todos), y (3) persistencia en SQLite si es `Detection`. Si falta el ejecutable, el error dice que se corra `build.sh`. Al lanzarlo le pasa `--model` con la ruta del `yolov8n.pt` empaquetado y lo arranca en app data (una app abierta desde Finder trabaja en `/`; ahí también guarda el detector la caché de matplotlib). Lee el stream `/2` cuando la cámara usa `/1`: en 1080p el tracker no alcanza los 30 fps y se atrasa hasta que la cámara corta. Para detenerlo usa `terminate` (SIGTERM, y a la fuerza a los 3 s): con el binario viejo de un solo archivo, `CommandChild::kill` dejaba a Python huérfano y detectando. Cuando el proceso termina, lo saca del mapa y emite `Stopped` (y `Error` si salió con código distinto de 0 sin avisar); los errores van a la UI sin credenciales RTSP.
- **`autotrack.rs`**: "seguir a una persona". La lógica pura vive en `Follow` (`start` / `on_frame` / `on_tick` devuelven un `Step` con comandos VISCA y un cambio de estado), sin red ni reloj real: los tests le pasan cuadros e instantes inventados. `AutoTracker` la envuelve: guarda un `Follow` por cámara y el último cuadro de cada una, aplica los `Step` y emite `follow-state` a la UI. Usa un `tokio::sync::Mutex` que se mantiene mientras manda el VISCA, para que un "Soltar" no se cuele entre el cálculo y el envío. Zona muerta con histéresis: el cuadro guía (`Guide`, fracciones del cuadro; el de fábrica es ±12% horizontal / ±25% vertical) que el operador arrastra sobre el video (`GuideBox.tsx`, guardado en localStorage por cámara como el preset de respaldo; llega con `follow_target` y cambia en vivo con `set_follow_guide`). Arranca cuando el punto de mira sale del cuadro, frena cerca de su centro (`STOP_X`/`STOP_Y`, o medio cuadro si es más chico) o sigue si la persona camina hacia ese lado. Si se quedó corta (`returning`), quieta y con el video al día la sigue acercando hasta `RETURN_SLACK` de ese punto, nunca hacia el otro lado; un cuadro guía nuevo lo olvida. Apunta al tercio superior del cuerpo, una orden cada 120 ms como mucho y la vigente repetida cada 1 s. La velocidad se decide en anchos de cuadro por segundo (velocidad estimada de la persona + corrección por distancia al centro) y se pasa a VISCA según el zoom; el error se predice descontando lo que la cámara giró según lo mandado (`history`, con la rampa de arranque `ACCEL`: acelerar toma ~0.4 s, frenar es de golpe) entre que se tomó el cuadro (`FRAME_AGE` 0.4 s) y que la orden haga efecto (`MOVE_DELAY`). Nunca invierte sin parar antes, y tras parar un eje espera `SETTLE` (0.6 s). La calibración (`SPEED_TABLE`, `ZOOM_IMAGE_PER_UNIT`, `TILT_IMAGE_RATIO`, retardos) se midió el 2026-12-06 en la PTZOptics de prueba con órdenes continuas y correlación de fase sobre el stream `/2` (`ACCEL` el 2026-12-07, con órdenes cortas y la posición preguntada 25 veces por segundo); `CALIBRATION_MARGIN` (1.4) cubre otras cámaras. El zoom se pregunta con `visca_client::inquire` (socket propio, para no mezclarse con los ACK) al empezar y cada 500 ms desde `tick`, en una tarea aparte; sin respuesta se supone 0x2000. Si tocas una constante del lazo, corre los tests `simulate(...)`: una cámara simulada con lo medido (0.4 s de atraso, rampa de arranque, caja que tiembla) que dice si vuelve a ir y venir o a perder a quien camina. Si deja de ver a la persona: stop a los 300 ms, busca 4 s a alguien del mismo tipo, tamaño parecido y a menos de 0.25 del cuadro (BoT-SORT a veces le da número nuevo al reaparecer), y si no aparece aplica el plan B (quieta o preset).
- **`go2rtc.rs`**: spawnea el sidecar `go2rtc` con un YAML que generamos a partir de la lista de cámaras activas. En ediciones de cámaras se llama `reload()` que (a) reescribe el YAML y (b) hace PUT/DELETE a la API HTTP de go2rtc en `127.0.0.1:1984` para sincronizar streams sin reiniciar el proceso. También negocia el WebRTC del frontend (`webrtc_offer`): recibe el offer SDP por IPC, lo manda a `/api/webrtc` y devuelve el answer, porque go2rtc no manda cabeceras CORS y el WebView no puede llamarlo directo. La API y el RTSP de go2rtc van atados a `127.0.0.1` (lo cubre un test): la API no pide contraseña y expone las credenciales RTSP. WebRTC (8555) sí escucha en todas las interfaces: con `127.0.0.1` el WebView no conecta, porque no ofrece candidatos ICE de loopback. Hay un cliente HTTP minimal hand-rolled en el módulo `reqwest_lite` — no agregues `reqwest` entera salvo necesidad real.

**Bus de eventos del tracker**: `tokio::sync::broadcast` con capacidad 256. Si un consumer se atrasa Tauri loggea `Lagged(n)` pero no aborta. Cualquier consumidor nuevo debe usar `tracker.subscribe()` en `lib.rs::run` setup.

### Frontend (`src/`)

- **Router** en `App.tsx`: `/live` (grid), `/cameras/:id` (joystick + presets + tracker), `/events` (timeline), `/settings` (CRUD).
- **`lib/api.ts`** es el wrapper tipado de `invoke()`. Cuidado con los nombres de parámetros: Tauri serializa en camelCase por default, pero comandos que reciben un struct (ej. `ptz_move(args: MoveArgs)`, `save_preset(args: SavePresetArgs)`, `create_camera(camera: Camera)`) requieren envolver el payload en `{ args: {...} }` o `{ camera: {...} }`. El resto pasa keys camelCase plano (`{ cameraId: ... }`). Si agregas comando, sigue ese patrón o el build pasa pero el invoke falla en runtime.
- **`types/index.ts`** espeja a mano los structs Rust. Si cambias campos en `Camera`/`CameraPreset`/`DetectionEvent`/`TrackerMessage` en Rust, sincroniza este archivo o el frontend leerá `undefined`.
- **`WebRtcPlayer.tsx`**: cliente WHEP contra go2rtc; la negociación pasa por `api.webrtcOffer` (Rust), no por `fetch`, y la CSP no permite conectarse a go2rtc desde la interfaz. Usa `iceServers: []` a propósito (LAN sin NAT). Reintenta con backoff exponencial hasta 30s.
- **`useTrackerEvents.ts`** suscribe a Tauri events `"tracker-event"` (emitidos desde `tracker.rs`). `useTracks` da las cajas actuales (se limpian a los 1.5 s sin cuadros) y `useFollowState` el estado de seguimiento (`follow-state` + `get_follow_state` al montar).
- **`CameraDetailPage.tsx`** dibuja cada caja como un `<button>` (las grandes primero, para que las chicas queden encima y se puedan tocar). El plan B "Si se pierde de vista" se guarda por cámara en `localStorage` (`paz-cams:lost-preset:<id>`), y el cuadro guía en `paz-cams:follow-guide:<id>`. `GuideBox.tsx` lo dibuja mientras se sigue: por dentro no toma el mouse (para poder tocar a otra persona), solo la etiqueta (mover) y las esquinas (tamaño).

### Sidecar Python (`src-tauri/sidecar/tracker/tracker.py`)

Protocolo: una línea JSON por mensaje al stdout, flushed inmediatamente. Tipos: `started` (con `device`: mps, cuda o cpu), `tracks` (todas las cajas con número de cada cuadro analizado, aunque venga vacío: así Rust nota que alguien dejó de verse), `detection` (una por etiqueta cada 5 s, para el historial), `error`, `stopped`. Logging va por stderr (no es protocolo, sólo debug). Si agregas un nuevo tipo de mensaje tienes que actualizar (a) la enum `TrackerMessage` en `tracker.rs`, (b) `TrackerMessage` en `src/types/index.ts`, y (c) probablemente `autotrack.rs` si afecta el seguimiento.

YOLOv8 (`yolov8n.pt`) con `model.track` y BoT-SORT (`track_buffer` 60: conserva ~2 s el número de alguien tapado). Un hilo lee el RTSP y guarda solo el último cuadro, así nunca acumula atraso. Usa la GPU de Apple (MPS) o NVIDIA si hay, y cae a CPU si la GPU falla. Filtramos por `ALLOWED_LABELS` (person, car, motorcycle, etc.). A quién seguir lo decide Rust, no el detector.

Al tocar `requirements.txt` o `build.sh`, prueba el ejecutable empaquetado (`tracker-dist/tracker --slug x --rtsp ... --model ...`), no solo el venv: las bibliotecas nativas de torchvision se copian a mano y un cambio de versión las puede dejar fuera sin aviso.

### Sidecars y recursos

- **go2rtc** es un sidecar de Tauri: archivo **`go2rtc-<target-triple>(.exe)`** en `bundle.externalBin`, lanzado con `app.shell().sidecar("go2rtc")`.
- **El detector no**: es una carpeta (`--onedir`) en `bundle.resources` (`sidecar/tracker-dist` → `detector`). Tauri copia los symlinks de archivo como archivos reales (~600 MB duplicados: la app pesa ~1.45 GB) y omite los symlinks de carpeta; el detector funciona igual.
- Rust lanza ambos desde su propio código, que no pasa por los permisos de `src-tauri/capabilities/default.json` (ahí solo está `core:default`).

### Windows

- No se puede compilar para Windows desde la Mac (el detector es PyInstaller y Rust está sin targets de Windows): se compila en una PC con `scripts/build-windows.ps1` o en GitHub con `.github/workflows/windows.yml`, que corre ese mismo script y solo se lanza a mano (*Run workflow*) o con una etiqueta `v*`.
- `build.ps1` es `build.sh` para Windows. Además desinstala `opencv-python` (lo arrastra ultralytics y pisa la carpeta `cv2` del headless) y termina con `tracker --check`.
- En Windows `terminate` usa `taskkill /T /F` con `CREATE_NO_WINDOW`; sin esa bandera se ve una consola negra un instante. Lo que se lanza con el plugin shell ya la trae.
- El torch de PyPI para Windows es solo CPU. `build.ps1 -TorchIndexUrl ...` instala el de CUDA.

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
