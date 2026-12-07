import { useEffect, useState } from "react";
import { useNavigate } from "react-router-dom";
import { api } from "../lib/api";
import type { Camera } from "../types";
import { CameraTile } from "../components/CameraTile";

export function LivePage() {
  const navigate = useNavigate();
  const [cameras, setCameras] = useState<Camera[]>([]);
  const [layout, setLayout] = useState<1 | 4 | 9>(4);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    api
      .listCameras()
      .then((cams) => setCameras(cams))
      .finally(() => setLoading(false));
  }, []);

  const visible = cameras.slice(0, layout);
  const cols =
    layout === 1 ? "1fr" : layout === 4 ? "repeat(2,1fr)" : "repeat(3,1fr)";

  if (loading) return <div className="page__empty">Cargando...</div>;

  if (cameras.length === 0) {
    return (
      <div className="page__empty">
        <span style={{ fontSize: 48 }}>📹</span>
        <p>No hay cámaras configuradas todavía.</p>
        <button className="btn btn--primary" onClick={() => navigate("/settings")}>
          Ir a configuración
        </button>
      </div>
    );
  }

  return (
    <div className="page">
      <div className="page__header">
        <h2>En vivo</h2>
        <div className="layout-switch">
          {[1, 4, 9].map((n) => (
            <button
              key={n}
              className={`btn ${layout === n ? "btn--primary" : ""}`}
              onClick={() => setLayout(n as 1 | 4 | 9)}
            >
              {n}
            </button>
          ))}
        </div>
      </div>
      <div className="grid" style={{ gridTemplateColumns: cols }}>
        {visible.map((cam) => (
          <CameraTile key={cam.id} camera={cam} />
        ))}
      </div>
    </div>
  );
}
