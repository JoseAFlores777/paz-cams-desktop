import { useEffect, useState } from "react";
import { useLocation } from "react-router-dom";
import { api } from "../lib/api";
import { percentOf, useUpdateStatus } from "../lib/updates";
import type { RestorePoint } from "../types";
import { RestartToUpdate } from "./RestartToUpdate";
import { Icon } from "./Icon";
import { Modal } from "./Modal";

const KIND: Record<RestorePoint["kind"], string> = {
  update: "antes de actualizar",
  migration: "antes de cambiar la base",
  restore: "antes de restaurar",
  other: "copia",
};

const mb = (bytes: number) => `${(bytes / 1_048_576).toFixed(0)} MB`;

/** «Actualizaciones», en Cámaras: buscar la versión nueva, bajarla en
 *  segundo plano, reiniciar con ella cuando se quiera y, si algo sale mal,
 *  volver a un punto de restauración. En qué va la actualización lo lleva
 *  Rust (`useUpdateStatus`): al salir de esta pantalla y volver, la barra
 *  sigue donde iba. */
export function UpdateSection() {
  const status = useUpdateStatus();
  const [error, setError] = useState<string | null>(null);
  const [points, setPoints] = useState<RestorePoint[]>([]);
  const [restoring, setRestoring] = useState<RestorePoint | null>(null);
  const [resetAsk, setResetAsk] = useState(false);
  const [clearCache, setClearCache] = useState(true);
  const [resetting, setResetting] = useState(false);
  const [resetNote, setResetNote] = useState<string | null>(null);

  const reset = async () => {
    setResetting(true);
    setResetNote(null);
    try {
      const r = await api.resetDetectors(clearCache);
      const parts = [
        r.detectors ? `se apagaron ${r.detectors} detector${r.detectors === 1 ? "" : "es"}` : "no había detectores encendidos",
        r.strays ? `se cerraron ${r.strays} proceso${r.strays === 1 ? "" : "s"} que habían quedado sueltos` : "no había procesos sueltos",
        clearCache && (r.cache_cleared ? "se borró la caché" : "no se pudo borrar la caché"),
      ].filter(Boolean);
      setResetNote(`Listo: ${parts.join(", ")}. El video se volvió a abrir; enciende el detector en cada cámara.`);
      setResetAsk(false);
    } catch (e) {
      setResetNote(`No se pudo completar: ${String(e)}`);
    } finally {
      setResetting(false);
    }
  };
  const { hash } = useLocation();
  const info = status?.info ?? null;
  const phase = status?.phase ?? "idle";
  const busy = phase === "downloading" || phase === "ready" || phase === "installing";

  // Desde el aviso de la barra lateral: a la vista.
  useEffect(() => {
    if (hash === "#actualizaciones") document.getElementById("actualizaciones")?.scrollIntoView();
  }, [hash, info]);

  const check = async () => {
    setError(null);
    try {
      await api.checkUpdate();
    } catch (e) {
      setError(String(e));
    }
  };

  useEffect(() => {
    api.listRestorePoints().then(setPoints).catch(() => setPoints([]));
  }, []);
  // Lo que ya se sabe se muestra enseguida; si nunca se buscó, se busca.
  const known = info !== null;
  useEffect(() => {
    if (!known) check();
  }, [known]);

  const restore = async (p: RestorePoint) => {
    setRestoring(null);
    try {
      await api.restorePoint(p.name);
    } catch (e) {
      setError(String(e));
    }
  };

  const pct = percentOf(status);
  const shown = error ?? (phase === "error" ? status?.error : null);

  return (
    <section className="settings-section" id="actualizaciones">
      <h3>Actualizaciones</h3>
      {info && !info.available && <p className="hint">Esta es la última versión ({info.current}).</p>}
      {info?.available && (
        <div className="update">
          <p>
            <strong>Hay una versión nueva: {info.latest}</strong>{" "}
            <span className="hint">(tienes la {info.current})</span>
          </p>
          {info.notes && <pre className="update__notes">{info.notes}</pre>}
          {info.why_not && <p className="hint">{info.why_not}</p>}
        </div>
      )}
      {phase === "downloading" && status && (
        <div className="update__progress" role="status">
          <progress max={100} value={pct ?? undefined} />
          <span className="hint">
            Bajando en segundo plano… {mb(status.downloaded)}
            {status.total ? ` de ${mb(status.total)}` : ""}. Puedes seguir usando la app: cuando termine, te
            avisa para reiniciar.
          </span>
        </div>
      )}
      {phase === "ready" && status?.ready && (
        <p className="hint" role="status">
          La versión {status.ready} ya está bajada. Reinicia cuando no estés al aire: tarda menos de un minuto.
        </p>
      )}
      {phase === "installing" && (
        <p className="hint" role="status">
          Instalando: la app se va a cerrar y volver a abrir.
        </p>
      )}
      {shown && (
        <p className="form-error" role="status">
          {shown}
        </p>
      )}
      <div className="settings-section__actions">
        {phase === "ready" && status?.ready ? (
          <RestartToUpdate version={status.ready} />
        ) : (
          info?.can_install &&
          !busy && (
            <button className="btn btn--primary" onClick={() => api.downloadUpdate().catch((e) => setError(String(e)))}>
              <Icon name="update" /> Bajar {info.latest} en segundo plano
            </button>
          )
        )}
        <button className="btn" onClick={check} disabled={phase === "checking" || phase === "installing"}>
          <Icon name="search" /> {phase === "checking" ? "Buscando…" : "Buscar actualizaciones"}
        </button>
      </div>

      <div className="update__maintenance">
        <h4>Mantenimiento</h4>
        <p className="hint">
          Si el seguimiento se porta raro (la caja cambia de número sola, tocar a alguien no lo toma) o el video no
          vuelve: apaga los detectores, cierra los que hayan quedado sueltos y vuelve a abrir el video. No toca
          cámaras, posiciones ni ajustes.
        </p>
        <div className="settings-section__actions">
          <button className="btn" onClick={() => setResetAsk(true)} disabled={resetting}>
            <Icon name="update" /> Reiniciar detectores y video
          </button>
        </div>
        {resetNote && (
          <p className="hint" role="status">
            {resetNote}
          </p>
        )}
      </div>

      {resetAsk && (
        <Modal
          title="¿Reiniciar detectores y video?"
          onClose={() => !resetting && setResetAsk(false)}
          actions={
            <>
              <button className="btn" onClick={() => setResetAsk(false)} disabled={resetting}>
                Cancelar
              </button>
              <button className="btn btn--primary" onClick={reset} disabled={resetting}>
                {resetting ? "Reiniciando…" : "Reiniciar"}
              </button>
            </>
          }
        >
          <p>
            Se deja de seguir, se apagan los detectores y el video de la app se corta unos segundos. La
            transmisión sale de las cámaras: no se corta. Después enciende el detector en cada cámara.
          </p>
          <label className="check">
            <input type="checkbox" checked={clearCache} onChange={(e) => setClearCache(e.target.checked)} />
            Limpiar también la caché del detector (el próximo arranque tarda unos segundos más)
          </label>
        </Modal>
      )}

      {points.length > 0 && (
        <details className="update__points">
          <summary>Puntos de restauración ({points.length})</summary>
          <p className="hint">
            Antes de cada actualización se guarda una copia de las cámaras, posiciones e historial. Si algo
            salió mal, la app puede volver a una (la de ahora también se guarda).
          </p>
          <ul>
            {points.map((p) => (
              <li key={p.name}>
                <span>
                  {p.created} · {KIND[p.kind]}
                </span>
                <button className="btn btn--ghost" onClick={() => setRestoring(p)} disabled={busy}>
                  Volver a esta
                </button>
              </li>
            ))}
          </ul>
        </details>
      )}

      {restoring && (
        <Modal
          title="¿Volver a este punto de restauración?"
          onClose={() => setRestoring(null)}
          actions={
            <>
              <button className="btn" onClick={() => setRestoring(null)}>
                Cancelar
              </button>
              <button className="btn btn--danger" onClick={() => restore(restoring)}>
                Volver y reiniciar
              </button>
            </>
          }
        >
          <p>
            Las cámaras, posiciones e historial vuelven a como estaban el {restoring.created}. Lo de ahora se
            guarda como otro punto. La app se reinicia.
          </p>
        </Modal>
      )}
    </section>
  );
}
