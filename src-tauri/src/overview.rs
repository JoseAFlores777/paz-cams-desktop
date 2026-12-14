//! La cámara fija (vista general), opcional.
//!
//! Una cámara que no se mueve y ve todo el escenario. Su detector (el mismo
//! tracker.py, con el video por NDI o RTSP) encuentra a las personas en toda
//! la escena. Con una calibración de una sola vez por cada cámara PTZ (qué
//! posición de pan y tilt deja centrada a una persona parada en cada lugar
//! del escenario) se sabe adónde apuntar a quien la cámara fija ve:
//!
//! - Al tocar a alguien en la vista general, la PTZ va hacia ella y la sigue.
//! - Si la PTZ la pierde y la cámara fija la sigue viendo, la PTZ va a donde
//!   está en vez de buscarla a ciegas o irse al plano seguro.
//!
//! Sin cámara fija, o sin calibrar esa PTZ, nada de esto actúa y el
//! seguimiento es el de siempre (`autotrack.rs`).
//!
//! Lo de aquí es puro (sin red ni reloj), para probarlo.

use crate::tracker::TrackObject;
use serde::Serialize;

/// El nombre con que el detector de la cámara fija manda sus mensajes. No
/// choca con las cámaras: sus identificadores usan guion bajo.
pub const OVERVIEW_SLUG: &str = "vista-general";

/// Puntos para calibrar una PTZ: con 3 se puede (un plano), con más apunta
/// mejor.
pub const MIN_POINTS: usize = 3;
/// Desde cuántos puntos se ajusta una curva (6 coeficientes) en vez de un
/// plano: con menos, la curva pasa justo por cada punto y entre ellos se
/// equivoca.
const CURVE_FROM: usize = 8;
/// Si los puntos casi forman una línea (en la vista general), no dicen nada
/// del otro sentido: hace falta que se separen al menos esto (desvío en la
/// dirección más corta, en fracciones del cuadro).
const MIN_SPREAD: f32 = 0.03;

/// Para reconocer en la vista general a quien sigue la PTZ: con la PTZ
/// quieta y ella centrada, la posición calculada para ella queda a menos de
/// esto (en fracciones del cuadro de la PTZ con su zoom de ahora)...
const LINK_IMAGE: (f32, f32) = (0.35, 0.5);
/// ...o, si es más, de unas veces el error de la calibración (o de
/// `LINK_MIN_UNITS`): con mucho zoom, unas pocas unidades son medio cuadro.
const LINK_ERRORS: f32 = 3.0;
const LINK_MIN_UNITS: f32 = 30.0;
/// Si dos caen dentro, se elige el más cercano solo si el otro está por lo
/// menos esta fracción de la tolerancia más lejos; si no, no se sabe cuál es.
const LINK_CLEAR: f32 = 0.5;
/// Cuántas veces seguidas tiene que verse otro número de la vista general
/// como ella para cambiar (su detector a veces intercambia números al
/// cruzarse dos personas).
const LINK_CONFIRM: u32 = 3;

/// Al volver a verla tras apuntar con la cámara fija: el punto de mira de
/// quien se acepte tiene que estar a menos de esto del centro del cuadro
/// guía, y, si hay otro cerca, el otro a por lo menos `PICK_MARGIN` más.
pub const PICK_DISTANCE: f32 = 0.3;
const PICK_MARGIN: f32 = 0.1;
/// No se acepta una caja más baja que esto (fracción del alto del cuadro).
const PICK_MIN_HEIGHT: f32 = 0.06;
/// Dónde está el punto de mira en la caja de una persona (el pecho): igual
/// que `PERSON_AIM_Y` del seguimiento.
const PERSON_AIM_Y: f32 = 0.3;

/// Dónde está alguien en la vista general: el punto entre sus pies (el
/// centro de abajo de la caja). Del suelo no cambia con su altura ni con lo
/// que se agache, y la cámara fija ve el escenario desde arriba.
pub fn ground(o: &TrackObject) -> (f32, f32) {
    (o.x + o.w / 2.0, o.y + o.h)
}

