# Paz Ópticas — Camera Management Desktop App

App de escritorio nativa (Windows/Mac/Linux) para gestión de cámaras PTZOptics con detección de personas/objetos por IA, auto-tracking y video en vivo de baja latencia (<200 ms en LAN).

## Arquitectura

Todo corre **localmente** en una sola máquina conectada a la LAN de las cámaras. No requiere servidor, internet, ni Docker después de instalar.

```
┌─────────────────────────────────────────────────────────┐
│  App Tauri (.exe / .app / .AppImage)                    │
│  ┌──────────────────────────────────────────────────┐   │
│  │ UI: React 18 + Vite (WebView nativo)             │   │
│  │  - Live grid con WebRTC <video>                  │   │
│  │  - Joystick PTZ, presets, eventos                │   │
│  └────────────────────┬─────────────────────────────┘   │
│                       │ Tauri IPC + events              │
│  ┌────────────────────▼─────────────────────────────┐   │
│  │ Backend Rust (mismo proceso)                     │   │
│  │  - Cliente VISCA UDP (~30-80ms latencia)         │   │
│  │  - SQLite local (cámaras, presets, eventos)      │   │
│  │  - Auto-tracker: detecciones → comandos VISCA    │   │
│  │  - Lanza y supervisa sidecars                    │   │
│  └────────┬───────────────────────────┬─────────────┘   │
│           │                           │                 │
│  ┌────────▼─────────┐    ┌────────────▼──────────────┐  │
│  │ go2rtc sidecar   │    │ Python tracker sidecar    │  │
│  │ (Go, ~17 MB)     │    │ (PyInstaller, ~150 MB)    │  │
│  │ RTSP → WebRTC    │    │ OpenCV + YOLOv8           │  │
│  │ localhost:1984   │    │ Detección + tracking      │  │
│  └────────┬─────────┘    └────────────┬──────────────┘  │
└───────────┼───────────────────────────┼─────────────────┘
            │ RTSP                      │ RTSP + stdout JSON
            ▼                           ▼
      Cámaras PTZOptics (LAN: 192.168.1.100, 101, 102)
            ▲
            │ VISCA UDP/1259 (control PTZ + auto-tracking)
            └──── desde Backend Rust
```

**Flujo de datos:**

1. Las cámaras PTZOptics emiten RTSP en su red local.
2. **go2rtc** consume el RTSP y lo expone como WebRTC, solo en esta máquina (API en `127.0.0.1:1984`).
3. El frontend React crea el `RTCPeerConnection` y el backend Rust negocia con go2rtc (offer/answer SDP) → video con latencia 80-150 ms.
4. **Python sidecar** (uno por cámara con tracking) lee RTSP, corre YOLOv8 cada 2 frames, emite eventos JSON por stdout.
5. El Rust backend persiste detecciones en SQLite, reenvía eventos al frontend (Tauri events) y aplica auto-tracking calculando la dirección que necesita la cámara para centrar al sujeto.
6. Comandos VISCA salen del Rust por UDP/1259 directo a la cámara.

## Estructura

```
paz-cams-desktop/
├── package.json                # React + Vite + Tauri CLI
├── vite.config.ts
├── tsconfig.json
├── index.html
│
├── src/                        # Frontend React
│   ├── main.tsx
│   ├── App.tsx                 # Router
│   ├── components/
│   │   ├── Layout.tsx          # Sidebar + outlet
│   │   ├── LivePage.tsx        # Grid 1/4/9
│   │   ├── CameraDetailPage.tsx# Stream + joystick + presets
│   │   ├── EventsPage.tsx      # Timeline filtrable
│   │   ├── SettingsPage.tsx    # CRUD cámaras
│   │   ├── CameraTile.tsx      # Tile reusable
│   │   ├── WebRtcPlayer.tsx    # WHEP client → go2rtc
│   │   └── PtzJoystick.tsx     # SVG joystick virtual
│   ├── hooks/
│   │   └── useTrackerEvents.ts # Suscripción a Tauri events
│   ├── lib/
│   │   └── api.ts              # Wrapper tipado de invoke()
│   ├── types/
│   │   └── index.ts            # Tipos espejo de structs Rust
│   └── styles/
│       └── global.css          # Dark theme cyan, responsive
│
├── src-tauri/                  # Backend Rust
│   ├── Cargo.toml
│   ├── tauri.conf.json
│   ├── capabilities/default.json
│   ├── build.rs
│   ├── src/
│   │   ├── main.rs
│   │   ├── lib.rs              # Bootstrap
│   │   ├── commands.rs         # Endpoints @tauri::command
│   │   ├── visca.rs            # Builder de bytes VISCA (con tests)
│   │   ├── visca_client.rs     # UDP client async
│   │   ├── autotrack.rs        # PID controller para tracking
│   │   ├── tracker.rs          # Spawn + supervisión Python sidecar
│   │   ├── go2rtc.rs           # Spawn + config dinámica de go2rtc
│   │   └── db.rs               # SQLite (rusqlite)
│   └── sidecar/
│       └── tracker/
│           ├── tracker.py      # YOLOv8 + RTSP + auto-tracking
│           ├── requirements.txt
│           └── build.sh        # Empaqueta a binario con PyInstaller
│
└── scripts/
    ├── fetch-go2rtc.sh         # Descarga binario go2rtc para tu OS
    ├── fetch-go2rtc.ps1        # Misma cosa para Windows
    ├── fetch-model.sh          # Descarga el modelo YOLOv8n (yolov8n.pt)
    └── fetch-model.ps1         # Misma cosa para Windows
```

