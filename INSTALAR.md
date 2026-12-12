<p align="center"><img src="src-tauri/icons/128x128@2x.png" width="128" alt="Iglesia Bautista El Calvario"></p>

# Instalar El Calvario Studio

El Calvario Studio es la app para manejar las cámaras PTZOptics de la iglesia: ver el video de todas, moverlas, guardar posiciones y seguir a una persona automáticamente.

Instalarla toma unos 5 minutos. No hace falta saber de computadoras: es «Siguiente, Siguiente, Instalar».

## Antes de empezar

| | Windows | Mac |
|---|---|---|
| Sistema | Windows 10 u 11, de 64 bits | macOS 14 (Sonoma) o más nuevo |
| Computadora | Cualquiera de los últimos años | Con chip Apple (M1, M2, M3 o M4). No funciona en Mac con Intel |
| Espacio libre | 2 GB | 2 GB |
| Archivo a descargar | `El-Calvario-Studio-<versión>-windows.exe` | `El-Calvario-Studio-<versión>-mac.pkg` |

La computadora tiene que estar conectada a la **misma red que las cámaras** (el mismo router o switch, por cable o wifi).

### Dónde descargarla

En la página de versiones del proyecto: **https://github.com/JoseAFlores777/paz-cams-desktop/releases/latest**. Abajo, en *Assets*, haz clic en el archivo de tu sistema.

El proyecto es privado: para ver esa página hace falta una cuenta de GitHub con acceso. Si no la tienes, pídele el instalador a quien administra la app (te lo puede pasar en una memoria USB o por Drive).

¿No sabes si tu Mac tiene chip Apple? En el menú de la manzana (arriba a la izquierda) → **Acerca de esta Mac**. Si dice **Chip Apple M…**, sirve. Si dice **Procesador Intel**, no.

---

## Windows

1. **Abre el instalador**: doble clic en `El-Calvario-Studio-<versión>-windows.exe` (queda en la carpeta *Descargas*).

2. **Si aparece «Windows protegió su PC»** (una ventana azul): haz clic en **Más información** y luego en **Ejecutar de todas formas**.
   Sale porque la app no tiene firma digital de una empresa (cuesta cientos de dólares al año). Es la app de la iglesia, no un virus.

3. **Bienvenida**: haz clic en **Siguiente**.

4. Si ya tenías una versión instalada, aparece una pantalla que lo dice. Deja la opción que viene marcada y haz clic en **Siguiente**. Tus cámaras y posiciones se conservan.

5. **Lugar de instalación**: no cambies nada. Haz clic en **Instalar**.
   No pide contraseña de administrador: se instala solo para tu usuario de Windows.

6. Espera a que termine la barra (un minuto o dos) y haz clic en **Siguiente**.

7. **Terminar**: deja marcadas **Crear acceso directo en el escritorio** y **Ejecutar El Calvario Studio**, y haz clic en **Terminar**.

8. **El firewall de Windows** puede preguntar si permites que `go2rtc` o `El Calvario Studio` se comuniquen en la red. Marca **Redes privadas** y haz clic en **Permitir acceso**. Puede preguntar una vez por cada uno.
   Si lo cancelas, el video o la búsqueda de cámaras pueden no funcionar. Para arreglarlo, mira *Problemas comunes* más abajo.

Después la abres con el ícono del escritorio o desde el menú Inicio (escribe «Calvario»).

---

## Mac

1. **Abre el instalador**: doble clic en `El-Calvario-Studio-<versión>-mac.pkg` (queda en la carpeta *Descargas*).

2. **El Mac lo va a bloquear la primera vez**, porque la app no tiene la firma de Apple (cuesta 99 dólares al año). Es la app de la iglesia, no un virus. Para permitirla:

   **En macOS 15 (Sequoia) o más nuevo**:
   1. Cierra el aviso que dice que no se abrió, con el botón que **no** es *Trasladar a la papelera*.
   2. Abre **Ajustes del Sistema** → **Privacidad y seguridad**.
   3. Baja hasta el final. Verás *«El-Calvario-Studio-….pkg» se bloqueó…*. Haz clic en **Abrir igualmente**.
   4. Pon la contraseña del Mac (o tu huella) y, en el aviso, **Abrir igualmente** otra vez.

   **En macOS 14 (Sonoma)**: haz clic derecho (o Control + clic) sobre el archivo `.pkg` → **Abrir** → en el aviso, **Abrir**.

   Esto se hace una sola vez. La app ya instalada abre sin avisos.

3. **Introducción**: lee y haz clic en **Continuar**.

4. **Selección de destino**: ya viene elegida la única opción (*Instalar para todos los usuarios de esta computadora*). Haz clic en **Continuar**.

5. **Tipo de instalación**: haz clic en **Instalar**. El Mac pide tu contraseña: es la misma con la que entras al Mac.

6. Cuando diga que la instalación se completó, haz clic en **Cerrar**. Si pregunta si quieres trasladar el instalador a la papelera, puedes decir que sí.

7. **Abre la app** desde **Aplicaciones** o **Launchpad**: *El Calvario Studio*.

8. **Red local** (macOS 15 o más nuevo): la primera vez, el Mac pregunta si permites que El Calvario Studio busque dispositivos en tu red local. Haz clic en **Permitir**. Sin ese permiso la app no ve las cámaras.
   Si dijiste que no: **Ajustes del Sistema** → **Privacidad y seguridad** → **Red local** → activa **El Calvario Studio**.

---

## Primeros pasos

1. Ve a **Cámaras** y haz clic en **Buscar en la red**. La app encuentra las PTZOptics conectadas y las agrega.
   Si alguna no aparece: **Agregar cámara**, escribe un nombre (por ejemplo *Púlpito*) y la dirección IP de la cámara (por ejemplo `192.168.0.19`), y **Guardar**.
