//! Seguir a un grupo de personas (José, 2026-12-12: «el encuadre
//! inteligente de las personas seleccionadas»).
//!
//! El operador elige a varias personas (Ctrl o Shift + clic). El seguimiento
//! de siempre (`Follow`) no cambia: sigue a una caja que no ve el detector,
//! la que encierra a todas (`GROUP_ID`), y `GroupZoom` mueve el zoom para que
//! quepan todas con aire. Así el grupo hereda todo lo del seguimiento de una
//! persona (zona muerta, acompañar al caminar, la cabeza, buscar si sale).
//!
//! Cada persona del grupo se reconoce por su número y, si el detector se lo
//! cambia (alguien la tapó, salió y volvió), por la ropa: se le da el número
//! nuevo a quien se ve como ella durante `REID_FRAMES` cuadros, nunca a
//! alguien que se vio al mismo tiempo que ella ni a otra del grupo, y solo si
//! no hay duda (nadie más se le parece, ni se parece a otra del grupo).
//!
//! Si alguien del grupo deja de verse, después de `HOLD` el encuadre queda
//! con las demás; si vuelve, se suma otra vez.

use crate::autotrack::{alone, duplicate, Appearance, LOOK_SAME};
use crate::tracker::TrackObject;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// El número de la caja del grupo: no lo usa nunca el detector.
pub const GROUP_ID: u32 = u32::MAX;

/// Cuánto sigue contando en el encuadre alguien que dejó de verse (el
/// detector a veces no la ve unos cuadros: así el encuadre no salta).
const HOLD: Duration = Duration::from_millis(600);
/// Desde cuándo sin verla se busca su ropa en otro número.
const REID_AFTER: Duration = Duration::from_millis(300);
/// Cuadros seguidos que otro número tiene que verse como ella.
const REID_FRAMES: u32 = 6;

#[derive(Debug, Clone)]
struct Member {
    id: u32,
    look: Appearance,
    last: TrackObject,
    last_seen: Instant,
    /// Números que se vieron al mismo tiempo que ella: no son ella.
    seen_with: HashSet<u32>,
    /// Otro número que se ve como ella, y en cuántos cuadros seguidos.
    candidate: Option<(u32, u32)>,
}

/// Lo que dejó un cuadro.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupFrame {
    /// La caja que encierra a las que cuentan (`GROUP_ID`); `None` si no se
    /// ve a nadie del grupo en este cuadro.
    pub union: Option<TrackObject>,
    /// Si cambió quiénes cuentan en el encuadre (alguien salió o volvió):
    /// la caja salta, y el seguimiento no debe tomarlo por movimiento.
    pub changed: bool,
    /// Si cambió el número de alguien (el detector le dio otro).
    pub renumbered: bool,
}

#[derive(Debug, Clone)]
pub struct Group {
    members: Vec<Member>,
    /// Quiénes contaban en el último encuadre (sus números).
    included: Vec<u32>,
}

impl Group {
    /// El grupo de `ids` que se ven en `objects`. Conserva la ropa ya
    /// aprendida de quienes ya estaban en `previous`. `None` si no se ve a
    /// ninguno.
    pub fn start(objects: &[TrackObject], ids: &[u32], previous: Option<&Group>, now: Instant) -> Option<Self> {
        let mut members = Vec::new();
        for &id in ids {
            if members.iter().any(|m: &Member| m.id == id) {
                continue;
            }
            let Some(o) = objects.iter().find(|o| o.id == id) else { continue };
            let kept = previous.and_then(|g| g.members.iter().find(|m| m.id == id));
            members.push(Member {
                id,
                look: kept.map(|m| m.look.clone()).unwrap_or_default(),
                last: o.clone(),
                last_seen: now,
                seen_with: kept.map(|m| m.seen_with.clone()).unwrap_or_default(),
                candidate: None,
            });
        }
        if members.is_empty() {
            return None;
        }
        let mut group = Self { members, included: Vec::new() };
        group.update(objects, now);
        Some(group)
    }

    /// Cuántas del grupo se vieron en el último cuadro (`now`).
    pub fn visible(&self, now: Instant) -> usize {
        self.members.iter().filter(|m| m.last_seen == now).count()
    }

