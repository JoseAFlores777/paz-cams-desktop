<p align="center"><img src="src-tauri/icons/128x128@2x.png" width="128" alt="Iglesia Bautista El Calvario"></p>

# El Calvario Studio — Camera Management Desktop App

App de escritorio nativa (Windows/Mac/Linux) de la Iglesia Bautista El Calvario (Tegucigalpa, Honduras) para manejar sus cámaras PTZOptics: video en vivo de baja latencia (<200 ms en LAN), detección de personas por IA y "seguir a una persona" con un clic. Los colores y el ícono salen del logo de la iglesia.

> **¿Solo quieres instalarla y usarla?** Lee **[INSTALAR.md](INSTALAR.md)**: instaladores de Windows y Mac (Siguiente, Siguiente, Instalar) y los primeros pasos. Lo de abajo es para quien la desarrolla.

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
│  │  - Seguir a una persona → comandos VISCA         │   │
│  │  - Lanza y supervisa sidecars                    │   │
│  └────────┬───────────────────────────┬─────────────┘   │
│           │                           │                 │
│  ┌────────▼─────────┐    ┌────────────▼──────────────┐  │
│  │ go2rtc sidecar   │    │ Detector Python           │  │
│  │ (Go, ~17 MB)     │    │ (PyInstaller, ~780 MB)    │  │
│  │ RTSP → WebRTC    │    │ OpenCV + YOLOv8           │  │
│  │ localhost:1984   │    │ Número por persona        │  │
│  └────────┬─────────┘    └────────────┬──────────────┘  │
└───────────┼───────────────────────────┼─────────────────┘
            │ RTSP                      │ RTSP + stdout JSON
            ▼                           ▼
      Cámaras PTZOptics (LAN: 192.168.1.100, 101, 102)
            ▲
            │ VISCA UDP/1259 (control PTZ y seguimiento)
            └──── desde Backend Rust