2. Ve a **En vivo**: ahí ves el video de todas las cámaras. Haz clic en una para abrirla.
3. En la página de una cámara:
   - **Mover**: con el joystick, las flechas del teclado o los botones de zoom (**+** y **−**).
   - **Posiciones guardadas**: lleva la cámara a donde quieras y haz clic en **Guardar posición**. Después, un clic (o la tecla con su número, del 1 al 9) la lleva ahí.
   - **Plano seguro**: marca una posición con el escudo. La cámara va ahí cuando presionas **Toma segura** (en la barra de la izquierda) o si pierde de vista a quien sigue.
   - **Seguir a una persona**: haz clic en **Detectar personas**, espera a que diga *Detector listo* y toca el recuadro de la persona. Para dejar de seguir: **Soltar** o la tecla **Esc**.
     La primera vez el detector tarda unos 30 segundos en arrancar; después, unos pocos segundos.
4. El botón **?** en la página de una cámara muestra todos los atajos de teclado.
5. **Cámara fija (opcional)**: si tienes una cámara que ve todo el lugar (por NDI o RTSP), en **Cámaras → Cámara fija** puedes conectarla y después calibrar cada cámara desde su página. Así, si una cámara pierde a quien sigue, sabe adónde ir a buscarla. Sin cámara fija todo funciona igual. Los pasos están en el README, «Cámara fija».

### Pasar la configuración a otra computadora

En **Cámaras** → **Guardar copia…** guarda en un archivo las cámaras, sus posiciones (con sus fotos) y los ajustes. En la otra computadora, ya con la app instalada: **Cámaras** → **Cargar copia…**. Las contraseñas de las cámaras solo van en la copia si marcas esa casilla.

---

## Actualizar a una versión nueva

**En Windows**, la app avisa sola: cuando hay una versión nueva aparece **«Versión …»** abajo en la barra de la izquierda. Haz clic, lee qué trae y toca **«Descargar e instalar»**. No lo hagas con las cámaras al aire: el video se detiene y la app se cierra, se instala y se vuelve a abrir sola en un par de minutos. Antes guarda sola una copia de tus cámaras, posiciones y ajustes.

Si después algo no queda bien: **Cámaras** → **Actualizaciones** → **Puntos de restauración** → **«Volver a esta»** en la de antes de actualizar.

**Si tienes la 0.1.0** (en Windows), la primera vez se instala a mano encima, sin desinstalar: guarda una copia con contraseñas, cierra la app, abre el instalador nuevo y elige «No desinstalar». Si eliges desinstalar, no marques «Eliminar los datos de aplicación». Tus datos están fuera de la carpeta del programa y se conservan. Después ya se actualiza sola.

**En Mac**, descarga el instalador nuevo y sigue los mismos pasos: se instala encima de la anterior. Tus cámaras, posiciones, fotos y ajustes se conservan. Por si acaso, antes guarda una copia: **Cámaras** → **Guardar copia…**.

## Desinstalar

- **Windows**: **Configuración** → **Aplicaciones** → **Aplicaciones instaladas** → **El Calvario Studio** → **Desinstalar**. Si marcas **Eliminar los datos de aplicación**, también se borran las cámaras y las posiciones guardadas.
- **Mac**: en **Aplicaciones**, arrastra **El Calvario Studio** a la papelera. Las cámaras y posiciones quedan guardadas en `~/Library/Application Support/hn.pazopticas.cams`, por si la vuelves a instalar.

---

## Problemas comunes

**No encuentra las cámaras con «Buscar en la red».**
- Revisa que la computadora esté en la misma red que las cámaras.
- **Windows**: la red tiene que estar marcada como **privada**. **Configuración** → **Red e Internet** → tu red (Ethernet o Wi-Fi) → **Tipo de perfil de red** → **Privada**. En una red pública, el firewall bloquea la búsqueda.
- **Mac**: revisa el permiso de **Red local** (paso 8 de la instalación en Mac).
- Si aun así no aparece, agrégala a mano con su dirección IP (**Agregar cámara**).

**Se ve la cámara en la lista, pero no el video («Conectando…» o «Sin señal»).**
- Haz clic en **Reiniciar video** (arriba en *En vivo*).
- **Windows**: si cancelaste el aviso del firewall, permite la app a mano: **Seguridad de Windows** → **Firewall y protección de red** → **Permitir una aplicación a través del firewall** → **Cambiar la configuración** → marca **go2rtc** y **El Calvario Studio** en **Privada**.
- Cierra la app y vuelve a abrirla.

**La cámara no se mueve.**
- Si la app muestra **Apagar su seguimiento**, haz clic ahí: la cámara tenía encendido su propio seguimiento automático y no obedecía.
- Si dice **No contesta**, revisa que la cámara esté encendida y conectada a la red.

**El detector tarda mucho o dice que no pudo arrancar.**
- La primera vez tarda unos 30 segundos. Espera y vuelve a intentar.
- En Windows el detector usa el procesador: en una computadora lenta, sigue a las personas con menos fluidez. Cierra otros programas pesados.

**En Mac dice que la app «está dañada» o que «no se puede abrir».**
- Instálala con el archivo `.pkg` (no copiando la app desde otra computadora) y sigue el paso 2 de la instalación en Mac.

Si nada de esto funciona, anota qué dice la pantalla (o toma una foto) y pásaselo a quien administra la app.

---

© 2026 Iglesia Bautista El Calvario · Tegucigalpa, Honduras. Todos los derechos reservados. Ver [LICENSE](LICENSE).
