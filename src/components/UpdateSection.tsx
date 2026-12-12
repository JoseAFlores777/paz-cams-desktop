import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { useLocation } from "react-router-dom";
import { api } from "../lib/api";
import { collectSettings } from "../lib/settings";
import type { RestorePoint, UpdateInfo, UpdateProgress } from "../types";
import { Icon } from "./Icon";
import { Modal } from "./Modal";

const KIND: Record<RestorePoint["kind"], string> = {
  update: "antes de actualizar",
  migration: "antes de cambiar la base",
  restore: "antes de restaurar",
  other: "copia",
};

const mb = (bytes: number) => `${(bytes / 1_048_576).toFixed(0)} MB`;

/** «Actualizaciones», en Cámaras: buscar la versión nueva, instalarla y, si
 *  algo sale mal, volver a un punto de restauración. */
export function UpdateSection() {
  const [info, setInfo] = useState<UpdateInfo | null>(null);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [progress, setProgress] = useState<UpdateProgress | null>(null);
  const [points, setPoints] = useState<RestorePoint[]>([]);
  const [restoring, setRestoring] = useState<RestorePoint | null>(null);
  const { hash } = useLocation();

  // Desde el aviso «Versión X» de la barra lateral: a la vista.
  useEffect(() => {
    if (hash === "#actualizaciones") document.getElementById("actualizaciones")?.scrollIntoView();
  }, [hash, info]);

  const check = async () => {
    setChecking(true);
    setError(null);
    try {
      setInfo(await api.checkUpdate());
    } catch (e) {
      setError(String(e));
    } finally {
      setChecking(false);
    }
  };

  useEffect(() => {
    check();
    api.listRestorePoints().then(setPoints).catch(() => setPoints([]));
    const off = listen<UpdateProgress>("update-progress", (e) => setProgress(e.payload));
    return () => {
      off.then((f) => f());
    };
  }, []);

  const install = async () => {
    setConfirm(false);
    setInstalling(true);
    setProgress(null);
    setError(null);
    try {
      // En Windows no vuelve: la app se cierra para instalar.
      await api.installUpdate(collectSettings());
    } catch (e) {
      setError(`No se pudo actualizar. Nada cambió. ${String(e)}`);
      setInstalling(false);
    }
  };

  const restore = async (p: RestorePoint) => {
    setRestoring(null);
    try {
      await api.restorePoint(p.name);
    } catch (e) {
      setError(String(e));
    }
  };

  const pct = progress?.total ? Math.min(100, Math.round((progress.downloaded / progress.total) * 100)) : null;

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
      {installing && (
        <div className="update__progress" role="status">
          <progress max={100} value={pct ?? undefined} />
          <span className="hint">
            {progress
              ? `Bajando… ${mb(progress.downloaded)}${progress.total ? ` de ${mb(progress.total)}` : ""}`
              : "Guardando un punto de restauración…"}
            {pct === 100 && " Instalando: la app se va a cerrar y volver a abrir."}
          </span>
        </div>
      )}
      {error && (
        <p className="form-error" role="status">
          {error}
        </p>
      )}
      <div className="settings-section__actions">
        {info?.can_install && (
          <button className="btn btn--primary" onClick={() => setConfirm(true)} disabled={installing}>
            <Icon name="update" /> Descargar e instalar {info.latest}
          </button>
        )}
        <button className="btn" onClick={check} disabled={checking || installing}>
          <Icon name="search" /> {checking ? "Buscando…" : "Buscar actualizaciones"}
        </button>
      </div>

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
                <button className="btn btn--ghost" onClick={() => setRestoring(p)} disabled={installing}>
                  Volver a esta
                </button>
              </li>
            ))}
          </ul>
        </details>
      )}

      {confirm && info && (
        <Modal
          title={`¿Actualizar a la versión ${info.latest}?`}
          onClose={() => setConfirm(false)}
          actions={
            <>
              <button className="btn" onClick={() => setConfirm(false)}>
                Cancelar
              </button>
              <button className="btn btn--primary" onClick={install}>
                Actualizar
              </button>
            </>
          }
        >
          <p>
            Antes se guarda un punto de restauración. Después de bajarla, el video y el seguimiento se
            detienen y la app se cierra, se instala y se vuelve a abrir sola (un par de minutos).
          </p>
          <p className="hint">No actualices con las cámaras al aire.</p>
        </Modal>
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
