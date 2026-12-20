//! Seguir con un clic: el operador elige una persona en el video y la cámara
//! la mantiene encuadrada.
//!
//! El detector (tracker.py) le da a cada persona un número que se conserva
//! entre cuadros. Aquí se decide qué hacer con la cámara:
//!
//! - Seguir el número elegido, con zona muerta e histéresis para que la
//!   cámara no tiemble mientras la persona se mueve poco.
//! - Si el número desaparece (alguien se cruzó, se agachó), esperar unos
//!   segundos y aceptar un número nuevo que aparezca donde se le vio por
//!   última vez. Si desapareció saliendo por un costado del cuadro, girar
//!   hacia ese lado para volver a encontrarla.
//! - Si no vuelve, ir al preset de respaldo (el plano general) y soltar.
//!
//! El video llega ~0.4 s tarde: cuando el detector ve a la persona centrada,
//! la cámara ya siguió girando. Una misma velocidad VISCA corre la imagen
//! seis veces más con el zoom cerrado que abierto. Y la cámara tarda casi
//! medio segundo en tomar velocidad. Sin tener eso en cuenta, con
//! zoom la cámara se pasaba, volvía, se volvía a pasar y perdía a la persona.
//! Por eso la velocidad se decide en "anchos de cuadro por segundo" según el
//! zoom (que se le pregunta a la cámara), se descuenta lo que la cámara ya se
//! movió desde que se tomó el cuadro (con lo que tarda en acelerar), y
//! después de parar se espera a que el video la muestre quieta antes de
//! volver a arrancar.
//!
//! La lógica de `Follow` es pura (sin red ni reloj real) para poder probarla.
//! `AutoTracker` la conecta con los mensajes del tracker y con VISCA.

use crate::db::Camera;
use crate::group::{Group, GroupZoom, ZoomOrder, GROUP_ID};
use crate::overview::{self, Calibration, Link, OVERVIEW_SLUG};
use crate::tracker::{TrackObject, TrackerMessage};
use crate::visca::{
    pan_tilt, pan_tilt_absolute, pan_tilt_inquiry, pan_tilt_stop, parse_pan_tilt_position,
    focus_snap, parse_zoom_position, preset_speed, recall_preset, zoom_inquiry, zoom_stop, zoom_tele_speed,
    zoom_wide_speed, PtzDirection, PRESET_SPEED_GENTLE, ZOOM_SPEED_GENTLE,
};
use crate::visca_client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;

/// El cuadro guía de fábrica: el punto de mira puede alejarse del centro
/// hasta 0.12 del ancho y 0.25 del alto (el centro es 0 y el borde 0.5)
/// antes de mover la cámara. En vertical se tolera más: inclinar la cámara
/// se nota mucho en pantalla.
const DEAD_X: f32 = 0.12;
const DEAD_Y: f32 = 0.25;
/// Al moverse, la cámara sigue hasta dejar el punto de mira a esta
/// distancia del centro del cuadro guía (o a la mitad del cuadro, si es más
/// chico).
const STOP_X: f32 = 0.06;
const STOP_Y: f32 = 0.125;
/// El cuadro guía más chico que se acepta: con uno menor la cámara no
/// pararía nunca.
const GUIDE_MIN: f32 = 0.1;
/// Velocidades VISCA máximas (la cámara acepta 1-24 en pan y 1-20 en tilt).
/// Pasado ~16 casi no gira más rápido, y frena mucho más tarde.
const MAX_SPEED_PAN: u8 = 18;
const MAX_SPEED_TILT: u8 = 14;
/// En las personas se apunta a la altura del pecho, no al centro de la caja:
/// así la cabeza no queda cortada cuando la caja llega hasta los pies.
const PERSON_AIM_Y: f32 = 0.3;
/// Encuadre de la cabeza (José, 2026-12-07: con la persona cerca, el pecho
/// quedaba dentro del cuadro guía y la cabeza fuera del cuadro). Lo de
/// arriba de la caja de una persona no se deja más arriba de `HEAD_LINE`
/// (fracción del cuadro, desde arriba): eso manda sobre el pecho y sobre el
/// cuadro guía. Si queda más de `HEAD_SLACK` por encima, la cámara sube
/// hasta dejarla a `HEAD_STOP` de la línea; y por el pecho nunca baja tanto
/// como para pasarla por encima.
const HEAD_LINE: f32 = 0.08;
const HEAD_SLACK: f32 = 0.05;
const HEAD_STOP: f32 = 0.01;
/// Una caja que llega a esto del borde de arriba está cortada: el detector
/// solo encierra lo que se ve, así que la cabeza está fuera y no se sabe
/// cuánto. Se cuenta como si estuviera `HEAD_UNSEEN` por encima del borde
/// (un tercio del cuadro: sube rápido y para cuando la ve; contando 0.1, en
/// simulación tardaba hasta 2.8 s en mostrarla en vez de 1.6), y sin lo que
/// camina (con la caja cortada, mientras la cámara sube parece que ella
/// sube).
const TOP_EDGE: f32 = 0.01;
const HEAD_UNSEEN: f32 = 0.3;
/// Mínimo entre dos órdenes de movimiento distintas (no saturar la cámara).
const MIN_INTERVAL: Duration = Duration::from_millis(120);
/// Se repite la misma orden cada tanto por si se perdió un paquete UDP.
const RESEND_EVERY: Duration = Duration::from_secs(1);
/// Sin ver a la persona este tiempo, la cámara se detiene.
const STOP_AFTER: Duration = Duration::from_millis(300);
/// Si se dejó de ver en medio del cuadro mientras la cámara la acompañaba
/// caminando (ver `Follow::walking`), la cámara sigue igual hasta esto en vez
/// de parar a los `STOP_AFTER`: con la cámara girando rápido el video se
/// borronea y el detector la pierde unos cuadros. Antes paraba, y al volver a
/// verla arrancaba de golpe para alcanzarla (José, 2026-12-12: "cuando la
/// gente se mueve rápido se pierde el foco" y "el movimiento es brusco").
const COAST_FOR: Duration = Duration::from_millis(800);
/// Sin verla este tiempo, se da por perdida.
const LOST_AFTER: Duration = Duration::from_secs(4);
/// Lo que se puede elegir en la interfaz para `LOST_AFTER` (José,
/// 2026-12-13: "un selector ... cuántos segundos deben de pasar antes de que
/// vaya al plano seguro").
pub const LOST_AFTER_RANGE: (u64, u64) = (1, 60);
/// Si dejó de verse justo al lado de otra persona (alguien estuvo cerca de
/// ella hasta `HIDDEN_BESIDE` antes de perderla) y donde estaba sigue
/// habiendo una caja, lo más probable es que siga ahí, tapada o junto con la
/// otra en una sola caja: José, 2026-12-13, "el pastor ... paró a un hermano
/// y los dos estaban en el foco ... perdió al pastor teniéndolo enfrente y
/// se fue al plano seguro". Mientras eso pase (visto hace menos de
/// `HIDDEN_RECENT`), no se la da por perdida hasta `HIDDEN_MAX` (o lo
/// elegido, si es más): la cámara se queda quieta, sin seguir a la otra.
const HIDDEN_BESIDE: Duration = Duration::from_millis(500);
const HIDDEN_RECENT: Duration = Duration::from_secs(1);
const HIDDEN_MAX: Duration = Duration::from_secs(30);
/// Si dejó de verse tocando un costado del cuadro (a menos de esto del
/// borde), o yendo hacia él tan rápido que lo tocaría en `EXIT_AHEAD`, salió
/// por ahí: en vez de detenerse, la cámara sigue girando hacia ese lado para
/// volver a meterla...
const EXIT_EDGE: f32 = 0.04;
const EXIT_AHEAD: Duration = Duration::from_millis(200);
/// ...sin frenar, y al menos a lo que caminaba más esto (anchos de cuadro
/// por segundo)...
const SEARCH_SPEED: f32 = 0.6;
/// ...hasta que, si siguió caminando como iba, ya habría quedado esto más
/// allá del centro del cuadro guía. Si no, cuando el detector la viera volver
/// (0.4 s tarde) la cámara ya la habría dejado atrás, del otro lado; y si
/// solo la taparon junto al borde, giraría hasta perderla. Y a lo sumo
/// `SEARCH_FOR` desde que dejó de verse: si no aparece, se detiene y la
/// espera hasta `LOST_AFTER`, como cuando alguien la tapa.
const SEARCH_PAST: f32 = 0.25;
const SEARCH_FOR: Duration = Duration::from_secs(2);
/// Para aceptar un número nuevo como la misma persona: tan cerca de donde se
/// le vio por última vez (distancia entre centros, en fracción del cuadro)...
const REACQUIRE_DISTANCE: f32 = 0.25;
/// ...y de tamaño parecido (alto de la caja, nueva / anterior). La distancia
/// se mide también desde donde estaría si siguió caminando (hasta
/// `REACQUIRE_AHEAD` de camino).
const REACQUIRE_SIZE_RATIO: (f32, f32) = (0.5, 2.0);
/// Lo mismo, si la cabeza sigue donde estaba (ver `SAME_HEAD`): detrás del
/// púlpito se le ve del pecho para arriba, menos de la mitad.
const REACQUIRE_CUT_RATIO: (f32, f32) = (0.3, 3.3);
/// La cabeza está donde estaba si el borde de arriba de la caja se corrió a
/// lo más esta fracción del alto de la caja más alta.
const SAME_HEAD: f32 = 0.12;
const REACQUIRE_AHEAD: Duration = Duration::from_millis(1500);
/// Ropa ("look": histograma de colores; el parecido va de 0 a 1). Desde
/// `LOOK_SAME` se ve como la persona seguida; por debajo de `LOOK_DIFFERENT`,
/// claramente no. Entre medio (dos trajes oscuros) la ropa no decide nada.
pub(crate) const LOOK_SAME: f32 = 0.7;
pub(crate) const LOOK_DIFFERENT: f32 = 0.5;
/// Cuadros en que tiene que verse sola antes de confiar en su ropa.
const LOOK_MIN_SAMPLES: u32 = 10;
/// Cuánto de cada cuadro nuevo entra en lo aprendido de su ropa.
const LOOK_LEARN: f32 = 0.1;
/// Cuadros seguidos que otro número tiene que verse como ella para pasarse
/// a ese número (~0.2 s).
const LOOK_CONFIRM: u32 = 6;
/// Por la ropa se acepta otro número hasta esta distancia de donde estaba
/// (más que `REACQUIRE_DISTANCE`: puede reaparecer al otro lado de quien la
/// tapó), no en cualquier parte del cuadro.
const LOOK_DISTANCE: f32 = 0.5;
/// Si se pierde y ya se conocía su ropa, el seguimiento no termina: la
/// cámara va al plano seguro (o se queda quieta) y la espera. Se la vuelve
/// a seguir sola cuando alguien con la caja al menos de este alto (fracción
/// del cuadro; más chica, el torso son pocos píxeles y su color no dice
/// nada)...
const WAIT_MIN_HEIGHT: f32 = 0.12;
/// ...se ve como ella (`LOOK_SAME`, con su ropa promediada en los cuadros en
/// que no se tapa con nadie) desde hace al menos `REATTACH_AFTER` y en
/// `REATTACH_MIN_FRAMES` cuadros, y nadie más se le parece (todos por
/// debajo de `LOOK_DIFFERENT`): con dos trajes oscuros es mejor no seguir a
/// nadie que seguir a otra persona al aire. Nunca alguien que se vio junto
/// a ella.
const REATTACH_AFTER: Duration = Duration::from_secs(1);
const REATTACH_MIN_FRAMES: u32 = 6;
/// Mientras se la espera, lo promediado de alguien que lleva esto sin verse
/// se olvida.
const WAIT_FORGET: Duration = Duration::from_secs(2);
/// Su ropa no se ve igual de frente que de espaldas (un saco abierto con
/// camisa blanca, y por detrás todo oscuro): José, 2026-12-12, "a veces
/// cuando se da vuelta pierde de la nada el foco y después no la reconoce".
/// Con una sola ropa aprendida, de espaldas ya no se parecía: no se aceptaba
/// su número nuevo ni se la reconocía al volver. Por eso se guardan hasta
/// `MAX_VIEWS` vistas. Una vista nueva (que no se parece a ninguna) se
/// aprende solo con `NEW_VIEW_FRAMES` cuadros sin cortes con su mismo número,
/// sin nadie cerca desde hace `CROSS_MEMORY` y sin que otro se vea como ella:
/// así no se aprende la ropa de otra persona si les cambiaron los números.
/// Mientras se aprende, desde `NEW_VIEW_HINT` cuadros ya cuenta para
/// reconocerla (si se da vuelta y el detector le cambia el número a la vez).
const MAX_VIEWS: usize = 4;
const NEW_VIEW_FRAMES: u32 = 15;
const NEW_VIEW_HINT: u32 = 3;
/// Una vista a medio aprender que lleva esto sin cuadros se descarta.
const NEW_VIEW_FORGET: Duration = Duration::from_secs(1);
/// Cuánto se recuerda que alguien estuvo cerca de ella. BoT-SORT solo les
/// cambia los números a dos que se acercan: sin eso no se pasa a otro número
/// por la ropa estando ella a la vista (antes bastaba que ella dejara de
/// parecerse, y al darse vuelta podía pasarse a otra persona vestida como
/// ella de frente).
const CROSS_MEMORY: Duration = Duration::from_secs(3);
/// Otro número cuya caja coincide con la de ella al menos esto (área común
/// sobre área total) es la misma persona detectada dos veces (pasa con el
/// video borroso): no se anota entre los que estaban junto a ella, que ya
/// nunca se aceptarían como ella.
const DUPLICATE_IOU: f32 = 0.5;
/// Tampoco una caja que comparte con la de ella al menos esto del área de la
/// más chica y tiene la cabeza a la misma altura (ver `SAME_HEAD`): junto al
/// púlpito el detector a veces la encierra entera y además del pecho para
/// arriba, con números distintos. Como esas dos cajas coinciden menos que
/// `DUPLICATE_IOU`, el número nuevo quedaba entre los que nunca son ella, y
/// al quedar solo ese, la app la buscaba y la esperaba teniéndola enfrente
/// (José, 2026-12-20, video IMG_2869: «cuando se sale del púlpito se pierde
/// y no lo encuentra»).
const SAME_BODY_SHARE: f32 = 0.6;
/// Dos cajas se tapan si comparten más que esto del área de la más chica:
/// mientras se cruzan, la ropa de una se mezcla con la de la otra.
const OVERLAP: f32 = 0.15;
/// Zoom inteligente (José, 2026-12-12: "cuando no encuentra a la persona,
/// que se coloque en su espacio seguro y alargue un poco el zoom para
/// encontrar de nuevo a la persona"). Esperándola, cuando el zoom deja de
/// cambiar (`ZOOM_STILL`: la cámara terminó de llegar al plano seguro) y
/// pasado `ZOOM_OPEN_AFTER`, abre el zoom despacio hasta ver `ZOOM_OPEN`
/// veces más ancho, si no está ya casi todo abierto (`ZOOM_OPEN_MIN`)...
const ZOOM_OPEN: f32 = 1.5;
const ZOOM_OPEN_AFTER: Duration = Duration::from_millis(1500);
const ZOOM_STILL: Duration = Duration::from_secs(1);
const ZOOM_OPEN_MIN: u16 = 0x0400;
/// ...y al reconocerla, con ella ya dentro del cuadro guía y la cámara
/// quieta, lo cierra despacio hasta el zoom con que se la seguía, sin que su
/// caja pase de `ZOOM_MAX_HEIGHT` del alto del cuadro. Si sale del cuadro
/// guía mientras tanto, para el zoom y sigue cuando vuelva a estar dentro.
const ZOOM_MAX_HEIGHT: f32 = 0.8;
/// Diferencias de zoom menores que esto no se corrigen.
const ZOOM_CLOSE_ENOUGH: u16 = 0x0100;
/// Un movimiento de zoom que no llega en esto (la cámara no contesta el
/// zoom, o no se mueve) se detiene igual.
const ZOOM_GIVE_UP: Duration = Duration::from_secs(8);
/// Si el detector deja de mandar cuadros (stream caído), se actúa como si la
/// persona hubiera desaparecido, para que la cámara no siga girando a ciegas.
const STALE_FRAMES: Duration = Duration::from_millis(400);

// Calibración medida en la PTZOptics de prueba el 2026-12-06 (órdenes
// continuas por VISCA, video del stream /2 que lee el detector).

/// Unidades de posición por segundo que gira la cámara con cada velocidad.
/// Igual en pan y en tilt.
const SPEED_TABLE: [(u8, f32); 9] = [
    (1, 27.5),
    (2, 47.0),
    (3, 69.0),
    (5, 139.0),
    (8, 330.0),
    (11, 583.0),
    (14, 807.0),
    (18, 1000.0),
    (24, 1050.0),
];
/// Cuántos anchos de cuadro se corre la imagen por cada unidad de pan, según
/// la posición del zoom. 0x4000 es extrapolado (con todo el zoom la imagen no
/// tenía detalle suficiente para medirla).
const ZOOM_IMAGE_PER_UNIT: [(u16, f32); 6] = [
    (0x0000, 0.00110),
    (0x0800, 0.00148),
    (0x1072, 0.00172),
    (0x2000, 0.00305),
    (0x3000, 0.00638),
    (0x4000, 0.0135),
];
/// En tilt la imagen se corre 1.62 altos de cuadro por cada ancho de pan.
const TILT_IMAGE_RATIO: f32 = 1.62;
/// Se calcula como si la imagen se moviera un 40% más de lo medido. Si una
/// cámara mueve menos, solo centra un poco más lento; si mueve más (otro
/// modelo, otro lente), hasta ~1.4 veces lo medido sigue sin ir y venir. En
/// simulación, del lado contrario el margen no alcanzaba.
const CALIBRATION_MARGIN: f32 = 1.4;
/// Mientras no se sepa el zoom (la cámara no contestó), se supone uno medio.
const FALLBACK_ZOOM: u16 = 0x2000;
/// Lo viejo que es un cuadro cuando llega aquí: ~0.33 s de video más la
/// detección.
const FRAME_AGE: Duration = Duration::from_millis(400);
/// Lo que tarda en notarse una orden de movimiento, y una de parar.
const MOVE_DELAY: Duration = Duration::from_millis(150);
const STOP_DELAY: Duration = Duration::from_millis(100);
/// La cámara no arranca a la velocidad pedida: acelera ~2000 unidades por
/// segundo cada segundo (a la velocidad 14 llega en ~0.4 s, y una orden de
/// 0.3 s apenas la mueve una octava parte de lo que diría la tabla). Frenar
/// sí es casi inmediato. Medido en pan el 2026-12-07; se supone igual en tilt.
const ACCEL: f32 = 2000.0;
/// Velocidad de la imagen (anchos de cuadro por segundo) por cada ancho de
/// distancia al centro...
const GAIN: f32 = 1.5;
/// ...más un empujón cuando la persona ya está lejos del centro, para no
/// perderla si camina con el zoom cerrado.
const BOOST: f32 = 5.0;
const BOOST_FROM: f32 = 0.15;
const MAX_IMAGE_SPEED: f32 = 2.8;
/// Acompañando a quien camina, no se pasa a la velocidad VISCA vecina hasta
/// que lo pedido quede a esta fracción del camino hacia ella (con 0.5 se
/// cambiaba apenas la otra quedaba más cerca). José, 2026-12-12: "el
/// movimiento es brusco". Caminando a paso parejo, lo pedido cae entre dos
/// velocidades y la cámara alternaba 4 y 5 (o 2 y 3) cada 130 ms: unos 30
/// cambios en 6 s, cada uno un tirón en el video. En simulación, de 0.95 a
/// 1.2 da lo mismo; con 0.85, una cámara que corre la imagen la mitad de lo
/// medido tardaba más en dejarla al centro. Acercándose al centro o
/// alcanzándola no se aplica: ahí hace falta la justa.
const SPEED_HOLD: f32 = 0.95;
/// Después de parar un eje, no arrancarlo de nuevo hasta que el video muestre
/// la cámara quieta, salvo que la persona ya esté lejos.
const SETTLE: Duration = Duration::from_millis(600);
const SETTLE_UNLESS_BEYOND: f32 = 0.3;
/// Cuando se mueve, deja el punto justo al centro del cuadro guía: a menos
/// de esto (fracción del cuadro). Al parar suele quedarse corta (por el
/// margen de calibración) o pasarse (si la persona se detuvo de golpe):
/// quieta y con el video al día, lo acerca despacio, hacia el lado que haga
/// falta, hasta `MAX_NUDGES` veces. En vertical se tolera más: la caja
/// tiembla más en alto que en ancho.
const CENTERED_X: f32 = 0.02;
const CENTERED_Y: f32 = 0.04;
const MAX_NUDGES: u8 = 4;
/// Para eso no se mira un solo cuadro (la caja tiembla ~0.01) sino el
/// promedio de los de los últimos 0.3 s con el eje ya quieto, al menos 4.
/// Quieto: tomados `STILL_AFTER` después de parar (lo que tarda en frenar,
/// y margen por si el video llega más tarde de lo calculado: con 0.2 s más
/// de atraso, si no, tomaba por quieta la imagen todavía corriéndose).
const CENTER_AVERAGE: Duration = Duration::from_millis(300);
/// Que quede siempre al centro (José, 2026-12-20: «se siente muy esquineado
/// el objetivo y no queda en el centro siempre»). Antes, ya centrada, se la
/// dejaba moverse dentro de todo el cuadro guía sin volver a centrarla: con
/// el de fábrica, hasta 0.12 del ancho y 0.25 del alto. Ahora, si quieta
/// (sin caminar) se queda más lejos que esto del centro durante
/// `RECENTER_AFTER`, la cámara la vuelve a centrar despacio, con los mismos
/// acercamientos de después de moverse. Lo bastante lejos para que un
/// ademán o un paso al costado no muevan la cámara cada rato.
const RECENTER_X: f32 = 0.04;
const RECENTER_Y: f32 = 0.07;
const RECENTER_AFTER: Duration = Duration::from_millis(1500);
const CENTER_MIN_FRAMES: usize = 4;
const STILL_AFTER: Duration = Duration::from_millis(300);
const NUDGE_MARGIN: f32 = 1.2;
/// La velocidad de la persona se estima con los cuadros de los últimos
/// 0.6 s: con menos de 6 cuadros o 0.3 s, no se estima. Y también con los
/// del último cuarto de segundo: si ahí va más lento (se está deteniendo),
/// vale esa, para no seguir de largo cuando se para.
const VELOCITY_WINDOW: Duration = Duration::from_millis(600);
const VELOCITY_MIN_SAMPLES: usize = 6;
const VELOCITY_MIN_SPAN: f32 = 0.3;
const VELOCITY_RECENT: f32 = 0.25;
/// Para acompañar a quien camina no sirve tomar siempre la más lenta: en
/// tan pocos cuadros la caja ya tiembla ~0.05, y a quien caminaba despacio
/// la daba por quieta uno de cada cinco cuadros. Ahí se mira el final de
/// 0.35 s (tiembla ~0.03), y solo vale si es más lento por más de
/// `RECENT_NOISE`.
const STOPPING_RECENT: f32 = 0.35;
const RECENT_NOISE: f32 = 0.1;
/// Lo que se le resta a la velocidad estimada, para que el temblor de la
/// caja no mueva la cámara.
const VELOCITY_DEADBAND: f32 = 0.04;
/// Para acompañar a quien camina sin parar y arrancar se mira el último
/// segundo, que tiembla menos que 0.6 s: al arrancar un eje, para saber si
/// camina hacia ese lado (si abarca al menos medio segundo)...
const PACE_WINDOW: Duration = Duration::from_millis(1000);
const PACE_MIN_SPAN: f32 = 0.5;
/// ...y lo que giró la cámara se cuenta como si corriera la imagen solo la
/// mitad de lo medido: con el margen de calibración, mientras la cámara
/// gira, quien está quieta parece caminar hacia ese lado, y la cámara la
/// seguiría "acompañando" de largo. Así, ni con una cámara que corre la
/// imagen la mitad de lo medido.
const PACE_TURN_SHARE: f32 = 0.5;
/// Si arrancó porque caminaba hacia ese lado (a esto o más), la cámara la
/// sigue acompañando, a su paso en el último segundo, mientras camine hacia
/// ese lado al menos a esto (anchos de cuadro por segundo): aunque ya esté
/// centrada, en vez de parar y arrancar. Antes pedía 0.08 con la velocidad
/// de 0.6 s menos el temblor, y a quien caminaba a menos de 0.2 (paso
/// normal con poco zoom) la seguía a saltos.
const PACE_MIN: f32 = 0.02;
/// Lo mandado que se recuerda, para descontar lo que la cámara se movió.
const HISTORY_KEEP: Duration = Duration::from_secs(2);
/// Cada cuánto se le pregunta el zoom a la cámara mientras se sigue (el
/// operador puede cambiarlo), más seguido mientras el seguimiento mueve el
/// zoom (para pararlo cerca de donde iba), y cuánto se espera la respuesta.
const ZOOM_POLL_EVERY: Duration = Duration::from_millis(500);
const ZOOM_POLL_ZOOMING: Duration = Duration::from_millis(200);
const ZOOM_REPLY_TIMEOUT: Duration = Duration::from_millis(300);

// La cámara fija (ver `overview.rs`). Nada de esto actúa sin ella o sin
// calibrar la PTZ.

/// Para reconocerla en la vista general, ella tiene que estar a menos de
/// esto del centro del cuadro guía (el punto de mira, en fracciones del
/// cuadro): la calibración dice dónde queda centrada.
const CENTERED_LINK: (f32, f32) = (0.08, 0.12);
/// Cada cuánto se le pregunta a la PTZ su posición, y cuánto vale la
/// respuesta.
const POSITION_POLL_EVERY: Duration = Duration::from_millis(300);
const POSITION_REPLY_TIMEOUT: Duration = Duration::from_millis(300);
const POSITION_FRESH: Duration = Duration::from_millis(700);
/// La respuesta de la posición tiene que ser de por lo menos esto después
/// de que la cámara paró (tarda en frenar y en contestar).
const POSITION_AFTER_STOP: Duration = Duration::from_millis(300);
/// Lo de la vista general vale si es de hace menos de esto.
const OVERVIEW_FRESH: Duration = Duration::from_millis(700);
/// Si la PTZ deja de verla, se va adonde la ve la cámara fija cuando,
/// según la calibración, ella quedó fuera del cuadro (a más de
/// `GUIDE_OUT_OF_FRAME` del centro) y ya pasó `GUIDE_AFTER`; si según la
/// calibración está en el cuadro (y el detector no la ve: tapada, borrosa),
/// después de `GUIDE_BLIND_AFTER`. Antes, el seguimiento la busca solo, como
/// siempre: casi siempre la encuentra enseguida.
const GUIDE_OUT_OF_FRAME: f32 = 0.45;
const GUIDE_AFTER: Duration = Duration::from_millis(800);
const GUIDE_BLIND_AFTER: Duration = Duration::from_secs(2);
/// Mientras va, si ella camina, se le manda la posición nueva como mucho
/// cada `GUIDE_RESEND` y si cambió más de `GUIDE_MOVED` del cuadro.
const GUIDE_RESEND: Duration = Duration::from_millis(600);
const GUIDE_MOVED: f32 = 0.1;
/// Velocidad para ir a la posición (pan, tilt): rápido pero no de golpe,
/// la cámara quizá está al aire.
const GUIDE_SPEED: (u8, u8) = (12, 10);
/// Llegó si la posición quedó a menos de esto (unidades) de la pedida, o si
/// dejó de cambiar; sin respuestas de posición, se supone que llegó a los
/// `GUIDE_ASSUME_ARRIVED`.
const ARRIVED_UNITS: i32 = 16;
const GUIDE_ASSUME_ARRIVED: Duration = Duration::from_secs(3);
/// Al tocar a alguien en la vista general: si al llegar no se ve a nadie al
/// centro en este tiempo, se deja.
const AIM_GIVE_UP: Duration = Duration::from_secs(8);

#[derive(Debug, Clone, Copy, PartialEq)]
struct BBox {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl BBox {
    fn of(o: &TrackObject) -> Self {
        Self { x: o.x, y: o.y, w: o.w, h: o.h }
    }
    fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Motion {
    pub direction: PtzDirection,
    pub pan_speed: u8,
    pub tilt_speed: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Move(Motion),
    Stop,
    RecallPreset(u8),
    /// Abrir el zoom despacio (`true`) o cerrarlo.
    ZoomWide(bool),
    ZoomStop,
}

/// Un movimiento de zoom del seguimiento en curso.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ZoomGoal {
    target: u16,
    wide: bool,
    since: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Following,
    Searching,
    /// Se perdió: la cámara no se mueve hasta reconocerla por la ropa.
    Waiting,
}

/// Qué cambió en un paso, para avisarle a la interfaz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// La persona se sigue ahora con otro número: volvió a verse con uno
    /// nuevo, o al cruzarse con alguien el detector les cambió los números.
    Reacquired { new_id: u32 },
    Searching,
    Found,
    /// No volvió: la cámara fue al plano seguro (o se quedó quieta) y la
    /// espera para reconocerla por la ropa.
    Waiting,
    /// Mientras se la esperaba, volvió a verse (con este número): se la
    /// sigue de nuevo.
    Reattached { new_id: u32 },
    /// No volvió y no se conocía su ropa: se terminó el seguimiento.
    Lost,
}

#[derive(Debug, Default, PartialEq)]
pub struct Step {
    pub commands: Vec<Command>,
    pub change: Option<Change>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    Nothing,
    Moving(Motion),
    Stopped,
}

/// Cuánto más ancha que de costumbre (para su alto) tiene que verse la caja
/// para suponer que estiró un brazo.
const ARM_WIDER: f32 = 1.3;
/// Qué parte de cada cuadro sin brazo estirado entra en su ancho de
/// costumbre.
const BODY_LEARN: f32 = 0.1;

/// La silueta de la persona sin los brazos. José, 2026-12-13: "aún miro que
/// es brusco el movimiento de seguimiento". Quien predica hace ademanes: al
/// estirar un brazo la caja del detector crece de ese lado y su centro se
/// corre, aunque la persona no se movió. En simulación, quieto y con
/// ademanes cada 3 s, la cámara arrancaba y paraba 12 a 16 veces en 18 s.
/// Se aprende su ancho de costumbre en proporción a su alto (así no cambia
/// con el zoom ni si se acerca), y si la caja se ve bastante más ancha se
/// apunta desde el borde que no se movió.
#[derive(Debug, Default, Clone, Copy)]
struct Body {
    /// Ancho entre alto de costumbre (en el cuadro), si ya se vio.
    aspect: Option<f32>,
    /// Si ahora tiene un brazo estirado: hacia la derecha o no.
    arm: Option<bool>,
}

impl Body {
    fn update(&mut self, before: BBox, now: BBox) {
        if now.h <= 0.0 {
            return;
        }
        let ratio = now.w / now.h;
        let usual = *self.aspect.get_or_insert(ratio);
        if ratio <= usual * ARM_WIDER {
            self.arm = None;
            self.aspect = Some(usual + (ratio - usual) * BODY_LEARN);
            return;
        }
        // Al ensancharse, el brazo está del lado del borde que más se corrió.
        if self.arm.is_none() {
            let left = (now.x - before.x).abs();
            let right = (now.x + now.w - before.x - before.w).abs();
            self.arm = Some(right > left);
        }
    }

    /// Dónde está en x: el centro de la caja, o el de su silueta medida desde
    /// el borde sin brazo.
    fn center_x(&self, b: BBox) -> f32 {
        match (self.arm, self.aspect) {
            (Some(right), Some(aspect)) => {
                let half = (aspect * b.h).min(b.w) / 2.0;
                if right { b.x + half } else { b.x + b.w - half }
            }
            _ => b.x + b.w / 2.0,
        }
    }
}