```

**Flujo de datos:**

1. Las cámaras PTZOptics emiten RTSP en su red local.
2. **go2rtc** consume el RTSP y lo expone como WebRTC, solo en esta máquina (API en `127.0.0.1:1984`).
3. El frontend React crea el `RTCPeerConnection` y el backend Rust negocia con go2rtc (offer/answer SDP) → video con latencia 80-150 ms.
4. **Detector Python** (uno por cámara, se inicia desde la página de la cámara) lee el stream `/2`, corre YOLOv8 sobre el cuadro más reciente y le da a cada persona un número que se mantiene entre cuadros (BoT-SORT). Manda por stdout, en JSON, las cajas de cada cuadro.
5. El backend Rust guarda las detecciones en SQLite, le pasa las cajas a la interfaz (que las dibuja y las deja tocar) y, si el operador tocó a alguien, mueve la cámara para mantener a esa persona en cuadro (`autotrack.rs`).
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
│   │   ├── SafeShot.tsx        # «Toma segura» (barra lateral)
│   │   ├── WebRtcPlayer.tsx    # WHEP client → go2rtc
│   │   └── PtzJoystick.tsx     # SVG joystick virtual
│   ├── hooks/
│   │   ├── useTrackerEvents.ts # Suscripción a Tauri events
│   │   └── useCameraHealth.ts  # ¿Contesta la cámara?
│   ├── lib/
│   │   ├── api.ts              # Wrapper tipado de invoke()
│   │   └── settings.ts         # Ajustes de este equipo (localStorage)
│   ├── types/
│   │   └── index.ts            # Tipos espejo de structs Rust
│   └── styles/
│       └── global.css          # Colores de El Calvario, responsive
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
│   │   ├── autotrack.rs        # Seguir a una persona: velocidad, re-encuentro, plan B
│   │   ├── tracker.rs          # Lanza y supervisa el detector Python
│   │   ├── go2rtc.rs           # Spawn + config dinámica de go2rtc
│   │   └── db.rs               # SQLite (rusqlite)
│   └── sidecar/
│       └── tracker/
│           ├── tracker.py      # YOLOv8 + BoT-SORT: cajas con número por persona
│           ├── requirements.txt
│           ├── build.sh        # Empaqueta en carpeta con PyInstaller (→ ../tracker-dist)
│           └── aplanar_symlinks.py  # Quita los symlinks de esa carpeta (Mac)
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

El script crea un venv limpio, instala las versiones fijadas en `requirements.txt` (ultralytics, PyTorch, torchvision, OpenCV, `lap`) y empaqueta todo con PyInstaller **en carpeta** (`--onedir`) en `src-tauri/sidecar/tracker-dist/`. Tauri copia esa carpeta dentro de la app como `detector/` y Rust lanza `detector/tracker` desde ahí. El modelo **no** va dentro: se descarga en el paso siguiente.

> Tarda 5-10 min y la carpeta pesa ~780 MB (PyTorch y OpenCV; `libtorch_cpu` sola son 420 MB). Va en carpeta y no en un solo archivo porque un solo archivo se desempaqueta en cada arranque: el detector tardaba ~50 s en estar listo. En carpeta arranca en ~4 s. La app de Mac completa pesa ~850 MB.

Detalles que el script ya resuelve, por si alguien lo toca:

- torchvision carga sus bibliotecas nativas (`_C_stable.so`, con el `nms` que usa YOLO) por ruta, y PyInstaller no las recoge solo. `build.sh` las agrega a mano. Si faltan, el detector arranca pero falla en cada cuadro con `operator torchvision::nms does not exist`. Por eso `torch` y `torchvision` van fijados: si se suben, hay que probar el ejecutable empaquetado, no solo el venv.
- PyInstaller le da a matplotlib (lo importa ultralytics) una carpeta temporal nueva en cada arranque y reconstruye su caché de fuentes cada vez (~10 s). `tracker.py` la fija en la carpeta de datos de la app cuando corre empaquetado.
- PyInstaller deja la carpeta llena de symlinks (por cada biblioteca de torch, OpenCV, numpy… uno con su nombre en `_internal/`) y Tauri, al meterla en la app, los copia como archivos: la app pesaba ~1.45 GB, con ~570 MB repetidos. `aplanar_symlinks.py` deja una sola copia de cada biblioteca donde la busca el sistema, corrige su ruta de búsqueda (`LC_RPATH`), la vuelve a firmar y revisa que todas las dependencias se encuentren; si falta una, `build.sh` falla.
- ultralytics instala `opencv-python` además del `opencv-python-headless` de `requirements.txt`, y los dos comparten la carpeta `cv2/`. `build.sh` desinstala el que sobra para que no viajen las bibliotecas de los dos.

`build.sh` es para Mac y Linux; el paso de los symlinks solo corre en Mac (es el único sistema donde se probó). En Windows es `build.ps1`, que hace lo mismo y al final prueba el detector empaquetado:

```powershell
.\src-tauri\sidecar\tracker\build.ps1
```

La prueba es `tracker --check --model <ruta a yolov8n.pt>`: sin cámara, analiza dos cuadros vacíos y falla si al empaquetado le faltó el `nms` de torchvision o `lap`. Sirve igual en Mac después de `build.sh`.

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

En Mac, el instalador que se reparte es un `.pkg`:

```bash
./scripts/build-mac.sh
```

Baja lo que falte (go2rtc, el modelo, el detector; `DETECTOR=nuevo` lo recompila aunque exista), prueba el detector empaquetado, compila la app y arma `src-tauri/target/release/bundle/pkg/El-Calvario-Studio-<versión>-mac.pkg`. Es el instalador de «Continuar, Instalar» que deja la app en Aplicaciones, con las pantallas de bienvenida y cierre en español (`scripts/mac-pkg/`). Se eligió en vez del `.dmg` porque lo que instala un `.pkg` no queda marcado como descargado de internet: macOS pide permiso una sola vez, para el instalador, y no para la app ni para go2rtc y el detector. No está firmado: la primera vez macOS lo bloquea y hay que permitirlo en *Privacidad y seguridad* (ver [INSTALAR.md](INSTALAR.md)). Solo para Mac con chip Apple y macOS 14 o más nuevo, que es lo que pide el torch del detector; el instalador se niega en las demás.

`npm run tauri:build` sigue sirviendo y produce en `src-tauri/target/release/bundle/` lo de `bundle.targets`: `.msi` y `.exe` en Windows, `.dmg` en Mac, `.AppImage` y `.deb` en Linux.

### Publicar una versión

Cada versión es una etiqueta de Git `vX.Y.Z` con su release en GitHub. Se usa versionado semántico: **X** cuando algo deja de funcionar como antes (por ejemplo, una copia de seguridad vieja ya no se puede cargar), **Y** con funciones nuevas, **Z** con arreglos. Las computadoras con la app instalada solo se actualizan a una versión **mayor** que la suya.

1. Con todo en commit: `./scripts/nueva-version.sh 0.2.0`. Pone la versión en `package.json`, `package-lock.json`, `src-tauri/Cargo.toml`, `Cargo.lock` y `src-tauri/tauri.conf.json`, hace el commit «Versión 0.2.0» y la etiqueta `v0.2.0`. Rechaza una versión que no sea `X.Y.Z` o que no sea mayor que la actual.
2. `git push origin HEAD v0.2.0`. La etiqueta lanza el workflow de Windows (~30 min): revisa que la etiqueta y los tres archivos digan la misma versión, compila, sube `El-Calvario-Studio-0.2.0-windows.exe` al release (lo crea) y, si está configurada la firma, `latest.json`. Desde ahí las apps de Windows ofrecen actualizarse.
3. Notas y Mac: `./scripts/build-mac.sh` en una Mac con chip Apple, y `gh release upload v0.2.0 src-tauri/target/release/bundle/pkg/*.pkg` y `gh release edit v0.2.0 --notes-file <notas>`. Las notas salen en la app al ofrecer la versión.

Si el workflow de Windows falla, se corrige y se vuelve a lanzar a mano (*Actions → Windows → Run workflow*) llenando `release` con la etiqueta.

## Actualizaciones

La app de Windows se actualiza sola a la última versión publicada:

- **Al abrir** (a los pocos segundos) y después cada 3 horas pregunta a GitHub cuál es el último release. Si es más nuevo, lo **baja solo en segundo plano** mientras sigues usando la app (en la barra lateral se ve «Bajando X · 45%», y la barra de progreso sigue en **Cámaras → Actualizaciones** aunque cambies de pantalla). Ya bajada, aparece el cuadrito **«Versión X lista · Reiniciar y actualizar»**: la app **nunca se reinicia sola**, se instala cuando lo tocas (pregunta una vez). El instalador de Windows necesita la app cerrada para reemplazar sus archivos, así que al tocarlo la app se cierra, se instala y se vuelve a abrir (menos de un minuto): hazlo cuando no estés al aire.
- **Al instalar**, antes de nada guarda un **punto de restauración** en `%APPDATA%\hn.pazopticas.cams\respaldos\`: una copia de la base (`.db`: cámaras, posiciones, historial) y una copia de seguridad (`.json`, la misma de «Guardar copia», con contraseñas y los ajustes de este equipo). Baja el instalador y verifica su firma; recién entonces detiene el video y el detector, y la app se cierra, se instala sola (sin preguntas) y se vuelve a abrir. Al abrir avisa si se actualizó o si no se completó. Si la descarga falla, nada cambió.
- **Migraciones**: la estructura de la base se cambia con migraciones numeradas (`MIGRATIONS` en `src-tauri/src/db.rs`; `PRAGMA user_version` dice hasta cuál llegó). Al abrir, la versión nueva corre las que falten, cada una en su transacción. Antes copia la base en `respaldos\antes-de-migrar-…`. Si una falla, la base vuelve a como estaba y la app lo dice y se cierra, sin tocar nada: se instala la versión anterior y no se perdió nada.
- **Volver atrás**: en **Cámaras → Actualizaciones → Puntos de restauración**, «Volver a esta» reinicia la app con la base de ese momento. La de ahora se guarda como otro punto. Se guardan los 10 más nuevos. El `.json` también se puede cargar con «Cargar copia…».
- Los ajustes de este equipo (plano seguro, modo Suave, cuadro guía, la grilla) viven en el WebView y la actualización no los toca.

En Mac la app avisa que hay versión nueva, pero se instala con el `.pkg` como siempre.

### Pasar de la 0.1.0 a la primera versión con actualizaciones

La 0.1.0 no sabe actualizarse: la versión siguiente se instala **una vez a mano, encima**. **No hace falta desinstalar**, y no se pierden cámaras, posiciones, contraseñas ni ajustes:

- Los datos no están en la carpeta del programa. La base (cámaras con sus contraseñas, posiciones con su foto, historial) está en `%APPDATA%\hn.pazopticas.cams\paz-cams.db`. Los ajustes de este equipo (plano seguro, modo Suave, cuadro guía, grilla) están en `%LOCALAPPDATA%\hn.pazopticas.cams\`. El identificador de la app (`hn.pazopticas.cams`) y el instalador (NSIS, `currentUser`) son los mismos en la 0.1.0 y ahora: la versión nueva abre esas mismas carpetas.
- El instalador nuevo ve la 0.1.0 y pregunta qué hacer. «Desinstalar antes de instalar» (marcada de entrada) y «No desinstalar» conservan los datos. El desinstalador de Tauri solo borra esas carpetas si se marca **«Eliminar los datos de aplicación»**, que viene desmarcada: no la marques.
- Al abrir, la versión nueva copia la base en `%APPDATA%\hn.pazopticas.cams\respaldos\antes-de-migrar-…` y le corre las migraciones (lo prueba el test `migra_una_base_de_la_version_anterior_sin_perder_nada`).

Pasos en la computadora de la iglesia:

1. En la 0.1.0: **Cámaras → Guardar copia…**, marcando que incluya las contraseñas. Guárdala fuera de la app (por ejemplo, en Documentos o una memoria USB).
2. Cierra la app.
3. Descarga `El-Calvario-Studio-<versión>-windows.exe` del release y ábrelo (SmartScreen: «Más información → Ejecutar de todas formas»). Elige **«No desinstalar»**. Si eliges desinstalar, deja **desmarcada** «Eliminar los datos de aplicación».
4. Abre la app y revisa que estén las cámaras y las posiciones. Si faltara algo: **Cámaras → Cargar copia…** con la del paso 1.

Desde esa versión, las siguientes se instalan solas desde la app. Para eso tiene que haberse compilado con la firma configurada (lo que sigue): una versión compilada sin la clave pública no acepta ninguna actualización, y habría que repetir estos pasos.

### Configurar la firma y el acceso (una vez)

El plugin de actualizaciones de Tauri solo instala lo que está firmado con la clave del proyecto. En **Settings → Secrets and variables → Actions** del repo:

1. Generar la clave en tu computadora (no en el repo): `npx tauri signer generate -w ~/.tauri/el-calvario-studio.key`. Guarda la clave privada y su contraseña en un lugar seguro: sin ellas, las apps instaladas no aceptan versiones nuevas y habría que reinstalar a mano.
2. Secrets `TAURI_SIGNING_PRIVATE_KEY` (el contenido de `el-calvario-studio.key`) y `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.
3. Variable `UPDATER_PUBKEY`: el contenido de `el-calvario-studio.key.pub`. Se compila dentro de la app.
4. Si el repo sigue privado: secret `UPDATE_READ_TOKEN`, un *fine-grained token* con acceso **solo a este repo** y solo **Contents: Read-only**. Se compila dentro de la app para bajar las versiones; quien tenga el instalador lo puede sacar, y con él leer el código. Sin token, la app solo encuentra versiones si los releases son públicos.

Las apps compiladas antes de esto (0.1.0) no se actualizan solas: la primera versión con actualizaciones se instala a mano, encima (ver abajo). Si falta la firma, el workflow compila igual, pero sin `latest.json`: la app avisa de la versión nueva y dice que se instale a mano.

### 6. Compilar en Windows

Un solo script hace los pasos 2, 3, 3b y 5. En una PC con Windows 10 u 11:

1. Instalar:
   - **Node.js** 20 o más nuevo ([nodejs.org](https://nodejs.org)).
   - **Rust** ([rustup.rs](https://rustup.rs)). Cuando lo pida, aceptar las herramientas de compilación de Visual Studio (C++).
   - **Python 3.12** ([python.org](https://www.python.org/downloads/)), marcando *Add python.exe to PATH*.
2. Abrir PowerShell en la carpeta del proyecto y correr:

   ```powershell
   powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
   ```

   Tarda unos 30 min la primera vez. Si Python no está en el PATH: `-Python "C:\ruta\python.exe"`.
3. Los instaladores quedan en `src-tauri\target\release\bundle\`:
   - `nsis\El Calvario Studio_<versión>_x64-setup.exe`: el de siempre (Siguiente, Siguiente).
   - `msi\El Calvario Studio_<versión>_x64_en-US.msi`: para instalar en varias computadoras.

**Sin una PC con Windows**, lo compila GitHub: en el repo, *Actions → Windows → Run workflow* (`.github/workflows/windows.yml`). El instalador `.exe` queda 7 días como artefacto de esa corrida; si se llena `release` con una etiqueta, además se sube a ese release (también lo hace solo al empujar una etiqueta `v*`). Corre solo cuando se pide, porque tarda ~30 min y en un repo privado los minutos de Windows cuentan doble.

El instalador `.exe` está en español, no pide contraseña de administrador (se instala para el usuario de Windows, en `%LOCALAPPDATA%`) y al final ofrece el acceso directo en el escritorio (`bundle.windows.nsis` en `tauri.conf.json`).

Al instalar y usar la app en Windows:

- **«Windows protegió su PC»**: el instalador no está firmado. *Más información → Ejecutar de todas formas*.
- **Firewall**: la primera vez Windows pregunta por `go2rtc` y por `El Calvario Studio`. Elegir **Permitir** en redes privadas. La red de la iglesia tiene que estar marcada como **privada** en Windows: en una red pública el firewall corta la búsqueda de cámaras.
- **Detector**: en Windows usa el procesador, salvo que se compile con CUDA para una tarjeta NVIDIA (`-TorchIndexUrl`, ver `build.ps1`). Con el stream `/2` (640×360), `yolov8n` alcanza en una laptop de los últimos años.
- La app necesita **WebView2**, que ya viene en Windows 10 y 11. El instalador lo baja si falta.

## Primer uso

1. Abrir la app → ir a **Cámaras**.
2. **Buscar en la red** encuentra las PTZOptics de la red (ONVIF) y las agrega con el usuario y la contraseña de fábrica. Si no aparece alguna, **Agregar cámara** y llenar:
   - **Nombre** (ej.: Púlpito) y, si quieres, **Ubicación**
   - **Dirección IP**: la que tiene la PTZOptics (ej.: 192.168.0.19)
   - **Se puede mover desde la app**: marcado para las PTZ
   - **Avanzado** casi nunca se toca: puerto del video 554, puerto de control 1259 (VISCA por UDP), ruta del video `/1` (principal) o `/2` (más liviano), y el usuario y la contraseña de la cámara.

   El identificador interno sale del nombre y no cambia después (lo usan el historial y el video).
3. Guardar → la app reconfigura go2rtc en caliente y el video aparece en **En vivo**. Eliminar una cámara la quita de En vivo; su historial se conserva.
4. Click en una cámara → el video arriba, abajo el joystick, el zoom, **Inicio** y los atajos de teclado, y a la derecha **Seguir a una persona** y, debajo, las **posiciones guardadas** (presets). Arriba a la derecha se cambia de cámara sin volver a En vivo.

Si una cámara no contesta a las órdenes de mover, su tarjeta, su página y la tabla de **Cámaras** dicen **No contesta**. Si no llega el video de alguna, En vivo lo avisa arriba con **Reiniciar video** (cierra y vuelve a abrir el servidor de video; sirve cuando se traba entero).

**Toma segura** (abajo en la barra lateral, siempre a mano): para cuando algo sale mal al aire. Todas las cámaras dejan de seguir y van a su **plano seguro**; las que no tienen uno se quedan quietas.

### En la página de una cámara

- **Posiciones guardadas**: van en una cuadrícula, cada una con la captura de lo que veía la cámara al guardarla; un click lleva la cámara ahí (con Shift, despacio). «Guardar posición» muestra la captura antes de guardar (con «Volver a tomar», por si la cámara todavía se movía) y guarda adónde apunta la cámara, con su zoom, como una posición nueva o reemplazando una que ya existe. Las que no tienen captura dicen «Sin foto»: para tomarla, ve a esa posición y guárdala encima. **Ordenar** cambia el orden de la lista con flechas en cada tarjeta. Las primeras nueve se llaman con las teclas 1 a 9 según su lugar en la lista (la tecla aparece en la tarjeta); guardar encima de una la deja en su lugar y una nueva va al final. El orden es solo de la app: en la cámara cada posición conserva su número.
- **Plano seguro** (a la derecha, debajo del detector): una de las posiciones guardadas, marcada con un escudo. La cámara va ahí con **Inicio** (el botón pasa a llamarse «Plano seguro»), con **Toma segura** y si pierde de vista a quien sigue. Sin plano seguro, Inicio va a la posición de inicio de la cámara.
- **Suave** (arriba a la derecha, o la tecla **S**): con la cámara al aire, todo se mueve despacio: el joystick y las flechas, el zoom y la llegada a las posiciones. Se recuerda por cámara.
- **Guías** (arriba a la derecha, o la tecla **G**): líneas para encuadrar sobre el video, que se ponen y se quitan en cualquier momento sin tocar la cámara ni el video. La flecha de al lado elige cuáles: tercios, cuadrícula (4×4, 6×6, 8×8 o 12×12), centro, márgenes seguros (acción 93% y títulos 90%) y reglas en los bordes (marcas cada 2.5% del cuadro, con el porcentaje cada 10%). De fábrica: tercios, centro y reglas. Solo se ven en esta pantalla: la transmisión sale de la cámara, no de la app, y la foto de las posiciones tampoco las lleva. Valen para todas las cámaras de este equipo y van en la copia de seguridad.
- **Joystick**: cerca del centro, despacio y fino; al fondo, rápido. En diagonal la cámara sigue el ángulo del dedo.
- **Atajos de teclado** (también en el botón **?**): flechas para mover (con Shift, despacio; dos flechas a la vez, en diagonal), **+** y **−** para el zoom, **1** a **9** para ir a la posición en ese lugar de la lista (con Shift, despacio), **H** para ir al plano seguro (o a inicio), **S** para Suave, **G** para las guías, **P** para la lista de personas, **⌘1** a **⌘9** (Ctrl en Windows) para cambiar de cámara y **Esc** para dejar de seguir. No hacen nada mientras escribes en un campo o hay una ventana abierta.
- Si la cámara rechaza una orden porque tiene encendido su propio seguimiento automático, el aviso trae un botón **Apagar su seguimiento**.
- El video va sin sonido: el de la cámara no sirve en la cabina y puede acoplarse con los micrófonos.
- Si no llega el video, lo dice sobre el cuadro y vuelve a intentar solo; si sigue igual, **Reiniciar video**.

## Historial

Cuándo vio a alguien el detector, por día y por cámara. Las detecciones seguidas de la misma cámara (con menos de un minuto entre una y otra) son una sola fila, con cuánto duró. Solo guarda la hora y la cámara: ni imágenes ni caras. Lo de más de 30 días se borra solo al abrir la app, y **Borrar historial** lo borra todo.

## Copia de seguridad

En **Cámaras**, **Guardar copia…** guarda en un archivo las cámaras, sus posiciones (con sus fotos), la cámara fija y su calibración, y los ajustes de este equipo (plano seguro, Suave, cuadro guía, la grilla de En vivo). Las contraseñas de las cámaras van solo si se marca la casilla. **Cargar copia…** lo pone en esta computadora: las cámaras que ya están se actualizan, sus posiciones con el mismo número se reemplazan, y lo demás no se toca. Sirve para preparar otra computadora de la cabina o para recuperar todo.

## Seguir a una persona

En la página de una cámara, a la derecha, **Seguir a una persona**:

1. **Detectar personas**. Cuando dice "● Detector listo", cada persona en el video tiene una caja.
2. **Toca la caja** de quien quieres seguir. Se pone amarilla ("Siguiendo"), las demás se atenúan, arriba del video aparece «● Siguiendo · Esc para soltar» y la cámara gira para mantenerla en cuadro.
3. Con el detector prendido se ve el **cuadro guía** (línea punteada) con su centro marcado (un círculo con una cruz); tenue mientras no sigues a nadie. Al seguir, un punto amarillo marca el pecho de la persona. Al empezar, la cámara pone el pecho justo en el centro: el punto amarillo queda dentro del círculo, que se pone verde. Después, mientras el punto esté dentro del cuadro, la cámara no se mueve; si sale, la vuelve a llevar al centro (y si camina seguido, la acompaña a su paso). La cabeza manda: si queda cortada o pegada al borde de arriba, la cámara sube hasta dejarla con aire, aunque el punto amarillo esté dentro del cuadro. Con el mouse sobre el video aparecen su etiqueta (para moverlo) y sus esquinas (para cambiar el tamaño): por ejemplo, ponlo a un lado para dejar aire; al soltarlo, la cámara lleva a la persona al centro nuevo. Se guarda por cámara; «Restablecer cuadro» lo deja como al principio.
4. Para dejar de seguir: **Soltar** o la tecla **Esc**. Tocar el joystick, **Ir a inicio** o un preset también devuelven el control manual al instante. El **zoom no**: puedes acercar o alejar mientras sigue.
5. Si alguien se cruza y la persona desaparece, la cámara espera unos segundos a que reaparezca cerca o más adelante en su camino (aunque el detector le dé otro número). El detector también anota los colores de la ropa de cada persona: así la app no se pasa a alguien vestido distinto que aparezca donde estaba, y si al cruzarse el detector les intercambia los números, se da cuenta y sigue a la persona correcta. Si la persona queda tapada de la cintura para abajo (detrás de un púlpito), el detector mira también la camisa en la parte de arriba de su caja, y la app acepta que reaparezca más baja donde estaba su cabeza: así la sigue reconociendo al volver detrás del púlpito. Con dos personas vestidas parecido (dos trajes oscuros), la ropa no ayuda y puede quedarse con la otra. Si no vuelve, va a su **plano seguro** (por ejemplo un plano general) o, si no tiene, se queda quieta, y la **espera** («Esperando a que vuelva»): si vuelve a aparecer, la reconoce por la ropa y la sigue sola. Solo lo hace si una persona se le parece claramente durante un segundo y nadie más se le parece: con dos personas vestidas parecido cerca, o muy pequeña en un plano abierto, no sigue a nadie (tócala). **Cancelar** o **Esc** dejan de esperarla, igual que mover la cámara a mano. Se puede cambiar a mitad de un seguimiento. Por qué dejó de seguir se ve unos segundos sobre el video y queda en el panel.

**Que no se le corte la cabeza:** si la persona camina hacia la cámara (o se acerca) y su caja queda cortada arriba y abajo, o casi del alto del cuadro, la cámara abre el zoom sola hasta que vuelva a caber con aire arriba de la cabeza; mientras, la cámara sube por la cabeza, no por el centro de la caja cortada. Cuando se queda quieta 2 s, vuelve a cerrar despacio hasta el zoom que tenía, nunca más. Si el operador toca el zoom, por 3 s no se mueve solo y su zoom pasa a ser el de referencia. Un plano medio que corta las piernas con la cabeza dentro no se toca.

**Siempre al centro:** cuando la persona se queda quieta (sin caminar) a un lado del cuadro guía, más de un poco del centro, después de un segundo y medio la cámara la vuelve a centrar despacio. Antes solo la centraba después de moverse, y quien se corría de a poco dentro del cuadro guía quedaba de lado. En alto no lo hace si la caja está cortada arriba o abajo (manda la cabeza). Si la cámara no logra centrarla del todo, no lo vuelve a intentar hasta que la persona se mueva.

**Enfoque** (en el panel de seguimiento): **Automático** deja la cámara como viene; **Automático estable** baja la sensibilidad del enfoque automático para que no se ponga a buscar foco por cualquier cosa (alguien que pasa delante, el zoom); **Fijo** pone el enfoque en manual y enfoca una vez al elegirlo, cada vez que termina el zoom (el tuyo o el del seguimiento) y con **Enfocar**. Se guarda por cámara en este equipo y se le vuelve a decir a la cámara al abrir su página.

**Mantenimiento** (Cámaras → Actualizaciones): «Reiniciar detectores y video» deja de seguir, apaga los detectores, cierra los que hayan quedado sueltos (de una versión anterior o de un cierre de golpe) y vuelve a abrir el video de la app; opcionalmente limpia la caché del detector. La transmisión sale de las cámaras y no se corta. Después se enciende el detector en cada cámara.

### Personas: nombres y dejar de seguir

Con el detector encendido, el panel **Personas** (debajo de «Seguir personas», o la tecla **P** para mostrarlo u ocultarlo) lista a quienes ve el detector, cada una con el **número** que sale en su caja sobre el video. Arriba van las que se siguen (en amarillo) y después las demás, de izquierda a derecha como se ven.

- **Nombre propio:** toca el nombre («Persona 7») y escribe uno («Pastor», «Coro», hasta 24 letras); **Enter** guarda y **Esc** cancela. Desde ahí la caja dice ese nombre en vez del número. Borrar lo escrito le quita el nombre; **Borrar nombres** se los quita a todas. Dos personas no pueden llamarse igual: el nombre pasa a la última.
- **Dejar de seguir:** el botón de la fila. En un grupo saca solo a esa persona y la cámara sigue encuadrando a las demás; con una sola persona deja de seguirla (como Soltar). **Dejar de seguir a todas** suelta al grupo entero.
- **Seguir** sigue solo a esa persona y el **+** la agrega al encuadre, igual que tocar su caja o su **+**.
- Al pasar el mouse por una fila se marca su caja en el video, para saber quién es quién.
- Si el detector le cambia el número a quien se sigue (la reconoce por la ropa después de taparse o perderse), el nombre pasa al número nuevo. Los nombres duran mientras el detector de esa cámara esté encendido: al apagarlo o reiniciarlo se borran, porque los números vuelven a empezar desde 1. No van en la copia de seguridad.

### Encuadrar a varias personas

Mientras sigues a alguien, cada otra persona tiene un **+** en la esquina de su caja (o **Ctrl/⌘ + clic** sobre ella): la agrega al encuadre. La cámara mantiene a todas juntas en cuadro («Encuadrando a 3 personas») y **ajusta el zoom sola** para que quepan con aire: lo abre (más rápido si alguien llega al borde) y, si sobra espacio y el grupo está tranquilo y al centro, lo cierra despacio. El **−** quita a alguien. Si alguien del grupo deja de verse, después de un momento la cámara encuadra a las demás; si vuelve, aunque el detector le dé otro número, la reconoce por la ropa (solo si no hay duda) y la suma otra vez. Si el operador toca el zoom, desde ahí el zoom del grupo es suyo. Si se pierde a todo el grupo y hay cámara fija con la cámara calibrada, la cámara gira hacia donde la cámara fija las ve y, al llegar, las vuelve a encuadrar cuando las reconoce por la ropa (la app aprende quiénes son en la vista general cuando la cámara está quieta con el grupo centrado y en su cuadro no hay nadie más). Sin cámara fija, pasa lo de siempre (buscar, plano seguro). Al perder al grupo nunca se pasa a seguir a una sola persona que aparezca donde estaban.

Necesita PTZ habilitado y el seguimiento automático propio de la cámara apagado (si está encendido, la cámara no obedece; ver Troubleshooting). Con mucho zoom la cámara gira más despacio, y si la persona camina la acompaña a su paso. El primer arranque del detector después de instalar o compilar tarda bastante más (30 s o más) porque macOS revisa sus bibliotecas; los siguientes, ~4 s.

## Cámara fija (opcional)

Una cámara que no se mueve y ve todo el lugar (por ejemplo, un plano general desde el fondo). **No hace falta**: sin ella la app funciona exactamente igual. Con ella, cada cámara que se mueve sabe dónde está cada persona aunque ella misma no la vea:

- **Si pierde a quien sigue** (se tapó, salió del cuadro, la cámara tenía mucho zoom) y la cámara fija todavía la ve, la cámara gira hacia donde está, sin rendirse ni ir al plano seguro, y al llegar sigue a quien quede en el centro del cuadro guía (si se parece por la ropa y no es alguien que ya estaba al lado). Si la cámara fija tampoco la ve, sigue como siempre (busca, espera, plano seguro).
- **Apuntar tocando**: en la página de la cámara, en el panel **Cámara fija**, se toca a una persona en la vista general y la cámara va hacia ella y la sigue («Apuntando…»; Esc cancela). Necesita el detector de esa cámara encendido. Si al llegar no ve a nadie al centro en 8 s, se detiene y lo dice.

**Configurar** (en **Cámaras → Cámara fija**): marca «Usar una cámara fija» y elige cómo llega el video:

- **NDI**: **Buscar** lista las fuentes NDI de la red (OBS con el plugin NDI, una PTZOptics con NDI|HX, NDI Tools…). Si no aparece (otra subred, o la red no deja pasar el aviso de NDI), escribe la IP del equipo que la manda. La biblioteca de NDI viene dentro de la app: no hace falta instalar NDI Tools.
- **Dirección RTSP**: la de la cámara, con usuario y contraseña (`rtsp://usuario:contraseña@192.168.0.30:554/2`). Mejor el stream chico: el detector no necesita más.
- **Webcam conectada a la PC** (USB o la de la computadora): **Buscar** lista las que contestan, por número («Webcam 1 (1280×720)»; la 1 suele ser la de la computadora). Una que esté usando otro programa (OBS, Zoom) puede no aparecer ni abrir: ciérralo primero. Se le pide 1280×720. En Mac, la primera vez macOS pide permiso para usar la cámara.

Guardar la abre: abajo se ve lo que llega. La app corre un detector más para ella (otro proceso como el de cada cámara).

**Calibrar cada cámara** (una vez, y de nuevo si se mueve la cámara fija o la PTZ de su lugar): en la página de la cámara, **Cámara fija → Calibrar**:

1. Pide a alguien que se pare en un lugar del escenario.
2. Con el joystick o las flechas, déjala al centro del video de esa cámara.
3. Tócala en la vista general y **Guardar punto**: la app le pregunta a la cámara adónde apunta.

Con 3 puntos ya sirve; mejor 6 o más, repartidos (adelante y atrás, a los dos lados, al centro); desde 8 la app usa una curva que corrige la perspectiva. El zoom no importa. Cada punto dice cuánto se equivoca si se calcula sin él; uno que «no cuadra con los demás» suele ser porque la persona no estaba al centro: bórralo y tómalo de nuevo. La calibración usa los pies de la persona (el piso no cambia con su altura), así que funciona mejor si la cámara fija ve a la gente de cuerpo entero.

La cámara fija, su dirección (la contraseña solo si se marca «Incluir las contraseñas») y los puntos de cada cámara van en la copia de seguridad y en los puntos de restauración.

Para leer la posición de la cámara y mandarla a un lugar, la app usa las órdenes VISCA estándar de posición (`81 09 06 12 FF` y `81 01 06 02 …`), que las PTZOptics aceptan; con otra marca, si al guardar un punto dice «La cámara no dijo adónde apunta», su modelo no las tiene.

## Configuración recomendada de las PTZOptics

En la web de la cámara (`http://<IP_camara>`):

- **System > Network > RTSP**: enable, puerto 554
- **System > Network > VISCA over IP**: enable, puerto 1259, modo UDP
- **Video > Codec**: H.264 (no H.265 — el WebView no lo decodifica eficientemente)
- **Video > Stream 1**: 1920×1080 @ 25 fps, bitrate 2-4 Mbps (suficiente para LAN)
- **Video > Stream 2**: 640×360 a 30 fps. Lo lee el detector
- **Seguimiento automático de la cámara (auto tracking)**: apagado. Si está encendido, la cámara rechaza el joystick y el seguimiento de la app, y se mueve sola

El detector lee siempre el Stream 2 (`/2`), aunque la cámara use `/1` para el video: YOLO reduce la imagen a 640 px de todas formas, y en 1080p no alcanzaba los 30 fps.

## Optimizaciones de latencia

- **WebRTC sin STUN** en `WebRtcPlayer.tsx` (`iceServers: []`) y en go2rtc (`ice_servers: []`): no hay NAT en LAN, y con STUN go2rtc tardaba ~5 s en responder cada conexión.
- **go2rtc usa UDP** para WebRTC, transporte directo cámara → app.
- **VISCA por UDP** (no TCP): comandos PTZ fire-and-forget en ~50ms.
- **El detector mira siempre el cuadro más reciente**: si analiza más lento que la cámara, se salta cuadros en vez de acumular atraso.
- **Modelo `yolov8n`** (nano) en la GPU de Apple (MPS) o NVIDIA (CUDA) si hay; si no, CPU. ~30 cuadros/s en una Mac M2.

## Notas técnicas relevantes

**Bytes VISCA validados contra spec PTZOptics**: en `src-tauri/src/visca.rs` hay tests unitarios que verifican que cada comando coincida byte por byte con el VISCA over IP Command List oficial de PTZOptics.

**Seguir a una persona** (`autotrack.rs`): apunta al tercio superior del cuerpo (el pecho). No se mueve mientras ese punto esté dentro del cuadro guía (el de fábrica: ±12% del ancho y ±25% del alto alrededor del centro) y, ya en movimiento, sigue hasta dejarlo cerca del centro del cuadro o mientras la persona siga caminando hacia ese lado. Al parar casi nunca queda exacta (se queda corta por el margen de calibración, o se pasa si quien caminaba se detuvo de golpe): con la cámara ya quieta mira el promedio de varios cuadros y, si el pecho quedó a más de un 2% del centro (4% en vertical), la acerca despacio hacia el lado que haga falta, hasta cuatro veces. Lo mismo al empezar a seguir y al cambiar el cuadro guía, aunque el pecho ya esté dentro del cuadro. En simulación queda a 1-2% del centro con cualquier zoom. Lo demás sale de tres cosas medidas en la PTZOptics de prueba: el video llega al detector ~0.4 s tarde, una misma velocidad VISCA corre la imagen unas seis veces más con el zoom a tres cuartos que abierto, y la cámara tarda casi medio segundo en tomar velocidad (una orden corta y rápida apenas la mueve). Con la versión anterior, que no lo tenía en cuenta, la cámara se pasaba, volvía y perdía a la persona en cuanto había zoom. Ahora la app le pregunta el zoom a la cámara cada medio segundo y decide la velocidad en anchos de cuadro por segundo: la de la persona más una corrección según la distancia al centro (máximo 18 de 24 en pan; más rápido la cámara casi no gira). Descuenta lo que la cámara ya giró desde que se tomó el cuadro (contando lo que tarda en acelerar), nunca da la vuelta sin parar antes, y después de parar espera 0.6 s a que el video la muestre quieta. Calcula como si la imagen corriera un 40% más de lo medido: en simulación, con cámaras que la corran entre 0.5 y 1.4 veces lo medido, centra sin ir y venir y acompaña a quien camina (a quien camina rápido, desde 0.7 veces), y lo mismo con cámaras que aceleran en la mitad o el doble de tiempo. Manda como mucho una orden cada 120 ms y repite la vigente cada segundo. La cabeza nunca queda cortada: si lo de arriba de la caja de la persona queda a menos de un 3% del borde de arriba, la cámara sube hasta dejarlo a un 8%, aunque el pecho esté dentro del cuadro guía, y por el pecho nunca baja tanto como para volver a cortarla. Una caja que toca el borde está cortada (el detector solo encierra lo que se ve): ahí la cabeza está fuera y no se sabe cuánto, así que sube rápido hasta verla. En simulación la cabeza entra en menos de 2.5 s, sin subir y bajar. A quien camina la acompaña sin parar: si la cámara arrancó porque caminaba hacia ese lado, gira a su paso aunque ya esté centrada, mientras siga caminando hacia allá. Antes, a quien caminaba a menos de 0.2 anchos de cuadro por segundo (paso normal con poco zoom) la alcanzaba, paraba, esperaba y volvía a arrancar: se veía a saltos. En simulación ya no para desde 0.1 anchos por segundo con poco zoom, 0.15 con el zoom a la mitad y 0.2 a tres cuartos; con mucho zoom, a quien camina más despacio sigue a saltos, porque la velocidad más lenta de la cámara ya va más rápido que ella. Si el video llega mucho más tarde de lo medido (0.7 s), con mucho zoom va y viene algo más que antes. Si la persona deja de verse frena a los 300 ms, salvo que haya salido por un costado del cuadro: entonces sigue girando hacia ese lado, sin frenar, hasta 2 s o hasta que, si siguió caminando como iba, ya la habría dejado pasado el centro (antes se detenía y la perdía; en simulación, desde 0.8 anchos de cuadro por segundo con cualquier zoom; ahora la sigue hasta 1 ancho por segundo). Al volver a verla recuerda a qué velocidad iba, para no frenar creyéndola quieta. En total la busca 4 s desde que dejó de verse (otra persona del mismo tipo y tamaño parecido, a menos de un cuarto de cuadro de donde estaba o de hacia donde caminaba) y después aplica el plan B; si ya aprendió su ropa, además la espera sin mover la cámara y la sigue sola cuando alguien se ve claramente como ella durante un segundo y nadie más se le parece. El detector le pasa a BoT-SORT también las detecciones dudosas (desde 0.1 de confianza), así no suelta a alguien que se ve borroso mientras la cámara gira, de lado o medio tapado: con el corte en 0.4 de antes, en una prueba con la cámara quieta, un tercio de las veces que se veía a alguien ya conocido se descartaba. Una caja nueva aparece solo después de verse una vez con 0.4 o más, para que lo dudoso no salga como persona. El tracker del detector (BoT-SORT) solo mira posiciones, así que dos personas que se cruzan a veces salen con los números intercambiados: por eso el detector anota en cada caja los colores del torso, y la app aprende los de la persona seguida en los cuadros en que no se tapa con nadie. Si su número deja de verse como ella y otro sí (unos 0.2 s seguidos), se pasa a ese otro; y no acepta por cercanía a alguien de ropa claramente distinta. Los tests de `autotrack.rs` cubren cada caso sin cámara, incluida una cámara simulada con lo medido.

**Persistencia**: SQLite en `<app data dir>/paz-cams.db`. La DB se crea automáticamente al primer arranque. Puedes inspeccionarla con cualquier cliente SQLite.

**Multi-cámara**: cada cámara con el detector activo lanza su propio proceso Python independiente. Con 3 cámaras 640×360 en CPU AMD Ryzen 5 / Intel i5 moderna, esperas ~50% de CPU total. Más allá de eso, considera GPU NVIDIA (ultralytics detecta CUDA automáticamente) o un Coral USB.

## Troubleshooting

**El video no carga / "Sin señal"**:
- Verifica que la cámara responde: `ffprobe rtsp://192.168.1.100:554/1`
- Verifica que go2rtc está corriendo: abre `http://127.0.0.1:1984` en el navegador de la misma máquina (desde otra computadora no responde, a propósito)
- En la web de la cámara, asegúrate que H.264 está activo (no H.265)

**El joystick no mueve la cámara**:
- Verifica VISCA over IP habilitado en la cámara, puerto 1259 UDP
- Algunos modelos PTZOptics tienen una opción "VISCA over IP TCP" que **deshabilita** el modo UDP. Asegúrate que esté en UDP.
- Prueba un comando manual: `echo -ne '\x81\x01\x06\x04\xff' | nc -u -w1 192.168.1.100 1259` debe llevar la cámara a home.

**El detector no inicia**:
- El aviso aparece en el panel "Seguir a una persona" de la cámara, en palabras para el operador; «Ver detalle» muestra el mensaje técnico. Los que se arreglan solos (se cortó la imagen, falló la tarjeta gráfica) van en ámbar.
- Verifica que el detector y el modelo existen: `ls src-tauri/sidecar/tracker-dist/tracker src-tauri/sidecar/yolov8n.pt`. Si falta, la app dice "Falta el detector en …": corre `build.sh`.
- El primer arranque después de instalar tarda 30 s o más (macOS revisa las bibliotecas). Si siempre tarda eso, revisa que el build sea el de carpeta (`tracker-dist/`), no el viejo de un solo archivo.
- Mira los logs de la app: en dev, la consola muestra `[tracker:slug] ...` con stderr del Python.
- `operator torchvision::nms does not exist`: al ejecutable le faltan las bibliotecas nativas de torchvision. Vuelve a correr `build.sh` tal cual.
- Si dice "Falta ultralytics", el build de PyInstaller falló — repítelo.

**La cámara va a los presets pero no se mueve con el joystick ni al seguir**:
- Si a una orden de movimiento la cámara contesta `90 61 41 FF` ("no ejecutable"), tiene encendido su propio seguimiento automático (auto tracking). Nos pasó con la PTZOptics de prueba: rechazaba joystick, zoom e "Ir a inicio", pero aceptaba ir a una posición, y además se movía y hacía zoom sola. Reiniciarla no lo arregla: el ajuste se guarda. La app lo detecta y ofrece **Apagar su seguimiento** junto al aviso. También se apaga en la página web de la cámara, o por VISCA: `echo -ne '\x81\x0a\x11\x54\x03\xff' | nc -u -w1 192.168.1.100 1259`.

## Roadmap

- [x] WebRTC video con go2rtc, latencia <200 ms
- [x] Control PTZ vía VISCA UDP nativo en Rust
- [x] Detección IA con YOLOv8
- [x] Seguir a una persona con un clic (número estable por persona, soltar, plan B si se pierde)
- [x] Seguir según el zoom y el atraso del video, sin ir y venir (calibrado en la PTZOptics de prueba)
- [ ] Calibrar cada cámara: cuánto corre la imagen con cada zoom (hoy se usa lo medido en la de prueba)
- [ ] Encuadre inteligente: seguir a un grupo, tamaño de plano con zoom, zonas del escenario
- [x] Reconocer a quien se sigue por su ropa (cruces, números intercambiados y al volver tras perderla)
- [x] Atajos de teclado (mover, zoom, posiciones, inicio, soltar, cambiar de cámara)
- [x] Al aire: modo Suave, plano seguro, «Toma segura»
- [x] Fotos de las posiciones, «No contesta», «Reiniciar video»
- [x] Copia de seguridad (cámaras, posiciones y ajustes)
- [x] Historial por visitas, con borrado a los 30 días
- [ ] Más robusto: cámara fija de plano abierto para elegir
- [x] SQLite local para persistencia
- [x] CRUD de cámaras con reload en caliente de go2rtc
- [ ] Grabación local de eventos (clips MP4)
- [ ] Notificaciones de escritorio para detecciones críticas
- [ ] Reconocimiento facial (CompreFace local)
- [ ] Modo multi-monitor / wall-mode

---

© 2026 Iglesia Bautista El Calvario · Tegucigalpa, Honduras. Todos los derechos reservados. Ver [LICENSE](LICENSE).