## Setup

### Prerrequisitos

- **Node.js** 20+ y npm
- **Rust** 1.77+ ([rustup.rs](https://rustup.rs))
- **Python** 3.11+ (solo para empaquetar el sidecar de IA)
- En Linux: `webkit2gtk-4.1-dev`, `libssl-dev`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `librsvg2-dev`
- En Mac: Xcode Command Line Tools
- En Windows: Visual Studio Build Tools 2022 (C++)

### 1. Clonar e instalar deps frontend

```bash
git clone <este-repo> paz-cams-desktop
cd paz-cams-desktop
npm install
```

### 2. Descargar binario go2rtc

```bash
# Linux/Mac
./scripts/fetch-go2rtc.sh

# Windows (PowerShell)
.\scripts\fetch-go2rtc.ps1
```

Esto descarga go2rtc 1.9.4 en `src-tauri/sidecar/go2rtc-<target-triple>(.exe)` con el nombre exacto que Tauri espera para sidecars.

### 3. Empaquetar el Python tracker

```bash
cd src-tauri/sidecar/tracker
./build.sh
cd ../../..
```

El script crea un venv, instala `opencv-python-headless` + `ultralytics`, y empaqueta todo con PyInstaller en `src-tauri/sidecar/tracker-<target-triple>(.exe)`. El modelo **no** va dentro de este binario: se descarga en el paso siguiente.

> Esto tarda 5-10 min y produce un binario de ~220 MB. Es el tamaño de OpenCV + PyTorch. Es lo que pesa la IA.

### 3b. Descargar el modelo de detección

```bash
# Linux/Mac
./scripts/fetch-model.sh

# Windows (PowerShell)
.\scripts\fetch-model.ps1
```

Descarga `yolov8n.pt` (~6 MB) en `src-tauri/sidecar/` y comprueba su SHA-256. Tauri lo empaqueta como recurso de la app y Rust se lo pasa al tracker con `--model`. Sin él, la compilación falla; antes el tracker intentaba bajarlo de internet al arrancar y se cerraba sin detectar nada.

### 4. Desarrollo

```bash
npm run tauri:dev
```

Abre la ventana en modo dev con hot-reload del frontend.

### 5. Build de producción

```bash
npm run tauri:build
```

Produce instaladores en `src-tauri/target/release/bundle/`:

- Windows: `.msi` y `.exe` (NSIS)
- Mac: `.dmg`
- Linux: `.AppImage` y `.deb`

## Primer uso

1. Abrir la app → ir a **Configuración**.
2. Click en **+ Nueva cámara**, llenar:
   - **Slug**: identificador único, sin espacios. Ej: `optica_entrada`
   - **IP**: 192.168.1.100 (la IP que asignaste a la PTZOptics en su web)
   - **Puerto RTSP**: 554 (default PTZOptics)
   - **Path RTSP**: `/1` (stream principal H.264) o `/2` (stream secundario más liviano)
   - **Puerto VISCA**: 1259 (UDP, default PTZOptics)
   - **PTZ habilitado**: ✓
   - **Auto-tracking IA**: marca solo si quieres que la cámara siga personas automáticamente
3. Guardar → la app reconfigura go2rtc en caliente y el video aparece en **En vivo**.
4. Click en una cámara → ahí tienes joystick, zoom, presets y botón para iniciar/detener tracking IA.

## Configuración recomendada de las PTZOptics

En la web de la cámara (`http://<IP_camara>`):

- **System > Network > RTSP**: enable, puerto 554
- **System > Network > VISCA over IP**: enable, puerto 1259, modo UDP
- **Video > Codec**: H.264 (no H.265 — el WebView no lo decodifica eficientemente)
- **Video > Stream 1**: 1920×1080 @ 25 fps, bitrate 2-4 Mbps (suficiente para LAN)
- **Video > Stream 2**: 640×360 @ 10 fps, bitrate 512 kbps (úsalo para tracking IA)

Si usas el Stream 2 para tracking, ajusta el `rtsp_path` a `/2` para esa cámara — el modelo YOLO corre 4× más rápido en 640×360.

## Optimizaciones de latencia

- **WebRTC sin STUN** en `WebRtcPlayer.tsx` (`iceServers: []`) y en go2rtc (`ice_servers: []`): no hay NAT en LAN, y con STUN go2rtc tardaba ~5 s en responder cada conexión.
- **go2rtc usa UDP** para WebRTC, transporte directo cámara → app.
- **VISCA por UDP** (no TCP): comandos PTZ fire-and-forget en ~50ms.
- **Frame skip 2** en YOLO: detecta cada 2 frames, libera CPU para video.
- **Modelo `yolov8n`** (nano): el más rápido, ~30 FPS en CPU moderna.

## Notas técnicas relevantes

**Bytes VISCA validados contra spec PTZOptics**: en `src-tauri/src/visca.rs` hay tests unitarios que verifican que cada comando coincida byte por byte con el VISCA over IP Command List oficial de PTZOptics.

**Auto-tracking**: el algoritmo en `autotrack.rs` calcula offset normalizado (-1..1) del centro del sujeto al centro del frame, usa una zona muerta del 10% para evitar oscilaciones, y rate-limita comandos a un máximo de uno cada 120 ms. La velocidad es proporcional al offset (más lejos → más rápido).

**Persistencia**: SQLite en `<app data dir>/paz-cams.db`. La DB se crea automáticamente al primer arranque. Puedes inspeccionarla con cualquier cliente SQLite.

**Multi-cámara**: cada cámara con tracking lanza su propio proceso Python independiente. Con 3 cámaras 640×360 en CPU AMD Ryzen 5 / Intel i5 moderna, esperas ~50% de CPU total. Más allá de eso, considera GPU NVIDIA (ultralytics detecta CUDA automáticamente) o un Coral USB.

## Troubleshooting

**El video no carga / "Sin señal"**:
- Verifica que la cámara responde: `ffprobe rtsp://192.168.1.100:554/1`
- Verifica que go2rtc está corriendo: abre `http://127.0.0.1:1984` en el navegador de la misma máquina (desde otra computadora no responde, a propósito)
- En la web de la cámara, asegúrate que H.264 está activo (no H.265)

**El joystick no mueve la cámara**:
- Verifica VISCA over IP habilitado en la cámara, puerto 1259 UDP
- Algunos modelos PTZOptics tienen una opción "VISCA over IP TCP" que **deshabilita** el modo UDP. Asegúrate que esté en UDP.
- Prueba un comando manual: `echo -ne '\x81\x01\x06\x04\xff' | nc -u -w1 192.168.1.100 1259` debe llevar la cámara a home.

**El tracking IA no inicia**:
- El error aparece en la tarjeta "Detección IA" de la cámara.
- Verifica que el binario sidecar y el modelo existen: `ls src-tauri/sidecar/tracker-* src-tauri/sidecar/yolov8n.pt`
- El detector tarda cerca de un minuto en arrancar ("Iniciando el detector..."): PyInstaller desempaqueta ~220 MB cada vez.
- Mira los logs de la app: en dev, la consola muestra `[tracker:slug] ...` con stderr del Python.
- Si dice "Falta ultralytics", el build de PyInstaller falló — repítelo.

## Roadmap

- [x] WebRTC video con go2rtc, latencia <200 ms
- [x] Control PTZ vía VISCA UDP nativo en Rust
- [x] Detección IA con YOLOv8 + auto-tracking
- [x] SQLite local para persistencia
- [x] CRUD de cámaras con reload en caliente de go2rtc
- [ ] Grabación local de eventos (clips MP4)
- [ ] Notificaciones de escritorio para detecciones críticas
- [ ] Reconocimiento facial (CompreFace local)
- [ ] Modo multi-monitor / wall-mode