/// Seguimiento de una persona en una cámara.
#[derive(Debug)]
pub struct Follow {
    target_id: u32,
    label: String,
    last_box: BBox,
    last_seen: Instant,
    /// Números vistos al mismo tiempo que la persona: son otras personas y
    /// nunca se aceptan como ella al recuperarla. BoT-SORT no reutiliza
    /// números, así que el conjunto no se equivoca con el tiempo.
    others: HashSet<u32>,
    phase: Phase,
    sent: Sent,
    last_sent_at: Option<Instant>,
    lost_preset: Option<u8>,
    /// Cuánto sin verla antes de ir al plano seguro (ver `LOST_AFTER`).
    lost_after: Duration,
    /// La última vez que se vio una caja donde dejó de verse junto a otra
    /// persona (ver `HIDDEN_MAX`).
    hidden_at: Option<Instant>,
    /// Posición del zoom según la cámara, si contestó.
    zoom: Option<u16>,
    /// Qué velocidad le quedó a la cámara desde cada instante, según lo
    /// mandado (en orden).
    history: Vec<Effective>,
    /// Cuándo se detuvo cada eje (pan, tilt) por última vez.
    axis_stopped_at: [Option<Instant>; 2],
    /// Cada eje (pan, tilt) que se movió y todavía no deja el punto justo al
    /// centro del cuadro guía.
    centering: [Option<Centering>; 2],
    /// Cada eje (pan, tilt) que arrancó porque la persona caminaba hacia ese
    /// lado: la acompaña, aunque llegue al centro, hasta que la orden diga
    /// parar (se atrasó del centro o se detuvo). Mientras la alcanza, la
    /// cámara va más rápido que ella, y con lo girado contado a medias
    /// (`PACE_TURN_SHARE`) parecía que ya no caminaba: paraba y arrancaba.
    /// Si arrancó para alcanzarla, al centro para aunque se la vea caminar:
    /// con el video más atrasado de lo calculado, lo que la cámara acelera
    /// parece que camina, y con mucho zoom iba y venía.
    walking: [bool; 2],
    /// Desde cuándo cada eje, ya centrado y quieto, ve el punto de mira
    /// lejos del centro (ver `RECENTER_X`).
    drift_since: [Option<Instant>; 2],
    /// Dónde quedó el punto (promedio quieto) cuando un eje terminó de
    /// centrar sin lograrlo (se acabaron los acercamientos: una cámara que
    /// corre la imagen menos de lo medido, o la cabeza que no deja bajar
    /// más). No se vuelve a centrar desde ahí hasta que la persona se mueva:
    /// si no, la cámara se arrastraría a cada rato sin llegar nunca.
    gave_up_at: [Option<f32>; 2],
    /// El último promedio quieto de cada eje (`rest_error`), para
    /// `gave_up_at` cuando al rendirse todavía no hay uno nuevo.
    last_rest: [Option<f32>; 2],
    /// Los últimos cuadros de la persona: (cuándo se tomó, dónde estaba el
    /// punto de mira en x, en y), para estimar hacia dónde camina.
    samples: Vec<(Instant, f32, f32)>,
    /// Su silueta sin brazos estirados, para que un ademán no mueva la
    /// cámara (ver `Body`).
    body: Body,
    /// La velocidad que llevaba antes de dejar de verse: vale mientras no
    /// haya cuadros nuevos suficientes para estimarla (si no, al volver a
    /// verla la cámara la creería quieta y se detendría).
    velocity_before: Option<(f32, f32)>,
    /// Lo mismo para acompañarla (ver `pace`): sin eso, al volver a verla
    /// tras unos cuadros sin verla, la cámara la creía quieta y paraba.
    pace_before: Option<((f32, f32), (f32, f32))>,
    /// Si se la está buscando hacia donde salió del cuadro.
    search: Search,
    guide: Guide,
    /// Su ropa, aprendida en los cuadros en que no se tapaba con nadie.
    look: Appearance,
    /// Cuándo se vio por última vez cerca de ella cada otro número (ver
    /// `CROSS_MEMORY`).
    near: HashMap<u32, Instant>,
    /// Desde cuándo se la sigue con el número de ahora sin cortes.
    id_since: Instant,
    /// La ropa de los demás números la última vez que se vieron solos (y no
    /// se veían como ella).
    others_look: HashMap<u32, Vec<f32>>,
    /// Otro número que se ve como ella, y en cuántos cuadros seguidos.
    switch_to: Option<(u32, u32)>,
    /// Cuándo se anotó en el log cuánto se parece cada uno a ella.
    look_logged_at: Option<Instant>,
    /// Mientras se la espera, cada número que se ve sin taparse con nadie.
    waiting: HashMap<u32, Seen>,
    /// Desde cuándo se la espera.
    waiting_since: Option<Instant>,
    /// Cuándo cambió el zoom por última vez (según lo que contesta la
    /// cámara).
    zoom_changed_at: Option<Instant>,
    /// El zoom con que se la seguía cuando se perdió: para volver a él al
    /// reconocerla (ver `ZOOM_OPEN`).
    zoom_before: Option<u16>,
    /// Si ya se abrió el zoom en esta espera.
    zoom_opened: bool,
    /// El zoom que se está moviendo ahora, si alguno.
    zoom_goal: Option<ZoomGoal>,
    /// La cámara fija la ve y la PTZ va (o ya llegó, `true`) adonde está:
    /// mientras tanto el seguimiento no mueve la cámara, no se rinde, y al
    /// llegar acepta a quien quede al centro (ver `overview.rs`).
    guided: Option<bool>,
}

/// Alguien visto mientras se la espera.
#[derive(Debug, Clone)]
struct Seen {
    /// Cuándo se lo vio solo por primera vez y por última.
    since: Instant,
    last: Instant,
    /// Su ropa, promediada en esos cuadros (`samples` cuenta los cuadros).
    look: Look,
    /// El alto de su caja la última vez (fracción del cuadro): solo para el
    /// log, que así dice si no se lo siguió por verse chico.
    h: f32,
}

/// La búsqueda hacia donde salió del cuadro, desde que dejó de verse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Search {
    No,
    Going,
    /// Ya giró lo que tocaba: no se vuelve a girar hasta verla otra vez.
    Over,
}

/// La ropa de alguien: promedio de los histogramas de sus cuadros.
#[derive(Debug, Clone)]
struct Look {
    hist: Vec<f32>,
    samples: u32,
}

impl Look {
    fn learn(&mut self, new: &[f32]) {
        if new.len() != self.hist.len() {
            *self = Look { hist: new.to_vec(), samples: 1 };
            return;
        }
        self.samples += 1;
        // Al principio, el promedio de todos; después, de a poco.
        let k = (1.0 / self.samples as f32).max(LOOK_LEARN);
        for (h, n) in self.hist.iter_mut().zip(new) {
            *h += k * (n - *h);
        }
    }

    fn ready(&self) -> bool {
        self.samples >= LOOK_MIN_SAMPLES
    }
}

/// Su ropa, en hasta `MAX_VIEWS` vistas (ver `MAX_VIEWS`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Appearance {
    views: Vec<Look>,
    /// Una vista que todavía se está aprendiendo, y cuándo tuvo su último
    /// cuadro.
    new_view: Option<(Look, Instant)>,
}

impl Appearance {
    /// Si ya se conoce su ropa (la primera vista).
    pub(crate) fn ready(&self) -> bool {
        self.views.first().is_some_and(Look::ready)
    }

    /// Cuánto se parece `look` a ella: a la vista que más se parece.
    pub(crate) fn like(&self, look: &[f32]) -> f32 {
        let pending = self.new_view.as_ref().map(|(l, _)| l).filter(|l| l.samples >= NEW_VIEW_HINT);
        self.views
            .iter()
            .filter(|l| l.ready())
            .chain(pending)
            .map(|l| similarity(look, &l.hist))
            .fold(0.0, f32::max)
    }

    /// La ropa de `o` que más se parece a ella: la de siempre o, si la caja
    /// puede ser solo la parte de arriba de la persona (detrás del púlpito),
    /// la que mira el torso en la parte de abajo de la caja (`look_top`).
    pub(crate) fn best<'a>(&self, o: &'a TrackObject) -> Option<&'a [f32]> {
        match (o.look.as_deref(), o.look_top.as_deref()) {
            (Some(l), Some(t)) if self.like(t) > self.like(l) => Some(t),
            (Some(l), _) => Some(l),
            (None, t) => t,
        }
    }

    /// Cuánto se parece `o` a ella (ver `best`), o `None` sin ropa.
    pub(crate) fn like_obj(&self, o: &TrackObject) -> Option<f32> {
        self.best(o).map(|l| self.like(l))
    }

    /// Un cuadro en que se la ve sola. `safe`: con su mismo número desde
    /// hace rato y sin nadie cerca (ver `MAX_VIEWS`); solo así se aprende una
    /// vista nueva. Devuelve si aprendió una.
    pub(crate) fn learn(&mut self, look: &[f32], safe: bool, now: Instant) -> bool {
        if self.new_view.as_ref().is_some_and(|(_, at)| now.duration_since(*at) > NEW_VIEW_FORGET) {
            self.new_view = None;
        }
        let Some(first) = self.views.first_mut() else {
            self.views.push(Look { hist: look.to_vec(), samples: 1 });
            return false;
        };
        if !first.ready() {
            first.learn(look);
            return false;
        }
        let best = self
            .views
            .iter_mut()
            .map(|l| (similarity(look, &l.hist), l))
            .max_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((like, view)) = best {
            if like >= LOOK_DIFFERENT {
                view.learn(look);
                return false;
            }
        }
        if !safe {
            self.new_view = None;
            return false;
        }
        let (view, at) = self
            .new_view
            .get_or_insert_with(|| (Look { hist: look.to_vec(), samples: 0 }, now));
        view.learn(look);
        *at = now;
        if view.samples < NEW_VIEW_FRAMES {
            return false;
        }
        let (view, _) = self.new_view.take().expect("recién puesta");
        if self.views.len() >= MAX_VIEWS {
            // La primera se conserva: es como se la eligió.
            self.views.remove(1);
        }
        self.views.push(Look { samples: LOOK_MIN_SAMPLES.max(view.samples), ..view });
        true
    }
}

/// Cuánto se parecen dos histogramas de ropa (lo que comparten: 0 a 1).
fn similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b).map(|(x, y)| x.min(*y)).sum()
}

/// Si `o` no se tapa con nadie de su clase en el cuadro.
pub(crate) fn alone(o: &TrackObject, objects: &[TrackObject]) -> bool {
    objects.iter().all(|p| p.id == o.id || p.label != o.label || !overlap(o, p))
}

/// Si las cajas de `a` y `b` coinciden tanto que son la misma persona (ver
/// `DUPLICATE_IOU`).
pub(crate) fn duplicate(a: &TrackObject, b: &TrackObject) -> bool {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    if w <= 0.0 || h <= 0.0 {
        return false;
    }
    let common = w * h;
    let union = a.w * a.h + b.w * b.h - common;
    union > 0.0 && common / union >= DUPLICATE_IOU
}

/// Si `a` y `b` son la misma persona encerrada dos veces, una entera y otra
/// cortada (ver `SAME_BODY_SHARE`): se tapan casi del todo y la cabeza está
/// a la misma altura.
pub(crate) fn same_body(a: &TrackObject, b: &TrackObject) -> bool {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    let smaller = (a.w * a.h).min(b.w * b.h);
    let tall = a.h.max(b.h);
    w > 0.0
        && h > 0.0
        && smaller > 0.0
        && w * h / smaller >= SAME_BODY_SHARE
        && (a.y - b.y).abs() <= SAME_HEAD * tall
}

/// Si `o` está cerca de `target`: la caja de `target` ensanchada medio ancho
/// por cada lado toca la de `o`.
fn close(target: &TrackObject, o: &TrackObject) -> bool {
    let margin = target.w / 2.0;
    let w = (target.x + target.w + margin).min(o.x + o.w) - (target.x - margin).max(o.x);
    let h = (target.y + target.h).min(o.y + o.h) - target.y.max(o.y);
    w > 0.0 && h > 0.0
}

fn overlap(a: &TrackObject, b: &TrackObject) -> bool {
    let w = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
    let h = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
    let smaller = (a.w * a.h).min(b.w * b.h);
    w > 0.0 && h > 0.0 && smaller > 0.0 && w * h / smaller > OVERLAP
}

/// Cuadro guía, en fracciones del cuadro: mientras el punto que se sigue
/// (el pecho, o el centro de un objeto) esté dentro, la cámara no se mueve;
/// si sale, lo vuelve a llevar al centro del cuadro. Lo dibuja y ajusta el
/// operador sobre el video.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Guide {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Default for Guide {
    fn default() -> Self {
        Guide { x: 0.5 - DEAD_X, y: 0.5 - DEAD_Y, w: 2.0 * DEAD_X, h: 2.0 * DEAD_Y }
    }
}

impl Guide {
    /// Lo deja dentro del cuadro y no más chico que `GUIDE_MIN`. Si viene
    /// roto, el de fábrica.
    pub fn clamped(self) -> Guide {
        if ![self.x, self.y, self.w, self.h].iter().all(|v| v.is_finite()) {
            return Guide::default();
        }
        let w = self.w.clamp(GUIDE_MIN, 1.0);
        let h = self.h.clamp(GUIDE_MIN, 1.0);
        Guide { x: self.x.clamp(0.0, 1.0 - w), y: self.y.clamp(0.0, 1.0 - h), w, h }
    }

    fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

/// Desde `from`, la cámara gira a `pan` y `tilt` unidades por segundo
/// (pan positivo a la derecha, tilt positivo hacia abajo en la imagen).
#[derive(Debug, Clone, Copy)]
struct Effective {
    from: Instant,
    pan: f32,
    tilt: f32,
}

impl Follow {
    /// Empieza a seguir `target_id` dentro de los objetos del último cuadro.
    /// `None` si ese número ya no está.
    pub fn start(
        objects: &[TrackObject],
        target_id: u32,
        lost_preset: Option<u8>,
        now: Instant,
    ) -> Option<Self> {
        let target = objects.iter().find(|o| o.id == target_id)?;
        Some(Self {
            target_id,
            label: target.label.clone(),
            last_box: BBox::of(target),
            last_seen: now,
            others: objects
                .iter()
                .filter(|o| o.id != target_id && !duplicate(o, target))
                .map(|o| o.id)
                .collect(),
            phase: Phase::Following,
            sent: Sent::Nothing,
            last_sent_at: None,
            lost_preset,
            lost_after: LOST_AFTER,
            hidden_at: None,
            zoom: None,
            history: Vec::new(),
            axis_stopped_at: [None, None],
            // Al empezar la deja justo al centro, aunque ya esté dentro del
            // cuadro guía.
            centering: [Some(Centering::START); 2],
            walking: [false; 2],
            drift_since: [None; 2],
            gave_up_at: [None; 2],
            last_rest: [None; 2],
            samples: Vec::new(),
            body: Body::default(),
            velocity_before: None,
            pace_before: None,
            search: Search::No,
            guide: Guide::default(),
            look: Appearance::default(),
            near: HashMap::new(),
            id_since: now,
            others_look: HashMap::new(),
            switch_to: None,
            look_logged_at: None,
            waiting: HashMap::new(),
            waiting_since: None,
            zoom_changed_at: None,
            zoom_before: None,
            zoom_opened: false,
            zoom_goal: None,
            guided: None,
        })
    }

    /// La posición del zoom, sin importar cuándo (en los tests).
    #[cfg(test)]
    pub fn set_zoom(&mut self, zoom: u16) {
        self.zoom = Some(zoom);
    }

    /// Lo que contestó la cámara al preguntarle el zoom a esta hora.
    pub fn zoom_reply(&mut self, zoom: u16, now: Instant) {
        if self.zoom != Some(zoom) || self.zoom_changed_at.is_none() {
            self.zoom_changed_at = Some(now);
        }
        self.zoom = Some(zoom);
    }

    /// El zoom que contestó la cámara, si contestó.
    pub fn zoom(&self) -> Option<u16> {
        self.zoom
    }

    /// Si el seguimiento está moviendo el zoom.
    pub fn is_zooming(&self) -> bool {
        self.zoom_goal.is_some()
    }

    /// El operador tocó el zoom: el seguimiento ya no lo mueve (ni lo
    /// devuelve al reconocerla). No manda nada: el operador ya lo manda.
    pub fn manual_zoom(&mut self) {
        self.zoom_goal = None;
        self.zoom_before = None;
        self.zoom_opened = true;
    }

    /// El zoom inteligente (ver `ZOOM_OPEN`): qué mandarle al zoom ahora.
    fn zoom_step(&mut self, now: Instant, step: &mut Step) {
        let Some(zoom) = self.zoom else { return };
        // Uno en curso: ¿llegó, se rindió, o ella salió del cuadro guía?
        if let Some(goal) = self.zoom_goal {
            let arrived = if goal.wide { zoom <= goal.target } else { zoom >= goal.target };
            let pause = !goal.wide && !self.inside_guide();
            if arrived || pause || now.duration_since(goal.since) >= ZOOM_GIVE_UP {
                step.commands.push(Command::ZoomStop);
                self.zoom_goal = None;
                // Volviendo al zoom de antes: ya llegó o no hay caso. (Al
                // abrirlo, el de antes se guarda para cuando se la reconozca.)
                if !goal.wide && !pause {
                    self.zoom_before = None;
                }
                if arrived {
                    log::info!("El zoom llegó a {zoom:#06x}");
                }
            }
            return;
        }
        match self.phase {
            Phase::Waiting => {
                let still = self.zoom_changed_at.is_some_and(|t| now.duration_since(t) >= ZOOM_STILL);
                let waited = self.waiting_since.is_some_and(|t| now.duration_since(t) >= ZOOM_OPEN_AFTER);
                if self.zoom_opened || !still || !waited {
                    return;
                }
                self.zoom_opened = true;
                if zoom <= ZOOM_OPEN_MIN {
                    return;
                }
                let target = zoom_for(image_per_unit(zoom) / ZOOM_OPEN);
                log::info!("Esperando a #{}: se abre el zoom de {zoom:#06x} a {target:#06x}", self.target_id);
                self.zoom_goal = Some(ZoomGoal { target, wide: true, since: now });
                step.commands.push(Command::ZoomWide(true));
            }
            Phase::Following => {
                let Some(before) = self.zoom_before else { return };
                if self.is_moving() || !self.inside_guide() {
                    return;
                }
                // Que no quede más alta que ZOOM_MAX_HEIGHT del cuadro.
                let h = self.last_box.h.max(0.01);
                let cap = zoom_for(image_per_unit(zoom) * ZOOM_MAX_HEIGHT / h).max(zoom);
                let target = before.min(cap);
                if target <= zoom.saturating_add(ZOOM_CLOSE_ENOUGH) {
                    self.zoom_before = None;
                    return;
                }
                log::info!("Se volvió a ver a #{}: se cierra el zoom de {zoom:#06x} a {target:#06x}", self.target_id);
                self.zoom_goal = Some(ZoomGoal { target, wide: false, since: now });
                step.commands.push(Command::ZoomWide(false));
            }
            Phase::Searching => {}
        }
    }

    /// Si el punto de mira está dentro del cuadro guía en el último cuadro.
    fn inside_guide(&self) -> bool {
        let (ex, ey) = self.frame_error();
        ex.abs() <= self.guide.w / 2.0 && ey.abs() <= self.guide.h / 2.0
    }

    /// Cambia el cuadro guía (también a mitad de un seguimiento).
    pub fn set_guide(&mut self, guide: Guide) {
        self.guide = guide.clamped();
        // La lleva al centro del cuadro nuevo (también si cae dentro de él).
        self.centering = [Some(Centering::START); 2];
    }

    /// Cambia adónde ir si se pierde de vista (también a mitad de un
    /// seguimiento).
    /// Cuántos segundos sin verla antes de ir al plano seguro (dentro de
    /// `LOST_AFTER_RANGE`).
    pub fn set_lost_after(&mut self, seconds: u64) {
        self.lost_after = Duration::from_secs(seconds.clamp(LOST_AFTER_RANGE.0, LOST_AFTER_RANGE.1));
    }

    pub fn set_lost_preset(&mut self, preset: Option<u8>) {
        self.lost_preset = preset;
    }

    pub fn target_id(&self) -> u32 {
        self.target_id
    }

    /// El centro del cuadro guía (fracciones del cuadro).
    pub fn guide_center(&self) -> (f32, f32) {
        self.guide.center()
    }

    /// La caja que se sigue saltó sin que nadie se moviera (en un grupo,
    /// alguien salió o volvió): se olvida lo que se sabía de su paso, para no
    /// tomar el salto por una carrera.
    pub fn forget_motion(&mut self) {
        self.samples.clear();
        self.velocity_before = None;
        self.pace_before = None;
        self.walking = [false; 2];
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Si la cámara quedó en movimiento por una orden de este seguimiento.
    pub fn is_moving(&self) -> bool {
        matches!(self.sent, Sent::Moving(_))
    }

    /// La cámara fija la ve y la PTZ va hacia ella (`Some(false)`) o ya
    /// llegó (`Some(true)`); `None` si la cámara fija tampoco la ve. Quien
    /// la llame ya mandó la cámara a esa posición.
    pub fn set_guided(&mut self, guided: Option<bool>, now: Instant) {
        if guided.is_some() && self.guided.is_none() {
            log::info!("#{} no se ve, pero la cámara fija sí: se va hacia ella", self.target_id);
            // La orden de ir a la posición reemplaza a cualquier movimiento
            // del seguimiento (y a la búsqueda hacia donde salió).
            self.mark_sent(Sent::Stopped, now);
            self.search = Search::Over;
        } else if guided.is_none() && self.guided.is_some() {
            log::info!("La cámara fija tampoco ve a #{}", self.target_id);
        }
        self.guided = guided;
    }

    pub fn is_guided(&self) -> bool {
        self.guided.is_some()
    }

    /// Cuánto hace que no se la ve.
    pub fn unseen_for(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.last_seen)
    }

    /// Fracción del cuadro (ancho, alto) que se corre la imagen por cada
    /// unidad de pan y de tilt con el zoom de ahora.
    pub fn turn_scale(&self) -> (f32, f32) {
        self.image_per_unit()
    }

    /// Desde cuándo la cámara está quieta con ella cerca del centro del
    /// cuadro guía (en el último cuadro, recién visto): así la posición de
    /// la cámara apunta a ella. `None` si no.
    pub fn centered_since(&self, now: Instant) -> Option<Instant> {
        if self.phase != Phase::Following || self.is_moving() || now.duration_since(self.last_seen) > STALE_FRAMES {
            return None;
        }
        let (ex, ey) = self.frame_error();
        if ex.abs() > CENTERED_LINK.0 || ey.abs() > CENTERED_LINK.1 {
            return None;
        }
        Some(self.last_sent_at.unwrap_or(self.id_since))
    }

    /// Un cuadro nuevo del detector.
    pub fn on_frame(&mut self, objects: &[TrackObject], now: Instant) -> Step {
        if self.guided.is_some() {
            // Volvió a verse con su número; o, ya en la posición que dio la
            // cámara fija, quien quede al centro.
            let back = objects.iter().find(|o| o.id == self.target_id);
            let found = back.or_else(|| if self.guided == Some(true) { self.guided_candidate(objects) } else { None });
            if let Some(o) = found {
                log::info!("Con la cámara fija se volvió a ver a #{} (ahora #{})", self.target_id, o.id);
                let mut step = Step::default();
                self.reattach(o, objects, now, &mut step);
                self.zoom_step(now, &mut step);
                return step;
            }
        }
        if self.phase == Phase::Waiting {
            let mut step = self.wait(objects, now);
            self.zoom_step(now, &mut step);
            return step;
        }
        let mut step = Step::default();

        let mut target = objects.iter().find(|o| o.id == self.target_id);
        let new = match target {
            Some(t) => self.swapped(objects, t, now),
            None => self.reacquire(objects, now),
        };
        if let Some(new) = new {
            let by_look = matches!(self.switch_to, Some((id, _)) if id == new.id);
            let model = Some(&self.look).filter(|l| l.ready());
            let like = |o: &TrackObject| match model.and_then(|m| m.like_obj(o)) {
                Some(v) => format!("{v:.2}"),
                None => "?".to_string(),
            };
            log::debug!(
                "#{} → #{} ({}; ropa: el nuevo {}, el de antes {})",
                self.target_id,
                new.id,
                if by_look { "se ve como ella" } else { "cerca de donde estaba" },
                like(new),
                target.map_or("no está".to_string(), like),
            );
            // Si les intercambiaron los números, el de antes es ahora de la
            // otra persona. Si solo dejó de verse, puede volver a ser ella.
            if target.is_some() {
                self.others.insert(self.target_id);
            }
            self.others.remove(&new.id);
            self.target_id = new.id;
            self.id_since = now;
            self.switch_to = None;
            step.change = Some(Change::Reacquired { new_id: new.id });
            if target.is_some() {
                // Los cuadros de antes pueden ser de la otra persona: su
                // velocidad se estima de cero.
                self.samples.clear();
                self.velocity_before = None;
                self.pace_before = None;
            }
            target = Some(new);
        }

        let Some(target) = target else {
            self.note_hidden(objects, now);
            self.on_missing(now, true, &mut step);
            return step;
        };

        self.hidden_at = None;
        self.body.update(self.last_box, BBox::of(target));
        self.last_box = BBox::of(target);
        self.last_seen = now;
        self.search = Search::No;
        self.add_sample(now);
        self.note_others(objects, target, now);
        self.learn_looks(objects, now);
        self.log_looks(objects, now);
        if self.phase == Phase::Searching {
            self.phase = Phase::Following;
            if step.change.is_none() {
                step.change = Some(Change::Found);
            }
        }

        let desired = self.desired_motion(now);
        self.send(desired, now, &mut step);
        self.zoom_step(now, &mut step);
        step
    }

    /// Pasa el tiempo sin cuadros nuevos (el stream se cayó o el detector se
    /// atrasó). Solo actúa si de verdad no llegan cuadros.
    pub fn on_tick(&mut self, last_frame: Instant, now: Instant) -> Step {
        let mut step = Step::default();
        // Esperándola, la cámara ya está quieta.
        if self.phase != Phase::Waiting && now.duration_since(last_frame) >= STALE_FRAMES {
            // Sin imagen no se la busca: girar a ciegas no la encontraría.
            self.on_missing(now, false, &mut step);
        }
        // Con el zoom en movimiento, pararlo a tiempo aunque no lleguen
        // cuadros; y esperándola, abrirlo aunque no se vea a nadie.
        if self.phase == Phase::Waiting || self.zoom_goal.is_some() {
            self.zoom_step(now, &mut step);
        }
        step
    }

    /// No se ve a la persona en este cuadro (`frames`) o no llegan cuadros.
    fn on_missing(&mut self, now: Instant, frames: bool, step: &mut Step) {
        // Va adonde la ve la cámara fija: ni se detiene ni se rinde.
        if self.guided.is_some() {
            if self.phase == Phase::Following {
                self.phase = Phase::Searching;
                step.change = Some(Change::Searching);
            }
            return;
        }
        let gone = now.duration_since(self.last_seen);
        let hidden = self.hidden_at.is_some_and(|t| now.saturating_duration_since(t) <= HIDDEN_RECENT)
            && gone < HIDDEN_MAX.max(self.lost_after);
        if gone >= self.lost_after && !hidden {
            if self.is_moving() {
                step.commands.push(Command::Stop);
            }
            if let Some(preset) = self.lost_preset {
                step.commands.push(Command::RecallPreset(preset));
            }
            self.mark_sent(Sent::Stopped, now);
            if self.look.ready() {
                log::info!("#{} se perdió de vista: se la espera para reconocerla por la ropa", self.target_id);
                self.phase = Phase::Waiting;
                self.waiting.clear();
                self.waiting_since = Some(now);
                self.zoom_opened = false;
                // Con el zoom con que se la seguía se la vuelve a seguir.
                if self.zoom_before.is_none() && self.zoom_goal.is_none() {
                    self.zoom_before = self.zoom;
                }
                // Si el zoom se movía (cerrándolo al reconocerla), se para.
                if self.zoom_goal.take().is_some() {
                    step.commands.push(Command::ZoomStop);
                }
                step.change = Some(Change::Waiting);
            } else {
                step.change = Some(Change::Lost);
            }
            return;
        }
        let search = if frames && gone < SEARCH_FOR { self.search_motion(now) } else { None };
        match (search, self.search) {
            (Some(m), Search::No) => {
                let side = if m.direction == PtzDirection::Right { "la derecha" } else { "la izquierda" };
                log::info!("#{} salió del cuadro: se la busca hacia {side}", self.target_id);
                self.search = Search::Going;
            }
            (None, Search::Going) => {
                log::info!("Se dejó de girar buscando a #{}", self.target_id);
                self.search = Search::Over;
            }
            _ => {}
        }
        // Acompañándola, sigue de largo un momento (ver `COAST_FOR`).
        let coasting = frames && gone < COAST_FOR && self.is_moving() && self.walking.iter().any(|w| *w);
        if let Some(m) = search {
            self.send(Some(m), now, step);
        } else if coasting {
            if let Sent::Moving(m) = self.sent {
                self.send(Some(m), now, step);
            }
        } else if gone >= STOP_AFTER && self.sent != Sent::Stopped {
            step.commands.push(Command::Stop);
            self.mark_sent(Sent::Stopped, now);
        }
        if gone >= STOP_AFTER && self.phase == Phase::Following {
            self.phase = Phase::Searching;
            step.change = Some(Change::Searching);
        }
    }

    /// Un cuadro mientras se la espera: la cámara no se mueve. Se promedia la
    /// ropa de cada uno, y si alguien se ve como ella sin dudas (ver
    /// `REATTACH_AFTER`), se la vuelve a seguir con su número.
    fn wait(&mut self, objects: &[TrackObject], now: Instant) -> Step {
        let mut step = Step::default();
        if self.look.views.is_empty() {
            return step;
        }
        let model = self.look.clone();
        for o in objects.iter().filter(|o| o.label == self.label && alone(o, objects)) {
            let Some(look) = model.best(o) else { continue };
            let seen = self.waiting.entry(o.id).or_insert_with(|| Seen {
                since: now,
                last: now,
                look: Look { hist: look.to_vec(), samples: 0 },
                h: o.h,
            });
            seen.look.learn(look);
            seen.last = now;
            seen.h = o.h;
        }
        self.waiting.retain(|_, s| now.duration_since(s.last) <= WAIT_FORGET);
        self.log_waiting(&model, now);

        let like = |s: &Seen| model.like(&s.look.hist);
        let found = objects
            .iter()
            .filter(|o| o.label == self.label && o.h >= WAIT_MIN_HEIGHT && !self.others.contains(&o.id))
            .filter_map(|o| self.waiting.get(&o.id).map(|s| (o, s)))
            .max_by(|a, b| like(a.1).total_cmp(&like(b.1)))
            .filter(|(o, s)| {
                like(s) >= LOOK_SAME
                    && s.look.samples >= REATTACH_MIN_FRAMES
                    && now.duration_since(s.since) >= REATTACH_AFTER
                    && self.waiting.iter().all(|(id, other)| *id == o.id || like(other) < LOOK_DIFFERENT)
            })
            .map(|(o, s)| (o, like(s)));
        let Some((o, how_like)) = found else {
            return step;
        };

        log::info!("Volvió a verse como #{} (ropa {how_like:.2}): se la sigue de nuevo", o.id);
        self.reattach(o, objects, now, &mut step);
        step
    }

    /// Se la vuelve a seguir con el número de `o` tras perderla (la cámara
    /// pudo moverse mucho: lo de antes no sirve para saber hacia dónde
    /// camina).
    fn reattach(&mut self, o: &TrackObject, objects: &[TrackObject], now: Instant, step: &mut Step) {
        self.hidden_at = None;
        self.target_id = o.id;
        self.id_since = now;
        self.body.arm = None;
        self.last_box = BBox::of(o);
        self.last_seen = now;
        self.phase = Phase::Following;
        self.search = Search::No;
        self.guided = None;
        self.samples.clear();
        self.velocity_before = None;
        self.pace_before = None;
        self.switch_to = None;
        self.waiting.clear();
        self.others.remove(&o.id);
        self.note_others(objects, o, now);
        self.add_sample(now);
        // Si la cámara todavía iba al plano seguro (o a donde la veía la
        // cámara fija), se detiene ahí, y se espera a que el video la
        // muestre quieta antes de moverla; después la deja justo al centro.
        step.commands.push(Command::Stop);
        self.mark_sent(Sent::Stopped, now);
        self.axis_stopped_at = [Some(now); 2];
        self.centering = [Some(Centering::START); 2];
        self.waiting_since = None;
        // Si el zoom se estaba abriendo, se para ahí; ya centrada, vuelve al
        // de antes (ver `zoom_step`).
        if self.zoom_goal.take().is_some() {
            step.commands.push(Command::ZoomStop);
        }
        step.change = Some(Change::Reattached { new_id: o.id });
    }

