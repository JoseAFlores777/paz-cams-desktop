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
//!   última vez.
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
use crate::tracker::{TrackObject, TrackerMessage};
use crate::visca::{
    pan_tilt, pan_tilt_stop, parse_zoom_position, recall_preset, zoom_inquiry, PtzDirection,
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
/// Mínimo entre dos órdenes de movimiento distintas (no saturar la cámara).
const MIN_INTERVAL: Duration = Duration::from_millis(120);
/// Se repite la misma orden cada tanto por si se perdió un paquete UDP.
const RESEND_EVERY: Duration = Duration::from_secs(1);
/// Sin ver a la persona este tiempo, la cámara se detiene.
const STOP_AFTER: Duration = Duration::from_millis(300);
/// Sin verla este tiempo, se da por perdida.
const LOST_AFTER: Duration = Duration::from_secs(4);
/// Para aceptar un número nuevo como la misma persona: tan cerca de donde se
/// le vio por última vez (distancia entre centros, en fracción del cuadro)...
const REACQUIRE_DISTANCE: f32 = 0.25;
/// ...y de tamaño parecido (alto de la caja, nueva / anterior). La distancia
/// se mide también desde donde estaría si siguió caminando (hasta
/// `REACQUIRE_AHEAD` de camino).
const REACQUIRE_SIZE_RATIO: (f32, f32) = (0.5, 2.0);
const REACQUIRE_AHEAD: Duration = Duration::from_millis(1500);
/// Ropa ("look": histograma de colores; el parecido va de 0 a 1). Desde
/// `LOOK_SAME` se ve como la persona seguida; por debajo de `LOOK_DIFFERENT`,
/// claramente no. Entre medio (dos trajes oscuros) la ropa no decide nada.
const LOOK_SAME: f32 = 0.7;
const LOOK_DIFFERENT: f32 = 0.5;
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
/// Dos cajas se tapan si comparten más que esto del área de la más chica:
/// mientras se cruzan, la ropa de una se mezcla con la de la otra.
const OVERLAP: f32 = 0.15;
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
/// Lo que se le resta a la velocidad estimada, para que el temblor de la
/// caja no mueva la cámara.
const VELOCITY_DEADBAND: f32 = 0.04;
/// Desde esta velocidad (anchos de cuadro por segundo) la persona "camina":
/// la cámara la acompaña aunque ya esté centrada, en vez de parar y arrancar.
const WALKING: f32 = 0.08;
/// Lo mandado que se recuerda, para descontar lo que la cámara se movió.
const HISTORY_KEEP: Duration = Duration::from_secs(2);
/// Cada cuánto se le pregunta el zoom a la cámara mientras se sigue (el
/// operador puede cambiarlo), y cuánto se espera la respuesta.
const ZOOM_POLL_EVERY: Duration = Duration::from_millis(500);
const ZOOM_REPLY_TIMEOUT: Duration = Duration::from_millis(300);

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Following,
    Searching,
}

/// Qué cambió en un paso, para avisarle a la interfaz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// La persona se sigue ahora con otro número: volvió a verse con uno
    /// nuevo, o al cruzarse con alguien el detector les cambió los números.
    Reacquired { new_id: u32 },
    Searching,
    Found,
    /// No volvió: se terminó el seguimiento.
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
    /// Los últimos cuadros de la persona: (cuándo se tomó, dónde estaba el
    /// punto de mira en x, en y), para estimar hacia dónde camina.
    samples: Vec<(Instant, f32, f32)>,
    guide: Guide,
    /// Su ropa, aprendida en los cuadros en que no se tapaba con nadie.
    look: Option<Look>,
    /// La ropa de los demás números la última vez que se vieron solos (y no
    /// se veían como ella).
    others_look: HashMap<u32, Vec<f32>>,
    /// Otro número que se ve como ella, y en cuántos cuadros seguidos.
    switch_to: Option<(u32, u32)>,
    /// Cuándo se anotó en el log cuánto se parece cada uno a ella.
    look_logged_at: Option<Instant>,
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

