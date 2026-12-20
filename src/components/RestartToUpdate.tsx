import { useState } from "react";
import { api } from "../lib/api";
import { collectSettings } from "../lib/settings";
import { Icon } from "./Icon";
import { Modal } from "./Modal";

/** «Reiniciar y actualizar»: la versión ya está bajada; instala cuando el
 *  operador quiere. Pregunta una vez, porque cierra la app un momento. */
export function RestartToUpdate({ version, className }: { version: string; className?: string }) {
  const [asking, setAsking] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const apply = async () => {
    setBusy(true);
    setError(null);
    try {
      // En Windows no vuelve: la app se cierra para instalar.
      await api.applyUpdate(collectSettings());
    } catch (e) {
      setError(`No se pudo actualizar. Nada cambió. ${String(e)}`);
      setBusy(false);
    }
  };

  return (
    <>
      <button
        className={className ?? "btn btn--primary"}
        onClick={() => setAsking(true)}
        title={`La versión ${version} ya está bajada: reinicia la app para usarla`}
      >
        <Icon name="update" size={16} />
        <span className="nav-label">Reiniciar y actualizar</span>
      </button>
      {asking && (
        <Modal
          title={`¿Reiniciar con la versión ${version}?`}
          onClose={() => !busy && setAsking(false)}
          actions={
            <>
              <button className="btn" onClick={() => setAsking(false)} disabled={busy}>
                Ahora no
              </button>
              <button className="btn btn--primary" onClick={apply} disabled={busy}>
                {busy ? "Actualizando…" : "Reiniciar y actualizar"}
              </button>
            </>
          }
        >
          <p>
            Ya está bajada. Se guarda un punto de restauración, el video y el seguimiento se detienen, la app se
            cierra, se instala y se vuelve a abrir sola (menos de un minuto).
          </p>
          <p className="hint">No lo hagas con las cámaras al aire: puedes seguir trabajando y reiniciar después.</p>
          {error && <p className="form-error">{error}</p>}
        </Modal>
      )}
    </>
  );
}
