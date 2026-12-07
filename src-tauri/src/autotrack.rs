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
//! la cámara ya siguió girando. Y una misma velocidad VISCA corre la imagen
//! seis veces más con el zoom cerrado que abierto. Sin tener eso en cuenta, con
//! zoom la cámara se pasaba, volvía, se volvía a pasar y perdía a la persona.
//! Por eso la velocidad se decide en "anchos de cuadro por segundo" según el
//! zoom (que se le pregunta a la cámara), se descuenta lo que la cámara ya se
//! movió desde que se tomó el cuadro, y después de parar se espera a que el
//! video la muestre quieta antes de volver a arrancar.
//!
//! La lógica de `Follow` es pura (sin red ni reloj real) para poder probarla.
//! `AutoTracker` la conecta con los mensajes del tracker y con VISCA.

use crate::db::Camera;
use crate::tracker::{TrackObject, TrackerMessage};
use crate::visca::{
    pan_tilt, pan_tilt_stop, parse_zoom_position, recall_preset, zoom_inquiry, PtzDirection,
};
use crate::visca_client;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;

/// Cuánto puede alejarse del centro el punto de mira (en fracción del
/// cuadro, el centro es 0 y el borde 0.5) antes de mover la cámara. Al
/// moverse, la cámara sigue hasta dejarlo a la mitad de esta distancia.
const DEAD_X: f32 = 0.12;
/// En vertical se tolera más: inclinar la cámara se nota mucho en pantalla.
const DEAD_Y: f32 = 0.25;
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
/// ...y de tamaño parecido (alto de la caja, nueva / anterior).
const REACQUIRE_SIZE_RATIO: (f32, f32) = (0.5, 2.0);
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
    /// La persona volvió a verse con otro número.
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
    /// Los últimos cuadros de la persona: (cuándo se tomó, distancia al
    /// centro en x, en y), para estimar hacia dónde camina.
    samples: Vec<(Instant, f32, f32)>,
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
            samples: Vec::new(),
        })
    }

    /// La posición del zoom que contestó la cámara.
    pub fn set_zoom(&mut self, zoom: u16) {
        self.zoom = Some(zoom);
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
        if target.is_none() {
            if let Some(new) = self.reacquire(objects) {
                self.target_id = new.id;
                step.change = Some(Change::Reacquired { new_id: new.id });
                target = Some(new);
                // Puede ser otra persona: su velocidad se estima de cero.
                self.samples.clear();
            }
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

    /// Un número que no se vio junto a la persona, de la misma clase, cerca
    /// de donde estaba y de tamaño parecido. Si hay varios, el más cercano.
    fn reacquire<'a>(&self, objects: &'a [TrackObject]) -> Option<&'a TrackObject> {
        let (lx, ly) = self.last_box.center();
        objects
            .iter()
            .filter(|o| o.label == self.label && !self.others.contains(&o.id))
            .filter(|o| {
                let ratio = if self.last_box.h > 0.0 { o.h / self.last_box.h } else { 1.0 };
                ratio >= REACQUIRE_SIZE_RATIO.0 && ratio <= REACQUIRE_SIZE_RATIO.1
            })
            .map(|o| {
                let (cx, cy) = BBox::of(o).center();
                (o, ((cx - lx).powi(2) + (cy - ly).powi(2)).sqrt())
            })
            .filter(|(_, d)| *d <= REACQUIRE_DISTANCE)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(o, _)| o)
    }

    /// Hacia dónde mover la cámara para centrar a la persona, o `None` si ya
    /// está bien encuadrada (o hay que esperar a que el video se ponga al día).
    fn desired_motion(&self, now: Instant) -> Option<Motion> {
        let (ex, ey) = self.predicted_error(now);
        let (vx, vy) = self.person_velocity();
        let (kx, ky) = self.image_per_unit();

        let (moving_x, moving_y) = match self.sent {
            Sent::Moving(m) => {
                let (pan, tilt) = motion_units(m);
                let dir = |u: f32| (u != 0.0).then_some(u > 0.0);
                (dir(pan), dir(tilt))
            }
            _ => (None, None),
        };
        let horiz = axis_command(
            Axis { error: ex, velocity: vx, dead: DEAD_X, image_per_unit: kx, max_speed: MAX_SPEED_PAN },
            moving_x,
            self.settling(0, now),
        );
        let vert = axis_command(
            Axis { error: ey, velocity: vy, dead: DEAD_Y, image_per_unit: ky, max_speed: MAX_SPEED_TILT },
            moving_y,
            self.settling(1, now),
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

    /// Distancia de la persona al centro en el último cuadro (fracción del
    /// cuadro, positivo a la derecha y abajo).
    fn frame_error(&self) -> (f32, f32) {
        let b = self.last_box;
        let aim_y = if self.label == "person" { PERSON_AIM_Y } else { 0.5 };
        (b.x + b.w / 2.0 - 0.5, b.y + b.h * aim_y - 0.5)
    }

    fn add_sample(&mut self, now: Instant) {
        let taken = now.checked_sub(FRAME_AGE).unwrap_or(now);
        // Un hueco (la taparon, el detector se atrasó): se empieza de nuevo.
        if self.samples.last().is_some_and(|(t, ..)| taken.duration_since(*t) > STOP_AFTER) {
            self.samples.clear();
        }
        let (ex, ey) = self.frame_error();
        self.samples.push((taken, ex, ey));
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
            .map(|(t, ex, ey)| {
                let (pan, tilt) = self.turned_between(first, *t);
                (t.duration_since(first).as_secs_f32(), ex + kx * pan, ey + ky * tilt)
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
    /// mandado.
    fn turned_between(&self, t0: Instant, t1: Instant) -> (f32, f32) {
        let mut total = (0.0, 0.0);
        for (i, e) in self.history.iter().enumerate() {
            let start = e.from.max(t0);
            let end = self.history.get(i + 1).map_or(t1, |next| next.from.min(t1));
            if end > start {
                let secs = end.duration_since(start).as_secs_f32();
                total.0 += e.pan * secs;
                total.1 += e.tilt * secs;
            }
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
    dead: f32,
    image_per_unit: f32,
    max_speed: u8,
}

/// Si un eje debe moverse: (hacia el lado positivo, velocidad VISCA).
/// `moving` es el sentido en que ya gira (positivo o no), si gira.
/// Histéresis: un eje en movimiento sigue hasta la mitad de la zona muerta,
/// o mientras la persona siga caminando hacia ese lado; uno quieto arranca
/// solo al salir de ella, y recién detenido espera a que el video se ponga al
/// día, salvo que la persona ya esté lejos. Para cambiar de sentido, primero
/// se detiene. La velocidad es la de la persona
/// más una corrección según la distancia al centro.
fn axis_command(a: Axis, moving: Option<bool>, settling: bool) -> Option<(bool, u8)> {
    let e = a.error;
    let limit = if moving.is_some() { a.dead / 2.0 } else { a.dead };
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
        let follow = Follow::start(objects, track_id, lost_preset, now)
            .ok_or_else(|| "Esa persona ya no está en pantalla.".to_string())?;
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
            Some(_) => self.emit_state(inner, slug),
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
        TrackObject { id, label: "person".into(), score: 0.9, x, y, w, h }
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
            image_per_unit: image_per_unit(0x1072),
            max_speed: MAX_SPEED_PAN,
        }
    }

    #[test]
    fn histeresis_sigue_moviendo_hasta_acercarse_al_centro() {
        // Quieta: no arranca dentro de la zona muerta.
        assert!(axis_command(pan(0.10, 0.0), None, false).is_none());
        assert!(axis_command(pan(0.15, 0.0), None, false).is_some());
        // En movimiento: sigue hasta la mitad de la zona muerta.
        assert_eq!(axis_command(pan(0.08, 0.0), Some(true), false).map(|c| c.0), Some(true));
        assert_eq!(axis_command(pan(-0.08, 0.0), Some(false), false).map(|c| c.0), Some(false));
        assert!(axis_command(pan(0.05, 0.0), Some(true), false).is_none());
    }

    #[test]
    fn acompana_a_quien_camina_aunque_este_centrada() {
        // Centrada, pero caminando hacia donde ya gira: sigue a su paso.
        let (right, speed) = axis_command(pan(0.0, 0.3), Some(true), false).unwrap();
        assert!(right);
        assert_eq!(speed, speed_for(0.3 / image_per_unit(0x1072), MAX_SPEED_PAN));
        // Caminando hacia el otro lado o muy despacio: para.
        assert!(axis_command(pan(0.0, -0.3), Some(true), false).is_none());
        assert!(axis_command(pan(0.0, 0.05), Some(true), false).is_none());
        // Si se pasó, no da la vuelta de una: para.
        assert!(axis_command(pan(-0.2, 0.0), Some(true), false).is_none());
        assert_eq!(axis_command(pan(-0.2, 0.0), None, false).map(|c| c.0), Some(false));
        // Con todo el zoom, aunque pida menos que la velocidad 1, va a 1.
        let lenta = Axis { image_per_unit: image_per_unit(0x4000) * 3.0, ..pan(0.13, 0.0) };
        assert_eq!(axis_command(lenta, None, false), Some((true, 1)));
        // Quieta y centrada no arranca solo porque camine: lo hará cuando
        // salga de la zona muerta (el error ya cuenta hacia dónde va).
        assert!(axis_command(pan(0.0, 0.3), None, false).is_none());
    }

    #[test]
    fn tras_parar_espera_al_video_salvo_que_se_aleje() {
        // Recién detenida, un desvío moderado no la mueve...
        assert!(axis_command(pan(0.2, 0.0), None, true).is_none());
        // ...uno grande sí.
        assert!(axis_command(pan(0.35, 0.0), None, true).is_some());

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
        // cámara lleva girando desde los 150 ms y seguirá hasta los 450.
        let (ex, ey) = f.predicted_error(ms(t0, 300));
        let girado = units_per_s(m.pan_speed) * 0.3;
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

    /// Lazo cerrado contra una cámara que se porta como la PTZOptics medida:
    /// la orden se nota a los 150 ms (el alto a los 100 ms), gira según la
    /// tabla de velocidades y el detector ve cada cuadro 400 ms tarde, a 30
    /// cuadros por segundo, con la caja temblando ~0.01 del cuadro. `ratio`
    /// hace que la imagen corra más o menos que en la tabla (otra cámara,
    /// otro lente). `target(t)` es dónde está la persona, en unidades de pan,
    /// a los `t` segundos.
    fn simulate(zoom: u16, ratio: f32, secs: u64, target: impl Fn(f32) -> f32) -> Sim {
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
        let (mut cam, mut vel) = (0.0f32, 0.0f32);
        let mut pending: Vec<(u64, f32)> = Vec::new();
        let mut cam_at: Vec<f32> = Vec::new();
        let mut follow: Option<Follow> = None;
        let mut sim = Sim { commands: Vec::new(), errors: Vec::new() };
        for t in 0..secs * 1000 {
            while pending.first().is_some_and(|(at, _)| *at <= t) {
                vel = pending.remove(0).1;
            }
            cam += vel / 1000.0;
            cam_at.push(cam);
            sim.errors.push(k * (target(t as f32 / 1000.0) - cam));
            if t % 33 != 0 || t < 400 {
                continue;
            }
            let seen = t - 400;
            let x = 0.5 + k * (target(seen as f32 / 1000.0) - cam_at[seen as usize]) + jitter();
            let objs = if (0.05..=0.95).contains(&x) { vec![person(1, x, 0.5)] } else { vec![] };
            let now = t0 + Duration::from_millis(t);
            let f = follow.get_or_insert_with(|| {
                let mut f = Follow::start(&objs, 1, None, now).expect("empieza en pantalla");
                f.set_zoom(zoom);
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

    #[test]
    fn centra_sin_ir_y_venir_con_cualquier_zoom() {
        for zoom in ZOOMS {
            let k = image_per_unit(zoom);
            let sim = simulate(zoom, 1.0, 8, |_| 0.3 / k);
            let what = format!("zoom {zoom:#06x}");
            assert_eq!(sim.reversals(), 0, "{what}: {:?}", sim.commands);
            assert!(sim.final_error() < DEAD_X, "{what}: quedó a {}", sim.final_error());
            sim.assert_rate_ok(&what);
        }
    }

    #[test]
    fn aguanta_camaras_que_corren_la_imagen_distinto() {
        // Otra cámara u otro lente pueden correr la imagen de 0.5 a 1.4 veces
        // lo medido: tiene que centrar y acompañar a quien camina sin ir y
        // venir. (Con 0.5 veces, a quien cruza medio cuadro por segundo ya no
        // lo alcanza: eso pide calibrar esa cámara.)
        for ratio in [0.5, 0.7, 1.0, 1.4] {
            for zoom in ZOOMS {
                let k = image_per_unit(zoom) * ratio;
                let what = format!("zoom {zoom:#06x} x{ratio}");
                let quieta = simulate(zoom, ratio, 10, |_| 0.3 / k);
                assert_eq!(quieta.reversals(), 0, "{what}: {:?}", quieta.commands);
                assert!(quieta.final_error() < DEAD_X, "{what}: quedó a {}", quieta.final_error());
                quieta.assert_rate_ok(&what);
                let camina = simulate(zoom, ratio, 10, move |t| (t.clamp(1.0, 5.0) - 1.0) * 0.3 / k);
                assert!(camina.worst_error() < 0.45, "{what}: se alejó {}", camina.worst_error());
                assert!(camina.reversals() <= 1, "{what}: {:?}", camina.commands);
                assert!(camina.final_error() < DEAD_X, "{what}: quedó a {}", camina.final_error());
                camina.assert_rate_ok(&what);
            }
        }
    }

    #[test]
    fn no_pierde_a_quien_camina() {
        // Camina 4 s y se detiene de golpe. Con 0.4 s de atraso del video,
        // quien cruza medio cuadro por segundo llega cerca del borde antes de
        // que la cámara se entere; lo que importa es que no salga (el
        // detector la pierde si su centro pasa de 0.45) y que al pararse la
        // cámara vuelva una sola vez.
        for (paso, limite) in [(0.3, 0.3), (0.5, 0.45)] {
            for zoom in ZOOMS {
                let k = image_per_unit(zoom);
                let walk = move |t: f32| (t.clamp(1.0, 5.0) - 1.0) * paso / k;
                let sim = simulate(zoom, 1.0, 10, walk);
                let what = format!("paso {paso} zoom {zoom:#06x}");
                assert!(sim.worst_error() < limite, "{what}: se alejó {}", sim.worst_error());
                assert!(sim.reversals() <= 1, "{what}: {:?}", sim.commands);
                assert!(sim.final_error() < DEAD_X, "{what}: quedó a {}", sim.final_error());
                sim.assert_rate_ok(&what);
            }
        }
    }
}