/// Cuánto se parecen dos histogramas de ropa (lo que comparten: 0 a 1).
fn similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b).map(|(x, y)| x.min(*y)).sum()
}

/// Si `o` no se tapa con nadie de su clase en el cuadro.
fn alone(o: &TrackObject, objects: &[TrackObject]) -> bool {
    objects.iter().all(|p| p.id == o.id || p.label != o.label || !overlap(o, p))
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
            others: objects.iter().map(|o| o.id).filter(|id| *id != target_id).collect(),
            phase: Phase::Following,
            sent: Sent::Nothing,
            last_sent_at: None,
            lost_preset,
            zoom: None,
            history: Vec::new(),
            axis_stopped_at: [None, None],
            // Al empezar la deja justo al centro, aunque ya esté dentro del
            // cuadro guía.
            centering: [Some(Centering::START); 2],
            samples: Vec::new(),
            guide: Guide::default(),
            look: None,
            others_look: HashMap::new(),
            switch_to: None,
            look_logged_at: None,
        })
    }

    /// La posición del zoom que contestó la cámara.
    pub fn set_zoom(&mut self, zoom: u16) {
        self.zoom = Some(zoom);
    }

    /// Cambia el cuadro guía (también a mitad de un seguimiento).
    pub fn set_guide(&mut self, guide: Guide) {
        self.guide = guide.clamped();
        // La lleva al centro del cuadro nuevo (también si cae dentro de él).
        self.centering = [Some(Centering::START); 2];
    }

    /// Cambia adónde ir si se pierde de vista (también a mitad de un
    /// seguimiento).
    pub fn set_lost_preset(&mut self, preset: Option<u8>) {
        self.lost_preset = preset;
    }

    pub fn target_id(&self) -> u32 {
        self.target_id
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Si la cámara quedó en movimiento por una orden de este seguimiento.
    pub fn is_moving(&self) -> bool {
        matches!(self.sent, Sent::Moving(_))
    }

    /// Un cuadro nuevo del detector.
    pub fn on_frame(&mut self, objects: &[TrackObject], now: Instant) -> Step {
        let mut step = Step::default();

        let mut target = objects.iter().find(|o| o.id == self.target_id);
        let new = match target {
            Some(t) => self.swapped(objects, t),
            None => self.reacquire(objects, now),
        };
        if let Some(new) = new {
            let by_look = matches!(self.switch_to, Some((id, _)) if id == new.id);
            let model = self.look.as_ref().filter(|l| l.ready());
            let like = |o: &TrackObject| match (model, o.look.as_deref()) {
                (Some(m), Some(l)) => format!("{:.2}", similarity(l, &m.hist)),
                _ => "?".to_string(),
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
            self.switch_to = None;
            step.change = Some(Change::Reacquired { new_id: new.id });
            target = Some(new);
            // Su velocidad se estima de cero.
            self.samples.clear();
        }

        let Some(target) = target else {
            self.on_missing(now, &mut step);
            return step;
        };

        self.last_box = BBox::of(target);
        self.last_seen = now;
        self.add_sample(now);
        self.others
            .extend(objects.iter().map(|o| o.id).filter(|id| *id != self.target_id));
        self.learn_looks(objects);
        self.log_looks(objects, now);
        if self.phase == Phase::Searching {
            self.phase = Phase::Following;
            if step.change.is_none() {
                step.change = Some(Change::Found);
            }
        }

        let desired = self.desired_motion(now);
        self.send(desired, now, &mut step);
        step
    }

    /// Pasa el tiempo sin cuadros nuevos (el stream se cayó o el detector se
    /// atrasó). Solo actúa si de verdad no llegan cuadros.
    pub fn on_tick(&mut self, last_frame: Instant, now: Instant) -> Step {
        let mut step = Step::default();
        if now.duration_since(last_frame) >= STALE_FRAMES {
            self.on_missing(now, &mut step);
        }
        step
    }

    fn on_missing(&mut self, now: Instant, step: &mut Step) {
        let gone = now.duration_since(self.last_seen);
        if gone >= LOST_AFTER {
            if self.is_moving() {
                step.commands.push(Command::Stop);
            }
            if let Some(preset) = self.lost_preset {
                step.commands.push(Command::RecallPreset(preset));
            }
            self.mark_sent(Sent::Stopped, now);
            step.change = Some(Change::Lost);
            return;
        }
        if gone >= STOP_AFTER {
            if self.sent != Sent::Stopped {
                step.commands.push(Command::Stop);
                self.mark_sent(Sent::Stopped, now);
            }
            if self.phase == Phase::Following {
                self.phase = Phase::Searching;
                step.change = Some(Change::Searching);
            }
        }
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
        let (lx, ly) = self.last_box.center();
        let (vx, vy) = self.person_velocity();
        let ahead = now.saturating_duration_since(self.last_seen).min(REACQUIRE_AHEAD).as_secs_f32();
        // En el cuadro: lo que caminó menos lo que giró la cámara (el
        // cuadro de ahora la muestra como estaba FRAME_AGE antes).
        let (kx, ky) = self.image_per_unit();
        let shown = |t: Instant| t.checked_sub(FRAME_AGE).unwrap_or(t);
        let (pan, tilt) = self.turned_between(shown(self.last_seen), shown(now));
        let (px, py) = (lx + vx * ahead - kx * pan, ly + vy * ahead - ky * tilt);
        let model = self.look.as_ref().filter(|l| l.ready()).map(|l| l.hist.clone());
        let near = objects
            .iter()
            .filter(|o| o.label == self.label && !self.others.contains(&o.id))
            .filter(|o| {
                let ratio = if self.last_box.h > 0.0 { o.h / self.last_box.h } else { 1.0 };
                ratio >= REACQUIRE_SIZE_RATIO.0 && ratio <= REACQUIRE_SIZE_RATIO.1
            })
            .filter(|o| match (&model, &o.look) {
                (Some(m), Some(l)) => similarity(l, m) >= LOOK_DIFFERENT,
                _ => true,
            })
            .map(|o| {
                let (cx, cy) = BBox::of(o).center();
                let from_last = ((cx - lx).powi(2) + (cy - ly).powi(2)).sqrt();
                let from_ahead = ((cx - px).powi(2) + (cy - py).powi(2)).sqrt();
                (o, from_last.min(from_ahead))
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

    /// Si el número que se sigue ya no es ella: al cruzarse con alguien,
    /// BoT-SORT a veces les intercambia los números. Se nota en la ropa: con
    /// los dos ya sin taparse, el número seguido no se ve como ella y otro sí,
    /// varios cuadros seguidos. Devuelve ese otro.
    fn swapped<'a>(&mut self, objects: &'a [TrackObject], target: &TrackObject) -> Option<&'a TrackObject> {
        let model = self.look.as_ref().filter(|l| l.ready())?;
        let unlike = target
            .look
            .as_deref()
            .is_some_and(|l| alone(target, objects) && similarity(l, &model.hist) < LOOK_DIFFERENT);
        if !unlike {
            self.switch_to = None;
            return None;
        }
        let candidate = self.look_match(objects, &[BBox::of(target).center()])?;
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
            let model = &self.look.as_ref().filter(|l| l.ready())?.hist;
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
                    (!was_other || changed).then(|| (o, similarity(look, model)))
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
    fn learn_looks(&mut self, objects: &[TrackObject]) {
        for o in objects.iter().filter(|o| o.label == self.label && alone(o, objects)) {
            let Some(look) = o.look.as_deref() else { continue };
            if o.id == self.target_id {
                match &mut self.look {
                    None => self.look = Some(Look { hist: look.to_vec(), samples: 1 }),
                    Some(l) if !l.ready() || similarity(look, &l.hist) >= LOOK_DIFFERENT => l.learn(look),
                    Some(_) => {}
                }
            } else {
                let like_her = self
                    .look
                    .as_ref()
                    .is_some_and(|l| l.ready() && similarity(look, &l.hist) >= LOOK_SAME);
                if !like_her {
                    self.others_look.insert(o.id, look.to_vec());
                }
            }
        }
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
        let Some(model) = self.look.as_ref().filter(|l| l.ready()) else { return };
        let parts: Vec<String> = objects
            .iter()
            .filter(|o| o.label == self.label)
            .filter_map(|o| {
                let look = o.look.as_deref()?;
                let mark = if alone(o, objects) { "" } else { "*" };
                Some(format!("#{}{} {:.2}", o.id, mark, similarity(look, &model.hist)))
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
        // Acercándose al centro, cuánto falta se cuenta por lo que giró.
        let ex = moving_x.and(self.nudge_remaining(0, now)).unwrap_or(ex);
        let ey = moving_y.and(self.nudge_remaining(1, now)).unwrap_or(ey);
        let horiz = self.axis(
            0,
            Axis {
                error: ex,
                velocity: vx,
                dead: dead_x,
                stop: (dead_x / 2.0).min(STOP_X),
                centered: (dead_x / 2.0).min(STOP_X).min(CENTERED_X),
                rest_error: self.rest_error(0, now),
                image_per_unit: kx,
                max_speed: MAX_SPEED_PAN,
            },
            moving_x,
            now,
        );
        let vert = self.axis(
            1,
            Axis {
                error: ey,
                velocity: vy,
                dead: dead_y,
                stop: (dead_y / 2.0).min(STOP_Y),
                centered: (dead_y / 2.0).min(STOP_Y).min(CENTERED_Y),
                rest_error: self.rest_error(1, now),
                image_per_unit: ky,
                max_speed: MAX_SPEED_TILT,
            },
            moving_y,
            now,
        );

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
                (None, Some(c), _) if !settling && (centered || c.nudges >= MAX_NUDGES) => None,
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

    /// Dónde está el punto de mira en el último cuadro: el pecho de una
    /// persona, el centro de un objeto.
    fn aim_point(&self) -> (f32, f32) {
        let b = self.last_box;
        let aim_y = if self.label == "person" { PERSON_AIM_Y } else { 0.5 };
        (b.x + b.w / 2.0, b.y + b.h * aim_y)
    }

    fn add_sample(&mut self, now: Instant) {
        let taken = now.checked_sub(FRAME_AGE).unwrap_or(now);
        // Un hueco (la taparon, el detector se atrasó): se empieza de nuevo.
        if self.samples.last().is_some_and(|(t, ..)| taken.duration_since(*t) > STOP_AFTER) {
            self.samples.clear();
        }
        let (ax, ay) = self.aim_point();
        self.samples.push((taken, ax, ay));
        while self.samples.first().is_some_and(|(t, ..)| taken.duration_since(*t) > VELOCITY_WINDOW) {
            self.samples.remove(0);
        }
    }

    /// A qué velocidad se mueve la persona por la escena (fracción del
    /// cuadro por segundo): lo que se corrió en el cuadro más lo que giró la
    /// cámara mientras tanto. Cero si no hay cuadros suficientes.
    fn person_velocity(&self) -> (f32, f32) {
        let s = &self.samples;
        if s.len() < VELOCITY_MIN_SAMPLES {
            return (0.0, 0.0);
        }
        let first = s[0].0;
        if s[s.len() - 1].0.duration_since(first).as_secs_f32() < VELOCITY_MIN_SPAN {
            return (0.0, 0.0);
        }
        let (kx, ky) = self.image_per_unit();
        let points: Vec<(f32, f32, f32)> = s
            .iter()
            .map(|(t, ax, ay)| {
                let (pan, tilt) = self.turned_between(first, *t);
                (t.duration_since(first).as_secs_f32(), ax + kx * pan, ay + ky * tilt)
            })
            .collect();
        let last = points[points.len() - 1].0;
        let recent_from = points.partition_point(|p| p.0 < last - VELOCITY_RECENT);
        let (lx, ly) = slope(&points);
        let (rx, ry) = slope(&points[recent_from.min(points.len() - 3)..]);
        // La más lenta de las dos, y cero si no van para el mismo lado.
        let slower = |a: f32, b: f32| if a * b <= 0.0 { 0.0 } else { a.signum() * a.abs().min(b.abs()) };
        let shrink = |v: f32| v.signum() * (v.abs() - VELOCITY_DEADBAND).max(0.0);
        (shrink(slower(lx, rx)), shrink(slower(ly, ry)))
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
        }
        if before.1 && !after.1 {
            self.axis_stopped_at[1] = Some(now);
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

/// Lo que se sabe de un eje para decidir cómo moverlo.
#[derive(Debug, Clone, Copy)]
struct Axis {
    /// Distancia al centro cuando la orden haga efecto (fracción del cuadro).
    error: f32,
    /// Velocidad de la persona (fracción del cuadro por segundo).
    velocity: f32,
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
    let e = a.error;
    let nudging = centering.is_some_and(|c| c.nudge.is_some());
    let limit = match moving {
        // Un acercamiento va despacio: puede parar más cerca sin pasarse.
        Some(_) if nudging => a.centered / 2.0,
        Some(_) => a.stop,
        None => a.dead,
    };
    let off = e.abs() > limit;
    let walking_along = moving.is_some_and(|positive| {
        a.velocity.abs() >= WALKING && (a.velocity > 0.0) == positive
    });
    if !off && !walking_along {
        return None;
    }
    if moving.is_none() && settling && e.abs() < SETTLE_UNLESS_BEYOND.max(a.dead + 0.1) {
        return None;
    }
    let correction = if off {
        e.signum() * (GAIN * e.abs() + BOOST * (e.abs() - BOOST_FROM).max(0.0))
    } else {
        0.0
    };
    let image_speed = (a.velocity + correction).clamp(-MAX_IMAGE_SPEED, MAX_IMAGE_SPEED);
    if image_speed == 0.0 {
        return None;
    }
    // Nunca da la vuelta de una: primero para, y el video dirá si de verdad
    // se pasó (así un cálculo equivocado no la pone a ir y venir).
    if moving.is_some_and(|positive| (image_speed > 0.0) != positive) {
        return None;
    }
    // Con mucho zoom puede pedir menos que la velocidad 1: va a 1 (si no,
    // arrancaría y pararía sin llegar nunca).
    Some((image_speed > 0.0, speed_for(image_speed.abs() / a.image_per_unit, a.max_speed)))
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
    /// "following", "searching" o "idle".
    pub state: &'static str,
    pub target_id: Option<u32>,
    /// Por qué se dejó de seguir, cuando `state` es "idle".
    pub reason: Option<String>,
}

impl FollowState {
    fn idle(slug: &str, reason: Option<String>) -> Self {
        Self { camera_slug: slug.to_string(), state: "idle", target_id: None, reason }
    }
}

struct Slot {
    ip: String,
    port: u16,
    follow: Follow,
    last_frame: Instant,
    zoom_asked: Instant,
}

#[derive(Default)]
struct Inner {
    /// slug -> seguimiento activo
    follows: HashMap<String, Slot>,
    /// slug -> (cuándo, objetos del último cuadro), para poder empezar a
    /// seguir el número que el operador tocó.
    latest: HashMap<String, (Instant, Vec<TrackObject>)>,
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
            TrackerMessage::Tracks { camera_slug, objects } => {
                let now = Instant::now();
                let mut inner = self.inner.lock().await;
                inner.latest.insert(camera_slug.clone(), (now, objects.clone()));
                let Some(slot) = inner.follows.get_mut(camera_slug) else {
                    return;
                };
                slot.last_frame = now;
                let step = slot.follow.on_frame(objects, now);
                self.apply(&mut inner, camera_slug, step).await;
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
            let Some(slot) = inner.follows.get_mut(&slug) else { continue };
            if now.duration_since(slot.zoom_asked) >= ZOOM_POLL_EVERY {
                slot.zoom_asked = now;
                self.ask_zoom(&slug, &slot.ip, slot.port);
            }
            let step = slot.follow.on_tick(slot.last_frame, now);
            self.apply(&mut inner, &slug, step).await;
        }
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
                            slot.follow.set_zoom(zoom);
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
        let mut follow = Follow::start(objects, track_id, lost_preset, now)
            .ok_or_else(|| "Esa persona ya no está en pantalla.".to_string())?;
        follow.set_guide(guide);
        log::info!("Siguiendo a #{} en {}", track_id, camera.slug);
        self.ask_zoom(&camera.slug, &camera.ip_address, camera.visca_port);
        inner.follows.insert(
            camera.slug.clone(),
            Slot {
                ip: camera.ip_address.clone(),
                port: camera.visca_port,
                follow,
                last_frame: now,
                zoom_asked: now,
            },
        );
        self.emit_state(&inner, &camera.slug);
        Ok(())
    }

    /// Cambia el cuadro guía del seguimiento en curso, si hay uno.
    pub async fn set_guide(&self, slug: &str, guide: Guide) {
        if let Some(slot) = self.inner.lock().await.follows.get_mut(slug) {
            slot.follow.set_guide(guide);
        }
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
        let Some(slot) = inner.follows.remove(slug) else {
            return false;
        };
        if slot.follow.is_moving() {
            send(&slot.ip, slot.port, &pan_tilt_stop()).await;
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
                Command::RecallPreset(p) => recall_preset(*p),
            };
            send(&ip, port, &bytes).await;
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
    match inner.follows.get(slug) {
        Some(slot) => FollowState {
            camera_slug: slug.to_string(),
            state: match slot.follow.phase() {
                Phase::Following => "following",
                Phase::Searching => "searching",
            },
            target_id: Some(slot.follow.target_id()),
            reason: None,
        },
        None => FollowState::idle(slug, None),
    }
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
        TrackObject { id, label: "person".into(), score: 0.9, x, y, w, h, look: None }
    }

    /// Persona de 0.1 x 0.6 con el centro horizontal en `cx` y el pecho
    /// (y + 0.3 h, adonde apunta la cámara) en `cy`.
    fn person(id: u32, cx: f32, cy: f32) -> TrackObject {
        obj(id, cx - 0.05, cy - 0.18, 0.1, 0.6)
    }

    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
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
            dead: DEAD_X,
            stop: STOP_X,
            centered: CENTERED_X,
            rest_error: None,
            image_per_unit: image_per_unit(0x1072),
            max_speed: MAX_SPEED_PAN,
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
        // Centrada, pero caminando hacia donde ya gira: sigue a su paso.
        let (right, speed) = axis_command(pan(0.0, 0.3), Some(true), None, false).unwrap();
        assert!(right);
        assert_eq!(speed, speed_for(0.3 / image_per_unit(0x1072), MAX_SPEED_PAN));
        // Caminando hacia el otro lado o muy despacio: para.
        assert!(axis_command(pan(0.0, -0.3), Some(true), None, false).is_none());
        assert!(axis_command(pan(0.0, 0.05), Some(true), None, false).is_none());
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
        assert!(similarity(&f.look.as_ref().unwrap().hist, &roja) > 0.99);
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
    #[derive(Clone, Copy)]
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
        let mut sim = Sim { commands: Vec::new(), errors: Vec::new() };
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
            sim.errors.push(0.5 + k * (target(t as f32 / 1000.0) - cam) - gx);
            if t % 33 != 0 || t < lag {
                continue;
            }
            let seen = t - lag;
            let x = 0.5 + k * (target(seen as f32 / 1000.0) - cam_at[seen as usize]) + jitter();
            let objs = if (0.05..=0.95).contains(&x) { vec![person(1, x, 0.5)] } else { vec![] };
            let now = t0 + Duration::from_millis(t);
            let f = follow.get_or_insert_with(|| {
                let mut f = Follow::start(&objs, 1, None, now).expect("empieza en pantalla");
                f.set_zoom(zoom);
                f.set_guide(guide);
                f
            });
            for c in f.on_frame(&objs, now).commands {
                let (at, v) = match c {
                    Command::Move(m) => (t + 150, motion_units(m).0),
                    Command::Stop => (t + 100, 0.0),
                    Command::RecallPreset(_) => continue,
                };
                // La orden nueva pisa a la que todavía no hacía efecto.
                pending.retain(|(a, _)| *a < at);
                pending.push((at, v));
                sim.commands.push((t, c));
            }
        }
        sim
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
}
