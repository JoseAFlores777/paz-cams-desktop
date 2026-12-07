import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { Camera, DetectionEvent, TrackerMessage } from "../types";
import { useTrackerEvents } from "../hooks/useTrackerEvents";

const labelEs: Record<string, string> = {
  person: "Persona",
  car: "Auto",
  motorcycle: "Moto",
  bicycle: "Bicicleta",
  dog: "Perro",
  cat: "Gato",
  backpack: "Mochila",
  handbag: "Bolso",
};

export function EventsPage() {
  const [events, setEvents] = useState<DetectionEvent[]>([]);
  const [cameras, setCameras] = useState<Camera[]>([]);
  const [filterCam, setFilterCam] = useState("");
  const [filterLabel, setFilterLabel] = useState("");

  const reload = () => {
    api
      .listEvents(filterCam || undefined, filterLabel || undefined, 200)
      .then(setEvents);
  };

  useEffect(() => {
    api.listCameras().then(setCameras);
  }, []);

  useEffect(() => {
    reload();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [filterCam, filterLabel]);

  // Auto-prepend new detections via tracker events
  useTrackerEvents((msg: TrackerMessage) => {
    if (msg.type !== "detection") return;
    // We don't have the persisted event yet; reload soon to pick it up
    setTimeout(reload, 500);
  });

  return (
    <div className="page">
      <div className="page__header">
        <h2>Eventos</h2>
        <span className="muted small">{events.length} resultados</span>
      </div>

      <div className="filters">
        <select value={filterCam} onChange={(e) => setFilterCam(e.target.value)}>
          <option value="">Todas las cámaras</option>
          {cameras.map((c) => (
            <option key={c.id} value={c.slug}>
              {c.name}
            </option>
          ))}
        </select>
        <select value={filterLabel} onChange={(e) => setFilterLabel(e.target.value)}>
          <option value="">Todos los objetos</option>
          {Object.entries(labelEs).map(([k, v]) => (
            <option key={k} value={k}>
              {v}
            </option>
          ))}
        </select>
        <button className="btn" onClick={reload}>
          ↻ Recargar
        </button>
      </div>

      <div className="events-list">
        {events.length === 0 ? (
          <div className="page__empty">
            <p>Sin eventos.</p>
          </div>
        ) : (
          events.map((ev) => (
            <div className="event-row" key={ev.id}>
              <span className="event-row__label">
                {labelEs[ev.label] ?? ev.label}
              </span>
              <span className="event-row__cam">{ev.camera_slug}</span>
              <span className="muted small">
                {new Date(ev.start_time).toLocaleString()}
              </span>
              <span className="event-row__score">
                {Math.round(ev.top_score * 100)}%
              </span>
            </div>
          ))
        )}
      </div>
    </div>
  );
}