/// Un punto de calibración: alguien parado en `x`, `y` de la vista general
/// (ver `ground`) quedaba centrado en la PTZ con este pan y tilt.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub x: f32,
    pub y: f32,
    pub pan: i16,
    pub tilt: i16,
}

/// Qué pan y tilt de una PTZ apuntan a cada lugar de la vista general.
#[derive(Debug, Clone, PartialEq)]
pub struct Calibration {
    pan: Vec<f64>,
    tilt: Vec<f64>,
    /// El error típico de lo calculado en los mismos puntos (unidades de pan
    /// y de tilt).
    pub error: (f32, f32),
}

fn terms(x: f32, y: f32, n: usize) -> Vec<f64> {
    let (x, y) = (f64::from(x), f64::from(y));
    if n == 3 {
        vec![1.0, x, y]
    } else {
        vec![1.0, x, y, x * y, x * x, y * y]
    }
}

/// Mínimos cuadrados: los coeficientes que mejor dan `values` con `rows`.
/// `None` si el sistema no tiene solución única.
fn least_squares(rows: &[Vec<f64>], values: &[f64]) -> Option<Vec<f64>> {
    let n = rows.first()?.len();
    // Ecuaciones normales (AᵀA) c = Aᵀb, por eliminación con pivote.
    let mut m = vec![vec![0.0; n + 1]; n];
    for (row, v) in rows.iter().zip(values) {
        for i in 0..n {
            for j in 0..n {
                m[i][j] += row[i] * row[j];
            }
            m[i][n] += row[i] * v;
        }
    }
    for col in 0..n {
        let pivot = (col..n).max_by(|a, b| m[*a][col].abs().total_cmp(&m[*b][col].abs()))?;
        if m[pivot][col].abs() < 1e-12 {
            return None;
        }
        m.swap(col, pivot);
        for r in 0..n {
            if r != col {
                let f = m[r][col] / m[col][col];
                for c in col..=n {
                    m[r][c] -= f * m[col][c];
                }
            }
        }
    }
    Some((0..n).map(|i| m[i][n] / m[i][i]).collect())
}

/// Lo que se separan los puntos en su dirección más corta (desvío, en
/// fracciones del cuadro): casi cero si forman una línea.
fn spread(samples: &[Sample]) -> f32 {
    let n = samples.len() as f32;
    let mx = samples.iter().map(|s| s.x).sum::<f32>() / n;
    let my = samples.iter().map(|s| s.y).sum::<f32>() / n;
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for s in samples {
        sxx += (s.x - mx).powi(2) / n;
        syy += (s.y - my).powi(2) / n;
        sxy += (s.x - mx) * (s.y - my) / n;
    }
    // El valor propio más chico de la covarianza.
    let half = (sxx + syy) / 2.0;
    let smallest = half - ((sxx - syy).powi(2) / 4.0 + sxy * sxy).sqrt();
    smallest.max(0.0).sqrt()
}

impl Calibration {
    /// Calcula la calibración, o dice por qué no se puede.
    pub fn fit(samples: &[Sample]) -> Result<Calibration, String> {
        if samples.len() < MIN_POINTS {
            return Err(format!(
                "Faltan puntos: hay {} y hacen falta al menos {MIN_POINTS}.",
                samples.len()
            ));
        }
        if spread(samples) < MIN_SPREAD {
            return Err("Los puntos están casi en línea: agrega uno más adelante o más atrás en el escenario.".into());
        }
        let n = if samples.len() >= CURVE_FROM { 6 } else { 3 };
        let rows: Vec<Vec<f64>> = samples.iter().map(|s| terms(s.x, s.y, n)).collect();
        let pans: Vec<f64> = samples.iter().map(|s| f64::from(s.pan)).collect();
        let tilts: Vec<f64> = samples.iter().map(|s| f64::from(s.tilt)).collect();
        let (Some(pan), Some(tilt)) = (least_squares(&rows, &pans), least_squares(&rows, &tilts)) else {
            return Err("Con estos puntos no se puede calcular: agrega puntos en otros lugares del escenario.".into());
        };
        let mut cal = Calibration { pan, tilt, error: (0.0, 0.0) };
        let (mut ep, mut et) = (0.0f32, 0.0f32);
        for s in samples {
            let (p, t) = cal.aim_f(s.x, s.y);
            ep += (p - f32::from(s.pan)).powi(2);
            et += (t - f32::from(s.tilt)).powi(2);
        }
        let k = samples.len() as f32;
        cal.error = ((ep / k).sqrt(), (et / k).sqrt());
        Ok(cal)
    }