    /// Ya en la posición que dio la cámara fija: quien quede cerca del
    /// centro del cuadro guía, si puede ser ella.
    fn guided_candidate<'a>(&self, objects: &'a [TrackObject]) -> Option<&'a TrackObject> {
        // Un grupo vuelve solo cuando `Group` reconoce a las suyas.
        if self.target_id == GROUP_ID {
            return None;
        }
        let model = Some(&self.look).filter(|l| l.ready());
        overview::pick_near(objects, &self.label, self.guide.center(), |o| {
            !self.others.contains(&o.id) && model.and_then(|m| m.like_obj(o)).is_none_or(|v| v >= LOOK_DIFFERENT)
        })
    }

    /// Una vez por segundo, en el log de depuración, cuánto se parece a ella
    /// cada uno de los que se ven mientras se la espera (y desde cuándo).
    fn log_waiting(&mut self, model: &Appearance, now: Instant) {
        if !log::log_enabled!(log::Level::Debug)
            || self.look_logged_at.is_some_and(|t| now.duration_since(t) < Duration::from_secs(1))
        {
            return;
        }
        let mut parts: Vec<(u32, String)> = self
            .waiting
            .iter()
            .map(|(id, s)| {
                let secs = now.duration_since(s.since).as_secs_f32();
                // Por qué no se lo seguiría aunque se le parezca.
                let why_not = if self.others.contains(id) {
                    ", estaba junto a ella"
                } else if s.h < WAIT_MIN_HEIGHT {
                    ", muy chico"
                } else {
                    ""
                };
                let like = model.like(&s.look.hist);
                (*id, format!("#{id} {like:.2} ({secs:.1} s, alto {:.2}{why_not})", s.h))
            })
            .collect();
        parts.sort();
        let parts: Vec<String> = parts.into_iter().map(|(_, p)| p).collect();
        log::debug!("Esperando a que vuelva #{}: {}", self.target_id, parts.join(", "));
        self.look_logged_at = Some(now);
    }

    /// Por qué costado salió del cuadro (`true` a la derecha): el que tocaba
    /// la última vez que se la vio, o al que iba a llegar enseguida. Arriba y
    /// abajo no cuentan: con zoom la caja suele tocar el borde de abajo (o el
    /// de arriba) sin que la persona se vaya.
    fn exit_side(&self) -> Option<bool> {
        let b = self.last_box;
        let ahead = self.frame_velocity() * EXIT_AHEAD.as_secs_f32();
        let left = b.x + ahead.min(0.0) <= EXIT_EDGE;
        let right = b.x + b.w + ahead.max(0.0) >= 1.0 - EXIT_EDGE;
        match (left, right) {
            (false, true) => Some(true),
            (true, false) => Some(false),
            _ => None,
        }
    }

    /// Cómo buscarla si salió por un costado: girar hacia ese lado sin
    /// frenar, al menos a lo que caminaba más `SEARCH_SPEED`, mientras no
    /// haya terminado de buscarla (ver `SEARCH_PAST`).
    fn search_motion(&self, now: Instant) -> Option<Motion> {
        if self.search == Search::Over {
            return None;
        }
        let right = self.exit_side()?;
        let sign = if right { 1.0 } else { -1.0 };
        let (gx, _) = self.guide.center();
        if sign * (self.predicted_x(now) - gx) <= -SEARCH_PAST {
            return None;
        }
        let (vx, _) = self.person_velocity();
        let image_speed = ((sign * vx).max(0.0) + SEARCH_SPEED).min(MAX_IMAGE_SPEED);
        let mut units = image_speed / self.image_per_unit().0;
        if let Sent::Moving(cur) = self.sent {
            let pan = motion_units(cur).0;
            if pan * sign > 0.0 {
                units = units.max(pan.abs());
            }
        }
        Some(Motion {
            direction: if right { PtzDirection::Right } else { PtzDirection::Left },
            pan_speed: speed_for(units, MAX_SPEED_PAN),
            tilt_speed: 1,
        })
    }

    /// Dónde estaría ahora el punto de mira, en x, si siguió caminando como
    /// iba: donde se la vio, más lo que caminó desde que se tomó ese cuadro,
    /// menos lo que giró la cámara desde entonces.
    fn predicted_x(&self, now: Instant) -> f32 {
        let (ax, _) = self.aim_point();
        let (vx, _) = self.person_velocity();
        let taken = self.last_seen.checked_sub(FRAME_AGE).unwrap_or(self.last_seen);
        let (pan, _) = self.turned_between(taken, now);
        ax + vx * now.saturating_duration_since(taken).as_secs_f32() - self.image_per_unit().0 * pan
    }

    /// A qué velocidad se corría por el cuadro (no por la escena: sin
    /// descontar lo que giró la cámara) en los últimos cuadros, en x.
    fn frame_velocity(&self) -> f32 {
        let Some(&(last, ..)) = self.samples.last() else { return 0.0 };
        let recent: Vec<(f32, f32, f32)> = self
            .samples
            .iter()
            .filter(|(t, ..)| last.duration_since(*t).as_secs_f32() <= VELOCITY_RECENT)
            .map(|&(t, x, y)| (t.duration_since(self.samples[0].0).as_secs_f32(), x, y))
            .collect();
        if recent.len() < 3 {
            return 0.0;
        }
        slope(&recent).0
    }

    /// La persona dejó de verse con su número: otro número que sea ella.
    /// - Uno que nunca se vio junto a ella, de la misma clase y tamaño
    ///   parecido, cerca de donde se le vio por última vez o de hacia donde
    ///   caminaba, y que no tenga ropa claramente distinta. Si hay varios, el
    ///   más cercano.
    /// - Si no, uno que se vea como ella varios cuadros seguidos, aunque sea
    ///   el número de otra persona: al cruzarse, BoT-SORT a veces le pasa a
    ///   ella el número de la otra.
    fn reacquire<'a>(&mut self, objects: &'a [TrackObject], now: Instant) -> Option<&'a TrackObject> {
        // Un grupo no se cambia por nadie: vuelve cuando `Group` reconoce a
        // las suyas (la caja vuelve con `GROUP_ID`).
        if self.target_id == GROUP_ID {
            return None;
        }
        let (lx, ly) = self.last_box.center();
        let (vx, vy) = self.person_velocity();
        let ahead = now.saturating_duration_since(self.last_seen).min(REACQUIRE_AHEAD).as_secs_f32();
        // En el cuadro: lo que caminó menos lo que giró la cámara (el
        // cuadro de ahora la muestra como estaba FRAME_AGE antes).
        let (kx, ky) = self.image_per_unit();
        let shown = |t: Instant| t.checked_sub(FRAME_AGE).unwrap_or(t);
        let (pan, tilt) = self.turned_between(shown(self.last_seen), shown(now));
        let (px, py) = (lx + vx * ahead - kx * pan, ly + vy * ahead - ky * tilt);
        let model = Some(&self.look).filter(|l| l.ready());
        // Si dejó de verse junto a otra persona, un número nuevo pegado a
        // esa persona puede ser de ella (a BoT-SORT se le cruzan los
        // números): con la ropa de las dos mezclada no se sabe. Solo uno que
        // no se tape con nadie, o que se vea claramente como ella.
        let beside = model.is_some() && self.beside_someone();
        let near = objects
            .iter()
            .filter(|o| o.label == self.label && !self.others.contains(&o.id))
            .filter(|o| {
                !beside
                    || alone(o, objects)
                    || model.and_then(|m| m.like_obj(o)).is_some_and(|v| v >= LOOK_SAME)
            })
            .filter(|o| {
                let ratio = if self.last_box.h > 0.0 { o.h / self.last_box.h } else { 1.0 };
                // Con la cabeza a la misma altura, la caja puede ser mucho más
                // baja (se puso detrás del púlpito) o más alta (salió de ahí).
                let (low, high) = if self.same_head(o) { REACQUIRE_CUT_RATIO } else { REACQUIRE_SIZE_RATIO };
                ratio >= low && ratio <= high
            })
            .filter(|o| model.and_then(|m| m.like_obj(o)).is_none_or(|v| v >= LOOK_DIFFERENT))
            .map(|o| {
                let (cx, cy) = BBox::of(o).center();
                let from_last = ((cx - lx).powi(2) + (cy - ly).powi(2)).sqrt();
                let from_ahead = ((cx - px).powi(2) + (cy - py).powi(2)).sqrt();
                // Si solo cambió el alto, la cabeza queda donde estaba.
                let head = if self.same_head(o) { (cx - lx).abs() } else { f32::MAX };
                (o, from_last.min(from_ahead).min(head))
            })
            .filter(|(_, d)| *d <= REACQUIRE_DISTANCE)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(o, _)| o);
        if near.is_some() {
            self.switch_to = None;
            return near;
        }
        let candidate = self.look_match(objects, &[(lx, ly), (px, py)])?;
        self.confirm(candidate)
    }

    /// Si `o` tiene la cabeza donde la tenía ella al dejar de verse (arriba
    /// de la caja a la misma altura, ver `SAME_HEAD`): la misma persona con
    /// menos cuerpo a la vista, o más.
    fn same_head(&self, o: &TrackObject) -> bool {
        let b = self.last_box;
        let tall = b.h.max(o.h);
        tall > 0.0 && (o.y - b.y).abs() <= SAME_HEAD * tall
    }

    /// Si alguien estaba junto a ella cuando dejó de verse.
    fn beside_someone(&self) -> bool {
        self.near.values().any(|t| self.last_seen.saturating_duration_since(*t) <= HIDDEN_BESIDE)
    }

    /// No se la ve: si dejó de verse junto a otra persona y donde estaba
    /// sigue habiendo una caja, se anota (ver `HIDDEN_MAX`).
    fn note_hidden(&mut self, objects: &[TrackObject], now: Instant) {
        if self.target_id == GROUP_ID || !self.beside_someone() {
            return;
        }
        let (lx, ly) = self.last_box.center();
        let there = objects.iter().any(|o| {
            let (cx, cy) = BBox::of(o).center();
            o.label == self.label && ((cx - lx).powi(2) + (cy - ly).powi(2)).sqrt() <= REACQUIRE_DISTANCE
        });
        if !there {
            return;
        }
        if !self.hidden_at.is_some_and(|t| now.saturating_duration_since(t) <= HIDDEN_RECENT) {
            log::info!("#{} dejó de verse junto a otra persona: se la espera ahí", self.target_id);
        }
        self.hidden_at = Some(now);
    }

    /// Si el número que se sigue ya no es ella: al cruzarse con alguien,
    /// BoT-SORT a veces les intercambia los números. Se nota en la ropa: con
    /// los dos ya sin taparse, el número seguido no se ve como ella y otro sí,
    /// varios cuadros seguidos. Devuelve ese otro.
    fn swapped<'a>(&mut self, objects: &'a [TrackObject], target: &TrackObject, now: Instant) -> Option<&'a TrackObject> {
        if self.target_id == GROUP_ID {
            return None;
        }
        let model = Some(&self.look).filter(|l| l.ready())?;
        let unlike = model.like_obj(target).is_some_and(|v| alone(target, objects) && v < LOOK_DIFFERENT);
        if !unlike {
            self.switch_to = None;
            return None;
        }
        let candidate = self.look_match(objects, &[BBox::of(target).center()])?;
        // Solo alguien que estuvo cerca de ella (ver `CROSS_MEMORY`).
        if !self.near.get(&candidate.id).is_some_and(|t| now.duration_since(*t) <= CROSS_MEMORY) {
            self.switch_to = None;
            return None;
        }
        self.confirm(candidate)
    }

    /// El otro número que más se ve como ella, sin taparse con nadie y a no
    /// más de `LOOK_DISTANCE` de alguno de los puntos `near`. Si ese número
    /// era de alguien que estaba junto a ella, solo si ya no se ve como esa
    /// persona (si no, son dos que se visten igual).
    fn look_match<'a>(&mut self, objects: &'a [TrackObject], near: &[(f32, f32)]) -> Option<&'a TrackObject> {
        let close = |o: &TrackObject| {
            let (cx, cy) = BBox::of(o).center();
            near.iter().any(|(x, y)| ((cx - x).powi(2) + (cy - y).powi(2)).sqrt() <= LOOK_DISTANCE)
        };
        let found = {
            let model = Some(&self.look).filter(|l| l.ready())?;
            objects
                .iter()
                .filter(|o| o.id != self.target_id && o.label == self.label && alone(o, objects) && close(o))
                .filter_map(|o| {
                    let look = o.look.as_deref()?;
                    let was_other = self.others.contains(&o.id);
                    let changed = self
                        .others_look
                        .get(&o.id)
                        .is_some_and(|old| similarity(look, old) < LOOK_DIFFERENT);
                    (!was_other || changed).then(|| (o, model.like_obj(o).unwrap_or(0.0)))
                })
                .filter(|(_, s)| *s >= LOOK_SAME)
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(o, _)| o)
        };
        if found.is_none() {
            self.switch_to = None;
        }
        found
    }

    /// Cuenta un cuadro más en que `candidate` se ve como ella; lo devuelve
    /// cuando ya van `LOOK_CONFIRM` seguidos.
    fn confirm<'a>(&mut self, candidate: &'a TrackObject) -> Option<&'a TrackObject> {
        let count = match self.switch_to {
            Some((id, n)) if id == candidate.id => n + 1,
            _ => 1,
        };
        self.switch_to = Some((candidate.id, count));
        (count >= LOOK_CONFIRM).then_some(candidate)
    }

    /// Aprende la ropa de cada uno con los cuadros en que no se tapa con
    /// nadie: la de ella mientras siga viéndose como ella, y la de los demás
    /// mientras no se vean como ella (así no se confunde cuál era cuál).
    fn learn_looks(&mut self, objects: &[TrackObject], now: Instant) {
        // Si alguien más se ve como ella, quizá les cambiaron los números:
        // no se aprende una vista nueva.
        let lookalike = objects.iter().any(|o| {
            o.id != self.target_id
                && o.label == self.label
                && self.look.ready()
                && self.look.like_obj(o).is_some_and(|v| v >= LOOK_SAME)
        });
        let nobody_near = self.near.values().all(|t| now.duration_since(*t) > CROSS_MEMORY);
        let safe = !lookalike && nobody_near && now.duration_since(self.id_since) >= CROSS_MEMORY;
        for o in objects.iter().filter(|o| o.label == self.label && alone(o, objects)) {
            if o.id == self.target_id {
                let Some(look) = self.look.best(o) else { continue };
                if self.look.learn(look, safe, now) {
                    log::info!(
                        "Se aprendió otra vista de la ropa de #{} (ya van {})",
                        self.target_id,
                        self.look.views.len()
                    );
                }
            } else {
                let Some(look) = o.look.as_deref() else { continue };
                let like_her = self.look.ready() && self.look.like_obj(o).is_some_and(|v| v >= LOOK_SAME);
                if !like_her {
                    self.others_look.insert(o.id, look.to_vec());
                }
            }
        }
    }

    /// Anota a los demás que se ven con ella: entre los que nunca son ella
    /// (salvo una caja repetida sobre la de ella, ver `DUPLICATE_IOU`), y
    /// cuándo estuvo cada uno cerca.
    fn note_others(&mut self, objects: &[TrackObject], target: &TrackObject, now: Instant) {
        for o in objects.iter().filter(|o| o.id != target.id) {
            if !duplicate(o, target) && !(o.label == target.label && same_body(o, target)) {
                self.others.insert(o.id);
            }
            if o.label == target.label && close(target, o) {
                self.near.insert(o.id, now);
            }
        }
        self.near.retain(|_, t| now.duration_since(*t) <= CROSS_MEMORY);
    }

    /// Una vez por segundo, en el log de depuración, cuánto se parece la
    /// ropa de cada uno a la de ella (con `*` los que se tapan con alguien):
    /// para ajustar `LOOK_SAME` y `LOOK_DIFFERENT` con video real.
    fn log_looks(&mut self, objects: &[TrackObject], now: Instant) {
        if !log::log_enabled!(log::Level::Debug)
            || self.look_logged_at.is_some_and(|t| now.duration_since(t) < Duration::from_secs(1))
        {
            return;
        }
        if !self.look.ready() {
            return;
        }
        let model = &self.look;
        let parts: Vec<String> = objects
            .iter()
            .filter(|o| o.label == self.label)
            .filter_map(|o| {
                let like = model.like_obj(o)?;
                let mark = if alone(o, objects) { "" } else { "*" };
                Some(format!("#{}{} {:.2}", o.id, mark, like))
            })
            .collect();
        log::debug!("Ropa parecida a #{}: {}", self.target_id, parts.join(", "));
        self.look_logged_at = Some(now);
    }

    /// Hacia dónde mover la cámara para centrar a la persona, o `None` si ya
    /// está bien encuadrada (o hay que esperar a que el video se ponga al día).
    fn desired_motion(&mut self, now: Instant) -> Option<Motion> {
        let (ex, ey) = self.predicted_error(now);
        let (vx, vy) = self.person_velocity();
        let ((px, py), (wx, wy)) = self.pace();
        let (kx, ky) = self.image_per_unit();
        let (dead_x, dead_y) = (self.guide.w / 2.0, self.guide.h / 2.0);

        let (moving_x, moving_y) = match self.sent {
            Sent::Moving(m) => {
                let (pan, tilt) = motion_units(m);
                let dir = |u: f32| (u != 0.0).then_some(u > 0.0);
                (dir(pan), dir(tilt))
            }
            _ => (None, None),
        };
        let (current_x, current_y) = match self.sent {
            Sent::Moving(m) => (moving_x.map(|_| m.pan_speed), moving_y.map(|_| m.tilt_speed)),
            _ => (None, None),
        };
        // Acercándose al centro, cuánto falta se cuenta por lo que giró.
        let ex = moving_x.and(self.nudge_remaining(0, now)).unwrap_or(ex);
        let ey = moving_y.and(self.nudge_remaining(1, now)).unwrap_or(ey);
        let horiz = self.axis(
            0,
            Axis {
                error: ex,
                velocity: vx,
                pace: px,
                walk_speed: wx,
                walking: self.walking[0],
                dead: dead_x,
                stop: (dead_x / 2.0).min(STOP_X),
                centered: (dead_x / 2.0).min(STOP_X).min(CENTERED_X),
                rest_error: self.rest_error(0, now),
                image_per_unit: kx,
                max_speed: MAX_SPEED_PAN,
                current: current_x,
            },
            moving_x,
            now,
        );
        let mut tilt = Axis {
            error: ey,
            velocity: vy,
            pace: py,
            walk_speed: wy,
            walking: self.walking[1],
            dead: dead_y,
            stop: (dead_y / 2.0).min(STOP_Y),
            centered: (dead_y / 2.0).min(STOP_Y).min(CENTERED_Y),
            rest_error: self.rest_error(1, now),
            image_per_unit: ky,
            max_speed: MAX_SPEED_TILT,
            current: current_y,
        };
        // La cabeza manda: si quedó más de HEAD_SLACK por encima de la
        // línea, o la cámara ya sube por ella y todavía no llega, se mueve
        // por la cabeza, sin la zona muerta del cuadro guía. Si no, por el
        // pecho, pero sin bajar tanto que la pase por encima (tampoco al
        // acercarla al centro con la cámara quieta).
        if let Some(head) = self.head(now) {
            tilt.rest_error = tilt.rest_error.map(|r| r.min(r - head.gap));
            let going_up = moving_y == Some(false);
            if head.error < -HEAD_SLACK || (going_up && head.error < -HEAD_STOP) {
                tilt = Axis {
                    error: head.error,
                    velocity: if head.cut { 0.0 } else { vy },
                    pace: 0.0,
                    walk_speed: 0.0,
                    walking: false,
                    dead: HEAD_SLACK,
                    stop: HEAD_STOP,
                    ..tilt
                };
            } else {
                tilt.error = tilt.error.min(head.error);
            }
        }
        let vert = self.axis(1, tilt, moving_y, now);

        let direction = match (horiz.map(|h| h.0), vert.map(|v| v.0)) {
            (None, None) => return None,
            (Some(true), None) => PtzDirection::Right,
            (Some(false), None) => PtzDirection::Left,
            (None, Some(true)) => PtzDirection::Down,
            (None, Some(false)) => PtzDirection::Up,
            (Some(true), Some(true)) => PtzDirection::DownRight,
            (Some(true), Some(false)) => PtzDirection::UpRight,
            (Some(false), Some(true)) => PtzDirection::DownLeft,
            (Some(false), Some(false)) => PtzDirection::UpLeft,
        };
        // El eje que no se mueve lleva velocidad fija: la cámara lo ignora y
        // así un temblor en ese eje no cuenta como orden nueva.
        Some(Motion {
            direction,
            pan_speed: horiz.map_or(1, |h| h.1),
            tilt_speed: vert.map_or(1, |v| v.1),
        })
    }

    /// Qué hacer con un eje, y si queda centrando: empieza cuando arranca
    /// quieto (y al empezar a seguir o con un cuadro guía nuevo); termina cuando, quieto y con el video al día, el promedio de
    /// los cuadros muestra el punto justo al centro, o tras `MAX_NUDGES`
    /// acercamientos. Lo que se estima que camina no cuenta para terminar: si
    /// el video llega más tarde de lo calculado, al parar la imagen todavía
    /// se corre y parece que la persona camina.
    fn axis(&mut self, i: usize, a: Axis, moving: Option<bool>, now: Instant) -> Option<(bool, u8)> {
        let settling = self.settling(i, now);
        let centering = self.centering[i];
        let command = axis_command(a, moving, centering, settling);
        self.walking[i] = match (moving, command) {
            (None, Some((positive, _))) => a.pace.abs() >= PACE_MIN && (a.pace > 0.0) == positive,
            (Some(_), Some(_)) => self.walking[i],
            (_, None) => false,
        };
        if a.rest_error.is_some() {
            self.last_rest[i] = a.rest_error;
        }
        // Ya centrado y quieto: si se queda lejos del centro sin caminar, a
        // centrarla otra vez (ver `RECENTER_X`).
        let far = if i == 0 { RECENTER_X } else { RECENTER_Y };
        let drifted = moving.is_none()
            && centering.is_none()
            && command.is_none()
            && !settling
            && a.pace.abs() < PACE_MIN
            && a.error.abs() <= a.dead
            // En alto, con la caja cortada arriba o abajo el pecho que se ve
            // cambia al girar (y manda la cabeza): no hay un centro fijo.
            && (i == 0 || !self.box_cut())
            && a.rest_error.is_some_and(|r| {
                r.abs() > far.max(a.centered) && self.gave_up_at[i].map_or(true, |g| (r - g).abs() > far)
            });
        self.drift_since[i] = if drifted { Some(self.drift_since[i].unwrap_or(now)) } else { None };
        if self.drift_since[i].is_some_and(|t| now.duration_since(t) >= RECENTER_AFTER) {
            let eje = if i == 0 { "pan" } else { "tilt" };
            log::debug!("Se quedó lejos del centro ({eje}): a centrarla otra vez");
            self.drift_since[i] = None;
            self.centering[i] = Some(Centering::START);
            return command;
        }
        if moving.is_none() {
            let nudge = nudge_error(&a, centering, settling);
            let centered = a.rest_error.is_some_and(|r| r.abs() <= a.centered);
            self.centering[i] = match (command, centering, nudge) {
                (Some(_), Some(c), Some(rest)) => {
                    let eje = if i == 0 { "pan" } else { "tilt" };
                    log::debug!("Acerca al centro ({eje}, vez {}): faltaba {rest:+.3}", c.nudges + 1);
                    Some(Centering { nudges: c.nudges + 1, nudge: Some((now, rest)) })
                }
                (Some(_), ..) => Some(Centering { nudges: 0, nudge: None }),
                (None, Some(c), _) if !settling && (centered || c.nudges >= MAX_NUDGES) => {
                    self.gave_up_at[i] = if centered { None } else { a.rest_error.or(self.last_rest[i]) };
                    None
                }
                (None, c, _) => c.map(|c| Centering { nudge: None, ..c }),
            };
        }
        command
    }

    /// Durante un acercamiento al centro, cuánto le falta en un eje: lo que
    /// faltaba al empezar menos lo que giró la cámara desde entonces (hasta
    /// que pararía si se lo pidiera ahora). Con la mitad del margen de
    /// calibración: con todo, paraba mucho antes; sin él, en una cámara que
    /// corre la imagen más que la medida se pasaba y tenía que volver.
    fn nudge_remaining(&self, axis: usize, now: Instant) -> Option<f32> {
        let (started, rest) = self.centering[axis]?.nudge?;
        let (pan, tilt) = self.turned_between(started, now + STOP_DELAY);
        let k = NUDGE_MARGIN * image_per_unit(self.zoom.unwrap_or(FALLBACK_ZOOM));
        Some(if axis == 0 { rest - k * pan } else { rest - k * TILT_IMAGE_RATIO * tilt })
    }

    /// Distancia del punto de mira al centro del cuadro guía en un eje, en
    /// promedio en los cuadros de los últimos `CENTER_AVERAGE` tomados con
    /// ese eje ya quieto. `None` si todavía no hay suficientes.
    fn rest_error(&self, axis: usize, now: Instant) -> Option<f32> {
        let from = now.checked_sub(FRAME_AGE + CENTER_AVERAGE)?;
        let still = self.axis_stopped_at[axis].map(|t| t + STILL_AFTER);
        let (gx, gy) = self.guide.center();
        let values: Vec<f32> = self
            .samples
            .iter()
            .filter(|(t, ..)| *t >= from && still.map_or(true, |s| *t >= s))
            .map(|&(_, x, y)| if axis == 0 { x - gx } else { y - gy })
            .collect();
        (values.len() >= CENTER_MIN_FRAMES).then(|| values.iter().sum::<f32>() / values.len() as f32)
    }

    /// Cuánto le falta a la persona para estar centrada (fracción del cuadro,
    /// positivo a la derecha y abajo) cuando la próxima orden haga efecto: lo
    /// que muestra el cuadro menos lo que la cámara giró desde que se tomó.
    fn predicted_error(&self, now: Instant) -> (f32, f32) {
        let (ex, ey) = self.frame_error();
        let taken = now.checked_sub(FRAME_AGE).unwrap_or(now);
        let (pan, tilt) = self.turned_between(taken, now + MOVE_DELAY);
        let (kx, ky) = self.image_per_unit();
        let (vx, vy) = self.person_velocity();
        let ahead = (FRAME_AGE + MOVE_DELAY).as_secs_f32();
        (ex + vx * ahead - kx * pan, ey + vy * ahead - ky * tilt)
    }

    /// Distancia del punto de mira al centro del cuadro guía en el último
    /// cuadro (fracción del cuadro, positivo a la derecha y abajo).
    fn frame_error(&self) -> (f32, f32) {
        let (ax, ay) = self.aim_point();
        let (gx, gy) = self.guide.center();
        (ax - gx, ay - gy)
    }

    /// Para encuadrar la cabeza de una persona (ver `HEAD_LINE`); `None` con
    /// otros objetos.
    fn head(&self, now: Instant) -> Option<Head> {
        if self.label != "person" {
            return None;
        }
        let b = self.last_box;
        let cut = b.y <= TOP_EDGE;
        let top = if cut { -HEAD_UNSEEN } else { b.y };
        // Como `predicted_error`: lo que muestra el cuadro, lo que caminó y
        // lo que la cámara giró desde que se tomó.
        let taken = now.checked_sub(FRAME_AGE).unwrap_or(now);
        let (_, tilt) = self.turned_between(taken, now + MOVE_DELAY);
        let (_, ky) = self.image_per_unit();
        let vy = if cut { 0.0 } else { self.person_velocity().1 };
        let ahead = (FRAME_AGE + MOVE_DELAY).as_secs_f32();
        let (_, aim_y) = self.aim_point();
        let (_, gy) = self.guide.center();
        Some(Head {
            error: top + vy * ahead - ky * tilt - HEAD_LINE,
            gap: aim_y - top - (gy - HEAD_LINE),
            cut,
        })
    }

    /// Si la caja de la persona toca el borde de arriba o el de abajo.
    fn box_cut(&self) -> bool {
        let b = self.last_box;
        b.y <= TOP_EDGE || b.y + b.h >= 1.0 - TOP_EDGE
    }

    /// Dónde está el punto de mira en el último cuadro: el pecho de una
    /// persona, el centro de un objeto.
    fn aim_point(&self) -> (f32, f32) {
        let b = self.last_box;
        if self.label != "person" {
            return (b.x + b.w / 2.0, b.y + b.h / 2.0);
        }
        (self.body.center_x(b), b.y + b.h * PERSON_AIM_Y)
    }

    fn add_sample(&mut self, now: Instant) {
        let taken = now.checked_sub(FRAME_AGE).unwrap_or(now);
        // Un hueco (la taparon, salió del cuadro, el detector se atrasó): se
        // empieza de nuevo, recordando a qué velocidad iba.
        if self.samples.last().is_some_and(|(t, ..)| taken.duration_since(*t) > STOP_AFTER) {
            self.velocity_before = Some(self.person_velocity());
            self.pace_before = Some(self.pace());
            self.samples.clear();
        }
        let (ax, ay) = self.aim_point();
        self.samples.push((taken, ax, ay));
        while self.samples.first().is_some_and(|(t, ..)| taken.duration_since(*t) > PACE_WINDOW) {
            self.samples.remove(0);
        }
    }

    /// A qué velocidad se mueve la persona por la escena (fracción del
    /// cuadro por segundo): lo que se corrió en el cuadro más lo que giró la
    /// cámara mientras tanto, en los últimos `VELOCITY_WINDOW`, menos el
    /// temblor. Si no hay cuadros suficientes, la que llevaba antes de dejar
    /// de verse (o cero).
    fn person_velocity(&self) -> (f32, f32) {
        let shrink = |v: f32| v.signum() * (v.abs() - VELOCITY_DEADBAND).max(0.0);
        match self.fit_since(VELOCITY_WINDOW, VELOCITY_MIN_SPAN, VELOCITY_RECENT) {
            Some(fit) => {
                let (vx, vy) = fit.slower(self.image_per_unit());
                (shrink(vx), shrink(vy))
            }
            None => self.velocity_before.unwrap_or((0.0, 0.0)),
        }
    }

    /// Para acompañarla sin parar: (si sigue caminando, a qué velocidad, con
    /// el último segundo y contando lo girado con `PACE_TURN_SHARE`; y a qué
    /// velocidad ir). Ceros si no hay cuadros suficientes.
    ///
    /// Lo primero no mira el final de la ventana: cuando la cámara cambia de
    /// velocidad, la imagen también, y con lo girado contado a medias
    /// parecía que se detenía.
    ///
    /// Lo segundo es como `person_velocity`, pero con el último segundo
    /// (desde 0.3 s), sin restar el temblor (ya se sabe que camina), con
    /// `Fit::clearly_slower`, y contando lo girado tal como se midió, no con
    /// el margen de calibración: con el margen, mientras la cámara gira, quien
    /// se detuvo parece seguir caminando (0.3 de lo que gira), y la cámara
    /// seguía de largo. Va multiplicada por el margen porque así se pasa a
    /// velocidad de la cámara (que divide por él): la cámara gira lo que la
    /// persona camina, según lo medido.
    fn pace(&self) -> ((f32, f32), (f32, f32)) {
        if self.fit_since(PACE_WINDOW, VELOCITY_MIN_SPAN, STOPPING_RECENT).is_none() {
            if let Some(before) = self.pace_before {
                return before;
            }
        }
        let k = image_per_unit(self.zoom.unwrap_or(FALLBACK_ZOOM));
        let walking = self.fit_since(PACE_WINDOW, PACE_MIN_SPAN, STOPPING_RECENT).map_or((0.0, 0.0), |fit| {
            let share = PACE_TURN_SHARE * k;
            fit.all.scene((share, share * TILT_IMAGE_RATIO))
        });
        let speed = self.fit_since(PACE_WINDOW, VELOCITY_MIN_SPAN, STOPPING_RECENT).map_or((0.0, 0.0), |fit| {
            let (x, y) = fit.clearly_slower((k, k * TILT_IMAGE_RATIO));
            (CALIBRATION_MARGIN * x, CALIBRATION_MARGIN * y)
        });
        (walking, speed)
    }

    /// Cómo se movió la persona en los cuadros tomados en `window` hasta el
    /// último (al menos `VELOCITY_MIN_SAMPLES`, abarcando `min_span`
    /// segundos), y en los últimos `recent` segundos de ellos (al menos 3).
    fn fit_since(&self, window: Duration, min_span: f32, recent: f32) -> Option<Fit> {
        let last = self.samples.last()?.0;
        let from = self.samples.partition_point(|(t, ..)| last.duration_since(*t) > window);
        let s = &self.samples[from..];
        if s.len() < VELOCITY_MIN_SAMPLES || last.duration_since(s[0].0).as_secs_f32() < min_span {
            return None;
        }
        let recent = s.partition_point(|(t, ..)| last.duration_since(*t).as_secs_f32() > recent);
        Some(Fit { all: self.slopes(s), recent: self.slopes(&s[recent.min(s.len() - 3)..]) })
    }

    /// Pendientes (por segundo) de dónde se vio a la persona y de lo que giró
    /// la cámara, en estos cuadros.
    fn slopes(&self, s: &[(Instant, f32, f32)]) -> Slopes {
        let first = s[0].0;
        let at = |t: Instant| t.duration_since(first).as_secs_f32();
        let image: Vec<(f32, f32, f32)> = s.iter().map(|&(t, x, y)| (at(t), x, y)).collect();
        let turn: Vec<(f32, f32, f32)> = s
            .iter()
            .map(|&(t, ..)| {
                let (pan, tilt) = self.turned_between(first, t);
                (at(t), pan, tilt)
            })
            .collect();
        Slopes { image: slope(&image), turn: slope(&turn) }
    }

    /// Fracción del cuadro (ancho, alto) que se corre la imagen por cada
    /// unidad de pan y de tilt con el zoom actual, con el margen.
    fn image_per_unit(&self) -> (f32, f32) {
        let k = CALIBRATION_MARGIN * image_per_unit(self.zoom.unwrap_or(FALLBACK_ZOOM));
        (k, k * TILT_IMAGE_RATIO)
    }

    /// Unidades que giró la cámara (pan, tilt) entre `t0` y `t1`, según lo
    /// mandado y lo que tarda en tomar velocidad.
    fn turned_between(&self, t0: Instant, t1: Instant) -> (f32, f32) {
        let secs = |from: Instant, to: Instant| to.saturating_duration_since(from).as_secs_f32();
        let mut total = (0.0, 0.0);
        // Velocidad real al empezar cada tramo; lo guardado empieza quieto
        // (o lleva ya más de un segundo así, y la rampa no cuenta).
        let mut speed = (0.0, 0.0);
        for (i, e) in self.history.iter().enumerate() {
            let end = self.history.get(i + 1).map_or(t1, |next| next.from);
            let (a, b) = (secs(e.from, t0), secs(e.from, end.min(t1)));
            if b > a {
                total.0 += ramp_distance(speed.0, e.pan, b) - ramp_distance(speed.0, e.pan, a);
                total.1 += ramp_distance(speed.1, e.tilt, b) - ramp_distance(speed.1, e.tilt, a);
            }
            let len = secs(e.from, end);
            speed = (ramp_speed(speed.0, e.pan, len), ramp_speed(speed.1, e.tilt, len));
        }
        total
    }

    fn settling(&self, axis: usize, now: Instant) -> bool {
        self.axis_stopped_at[axis].is_some_and(|t| now.duration_since(t) < SETTLE)
    }

    /// Anota una orden mandada: cuándo hará efecto y qué ejes se detuvieron.
    fn mark_sent(&mut self, sent: Sent, now: Instant) {
        let before = match self.sent {
            Sent::Moving(m) => axes(m.direction),
            _ => (false, false),
        };
        let (after, effective) = match sent {
            Sent::Moving(m) => {
                let (pan, tilt) = motion_units(m);
                (axes(m.direction), Effective { from: now + MOVE_DELAY, pan, tilt })
            }
            _ => ((false, false), Effective { from: now + STOP_DELAY, pan: 0.0, tilt: 0.0 }),
        };
        if before.0 && !after.0 {
            self.axis_stopped_at[0] = Some(now);
            self.walking[0] = false;
        }
        if before.1 && !after.1 {
            self.axis_stopped_at[1] = Some(now);
            self.walking[1] = false;
        }
        // Una orden nueva reemplaza a la que todavía no hacía efecto.
        while self.history.last().is_some_and(|last| last.from >= effective.from) {
            self.history.pop();
        }
        self.history.push(effective);
        if let Some(cutoff) = now.checked_sub(HISTORY_KEEP) {
            while self.history.len() >= 2 && self.history[1].from <= cutoff {
                self.history.remove(0);
            }
        }
        self.sent = sent;
        self.last_sent_at = Some(now);
    }

    fn send(&mut self, desired: Option<Motion>, now: Instant, step: &mut Step) {
        match desired {
            None => {
                if self.sent != Sent::Stopped {
                    step.commands.push(Command::Stop);
                    self.mark_sent(Sent::Stopped, now);
                }
            }
            Some(m) => {
                let since = self.last_sent_at.map(|t| now.duration_since(t));
                let due = match self.sent {
                    Sent::Moving(cur) if cur == m => since.map_or(true, |s| s >= RESEND_EVERY),
                    Sent::Moving(_) => since.map_or(true, |s| s >= MIN_INTERVAL),
                    _ => true,
                };
                if due {
                    step.commands.push(Command::Move(m));
                    self.mark_sent(Sent::Moving(m), now);
                }
            }
        }
    }
}

