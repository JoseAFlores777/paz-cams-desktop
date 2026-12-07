import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { slugify, uniqueSlug } from "../lib/labels";
import type { Camera, DiscoveredCamera } from "../types";
import { Modal } from "./Modal";

interface Props {
  existing: Camera[];
  onClose: () => void;
  onImported: () => void;
}

interface Row {
  cam: DiscoveredCamera;
  selected: boolean;
  alreadyAdded: boolean;
}

/** Cómo se llama la cámara al agregarla (se puede cambiar después). */
const nameFor = (cam: DiscoveredCamera) =>
  cam.name?.trim() || cam.hardware?.trim() || `Cámara ${cam.ip.split(".").pop() ?? cam.ip}`;

const plural = (n: number) => (n === 1 ? "1 cámara" : `${n} cámaras`);

export function DiscoveryModal({ existing, onClose, onImported }: Props) {
  const [phase, setPhase] = useState<"scanning" | "results" | "importing">("scanning");
  const [error, setError] = useState<string | null>(null);
  const [failed, setFailed] = useState<string[]>([]);
  const [rows, setRows] = useState<Row[]>([]);
  const [scan, setScan] = useState(0);
  // Las cámaras ya agregadas se leen al buscar, no cada vez que cambian:
  // agregar recarga la lista de afuera y no debe volver a buscar.
  const existingRef = useRef(existing);
  existingRef.current = existing;

  useEffect(() => {
    let cancelled = false;
    setPhase("scanning");
    setError(null);
    setFailed([]);
    (async () => {
      try {
        const cams = await api.discoverCameras();
        if (cancelled) return;
        const existingIps = new Set(existingRef.current.map((c) => c.ip_address));
        setRows(
          cams.map((cam) => ({
            cam,
            alreadyAdded: existingIps.has(cam.ip),
            selected: !existingIps.has(cam.ip),
          })),
        );
      } catch (e) {
        if (!cancelled) setError(String(e));
      }
      if (!cancelled) setPhase("results");
    })();
    return () => {
      cancelled = true;
    };
  }, [scan]);

  const toggle = (i: number) =>
    setRows((rs) => rs.map((r, idx) => (idx === i ? { ...r, selected: !r.selected } : r)));

  const toAdd = rows.filter((r) => r.selected && !r.alreadyAdded);

  const importSelected = async () => {
    if (toAdd.length === 0) return;
    setPhase("importing");
    const taken = existingRef.current.map((c) => c.slug);
    const notAdded: string[] = [];
    for (const { cam } of toAdd) {
      const name = nameFor(cam);
      const base = slugify(name) || "camara";
      let slug = uniqueSlug(base, taken);
      let ok = false;
      // Una cámara borrada conserva su identificador: si choca, el siguiente.
      for (let attempt = 0; attempt < 20 && !ok; attempt++) {
        try {
          await api.createCamera({
            id: "",
            slug,
            name,
            location: cam.location ?? "",
            ip_address: cam.ip,
            rtsp_port: 554,
            visca_port: 1259,
            rtsp_path: "/1",
            // Los de fábrica de PTZOptics. Se cambian editando la cámara.
            rtsp_user: "admin",
            rtsp_password: "admin",
            ptz_enabled: true,
            tracking_enabled: false,
            active: true,
            created_at: new Date().toISOString(),
          });
          ok = true;
        } catch (e) {
          console.error(`No se pudo agregar ${cam.ip}:`, e);
          if (!/UNIQUE/i.test(String(e))) break;
        }
        taken.push(slug);
        slug = uniqueSlug(base, taken);
      }
      if (!ok) notAdded.push(cam.ip);
    }

    await api.reloadStreams().catch(console.error);
    onImported();
    if (notAdded.length === 0) {
      onClose();
    } else {
      // Se quedan marcadas solo las que fallaron, para volver a intentar.
      const failedIps = new Set(notAdded);
      setRows((rs) =>
        rs.map((r) =>
          failedIps.has(r.cam.ip) ? r : { ...r, alreadyAdded: r.alreadyAdded || r.selected, selected: false },
        ),
      );
      setFailed(notAdded);
      setPhase("results");
    }
  };

  const retry = useCallback(() => setScan((n) => n + 1), []);
  const busy = phase !== "results";

  return (
    <Modal
      wide
      title="Buscar cámaras en la red"
      onClose={() => !busy && onClose()}
      actions={
        <>
          {phase === "results" && (
            <button className="btn btn--ghost" style={{ marginRight: "auto" }} onClick={retry}>
              Buscar de nuevo
            </button>
          )}
          <button className="btn" onClick={onClose} disabled={phase === "importing"}>
            {rows.length > 0 ? "Cancelar" : "Cerrar"}
          </button>
          {rows.length > 0 && (
            <button className="btn btn--primary" onClick={importSelected} disabled={busy || toAdd.length === 0}>
              {toAdd.length > 0 ? `Agregar ${plural(toAdd.length)}` : "Agregar"}
            </button>
          )}
        </>
      }
    >
      {phase === "scanning" && (
        <div className="discovery__status" role="status">
          <div className="spinner" />
          <span>Buscando cámaras… (unos 4 segundos)</span>
        </div>
      )}

      {phase === "importing" && (
        <div className="discovery__status" role="status">
          <div className="spinner" />
          <span>Agregando {plural(toAdd.length)}…</span>
        </div>
      )}

      {phase === "results" && error && (
        <div className="discovery__empty">
          <p className="notice notice--error">No se pudo buscar en la red.</p>
          <ul>
            <li>Revisa que este equipo esté conectado a la misma red que las cámaras.</li>
            <li>En Windows: permite la app en el firewall para redes privadas.</li>
          </ul>
          <details>
            <summary className="hint">Ver detalle</summary>
            <p className="hint">{error}</p>
          </details>
        </div>
      )}

      {phase === "results" && !error && rows.length === 0 && (
        <div className="discovery__empty">
          <p>No se encontró ninguna cámara.</p>
          <ul>
            <li>¿Están encendidas y conectadas a la misma red que este equipo?</li>
            <li>En Windows: ¿la app tiene permiso en el firewall para redes privadas?</li>
            <li>Si no aparece, agrégala a mano con su dirección IP.</li>
          </ul>
        </div>
      )}

      {phase === "results" && rows.length > 0 && (
        <>
          <table className="table table--compact">
            <thead>
              <tr>
                <th>
                  <span className="sr-only">Agregar</span>
                </th>
                <th>Nombre</th>
                <th>Dirección IP</th>
                <th>Estado</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((row, i) => (
                <tr key={row.cam.ip} className={row.alreadyAdded ? "muted" : ""}>
                  <td>
                    <input
                      type="checkbox"
                      checked={row.selected && !row.alreadyAdded}
                      disabled={row.alreadyAdded}
                      onChange={() => toggle(i)}
                      aria-label={`Agregar ${nameFor(row.cam)}`}
                    />
                  </td>
                  <td>{row.cam.name?.trim() || row.cam.hardware?.trim() || "Cámara sin nombre"}</td>
                  <td>{row.cam.ip}</td>
                  <td>
                    {row.alreadyAdded ? (
                      <span className="badge badge--muted">Ya agregada</span>
                    ) : (
                      <span className="badge">Nueva</span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {failed.length > 0 && (
            <p className="form-error">
              No se pudieron agregar: {failed.join(", ")}. Vuelve a intentar o agrégalas a mano.
            </p>
          )}
          <p className="hint">
            Se agregan con el usuario y la contraseña de fábrica. Si los cambiaste, edita la cámara
            después.
          </p>
        </>
      )}
    </Modal>
  );
}