    fn aim_f(&self, x: f32, y: f32) -> (f32, f32) {
        let t = terms(x, y, self.pan.len());
        let dot = |c: &[f64]| c.iter().zip(&t).map(|(a, b)| a * b).sum::<f64>() as f32;
        (dot(&self.pan), dot(&self.tilt))
    }

    /// El pan y el tilt que dejan centrado a quien está en `x`, `y` de la
    /// vista general (ver `ground`).
    pub fn aim(&self, x: f32, y: f32) -> (i16, i16) {
        let (p, t) = self.aim_f(x, y);
        let clamp = |v: f32| v.round().clamp(f32::from(i16::MIN), f32::from(i16::MAX)) as i16;
        (clamp(p), clamp(t))
    }
}

/// Cuánto se equivoca la calibración en cada punto si se calcula sin él
/// (unidades de pan y tilt): un punto mal tomado (la PTZ no la tenía
/// centrada, se tocó a otra persona) se equivoca mucho más que los demás.
/// `None` en los puntos en que sin él no se puede calcular.
pub fn errors_without_each(samples: &[Sample]) -> Vec<Option<(f32, f32)>> {
    (0..samples.len())
        .map(|i| {
            let rest: Vec<Sample> =
                samples.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, s)| *s).collect();
            let cal = Calibration::fit(&rest).ok()?;
            let s = samples[i];
            let (p, t) = cal.aim_f(s.x, s.y);
            Some(((p - f32::from(s.pan)).abs(), (t - f32::from(s.tilt)).abs()))
        })
        .collect()
}

/// Quién de la vista general es la persona que la PTZ tiene centrada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Match {
    None,
    One(u32),
    /// Hay más de uno ahí: no se sabe cuál.
    Unclear,
}

/// Con la PTZ en `position` (con ella centrada) y su zoom (fracción del
/// cuadro que se corre por unidad de pan y de tilt, `k`), quién de la vista
/// general queda donde apunta.
pub fn who_is_there(cal: &Calibration, objects: &[TrackObject], position: (i16, i16), k: (f32, f32)) -> Match {
    let tol = (
        (LINK_IMAGE.0 / k.0).max(LINK_ERRORS * cal.error.0).max(LINK_MIN_UNITS),
        (LINK_IMAGE.1 / k.1).max(LINK_ERRORS * cal.error.1).max(LINK_MIN_UNITS),
    );
    let mut near: Vec<(f32, u32)> = objects
        .iter()
        .filter(|o| o.label == "person")
        .map(|o| {
            let (x, y) = ground(o);
            let (p, t) = cal.aim_f(x, y);
            let d = ((p - f32::from(position.0)).abs() / tol.0).max((t - f32::from(position.1)).abs() / tol.1);
            (d, o.id)
        })
        .filter(|(d, _)| *d <= 1.0)
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    match near.as_slice() {
        [] => Match::None,
        [(_, id)] => Match::One(*id),
        [(d0, id), (d1, _), ..] if d1 - d0 >= LINK_CLEAR => Match::One(*id),
        _ => Match::Unclear,
    }
}

/// Media fracción del cuadro: quien queda más lejos del centro no se ve.
const IN_FRAME: f32 = 0.5;

/// Con la PTZ en `position` y la escala `k` de su zoom: quiénes de la vista
/// general caen dentro de su cuadro (para un grupo: la PTZ no tiene a nadie
/// en particular al centro). No depende de hacia qué lado crece el pan.
pub fn who_is_in_frame(cal: &Calibration, objects: &[TrackObject], position: (i16, i16), k: (f32, f32)) -> Vec<u32> {
    objects
        .iter()
        .filter(|o| o.label == "person")
        .filter(|o| {
            let (x, y) = ground(o);
            let (p, t) = cal.aim_f(x, y);
            (p - f32::from(position.0)).abs() * k.0 <= IN_FRAME && (t - f32::from(position.1)).abs() * k.1 <= IN_FRAME
        })
        .map(|o| o.id)
        .collect()
}