    /// Los números de quienes forman el grupo.
    pub fn ids(&self) -> Vec<u32> {
        self.members.iter().map(|m| m.id).collect()
    }

    /// Un cuadro del detector.
    pub fn update(&mut self, objects: &[TrackObject], now: Instant) -> GroupFrame {
        let member_ids: HashSet<u32> = self.members.iter().map(|m| m.id).collect();
        // 1. Quienes se ven con su número.
        for m in &mut self.members {
            let Some(o) = objects.iter().find(|o| o.id == m.id) else { continue };
            m.last = o.clone();
            m.last_seen = now;
            m.candidate = None;
            for other in objects {
                if other.id != o.id && !duplicate(other, o) {
                    m.seen_with.insert(other.id);
                }
            }
            if let Some(look) = &o.look {
                if alone(o, objects) {
                    m.look.learn(look, false, now);
                }
            }
        }
        // 2. Quienes no se ven: ¿alguien con otro número se ve como ella?
        let missing: Vec<usize> = (0..self.members.len())
            .filter(|&i| {
                let m = &self.members[i];
                now.duration_since(m.last_seen) >= REID_AFTER && m.look.ready()
            })
            .collect();
        let mut renumbered = false;
        // Para cada número libre, a quiénes del grupo se parece.
        let mut likes: Vec<(usize, u32, f32)> = Vec::new();
        for &i in &missing {
            let m = &self.members[i];
            for o in objects {
                if member_ids.contains(&o.id) || o.label != m.last.label || m.seen_with.contains(&o.id) {
                    continue;
                }
                let Some(look) = &o.look else { continue };
                let like = m.look.like(look);
                if like >= LOOK_SAME {
                    likes.push((i, o.id, like));
                }
            }
        }
        for &i in &missing {
            let mine: Vec<&(usize, u32, f32)> = likes.iter().filter(|l| l.0 == i).collect();
            // Ante la duda, nadie: dos que se le parecen, o alguien que se
            // parece también a otra del grupo.
            let clear = match mine.as_slice() {
                [only] => likes.iter().filter(|l| l.1 == only.1).count() == 1,
                _ => false,
            };
            let m = &mut self.members[i];
            if !clear {
                m.candidate = None;
                continue;
            }
            let id = mine[0].1;
            let n = match m.candidate {
                Some((c, n)) if c == id => n + 1,
                _ => 1,
            };
            m.candidate = Some((id, n));
            if n >= REID_FRAMES {
                log::info!("Grupo: #{} ahora es #{} (por la ropa)", m.id, id);
                let o = objects.iter().find(|o| o.id == id).expect("está en el cuadro");
                m.id = id;
                m.last = o.clone();
                m.last_seen = now;
                m.candidate = None;
                renumbered = true;
            }
        }
        // 3. La caja de quienes cuentan, si se ve a alguien.
        let anyone = self.members.iter().any(|m| m.last_seen == now);
        let counted: Vec<&Member> = self
            .members
            .iter()
            .filter(|m| now.duration_since(m.last_seen) < HOLD)
            .collect();
        let included: Vec<u32> = if anyone { counted.iter().map(|m| m.id).collect() } else { Vec::new() };
        let union = anyone.then(|| union_of(counted.iter().map(|m| &m.last)));
        let changed = included != self.included;
        self.included = included;
        GroupFrame { union, changed, renumbered }
    }
}

/// La caja que encierra a todas.
fn union_of<'a>(boxes: impl Iterator<Item = &'a TrackObject>) -> TrackObject {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let mut label = "person".to_string();
    for b in boxes {
        x0 = x0.min(b.x);
        y0 = y0.min(b.y);
        x1 = x1.max(b.x + b.w);
        y1 = y1.max(b.y + b.h);
        label = b.label.clone();
    }
    TrackObject {
        id: GROUP_ID,
        label,
        score: 1.0,
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
        look: None,
        look_top: None,
    }
}

// ---------- Zoom del grupo ----------

