import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../lib/api";
import { labelOf } from "../lib/labels";
import type { Camera, DetectionEvent, TrackerMessage } from "../types";
import { useTrackerEvents } from "../hooks/useTrackerEvents";

const LIMIT = 200;
/** Detecciones de lo mismo en la misma cámara con menos de esto entre una y
 *  otra van en una sola fila: alguien que entra y sale del cuadro no llena
 *  la lista. */
const SAME_VISIT_MS = 60_000;

interface Visit {
  key: string;
  camera: string;
  label: string;
  first: Date;
  last: Date;
  count: number;
}

const time = (d: Date) => d.toLocaleTimeString("es-HN", { hour: "numeric", minute: "2-digit" });
const dayKey = (d: Date) => d.toDateString();

function dayTitle(d: Date): string {
  const today = new Date();
  const yesterday = new Date(today);
  yesterday.setDate(today.getDate() - 1);
  if (dayKey(d) === dayKey(today)) return "Hoy";
  if (dayKey(d) === dayKey(yesterday)) return "Ayer";
  const s = d.toLocaleDateString("es-HN", {
    weekday: "long",
    day: "numeric",
    month: "long",
    year: d.getFullYear() === today.getFullYear() ? undefined : "numeric",
  });
  return s.charAt(0).toUpperCase() + s.slice(1);
}

/** Junta las detecciones (de la más nueva a la más vieja) en visitas, y las
 *  visitas por día. */
function groupByDay(events: DetectionEvent[]): { day: string; title: string; visits: Visit[] }[] {
  const days: { day: string; title: string; visits: Visit[] }[] = [];
  for (const ev of events) {
    const start = new Date(ev.start_time);
    const end = ev.end_time ? new Date(ev.end_time) : start;
    const day = dayKey(start);
    let bucket = days[days.length - 1];
    if (!bucket || bucket.day !== day) {
      bucket = { day, title: dayTitle(start), visits: [] };
      days.push(bucket);
    }
    const prev = bucket.visits[bucket.visits.length - 1];
    if (
      prev &&
      prev.camera === ev.camera_slug &&
      prev.label === ev.label &&
      prev.first.getTime() - end.getTime() < SAME_VISIT_MS
    ) {
      prev.first = start;
      prev.count += 1;
    } else {
      bucket.visits.push({
        key: ev.id,
        camera: ev.camera_slug,
        label: ev.label,
        first: start,
        last: end,
        count: 1,
      });
    }
  }
  return days;
}

export function EventsPage() {
  const [events, setEvents] = useState<DetectionEvent[] | null>(null);
  const [cameras, setCameras] = useState<Camera[]>([]);
  const [filterCam, setFilterCam] = useState("");
  const [error, setError] = useState(false);

  const reload = useCallback(() => {
    api
      .listEvents(filterCam || undefined, undefined, LIMIT)
      .then((evs) => {
        setEvents(evs);
        setError(false);
      })
      .catch((e) => {
        console.error(e);
        setError(true);
      });
  }, [filterCam]);

  useEffect(() => {
    api.listCameras().then(setCameras).catch(console.error);
  }, []);

  useEffect(reload, [reload]);

  // Se actualiza sola con cada detección nueva (una vez por segundo como
  // mucho: con gente en cuadro llegan seguido).
  const pending = useRef<ReturnType<typeof setTimeout> | null>(null);
  useEffect(() => () => {
    if (pending.current) clearTimeout(pending.current);
  }, []);
  const onTrackerEvent = useCallback(
    (msg: TrackerMessage) => {
      if (msg.type !== "detection" || pending.current) return;
      pending.current = setTimeout(() => {
        pending.current = null;
        reload();
      }, 1000);
    },
    [reload],
  );
  useTrackerEvents(onTrackerEvent);

  const names = useMemo(() => new Map(cameras.map((c) => [c.slug, c.name])), [cameras]);
  const days = useMemo(() => groupByDay(events ?? []), [events]);

  return (
    <div className="page">
      <div className="page__header">
        <div className="page__title">
          <h2>Historial</h2>
          <span className="page__subtitle">Lo que vio el detector (las últimas {LIMIT} veces)</span>
        </div>
        {cameras.length > 1 && (
          <div className="filters">
            <select
              value={filterCam}
              onChange={(e) => setFilterCam(e.target.value)}
              aria-label="Cámara"
            >
              <option value="">Todas las cámaras</option>
              {cameras.map((c) => (
                <option key={c.id} value={c.slug}>
                  {c.name}
                </option>
              ))}
            </select>
          </div>
        )}
      </div>

      {error ? (
        <div className="page__empty">
          <p>No se pudo leer el historial.</p>
          <button className="btn" onClick={reload}>
            Volver a intentar
          </button>
        </div>
      ) : events === null ? (
        <div className="page__empty">Cargando…</div>
      ) : days.length === 0 ? (
        <div className="page__empty">
          <p>Todavía no hay nada.</p>
          <p className="hint">Aquí aparece cada vez que el detector ve a alguien.</p>
        </div>
      ) : (
        <div className="history">
          {days.map((d) => (
            <section className="history__day" key={d.day}>
              <h3>{d.title}</h3>
              <div className="history__rows">
                {d.visits.map((v) => {
                  const from = time(v.first);
                  const to = time(v.last);
                  return (
                    <div className="history-row" key={v.key}>
                      <span className="history-row__time">{from === to ? from : `${from} – ${to}`}</span>
                      <span className="history-row__what">
                        {labelOf(v.label)}
                        {!filterCam && ` · ${names.get(v.camera) ?? "Cámara eliminada"}`}
                      </span>
                      <span className="history-row__count">
                        {v.count > 1 ? `${v.count} veces` : ""}
                      </span>
                    </div>
                  );
                })}
              </div>
            </section>
          ))}
        </div>
      )}
    </div>
  );
}