/// A quién de la vista general corresponde la persona que sigue una PTZ.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Link {
    pub id: Option<u32>,
    /// Otro número que se ve donde está ella, y cuántas veces seguidas.
    other: Option<(u32, u32)>,
}

impl Link {
    pub fn to(id: u32) -> Self {
        Link { id: Some(id), other: None }
    }

    /// Lo que se vio esta vez. Devuelve si cambió de número.
    pub fn update(&mut self, m: Match) -> bool {
        let Match::One(id) = m else {
            // Ahí no se ve a nadie claro: se queda con el de antes.
            self.other = None;
            return false;
        };
        if self.id == Some(id) {
            self.other = None;
            return false;
        }
        if self.id.is_none() {
            self.id = Some(id);
            return true;
        }
        let count = match self.other {
            Some((other, n)) if other == id => n + 1,
            _ => 1,
        };
        if count >= LINK_CONFIRM {
            self.id = Some(id);
            self.other = None;
            return true;
        }
        self.other = Some((id, count));
        false
    }
}

/// Después de apuntar con la cámara fija: quién, en el cuadro de la PTZ,
/// tiene el punto de mira cerca del centro del cuadro guía (`center`). Si
/// hay dos parecidamente cerca, nadie: ante la duda no se sigue a nadie.
/// `accept` descarta a quien no puede ser (otra ropa, otra persona).
pub fn pick_near<'a>(
    objects: &'a [TrackObject],
    label: &str,
    center: (f32, f32),
    accept: impl Fn(&TrackObject) -> bool,
) -> Option<&'a TrackObject> {
    let mut near: Vec<(f32, &TrackObject)> = objects
        .iter()
        .filter(|o| o.label == label && o.h >= PICK_MIN_HEIGHT && accept(o))
        .map(|o| {
            let aim_y = if o.label == "person" { PERSON_AIM_Y } else { 0.5 };
            let (ax, ay) = (o.x + o.w / 2.0, o.y + o.h * aim_y);
            ((ax - center.0).hypot(ay - center.1), o)
        })
        .filter(|(d, _)| *d <= PICK_DISTANCE)
        .collect();
    near.sort_by(|a, b| a.0.total_cmp(&b.0));
    match near.as_slice() {
        [] => None,
        [(_, o)] => Some(o),
        [(d0, o), (d1, _), ..] if d1 - d0 >= PICK_MARGIN => Some(o),
        _ => None,
    }
}

/// Los puntos guardados de una PTZ, como muestras para `Calibration::fit`.
pub fn samples_of(points: &[crate::db::OverviewPoint]) -> Vec<Sample> {
    points
        .iter()
        .map(|p| Sample { x: p.x, y: p.y, pan: p.pan, tilt: p.tilt })
        .collect()
}

/// Lo que ve la interfaz de la calibración de una PTZ.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CalibrationSummary {
    pub points: usize,
    /// Si ya se puede usar.
    pub ready: bool,
    /// Por qué todavía no, si no.
    pub problem: Option<String>,
    /// Cuánto se equivoca en cada punto (en el orden en que se dieron) si se
    /// calcula sin él, como fracción del cuadro de la PTZ con el zoom con que
    /// se tomó el punto. `None` si sin él no se puede calcular.
    pub errors: Vec<Option<f32>>,
}

