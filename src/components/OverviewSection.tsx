import { useEffect, useState } from "react";
import { useOverviewFeed } from "../hooks/useTrackerEvents";
import { api } from "../lib/api";
import { OVERVIEW_SLUG, type OverviewCamera } from "../types";
import { Icon } from "./Icon";

const EMPTY: OverviewCamera = { source_kind: "ndi", source: "", ndi_ip: null, enabled: false };

/** Lo que dice el detector de la cámara fija, en palabras del operador. */
export function overviewProblem(message: string): string {
  if (/fuente NDI|NDI/i.test(message)) return message;
  if (/RTSP|stream|abrir/i.test(message)) return "No llega el video de la cámara fija. Revisa la dirección y que esté encendida.";
  return message;
}

/**
 * «Cámara fija», en Cámaras. Es opcional: sin ella todo funciona como
 * siempre. Con ella (una cámara que ve todo el lugar, por NDI o RTSP) las
 * cámaras que se mueven saben adónde ir cuando pierden a alguien, y se
 * puede tocar a una persona en la vista general para apuntarles.
 */
export function OverviewSection() {
  const [config, setConfig] = useState<OverviewCamera | null>(null);
  const [draft, setDraft] = useState<OverviewCamera>(EMPTY);
  const [sources, setSources] = useState<string[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<{ tone: "ok" | "error"; text: string } | null>(null);
  const feed = useOverviewFeed(OVERVIEW_SLUG);

  useEffect(() => {
    api
      .getOverview()
      .then((o) => {
        setConfig(o);
        setDraft(o ?? EMPTY);
      })
      .catch(console.error);
  }, []);

  const search = async () => {
    setSearching(true);
    setNote(null);
    try {
      const found = await api.listNdiSources(draft.ndi_ip);
      setSources(found);
      if (found.length && !draft.source) setDraft({ ...draft, source: found[0] });
    } catch (e) {
      setSources(null);
      setNote({ tone: "error", text: String(e) });
    } finally {
      setSearching(false);
    }
  };

  const save = async (next: OverviewCamera) => {
    setBusy(true);
    setNote(null);
    try {
      await api.setOverview(next);
      setConfig(next);
      setDraft(next);
      setNote({
        tone: "ok",
        text: next.enabled ? "Cámara fija guardada. Abriendo su video…" : "Cámara fija apagada.",
      });
    } catch (e) {
      setNote({ tone: "error", text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  const changed = JSON.stringify(config ?? EMPTY) !== JSON.stringify(draft);
  const isNdi = draft.source_kind === "ndi";

  return (
    <section className="settings-section" id="camara-fija">
      <h3>Cámara fija (opcional)</h3>
      <p className="hint">
        Una cámara que no se mueve y ve todo el lugar. No hace falta: sin ella todo funciona igual. Con
        ella, cuando una cámara pierde a quien sigue, sabe adónde ir a buscarla, y en la página de cada
        cámara se puede tocar a alguien en la vista general para apuntarle. Cada cámara se calibra una
        vez desde su página.
      </p>

      <label className="check">
        <input
          type="checkbox"
          checked={draft.enabled}
          onChange={(e) => {
            setDraft({ ...draft, enabled: e.target.checked });
            // La primera vez, busca las fuentes NDI sin que haya que pedirlo.
            if (e.target.checked && draft.source_kind === "ndi" && !draft.source && sources === null) search();
          }}
        />
        <span>Usar una cámara fija</span>
      </label>

      {draft.enabled && (
        <div className="form-grid">
          <label className="field">
            Cómo llega el video
            <select
              value={draft.source_kind}
              onChange={(e) => {
                setSources(null);
                setDraft({ ...draft, source_kind: e.target.value as OverviewCamera["source_kind"], source: "" });
              }}
            >
              <option value="ndi">NDI (en la red)</option>
              <option value="rtsp">Dirección RTSP</option>
            </select>
          </label>

          {isNdi ? (
            <>
              <label className="field">
                IP del equipo que la manda (opcional)
                <input
                  value={draft.ndi_ip ?? ""}
                  onChange={(e) => setDraft({ ...draft, ndi_ip: e.target.value || null })}
                  placeholder="Solo si no aparece al buscar"
                  inputMode="decimal"
                />
              </label>
              <label className="field field--full">
                Fuente NDI
                <div className="overview-source">
                  {sources && sources.length > 0 ? (
                    <select value={draft.source} onChange={(e) => setDraft({ ...draft, source: e.target.value })}>
                      {!sources.includes(draft.source) && draft.source && (
                        <option value={draft.source}>{draft.source}</option>
                      )}
                      {sources.map((s) => (
                        <option key={s} value={s}>
                          {s}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <input
                      value={draft.source}
                      onChange={(e) => setDraft({ ...draft, source: e.target.value })}
                      placeholder="Ej.: OBS (Vista general)"
                    />
                  )}
                  <button type="button" className="btn" onClick={search} disabled={searching}>
                    <Icon name="search" /> {searching ? "Buscando…" : "Buscar"}
                  </button>
                </div>
                {sources && sources.length === 0 && (
                  <span className="field__hint">
                    No se encontró ninguna. Revisa que el equipo que la manda esté encendido y en la misma red,
                    o escribe su IP arriba.
                  </span>
                )}
              </label>
            </>
          ) : (
            <label className="field field--full">
              Dirección del video
              <input
                value={draft.source}
                onChange={(e) => setDraft({ ...draft, source: e.target.value })}
                placeholder="rtsp://usuario:contraseña@192.168.0.30:554/2"
                autoComplete="off"
              />
            </label>
          )}
        </div>
      )}

      <div className="settings-section__actions">
        <button className="btn btn--primary" onClick={() => save(draft)} disabled={busy || !changed}>
          {busy ? "Guardando…" : "Guardar"}
        </button>
      </div>

      {config?.enabled && (
        <div className="overview-status">
          {feed.jpeg ? (
            <img className="overview-status__preview" src={feed.jpeg} alt="Lo que ve la cámara fija" />
          ) : null}
          <p className={feed.error ? "form-error" : "hint"} role="status">
            {feed.error
              ? overviewProblem(feed.error)
              : feed.jpeg
                ? "Recibiendo el video de la cámara fija."
                : "Esperando el video de la cámara fija…"}
          </p>
          {feed.jpeg && (
            <p className="hint">
              Siguiente paso: abre cada cámara que se mueve y, en el panel «Cámara fija», toca «Calibrar».
            </p>
          )}
        </div>
      )}

      {note && (
        <p className={note.tone === "error" ? "form-error" : "hint"} role="status">
          {note.text}
        </p>
      )}
    </section>
  );
}