/// Cuánto se corrió la persona por el cuadro y cuánto giró la cámara, por
/// segundo.
#[derive(Debug, Clone, Copy)]
struct Slopes {
    image: (f32, f32),
    turn: (f32, f32),
}

impl Slopes {
    /// Velocidad por la escena, si cada unidad girada corre la imagen `k`.
    fn scene(&self, k: (f32, f32)) -> (f32, f32) {
        (self.image.0 + k.0 * self.turn.0, self.image.1 + k.1 * self.turn.1)
    }
}

/// Cómo se movió la persona en una ventana de cuadros y en su final.
#[derive(Debug, Clone, Copy)]
struct Fit {
    all: Slopes,
    recent: Slopes,
}

impl Fit {
    /// Velocidad por la escena (ver `Slopes::scene`): la más lenta entre la
    /// de la ventana y la de su final, y cero si no van para el mismo lado.
    fn slower(&self, k: (f32, f32)) -> (f32, f32) {
        let (all, recent) = (self.all.scene(k), self.recent.scene(k));
        let pick = |a: f32, r: f32| if a * r <= 0.0 { 0.0 } else { a.signum() * a.abs().min(r.abs()) };
        (pick(all.0, recent.0), pick(all.1, recent.1))
    }

    /// Velocidad por la escena: la de la ventana, o la de su final si es
    /// claramente más lenta (`RECENT_NOISE`; cero si va para el otro lado).
    fn clearly_slower(&self, k: (f32, f32)) -> (f32, f32) {
        let (all, recent) = (self.all.scene(k), self.recent.scene(k));
        let pick = |a: f32, r: f32| {
            if (a - r) * a.signum() <= RECENT_NOISE {
                a
            } else if a * r <= 0.0 {
                0.0
            } else {
                r
            }
        };
        (pick(all.0, recent.0), pick(all.1, recent.1))
    }
}

/// La cabeza de una persona, para encuadrarla (ver `HEAD_LINE`).
#[derive(Debug, Clone, Copy)]
struct Head {
    /// Cuánto le falta a lo de arriba de la caja para quedar en `HEAD_LINE`
    /// cuando la orden haga efecto (negativo: está más arriba).
    error: f32,
    /// Cuánto más le falta al pecho que a la cabeza (para pasar a la cabeza
    /// el promedio de los cuadros quietos, que se toma del pecho).
    gap: f32,
    /// Si la caja llega al borde de arriba (la cabeza está fuera).
    cut: bool,
}

/// Lo que se sabe de un eje para decidir cómo moverlo.
#[derive(Debug, Clone, Copy)]
struct Axis {
    /// Distancia al centro cuando la orden haga efecto (fracción del cuadro).
    error: f32,
    /// Velocidad de la persona (fracción del cuadro por segundo).
    velocity: f32,
    /// Si camina: a qué velocidad, contada para no confundir a quien está
    /// quieta (ver `PACE_TURN_SHARE`), para saber al arrancar si la acompaña...
    pace: f32,
    /// ...y a qué velocidad acompañarla.
    walk_speed: f32,
    /// Si arrancó porque caminaba hacia ese lado (ver `Follow::walking`).
    walking: bool,
    /// Hasta dónde puede alejarse sin mover la cámara (medio cuadro guía).
    dead: f32,
    /// Ya en movimiento, a qué distancia del centro se detiene.
    stop: f32,
    /// A esta distancia del centro ya está centrado.
    centered: f32,
    /// Distancia al centro en promedio con el eje quieto, si se sabe.
    rest_error: Option<f32>,
    image_per_unit: f32,
    max_speed: u8,
    /// La velocidad VISCA a la que ya gira este eje, si gira.
    current: Option<u8>,
}

/// Un eje que todavía no deja el punto justo al centro: después de moverse,
/// al empezar a seguir y al cambiar el cuadro guía.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Centering {
    /// Acercamientos hechos desde que empezó a centrar.
    nudges: u8,
    /// Si lo que está girando ahora es un acercamiento: cuándo empezó y
    /// cuánto faltaba (promedio de los cuadros quietos).
    nudge: Option<(Instant, f32)>,
}

impl Centering {
    const START: Self = Self { nudges: 0, nudge: None };
}

/// Si un eje debe moverse: (hacia el lado positivo, velocidad VISCA).
/// `moving` es el sentido en que ya gira (positivo o no), si gira, y
/// `centering` si se movió y todavía no deja el punto justo al centro.
/// Histéresis: un eje quieto arranca solo cuando el punto sale del cuadro
/// guía; en movimiento sigue hasta dejarlo cerca del centro del cuadro, o
/// mientras la persona siga caminando hacia ese lado. Después, quieto y con
/// el video al día, lo acerca despacio hasta dejarlo justo al centro (ver
/// `nudge_error`). Recién detenido espera a que el video se ponga al día,
/// salvo que la persona ya esté lejos. Para cambiar de sentido, primero se
/// detiene. La velocidad es la de la persona más una corrección según la
/// distancia al centro.
fn axis_command(
    a: Axis,
    moving: Option<bool>,
    centering: Option<Centering>,
    settling: bool,
) -> Option<(bool, u8)> {
    if moving.is_none() {
        if let Some(r) = nudge_error(&a, centering, settling) {
            let units = GAIN * r.abs() / a.image_per_unit;
            return Some((r > 0.0, speed_for(units, a.max_speed)));
        }
    }
    // Acompaña a quien camina hacia donde ya gira, si arrancó porque
    // caminaba, mientras se la vea caminar. Dónde estará no se calcula con
    // esa velocidad (más pareja): era más suave, pero si el video llega más
    // tarde de lo calculado, con mucho zoom iba y venía.
    let walking_along = moving.is_some_and(|positive| {
        a.walking && a.walk_speed.abs() >= PACE_MIN && (a.walk_speed > 0.0) == positive
    });
    let e = a.error;
    let nudging = centering.is_some_and(|c| c.nudge.is_some());
    let limit = match moving {
        // Un acercamiento va despacio: puede parar más cerca sin pasarse.
        Some(_) if nudging => a.centered / 2.0,
        Some(_) => a.stop,
        None => a.dead,
    };
    let off = e.abs() > limit;
    if !off && !walking_along {
        return None;
    }
    if moving.is_none() && settling && e.abs() < SETTLE_UNLESS_BEYOND.max(a.dead + 0.1) {
        return None;
    }
    // Acompañándola va a su paso (sin restar el temblor: ya se sabe que
    // camina), y aunque esté dentro de lo que la deja quieta corrige un poco
    // hacia el centro, más rápido si se adelantó y más lento si se atrasó.
    let (velocity, correction) = match (off, walking_along) {
        (true, along) => (
            if along { a.walk_speed } else { a.velocity },
            e.signum() * (GAIN * e.abs() + BOOST * (e.abs() - BOOST_FROM).max(0.0)),
        ),
        (false, _) => (a.walk_speed, GAIN * e),
    };
    let image_speed = (velocity + correction).clamp(-MAX_IMAGE_SPEED, MAX_IMAGE_SPEED);
    if image_speed == 0.0 {
        return None;
    }
    // Nunca da la vuelta de una: primero para, y el video dirá si de verdad
    // se pasó (así un cálculo equivocado no la pone a ir y venir).
    if moving.is_some_and(|positive| (image_speed > 0.0) != positive) {
        return None;
    }
    // Acompañándola, si pide menos de la mitad de la velocidad 1 (con mucho
    // zoom, quien camina muy despacio), para: a 1 se le adelantaría.
    let units = image_speed.abs() / a.image_per_unit;
    if !off && units < units_per_s(1) / 2.0 {
        return None;
    }
    // Con mucho zoom puede pedir menos que la velocidad 1: va a 1 (si no,
    // arrancaría y pararía sin llegar nunca).
    // Acompañándola, sin saltar entre dos velocidades vecinas; acercándose
    // al centro (o alcanzándola), la justa, para no pasarse ni quedarse corta.
    let current = if walking_along { a.current } else { None };
    Some((image_speed > 0.0, held_speed(units, current, a.max_speed)))
}

/// Como `speed_for`, pero si el eje ya gira a `current` la conserva mientras
/// lo pedido no se acerque claramente a otra (ver `SPEED_HOLD`).
fn held_speed(units: f32, current: Option<u8>, max: u8) -> u8 {
    let ideal = speed_for(units, max);
    let Some(c) = current.filter(|c| *c != ideal) else { return ideal };
    let neighbor = if ideal > c { c + 1 } else { c - 1 };
    let (uc, un) = (units_per_s(c), units_per_s(neighbor));
    if (units - uc).abs() > SPEED_HOLD * (un - uc).abs() {
        ideal
    } else {
        c
    }
}

/// Si un eje quieto tiene que acercar el punto al centro: cuánto le falta,
/// en promedio en los cuadros con el eje quieto. Solo mientras centra
/// (después de moverse, al empezar a seguir, con un cuadro guía nuevo), con
/// el video al día, dentro del cuadro guía (si no, es un movimiento
/// normal), lejos de `centered` y si no hizo ya `MAX_NUDGES` acercamientos.
fn nudge_error(a: &Axis, centering: Option<Centering>, settling: bool) -> Option<f32> {
    let c = centering?;
    let r = a.rest_error?;
    (c.nudges < MAX_NUDGES && !settling && r.abs() > a.centered && a.error.abs() <= a.dead).then_some(r)
}

/// Pendiente (por segundo) de x y de y en puntos (t, x, y), por mínimos
/// cuadrados.
fn slope(points: &[(f32, f32, f32)]) -> (f32, f32) {
    let n = points.len() as f32;
    let mt = points.iter().map(|p| p.0).sum::<f32>() / n;
    let mx = points.iter().map(|p| p.1).sum::<f32>() / n;
    let my = points.iter().map(|p| p.2).sum::<f32>() / n;
    let var: f32 = points.iter().map(|p| (p.0 - mt).powi(2)).sum();
    if var <= 0.0 {
        return (0.0, 0.0);
    }
    let sx: f32 = points.iter().map(|p| (p.0 - mt) * (p.1 - mx)).sum();
    let sy: f32 = points.iter().map(|p| (p.0 - mt) * (p.2 - my)).sum();
    (sx / var, sy / var)
}

/// Unidades por segundo de cada eje que deja una orden (con signo).
fn motion_units(m: Motion) -> (f32, f32) {
    let (x, y): (f32, f32) = match m.direction {
        PtzDirection::Right => (1.0, 0.0),
        PtzDirection::Left => (-1.0, 0.0),
        PtzDirection::Down => (0.0, 1.0),
        PtzDirection::Up => (0.0, -1.0),
        PtzDirection::DownRight => (1.0, 1.0),
        PtzDirection::UpRight => (1.0, -1.0),
        PtzDirection::DownLeft => (-1.0, 1.0),
        PtzDirection::UpLeft => (-1.0, -1.0),
    };
    (x * units_per_s(m.pan_speed), y * units_per_s(m.tilt_speed))
}

/// Unidades por segundo de una velocidad VISCA (interpolando la tabla).
fn units_per_s(speed: u8) -> f32 {
    let v = f32::from(speed);
    let (first, last) = (SPEED_TABLE[0], SPEED_TABLE[SPEED_TABLE.len() - 1]);
    if v <= f32::from(first.0) {
        return first.1;
    }
    for pair in SPEED_TABLE.windows(2) {
        let ((v0, u0), (v1, u1)) = (pair[0], pair[1]);
        if v <= f32::from(v1) {
            return u0 + (u1 - u0) * (v - f32::from(v0)) / f32::from(v1 - v0);
        }
    }
    last.1
}

/// Desde qué velocidad acelera la cámara para llegar a `target` yendo a
/// `speed`: para frenar no hay rampa, y para dar la vuelta parte de quieta.
fn ramp_start(speed: f32, target: f32) -> f32 {
    if speed * target < 0.0 {
        0.0
    } else if target.abs() <= speed.abs() {
        target
    } else {
        speed
    }
}

/// Velocidad real `secs` segundos después de pedir `target` yendo a `speed`.
fn ramp_speed(speed: f32, target: f32, secs: f32) -> f32 {
    let start = ramp_start(speed, target);
    let gap = target - start;
    start + gap.signum() * (ACCEL * secs).min(gap.abs())
}

/// Unidades que gira en los primeros `secs` segundos después de pedir
/// `target` yendo a `speed`.
fn ramp_distance(speed: f32, target: f32, secs: f32) -> f32 {
    let start = ramp_start(speed, target);
    let gap = target - start;
    let ramp = (gap.abs() / ACCEL).min(secs);
    start * ramp + gap.signum() * ACCEL * ramp * ramp / 2.0 + target * (secs - ramp)
}

/// La velocidad VISCA que más se acerca a `units` por segundo.
fn speed_for(units: f32, max: u8) -> u8 {
    (1..=max)
        .min_by(|a, b| (units_per_s(*a) - units).abs().total_cmp(&(units_per_s(*b) - units).abs()))
        .unwrap_or(1)
}

/// Anchos de cuadro por unidad de pan con este zoom (sin margen),
/// interpolando la tabla en escala logarítmica.
/// Fracción del cuadro (ancho, alto) por unidad de pan y de tilt con este
/// zoom, con el margen de calibración: lo que usa la calibración con la
/// cámara fija para decir sus errores en palabras del cuadro.
pub fn frame_per_unit(zoom: Option<u16>) -> (f32, f32) {
    let k = CALIBRATION_MARGIN * image_per_unit(zoom.unwrap_or(FALLBACK_ZOOM));
    (k, k * TILT_IMAGE_RATIO)
}

fn image_per_unit(zoom: u16) -> f32 {
    let t = &ZOOM_IMAGE_PER_UNIT;
    if zoom <= t[0].0 {
        return t[0].1;
    }
    for pair in t.windows(2) {
        let ((z0, k0), (z1, k1)) = (pair[0], pair[1]);
        if zoom <= z1 {
            let f = f32::from(zoom - z0) / f32::from(z1 - z0);
            return (k0.ln() + f * (k1.ln() - k0.ln())).exp();
        }
    }
    t[t.len() - 1].1
}

/// El zoom con que la imagen se corre `k` anchos de cuadro por unidad de pan
/// (lo inverso de `image_per_unit`): con `k` más chico, más abierto.
fn zoom_for(k: f32) -> u16 {
    let (mut lo, mut hi) = (ZOOM_IMAGE_PER_UNIT[0].0, ZOOM_IMAGE_PER_UNIT[ZOOM_IMAGE_PER_UNIT.len() - 1].0);
    if k <= image_per_unit(lo) {
        return lo;
    }
    if k >= image_per_unit(hi) {
        return hi;
    }
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if image_per_unit(mid) < k {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Qué ejes mueve una dirección: (pan, tilt).
fn axes(d: PtzDirection) -> (bool, bool) {
    match d {
        PtzDirection::Left | PtzDirection::Right => (true, false),
        PtzDirection::Up | PtzDirection::Down => (false, true),
        _ => (true, true),
    }
}

// ---------------------------------------------------------------------------

/// Estado que ve la interfaz (evento "follow-state" y `get_follow_state`).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FollowState {
    pub camera_slug: String,
    /// "following", "searching", "waiting" (se perdió y se la espera),
    /// "aiming" (va hacia quien se tocó en la vista general) o "idle".
    pub state: &'static str,
    pub target_id: Option<u32>,
    /// Por qué se dejó de seguir, cuando `state` es "idle".
    pub reason: Option<String>,
    /// Si la PTZ va adonde la ve la cámara fija.
    pub guided: bool,
    /// Su número en la vista general, si se sabe.
    pub overview_id: Option<u32>,
    /// Siguiendo a un grupo: los números de quienes lo forman (si no, vacío).
    pub group: Vec<u32>,
}

impl FollowState {
    fn idle(slug: &str, reason: Option<String>) -> Self {
        Self {
            camera_slug: slug.to_string(),
            state: "idle",
            target_id: None,
            reason,
            guided: false,
            overview_id: None,
            group: Vec::new(),
        }
    }
}

/// Dónde está la PTZ según ella misma, y cuándo contestó.
type Position = ((i16, i16), Instant);

struct Slot {
    ip: String,
    port: u16,
    follow: Follow,
    last_frame: Instant,
    zoom_asked: Instant,
    position: Option<Position>,
    position_asked: Instant,
    /// Quién es ella en la vista general.
    link: Link,
    /// La última posición que se mandó yendo hacia ella con la cámara fija.
    guide_sent: Option<((i16, i16), Instant)>,
    /// Si se sigue a un grupo (ver `group.rs`), y su zoom.
    group: Option<Group>,
    /// Quiénes son las del grupo en la vista general.
    group_link: Vec<u32>,
    group_zoom: GroupZoom,
}

/// La PTZ va hacia quien el operador tocó en la vista general.
struct Aim {
    ip: String,
    port: u16,
    overview_id: u32,
    lost_preset: Option<u8>,
    guide: Guide,
    sent: ((i16, i16), Instant),
    since: Instant,
    position: Option<Position>,
    /// La respuesta anterior a `position`: si las dos dicen lo mismo, la
    /// cámara ya no se mueve (llegó, aunque no justo a lo pedido).
    before: Option<Position>,
    position_asked: Instant,
}

/// La cámara fija: si está activa, lo último que vio y la calibración de
/// cada PTZ (por slug).
#[derive(Default)]
struct OverviewState {
    enabled: bool,
    seen: Option<(Instant, Vec<TrackObject>)>,
    calibrations: HashMap<String, Calibration>,
}

impl OverviewState {
    /// La calibración de esta PTZ, si la cámara fija está activa.
    fn calibration(&self, slug: &str) -> Option<&Calibration> {
        self.calibrations.get(slug).filter(|_| self.enabled)
    }

    /// Lo que ve ahora, si es reciente.
    fn objects(&self, now: Instant) -> Option<&[TrackObject]> {
        self.seen
            .as_ref()
            .filter(|(at, _)| now.duration_since(*at) <= OVERVIEW_FRESH)
            .map(|(_, o)| o.as_slice())
    }

    /// Adónde apuntar la PTZ `slug` para ver a `id` de la vista general.
    fn aim_at(&self, slug: &str, id: u32, now: Instant) -> Option<(i16, i16)> {
        let cal = self.calibration(slug)?;
        let o = self.objects(now)?.iter().find(|o| o.id == id)?;
        let (x, y) = overview::ground(o);
        Some(cal.aim(x, y))
    }
}

/// Si la cámara llegó a `target`: la posición quedó cerca, o dejó de
/// cambiar (entre la respuesta anterior y esta), o, sin respuestas, ya pasó
/// un rato.
fn arrived(target: (i16, i16), sent_at: Instant, position: Option<Position>, before: Option<Position>, now: Instant) -> bool {
    let close = |p: (i16, i16)| {
        (i32::from(p.0) - i32::from(target.0)).abs() <= ARRIVED_UNITS
            && (i32::from(p.1) - i32::from(target.1)).abs() <= ARRIVED_UNITS
    };
    match position.filter(|(_, at)| *at > sent_at + POSITION_AFTER_STOP) {
        Some((p, _)) => close(p) || before.is_some_and(|(b, at)| at > sent_at + POSITION_AFTER_STOP && b == p),
        None => now.duration_since(sent_at) >= GUIDE_ASSUME_ARRIVED,
    }
}

#[derive(Default)]
struct Inner {
    /// slug -> seguimiento activo
    follows: HashMap<String, Slot>,
    /// slug -> (cuándo, objetos del último cuadro), para poder empezar a
    /// seguir el número que el operador tocó.
    latest: HashMap<String, (Instant, Vec<TrackObject>)>,
    /// slug -> número -> (cuándo se vio por última vez, su caja). Para que
    /// un toque sobre alguien que el detector no vio justo en el último
    /// cuadro (lo tapa el púlpito, poca confianza un instante) igual lo
    /// tome: la caja en pantalla puede ser de hace unos cuadros (José,
    /// 2026-12-20: «no me sigue hasta que aprieto dos, tres y cuatro veces»).
    seen: HashMap<String, HashMap<u32, (Instant, TrackObject)>>,
    overview: OverviewState,
    /// slug -> la PTZ va hacia quien se tocó en la vista general.
    aims: HashMap<String, Aim>,
    /// slug -> segundos sin verla antes del plano seguro, elegidos en la
    /// interfaz (si no, `LOST_AFTER`).
    lost_after: HashMap<String, u64>,
    /// Cámaras con el enfoque «Fijo» (manual): cuando la app termina de
    /// mover el zoom, enfoca una vez (`refocus_after_zoom`).
    fixed_focus: HashSet<String>,
}

/// Cuánto se recuerda la caja de alguien que dejó de verse, para que un
/// toque sobre ella todavía la tome (ver `Inner::seen`).
const CLICK_MEMORY: Duration = Duration::from_millis(1500);

/// Los objetos del último cuadro y, si `id` no está pero se vio hace menos
/// de `CLICK_MEMORY`, su última caja (salvo que alguien del cuadro la tape
/// casi entera: es ella con otro número, y el seguimiento lo notará).
fn with_recent(
    objects: &[TrackObject],
    seen: Option<&HashMap<u32, (Instant, TrackObject)>>,
    id: u32,
    now: Instant,
) -> Vec<TrackObject> {
    let mut out = objects.to_vec();
    if out.iter().any(|o| o.id == id) {
        return out;
    }
    if let Some((_, o)) = seen.and_then(|s| s.get(&id)).filter(|(at, _)| now.duration_since(*at) < CLICK_MEMORY) {
        if let Some(same) = out.iter().find(|x| duplicate(x, o)).map(|x| x.id) {
            log::info!("Se tocó a #{id}, que ahora se ve como #{same}");
            let mut o = o.clone();
            o.id = id;
            out.retain(|x| x.id != same);
            out.push(o);
        } else {
            out.push(o.clone());
        }
    }
    out
}

/// Cuánto esperar después de parar el zoom para enfocar: que la lente
/// termine de frenar.
const REFOCUS_AFTER_ZOOM: Duration = Duration::from_millis(400);

/// Con el enfoque fijo, el zoom deja la imagen desenfocada: enfoca una vez
/// cuando termina, sin volver al automático (que se pondría a buscar).
fn refocus_after_zoom(inner: &Inner, slug: &str, ip: &str, port: u16) {
    if !inner.fixed_focus.contains(slug) {
        return;
    }
    let (ip, port) = (ip.to_string(), port);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(REFOCUS_AFTER_ZOOM).await;
        send(&ip, port, &focus_snap()).await;
    });
}

#[derive(Clone)]
pub struct AutoTracker {
    app: AppHandle,
    /// Mutex de tokio: se sostiene mientras se mandan las órdenes VISCA, así
    /// un "Soltar" no se cuela entre un cálculo y su envío.
    inner: Arc<Mutex<Inner>>,
}

impl AutoTracker {
    pub fn new(app: AppHandle) -> Self {
        Self { app, inner: Arc::new(Mutex::new(Inner::default())) }
    }

    /// Mensajes del detector.
    pub async fn handle(&self, msg: &TrackerMessage) {
        match msg {
            TrackerMessage::Tracks { camera_slug, objects } if camera_slug == OVERVIEW_SLUG => {
                let now = Instant::now();
                let mut inner = self.inner.lock().await;
                inner.overview.seen = Some((now, objects.clone()));
                self.guide_all(&mut inner, now).await;
            }
            TrackerMessage::Tracks { camera_slug, objects } => {
                let now = Instant::now();
                let mut inner = self.inner.lock().await;
                inner.latest.insert(camera_slug.clone(), (now, objects.clone()));
                let seen = inner.seen.entry(camera_slug.clone()).or_default();
                seen.retain(|_, (at, _)| now.duration_since(*at) < CLICK_MEMORY);
                for o in objects.iter() {
                    seen.insert(o.id, (now, o.clone()));
                }
                if inner.aims.contains_key(camera_slug) {
                    self.finish_aim(&mut inner, camera_slug, objects, now).await;
                    return;
                }
                let Some(slot) = inner.follows.get_mut(camera_slug) else {
                    return;
                };
                slot.last_frame = now;
                if slot.group.is_some() {
                    self.group_frame(&mut inner, camera_slug, objects, now).await;
                    return;
                }
                let step = slot.follow.on_frame(objects, now);
                self.single_zoom(&mut inner, camera_slug, objects, now).await;
                self.apply(&mut inner, camera_slug, step).await;
                self.update_link(&mut inner, camera_slug, now);
            }
            TrackerMessage::Stopped { camera_slug } if camera_slug == OVERVIEW_SLUG => {
                self.inner.lock().await.overview.seen = None;
            }
            TrackerMessage::Stopped { camera_slug } => {
                let mut inner = self.inner.lock().await;
                inner.latest.remove(camera_slug);
                self.release_locked(&mut inner, camera_slug, Some("El detector se detuvo".into()))
                    .await;
            }
            _ => {}
        }
    }

    /// Llamar cada ~200 ms: detiene la cámara si dejaron de llegar cuadros, y
    /// le vuelve a preguntar el zoom.
    pub async fn tick(&self) {
        let now = Instant::now();
        let mut inner = self.inner.lock().await;
        let slugs: Vec<String> = inner.follows.keys().cloned().collect();
        for slug in slugs {
            let calibrated = inner.overview.calibration(&slug).is_some();
            let Some(slot) = inner.follows.get_mut(&slug) else { continue };
            let zooming = slot.follow.is_zooming() || slot.group_zoom.is_moving();
            let every = if zooming { ZOOM_POLL_ZOOMING } else { ZOOM_POLL_EVERY };
            if now.duration_since(slot.zoom_asked) >= every {
                slot.zoom_asked = now;
                self.ask_zoom(&slug, &slot.ip, slot.port);
            }
            if calibrated && now.duration_since(slot.position_asked) >= POSITION_POLL_EVERY {
                slot.position_asked = now;
                self.ask_position(&slug, &slot.ip, slot.port);
            }
            let step = slot.follow.on_tick(slot.last_frame, now);
            self.apply(&mut inner, &slug, step).await;
        }
        let aims: Vec<String> = inner.aims.keys().cloned().collect();
        for slug in aims {
            let Some(aim) = inner.aims.get_mut(&slug) else { continue };
            if now.duration_since(aim.since) >= AIM_GIVE_UP {
                let (ip, port) = (aim.ip.clone(), aim.port);
                inner.aims.remove(&slug);
                send(&ip, port, &pan_tilt_stop()).await;
                let reason = "No se vio a nadie al centro después de apuntar".to_string();
                log::info!("{reason} en {slug}");
                let _ = self.app.emit("follow-state", FollowState::idle(&slug, Some(reason)));
                continue;
            }
            if now.duration_since(aim.position_asked) >= POSITION_POLL_EVERY {
                aim.position_asked = now;
                self.ask_position(&slug, &aim.ip, aim.port);
            }
        }
        self.guide_all(&mut inner, now).await;
    }

    /// Pregunta la posición de pan y tilt sin esperar (como `ask_zoom`).
    fn ask_position(&self, slug: &str, ip: &str, port: u16) {
        let (me, slug, ip) = (self.clone(), slug.to_string(), ip.to_string());
        tauri::async_runtime::spawn(async move {
            match visca_client::inquire(&ip, port, &pan_tilt_inquiry(), POSITION_REPLY_TIMEOUT).await {
                Ok(reply) => match parse_pan_tilt_position(&reply) {
                    Some(p) => {
                        let mut inner = me.inner.lock().await;
                        let at = Instant::now();
                        if let Some(slot) = inner.follows.get_mut(&slug) {
                            slot.position = Some((p, at));
                        } else if let Some(aim) = inner.aims.get_mut(&slug) {
                            aim.before = aim.position.replace((p, at));
                        }
                    }
                    None => log::debug!("Respuesta de posición rara de {}: {:02x?}", slug, reply),
                },
                Err(e) => log::debug!("Sin posición de {}: {:#}", slug, e),
            }
        });
    }

    /// Con la PTZ quieta y ella centrada, quién es ella en la vista general.
    fn update_link(&self, inner: &mut Inner, slug: &str, now: Instant) {
        let Inner { follows, overview, .. } = inner;
        let (Some(slot), Some(cal), Some(objects)) =
            (follows.get_mut(slug), overview.calibration(slug), overview.objects(now))
        else {
            return;
        };
        let Some(still) = slot.follow.centered_since(now) else { return };
        let Some((position, at)) = slot.position else { return };
        if at < still + POSITION_AFTER_STOP || now.duration_since(at) > POSITION_FRESH {
            return;
        }
        let m = overview::who_is_there(cal, objects, position, slot.follow.turn_scale());
        if slot.link.update(m) {
            log::info!("En la vista general, #{} de {} es #{:?}", slot.follow.target_id(), slug, slot.link.id);
            self.emit_state(inner, slug);
        }
    }

    /// Para cada PTZ que la perdió: si la cámara fija la ve, ir hacia ella.
    async fn guide_all(&self, inner: &mut Inner, now: Instant) {
        let slugs: Vec<String> = inner.follows.keys().cloned().collect();
        for slug in slugs {
            self.guide(inner, &slug, now).await;
        }
        // Quien se tocó en la vista general camina: se le corrige la
        // posición.
        let aims: Vec<String> = inner.aims.keys().cloned().collect();
        for slug in aims {
            let Some(aim) = inner.aims.get(&slug) else { continue };
            let Some(target) = inner.overview.aim_at(&slug, aim.overview_id, now) else { continue };
            let (last, at) = aim.sent;
            let k = CALIBRATION_MARGIN * image_per_unit(FALLBACK_ZOOM);
            if moved_enough(last, target, (k, k * TILT_IMAGE_RATIO)) && now.duration_since(at) >= GUIDE_RESEND {
                let (ip, port) = (aim.ip.clone(), aim.port);
                send(&ip, port, &pan_tilt_absolute(GUIDE_SPEED.0, GUIDE_SPEED.1, target.0, target.1)).await;
                if let Some(aim) = inner.aims.get_mut(&slug) {
                    aim.sent = (target, now);
                }
            }
        }
    }

    async fn guide(&self, inner: &mut Inner, slug: &str, now: Instant) {
        let Some(slot) = inner.follows.get(slug) else { return };
        let follow = &slot.follow;
        let lost = follow.phase() != Phase::Following;
        let target = if slot.group.is_some() {
            // Un grupo: al medio de las que la cámara fija todavía ve.
            let seen: Vec<(i16, i16)> =
                slot.group_link.iter().filter_map(|&id| inner.overview.aim_at(slug, id, now)).collect();
            (!seen.is_empty()).then(|| {
                let n = seen.len() as i32;
                let pan = seen.iter().map(|p| i32::from(p.0)).sum::<i32>() / n;
                let tilt = seen.iter().map(|p| i32::from(p.1)).sum::<i32>() / n;
                (pan as i16, tilt as i16)
            })
        } else {
            slot.link.id.and_then(|id| inner.overview.aim_at(slug, id, now))
        };
        let guided = follow.is_guided();
        let Some(target) = target.filter(|_| lost) else {
            if guided {
                if let Some(slot) = inner.follows.get_mut(slug) {
                    slot.follow.set_guided(None, now);
                    slot.guide_sent = None;
                }
                self.emit_state(inner, slug);
            }
            return;
        };
        let k = follow.turn_scale();
        if !guided {
            // Todavía no: el seguimiento la busca solo, salvo que la cámara
            // fija diga que quedó fuera del cuadro (o hace rato que no se ve).
            let unseen = follow.unseen_for(now);
            let out_of_frame = slot.position.filter(|(_, at)| now.duration_since(*at) <= POSITION_FRESH).map(|(p, _)| {
                let off = offset(p, target, k);
                off.0 > GUIDE_OUT_OF_FRAME || off.1 > GUIDE_OUT_OF_FRAME
            });
            let go = match out_of_frame {
                Some(true) => unseen >= GUIDE_AFTER,
                _ => unseen >= GUIDE_BLIND_AFTER,
            };
            if !go {
                return;
            }
        }
        let resend = match slot.guide_sent {
            None => true,
            Some((last, at)) => moved_enough(last, target, k) && now.duration_since(at) >= GUIDE_RESEND,
        };
        let (ip, port) = (slot.ip.clone(), slot.port);
        if resend {
            log::debug!("{slug}: a la posición de la cámara fija {target:?}");
            send(&ip, port, &pan_tilt_absolute(GUIDE_SPEED.0, GUIDE_SPEED.1, target.0, target.1)).await;
        }
        let Some(slot) = inner.follows.get_mut(slug) else { return };
        if resend {
            slot.guide_sent = Some((target, now));
        }
        let (sent, at) = slot.guide_sent.unwrap_or((target, now));
        let there = !resend && arrived(sent, at, slot.position, None, now);
        slot.follow.set_guided(Some(there), now);
        if !guided {
            self.emit_state(inner, slug);
        }
    }