/// Se abre el zoom si la caja del grupo pasa de este ancho o alto…
const OUT_W: f32 = 0.8;
const OUT_H: f32 = 0.88;
/// …o toca un costado del cuadro (a menos de esto) siendo ya ancha
/// (`EDGE_MIN_W`): si es angosta, girar basta.
const EDGE: f32 = 0.03;
const EDGE_MIN_W: f32 = 0.5;
/// Y se deja de abrir cuando queda así.
const OUT_STOP_W: f32 = 0.65;
const OUT_STOP_H: f32 = 0.75;
/// Se cierra si queda más chica que esto en los dos sentidos…
const IN_W: f32 = 0.4;
const IN_H: f32 = 0.45;
/// …hasta llegar a esto en alguno.
const IN_STOP_W: f32 = 0.55;
const IN_STOP_H: f32 = 0.6;
/// Para cerrar, el grupo tiene que estar cerca del centro del cuadro guía
/// (en x) y tranquilo este rato: si no, el zoom iría y vendría.
const IN_CENTERED: f32 = 0.2;
const IN_AFTER: Duration = Duration::from_millis(1500);
/// Ningún movimiento de zoom dura más (llegó al tope).
const MAX_RUN: Duration = Duration::from_secs(8);
/// Velocidades VISCA (0-7): abrir algo rápido si alguien se va del cuadro,
/// cerrar despacio (la cámara puede estar al aire).
pub const SPEED_OUT: u8 = 2;
pub const SPEED_OUT_EDGE: u8 = 4;
pub const SPEED_IN: u8 = 1;

/// Qué mandarle al zoom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomOrder {
    Wide(u8),
    Tele(u8),
    Stop,
}

// Una sola persona (José, 2026-12-12: caminando, «le corta la cabeza»): el
// zoom se abre solo si su caja queda cortada arriba (la cabeza) y además abajo
// o muy alta, y se vuelve a cerrar despacio, hasta el zoom que tenía, cuando
// se queda quieta. El zoom que eligió el operador manda: nunca se cierra más.

/// La caja está cortada si llega a menos de esto del borde.
const CUT: f32 = 0.01;
/// Cortada arriba y con este alto (o más) no cabe con solo subir la cámara.
const SINGLE_OUT_H: f32 = 0.75;
/// Tan alta, se abre aunque no esté cortada: no queda aire para la cabeza.
const SINGLE_MAX_H: f32 = 0.95;
/// Se deja de abrir cuando cabe así, con la cabeza a esto del borde.
const SINGLE_FITS_H: f32 = 0.72;
const SINGLE_HEAD_AIR: f32 = 0.03;
/// Se cierra (de vuelta) solo si queda más chica que esto, y hasta esto.
const SINGLE_IN_H: f32 = 0.65;
const SINGLE_IN_STOP_H: f32 = 0.7;
/// Quieta este rato antes de cerrar.
const SINGLE_STILL: Duration = Duration::from_secs(2);
/// Tras tocar el zoom el operador, cuánto se espera para volver a abrirlo
/// solo si se le corta la cabeza.
const SINGLE_MANUAL_PAUSE: Duration = Duration::from_secs(3);
/// Margen para dar por llegado el zoom de antes (unidades VISCA).
const SINGLE_CLOSE: u16 = 0x0100;

/// El zoom automático: con un grupo, que quepan todas con aire; con una
/// persona, que no se le corte la cabeza (ver `decide_single`).
#[derive(Debug, Clone)]
pub struct GroupZoom {
    /// Hacia dónde se mueve (`true`: abrir) y desde cuándo.
    moving: Option<(bool, Instant)>,
    /// Desde cuándo está tranquilo (sin mover el zoom ni cambiar el grupo).
    calm_since: Instant,
    /// Cuándo tocó el zoom el operador. Con un grupo, desde ahí el zoom es
    /// suyo; con una persona, se espera `SINGLE_MANUAL_PAUSE` y el zoom que
    /// dejó pasa a ser el de referencia (no se cierra más que eso).
    manual: Option<Instant>,
    /// Con una persona: si se abrió el zoom solo, y el zoom que tenía
    /// antes (si la cámara lo dijo), para volver a él.
    opened: Option<Option<u16>>,
    /// Desde cuándo la cámara no gira (con una persona).
    still_since: Instant,
}

impl GroupZoom {
    pub fn new(now: Instant) -> Self {
        Self { moving: None, calm_since: now, manual: None, opened: None, still_since: now }
    }