/// Resumen para la interfaz. `k` da la fracción del cuadro por unidad de
/// pan y tilt con el zoom de cada punto.
pub fn summary(samples: &[Sample], k: &[(f32, f32)]) -> CalibrationSummary {
    let fit = Calibration::fit(samples);
    let errors = errors_without_each(samples)
        .into_iter()
        .zip(k)
        .map(|(e, k)| e.map(|(p, t)| (p * k.0).max(t * k.1)))
        .collect();
    CalibrationSummary {
        points: samples.len(),
        ready: fit.is_ok(),
        problem: fit.err(),
        errors,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: u32, feet_x: f32, feet_y: f32) -> TrackObject {
        TrackObject {
            id,
            label: "person".into(),
            score: 0.9,
            x: feet_x - 0.02,
            y: feet_y - 0.15,
            w: 0.04,
            h: 0.15,
            look: None,
            look_top: None,
        }
    }

    /// Una PTZ a un costado del escenario: el pan depende sobre todo de x, el
    /// tilt de y (más cerca, más abajo), y algo de los dos.
    fn ptz(x: f32, y: f32) -> (i16, i16) {
        let pan = -1800.0 + 3600.0 * x + 300.0 * y;
        let tilt = 200.0 - 900.0 * y + 80.0 * x;
        (pan.round() as i16, tilt.round() as i16)
    }

    fn sample(x: f32, y: f32) -> Sample {
        let (pan, tilt) = ptz(x, y);
        Sample { x, y, pan, tilt }
    }

    #[test]
    fn quienes_caen_en_el_cuadro_de_la_ptz() {
        let samples: Vec<Sample> =
            [(0.1, 0.5), (0.9, 0.5), (0.5, 0.8), (0.3, 0.6), (0.7, 0.7)].iter().map(|&(x, y)| sample(x, y)).collect();
        let cal = Calibration::fit(&samples).unwrap();
        let gente = [person(1, 0.45, 0.6), person(2, 0.55, 0.6), person(3, 0.9, 0.6)];
        // Apuntando entre la 1 y la 2, con un cuadro de ~400 unidades de pan.
        let k = (1.0 / 400.0, 1.0 / 250.0);
        let mut ids = who_is_in_frame(&cal, &gente, ptz(0.5, 0.6), k);
        ids.sort();
        assert_eq!(ids, vec![1, 2]);
    }

    #[test]
    fn con_tres_puntos_apunta_a_cualquier_lugar() {
        let cal = Calibration::fit(&[sample(0.2, 0.6), sample(0.8, 0.6), sample(0.5, 0.9)]).unwrap();
        for (x, y) in [(0.5, 0.7), (0.1, 0.95), (0.9, 0.55)] {
            let (p, t) = cal.aim(x, y);
            let (ep, et) = ptz(x, y);
            assert!((p - ep).abs() <= 1 && (t - et).abs() <= 1, "({x}, {y}): {p},{t} en vez de {ep},{et}");
        }
    }

    #[test]
    fn con_muchos_puntos_sigue_una_curva() {
        // Un escenario visto en perspectiva: el pan no es un plano.
        let curva = |x: f32, y: f32| {
            let pan = -1500.0 + 3000.0 * x + 1200.0 * (x - 0.5) * (y - 0.5);
            let tilt = 300.0 - 1000.0 * y + 400.0 * y * y;
            (pan.round() as i16, tilt.round() as i16)
        };
        let mut samples = Vec::new();
        for x in [0.15, 0.5, 0.85] {
            for y in [0.5, 0.7, 0.9] {
                let (pan, tilt) = curva(x, y);
                samples.push(Sample { x, y, pan, tilt });
            }
        }
        let cal = Calibration::fit(&samples).unwrap();
        let (p, t) = cal.aim(0.3, 0.8);
        let (ep, et) = curva(0.3, 0.8);
        assert!((p - ep).abs() <= 2 && (t - et).abs() <= 2, "{p},{t} en vez de {ep},{et}");
        assert!(cal.error.0 < 1.0 && cal.error.1 < 1.0, "{:?}", cal.error);
    }

    #[test]
    fn dice_por_que_no_se_puede_calibrar() {
        let err = Calibration::fit(&[sample(0.2, 0.6), sample(0.8, 0.6)]).unwrap_err();
        assert!(err.contains("Faltan puntos"), "{err}");
        // Tres en fila: no se sabe nada de adelante y atrás.
        let err = Calibration::fit(&[sample(0.2, 0.6), sample(0.5, 0.605), sample(0.8, 0.61)]).unwrap_err();
        assert!(err.contains("línea"), "{err}");
    }

    #[test]
    fn un_punto_mal_tomado_se_nota() {
        let mut samples = vec![
            sample(0.2, 0.5),
            sample(0.5, 0.5),
            sample(0.8, 0.5),
            sample(0.2, 0.9),
            sample(0.5, 0.9),
            sample(0.8, 0.9),
            sample(0.45, 0.7),
        ];
        // En el último, la PTZ apuntaba a otra persona.
        samples[6].pan += 600;
        let errors = errors_without_each(&samples);
        let worst = errors
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.unwrap().0.total_cmp(&b.1.unwrap().0))
            .unwrap()
            .0;
        assert_eq!(worst, 6, "{errors:?}");
        let s = summary(&samples, &[(0.003, 0.005); 7]);
        assert!(s.ready && s.points == 7);
        assert!(s.errors[6].unwrap() > 1.0, "{:?}", s.errors);
    }

    #[test]
    fn reconoce_en_la_vista_general_a_quien_sigue_la_ptz() {
        let cal = Calibration::fit(&[sample(0.2, 0.6), sample(0.8, 0.6), sample(0.5, 0.9)]).unwrap();
        let ella = person(7, 0.3, 0.7);
        let otro = person(8, 0.7, 0.7);
        // Con el zoom medio (0.003 del cuadro por unidad), la PTZ apuntando
        // a ella.
        let k = (0.003, 0.003 * 1.62);
        assert_eq!(who_is_there(&cal, &[ella.clone(), otro.clone()], ptz(0.3, 0.7), k), Match::One(7));
        // Apuntando a nadie.
        assert_eq!(who_is_there(&cal, &[ella.clone(), otro.clone()], ptz(0.5, 0.95), k), Match::None);
        // Dos juntos: no se sabe cuál.
        let junto = person(9, 0.31, 0.7);
        assert_eq!(who_is_there(&cal, &[ella.clone(), junto], ptz(0.3, 0.7), k), Match::Unclear);
        // Con el zoom muy abierto (tolerancia enorme) el otro, lejos, no
        // estorba: ella está mucho más cerca.
        let abierto = (0.0011, 0.0011 * 1.62);
        assert_eq!(who_is_there(&cal, &[ella, otro], ptz(0.3, 0.7), abierto), Match::One(7));
    }

    #[test]
    fn cambia_de_numero_en_la_vista_general_solo_si_se_confirma() {
        let mut link = Link::default();
        assert!(link.update(Match::One(3)));
        assert_eq!(link.id, Some(3));
        // Un cuadro dudoso no la cambia.
        assert!(!link.update(Match::One(4)));
        assert!(!link.update(Match::Unclear));
        assert!(!link.update(Match::One(4)));
        assert!(!link.update(Match::One(4)));
        assert_eq!(link.id, Some(3));
        assert!(link.update(Match::One(4)));
        assert_eq!(link.id, Some(4));
        // Sin nadie claro, se queda con el que tenía.
        assert!(!link.update(Match::None));
        assert_eq!(link.id, Some(4));
    }

    #[test]
    fn al_apuntar_toma_a_quien_quedo_al_centro() {
        let caja = |id: u32, cx: f32, cy: f32| TrackObject {
            id,
            label: "person".into(),
            score: 0.9,
            x: cx - 0.05,
            y: cy - 0.18,
            w: 0.1,
            h: 0.6,
            look: None,
            look_top: None,
        };
        let center = (0.5, 0.5);
        let todos = |_: &TrackObject| true;
        // Una sola cerca del centro.
        let objs = [caja(1, 0.55, 0.5), caja(2, 0.95, 0.5)];
        assert_eq!(pick_near(&objs, "person", center, todos).map(|o| o.id), Some(1));
        // Dos parecidamente cerca: nadie.
        let objs = [caja(1, 0.45, 0.5), caja(2, 0.57, 0.5)];
        assert!(pick_near(&objs, "person", center, todos).is_none());
        // Pero si la otra no puede ser (otra ropa), la que queda.
        assert_eq!(pick_near(&objs, "person", center, |o| o.id != 2).map(|o| o.id), Some(1));
        // Nadie cerca del centro.
        let objs = [caja(1, 0.9, 0.5)];
        assert!(pick_near(&objs, "person", center, todos).is_none());
    }
}