    /// Va hacia quien se tocó en la vista general: ya llegó, ¿quién quedó
    /// al centro?
    async fn finish_aim(&self, inner: &mut Inner, slug: &str, objects: &[TrackObject], now: Instant) {
        let Some(aim) = inner.aims.get(slug) else { return };
        let (target, at) = aim.sent;
        // Antes solo contaba llegar a menos de `ARRIVED_UNITS` de lo pedido:
        // si la cámara paraba un poco antes (o lo pedido quedaba fuera de su
        // recorrido), nunca "llegaba" y a los `AIM_GIVE_UP` se dejaba sin
        // seguir a nadie.
        if !arrived(target, at, aim.position, aim.before, now) {
            return;
        }
        let center = aim.guide.center();
        let Some(o) = overview::pick_near(objects, "person", center, |_| true) else { return };
        let aim = inner.aims.remove(slug).expect("está");
        let Some(mut follow) = Follow::start(objects, o.id, aim.lost_preset, now) else { return };
        follow.set_guide(aim.guide);
        if let Some(&s) = inner.lost_after.get(slug) {
            follow.set_lost_after(s);
        }
        log::info!("Apuntando con la cámara fija: en {slug} se sigue a #{} (#{} en la vista general)", o.id, aim.overview_id);
        self.ask_zoom(slug, &aim.ip, aim.port);
        inner.follows.insert(
            slug.to_string(),
            Slot {
                ip: aim.ip,
                port: aim.port,
                follow,
                last_frame: now,
                zoom_asked: now,
                position: aim.position,
                position_asked: aim.position_asked,
                link: Link::to(aim.overview_id),
                guide_sent: None,
                group: None,
                group_link: Vec::new(),
                group_zoom: GroupZoom::new(now),
            },
        );
        self.emit_state(inner, slug);
    }

    /// Activa o apaga la cámara fija (sin ella, el seguimiento es el de
    /// siempre).
    pub async fn set_overview_enabled(&self, enabled: bool) {
        let mut inner = self.inner.lock().await;
        inner.overview.enabled = enabled;
        if !enabled {
            inner.overview.seen = None;
        }
    }

    /// La calibración de una PTZ con la cámara fija (`None`: sin calibrar).
    pub async fn set_calibration(&self, slug: &str, cal: Option<Calibration>) {
        let mut inner = self.inner.lock().await;
        match cal {
            Some(c) => inner.overview.calibrations.insert(slug.to_string(), c),
            None => inner.overview.calibrations.remove(slug),
        };
    }

    /// Lo que ve ahora la cámara fija, si está activa.
    pub async fn overview_objects(&self) -> Option<Vec<TrackObject>> {
        let inner = self.inner.lock().await;
        inner.overview.objects(Instant::now()).map(<[TrackObject]>::to_vec)
    }