    pub fn is_moving(&self) -> bool {
        self.moving.is_some()
    }

    pub fn is_manual(&self) -> bool {
        self.manual.is_some()
    }

    /// El operador movió el zoom (ver `manual`).
    pub fn manual(&mut self, now: Instant) {
        self.manual = Some(now);
        self.moving = None;
        self.opened = None;
    }

    /// Cambió quién cuenta en el grupo: esperar antes de cerrar.
    pub fn unsettle(&mut self, now: Instant) {
        self.calm_since = now;
    }

    /// Con una persona: qué mandar con este cuadro. `target`: su caja, si se
    /// ve; `steady`: si se la sigue normalmente; `turning`: si la cámara
    /// gira; `zoom`: el zoom que contestó la cámara.
    pub fn decide_single(
        &mut self,
        target: Option<&TrackObject>,
        steady: bool,
        turning: bool,
        zoom: Option<u16>,
        now: Instant,
    ) -> Option<ZoomOrder> {
        if turning {
            self.still_since = now;
        }
        if self.manual.is_some_and(|at| now.duration_since(at) < SINGLE_MANUAL_PAUSE) {
            return None;
        }
        let Some(b) = target.filter(|_| steady) else {
            return self.moving.take().map(|_| ZoomOrder::Stop);
        };
        let top_cut = b.y < CUT;
        let bottom_cut = b.y + b.h > 1.0 - CUT;
        let too_big = (top_cut && (bottom_cut || b.h >= SINGLE_OUT_H)) || b.h > SINGLE_MAX_H;
        match self.moving {
            Some((true, since)) => {
                let fits = !top_cut && b.h <= SINGLE_FITS_H && b.y >= SINGLE_HEAD_AIR;
                if fits || now.duration_since(since) > MAX_RUN {
                    self.moving = None;
                    return Some(ZoomOrder::Stop);
                }
                None
            }
            Some((false, since)) => {
                if too_big {
                    self.moving = Some((true, now));
                    return Some(ZoomOrder::Wide(SPEED_OUT));
                }
                let back = match (self.opened, zoom) {
                    (Some(Some(home)), Some(z)) => z.saturating_add(SINGLE_CLOSE) >= home,
                    _ => false,
                };
                let enough = back || b.h >= SINGLE_IN_STOP_H || top_cut;
                if enough || turning || now.duration_since(since) > MAX_RUN {
                    self.moving = None;
                    if enough {
                        self.opened = None;
                    }
                    return Some(ZoomOrder::Stop);
                }
                None
            }
            None => {
                if too_big {
                    // El zoom de antes se recuerda solo la primera vez: al
                    // abrir más, se vuelve al que eligió el operador.
                    if self.opened.is_none() {
                        self.opened = Some(zoom);
                    }
                    self.moving = Some((true, now));
                    return Some(ZoomOrder::Wide(SPEED_OUT));
                }
                let still = !turning && now.duration_since(self.still_since) >= SINGLE_STILL;
                let below_home = match (self.opened, zoom) {
                    (Some(Some(home)), Some(z)) => z.saturating_add(SINGLE_CLOSE) < home,
                    // Sin saber el zoom de antes: se cierra hasta que se vea
                    // de nuevo grande (`SINGLE_IN_STOP_H`).
                    (Some(_), _) => true,
                    (None, _) => false,
                };
                if below_home && still && !top_cut && b.h < SINGLE_IN_H {
                    self.moving = Some((false, now));
                    return Some(ZoomOrder::Tele(SPEED_IN));
                }
                None
            }
        }
    }

