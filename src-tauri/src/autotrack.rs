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
//! La lógica de `Follow` es pura (sin red ni reloj real) para poder probarla.
//! `AutoTracker` la conecta con los mensajes del tracker y con VISCA.

use crate::db::Camera;
use crate::tracker::{TrackObject, TrackerMessage};
use crate::visca::{pan_tilt, pan_tilt_stop, recall_preset, PtzDirection};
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
const MAX_SPEED_PAN: u8 = 14;
const MAX_SPEED_TILT: u8 = 12;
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
        })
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
            }
        }

        let Some(target) = target else {
            self.on_missing(now, &mut step);
            return step;
        };

        self.last_box = BBox::of(target);
        self.last_seen = now;
        self.others
            .extend(objects.iter().map(|o| o.id).filter(|id| *id != self.target_id));
        if self.phase == Phase::Searching {
            self.phase = Phase::Following;
            if step.change.is_none() {
                step.change = Some(Change::Found);
            }
        }

        let desired = self.desired_motion();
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
            self.sent = Sent::Stopped;
            step.change = Some(Change::Lost);
            return;
        }
        if gone >= STOP_AFTER {
            if self.sent != Sent::Stopped {
                step.commands.push(Command::Stop);
                self.sent = Sent::Stopped;
                self.last_sent_at = Some(now);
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
    /// está bien encuadrada.
    fn desired_motion(&self) -> Option<Motion> {
        let b = self.last_box;
        let aim_y = if self.label == "person" { PERSON_AIM_Y } else { 0.5 };
        let ex = b.x + b.w / 2.0 - 0.5;
        let ey = b.y + b.h * aim_y - 0.5;

        // Histéresis: un eje en movimiento sigue hasta la mitad de la zona
        // muerta; uno quieto arranca solo al salir de ella.
        let (moving_x, moving_y) = match self.sent {
            Sent::Moving(m) => axes(m.direction),
            _ => (false, false),
        };
        let active = |e: f32, dead: f32, moving: bool| {
            let limit = if moving { dead / 2.0 } else { dead };
            e.abs() > limit
        };
        let horiz = active(ex, DEAD_X, moving_x).then_some(ex > 0.0);
        let vert = active(ey, DEAD_Y, moving_y).then_some(ey > 0.0);

        let direction = match (horiz, vert) {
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
            pan_speed: if horiz.is_some() { speed(ex, MAX_SPEED_PAN) } else { 1 },
            tilt_speed: if vert.is_some() { speed(ey, MAX_SPEED_TILT) } else { 1 },
        })
    }

    fn send(&mut self, desired: Option<Motion>, now: Instant, step: &mut Step) {
        match desired {
            None => {
                if self.sent != Sent::Stopped {
                    step.commands.push(Command::Stop);
                    self.sent = Sent::Stopped;
                    self.last_sent_at = Some(now);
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
                    self.sent = Sent::Moving(m);
                    self.last_sent_at = Some(now);
                }
            }
        }
    }
}

/// Qué ejes mueve una dirección: (pan, tilt).
fn axes(d: PtzDirection) -> (bool, bool) {
    match d {
        PtzDirection::Left | PtzDirection::Right => (true, false),
        PtzDirection::Up | PtzDirection::Down => (false, true),
        _ => (true, true),
    }
}

/// Velocidad proporcional a la distancia al centro (0..0.5 del cuadro).
fn speed(error: f32, max: u8) -> u8 {
    ((error.abs() / 0.5) * max as f32).round().clamp(1.0, max as f32) as u8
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

    /// Llamar cada ~200 ms: detiene la cámara si dejaron de llegar cuadros.
    pub async fn tick(&self) {
        let now = Instant::now();
        let mut inner = self.inner.lock().await;
        let slugs: Vec<String> = inner.follows.keys().cloned().collect();
        for slug in slugs {
            let Some(slot) = inner.follows.get_mut(&slug) else { continue };
            let step = slot.follow.on_tick(slot.last_frame, now);
            self.apply(&mut inner, &slug, step).await;
        }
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
        inner.follows.insert(
            camera.slug.clone(),
            Slot {
                ip: camera.ip_address.clone(),
                port: camera.visca_port,
                follow,
                last_frame: now,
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

    #[test]
    fn histeresis_sigue_moviendo_hasta_acercarse_al_centro() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.7, 0.5)], 1, None, t0).unwrap();
        assert!(matches!(
            f.on_frame(&[person(1, 0.7, 0.5)], ms(t0, 33)).commands[..],
            [Command::Move(_)]
        ));
        // Ya dentro de la zona muerta (0.12) pero fuera de su mitad: sigue.
        let paso = f.on_frame(&[person(1, 0.58, 0.5)], ms(t0, 200));
        assert!(matches!(paso.commands[..], [Command::Move(_)]));
        // Dentro de la mitad: se detiene.
        assert_eq!(f.on_frame(&[person(1, 0.54, 0.5)], ms(t0, 400)).commands, vec![Command::Stop]);
        // Quieta, un pequeño desvío no la vuelve a mover.
        assert!(f.on_frame(&[person(1, 0.6, 0.5)], ms(t0, 600)).commands.is_empty());
    }

    #[test]
    fn no_satura_la_camara_con_ordenes() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.9, 0.5)], 1, None, t0).unwrap();
        assert_eq!(f.on_frame(&[person(1, 0.9, 0.5)], ms(t0, 0)).commands.len(), 1);
        // Misma orden: no se repite hasta pasado un segundo.
        assert!(f.on_frame(&[person(1, 0.9, 0.5)], ms(t0, 500)).commands.is_empty());
        assert_eq!(f.on_frame(&[person(1, 0.9, 0.5)], ms(t0, 1000)).commands.len(), 1);
        // Orden distinta (más lenta) antes de 120 ms: espera.
        assert!(f.on_frame(&[person(1, 0.75, 0.5)], ms(t0, 1050)).commands.is_empty());
        assert_eq!(f.on_frame(&[person(1, 0.75, 0.5)], ms(t0, 1130)).commands.len(), 1);
    }

    #[test]
    fn un_temblor_vertical_no_cuenta_como_orden_nueva() {
        let t0 = Instant::now();
        let mut f = Follow::start(&[person(1, 0.9, 0.5)], 1, None, t0).unwrap();
        f.on_frame(&[person(1, 0.9, 0.5)], t0);
        // Solo cambió la altura, dentro de la zona vertical: misma orden.
        assert!(f.on_frame(&[person(1, 0.9, 0.62)], ms(t0, 300)).commands.is_empty());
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
}