    /// Lleva la PTZ hacia quien se tocó en la vista general (`overview_id`)
    /// y, al llegar, sigue a quien quede al centro. Reemplaza a quien se
    /// siguiera.
    pub async fn aim(
        &self,
        camera: &Camera,
        overview_id: u32,
        lost_preset: Option<u8>,
        guide: Guide,
    ) -> Result<(), String> {
        if !camera.ptz_enabled {
            return Err("Esta cámara no tiene el PTZ habilitado.".into());
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().await;
        if inner.overview.calibration(&camera.slug).is_none() {
            return Err("Esta cámara no está calibrada con la cámara fija.".into());
        }
        let target = inner
            .overview
            .aim_at(&camera.slug, overview_id, now)
            .ok_or_else(|| "La cámara fija ya no ve a esa persona.".to_string())?;
        self.release_locked(&mut inner, &camera.slug, None).await;
        send(&camera.ip_address, camera.visca_port, &pan_tilt_absolute(GUIDE_SPEED.0, GUIDE_SPEED.1, target.0, target.1)).await;
        log::info!("{}: apuntando a #{} de la vista general, {target:?}", camera.slug, overview_id);
        inner.aims.insert(
            camera.slug.clone(),
            Aim {
                ip: camera.ip_address.clone(),
                port: camera.visca_port,
                overview_id,
                lost_preset,
                guide: guide.clamped(),
                sent: (target, now),
                since: now,
                position: None,
                before: None,
                position_asked: now,
            },
        );
        self.emit_state(&inner, &camera.slug);
        Ok(())
    }

    /// Pregunta el zoom sin esperar: la respuesta llega en otra tarea. Si la
    /// cámara no contesta, se sigue con el zoom que se tenía (o uno medio).
    fn ask_zoom(&self, slug: &str, ip: &str, port: u16) {
        let (me, slug, ip) = (self.clone(), slug.to_string(), ip.to_string());
        tauri::async_runtime::spawn(async move {
            match visca_client::inquire(&ip, port, &zoom_inquiry(), ZOOM_REPLY_TIMEOUT).await {
                Ok(reply) => match parse_zoom_position(&reply) {
                    Some(zoom) => {
                        if let Some(slot) = me.inner.lock().await.follows.get_mut(&slug) {
                            slot.follow.zoom_reply(zoom, Instant::now());
                        }
                    }
                    None => log::debug!("Respuesta de zoom rara de {}: {:02x?}", slug, reply),
                },
                Err(e) => log::debug!("Sin zoom de {}: {:#}", slug, e),
            }
        });
    }

    /// Empieza a seguir el número `track_id` en esta cámara. Reemplaza a
    /// quien se estuviera siguiendo.
    pub async fn follow(
        &self,
        camera: &Camera,
        track_id: u32,
        lost_preset: Option<u8>,
        guide: Guide,
    ) -> Result<(), String> {
        if !camera.ptz_enabled {
            return Err("Esta cámara no tiene el PTZ habilitado.".into());
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().await;
        let objects = match inner.latest.get(&camera.slug) {
            Some((at, objects)) if now.duration_since(*at) < Duration::from_secs(2) => objects,
            _ => return Err("El detector no está mandando imagen de esta cámara.".into()),
        };
        let objects = with_recent(objects, inner.seen.get(&camera.slug), track_id, now);
        let mut follow = Follow::start(&objects, track_id, lost_preset, now)
            .ok_or_else(|| "Esa persona ya no está en pantalla.".to_string())?;
        follow.set_guide(guide);
        if let Some(&s) = inner.lost_after.get(&camera.slug) {
            follow.set_lost_after(s);
        }
        log::info!("Siguiendo a #{} en {}", track_id, camera.slug);
        self.ask_zoom(&camera.slug, &camera.ip_address, camera.visca_port);
        // Si iba hacia alguien de la vista general, ahora sigue a este.
        inner.aims.remove(&camera.slug);
        inner.follows.insert(
            camera.slug.clone(),
            Slot {
                ip: camera.ip_address.clone(),
                port: camera.visca_port,
                follow,
                last_frame: now,
                zoom_asked: now,
                position: None,
                position_asked: now,
                link: Link::default(),
                guide_sent: None,
                group: None,
                group_link: Vec::new(),
                group_zoom: GroupZoom::new(now),
            },
        );
        self.emit_state(&inner, &camera.slug);
        Ok(())
    }

    /// Sigue a un grupo: encuadra a todas las de `ids` y mueve el zoom para
    /// que quepan (ver `group.rs`). Con un solo número es el seguimiento de
    /// siempre. Si ya se seguía a un grupo, conserva la ropa aprendida.
    pub async fn follow_group(
        &self,
        camera: &Camera,
        ids: &[u32],
        lost_preset: Option<u8>,
        guide: Guide,
    ) -> Result<(), String> {
        if let [id] = ids {
            return self.follow(camera, *id, lost_preset, guide).await;
        }
        if ids.is_empty() {
            self.release(&camera.slug, None).await;
            return Ok(());
        }
        if !camera.ptz_enabled {
            return Err("Esta cámara no tiene el PTZ habilitado.".into());
        }
        let now = Instant::now();
        let mut inner = self.inner.lock().await;
        let objects = match inner.latest.get(&camera.slug) {
            Some((at, objects)) if now.duration_since(*at) < Duration::from_secs(2) => objects.clone(),
            _ => return Err("El detector no está mandando imagen de esta cámara.".into()),
        };
        let previous = inner.follows.get(&camera.slug).and_then(|s| s.group.clone());
        let mut group = Group::start(&objects, ids, previous.as_ref(), now)
            .ok_or_else(|| "Esas personas ya no están en pantalla.".to_string())?;
        let union = group.update(&objects, now).union.ok_or_else(|| "Esas personas ya no están en pantalla.".to_string())?;
        let mut follow = Follow::start(std::slice::from_ref(&union), GROUP_ID, lost_preset, now).expect("la caja está");
        follow.set_guide(guide);
        if let Some(&s) = inner.lost_after.get(&camera.slug) {
            follow.set_lost_after(s);
        }
        log::info!("Siguiendo al grupo {:?} en {}", group.ids(), camera.slug);
        self.ask_zoom(&camera.slug, &camera.ip_address, camera.visca_port);
        inner.aims.remove(&camera.slug);
        // El zoom que el operador ya tocó en este seguimiento sigue siendo suyo.
        let mut zoom = GroupZoom::new(now);
        if let Some(old) = inner.follows.get(&camera.slug) {
            if old.group_zoom.is_moving() {
                send(&camera.ip_address, camera.visca_port, &zoom_stop()).await;
            }
            if old.group_zoom.is_manual() {
                zoom.manual(now);
            }
        }
        inner.follows.insert(
            camera.slug.clone(),
            Slot {
                ip: camera.ip_address.clone(),
                port: camera.visca_port,
                follow,
                last_frame: now,
                zoom_asked: now,
                position: None,
                position_asked: now,
                link: Link::default(),
                guide_sent: None,
                group: Some(group),
                group_link: Vec::new(),
                group_zoom: zoom,
            },
        );
        self.emit_state(&inner, &camera.slug);
        Ok(())
    }

    /// Un cuadro de una cámara que sigue a un grupo: la caja de todas va al
    /// seguimiento y el zoom se ajusta para que quepan.
    async fn group_frame(&self, inner: &mut Inner, slug: &str, objects: &[TrackObject], now: Instant) {
        let Some(slot) = inner.follows.get_mut(slug) else { return };
        let Some(group) = slot.group.as_mut() else { return };
        let frame = group.update(objects, now);
        if frame.changed {
            slot.follow.forget_motion();
            slot.group_zoom.unsettle(now);
        }
        let union: Vec<TrackObject> = frame.union.iter().cloned().collect();
        let step = slot.follow.on_frame(&union, now);
        let steady = slot.follow.phase() == Phase::Following && !slot.follow.is_guided();
        let order = slot.group_zoom.decide(frame.union.as_ref(), steady, slot.follow.guide_center().0, now);
        let (ip, port) = (slot.ip.clone(), slot.port);
        if let Some(order) = order {
            let bytes = match order {
                ZoomOrder::Wide(speed) => zoom_wide_speed(speed),
                ZoomOrder::Tele(speed) => zoom_tele_speed(speed),
                ZoomOrder::Stop => zoom_stop(),
            };
            log::debug!("{slug}: zoom del grupo {order:?}");
            send(&ip, port, &bytes).await;
            if order == ZoomOrder::Stop {
                refocus_after_zoom(inner, slug, &ip, port);
            }
        }
        self.apply(inner, slug, step).await;
        self.update_group_link(inner, slug, now);
        if frame.changed || frame.renumbered {
            self.emit_state(inner, slug);
        }
    }

    /// Siguiendo a una persona: abre el zoom si se le corta la cabeza y no
    /// cabe, y lo devuelve despacio al quedarse quieta (ver `group.rs`).
    async fn single_zoom(&self, inner: &mut Inner, slug: &str, objects: &[TrackObject], now: Instant) {
        let Some(slot) = inner.follows.get_mut(slug) else { return };
        let follow = &slot.follow;
        let target = objects.iter().find(|o| o.id == follow.target_id());
        // El zoom inteligente de esperarla (y de volver a ella) va primero.
        let steady = follow.phase() == Phase::Following && !follow.is_guided() && !follow.is_zooming();
        let order = slot.group_zoom.decide_single(target, steady, follow.is_moving(), follow.zoom(), now);
        if let Some(order) = order {
            let bytes = match order {
                ZoomOrder::Wide(speed) => zoom_wide_speed(speed),
                ZoomOrder::Tele(speed) => zoom_tele_speed(speed),
                ZoomOrder::Stop => zoom_stop(),
            };
            log::debug!("{slug}: zoom para que quepa {order:?}");
            send(&slot.ip, slot.port, &bytes).await;
            if order == ZoomOrder::Stop {
                let (ip, port) = (slot.ip.clone(), slot.port);
                refocus_after_zoom(inner, slug, &ip, port);
            }
        }
    }

    /// Con la cámara quieta y el grupo centrado: quiénes son en la vista
    /// general. Solo si ahí caen en el cuadro tantas como se ven aquí (si no,
    /// hay alguien más y no se sabe quién es quién: queda lo de antes).
    fn update_group_link(&self, inner: &mut Inner, slug: &str, now: Instant) {
        let Inner { follows, overview, .. } = inner;
        let (Some(slot), Some(cal), Some(objects)) =
            (follows.get_mut(slug), overview.calibration(slug), overview.objects(now))
        else {
            return;
        };
        let Some(group) = slot.group.as_ref() else { return };
        let Some(still) = slot.follow.centered_since(now) else { return };
        let Some((position, at)) = slot.position else { return };
        if at < still + POSITION_AFTER_STOP || now.duration_since(at) > POSITION_FRESH {
            return;
        }
        let mut ids = overview::who_is_in_frame(cal, objects, position, slot.follow.turn_scale());
        ids.sort_unstable();
        if ids.len() == group.visible(now) && !ids.is_empty() && ids != slot.group_link {
            log::info!("En la vista general, el grupo de {} es {:?}", slug, ids);
            slot.group_link = ids;
        }
    }

    /// Cambia el cuadro guía del seguimiento en curso, si hay uno.
    pub async fn set_guide(&self, slug: &str, guide: Guide) {
        if let Some(slot) = self.inner.lock().await.follows.get_mut(slug) {
            slot.follow.set_guide(guide);
        }
    }

    /// El operador movió el zoom a mano: el seguimiento deja de moverlo.
    pub async fn manual_zoom(&self, slug: &str) {
        if let Some(slot) = self.inner.lock().await.follows.get_mut(slug) {
            slot.follow.manual_zoom();
            slot.group_zoom.manual(Instant::now());
        }
    }

    /// Cuántos segundos sin verla antes de ir al plano seguro en esta
    /// cámara: para lo que se siga ahora y lo que se siga después.
    pub async fn set_lost_after(&self, slug: &str, seconds: u64) {
        let seconds = seconds.clamp(LOST_AFTER_RANGE.0, LOST_AFTER_RANGE.1);
        let mut inner = self.inner.lock().await;
        inner.lost_after.insert(slug.to_string(), seconds);
        if let Some(slot) = inner.follows.get_mut(slug) {
            slot.follow.set_lost_after(seconds);
        }
    }

    /// Si la cámara tiene el enfoque fijo (ver `refocus_after_zoom`).
    pub async fn set_fixed_focus(&self, slug: &str, fixed: bool) {
        let mut inner = self.inner.lock().await;
        if fixed {
            inner.fixed_focus.insert(slug.to_string());
        } else {
            inner.fixed_focus.remove(slug);
        }
    }

    /// El operador soltó el zoom: con el enfoque fijo, enfoca una vez.
    pub async fn manual_zoom_stopped(&self, slug: &str, ip: &str, port: u16) {
        let inner = self.inner.lock().await;
        refocus_after_zoom(&inner, slug, ip, port);
    }

    pub async fn set_lost_preset(&self, slug: &str, preset: Option<u8>) {
        if let Some(slot) = self.inner.lock().await.follows.get_mut(slug) {
            slot.follow.set_lost_preset(preset);
        }
    }

    /// Deja de seguir. Si la cámara se estaba moviendo por el seguimiento, la
    /// detiene. Devuelve si había un seguimiento activo.
    pub async fn release(&self, slug: &str, reason: Option<String>) -> bool {
        let mut inner = self.inner.lock().await;
        self.release_locked(&mut inner, slug, reason).await
    }

    /// Al cerrar la app: suelta todo y detiene las cámaras que se movían,
    /// para que ninguna quede girando sin nadie que la pare.
    pub async fn release_all(&self) {
        let mut inner = self.inner.lock().await;
        let slugs: Vec<String> = inner.follows.keys().cloned().collect();
        for slug in slugs {
            self.release_locked(&mut inner, &slug, Some("La app se cerró".into())).await;
        }
    }

    pub async fn state(&self, slug: &str) -> FollowState {
        let inner = self.inner.lock().await;
        state_of(&inner, slug)
    }

    async fn release_locked(&self, inner: &mut Inner, slug: &str, reason: Option<String>) -> bool {
        if let Some(aim) = inner.aims.remove(slug) {
            send(&aim.ip, aim.port, &pan_tilt_stop()).await;
            log::info!("Se dejó de apuntar en {} ({:?})", slug, reason);
            let _ = self.app.emit("follow-state", FollowState::idle(slug, reason));
            return true;
        }
        let Some(slot) = inner.follows.remove(slug) else {
            return false;
        };
        // Yendo adonde la veía la cámara fija, la cámara también se mueve.
        if slot.follow.is_moving() || slot.follow.is_guided() {
            send(&slot.ip, slot.port, &pan_tilt_stop()).await;
        }
        if slot.follow.is_zooming() || slot.group_zoom.is_moving() {
            send(&slot.ip, slot.port, &zoom_stop()).await;
            refocus_after_zoom(inner, slug, &slot.ip, slot.port);
        }
        log::info!("Se dejó de seguir en {} ({:?})", slug, reason);
        let _ = self.app.emit("follow-state", FollowState::idle(slug, reason));
        true
    }

    async fn apply(&self, inner: &mut Inner, slug: &str, step: Step) {
        let Some(slot) = inner.follows.get(slug) else { return };
        let (ip, port) = (slot.ip.clone(), slot.port);
        for command in &step.commands {
            let bytes = match command {
                Command::Move(m) => pan_tilt(m.direction, m.pan_speed, m.tilt_speed),
                Command::Stop => pan_tilt_stop(),
                Command::RecallPreset(p) => {
                    // Al perder a alguien la cámara quizá está al aire: va
                    // despacio a la posición.
                    send(&ip, port, &preset_speed(PRESET_SPEED_GENTLE)).await;
                    recall_preset(*p)
                }
                // Despacio: la cámara quizá está al aire.
                Command::ZoomWide(true) => zoom_wide_speed(ZOOM_SPEED_GENTLE),
                Command::ZoomWide(false) => zoom_tele_speed(ZOOM_SPEED_GENTLE),
                Command::ZoomStop => zoom_stop(),
            };
            send(&ip, port, &bytes).await;
            if matches!(command, Command::ZoomStop) {
                refocus_after_zoom(inner, slug, &ip, port);
            }
        }
        match step.change {
            None => {}
            Some(Change::Lost) => {
                inner.follows.remove(slug);
                let reason = "Se perdió de vista".to_string();
                log::info!("{} en {}", reason, slug);
                let _ = self.app.emit("follow-state", FollowState::idle(slug, Some(reason)));
            }
            Some(change) => {
                if let Some(slot) = inner.follows.get(slug) {
                    let id = slot.follow.target_id();
                    match change {
                        Change::Reacquired { .. } => log::info!("En {} se sigue ahora a #{}", slug, id),
                        Change::Searching => log::info!("En {} se busca a #{}", slug, id),
                        Change::Found => log::info!("En {} volvió a verse #{}", slug, id),
                        Change::Waiting => log::info!("En {} se perdió de vista #{}: se la espera", slug, id),
                        Change::Reattached { .. } => log::info!("En {} se sigue de nuevo a #{}", slug, id),
                        Change::Lost => {}
                    }
                }
                self.emit_state(inner, slug)
            }
        }
    }

    fn emit_state(&self, inner: &Inner, slug: &str) {
        let _ = self.app.emit("follow-state", state_of(inner, slug));
    }
}

fn state_of(inner: &Inner, slug: &str) -> FollowState {
    if let Some(aim) = inner.aims.get(slug) {
        return FollowState {
            camera_slug: slug.to_string(),
            state: "aiming",
            target_id: None,
            reason: None,
            guided: true,
            overview_id: Some(aim.overview_id),
            group: Vec::new(),
        };
    }
    match inner.follows.get(slug) {
        Some(slot) => FollowState {
            camera_slug: slug.to_string(),
            state: match slot.follow.phase() {
                Phase::Following => "following",
                Phase::Searching => "searching",
                Phase::Waiting => "waiting",
            },
            // Esperándola, su número de antes ya no es de nadie en pantalla.
            // Con un grupo, el número es el de una caja que no se ve.
            target_id: (slot.follow.phase() != Phase::Waiting && slot.group.is_none())
                .then(|| slot.follow.target_id()),
            reason: None,
            guided: slot.follow.is_guided(),
            overview_id: slot.link.id,
            group: slot.group.as_ref().map(Group::ids).unwrap_or_default(),
        },
        None => FollowState::idle(slug, None),
    }
}

/// Cuánto separa `a` de `b` en fracciones del cuadro (pan, tilt), con la
/// escala `k` del zoom.
fn offset(a: (i16, i16), b: (i16, i16), k: (f32, f32)) -> (f32, f32) {
    (
        (f32::from(a.0) - f32::from(b.0)).abs() * k.0,
        (f32::from(a.1) - f32::from(b.1)).abs() * k.1,
    )
}

/// Si la posición nueva se aleja de la mandada lo bastante para mandarla.
fn moved_enough(last: (i16, i16), target: (i16, i16), k: (f32, f32)) -> bool {
    let off = offset(last, target, k);
    off.0 > GUIDE_MOVED || off.1 > GUIDE_MOVED
}

async fn send(ip: &str, port: u16, bytes: &[u8]) {
    if let Err(e) = visca_client::send(ip, port, bytes).await {
        log::warn!("VISCA del seguimiento falló: {}", e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(id: u32, x: f32, y: f32, w: f32, h: f32) -> TrackObject {
        TrackObject { id, label: "person".into(), score: 0.9, x, y, w, h, look: None, look_top: None }
    }

    /// Persona de 0.1 x 0.6 con el centro horizontal en `cx` y el pecho
    /// (y + 0.3 h, adonde apunta la cámara) en `cy`.
    fn person(id: u32, cx: f32, cy: f32) -> TrackObject {
        obj(id, cx - 0.05, cy - 0.18, 0.1, 0.6)
    }

    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    /// Un grupo de dos, quieto; a los 2 s una sale del cuadro. Devuelve la
    /// velocidad de pan más alta que se mandó después.
    fn grupo_que_pierde_a_una(forget: bool) -> u8 {
        let t0 = Instant::now();
        let both = [person(1, 0.35, 0.5), person(2, 0.65, 0.5)];
        let mut group = Group::start(&both, &[1, 2], None, t0).unwrap();
        let union = group.update(&both, t0).union.unwrap();
        let mut f = Follow::start(&[union], GROUP_ID, None, t0).unwrap();
        f.set_zoom(0x1000);
        let mut fastest = 0;
        for i in 1..120u64 {
            let now = ms(t0, i * 33);
            let seen: Vec<TrackObject> = if i < 60 { both.to_vec() } else { vec![person(1, 0.35, 0.5)] };
            let frame = group.update(&seen, now);
            if frame.changed && forget {
                f.forget_motion();
            }
            let step = f.on_frame(&frame.union.into_iter().collect::<Vec<_>>(), now);
            if i >= 60 {
                for c in &step.commands {
                    if let Command::Move(m) = c {
                        fastest = fastest.max(m.pan_speed);
                    }
                }
            }
        }
        fastest
    }

    #[test]
    fn un_grupo_que_pierde_a_una_se_reencuadra_sin_tirones() {
        let (with, without) = (grupo_que_pierde_a_una(true), grupo_que_pierde_a_una(false));
        eprintln!("con forget_motion {with}, sin {without}");
        assert!(with > 0, "se reencuadra con la que queda");
        assert!(with < without, "sin olvidar el paso, el salto parece una carrera");
    }

    #[test]
    fn no_sigue_un_numero_que_no_esta() {
        let t0 = Instant::now();
        assert!(Follow::start(&[person(1, 0.5, 0.5)], 7, None, t0).is_none());
    }

    #[test]
    fn centrada_solo_detiene_una_vez() {
        let t0 = Instant::now();
        let objs = [person(1, 0.5, 0.5)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        // La primera vez manda Stop: la cámara pudo venir moviéndose.
        assert_eq!(f.on_frame(&objs, ms(t0, 33)).commands, vec![Command::Stop]);
        assert!(f.on_frame(&objs, ms(t0, 66)).commands.is_empty());
    }

    #[test]
    fn a_la_derecha_mueve_a_la_derecha_y_mas_rapido_si_esta_lejos() {
        let t0 = Instant::now();
        let cerca = [person(1, 0.65, 0.5)];
        let mut f = Follow::start(&cerca, 1, None, t0).unwrap();
        let Command::Move(m1) = f.on_frame(&cerca, ms(t0, 33)).commands[0] else {
            panic!("debía moverse");
        };
        assert_eq!(m1.direction, PtzDirection::Right);

        let lejos = [person(1, 0.95, 0.5)];
        let mut f = Follow::start(&lejos, 1, None, t0).unwrap();
        let Command::Move(m2) = f.on_frame(&lejos, ms(t0, 33)).commands[0] else {
            panic!("debía moverse");
        };
        assert!(m2.pan_speed > m1.pan_speed);
        assert!(m2.pan_speed <= MAX_SPEED_PAN);
    }

    fn pan(error: f32, velocity: f32) -> Axis {
        Axis {
            error,
            velocity,
            pace: velocity,
            walk_speed: velocity,
            walking: false,
            dead: DEAD_X,
            stop: STOP_X,
            centered: CENTERED_X,
            rest_error: None,
            image_per_unit: image_per_unit(0x1072),
            max_speed: MAX_SPEED_PAN,
            current: None,
        }
    }

    /// Quieto tras moverse, con el promedio de los cuadros quietos en `rest`.
    fn quieta(error: f32, rest: f32) -> Axis {
        Axis { rest_error: Some(rest), ..pan(error, 0.0) }
    }

    const CENTRANDO: Option<Centering> = Some(Centering { nudges: 0, nudge: None });

    #[test]
    fn histeresis_sigue_moviendo_hasta_acercarse_al_centro() {
        // Quieta: no arranca dentro de la zona muerta.
        assert!(axis_command(pan(0.10, 0.0), None, None, false).is_none());
        assert!(axis_command(pan(0.15, 0.0), None, None, false).is_some());
        // En movimiento: sigue hasta la mitad de la zona muerta.
        assert_eq!(axis_command(pan(0.08, 0.0), Some(true), None, false).map(|c| c.0), Some(true));
        assert_eq!(axis_command(pan(-0.08, 0.0), Some(false), None, false).map(|c| c.0), Some(false));
        assert!(axis_command(pan(0.05, 0.0), Some(true), None, false).is_none());
    }

    #[test]
    fn la_camara_tarda_en_tomar_velocidad() {
        // De quieta a 807 u/s: en 0.2 s gira 40 unidades, no 161.
        assert!((ramp_distance(0.0, 807.0, 0.2) - 40.0).abs() < 0.01);
        assert!((ramp_speed(0.0, 807.0, 0.2) - 400.0).abs() < 0.01);
        // Ya en velocidad, gira a la velocidad de la tabla.
        assert!((ramp_distance(807.0, 807.0, 0.5) - 403.5).abs() < 0.01);
        // Pasada la rampa, lo que perdió al arrancar: 807² / (2 * 2000).
        let perdido = 807.0 * 807.0 / (2.0 * ACCEL);
        assert!((ramp_distance(0.0, 807.0, 1.0) - (807.0 - perdido)).abs() < 0.01);
        // Frenar y parar son de golpe; dar la vuelta empieza de cero.
        assert_eq!(ramp_speed(807.0, 0.0, 0.01), 0.0);
        assert_eq!(ramp_speed(807.0, 300.0, 0.01), 300.0);
        assert!((ramp_speed(-300.0, 300.0, 0.1) - 200.0).abs() < 0.01);
        assert!((ramp_distance(0.0, -807.0, 0.2) + 40.0).abs() < 0.01);
    }

    #[test]
    fn al_parar_la_deja_justo_al_centro() {
        // Quieta tras moverse, a 0.05 del centro (dentro del cuadro): la
        // acerca, despacio.
        let (right, speed) = axis_command(quieta(0.05, 0.05), None, CENTRANDO, false).unwrap();
        assert!(right && speed <= 2, "{speed}");
        // Si se pasó al otro lado, también: después de parar y esperar al
        // video, no es ir y venir.
        assert_eq!(axis_command(quieta(-0.05, -0.05), None, CENTRANDO, false).map(|c| c.0), Some(false));
        // Ya centrada (el promedio, no el último cuadro): no la toca.
        assert!(axis_command(quieta(0.05, 0.015), None, CENTRANDO, false).is_none());
        // Recién detenida espera al video; sin cuadros quietos suficientes,
        // también.
        assert!(axis_command(quieta(0.05, 0.05), None, CENTRANDO, true).is_none());
        assert!(axis_command(pan(0.05, 0.0), None, CENTRANDO, false).is_none());
        // Si ya terminó de centrar, dentro del cuadro no se mueve.
        assert!(axis_command(quieta(0.05, 0.05), None, None, false).is_none());
        // Ya hizo todos los acercamientos: la deja.
        let hecho = Some(Centering { nudges: MAX_NUDGES, nudge: None });
        assert!(axis_command(quieta(0.05, 0.05), None, hecho, false).is_none());
        // Acercándose, para más cerca que un movimiento normal.
        let acercando = Some(Centering { nudges: 1, nudge: Some((Instant::now(), 0.05)) });
        assert!(axis_command(pan(0.02, 0.0), Some(true), acercando, false).is_some());
        assert!(axis_command(pan(0.005, 0.0), Some(true), acercando, false).is_none());
        assert!(axis_command(pan(0.02, 0.0), Some(true), CENTRANDO, false).is_none());
    }

    #[test]
    fn termina_de_centrar_y_vuelve_a_centrar_con_un_cuadro_guia_nuevo() {
        let t0 = Instant::now();
        let fuera = [person(1, 0.7, 0.5)];
        let mut f = Follow::start(&fuera, 1, None, t0).unwrap();
        f.set_zoom(0x1072);
        // Sale del cuadro: arranca a la derecha y queda centrando.
        let Command::Move(m) = f.on_frame(&fuera, ms(t0, 33)).commands[0] else {
            panic!("debía moverse");
        };
        assert_eq!(m.direction, PtzDirection::Right);
        assert_eq!(f.centering, [CENTRANDO, CENTRANDO]);
        // Para. Mucho después, con el video al día, quedó a 0.06 del centro
        // (dentro del cuadro): la acerca.
        f.mark_sent(Sent::Stopped, ms(t0, 400));
        let corta = [person(1, 0.56, 0.5)];
        let mut t = 2000;
        let mut acerca = None;
        while acerca.is_none() && t < 3000 {
            acerca = f.on_frame(&corta, ms(t0, t)).commands.first().cloned();
            t += 33;
        }
        assert!(matches!(acerca, Some(Command::Move(m)) if m.direction == PtzDirection::Right));
        let c = f.centering[0].unwrap();
        assert_eq!(c.nudges, 1);
        assert!(c.nudge.is_some_and(|(_, rest)| (rest - 0.06).abs() < 0.01));
        // Justo al centro: para, y con el video al día deja de centrar.
        f.mark_sent(Sent::Stopped, ms(t0, t));
        let centrada = [person(1, 0.505, 0.5)];
        for _ in 0..40 {
            assert!(f.on_frame(&centrada, ms(t0, t)).commands.is_empty());
            t += 33;
        }
        assert_eq!(f.centering, [None, None]);
        // Si después se corre un poco dentro del cuadro, no la mueve.
        for _ in 0..20 {
            assert!(f.on_frame(&corta, ms(t0, t)).commands.is_empty());
            t += 33;
        }
        // Con un cuadro guía nuevo la lleva a su centro, aunque el punto ya
        // quede dentro.
        f.set_guide(Guide { x: 0.4, ..Guide::default() });
        let mut acerca = None;
        let hasta = t + 1500;
        while acerca.is_none() && t < hasta {
            acerca = f.on_frame(&corta, ms(t0, t)).commands.first().cloned();
            t += 33;
        }
        // Centro nuevo en 0.52: a la corta (0.56) le falta 0.04 a la derecha.
        assert!(matches!(acerca, Some(Command::Move(m)) if m.direction == PtzDirection::Right));
        assert!(f.centering[0].unwrap().nudge.is_some_and(|(_, rest)| (rest - 0.04).abs() < 0.01));
    }

    #[test]
    fn al_empezar_la_centra_aunque_este_dentro_del_cuadro() {
        let t0 = Instant::now();
        // A 0.06 del centro, dentro del cuadro guía: sin haberse movido
        // nunca, la acerca.
        let corta = [person(1, 0.44, 0.5)];
        let mut f = Follow::start(&corta, 1, None, t0).unwrap();
        f.set_zoom(0x1072);
        // (Lo primero que manda es detenerla, por si se movía.)
        let mut t = 33;
        let mut acerca = None;
        while acerca.is_none() && t < 1500 {
            let commands = f.on_frame(&corta, ms(t0, t)).commands;
            acerca = commands.into_iter().find(|c| matches!(c, Command::Move(_)));
            t += 33;
        }
        assert!(matches!(acerca, Some(Command::Move(m)) if m.direction == PtzDirection::Left));
        assert_eq!(f.centering[0].unwrap().nudges, 1);
        // Si empieza ya centrada, no se mueve y deja de centrar.
        let centrada = [person(1, 0.505, 0.5)];
        let mut f = Follow::start(&centrada, 1, None, t0).unwrap();
        f.set_zoom(0x1072);
        for t in (33..1500).step_by(33) {
            let commands = f.on_frame(&centrada, ms(t0, t)).commands;
            assert!(!commands.iter().any(|c| matches!(c, Command::Move(_))));
        }
        assert_eq!(f.centering, [None, None]);
    }

    #[test]
    fn el_cuadro_guia_de_fabrica_es_la_zona_de_siempre() {
        let g = Guide::default();
        assert!((g.x - 0.38).abs() < 1e-6 && (g.w - 0.24).abs() < 1e-6);
        assert!((g.y - 0.25).abs() < 1e-6 && (g.h - 0.5).abs() < 1e-6);
        assert_eq!(g.clamped(), g);
    }

    #[test]
    fn el_cuadro_guia_se_ajusta_al_cuadro() {
        // Muy chico: se agranda al mínimo.
        let g = Guide { x: 0.5, y: 0.5, w: 0.01, h: 0.02 }.clamped();
        assert_eq!((g.w, g.h), (GUIDE_MIN, GUIDE_MIN));
        // Salido del cuadro: se mete.
        let g = Guide { x: 0.8, y: -0.2, w: 0.4, h: 0.3 }.clamped();
        assert!((g.x - 0.6).abs() < 1e-6 && g.y == 0.0);
        // Roto: el de fábrica.
        assert_eq!(Guide { x: f32::NAN, y: 0.0, w: 0.2, h: 0.2 }.clamped(), Guide::default());
    }

    #[test]
    fn no_se_mueve_mientras_este_dentro_del_cuadro_guia() {
        let t0 = Instant::now();
        let ancho = Guide { x: 0.2, y: 0.2, w: 0.6, h: 0.6 };
        // Dentro (0.75, el cuadro llega a 0.8): solo el alto del principio.
        let objs = [person(1, 0.75, 0.5)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        f.set_guide(ancho);
        assert_eq!(f.on_frame(&objs, ms(t0, 33)).commands, vec![Command::Stop]);
        // Fuera: la mueve hacia ese lado.
        let objs = [person(1, 0.85, 0.5)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        f.set_guide(ancho);
        let Command::Move(m) = f.on_frame(&objs, ms(t0, 33)).commands[0] else {
            panic!("debía moverse");
        };
        assert_eq!(m.direction, PtzDirection::Right);
    }

    #[test]
    fn el_cuadro_guia_puede_ir_a_un_lado() {
        let t0 = Instant::now();
        let derecha = Guide { x: 0.6, y: 0.25, w: 0.3, h: 0.5 };
        // Centrada en pantalla queda a la izquierda del cuadro: la cámara
        // gira a la izquierda, y así la persona se corre a la derecha.
        let objs = [person(1, 0.5, 0.5)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        f.set_guide(derecha);
        let Command::Move(m) = f.on_frame(&objs, ms(t0, 33)).commands[0] else {
            panic!("debía moverse");
        };
        assert_eq!(m.direction, PtzDirection::Left);
        // En el centro del cuadro: quieta.
        let objs = [person(1, 0.75, 0.5)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        f.set_guide(derecha);
        assert_eq!(f.on_frame(&objs, ms(t0, 33)).commands, vec![Command::Stop]);
    }

    #[test]
    fn con_un_cuadro_grande_vuelve_hasta_cerca_de_su_centro() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.6, 0.5)], 1, None, t0).unwrap();
        f.set_guide(Guide { x: 0.2, y: 0.2, w: 0.6, h: 0.6 });
        f.sent = Sent::Moving(Motion { direction: PtzDirection::Right, pan_speed: 5, tilt_speed: 1 });
        // Ya dentro del cuadro (0.1 del centro), pero lejos del centro: sigue.
        assert!(f.desired_motion(t0).is_some());
        // Cerca del centro: para.
        f.last_box = BBox::of(&person(1, 0.55, 0.5));
        assert!(f.desired_motion(t0).is_none());
    }

    #[test]
    fn acompana_a_quien_camina_aunque_este_centrada() {
        // Arrancó porque caminaba y, centrada, sigue caminando hacia donde
        // ya gira: sigue a su paso, aunque sea despacio (antes, a menos de
        // 0.08 paraba y arrancaba).
        let caminando = |error, velocity| Axis { walking: true, ..pan(error, velocity) };
        let (right, speed) = axis_command(caminando(0.0, 0.3), Some(true), None, false).unwrap();
        assert!(right);
        assert_eq!(speed, speed_for(0.3 / image_per_unit(0x1072), MAX_SPEED_PAN));
        assert!(axis_command(caminando(0.0, 0.05), Some(true), None, false).is_some());
        // Caminando hacia el otro lado o casi quieta: para.
        assert!(axis_command(caminando(0.0, -0.3), Some(true), None, false).is_none());
        assert!(axis_command(caminando(0.0, 0.01), Some(true), None, false).is_none());
        // Si arrancó para alcanzarla, al centro para.
        assert!(axis_command(pan(0.0, 0.3), Some(true), None, false).is_none());
        // Si se pasó, no da la vuelta de una: para.
        assert!(axis_command(pan(-0.2, 0.0), Some(true), None, false).is_none());
        assert_eq!(axis_command(pan(-0.2, 0.0), None, None, false).map(|c| c.0), Some(false));
        // Con todo el zoom, aunque pida menos que la velocidad 1, va a 1.
        let lenta = Axis { image_per_unit: image_per_unit(0x4000) * 3.0, ..pan(0.13, 0.0) };
        assert_eq!(axis_command(lenta, None, None, false), Some((true, 1)));
        // Quieta y centrada no arranca solo porque camine: lo hará cuando
        // salga de la zona muerta (el error ya cuenta hacia dónde va).
        assert!(axis_command(pan(0.0, 0.3), None, None, false).is_none());
    }

    #[test]
    fn tras_parar_espera_al_video_salvo_que_se_aleje() {
        // Recién detenida, un desvío moderado no la mueve...
        assert!(axis_command(pan(0.2, 0.0), None, None, true).is_none());
        // ...uno grande sí.
        assert!(axis_command(pan(0.35, 0.0), None, None, true).is_some());

        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.8, 0.5)], 1, None, t0).unwrap();
        f.on_frame(&[person(1, 0.8, 0.5)], t0);
        assert!(f.is_moving());
        // Alguien se cruza: a los 300 ms sin verla, se detiene.
        f.on_frame(&[], ms(t0, 100));
        f.on_frame(&[], ms(t0, 350));
        assert!(!f.is_moving());
        assert!(f.settling(0, ms(t0, 900)));
        assert!(!f.settling(0, ms(t0, 1000)));
        // La vertical no se movió: no tiene que esperar.
        assert!(!f.settling(1, ms(t0, 500)));
    }

    #[test]
    fn estima_hacia_donde_camina() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.3, 0.5)], 1, None, t0).unwrap();
        f.set_zoom(0x1072);
        // Cámara quieta (nunca se le mandó girar): la persona cruza 0.3 del
        // cuadro por segundo hacia la derecha.
        f.sent = Sent::Stopped;
        for i in 0..20u64 {
            let x = 0.3 + 0.3 * (i as f32 * 0.033);
            f.last_box = BBox::of(&person(1, x, 0.5));
            f.add_sample(ms(t0, 400 + 33 * i));
        }
        let (vx, vy) = f.person_velocity();
        assert!((vx - (0.3 - VELOCITY_DEADBAND)).abs() < 0.01, "{vx}");
        assert_eq!(vy, 0.0);
        // Pocos cuadros: no se atreve a estimar.
        f.samples.truncate(3);
        assert_eq!(f.person_velocity(), (0.0, 0.0));
    }

    #[test]
    fn descuenta_lo_que_la_camara_ya_giro() {
        let t0 = Instant::now();
        let objs = [person(1, 0.8, 0.5)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        f.set_zoom(0x2000);
        let Command::Move(m) = f.on_frame(&objs, t0).commands[0] else {
            panic!("debía moverse");
        };
        // 300 ms después el video (atrasado) todavía la muestra igual, pero la
        // cámara lleva girando desde los 150 ms y seguirá hasta los 450,
        // tomando velocidad.
        let (ex, ey) = f.predicted_error(ms(t0, 300));
        let girado = ramp_distance(0.0, units_per_s(m.pan_speed), 0.3);
        let esperado = 0.3 - f.image_per_unit().0 * girado;
        assert!((ex - esperado).abs() < 1e-3, "{ex} vs {esperado}");
        assert!(ex < 0.3);
        assert_eq!(ey, 0.0);
    }

    #[test]
    fn con_mas_zoom_gira_mas_lento_para_la_misma_distancia() {
        let t0 = Instant::now();
        let objs = [person(1, 0.8, 0.5)];
        let speed = |zoom| {
            let mut f = Follow::start(&objs, 1, None, t0).unwrap();
            f.set_zoom(zoom);
            match f.on_frame(&objs, t0).commands[0] {
                Command::Move(m) => m.pan_speed,
                c => panic!("debía moverse: {c:?}"),
            }
        };
        let (abierto, medio, cerrado) = (speed(0x0000), speed(0x2000), speed(0x4000));
        assert!(abierto > medio && medio > cerrado, "{abierto} {medio} {cerrado}");
        assert!(abierto <= MAX_SPEED_PAN);
    }

    #[test]
    fn tablas_de_calibracion() {
        for (v, u) in SPEED_TABLE.iter().filter(|(v, _)| *v <= MAX_SPEED_PAN) {
            assert_eq!(units_per_s(*v), *u);
            assert_eq!(speed_for(*u, MAX_SPEED_PAN), *v);
        }
        assert_eq!(speed_for(5000.0, MAX_SPEED_PAN), MAX_SPEED_PAN);
        assert_eq!(speed_for(0.0, MAX_SPEED_PAN), 1);
        for (z, k) in ZOOM_IMAGE_PER_UNIT {
            assert!((image_per_unit(z) - k).abs() < 1e-6);
        }
        // Entre dos puntos queda entre los dos.
        let k = image_per_unit(0x2800);
        assert!(k > 0.00305 && k < 0.00638);
    }

    #[test]
    fn un_temblor_vertical_no_cuenta_como_orden_nueva() {
        let t0 = Instant::now();
        let run = |ys: &[f32]| {
            let mut f = Follow::start(&[person(1, 0.9, 0.5)], 1, None, t0).unwrap();
            let mut out = Vec::new();
            for (i, y) in ys.iter().enumerate() {
                out.extend(f.on_frame(&[person(1, 0.9, *y)], ms(t0, 33 * i as u64)).commands);
            }
            out
        };
        let quieta = run(&[0.5; 12]);
        // Solo cambia la altura, dentro de la zona vertical: mismas órdenes.
        let temblando = run(&[0.5, 0.62, 0.4, 0.55, 0.6, 0.45, 0.5, 0.62, 0.38, 0.5, 0.6, 0.5]);
        assert_eq!(quieta, temblando);
        assert!(quieta.iter().all(|c| matches!(c, Command::Move(m) if m.tilt_speed == 1)
            || *c == Command::Stop));
    }

    #[test]
    fn la_vertical_tolera_mas_que_la_horizontal() {
        let t0 = Instant::now();
        // 0.2 de desvío: en horizontal mueve, en vertical no.
        let objs = [person(1, 0.5, 0.7)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        assert_eq!(f.on_frame(&objs, ms(t0, 33)).commands, vec![Command::Stop]);
        let objs = [person(1, 0.7, 0.5)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        assert!(matches!(f.on_frame(&objs, ms(t0, 33)).commands[..], [Command::Move(_)]));
    }

    #[test]
    fn si_desaparece_se_detiene_busca_y_luego_va_al_preset() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.9, 0.5)], 1, Some(3), t0).unwrap();
        f.on_frame(&[person(1, 0.9, 0.5)], t0);
        assert!(f.is_moving());

        assert!(f.on_frame(&[], ms(t0, 100)).commands.is_empty());
        let paso = f.on_frame(&[], ms(t0, 350));
        assert_eq!(paso.commands, vec![Command::Stop]);
        assert_eq!(paso.change, Some(Change::Searching));
        assert_eq!(f.phase(), Phase::Searching);

        let paso = f.on_frame(&[], ms(t0, 4100));
        assert_eq!(paso.commands, vec![Command::RecallPreset(3)]);
        assert_eq!(paso.change, Some(Change::Lost));
    }

    #[test]
    fn si_la_camara_fija_la_ve_no_se_rinde_y_al_llegar_toma_a_quien_quedo_al_centro() {
        let t0 = Instant::now();
        // Otra persona (#2) se ve a la izquierda, junto con ella.
        let otra = person(2, 0.1, 0.5);
        let mut f = Follow::start(&[person(1, 0.9, 0.5), otra.clone()], 1, Some(3), t0).unwrap();
        f.on_frame(&[person(1, 0.9, 0.5), otra.clone()], t0);
        // Sale del cuadro.
        f.on_frame(&[otra.clone()], ms(t0, 100));
        f.on_frame(&[otra.clone()], ms(t0, 1000));
        // La cámara fija la ve: la PTZ va hacia allá (la orden la manda
        // AutoTracker). El seguimiento no mueve la cámara ni la detiene...
        f.set_guided(Some(false), ms(t0, 1000));
        assert!(f.is_guided() && !f.is_moving());
        for t in [1100, 2000, 4100, 6000] {
            let paso = f.on_frame(&[otra.clone()], ms(t0, t));
            assert!(paso.commands.is_empty(), "{t} ms: {:?}", paso.commands);
            assert!(f.on_tick(ms(t0, t), ms(t0, t + 50)).commands.is_empty());
        }
        // ...ni se rinde: no va al plano seguro aunque pasen los 4 s.
        assert_eq!(f.phase(), Phase::Searching);
        // Todavía yendo: alguien al centro no es ella (puede ser cualquiera
        // por el camino).
        let centro = person(5, 0.52, 0.5);
        assert!(f.on_frame(&[centro.clone()], ms(t0, 6100)).change.is_none());
        // Llegó: quien quedó al centro es ella.
        f.set_guided(Some(true), ms(t0, 6200));
        let paso = f.on_frame(&[centro.clone(), otra.clone()], ms(t0, 6233));
        assert_eq!(paso.change, Some(Change::Reattached { new_id: 5 }));
        assert_eq!(paso.commands, vec![Command::Stop]);
        assert_eq!(f.target_id(), 5);
        assert_eq!(f.phase(), Phase::Following);
        assert!(!f.is_guided());
        // Y la sigue como siempre (espera a que el video la muestre quieta).
        assert!(f.on_frame(&[centro], ms(t0, 6266)).commands.is_empty());
    }

    #[test]
    fn un_grupo_guiado_por_la_camara_fija_no_se_pasa_a_una_sola_persona() {
        let t0 = Instant::now();
        let both = [person(1, 0.4, 0.5), person(2, 0.6, 0.5)];
        let mut group = Group::start(&both, &[1, 2], None, t0).unwrap();
        let union = group.update(&both, t0).union.unwrap();
        let mut f = Follow::start(&[union], GROUP_ID, None, t0).unwrap();
        f.on_frame(&[], ms(t0, 100));
        f.on_frame(&[], ms(t0, 1000));
        f.set_guided(Some(true), ms(t0, 1000));
        // Sin cámara fija tampoco: perdido el grupo, alguien que aparece
        // donde estaba no es el grupo.
        let mut sin = Follow::start(&[group.update(&both, t0).union.unwrap()], GROUP_ID, None, t0).unwrap();
        sin.on_frame(&[], ms(t0, 100));
        let c = sin.on_frame(&[person(9, 0.5, 0.5)], ms(t0, 300)).change;
        assert!(!matches!(c, Some(Change::Reattached { .. } | Change::Reacquired { .. })), "{c:?}");
        assert_eq!(sin.target_id(), GROUP_ID);
        // Llegó y alguien quedó al centro: no es el grupo.
        let paso = f.on_frame(&[person(9, 0.5, 0.5)], ms(t0, 1100));
        assert!(paso.change.is_none() && f.target_id() == GROUP_ID && f.is_guided());
        // El grupo vuelve (Group las reconoce): sigue como siempre.
        let again = group.update(&both, ms(t0, 1200)).union.unwrap();
        f.on_frame(&[again], ms(t0, 1200));
        assert!(!f.is_guided() && f.phase() == Phase::Following && f.target_id() == GROUP_ID);
    }

    #[test]
    fn guiada_por_la_camara_fija_no_toma_a_alguien_de_otra_ropa_ni_a_uno_que_ya_se_vio() {
        let t0 = Instant::now();
        let roja = ropa(0);
        let azul = ropa(12);
        let mut f = Follow::start(&[vestida(1, 0.5, &roja)], 1, None, t0).unwrap();
        for i in 0..40 {
            f.on_frame(&[vestida(1, 0.5, &roja), vestida(2, 0.9, &azul)], ms(t0, 33 * i));
        }
        assert!(f.look.ready());
        f.on_frame(&[], ms(t0, 2000));
        f.set_guided(Some(true), ms(t0, 2500));
        // Al centro alguien de azul: no es ella.
        assert!(f.on_frame(&[vestida(7, 0.5, &azul)], ms(t0, 2600)).change.is_none());
        // Al centro #2, que se vio junto a ella: tampoco.
        assert!(f.on_frame(&[person(2, 0.5, 0.5)], ms(t0, 2700)).change.is_none());
        // Al centro, de rojo: ella.
        let paso = f.on_frame(&[vestida(8, 0.5, &roja)], ms(t0, 2800));
        assert_eq!(paso.change, Some(Change::Reattached { new_id: 8 }));
    }

    #[test]
    fn si_la_camara_fija_tambien_la_pierde_sigue_como_siempre() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.9, 0.5)], 1, Some(3), t0).unwrap();
        f.on_frame(&[person(1, 0.9, 0.5)], t0);
        f.on_frame(&[], ms(t0, 400));
        f.set_guided(Some(false), ms(t0, 1000));
        assert!(f.on_frame(&[], ms(t0, 5000)).commands.is_empty());
        f.set_guided(None, ms(t0, 5000));
        // Ya pasaron los 4 s sin verla: plano seguro.
        let paso = f.on_frame(&[], ms(t0, 5033));
        assert_eq!(paso.commands, vec![Command::RecallPreset(3)]);
        assert_eq!(paso.change, Some(Change::Lost));
    }

    #[test]
    fn la_posicion_de_la_camara_dice_cuando_llego() {
        let t0 = Instant::now();
        let target = (1000, -200);
        // Sin respuestas de la cámara: se supone que llegó a los 3 s.
        assert!(!arrived(target, t0, None, None, ms(t0, 1000)));
        assert!(arrived(target, t0, None, None, ms(t0, 3000)));
        // Una respuesta de antes de mandar (o de enseguida) no cuenta.
        assert!(!arrived(target, t0, Some((target, ms(t0, 100))), None, ms(t0, 200)));
        // Cerca: llegó.
        assert!(arrived(target, t0, Some(((1010, -195), ms(t0, 900))), None, ms(t0, 900)));
        // Lejos y todavía moviéndose: no.
        let antes = Some(((500, -100), ms(t0, 600)));
        assert!(!arrived(target, t0, Some(((700, -150), ms(t0, 900))), antes, ms(t0, 900)));
        // Lejos pero quieta (la cámara no llega a esa posición): ya no se
        // moverá más.
        let quieta = Some(((700, -150), ms(t0, 600)));
        assert!(arrived(target, t0, Some(((700, -150), ms(t0, 900))), quieta, ms(t0, 900)));
    }

    #[test]
    fn sin_camara_fija_activa_no_hay_adonde_apuntar() {
        let t0 = Instant::now();
        let cal = Calibration::fit(&[
            overview::Sample { x: 0.2, y: 0.6, pan: -1000, tilt: 0 },
            overview::Sample { x: 0.8, y: 0.6, pan: 1000, tilt: 0 },
            overview::Sample { x: 0.5, y: 0.9, pan: 0, tilt: -300 },
        ])
        .unwrap();
        let mut ov = OverviewState::default();
        ov.calibrations.insert("altar".into(), cal);
        ov.seen = Some((t0, vec![person(4, 0.5, 0.5)]));
        assert_eq!(ov.aim_at("altar", 4, t0), None, "apagada");
        ov.enabled = true;
        assert!(ov.aim_at("altar", 4, t0).is_some());
        assert_eq!(ov.aim_at("coro", 4, t0), None, "sin calibrar");
        assert_eq!(ov.aim_at("altar", 9, t0), None, "no la ve");
        assert_eq!(ov.aim_at("altar", 4, ms(t0, 2000)), None, "lo que vio es viejo");
    }

    #[test]
    fn el_preset_de_respaldo_se_puede_cambiar_mientras_sigue() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.5, 0.5)], 1, None, t0).unwrap();
        f.on_frame(&[person(1, 0.5, 0.5)], t0);
        f.set_lost_preset(Some(5));
        let paso = f.on_frame(&[], ms(t0, 4100));
        assert_eq!(paso.change, Some(Change::Lost));
        assert!(paso.commands.contains(&Command::RecallPreset(5)));
    }

    #[test]
    fn perdida_sin_preset_se_queda_quieta() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.5, 0.5)], 1, None, t0).unwrap();
        f.on_frame(&[person(1, 0.5, 0.5)], t0);
        let paso = f.on_frame(&[], ms(t0, 4100));
        assert!(paso.commands.is_empty());
        assert_eq!(paso.change, Some(Change::Lost));
    }

    #[test]
    fn la_recupera_si_reaparece_con_otro_numero_donde_estaba() {
        let t0 = Instant::now();
        let objs = [person(1, 0.5, 0.5), person(2, 0.2, 0.5)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        f.on_frame(&objs, t0);
        f.on_frame(&[person(2, 0.2, 0.5)], ms(t0, 500));
        let paso = f.on_frame(&[person(2, 0.2, 0.5), person(9, 0.55, 0.5)], ms(t0, 900));
        assert_eq!(paso.change, Some(Change::Reacquired { new_id: 9 }));
        assert_eq!(f.target_id(), 9);
        assert_eq!(f.phase(), Phase::Following);
    }

    #[test]
    fn puede_volver_a_su_numero_de_antes() {
        // Reaparece con un número nuevo y después el detector le devuelve el
        // de antes: también es ella.
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.5, 0.5)], 1, None, t0).unwrap();
        f.on_frame(&[person(1, 0.5, 0.5)], t0);
        f.on_frame(&[], ms(t0, 400));
        f.on_frame(&[person(9, 0.52, 0.5)], ms(t0, 500));
        assert_eq!(f.target_id(), 9);
        f.on_frame(&[], ms(t0, 900));
        let paso = f.on_frame(&[person(1, 0.5, 0.5)], ms(t0, 1000));
        assert_eq!(paso.change, Some(Change::Reacquired { new_id: 1 }));
    }

    #[test]
    fn no_confunde_a_otra_persona_que_ya_estaba() {
        let t0 = Instant::now();
        // #2 estaba junto a #1: si #1 desaparece, #2 no la reemplaza aunque
        // quede justo donde estaba #1.
        let objs = [person(1, 0.5, 0.5), person(2, 0.6, 0.5)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        f.on_frame(&objs, t0);
        let paso = f.on_frame(&[person(2, 0.5, 0.5)], ms(t0, 400));
        assert_eq!(f.target_id(), 1);
        assert_eq!(paso.change, Some(Change::Searching));
    }

    #[test]
    fn no_recupera_algo_lejos_o_de_otro_tamano() {
        let t0 = Instant::now();
        let objs = [person(1, 0.5, 0.5)];
        let mut f = Follow::start(&objs, 1, None, t0).unwrap();
        f.on_frame(&objs, t0);
        // Lejos.
        f.on_frame(&[person(5, 0.9, 0.5)], ms(t0, 100));
        assert_eq!(f.target_id(), 1);
        // Cerca pero mucho más pequeño (alguien sentado al fondo).
        f.on_frame(&[obj(6, 0.48, 0.4, 0.04, 0.2)], ms(t0, 200));
        assert_eq!(f.target_id(), 1);
        // Otra clase de objeto.
        let mut mochila = person(7, 0.5, 0.5);
        mochila.label = "backpack".into();
        f.on_frame(&[mochila], ms(t0, 300));
        assert_eq!(f.target_id(), 1);
    }

    /// Ropa de prueba: casi toda de un color (una de las 24 casillas de
    /// color) y algo de gris (piel, sombras).
    fn ropa(color: usize) -> Vec<f32> {
        let mut h = vec![0.0; 28];
        h[color] = 0.75;
        h[24] = 0.15;
        h[26] = 0.10;
        h
    }

    fn vestida(id: u32, cx: f32, look: &[f32]) -> TrackObject {
        let mut o = person(id, cx, 0.5);
        o.look = Some(look.to_vec());
        o
    }

    /// Lo que ve el detector en dos cajas que se tapan: la ropa de las dos.
    fn mezcla(a: &[f32], b: &[f32]) -> Vec<f32> {
        a.iter().zip(b).map(|(x, y)| (x + y) / 2.0).collect()
    }

    /// Sigue a la roja (#5) con la azul (#6) al lado, separadas medio
    /// segundo para que aprenda la ropa de las dos. Devuelve el tiempo.
    fn roja_y_azul(t0: Instant) -> (Follow, Vec<f32>, Vec<f32>, u64) {
        let (roja, azul) = (ropa(0), ropa(16));
        let mut f = Follow::start(&[vestida(5, 0.3, &roja), vestida(6, 0.7, &azul)], 5, None, t0).unwrap();
        let mut t = 0;
        for _ in 0..15 {
            f.on_frame(&[vestida(5, 0.3, &roja), vestida(6, 0.7, &azul)], ms(t0, t));
            t += 33;
        }
        (f, roja, azul, t)
    }

    /// Sigue a la roja (#5) con la azul (#6) al lado hasta aprender su
    /// ropa; la roja se va y no vuelve: a los `LOST_AFTER` la cámara va al
    /// preset 2 y la espera. Devuelve el tiempo.
    fn esperandola(t0: Instant) -> (Follow, Vec<f32>, Vec<f32>, u64) {
        let (mut f, roja, azul, mut t) = roja_y_azul(t0);
        f.set_lost_preset(Some(2));
        loop {
            let paso = f.on_frame(&[vestida(6, 0.7, &azul)], ms(t0, t));
            t += 33;
            if paso.change == Some(Change::Waiting) {
                assert!(paso.commands.contains(&Command::RecallPreset(2)), "{:?}", paso.commands);
                break;
            }
            assert!(t < 5000, "no la dio por perdida");
        }
        assert_eq!(f.phase(), Phase::Waiting);
        assert!(!f.is_moving());
        (f, roja, azul, t)
    }

    /// Sigue a la roja (#5) de pie, sola, hasta aprender su ropa; después
    /// se pone detrás del púlpito y BoT-SORT le da otro número (#7): la caja
    /// es menos de la mitad de alta, con la cabeza donde estaba, y la ropa que
    /// mira el detector como siempre (`look`) cae en la cara y el cuello.
    /// Devuelve a quién sigue al final.
    fn detras_del_pulpito(con_look_top: bool) -> u32 {
        let t0 = Instant::now();
        let roja = ropa(0);
        let cara = ropa(12);
        let mut f = Follow::start(&[vestida(5, 0.5, &roja)], 5, None, t0).unwrap();
        let mut t = 0;
        for _ in 0..20 {
            f.on_frame(&[vestida(5, 0.5, &roja)], ms(t0, t));
            t += 33;
        }
        assert!(f.look.ready());
        let mut cortada = vestida(7, 0.5, &cara);
        cortada.h *= 0.45;
        if con_look_top {
            cortada.look_top = Some(roja.clone());
        }
        for _ in 0..30 {
            f.on_frame(std::slice::from_ref(&cortada), ms(t0, t));
            t += 33;
        }
        f.target_id()
    }

    #[test]
    fn detras_del_pulpito_lo_sigue_reconociendo() {
        // José, 2026-12-14: sale del púlpito y lo sigue, pero al volver detrás
        // del púlpito ya no lo reconoce.
        assert_eq!(detras_del_pulpito(true), 7);
        // Sin la ropa de la parte de abajo de la caja, la caja cortada no se
        // ve como ella: así era antes.
        assert_eq!(detras_del_pulpito(false), 5);
    }

    #[test]
    fn la_cabeza_en_otro_lado_no_es_ella_aunque_se_parezca_el_alto() {
        // Una caja baja con la cabeza mucho más abajo no es ella detrás del
        // púlpito: el alto tiene que cumplir lo de siempre. (Ropa a medio
        // parecerse: ni claramente ella ni claramente otra.)
        let t0 = Instant::now();
        let roja = ropa(0);
        let parecida = mezcla(&roja, &ropa(16));
        let mut f = Follow::start(&[vestida(5, 0.5, &roja)], 5, None, t0).unwrap();
        let mut t = 0;
        for _ in 0..20 {
            f.on_frame(&[vestida(5, 0.5, &roja)], ms(t0, t));
            t += 33;
        }
        let mut sentada = vestida(8, 0.5, &parecida);
        sentada.h *= 0.4;
        sentada.y += 0.3;
        for _ in 0..30 {
            f.on_frame(std::slice::from_ref(&sentada), ms(t0, t));
            t += 33;
        }
        assert_ne!(f.target_id(), 8);
    }

    #[test]
    fn si_se_pierde_la_espera_y_la_reconoce_por_la_ropa() {
        // José, 2026-12-07: que al perderla y volver al plano seguro la
        // reconozca y la vuelva a seguir.
        let t0 = Instant::now();
        let (mut f, roja, azul, mut t) = esperandola(t0);
        // Esperándola, sin cuadros la cámara no hace nada.
        assert_eq!(f.on_tick(ms(t0, t - 1000), ms(t0, t)), Step::default());
        // Vuelve, con otro número. Hasta verla como ella un segundo, nada.
        let desde = t;
        let mut cambio = None;
        while cambio.is_none() {
            let paso = f.on_frame(&[vestida(9, 0.3, &roja), vestida(6, 0.7, &azul)], ms(t0, t));
            if paso.change.is_some() {
                cambio = Some((t - desde, paso));
            } else {
                assert!(paso.commands.is_empty(), "{:?}", paso.commands);
            }
            t += 33;
            assert!(t - desde < 2000, "no la reconoció");
        }
        let (tardo, paso) = cambio.unwrap();
        assert!(tardo >= REATTACH_AFTER.as_millis() as u64, "la reconoció a los {tardo} ms");
        assert_eq!(paso.change, Some(Change::Reattached { new_id: 9 }));
        // Si la cámara todavía iba al plano seguro, se detiene ahí.
        assert_eq!(paso.commands, vec![Command::Stop]);
        assert_eq!(f.phase(), Phase::Following);
        assert_eq!(f.target_id(), 9);
        // Y la vuelve a seguir: está a la izquierda, fuera del cuadro guía.
        let mut giro = None;
        for _ in 0..45 {
            let paso = f.on_frame(&[vestida(9, 0.3, &roja), vestida(6, 0.7, &azul)], ms(t0, t));
            t += 33;
            giro = giro.or(paso.commands.into_iter().find_map(|c| match c {
                Command::Move(m) => Some(m.direction),
                _ => None,
            }));
        }
        assert_eq!(giro, Some(PtzDirection::Left));
    }

    #[test]
    fn esperandola_no_sigue_a_nadie_si_hay_dudas() {
        let (roja, azul) = (ropa(0), ropa(16));
        let mut chica = vestida(9, 0.3, &roja);
        chica.h = 0.1;
        let casos: Vec<(&str, Vec<TrackObject>)> = vec![
            ("dos se ven como ella", vec![vestida(9, 0.3, &roja), vestida(10, 0.6, &roja)]),
            ("la que estaba junto a ella ahora se ve como ella", vec![vestida(6, 0.7, &roja)]),
            ("ropa distinta", vec![vestida(11, 0.3, &azul)]),
            ("ropa a medias", vec![vestida(12, 0.3, &mezcla(&roja, &azul))]),
            ("muy chica para ver la ropa", vec![chica]),
        ];
        for (que, objs) in casos {
            let t0 = Instant::now();
            let (mut f, .., mut t) = esperandola(t0);
            for _ in 0..90 {
                let paso = f.on_frame(&objs, ms(t0, t));
                t += 33;
                assert_eq!(paso, Step::default(), "{que}");
            }
            assert_eq!(f.phase(), Phase::Waiting, "{que}");
        }
    }

    #[test]
    fn esperandola_si_se_va_quien_se_le_parecia_la_reconoce() {
        // Dos se ven como ella: nada. Se va una; cuando se olvida su ropa
        // (`WAIT_FORGET`), la otra ya no deja dudas.
        let t0 = Instant::now();
        let (mut f, roja, _, mut t) = esperandola(t0);
        for _ in 0..30 {
            assert_eq!(f.on_frame(&[vestida(9, 0.3, &roja), vestida(10, 0.6, &roja)], ms(t0, t)).change, None);
            t += 33;
        }
        let desde = t;
        loop {
            let paso = f.on_frame(&[vestida(9, 0.3, &roja)], ms(t0, t));
            t += 33;
            if paso.change.is_some() {
                assert_eq!(paso.change, Some(Change::Reattached { new_id: 9 }));
                break;
            }
            assert!(t - desde < 3000, "no la reconoció");
        }
        assert!(t - desde > WAIT_FORGET.as_millis() as u64);
    }

    #[test]
    fn si_al_cruzarse_les_cambian_el_numero_sigue_a_la_misma_persona() {
        let t0 = Instant::now();
        let (mut f, roja, azul, mut t) = roja_y_azul(t0);
        // Se cruzan. Mientras se tapan, no aprende la ropa mezclada.
        for _ in 0..30 {
            let m = mezcla(&roja, &azul);
            f.on_frame(&[vestida(5, 0.5, &m), vestida(6, 0.52, &m)], ms(t0, t));
            t += 33;
        }
        assert_eq!(f.look.views.len(), 1);
        assert!(similarity(&f.look.views[0].hist, &roja) > 0.99);
        // Ya separadas, BoT-SORT les intercambió los números: la roja sigue
        // hacia la derecha con el 6. Se pasa al 6 tras LOOK_CONFIRM cuadros.
        let mut cambio = None;
        for i in 0..LOOK_CONFIRM {
            let paso = f.on_frame(&[vestida(6, 0.62, &roja), vestida(5, 0.38, &azul)], ms(t0, t));
            t += 33;
            if paso.change.is_some() {
                cambio = Some((i, paso.change));
            }
        }
        assert_eq!(cambio, Some((LOOK_CONFIRM - 1, Some(Change::Reacquired { new_id: 6 }))));
        assert_eq!(f.target_id(), 6);
        // Y ahí se queda.
        let paso = f.on_frame(&[vestida(6, 0.64, &roja), vestida(5, 0.36, &azul)], ms(t0, t));
        assert_eq!(paso.change, None);
        assert_eq!(f.target_id(), 6);
    }

    #[test]
    fn para_cambiar_de_numero_pide_varios_cuadros_seguidos() {
        let t0 = Instant::now();
        let (mut f, roja, azul, mut t) = roja_y_azul(t0);
        for _ in 0..2 {
            for _ in 0..LOOK_CONFIRM - 1 {
                f.on_frame(&[vestida(6, 0.3, &roja), vestida(5, 0.7, &azul)], ms(t0, t));
                t += 33;
            }
            f.on_frame(&[vestida(5, 0.3, &roja), vestida(6, 0.7, &azul)], ms(t0, t));
            t += 33;
        }
        assert_eq!(f.target_id(), 5);
    }

    #[test]
    fn si_se_visten_igual_la_ropa_no_decide() {
        // El límite: dos trajes oscuros. Si les intercambian los números, la
        // ropa no lo nota y sigue al número (como antes de mirar la ropa).
        let mut traje = vec![0.0; 28];
        traje[24] = 0.6;
        traje[25] = 0.25;
        traje[3] = 0.15;
        let mut otro = traje.clone();
        otro[24] = 0.5;
        otro[25] = 0.35;
        let t0 = Instant::now();
        let mut f = Follow::start(&[vestida(5, 0.3, &traje), vestida(6, 0.7, &otro)], 5, None, t0).unwrap();
        let mut t = 0;
        for _ in 0..15 {
            f.on_frame(&[vestida(5, 0.3, &traje), vestida(6, 0.7, &otro)], ms(t0, t));
            t += 33;
        }
        for _ in 0..20 {
            f.on_frame(&[vestida(6, 0.3, &traje), vestida(5, 0.7, &otro)], ms(t0, t));
            t += 33;
        }
        assert_eq!(f.target_id(), 5);
        // Si su número desaparece, el de la otra tampoco la reemplaza.
        for _ in 0..20 {
            f.on_frame(&[vestida(6, 0.45, &traje)], ms(t0, t));
            t += 33;
        }
        assert_eq!(f.target_id(), 5);
        assert_eq!(f.phase(), Phase::Searching);
    }

    #[test]
    fn la_reconoce_aunque_salga_con_el_numero_de_la_otra() {
        let t0 = Instant::now();
        let (mut f, roja, azul, mut t) = roja_y_azul(t0);
        // La azul pasa por delante y la tapa entera: solo se ve el 6.
        for _ in 0..12 {
            f.on_frame(&[vestida(6, 0.35, &azul)], ms(t0, t));
            t += 33;
        }
        assert_eq!(f.target_id(), 5);
        assert_eq!(f.phase(), Phase::Searching);
        // Al salir, BoT-SORT le da a la roja el 6 y a la azul un número
        // nuevo, justo donde estaba la roja. Sin mirar la ropa, el 7 sería
        // "ella" (nuevo y cerca): ahora es el 6, porque es la roja.
        let mut cambio = None;
        for _ in 0..LOOK_CONFIRM {
            let paso = f.on_frame(&[vestida(6, 0.6, &roja), vestida(7, 0.3, &azul)], ms(t0, t));
            t += 33;
            cambio = cambio.or(paso.change);
        }
        assert_eq!(cambio, Some(Change::Reacquired { new_id: 6 }));
        assert_eq!(f.target_id(), 6);
    }

    #[test]
    fn no_toma_a_alguien_nuevo_con_otra_ropa() {
        let t0 = Instant::now();
        let (mut f, roja, azul, mut t) = roja_y_azul(t0);
        // Desaparece y aparece alguien nuevo justo donde estaba, de azul.
        for _ in 0..20 {
            f.on_frame(&[vestida(6, 0.7, &azul), vestida(7, 0.32, &ropa(8))], ms(t0, t));
            t += 33;
        }
        assert_eq!(f.target_id(), 5);
        // Ella reaparece más lejos de lo que se acepta solo por cercanía:
        // por la ropa sí.
        for _ in 0..LOOK_CONFIRM {
            f.on_frame(&[vestida(6, 0.7, &azul), vestida(7, 0.32, &ropa(8)), vestida(8, 0.0, &roja)], ms(t0, t));
            t += 33;
        }
        assert_eq!(f.target_id(), 8);
    }

    /// Sigue a la roja (#5) sola, de frente, hasta conocer su ropa y llevar
    /// `CROSS_MEMORY` con su número sin nadie cerca. Devuelve el tiempo.
    fn roja_sola(t0: Instant) -> (Follow, Vec<f32>, u64) {
        let roja = ropa(0);
        let mut f = Follow::start(&[vestida(5, 0.5, &roja)], 5, None, t0).unwrap();
        let mut t = 0;
        while t <= CROSS_MEMORY.as_millis() as u64 + 100 {
            f.on_frame(&[vestida(5, 0.5, &roja)], ms(t0, t));
            t += 33;
        }
        assert!(f.look.ready());
        (f, roja, t)
    }

    #[test]
    fn si_se_da_vuelta_aprende_como_se_ve_de_espaldas() {
        // José, 2026-12-12: "a veces cuando se da vuelta pierde de la nada el
        // foco de la persona y después no la reconoce". De frente se ve la
        // camisa (roja); de espaldas, el saco (otro color).
        let t0 = Instant::now();
        let (mut f, roja, mut t) = roja_sola(t0);
        let espalda = ropa(12);
        assert!(similarity(&roja, &espalda) < LOOK_DIFFERENT);
        for _ in 0..NEW_VIEW_FRAMES + 2 {
            f.on_frame(&[vestida(5, 0.5, &espalda)], ms(t0, t));
            t += 33;
        }
        assert_eq!(f.target_id(), 5);
        assert_eq!(f.look.views.len(), 2);
        // De espaldas, el detector le da otro número: es ella.
        let mut cambio = None;
        for _ in 0..3 {
            cambio = cambio.or(f.on_frame(&[vestida(8, 0.52, &espalda)], ms(t0, t)).change);
            t += 33;
        }
        assert_eq!(cambio, Some(Change::Reacquired { new_id: 8 }));
        // Se pierde, y al volver de espaldas se la reconoce igual.
        while f.phase() != Phase::Waiting {
            f.on_frame(&[], ms(t0, t));
            t += 33;
            assert!(t < 20_000);
        }
        let desde = t;
        loop {
            let paso = f.on_frame(&[vestida(9, 0.3, &espalda)], ms(t0, t));
            t += 33;
            if paso.change.is_some() {
                assert_eq!(paso.change, Some(Change::Reattached { new_id: 9 }));
                break;
            }
            assert!(t - desde < 2000, "no la reconoció de espaldas");
        }
    }

    #[test]
    fn si_se_da_vuelta_y_le_cambian_el_numero_a_la_vez_es_ella() {
        // Antes de terminar de aprender cómo se ve de espaldas, el detector
        // la pierde y le da otro número: lo que ya vio de espaldas alcanza.
        let t0 = Instant::now();
        let (mut f, _, mut t) = roja_sola(t0);
        let espalda = ropa(12);
        for _ in 0..NEW_VIEW_HINT + 1 {
            f.on_frame(&[vestida(5, 0.5, &espalda)], ms(t0, t));
            t += 33;
        }
        let paso = f.on_frame(&[vestida(8, 0.51, &espalda)], ms(t0, t));
        assert_eq!(paso.change, Some(Change::Reacquired { new_id: 8 }));
    }

    #[test]
    fn al_darse_vuelta_no_se_pasa_a_otra_vestida_como_ella_de_frente() {
        // Se da vuelta (ya no se parece) y a un costado, lejos de ella, hay
        // otra de rojo: sin haberse acercado, nadie les cambió los números.
        let t0 = Instant::now();
        let (mut f, roja, mut t) = roja_sola(t0);
        let espalda = ropa(12);
        for _ in 0..30 {
            let paso = f.on_frame(&[vestida(5, 0.4, &espalda), vestida(7, 0.75, &roja)], ms(t0, t));
            t += 33;
            assert_eq!(paso.change, None);
        }
        assert_eq!(f.target_id(), 5);
        // Tampoco aprendió de espaldas: con otra que se ve como ella, quizá
        // les cambiaron los números.
        assert_eq!(f.look.views.len(), 1);
    }

    #[test]
    fn una_caja_repetida_sobre_ella_no_queda_como_otra_persona() {
        // Con el video borroso el detector a veces la encierra dos veces, y
        // después sigue solo con el número nuevo: es ella.
        let t0 = Instant::now();
        let (mut f, roja, mut t) = roja_sola(t0);
        for _ in 0..3 {
            let mut doble = vestida(9, 0.51, &roja);
            doble.w = 0.11;
            f.on_frame(&[vestida(5, 0.5, &roja), doble], ms(t0, t));
            t += 33;
        }
        let paso = f.on_frame(&[vestida(9, 0.52, &roja)], ms(t0, t));
        assert_eq!(paso.change, Some(Change::Reacquired { new_id: 9 }));
        // Alguien de verdad a su lado sí queda anotado.
        f.on_frame(&[vestida(9, 0.52, &roja), vestida(10, 0.7, &ropa(16))], ms(t0, t + 33));
        assert!(f.others.contains(&10));
    }

    #[test]
    fn junto_al_pulpito_entera_y_cortada_es_la_misma_persona() {
        // José, 2026-12-20 (video IMG_2869): al salir del púlpito el detector
        // la encerró entera con un número nuevo mientras todavía tenía la
        // caja del pecho para arriba; al quedar solo el nuevo, la app la
        // buscaba y la esperaba teniéndola enfrente.
        let t0 = Instant::now();
        let (mut f, roja, mut t) = roja_sola(t0);
        let entera = vestida(5, 0.5, &roja);
        // Del pecho para arriba: la misma cabeza, más ancha (los brazos) y
        // menos de la mitad de alta.
        let mut cortada = vestida(9, 0.5, &roja);
        cortada.x = entera.x - 0.01;
        cortada.w = entera.w + 0.02;
        cortada.h = entera.h * 0.42;
        assert!(!duplicate(&entera, &cortada), "con el IoU de antes ya era repetida: la prueba no prueba nada");
        for _ in 0..5 {
            f.on_frame(&[entera.clone(), cortada.clone()], ms(t0, t));
            t += 33;
        }
        assert!(!f.others.contains(&9));
        let paso = f.on_frame(&[cortada.clone()], ms(t0, t));
        assert_eq!(paso.change, Some(Change::Reacquired { new_id: 9 }));
        // Otra persona a su lado, con la cabeza a otra altura, sí queda
        // anotada aunque las cajas se toquen.
        let mut nino = vestida(11, 0.53, &ropa(16));
        nino.y = cortada.y + 0.2;
        nino.h = 0.35;
        f.on_frame(&[cortada.clone(), nino], ms(t0, t + 33));
        assert!(f.others.contains(&11));
    }

    #[test]
    fn el_zoom_se_puede_calcular_al_reves() {
        for zoom in [0x0000u16, 0x0800, 0x1072, 0x1800, 0x2000, 0x3000, 0x4000] {
            let back = zoom_for(image_per_unit(zoom));
            assert!(back.abs_diff(zoom) <= 1, "{zoom:#06x} -> {back:#06x}");
        }
        // Ver 1.5 veces más ancho es abrir el zoom.
        assert!(zoom_for(image_per_unit(0x2000) / ZOOM_OPEN) < 0x2000);
        assert_eq!(zoom_for(0.0), 0);
    }

    /// Las órdenes de zoom de un paso.
    fn zoom_commands(step: &Step) -> Vec<Command> {
        step.commands.iter().copied().filter(|c| matches!(c, Command::ZoomWide(_) | Command::ZoomStop)).collect()
    }

    #[test]
    fn esperandola_abre_el_zoom_y_al_reconocerla_lo_devuelve() {
        // José, 2026-12-12: "cuando no encuentra a la persona, que se
        // coloque en su espacio seguro y alargue un poco el zoom para
        // encontrar de nuevo a la persona".
        let t0 = Instant::now();
        let (mut f, roja, azul, mut t) = roja_y_azul(t0);
        f.set_lost_preset(Some(2));
        f.zoom_reply(0x2000, ms(t0, t));
        // Se va y no vuelve: plano seguro.
        loop {
            let paso = f.on_frame(&[vestida(6, 0.7, &azul)], ms(t0, t));
            t += 33;
            if paso.change == Some(Change::Waiting) {
                break;
            }
            assert!(t < 6000);
        }
        // La cámara va al plano seguro: el zoom cambia un rato. Mientras
        // cambie no se toca; quieto un segundo (y pasado ZOOM_OPEN_AFTER),
        // se abre despacio.
        let desde = t;
        let mut abrio = None;
        while abrio.is_none() {
            let since = t - desde;
            if since % 495 == 0 {
                let zoom = if since < 1500 { 0x2000 - (since as u16) * 2 } else { 0x2000 - 3000 };
                f.zoom_reply(zoom, ms(t0, t));
            }
            let paso = f.on_frame(&[vestida(6, 0.7, &azul)], ms(t0, t));
            if !zoom_commands(&paso).is_empty() {
                abrio = Some((since, zoom_commands(&paso)));
            }
            t += 33;
            assert!(since < 6000, "no abrió el zoom");
        }
        let (cuando, ordenes) = abrio.unwrap();
        assert_eq!(ordenes, vec![Command::ZoomWide(true)]);
        assert!(cuando >= 1500 + ZOOM_STILL.as_millis() as u64, "abrió a los {cuando} ms, con el zoom moviéndose");
        assert!(f.is_zooming());
        let meta = f.zoom_goal.unwrap().target;
        assert_eq!(meta, zoom_for(image_per_unit(0x2000 - 3000) / ZOOM_OPEN));
        // Llega: lo para, y no lo vuelve a abrir.
        f.zoom_reply(meta, ms(t0, t));
        assert_eq!(zoom_commands(&f.on_frame(&[vestida(6, 0.7, &azul)], ms(t0, t))), vec![Command::ZoomStop]);
        t += 33;
        for _ in 0..60 {
            assert!(zoom_commands(&f.on_frame(&[vestida(6, 0.7, &azul)], ms(t0, t))).is_empty());
            t += 33;
        }
        // Vuelve, al centro: se la reconoce y, quieta y dentro del cuadro
        // guía, se cierra el zoom despacio hacia el de antes (0x2000), sin
        // que quede más alta que ZOOM_MAX_HEIGHT.
        let mut cerro = None;
        for _ in 0..150 {
            let paso = f.on_frame(&[vestida(9, 0.5, &roja), vestida(6, 0.8, &azul)], ms(t0, t));
            t += 33;
            if !zoom_commands(&paso).is_empty() {
                cerro = Some(zoom_commands(&paso));
                break;
            }
        }
        assert_eq!(f.target_id(), 9);
        assert_eq!(cerro, Some(vec![Command::ZoomWide(false)]));
        let meta_vuelta = f.zoom_goal.unwrap().target;
        let alto = 0.6 * image_per_unit(meta_vuelta) / image_per_unit(meta);
        assert!(meta_vuelta <= 0x2000 && alto <= ZOOM_MAX_HEIGHT + 0.01, "{meta_vuelta:#06x}, alto {alto}");
        // Si sale del cuadro guía, para el zoom; cuando vuelve, sigue.
        let paso = f.on_frame(&[vestida(9, 0.9, &roja), vestida(6, 0.8, &azul)], ms(t0, t));
        t += 33;
        assert_eq!(zoom_commands(&paso), vec![Command::ZoomStop]);
        let mut siguio = false;
        for _ in 0..150 {
            let paso = f.on_frame(&[vestida(9, 0.5, &roja), vestida(6, 0.8, &azul)], ms(t0, t));
            t += 33;
            if zoom_commands(&paso) == vec![Command::ZoomWide(false)] {
                siguio = true;
                break;
            }
        }
        assert!(siguio);
        f.zoom_reply(meta_vuelta, ms(t0, t));
        assert_eq!(zoom_commands(&f.on_frame(&[vestida(9, 0.5, &roja)], ms(t0, t))), vec![Command::ZoomStop]);
        assert!(!f.is_zooming());
    }

    #[test]
    fn si_el_operador_toca_el_zoom_el_seguimiento_lo_deja() {
        let t0 = Instant::now();
        let (mut f, _, azul, mut t) = esperandola(t0);
        f.zoom_reply(0x2000, ms(t0, t));
        let mut abrio = false;
        for _ in 0..120 {
            let paso = f.on_frame(&[vestida(6, 0.7, &azul)], ms(t0, t));
            t += 33;
            if zoom_commands(&paso) == vec![Command::ZoomWide(true)] {
                abrio = true;
                break;
            }
        }
        assert!(abrio);
        f.manual_zoom();
        assert!(!f.is_zooming());
        for _ in 0..120 {
            assert!(zoom_commands(&f.on_frame(&[vestida(6, 0.7, &azul)], ms(t0, t))).is_empty());
            t += 33;
        }
    }

    #[test]
    fn la_busca_hacia_donde_caminaba() {
        // Sin ropa (detector viejo u objeto sin color): camina a la derecha,
        // pasa detrás de una columna y sale con otro número más allá de
        // REACQUIRE_DISTANCE. Quien quedó atrás a la misma distancia, no.
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.2, 0.5)], 1, None, t0).unwrap();
        f.set_guide(Guide { x: 0.0, y: 0.0, w: 1.0, h: 1.0 });
        let mut t = 0;
        while t <= 1500 {
            f.on_frame(&[person(1, 0.2 + 0.25 * t as f32 / 1000.0, 0.5)], ms(t0, t));
            t += 33;
        }
        let ultima = 0.2 + 0.25 * (t - 33) as f32 / 1000.0;
        while t < 2700 {
            f.on_frame(&[], ms(t0, t));
            t += 33;
        }
        let paso = f.on_frame(&[person(8, ultima + 0.3, 0.5), person(9, ultima - 0.3, 0.5)], ms(t0, t));
        assert_eq!(paso.change, Some(Change::Reacquired { new_id: 8 }));
    }

    #[test]
    fn si_no_llegan_cuadros_detiene_la_camara() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.9, 0.5)], 1, None, t0).unwrap();
        f.on_frame(&[person(1, 0.9, 0.5)], t0);
        assert!(f.is_moving());
        // Llegando cuadros, el tic no hace nada.
        assert!(f.on_tick(ms(t0, 200), ms(t0, 300)).commands.is_empty());
        // Sin cuadros desde hace 400 ms: alto.
        assert_eq!(f.on_tick(t0, ms(t0, 450)).commands, vec![Command::Stop]);
        assert!(!f.is_moving());
    }

    #[test]
    fn apunta_al_pecho_de_las_personas() {
        let t0 = Instant::now();
        // Caja de pies a cabeza centrada en y=0.5: el pecho queda en 0.38,
        // dentro de la zona vertical.
        let p = obj(1, 0.45, 0.2, 0.1, 0.6);
        let mut f = Follow::start(&[p.clone()], 1, None, t0).unwrap();
        assert_eq!(f.on_frame(&[p], ms(t0, 33)).commands, vec![Command::Stop]);
        // Persona muy abajo en el cuadro: pecho en ~0.87 -> inclina hacia abajo.
        let p = obj(1, 0.45, 0.7, 0.1, 0.55);
        let mut f = Follow::start(&[p.clone()], 1, None, t0).unwrap();
        let Command::Move(m) = f.on_frame(&[p], ms(t0, 33)).commands[0] else {
            panic!("debía inclinar");
        };
        assert_eq!(m.direction, PtzDirection::Down);
    }

    /// Lo que pasó en una simulación.
    struct Sim {
        /// (milisegundo, orden) en el orden en que se mandaron.
        commands: Vec<(u64, Command)>,
        /// Distancia real de la persona al centro (anchos de cuadro), por ms.
        errors: Vec<f32>,
        /// Cuándo se dio por perdida (ms), si pasó.
        lost_at: Option<u64>,
        /// Velocidad real del pan (unidades por segundo), por ms.
        speeds: Vec<f32>,
    }

    impl Sim {
        /// Veces que el pan cambió de sentido.
        fn reversals(&self) -> usize {
            let mut last = 0.0f32;
            let mut n = 0;
            for (_, c) in &self.commands {
                if let Command::Move(m) = c {
                    let dir = motion_units(*m).0.signum();
                    if dir != 0.0 && last != 0.0 && dir != last {
                        n += 1;
                    }
                    if dir != 0.0 {
                        last = dir;
                    }
                }
            }
            n
        }
        /// Distancia media al centro en el último segundo.
        fn final_error(&self) -> f32 {
            let tail = &self.errors[self.errors.len() - 1000..];
            tail.iter().map(|e| e.abs()).sum::<f32>() / tail.len() as f32
        }
        /// La mayor distancia al centro pasado el primer segundo.
        fn worst_error(&self) -> f32 {
            self.errors[1000..].iter().fold(0.0, |a, e| a.max(e.abs()))
        }
        /// No manda órdenes más seguido de lo que la cámara aguanta.
        fn assert_rate_ok(&self, what: &str) {
            for pair in self.commands.windows(2) {
                let ((t1, c1), (t2, c2)) = (&pair[0], &pair[1]);
                if let (Command::Move(a), Command::Move(b)) = (c1, c2) {
                    let min = if a == b { RESEND_EVERY } else { MIN_INTERVAL };
                    assert!(t2 - t1 >= min.as_millis() as u64, "{what}: {c1:?}@{t1} -> {c2:?}@{t2}");
                }
            }
        }
    }

    /// Cómo se porta la cámara simulada.
    #[derive(Debug, Clone, Copy)]
    struct Cam {
        /// Cuánto corre la imagen respecto de la tabla (otra cámara, otro
        /// lente).
        ratio: f32,
        /// Aceleración (unidades por segundo cada segundo).
        accel: f32,
        /// Cuánto tarde ve el detector cada cuadro (ms).
        lag: u64,
    }

    /// La PTZOptics de prueba: 1900 es la aceleración que mejor explica lo
    /// medido.
    const MEASURED: Cam = Cam { ratio: 1.0, accel: 1900.0, lag: 400 };

    /// Lazo cerrado contra una cámara que se porta como la PTZOptics medida:
    /// la orden se nota a los 150 ms (el alto a los 100 ms), acelera hasta la
    /// velocidad de la tabla, frena de golpe y el detector ve cada cuadro
    /// 400 ms tarde, a 30 cuadros por segundo, con la caja temblando ~0.01
    /// del cuadro. `ratio` hace que la imagen corra más o menos que en la
    /// tabla (otra cámara, otro lente). `target(t)` es dónde está la persona,
    /// en unidades de pan, a los `t` segundos.
    fn simulate(zoom: u16, ratio: f32, secs: u64, target: impl Fn(f32) -> f32) -> Sim {
        simulate_with(zoom, Cam { ratio, ..MEASURED }, secs, Guide::default(), target)
    }

    /// Como `simulate`, con otra cámara y otro cuadro guía; los errores se
    /// miden desde su centro.
    fn simulate_with(
        zoom: u16,
        cam_kind: Cam,
        secs: u64,
        guide: Guide,
        target: impl Fn(f32) -> f32,
    ) -> Sim {
        simulate_scene(zoom, cam_kind, secs, guide, Scene::default(), target)
    }

    /// Lo que pasa en la escena además de dónde está la persona.
    #[derive(Clone, Copy, Default)]
    struct Scene {
        /// Cada vez que vuelve a verse después de no verse, el detector le da
        /// un número nuevo (BoT-SORT a veces conserva el de antes y a veces
        /// no).
        renumber: bool,
        /// Entre estos milisegundos alguien la tapa: no se ve en ninguna
        /// parte.
        hidden: Option<(u64, u64)>,
        /// Ademanes: en estos milisegundos estira un brazo hacia la derecha
        /// (positivo) o la izquierda, y la caja crece de ese lado ese ancho.
        arm: Option<fn(u64) -> f32>,
    }

    /// Como `simulate_with`, con lo que pasa en la escena.
    fn simulate_scene(
        zoom: u16,
        cam_kind: Cam,
        secs: u64,
        guide: Guide,
        scene: Scene,
        target: impl Fn(f32) -> f32,
    ) -> Sim {
        let Cam { ratio, accel, lag } = cam_kind;
        let (gx, _) = guide.center();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut jitter = move || {
            // Suma de tres uniformes: casi normal, desviación 0.01.
            (0..3)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (seed >> 40) as f32 / (1u64 << 24) as f32
                })
                .sum::<f32>()
                * 0.02
                - 0.03
        };
        let t0 = Instant::now();
        let k = image_per_unit(zoom) * ratio;
        let (mut cam, mut vel, mut want) = (0.0f32, 0.0f32, 0.0f32);
        let mut pending: Vec<(u64, f32)> = Vec::new();
        let mut cam_at: Vec<f32> = Vec::new();
        let mut follow: Option<Follow> = None;
        let mut sim = Sim { commands: Vec::new(), errors: Vec::new(), lost_at: None, speeds: Vec::new() };
        let (mut id, mut hidden) = (1u32, false);
        for t in 0..secs * 1000 {
            while pending.first().is_some_and(|(at, _)| *at <= t) {
                want = pending.remove(0).1;
            }
            if vel * want < 0.0 || want.abs() <= vel.abs() {
                vel = if vel * want < 0.0 { 0.0 } else { want };
            }
            if want.abs() > vel.abs() {
                vel += (want - vel).signum() * (accel / 1000.0).min((want - vel).abs());
            }
            cam += vel / 1000.0;
            cam_at.push(cam);
            sim.speeds.push(vel);
            sim.errors.push(0.5 + k * (target(t as f32 / 1000.0) - cam) - gx);
            if t % 33 != 0 || t < lag {
                continue;
            }
            let seen = t - lag;
            let x = 0.5 + k * (target(seen as f32 / 1000.0) - cam_at[seen as usize]) + jitter();
            let covered = scene.hidden.is_some_and(|(from, to)| (from..to).contains(&seen));
            let visible = (0.05..=0.95).contains(&x) && !covered;
            if visible && hidden && scene.renumber {
                id += 1;
            }
            hidden = !visible;
            let mut body = person(id, x, 0.5);
            if let Some(arm) = scene.arm {
                let reach = arm(seen);
                body.w += reach.abs();
                if reach < 0.0 {
                    body.x += reach;
                }
            }
            let objs = if visible { vec![body] } else { vec![] };
            let now = t0 + Duration::from_millis(t);
            if sim.lost_at.is_some() {
                continue;
            }
            let f = follow.get_or_insert_with(|| {
                let mut f = Follow::start(&objs, id, None, now).expect("empieza en pantalla");
                f.set_zoom(zoom);
                f.set_guide(guide);
                f
            });
            let step = f.on_frame(&objs, now);
            if step.change == Some(Change::Lost) {
                sim.lost_at = Some(t);
            }
            for c in step.commands {
                let (at, v) = match c {
                    Command::Move(m) => (t + 150, motion_units(m).0),
                    Command::Stop => (t + 100, 0.0),
                    Command::RecallPreset(_) | Command::ZoomWide(_) | Command::ZoomStop => continue,
                };
                // La orden nueva pisa a la que todavía no hacía efecto.
                pending.retain(|(a, _)| *a < at);
                pending.push((at, v));
                sim.commands.push((t, c));
            }
        }
        sim
    }

    /// Como `simulate_scene`, pero en vertical: alguien quieto, centrado en
    /// x, con lo de arriba (la cabeza) en `top` con la cámara donde empieza
    /// (negativo: fuera del cuadro) y `height` de alto. El detector solo
    /// encierra lo que se ve. Devuelve las órdenes y dónde quedó la cabeza
    /// en cada milisegundo.
    fn simulate_tilt(zoom: u16, cam_kind: Cam, secs: u64, guide: Guide, top: f32, height: f32) -> (Vec<(u64, Command)>, Vec<f32>) {
        let Cam { ratio, accel, lag } = cam_kind;
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut jitter = move || {
            (0..3)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    (seed >> 40) as f32 / (1u64 << 24) as f32
                })
                .sum::<f32>()
                * 0.02
                - 0.03
        };
        let t0 = Instant::now();
        let k = image_per_unit(zoom) * ratio * TILT_IMAGE_RATIO;
        let (mut cam, mut vel, mut want) = (0.0f32, 0.0f32, 0.0f32);
        let mut pending: Vec<(u64, f32)> = Vec::new();
        let mut cam_at: Vec<f32> = Vec::new();
        let mut follow: Option<Follow> = None;
        let (mut commands, mut tops) = (Vec::new(), Vec::new());
        for t in 0..secs * 1000 {
            while pending.first().is_some_and(|(at, _)| *at <= t) {
                want = pending.remove(0).1;
            }
            if vel * want < 0.0 || want.abs() <= vel.abs() {
                vel = if vel * want < 0.0 { 0.0 } else { want };
            }
            if want.abs() > vel.abs() {
                vel += (want - vel).signum() * (accel / 1000.0).min((want - vel).abs());
            }
            cam += vel / 1000.0;
            cam_at.push(cam);
            tops.push(top - k * cam);
            if t % 33 != 0 || t < lag {
                continue;
            }
            let y = top - k * cam_at[(t - lag) as usize];
            let (seen_top, seen_bottom) = ((y + jitter()).max(0.0), (y + height + jitter()).min(1.0));
            let objs = if seen_bottom - seen_top > 0.05 {
                vec![obj(1, 0.45, seen_top, 0.1, seen_bottom - seen_top)]
            } else {
                vec![]
            };
            let now = t0 + Duration::from_millis(t);
            let f = follow.get_or_insert_with(|| {
                let mut f = Follow::start(&objs, 1, None, now).expect("empieza en pantalla");
                f.set_zoom(zoom);
                f.set_guide(guide);
                f
            });
            for c in f.on_frame(&objs, now).commands {
                let (at, v) = match c {
                    Command::Move(m) => (t + 150, motion_units(m).1),
                    Command::Stop => (t + 100, 0.0),
                    Command::RecallPreset(_) | Command::ZoomWide(_) | Command::ZoomStop => continue,
                };
                pending.retain(|(a, _)| *a < at);
                pending.push((at, v));
                commands.push((t, c));
            }
        }
        (commands, tops)
    }

    #[test]
    fn no_deja_la_cabeza_fuera_del_cuadro() {
        // José, 2026-12-07: de cerca, el pecho quedaba dentro del cuadro guía
        // y la cabeza fuera. Con la caja cortada arriba (la cabeza fuera,
        // más alta que el cuadro o justo en el borde), sube hasta que se ve
        // con aire, sin ir y venir, y ahí se queda; también con un cuadro
        // guía grande como el que tenía.
        let grande = Guide { x: 0.24, y: 0.12, w: 0.42, h: 0.68 };
        for guide in [Guide::default(), grande] {
            for (top, height) in [(-0.2f32, 1.4f32), (-0.08, 1.1), (0.0, 0.9), (0.03, 0.7)] {
                for zoom in ZOOMS {
                    for cam in [MEASURED, Cam { lag: 600, ..MEASURED }, Cam { ratio: 0.5, ..MEASURED }] {
                        let (commands, tops) = simulate_tilt(zoom, cam, 12, guide, top, height);
                        let what = format!("{guide:?} cabeza en {top} alto {height} zoom {zoom:#06x} {cam:?}");
                        let dirs: Vec<f32> = commands
                            .iter()
                            .filter_map(|(_, c)| match c {
                                Command::Move(m) => Some(motion_units(*m).1).filter(|v| *v != 0.0).map(f32::signum),
                                _ => None,
                            })
                            .collect();
                        let vueltas = dirs.windows(2).filter(|w| w[0] != w[1]).count();
                        assert_eq!(vueltas, 0, "{what}: {commands:?}");
                        // La cabeza entra con aire a los 2.5 s como mucho, y no vuelve a salir.
                        let entra = tops.iter().rposition(|v| *v < 0.03).map_or(0, |i| i + 1);
                        assert!(entra <= 2500, "{what}: entró a los {entra} ms ({commands:?})");
                        let fin = *tops.last().unwrap();
                        assert!(fin <= 0.45, "{what}: la cabeza quedó en {fin} ({commands:?})");
                        let quieta = commands.iter().all(|(t, c)| *t < 10_000 || !matches!(c, Command::Move(_)));
                        assert!(quieta, "{what}: {commands:?}");
                    }
                }
            }
        }
    }

    const ZOOMS: [u16; 5] = [0x0000, 0x1072, 0x2000, 0x3000, 0x4000];
    /// Justo al centro del cuadro guía: lo que tolera, más un poco porque la
    /// caja tiembla y el promedio de unos pocos cuadros no la quita del todo.
    const NEAR_CENTER: f32 = CENTERED_X + 0.01;

    #[test]
    fn centra_sin_ir_y_venir_con_cualquier_zoom() {
        for zoom in ZOOMS {
            let k = image_per_unit(zoom);
            let sim = simulate(zoom, 1.0, 8, |_| 0.3 / k);
            let what = format!("zoom {zoom:#06x}");
            assert_eq!(sim.reversals(), 0, "{what}: {:?}", sim.commands);
            assert!(sim.final_error() < NEAR_CENTER, "{what}: quedó a {}", sim.final_error());
            sim.assert_rate_ok(&what);
        }
    }

    #[test]
    fn un_toque_toma_a_quien_el_detector_no_vio_en_el_ultimo_cuadro() {
        // José, 2026-12-20: «no me sigue hasta que aprieto dos, tres y
        // cuatro veces». La caja en pantalla puede ser de unos cuadros atrás.
        let now = Instant::now();
        let pastor = obj(4, 0.4, 0.2, 0.1, 0.5);
        let otro = obj(9, 0.7, 0.2, 0.1, 0.5);
        let mut seen = HashMap::new();
        seen.insert(4, (now - Duration::from_millis(300), pastor.clone()));
        // No está en el último cuadro: se usa su última caja.
        let objs = with_recent(std::slice::from_ref(&otro), Some(&seen), 4, now);
        assert!(Follow::start(&objs, 4, None, now).is_some());
        // Con otro número en el mismo lugar: es ella; no queda como otra.
        let renumerado = obj(12, 0.41, 0.2, 0.1, 0.5);
        let objs = with_recent(&[renumerado, otro.clone()], Some(&seen), 4, now);
        assert!(objs.iter().any(|o| o.id == 4) && !objs.iter().any(|o| o.id == 12));
        // Hace demasiado: no.
        seen.insert(4, (now - CLICK_MEMORY, pastor));
        let objs = with_recent(std::slice::from_ref(&otro), Some(&seen), 4, now);
        assert!(Follow::start(&objs, 4, None, now).is_none());
    }

    #[test]
    fn si_se_queda_a_un_lado_sin_caminar_la_vuelve_a_centrar() {
        // José, 2026-12-20: «se siente muy esquineado el objetivo». Centrada,
        // se corre de a poco hacia un costado y se queda ahí, dentro del
        // cuadro guía (0.09 del centro, el de fábrica tolera 0.12): antes la
        // cámara no se movía; ahora la vuelve a centrar despacio, sin ir y
        // venir.
        for zoom in ZOOMS {
            for ratio in [1.0, 1.4] {
                let k = image_per_unit(zoom);
                // Se corre despacio (como quien se acomoda), sin que cuente
                // como caminar: 0.09 en 6 s.
                let corre = move |t: f32| ((t - 3.0) / 6.0).clamp(0.0, 1.0) * 0.09 / k;
                let sim = simulate(zoom, ratio, 16, corre);
                let what = format!("zoom {zoom:#06x} ratio {ratio}");
                assert_eq!(sim.reversals(), 0, "{what}: {:?}", sim.commands);
                assert!(sim.final_error() < NEAR_CENTER, "{what}: quedó a {}", sim.final_error());
                sim.assert_rate_ok(&what);
            }
        }
    }

    #[test]
    fn la_lleva_al_centro_de_un_cuadro_guia_a_un_lado() {
        // Cuadro a la derecha (centro en 0.7) y la persona quieta en 0.3.
        let guia = Guide { x: 0.55, y: 0.25, w: 0.3, h: 0.5 };
        for zoom in ZOOMS {
            let k = image_per_unit(zoom);
            let sim = simulate_with(zoom, MEASURED, 8, guia, |_| -0.2 / k);
            let what = format!("zoom {zoom:#06x}");
            assert_eq!(sim.reversals(), 0, "{what}: {:?}", sim.commands);
            assert!(sim.final_error() < NEAR_CENTER, "{what}: quedó a {}", sim.final_error());
            sim.assert_rate_ok(&what);
        }
    }

    #[test]
    fn aguanta_camaras_que_corren_la_imagen_distinto() {
        // Otra cámara u otro lente pueden correr la imagen de 0.5 a 1.4 veces
        // lo medido: tiene que centrar y acompañar a quien camina sin ir y
        // venir. (Con 0.5 veces, a quien cruza medio cuadro por segundo ya no
        // lo alcanza, y cuando se detiene tarda hasta 10 s en volver a
        // centrarla, de a poco: eso pide calibrar esa cámara.)
        for ratio in [0.5, 0.7, 1.0, 1.4] {
            for zoom in ZOOMS {
                let k = image_per_unit(zoom) * ratio;
                let what = format!("zoom {zoom:#06x} x{ratio}");
                let quieta = simulate(zoom, ratio, 14, |_| 0.3 / k);
                assert_eq!(quieta.reversals(), 0, "{what}: {:?}", quieta.commands);
                assert!(quieta.final_error() < NEAR_CENTER, "{what}: quedó a {}", quieta.final_error());
                quieta.assert_rate_ok(&what);
                let camina = simulate(zoom, ratio, 16, move |t| (t.clamp(1.0, 5.0) - 1.0) * 0.3 / k);
                assert!(camina.worst_error() < 0.45, "{what}: se alejó {}", camina.worst_error());
                assert!(camina.reversals() <= 1, "{what}: {:?}", camina.commands);
                assert!(camina.final_error() < NEAR_CENTER, "{what}: quedó a {}", camina.final_error());
                camina.assert_rate_ok(&what);
            }
        }
    }

    #[test]
    fn aguanta_camaras_que_aceleran_distinto() {
        // Otra cámara puede tomar velocidad en la mitad o el doble de tiempo
        // que la medida: tiene que centrar sin ir y venir, y acompañar.
        for accel in [1000.0, 4000.0] {
            for zoom in ZOOMS {
                let k = image_per_unit(zoom);
                let what = format!("zoom {zoom:#06x} acelera {accel}");
                let cam = Cam { accel, ..MEASURED };
                let quieta = simulate_with(zoom, cam, 10, Guide::default(), |_| 0.3 / k);
                assert_eq!(quieta.reversals(), 0, "{what}: {:?}", quieta.commands);
                assert!(quieta.final_error() < NEAR_CENTER, "{what}: quedó a {}", quieta.final_error());
                quieta.assert_rate_ok(&what);
                let walk = move |t: f32| (t.clamp(1.0, 5.0) - 1.0) * 0.3 / k;
                let camina = simulate_with(zoom, cam, 14, Guide::default(), walk);
                assert!(camina.worst_error() < 0.3, "{what}: se alejó {}", camina.worst_error());
                assert!(camina.reversals() <= 1, "{what}: {:?}", camina.commands);
                assert!(camina.final_error() < NEAR_CENTER, "{what}: quedó a {}", camina.final_error());
                camina.assert_rate_ok(&what);
            }
        }
    }

    #[test]
    fn aguanta_video_mas_lento() {
        // En otra computadora el detector puede ir más lento y el cuadro
        // llegar 0.6 s tarde en vez de 0.4. (Si llega antes de lo calculado,
        // con todo el zoom y alguien caminando, va y viene: ya pasaba antes
        // de contar la rampa.)
        for lag in [500, 600] {
            for zoom in ZOOMS {
                let k = image_per_unit(zoom);
                let what = format!("zoom {zoom:#06x} atraso {lag} ms");
                let cam = Cam { lag, ..MEASURED };
                let quieta = simulate_with(zoom, cam, 10, Guide::default(), |_| 0.3 / k);
                assert_eq!(quieta.reversals(), 0, "{what}: {:?}", quieta.commands);
                assert!(quieta.final_error() < NEAR_CENTER, "{what}: quedó a {}", quieta.final_error());
                let walk = move |t: f32| (t.clamp(1.0, 5.0) - 1.0) * 0.3 / k;
                let camina = simulate_with(zoom, cam, 14, Guide::default(), walk);
                assert!(camina.worst_error() < 0.45, "{what}: se alejó {}", camina.worst_error());
                assert!(camina.reversals() <= 1, "{what}: {:?}", camina.commands);
                assert!(camina.final_error() < NEAR_CENTER, "{what}: quedó a {}", camina.final_error());
            }
        }
    }


    #[test]
    fn no_pierde_a_quien_camina() {
        // Camina 4 s y se detiene de golpe. Con 0.4 s de atraso del video,
        // quien cruza medio cuadro por segundo llega cerca del borde antes de
        // que la cámara se entere; lo que importa es que no salga (el
        // detector la pierde si su centro pasa de 0.45) y que al pararse la
        // cámara vuelva una sola vez y la deje justo al centro.
        for (paso, limite) in [(0.3, 0.3), (0.5, 0.45)] {
            for zoom in ZOOMS {
                let k = image_per_unit(zoom);
                let walk = move |t: f32| (t.clamp(1.0, 5.0) - 1.0) * paso / k;
                let sim = simulate(zoom, 1.0, 14, walk);
                let what = format!("paso {paso} zoom {zoom:#06x}");
                assert!(sim.worst_error() < limite, "{what}: se alejó {}", sim.worst_error());
                assert!(sim.reversals() <= 1, "{what}: {:?}", sim.commands);
                assert!(sim.final_error() < NEAR_CENTER, "{what}: quedó a {}", sim.final_error());
                sim.assert_rate_ok(&what);
            }
        }
    }

    #[test]
    fn si_sale_por_un_costado_la_busca_hacia_ahi() {
        let t0 = Instant::now();
        for (cx, lado) in [(0.95, PtzDirection::Right), (0.05, PtzDirection::Left)] {
            // La caja toca el borde: sale por ahí. Pasados los STOP_AFTER en
            // que antes se detenía, sigue girando hacia ese lado.
            let objs = [person(1, cx, 0.5)];
            let mut f = Follow::start(&objs, 1, None, t0).unwrap();
            f.set_zoom(0x1072);
            f.on_frame(&objs, t0);
            let mut ordenes = Vec::new();
            for t in (33..450).step_by(33) {
                ordenes.extend(f.on_frame(&[], ms(t0, t)).commands);
            }
            assert!(!ordenes.contains(&Command::Stop), "{ordenes:?}");
            assert!(matches!(f.sent, Sent::Moving(m) if m.direction == lado), "{:?}", f.sent);
            assert_eq!(f.phase(), Phase::Searching);
            // Sin imagen no la busca: girar a ciegas no la encontraría.
            assert_eq!(f.on_tick(ms(t0, 450), ms(t0, 900)).commands, vec![Command::Stop]);
        }
    }

    #[test]
    fn la_busca_un_rato_y_despues_la_espera_quieta() {
        let t0 = Instant::now();
        let objs = [person(1, 0.95, 0.5)];
        let mut f = Follow::start(&objs, 1, Some(4), t0).unwrap();
        f.set_zoom(0x1072);
        f.on_frame(&objs, t0);
        let mut t = 33;
        while f.is_moving() && t < 4000 {
            f.on_frame(&[], ms(t0, t));
            t += 33;
        }
        // Deja de girar a más tardar a los SEARCH_FOR (antes si, caminando
        // como iba, ya la habría dejado atrás), y la espera.
        assert!(t <= SEARCH_FOR.as_millis() as u64 + 33, "giró hasta {t}");
        assert_eq!(f.phase(), Phase::Searching);
        while t < 3900 {
            assert!(f.on_frame(&[], ms(t0, t)).commands.is_empty());
            t += 33;
        }
        let paso = f.on_frame(&[], ms(t0, 4100));
        assert_eq!(paso.change, Some(Change::Lost));
        assert_eq!(paso.commands, vec![Command::RecallPreset(4)]);
    }

    #[test]
    fn al_volver_a_verla_recuerda_a_que_velocidad_iba() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.3, 0.5)], 1, None, t0).unwrap();
        f.set_zoom(0x1072);
        f.sent = Sent::Stopped;
        // Camina a 0.3 del cuadro por segundo, se la deja de ver un segundo y
        // vuelve: hasta tener cuadros nuevos suficientes, va a lo de antes.
        for i in 0..20u64 {
            f.last_box = BBox::of(&person(1, 0.3 + 0.3 * (i as f32 * 0.033), 0.5));
            f.add_sample(ms(t0, 400 + 33 * i));
        }
        let antes = f.person_velocity().0;
        assert!(antes > 0.2, "{antes}");
        f.add_sample(ms(t0, 2000));
        assert_eq!(f.samples.len(), 1);
        assert_eq!(f.person_velocity().0, antes);
        // Si al cruzarse les intercambian los números, lo de antes no vale:
        // pudo ser de la otra persona.
        let (mut f, roja, azul, mut t) = roja_y_azul(t0);
        let m = mezcla(&roja, &azul);
        f.on_frame(&[vestida(5, 0.5, &m), vestida(6, 0.52, &m)], ms(t0, t));
        t += 33;
        f.velocity_before = Some((0.5, 0.0));
        for _ in 0..LOOK_CONFIRM {
            f.on_frame(&[vestida(6, 0.3, &roja), vestida(5, 0.7, &azul)], ms(t0, t));
            t += 33;
        }
        assert_eq!(f.target_id(), 6);
        assert_eq!(f.velocity_before, None);
    }

    /// Camina `paso` anchos de cuadro por segundo desde el segundo 1 durante
    /// `secs` segundos, y se detiene.
    fn walk(zoom: u16, paso: f32, secs: f32) -> impl Fn(f32) -> f32 {
        let k = image_per_unit(zoom);
        move |t: f32| (t.clamp(1.0, 1.0 + secs) - 1.0) * paso / k
    }

    #[test]
    fn acompana_sin_parar_a_quien_camina_despacio() {
        // José, 2026-12-07: al seguirla hace pausas, mueve la cámara a
        // saltos. Ya alcanzada, a quien caminaba a menos de 0.2 anchos por
        // segundo la alcanzaba, paraba, esperaba al video y volvía a
        // arrancar. Ahora la acompaña sin parar; con mucho zoom, desde lo
        // que la velocidad 1 permite (más despacio, la cámara se le
        // adelanta: tiene que parar).
        for (zoom, desde) in [(0x0000u16, 0.1f32), (0x1072, 0.1), (0x2000, 0.15), (0x3000, 0.2)] {
            for paso in [0.1f32, 0.15, 0.2, 0.3, 0.5].into_iter().filter(|p| *p >= desde) {
                let sim = simulate(zoom, 1.0, 12, walk(zoom, paso, 10.0));
                // Del segundo 3 al 11: ya la alcanzó y sigue caminando.
                let tramo = &sim.speeds[3000..11000];
                let paradas = tramo.windows(2).filter(|w| w[0] != 0.0 && w[1] == 0.0).count();
                let peor = sim.errors[3000..11000].iter().fold(0.0f32, |a, e| a.max(e.abs()));
                let what = format!("zoom {zoom:#06x} paso {paso}");
                assert_eq!(paradas, 0, "{what}: {:?}", sim.commands);
                assert!(peor < 0.25, "{what}: se alejó {peor}");
            }
        }
    }

    #[test]
    fn no_la_pierde_si_sale_rapido_del_cuadro() {
        // José, 2026-12-07: si la persona sale rápido del cuadro, se pierde.
        // Con 0.4 s de atraso del video, quien camina rápido sale antes de
        // que la cámara alcance a girar; la cámara se detenía y la daba por
        // perdida (antes de buscarla hacia donde salió, desde 0.8 anchos por
        // segundo con cualquier zoom). Al volver a verla puede tener el
        // mismo número o uno nuevo. Con el zoom más abierto, a un ancho por
        // segundo la cámara no gira tan rápido: no se prueba.
        for renumber in [false, true] {
            for paso in [0.6, 0.8, 1.0] {
                for zoom in ZOOMS.into_iter().filter(|z| paso < 1.0 || *z > 0) {
                    let scene = Scene { renumber, hidden: None, arm: None };
                    let sim = simulate_scene(zoom, MEASURED, 14, Guide::default(), scene, walk(zoom, paso, 3.0));
                    let what = format!("paso {paso} zoom {zoom:#06x} número nuevo {renumber}");
                    assert_eq!(sim.lost_at, None, "{what}: {:?}", sim.commands);
                    assert!(sim.final_error() < NEAR_CENTER, "{what}: quedó a {}", sim.final_error());
                    assert!(sim.reversals() <= 3, "{what}: {:?}", sim.commands);
                    sim.assert_rate_ok(&what);
                }
            }
        }
    }

    #[test]
    fn si_sale_y_se_detiene_la_encuentra_sin_pasarse() {
        for paso in [0.8, 1.0, 1.4] {
            for secs in [0.6, 0.9] {
                for zoom in ZOOMS {
                    let sim = simulate_scene(zoom, MEASURED, 12, Guide::default(), Scene::default(), walk(zoom, paso, secs));
                    let what = format!("paso {paso} por {secs} s zoom {zoom:#06x}");
                    assert_eq!(sim.lost_at, None, "{what}: {:?}", sim.commands);
                    assert!(sim.final_error() < NEAR_CENTER, "{what}: quedó a {}", sim.final_error());
                    assert!(sim.reversals() <= 1, "{what}: {:?}", sim.commands);
                    sim.assert_rate_ok(&what);
                }
            }
        }
    }

    #[test]
    fn si_la_tapan_junto_al_borde_no_gira_hasta_perderla() {
        // Quieta junto al borde, alguien la tapa 2 s: puede parecer que
        // salió del cuadro, pero la cámara no gira tanto como para dejarla
        // fuera del otro lado.
        for x in [0.9, 0.93] {
            for ratio in [1.0, 1.4] {
                for zoom in ZOOMS {
                    let k = image_per_unit(zoom) * ratio;
                    let scene = Scene { renumber: false, hidden: Some((600, 2600)), arm: None };
                    let cam = Cam { ratio, ..MEASURED };
                    let sim = simulate_scene(zoom, cam, 10, Guide::default(), scene, move |_| (x - 0.5) / k);
                    let what = format!("en {x} zoom {zoom:#06x} x{ratio}");
                    assert_eq!(sim.lost_at, None, "{what}: {:?}", sim.commands);
                    assert!(sim.worst_error() < 0.45, "{what}: se alejó {}", sim.worst_error());
                    assert!(sim.final_error() < NEAR_CENTER, "{what}: quedó a {}", sim.final_error());
                    assert!(sim.reversals() <= 2, "{what}: {:?}", sim.commands);
                }
            }
        }
    }

    /// Cuántas veces cambió la velocidad del pan entre estos milisegundos.
    fn speed_changes(sim: &Sim, from: u64, to: u64) -> usize {
        let mut last = None;
        let mut n = 0;
        for (t, c) in sim.commands.iter().filter(|(t, _)| (from..to).contains(t)) {
            let v = match c {
                Command::Move(m) => motion_units(*m).0,
                _ => 0.0,
            };
            if last.is_some_and(|l| l != v) {
                n += 1;
            }
            last = Some(v);
            let _ = t;
        }
        n
    }

    #[test]
    fn acompana_a_paso_parejo_sin_cambiar_de_velocidad_a_cada_rato() {
        // José, 2026-12-12: "el movimiento no es suave, es brusco". Caminando
        // parejo, lo pedido caía entre dos velocidades y la cámara alternaba
        // 4 y 5 (o 2 y 3) cada 130 ms: 20 cambios o más entre el segundo 2.5
        // y el 7. Ahora conserva la que lleva hasta que haga falta otra.
        for (zoom, paso) in [(0x1072u16, 0.3f32), (0x2000, 0.15), (0x2000, 0.3), (0x3000, 0.3)] {
            let sim = simulate(zoom, 1.0, 10, walk(zoom, paso, 6.0));
            let cambios = speed_changes(&sim, 2500, 7000);
            let what = format!("zoom {zoom:#06x} paso {paso}");
            assert!(cambios <= 12, "{what}: {cambios} cambios {:?}", sim.commands);
            assert!(sim.worst_error() < 0.3, "{what}: se alejó {}", sim.worst_error());
        }
    }

    #[test]
    fn si_deja_de_verla_un_momento_mientras_camina_no_frena() {
        // Con la cámara girando, el video se borronea y el detector la
        // pierde unos cuadros en medio del cuadro (con el mismo número o con
        // uno nuevo). Antes la cámara paraba a los 0.3 s y al volver a verla
        // arrancaba de golpe para alcanzarla.
        for renumber in [false, true] {
            for (zoom, paso) in [(0x1072u16, 0.5f32), (0x2000, 0.3), (0x3000, 0.2)] {
                let scene = Scene { renumber, hidden: Some((3000, 3500)), arm: None };
                let sim = simulate_scene(zoom, MEASURED, 14, Guide::default(), scene, walk(zoom, paso, 6.0));
                let what = format!("zoom {zoom:#06x} paso {paso} número nuevo {renumber}");
                let paradas = sim.speeds[2500..7000].windows(2).filter(|w| w[0] != 0.0 && w[1] == 0.0).count();
                assert_eq!(paradas, 0, "{what}: {:?}", sim.commands);
                assert_eq!(sim.lost_at, None, "{what}");
                assert!(sim.worst_error() < 0.45, "{what}: se alejó {}", sim.worst_error());
                assert!(sim.final_error() < NEAR_CENTER, "{what}: quedó a {}", sim.final_error());
                sim.assert_rate_ok(&what);
            }
        }
        // Si se detiene mientras no se ve, la cámara se pasa un poco y
        // vuelve, sin perderla.
        for zoom in ZOOMS {
            let scene = Scene { renumber: true, hidden: Some((3000, 3600)), arm: None };
            let sim = simulate_scene(zoom, MEASURED, 12, Guide::default(), scene, walk(zoom, 0.3, 2.3));
            let what = format!("se detiene tapada, zoom {zoom:#06x}");
            assert_eq!(sim.lost_at, None, "{what}");
            assert!(sim.worst_error() < 0.45, "{what}: se alejó {}", sim.worst_error());
            assert!(sim.final_error() < NEAR_CENTER, "{what}: quedó a {}", sim.final_error());
            assert!(sim.reversals() <= 1, "{what}: {:?}", sim.commands);
        }
    }

    /// Quien predica quieto y hace ademanes: cada 3 s estira el brazo 1.5 s,
    /// una vez a cada lado. La caja crece de ese lado; la persona no se movió.
    fn ademanes(t: u64) -> f32 {
        let (n, en) = (t / 3000, t % 3000);
        if t < 2000 || en >= 1500 {
            0.0
        } else if n % 2 == 0 {
            0.2
        } else {
            -0.2
        }
    }

    #[test]
    fn los_ademanes_no_mueven_la_camara() {
        // Sin `Body` mandaba 33 a 53 órdenes y arrancaba 12 a 16 veces.
        for zoom in ZOOMS {
            for x in [0.0f32, 0.05, -0.08] {
                let k = image_per_unit(zoom);
                let scene = Scene { arm: Some(ademanes), ..Scene::default() };
                let sim = simulate_scene(zoom, MEASURED, 20, Guide::default(), scene, move |_| x / k);
                let after = sim.commands.iter().filter(|(t, _)| *t >= 2000).count();
                assert!(after <= 4, "zoom {zoom:#06x} a {x}: {:?}", sim.commands);
                assert!(sim.final_error().abs() < NEAR_CENTER + 0.02, "zoom {zoom:#06x} a {x}: {}", sim.final_error());
            }
        }
    }

    #[test]
    fn con_un_brazo_estirado_sigue_a_quien_camina() {
        // Camina con el brazo estirado todo el tiempo: no se pierde ni queda
        // corrida la silueta.
        fn siempre(t: u64) -> f32 {
            if t < 1500 { 0.0 } else { 0.15 }
        }
        for zoom in ZOOMS {
            let scene = Scene { arm: Some(siempre), ..Scene::default() };
            let sim = simulate_scene(zoom, MEASURED, 12, Guide::default(), scene, walk(zoom, 0.2, 6.0));
            assert!(sim.lost_at.is_none(), "zoom {zoom:#06x}");
            assert!(sim.final_error().abs() < NEAR_CENTER + 0.02, "zoom {zoom:#06x}: {}", sim.final_error());
        }
    }

    // José, 2026-12-13: "El pastor ... paró a un hermano y los dos estaban
    // en el foco ... por un momento empezó a detectar los dos y perdió al
    // pastor teniéndolo enfrente ... se fue al plano seguro". El pastor es
    // la roja (#5, al centro); el hermano, la azul (#6), se le acerca y se
    // quedan juntos, tapándose.

    /// Sigue a la roja al centro, con la azul lejos, hasta aprender la ropa
    /// de las dos; después la azul se le pega en un segundo. Devuelve el
    /// tiempo.
    fn el_hermano_se_acerca(t0: Instant) -> (Follow, Vec<f32>, Vec<f32>, u64) {
        let (roja, azul) = (ropa(0), ropa(16));
        let lejos = [vestida(5, 0.5, &roja), vestida(6, 0.85, &azul)];
        let mut f = Follow::start(&lejos, 5, None, t0).unwrap();
        f.set_lost_preset(Some(2));
        let mut t = 0;
        for _ in 0..20 {
            f.on_frame(&lejos, ms(t0, t));
            t += 33;
        }
        for i in 1..=30u64 {
            let x = 0.85 - (0.85 - 0.57) * i as f32 / 30.0;
            let tapan = x < 0.585;
            let r = if tapan { mezcla(&roja, &azul) } else { roja.clone() };
            let a = if tapan { mezcla(&azul, &roja) } else { azul.clone() };
            let paso = f.on_frame(&[vestida(5, 0.5, &r), vestida(6, x, &a)], ms(t0, t));
            assert_eq!(paso.change, None, "{paso:?}");
            t += 33;
        }
        assert_eq!(f.target_id(), 5);
        (f, roja, azul, t)
    }

    /// `frames` durante `dur` ms: falla si la da por perdida, va al plano
    /// seguro o se pasa a otro número que no sea `ok`.
    fn juntos(f: &mut Follow, t0: Instant, t: &mut u64, dur: u64, ok: &[u32], frame: &dyn Fn() -> Vec<TrackObject>) {
        let fin = *t + dur;
        while *t < fin {
            let paso = f.on_frame(&frame(), ms(t0, *t));
            assert!(!paso.commands.contains(&Command::RecallPreset(2)), "fue al plano seguro a los {t} ms");
            match paso.change {
                None | Some(Change::Searching) | Some(Change::Found) => {}
                Some(Change::Reacquired { new_id }) if ok.contains(&new_id) => {}
                other => panic!("a los {t} ms: {other:?}"),
            }
            *t += 33;
        }
    }

    /// Ya separados: hasta que se siga a `id` (o falla a los 3 s).
    fn vuelve_a(f: &mut Follow, t0: Instant, t: &mut u64, id: u32, frame: &[TrackObject]) {
        let desde = *t;
        while f.target_id() != id || f.phase() == Phase::Waiting {
            f.on_frame(frame, ms(t0, *t));
            *t += 33;
            assert!(*t - desde < 3000, "no volvió a seguir a #{id}: sigue a #{} ({:?})", f.target_id(), f.phase());
        }
        assert_ne!(f.phase(), Phase::Waiting);
    }

    #[test]
    fn juntos_en_una_sola_caja_no_va_al_plano_seguro() {
        // El detector ve a los dos como una sola persona, con el número de
        // él, ocho segundos (el doble de lo que tardaba en irse).
        let t0 = Instant::now();
        let (mut f, roja, azul, mut t) = el_hermano_se_acerca(t0);
        let una = vestida(6, 0.535, &mezcla(&azul, &roja));
        juntos(&mut f, t0, &mut t, 8000, &[], &|| vec![una.clone()]);
        assert_ne!(f.target_id(), 6, "nunca lo sigue a él");
        // Se separan: ella vuelve con otro número, él se va con el suyo.
        vuelve_a(&mut f, t0, &mut t, 11, &[vestida(11, 0.5, &roja), vestida(6, 0.8, &azul)]);
    }

    #[test]
    fn juntos_con_un_numero_nuevo_la_sigue_a_ella() {
        // A ella le dan otro número mientras se tapan (#11): se la sigue con
        // ese número y nunca va al plano seguro.
        let t0 = Instant::now();
        let (mut f, roja, azul, mut t) = el_hermano_se_acerca(t0);
        let (r, a) = (mezcla(&roja, &azul), mezcla(&azul, &roja));
        juntos(&mut f, t0, &mut t, 8000, &[11], &|| vec![vestida(11, 0.5, &r), vestida(6, 0.57, &a)]);
        vuelve_a(&mut f, t0, &mut t, 11, &[vestida(11, 0.5, &roja), vestida(6, 0.8, &azul)]);
    }

    #[test]
    fn juntos_con_los_numeros_cruzados_no_sigue_al_hermano() {
        // BoT-SORT le da a ella el número de él (#6) y a él uno nuevo (#13).
        // Antes se aceptaba #13 (nuevo, justo donde estaba ella, y con la
        // ropa de los dos mezclada parecía ella): se seguía al hermano.
        let t0 = Instant::now();
        let (mut f, roja, azul, mut t) = el_hermano_se_acerca(t0);
        let (r, a) = (mezcla(&roja, &azul), mezcla(&azul, &roja));
        juntos(&mut f, t0, &mut t, 8000, &[], &|| vec![vestida(6, 0.5, &r), vestida(13, 0.57, &a)]);
        assert_ne!(f.target_id(), 13);
        // Al separarse, se la reconoce por la ropa con el número de él.
        vuelve_a(&mut f, t0, &mut t, 6, &[vestida(6, 0.5, &roja), vestida(13, 0.8, &azul)]);
    }

    #[test]
    fn si_de_verdad_se_fue_va_al_plano_seguro_aunque_el_otro_siga_ahi() {
        // Con la caja de él quieta donde estaba ella, a los `HIDDEN_MAX` se
        // da por perdida igual.
        let t0 = Instant::now();
        let (mut f, roja, azul, mut t) = el_hermano_se_acerca(t0);
        let _ = roja;
        let el = vestida(6, 0.535, &azul);
        let desde = t;
        loop {
            let paso = f.on_frame(&[el.clone()], ms(t0, t));
            if paso.change == Some(Change::Waiting) {
                assert!(paso.commands.contains(&Command::RecallPreset(2)));
                break;
            }
            t += 33;
            assert!(t - desde < HIDDEN_MAX.as_millis() as u64 + 1000, "no se rindió");
        }
        let tardo = t - desde;
        assert!(tardo + 100 >= HIDDEN_MAX.as_millis() as u64, "se rindió a los {tardo} ms");
    }

    /// Sin nadie cerca, deja de verse: cuántos ms hasta ir al plano seguro.
    fn hasta_el_plano_seguro(segundos: Option<u64>) -> u64 {
        let t0 = Instant::now();
        let (mut f, _roja, azul, mut t) = roja_y_azul(t0);
        f.set_lost_preset(Some(2));
        if let Some(s) = segundos {
            f.set_lost_after(s);
        }
        let desde = t;
        loop {
            let paso = f.on_frame(&[vestida(6, 0.7, &azul)], ms(t0, t));
            if paso.commands.contains(&Command::RecallPreset(2)) {
                return t - desde;
            }
            t += 33;
            assert!(t - desde < 70_000, "nunca fue al plano seguro");
        }
    }

    #[test]
    fn los_segundos_antes_del_plano_seguro_se_eligen() {
        let cerca = |ms: u64, s: u64| ms.abs_diff(s * 1000) <= 50;
        assert!(cerca(hasta_el_plano_seguro(None), 4), "por defecto, 4 s");
        assert!(cerca(hasta_el_plano_seguro(Some(10)), 10));
        assert!(cerca(hasta_el_plano_seguro(Some(2)), 2));
        // Fuera de lo que se puede elegir, lo más cercano.
        assert!(cerca(hasta_el_plano_seguro(Some(0)), LOST_AFTER_RANGE.0));
    }
}