    /// Qué mandar con este cuadro. `union`: la caja del grupo, si se ve.
    /// `steady`: si se la sigue normalmente (no se busca ni se va adonde la
    /// ve la cámara fija). `center_x`: el centro del cuadro guía.
    pub fn decide(&mut self, union: Option<&TrackObject>, steady: bool, center_x: f32, now: Instant) -> Option<ZoomOrder> {
        if self.manual.is_some() {
            return None;
        }
        let Some(u) = union.filter(|_| steady) else {
            self.calm_since = now;
            return self.moving.take().map(|_| ZoomOrder::Stop);
        };
        let edge = (u.x < EDGE || u.x + u.w > 1.0 - EDGE) && u.w > EDGE_MIN_W;
        let too_big = u.w > OUT_W || u.h > OUT_H || edge;
        let small = u.w < IN_W && u.h < IN_H;
        let centered = (u.x + u.w / 2.0 - center_x).abs() < IN_CENTERED;
        match self.moving {
            Some((true, since)) => {
                let fits = u.w <= OUT_STOP_W && u.h <= OUT_STOP_H && !edge;
                if fits || now.duration_since(since) > MAX_RUN {
                    self.moving = None;
                    self.calm_since = now;
                    return Some(ZoomOrder::Stop);
                }
                None
            }
            Some((false, since)) => {
                if too_big {
                    self.moving = Some((true, now));
                    return Some(ZoomOrder::Wide(if edge { SPEED_OUT_EDGE } else { SPEED_OUT }));
                }
                let enough = u.w >= IN_STOP_W || u.h >= IN_STOP_H;
                if enough || !centered || now.duration_since(since) > MAX_RUN {
                    self.moving = None;
                    self.calm_since = now;
                    return Some(ZoomOrder::Stop);
                }
                None
            }
            None => {
                if too_big {
                    self.moving = Some((true, now));
                    Some(ZoomOrder::Wide(if edge { SPEED_OUT_EDGE } else { SPEED_OUT }))
                } else if small && centered && now.duration_since(self.calm_since) >= IN_AFTER {
                    self.moving = Some((false, now));
                    Some(ZoomOrder::Tele(SPEED_IN))
                } else {
                    None
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Una persona con los pies en `cx` y la ropa `color` (histograma de
    /// cuatro casillas).
    fn p(id: u32, cx: f32, color: usize) -> TrackObject {
        let mut look = vec![0.0; 4];
        look[color] = 1.0;
        TrackObject {
            id,
            label: "person".into(),
            score: 0.9,
            x: cx - 0.05,
            y: 0.3,
            w: 0.1,
            h: 0.4,
            look: Some(look),
            look_top: None,
        }
    }

    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    #[test]
    fn encierra_a_todas_y_sigue_con_las_que_quedan() {
        let t0 = Instant::now();
        let frame = [p(1, 0.3, 0), p(2, 0.6, 1), p(3, 0.9, 2)];
        let mut g = Group::start(&frame, &[1, 2], None, t0).unwrap();
        let f = g.update(&frame, ms(t0, 33));
        let u = f.union.unwrap();
        assert_eq!(u.id, GROUP_ID);
        assert!((u.x - 0.25).abs() < 1e-5 && (u.x + u.w - 0.65).abs() < 1e-5, "{u:?}");
        assert!(!f.changed);
        // La 2 deja de verse: un rato todavía cuenta, después ya no.
        let solo = [p(1, 0.3, 0), p(3, 0.9, 2)];
        let f = g.update(&solo, ms(t0, 300));
        assert!(!f.changed);
        let f = g.update(&solo, ms(t0, 1000));
        assert!(f.changed);
        let u = f.union.unwrap();
        assert!((u.x + u.w - 0.35).abs() < 1e-5, "{u:?}");
        // Nadie del grupo en el cuadro: no hay caja.
        let f = g.update(&[p(3, 0.9, 2)], ms(t0, 1100));
        assert!(f.union.is_none());
    }

    #[test]
    fn reconoce_por_la_ropa_a_quien_vuelve_con_otro_numero() {
        let t0 = Instant::now();
        let mut g = Group::start(&[p(1, 0.3, 0), p(2, 0.6, 1)], &[1, 2], None, t0).unwrap();
        // Aprende su ropa (solas, sin taparse).
        let mut t = 0;
        for _ in 0..15 {
            t += 33;
            g.update(&[p(1, 0.3, 0), p(2, 0.6, 1), p(5, 0.9, 2)], ms(t0, t));
        }
        // La 2 sale y vuelve como 7; la 5 (otra ropa) sigue ahí.
        t += 500;
        g.update(&[p(1, 0.3, 0), p(5, 0.9, 2)], ms(t0, t));
        for _ in 0..REID_FRAMES {
            t += 33;
            g.update(&[p(1, 0.3, 0), p(5, 0.9, 2), p(7, 0.5, 1)], ms(t0, t));
        }
        assert_eq!(g.ids(), vec![1, 7]);
    }

    #[test]
    fn no_le_da_su_numero_a_alguien_que_se_vio_con_ella_ni_ante_la_duda() {
        let t0 = Instant::now();
        let mut g = Group::start(&[p(1, 0.3, 0), p(2, 0.6, 1)], &[1, 2], None, t0).unwrap();
        let mut t = 0;
        for _ in 0..15 {
            t += 33;
            // La 8 se viste igual que la 2, pero se vio con ella.
            g.update(&[p(1, 0.3, 0), p(2, 0.6, 1), p(8, 0.9, 1)], ms(t0, t));
        }
        t += 500;
        for _ in 0..20 {
            t += 33;
            g.update(&[p(1, 0.3, 0), p(8, 0.9, 1)], ms(t0, t));
        }
        assert_eq!(g.ids(), vec![1, 2]);
        // Dos nuevas vestidas como ella: no elige.
        for _ in 0..20 {
            t += 33;
            g.update(&[p(1, 0.3, 0), p(10, 0.5, 1), p(11, 0.7, 1)], ms(t0, t));
        }
        assert_eq!(g.ids(), vec![1, 2]);
    }

    #[test]
    fn conserva_la_ropa_aprendida_al_cambiar_el_grupo() {
        let t0 = Instant::now();
        let frame = [p(1, 0.3, 0), p(2, 0.6, 1), p(3, 0.8, 2)];
        let mut g = Group::start(&frame, &[1, 2], None, t0).unwrap();
        for i in 1..15 {
            g.update(&frame, ms(t0, 33 * i));
        }
        let g2 = Group::start(&frame, &[1, 2, 3], Some(&g), ms(t0, 600)).unwrap();
        assert!(g2.members[0].look.ready() && !g2.members[2].look.ready());
        assert_eq!(g2.ids(), vec![1, 2, 3]);
    }

    fn caja(x: f32, w: f32, h: f32) -> TrackObject {
        TrackObject { id: GROUP_ID, label: "person".into(), score: 1.0, x, y: 0.2, w, h, look: None, look_top: None }
    }

    #[test]
    fn abre_el_zoom_si_no_caben_y_para_al_caber() {
        let t0 = Instant::now();
        let mut z = GroupZoom::new(t0);
        assert_eq!(z.decide(Some(&caja(0.05, 0.9, 0.5)), true, 0.5, t0), Some(ZoomOrder::Wide(SPEED_OUT)));
        assert_eq!(z.decide(Some(&caja(0.1, 0.75, 0.5)), true, 0.5, ms(t0, 200)), None);
        assert_eq!(z.decide(Some(&caja(0.2, 0.6, 0.45)), true, 0.5, ms(t0, 400)), Some(ZoomOrder::Stop));
        // Ancha y tocando el borde: abre más rápido.
        assert_eq!(
            z.decide(Some(&caja(0.45, 0.56, 0.5)), true, 0.5, ms(t0, 500)),
            Some(ZoomOrder::Wide(SPEED_OUT_EDGE))
        );
    }

    #[test]
    fn cierra_despacio_si_sobra_espacio_y_el_grupo_esta_tranquilo() {
        let t0 = Instant::now();
        let mut z = GroupZoom::new(t0);
        let chica = caja(0.4, 0.2, 0.3);
        // Recién empezado: espera.
        assert_eq!(z.decide(Some(&chica), true, 0.5, ms(t0, 500)), None);
        assert_eq!(z.decide(Some(&chica), true, 0.5, ms(t0, 1600)), Some(ZoomOrder::Tele(SPEED_IN)));
        assert_eq!(z.decide(Some(&caja(0.3, 0.4, 0.5)), true, 0.5, ms(t0, 2500)), None);
        assert_eq!(z.decide(Some(&caja(0.2, 0.56, 0.62)), true, 0.5, ms(t0, 3500)), Some(ZoomOrder::Stop));
        // Lejos del centro no cierra.
        assert_eq!(z.decide(Some(&caja(0.0, 0.2, 0.3)), true, 0.5, ms(t0, 6000)), None);
    }

    fn alguien(y: f32, h: f32) -> TrackObject {
        TrackObject { id: 1, label: "person".into(), score: 0.9, x: 0.45, y, w: 0.1, h, look: None, look_top: None }
    }

    #[test]
    fn a_una_persona_cortada_arriba_y_abajo_le_abre_el_zoom_y_al_quedarse_quieta_vuelve() {
        let t0 = Instant::now();
        let mut z = GroupZoom::new(t0);
        // Bien encuadrada (de cuerpo entero, con aire): nada.
        assert_eq!(z.decide_single(Some(&alguien(0.1, 0.6)), true, false, Some(0x3000), t0), None);
        // Un plano medio que corta las piernas, con la cabeza dentro: nada.
        assert_eq!(z.decide_single(Some(&alguien(0.1, 0.9)), true, true, Some(0x3000), ms(t0, 100)), None);
        // Camina hacia la cámara: cortada arriba y abajo. Abre.
        assert_eq!(
            z.decide_single(Some(&alguien(0.0, 1.0)), true, true, Some(0x3000), ms(t0, 200)),
            Some(ZoomOrder::Wide(SPEED_OUT))
        );
        assert_eq!(z.decide_single(Some(&alguien(0.0, 0.9)), true, true, Some(0x2800), ms(t0, 600)), None);
        assert_eq!(
            z.decide_single(Some(&alguien(0.1, 0.7)), true, true, Some(0x2000), ms(t0, 1000)),
            Some(ZoomOrder::Stop)
        );
        // Caminando todavía: no cierra.
        assert_eq!(z.decide_single(Some(&alguien(0.2, 0.5)), true, true, Some(0x2000), ms(t0, 2000)), None);
        // Quieta 2 s: cierra despacio hasta el zoom de antes.
        assert_eq!(z.decide_single(Some(&alguien(0.2, 0.5)), true, false, Some(0x2000), ms(t0, 3000)), None);
        assert_eq!(
            z.decide_single(Some(&alguien(0.2, 0.5)), true, false, Some(0x2000), ms(t0, 4100)),
            Some(ZoomOrder::Tele(SPEED_IN))
        );
        assert_eq!(
            z.decide_single(Some(&alguien(0.15, 0.6)), true, false, Some(0x2F80), ms(t0, 6000)),
            Some(ZoomOrder::Stop)
        );
        // Ya volvió: aunque se vea chica, no cierra más que lo que eligió el
        // operador.
        assert_eq!(z.decide_single(Some(&alguien(0.3, 0.3)), true, false, Some(0x2F80), ms(t0, 9000)), None);
    }

    #[test]
    fn con_una_persona_el_zoom_manual_manda_un_momento_y_queda_de_referencia() {
        let t0 = Instant::now();
        let mut z = GroupZoom::new(t0);
        z.manual(t0);
        assert_eq!(z.decide_single(Some(&alguien(0.0, 1.0)), true, true, Some(0x3000), ms(t0, 1000)), None);
        // Pasada la pausa, si se le corta la cabeza, abre igual…
        assert_eq!(
            z.decide_single(Some(&alguien(0.0, 1.0)), true, true, Some(0x3000), ms(t0, 3500)),
            Some(ZoomOrder::Wide(SPEED_OUT))
        );
        // …y no cierra más que el zoom que dejó el operador.
        z.manual(ms(t0, 4000));
        for t in [8000, 11000, 14000] {
            assert_eq!(z.decide_single(Some(&alguien(0.3, 0.3)), true, false, Some(0x1000), ms(t0, t)), None);
        }
    }

    #[test]
    fn deja_el_zoom_si_se_pierde_el_grupo_o_lo_toca_el_operador() {
        let t0 = Instant::now();
        let mut z = GroupZoom::new(t0);
        assert!(z.decide(Some(&caja(0.0, 0.95, 0.5)), true, 0.5, t0).is_some());
        assert_eq!(z.decide(None, true, 0.5, ms(t0, 100)), Some(ZoomOrder::Stop));
        assert_eq!(z.decide(None, true, 0.5, ms(t0, 200)), None);
        z.manual(ms(t0, 250));
        assert_eq!(z.decide(Some(&caja(0.0, 0.95, 0.5)), true, 0.5, ms(t0, 300)), None);
    }
}
