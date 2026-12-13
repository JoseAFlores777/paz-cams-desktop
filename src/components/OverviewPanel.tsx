import { useCallback, useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { useOverviewFeed, useTracks } from "../hooks/useTrackerEvents";
import { api } from "../lib/api";
import {
  OVERVIEW_SLUG,
  type Camera,
  type FollowGuide,
  type FollowState,
  type OverviewCalibration,
  type TrackObject,
} from "../types";
import { Icon } from "./Icon";
import { Modal } from "./Modal";
import { overviewProblem } from "./OverviewSection";

/** Desde este error (fracción del cuadro, calculado sin el punto) un punto
 *  no cuadra con los demás: seguramente la persona no estaba centrada. */
const POINT_OFF = 0.15;
/** Con cuántos puntos se recomienda calibrar. */
const POINTS_ADVISED = 6;

const pct = (n: number) => `${(n * 100).toFixed(2)}%`;

/** La vista general con las cajas de la cámara fija. */
function OverviewView({
  jpeg,
  objects,
  highlight,
  selected,
  onPick,
  pickLabel,
}: {
  jpeg: string;
  objects: TrackObject[];
  highlight: number | null;
  selected: number | null;
  onPick: ((o: TrackObject) => void) | null;
  pickLabel: string;
}) {
  return (
    <div className="overview-view">
      <img src={jpeg} alt="Vista general de la cámara fija" draggable={false} />
      {objects
        .filter((o) => o.label === "person")
        .map((o) => (
          <button
            key={o.id}
            type="button"
            className={[
              "overview-box",
              o.id === highlight ? "overview-box--followed" : "",
              o.id === selected ? "overview-box--selected" : "",
            ].join(" ")}
            style={{ left: pct(o.x), top: pct(o.y), width: pct(o.w), height: pct(o.h) }}
            onClick={onPick ? () => onPick(o) : undefined}
            disabled={!onPick}
            aria-label={`${pickLabel} #${o.id}`}
            title={`${pickLabel} #${o.id}`}
          />
        ))}
    </div>
  );
}

/**
 * «Cámara fija» en la página de una cámara que se mueve: la vista general
 * (tocar a alguien la apunta hacia esa persona) y la calibración. Solo
 * aparece si se configuró una cámara fija en Cámaras.
 */
export function OverviewPanel({
  camera,
  follow,
  trackerOn,
  lostPreset,
  guide,
  onPointSaved,
}: {
  camera: Camera;
  follow: FollowState | null;
  trackerOn: boolean;
  lostPreset: number | null;
  guide: FollowGuide;
  /** Al guardar un punto: que esta cámara siga a quien tiene centrado. */
  onPointSaved: () => void;
}) {
  const [enabled, setEnabled] = useState<boolean | null>(null);
  const [calibration, setCalibration] = useState<OverviewCalibration | null>(null);
  const [calibrating, setCalibrating] = useState(false);
  const [selected, setSelected] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);
  const feed = useOverviewFeed(OVERVIEW_SLUG);
  const objects = useTracks(OVERVIEW_SLUG);
  // Calibrando, la vista general va sobre el video de esta cámara: así se ve
  // grande y al lado de lo que se está centrando.
  const [stage, setStage] = useState<HTMLElement | null>(null);
  useEffect(() => setStage(document.getElementById("ptz-stage")), []);

  useEffect(() => {
    api
      .getOverview()
      .then((o) => setEnabled(!!o?.enabled))
      .catch(() => setEnabled(false));
  }, []);

  const refresh = useCallback(() => {
    api.overviewCalibration(camera.id).then(setCalibration).catch(console.error);
  }, [camera.id]);
  useEffect(() => {
    if (enabled) refresh();
  }, [enabled, refresh]);

  // Si la persona elegida deja de verse, se suelta la elección.
  useEffect(() => {
    if (selected !== null && !objects.some((o) => o.id === selected)) setSelected(null);
  }, [objects, selected]);

  if (!enabled) return null;

  const ready = calibration?.summary.ready ?? false;
  const run = async (f: () => Promise<OverviewCalibration | void>) => {
    setBusy(true);
    setError(null);
    try {
      const c = await f();
      if (c) setCalibration(c);
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const aim = (o: TrackObject) => {
    if (!trackerOn) {
      setError("Enciende el detector de esta cámara: al llegar, sigue a quien quede al centro.");
      return;
    }
    run(() => api.aimAtOverview(camera.id, o.id, lostPreset, guide));
  };

  const savePoint = () => {
    if (selected === null) return;
    run(async () => {
      const c = await api.addOverviewPoint(camera.id, selected);
      setSelected(null);
      // José, 2026-12-13: al guardar el punto, la cámara no seguía a la
      // persona. Ahora la sigue: queda encuadrada y, al moverse al lugar
      // del siguiente punto, la cámara la lleva centrada.
      onPointSaved();
      return c;
    });
  };

  const linked = follow && follow.state !== "idle" ? (follow.overview_id ?? null) : null;
  const points = calibration?.points ?? [];
  const errors = calibration?.summary.errors ?? [];

  return (
    <section className={`panel overview-panel${calibrating ? " overview-panel--calibrating" : ""}`} aria-label="Cámara fija">
      <div className="panel__head">
        <h3>Cámara fija</h3>
        <button
          className={`btn btn--small${calibrating ? " btn--primary" : ""}`}
          onClick={() => {
            setCalibrating((v) => !v);
            setSelected(null);
            setError(null);
          }}
          aria-pressed={calibrating}
        >
          {calibrating ? "Terminar" : ready ? "Calibración" : "Calibrar"}
        </button>
      </div>

      {feed.jpeg && calibrating && stage ? (
        createPortal(
          <div className="overview-pip">
            <div className="overview-pip__label">Cámara fija · toca a la persona que centraste</div>
            <OverviewView
              jpeg={feed.jpeg}
              objects={objects}
              highlight={null}
              selected={selected}
              pickLabel="Elegir a"
              onPick={busy ? null : (o) => setSelected(o.id)}
            />
            <div className="overview-pip__foot">
              <span className="hint">
                {points.length === 0
                  ? "Ningún punto todavía"
                  : `${points.length} ${points.length === 1 ? "punto" : "puntos"}${ready ? " · lista" : ""}`}
              </span>
              <button className="btn btn--primary btn--small" onClick={savePoint} disabled={busy || selected === null}>
                <Icon name="plus" size={14} /> {selected === null ? "Toca a la persona" : "Guardar punto"}
              </button>
            </div>
          </div>,
          stage,
        )
      ) : feed.jpeg ? (
        <OverviewView
          jpeg={feed.jpeg}
          objects={objects}
          highlight={linked}
          selected={selected}
          pickLabel="Apuntar a"
          onPick={busy || !camera.ptz_enabled || !ready ? null : aim}
        />
      ) : (
        <p className={feed.error ? "notice notice--warn" : "panel__lead"} role="status">
          {feed.error ? overviewProblem(feed.error) : "Esperando el video de la cámara fija…"}
        </p>
      )}

      {calibrating ? (
        <div className="overview-calibrate">
          <ol className="overview-steps">
            <li>Pide a alguien que se pare en un lugar del escenario.</li>
            <li>Con el joystick o las flechas, déjala al centro del video de esta cámara.</li>
            <li>Tócala en la cámara fija (sobre el video) y «Guardar punto».</li>
          </ol>
          <p className="hint">
            {trackerOn
              ? "Al guardar el punto, esta cámara sigue a esa persona: si camina al siguiente lugar, la lleva centrada. Antes de guardar el siguiente, espera a que la cámara se quede quieta."
              : "Enciende el detector de esta cámara para que, al guardar el punto, siga a esa persona."}
          </p>
          <p className="hint">
            Repite en {POINTS_ADVISED} o más lugares repartidos: adelante y atrás, a los dos lados y al centro.
            El zoom no importa.
          </p>
          {!stage && (
            <button className="btn btn--primary btn--block" onClick={savePoint} disabled={busy || selected === null}>
              <Icon name="plus" /> {selected === null ? "Toca a la persona" : "Guardar punto"}
            </button>
          )}

          {calibration && (
            <p className={calibration.summary.ready ? "status-line status-line--ok" : "hint"} role="status">
              {calibration.summary.ready
                ? `Lista, con ${points.length} puntos.${points.length < POINTS_ADVISED ? " Con más puntos apunta mejor." : ""}`
                : (calibration.summary.problem ?? "Faltan puntos.")}
            </p>
          )}

          {points.length > 0 && (
            <ul className="overview-points">
              {points.map((p, i) => {
                const off = errors[i] ?? null;
                return (
                  <li key={p.id} className={off !== null && off > POINT_OFF ? "overview-points__off" : ""}>
                    <span>
                      Punto {i + 1}
                      {off !== null && (
                        <span className="hint">
                          {off > POINT_OFF ? " · no cuadra con los demás" : ` · ±${Math.round(off * 100)}% del cuadro`}
                        </span>
                      )}
                    </span>
                    <button
                      className="btn btn--ghost btn--icon btn--small btn--danger-hover"
                      title="Borrar este punto"
                      aria-label={`Borrar el punto ${i + 1}`}
                      onClick={() => run(() => api.deleteOverviewPoint(camera.id, p.id))}
                      disabled={busy}
                    >
                      <Icon name="trash" size={14} />
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
          {points.some((_, i) => (errors[i] ?? 0) > POINT_OFF) && (
            <p className="hint">
              Un punto que no cuadra suele ser porque la persona no estaba al centro: bórralo y tómalo otra vez.
            </p>
          )}
          {points.length > 0 && (
            <button className="btn btn--ghost btn--small" onClick={() => setConfirmClear(true)} disabled={busy}>
              Borrar toda la calibración
            </button>
          )}
        </div>
      ) : ready ? (
        <p className="hint">
          Toca a una persona en la vista general: la cámara va hacia ella y la sigue. Si la pierde de vista y la
          cámara fija la ve, va adonde está.
        </p>
      ) : (
        <p className="hint">
          Calibra esta cámara para que la cámara fija le diga dónde está cada persona. Sin calibrar, sigue como
          siempre.
        </p>
      )}

      {error && <p className="notice notice--error">{error}</p>}

      {confirmClear && (
        <Modal
          title="¿Borrar toda la calibración?"
          onClose={() => setConfirmClear(false)}
          actions={
            <>
              <button className="btn" onClick={() => setConfirmClear(false)}>
                Cancelar
              </button>
              <button
                className="btn btn--danger"
                onClick={() => {
                  setConfirmClear(false);
                  run(() => api.clearOverviewPoints(camera.id));
                }}
              >
                Borrar
              </button>
            </>
          }
        >
          <p>Esta cámara deja de usar la cámara fija hasta que se calibre de nuevo. Las demás no cambian.</p>
        </Modal>
      )}
    </section>
  );
}
