import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { Camera, DiscoveredCamera } from "../types";

interface Props {
  existing: Camera[];
  onClose: () => void;
  onImported: () => void;
}

interface Row {
  cam: DiscoveredCamera;
  selected: boolean;
  slug: string;
  alreadyImported: boolean;
}

const slugify = (s: string) =>
  s
    .toLowerCase()
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "")
    .replace(/[^a-z0-9]+/g, "_")
    .replace(/^_|_$/g, "")
    .slice(0, 32);

const defaultSlug = (cam: DiscoveredCamera) => {
  const base = cam.hardware ?? cam.name ?? "cam";
  const lastOctet = cam.ip.split(".").pop() ?? "x";
  return slugify(`${base}_${lastOctet}`);
};

export function DiscoveryModal({ existing, onClose, onImported }: Props) {
  const [phase, setPhase] = useState<"scanning" | "results" | "importing">("scanning");
  const [error, setError] = useState<string | null>(null);
  const [rows, setRows] = useState<Row[]>([]);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const cams = await api.discoverCameras();
        if (cancelled) return;
        const existingIps = new Set(existing.map((c) => c.ip_address));
        setRows(
          cams.map((cam) => ({
            cam,
            slug: defaultSlug(cam),
            alreadyImported: existingIps.has(cam.ip),
            selected: !existingIps.has(cam.ip),
          })),
        );
        setPhase("results");
      } catch (e) {
        if (!cancelled) {
          setError(String(e));
          setPhase("results");
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [existing]);

  const toggle = (i: number) =>
    setRows((rs) =>
      rs.map((r, idx) => (idx === i ? { ...r, selected: !r.selected } : r)),
    );

  const updateSlug = (i: number, slug: string) =>
    setRows((rs) => rs.map((r, idx) => (idx === i ? { ...r, slug } : r)));

  const importSelected = async () => {
    const selected = rows.filter((r) => r.selected && !r.alreadyImported);
    if (selected.length === 0) return;
    setPhase("importing");

    for (const row of selected) {
      const { cam, slug } = row;
      const camera: Camera = {
        id: "",
        slug,
        name: cam.name ?? cam.hardware ?? `Cámara ${cam.ip}`,
        location: cam.location ?? "",
        ip_address: cam.ip,
        rtsp_port: 554,
        visca_port: 1259,
        rtsp_path: "/1",
        // PTZOptics default. Editable después.
        rtsp_user: "admin",
        rtsp_password: "admin",
        ptz_enabled: true,
        tracking_enabled: false,
        active: true,
        created_at: new Date().toISOString(),
      };
      try {
        await api.createCamera(camera);
      } catch (e) {
        console.error(`No pude importar ${cam.ip}:`, e);
      }
    }

    await api.reloadStreams();
    onImported();
    onClose();
  };

  const selectedCount = rows.filter((r) => r.selected && !r.alreadyImported).length;

  return (
    <div className="modal-bg" onClick={onClose}>
      <div className="modal modal--wide" onClick={(e) => e.stopPropagation()}>
        <h3>Buscar cámaras en la red</h3>

        {phase === "scanning" && (
          <div className="discovery__status">
            <div className="spinner" />
            <span>Enviando probe ONVIF en multicast (~4s)…</span>
          </div>
        )}

        {phase === "importing" && (
          <div className="discovery__status">
            <div className="spinner" />
            <span>Importando {selectedCount} cámara(s)…</span>
          </div>
        )}

        {phase === "results" && error && (
          <div className="discovery__error">
            <strong>Falló el descubrimiento:</strong> {error}
            <p className="hint">
              Verifica que tu máquina y las cámaras estén en la misma subred y que
              tu firewall permita UDP multicast (239.255.255.250:3702).
            </p>
          </div>
        )}

        {phase === "results" && !error && rows.length === 0 && (
          <div className="discovery__empty">
            <p>No respondió ninguna cámara ONVIF.</p>
            <ul className="hint">
              <li>¿Las cámaras están en la misma subred /24 que esta máquina?</li>
              <li>¿ONVIF está habilitado en la web de la cámara?</li>
              <li>¿El firewall permite UDP saliente al 239.255.255.250:3702?</li>
            </ul>
          </div>
        )}

        {phase === "results" && rows.length > 0 && (
          <table className="table table--compact">
            <thead>
              <tr>
                <th></th>
                <th>IP</th>
                <th>Modelo</th>
                <th>Slug a crear</th>
                <th>Estado</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((row, i) => (
                <tr key={row.cam.ip} className={row.alreadyImported ? "muted" : ""}>
                  <td>
                    <input
                      type="checkbox"
                      checked={row.selected}
                      disabled={row.alreadyImported}
                      onChange={() => toggle(i)}
                    />
                  </td>
                  <td>
                    <code>{row.cam.ip}</code>
                  </td>
                  <td>{row.cam.hardware ?? row.cam.name ?? "ONVIF device"}</td>
                  <td>
                    <input
                      className="input--inline"
                      value={row.slug}
                      disabled={row.alreadyImported || !row.selected}
                      onChange={(e) => updateSlug(i, slugify(e.target.value))}
                    />
                  </td>
                  <td>
                    {row.alreadyImported ? (
                      <span className="badge badge--muted">Ya existe</span>
                    ) : (
                      <span className="badge">Listo</span>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}

        {phase === "results" && rows.length > 0 && (
          <p className="hint">
            Las cámaras se importan con credenciales <code>admin/admin</code>{" "}
            (default PTZOptics) y stream <code>/1</code>. Edita cada una después
            si tu deploy usa otras.
          </p>
        )}

        <div className="modal__actions">
          <button className="btn" onClick={onClose} disabled={phase === "importing"}>
            Cancelar
          </button>
          <button
            className="btn btn--primary"
            onClick={importSelected}
            disabled={phase !== "results" || selectedCount === 0}
          >
            Importar {selectedCount > 0 ? `(${selectedCount})` : ""}
          </button>
        </div>
      </div>
    </div>
  );
}
