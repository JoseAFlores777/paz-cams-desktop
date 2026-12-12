import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { StartupNotice as Notice } from "../types";
import { Modal } from "./Modal";

/** Al abrir, una vez: si se acaba de actualizar (o no se pudo), o si se
 *  volvió a un punto de restauración. */
export function StartupNotice() {
  const [notice, setNotice] = useState<Notice | null>(null);
  useEffect(() => {
    api.startupNotice().then(setNotice).catch(() => setNotice(null));
  }, []);
  if (!notice) return null;
  const close = () => setNotice(null);
  const { update, restored } = notice;
  return (
    <Modal
      title={
        restored
          ? "Se volvió al punto de restauración"
          : update?.ok
            ? `Se actualizó a la versión ${update.to}`
            : "La actualización no se completó"
      }
      onClose={close}
      actions={
        <button className="btn btn--primary" onClick={close}>
          Entendido
        </button>
      }
    >
      {restored && <p>Las cámaras, posiciones e historial están como en ese punto.</p>}
      {!restored && update?.ok && <p>Tus cámaras, posiciones y ajustes siguen aquí.</p>}
      {!restored && update && !update.ok && (
        <p>
          Sigues en la versión {update.from}, con tus datos como estaban. Puedes volver a intentarlo en
          Cámaras → Actualizaciones.
        </p>
      )}
    </Modal>
  );
}
