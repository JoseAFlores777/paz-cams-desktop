import { useEffect, useRef, useState } from "react";
import { MAX_NAME, personLabel } from "../lib/people";
import { PREFIX } from "../lib/settings";
import type { TrackObject } from "../types";
import { Icon } from "./Icon";

/** Si el panel de personas está abierto (para todo el equipo, no por cámara). */
export const peopleOpenKey = `${PREFIX}people-open`;

export function readPeopleOpen(): boolean {
  return localStorage.getItem(peopleOpenKey) !== "0";
}

interface Props {
  /** Lo que ve el detector ahora (solo personas). */
  people: TrackObject[];
  /** A quiénes se sigue: una persona o las del grupo, en su orden. */
  members: number[];
  /** Se la espera para reconocerla (su número de antes), si se sabe. */
  waitingFor: number | null;
  names: ReadonlyMap<number, string>;
  /** La cámara se mueve desde la app. */
  canMove: boolean;
  /** Se puede agregar o quitar gente del encuadre ahora. */
  canGroup: boolean;
  /** Dentro de su pestaña: siempre abierta, sin título que la pliegue. */
  embedded?: boolean;
  open?: boolean;
  onToggle?: () => void;
  onRename: (id: number, name: string) => void;
  onFollow: (id: number) => void;
  onAdd: (id: number) => void;
  onRemove: (id: number) => void;
  onReleaseAll: () => void;
  onForgetNames: () => void;
  /** La persona sobre la que está el mouse en la lista, para marcarla en el video. */
  onHover: (id: number | null) => void;
}

/**
 * «Personas»: la lista de quienes ve el detector, cada una con su número y
 * el nombre que le ponga el operador, para dejar de seguir a alguien sin
 * tener que atinarle al − de su caja (José, 2026-12-20: «más intuitivo el
 * hecho de quitar el seguimiento a las personas … en un menú aparte»).
 * Desde aquí también se sigue, se agrega al encuadre y se cambia o borra el
 * nombre. Arriba quienes se siguen, después las demás de izquierda a
 * derecha, como se ven en el video.
 */
export function PeoplePanel(p: Props) {
  const [editing, setEditing] = useState<number | null>(null);
  const [draft, setDraft] = useState("");
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (editing !== null) input.current?.select();
  }, [editing]);

  const seen = new Map(p.people.map((o) => [o.id, o]));
  const followed = [...p.members];
  if (p.waitingFor !== null && !followed.includes(p.waitingFor)) followed.push(p.waitingFor);
  const others = p.people
    .filter((o) => !followed.includes(o.id))
    .sort((a, b) => a.x + a.w / 2 - (b.x + b.w / 2))
    .map((o) => o.id);
  // Mientras se le cambia el nombre a alguien, su fila no se va aunque
  // deje de verse: se perdería lo escrito.
  if (editing !== null && !followed.includes(editing) && !others.includes(editing)) others.push(editing);
  const rows = [...followed, ...others];
  const isGroup = p.members.length > 1;

  const startEdit = (id: number) => {
    setDraft(p.names.get(id) ?? "");
    setEditing(id);
  };
  const finishEdit = (save: boolean) => {
    if (editing !== null && save) p.onRename(editing, draft);
    setEditing(null);
  };

  const stateOf = (id: number): string => {
    if (id === p.waitingFor && !p.members.includes(id)) return "Se perdió: la espera";
    if (p.members.includes(id)) {
      const where = isGroup ? "En el encuadre" : "Siguiendo";
      return seen.has(id) ? where : `${where} · no se ve`;
    }
    return seen.has(id) ? "En pantalla" : "No se ve";
  };

  const open = p.embedded || !!p.open;
  const forget = open && p.names.size > 0 && (
    <button
      className="btn btn--ghost btn--small btn--danger-hover"
      onClick={p.onForgetNames}
      title="Quitarles el nombre a todas: vuelven a verse con su número"
    >
      Borrar nombres
    </button>
  );
  const Wrap = p.embedded ? "div" : "section";

  return (
    <Wrap className={p.embedded ? "people-panel people-panel--tab" : "panel people-panel"} aria-label="Personas">
      {p.embedded ? (
        forget && <div className="people-panel__tools">{forget}</div>
      ) : (
        <div className="panel__head">
          <button
            type="button"
            className="people-panel__toggle"
            onClick={p.onToggle}
            aria-expanded={p.open}
            title={p.open ? "Ocultar la lista (tecla P)" : "Mostrar la lista (tecla P)"}
          >
            <Icon name="people" size={16} />
            <h3>Personas</h3>
            <span className="badge badge--muted">{rows.length}</span>
            <span className={`people-panel__chevron${p.open ? " people-panel__chevron--open" : ""}`}>
              <Icon name="chevron" size={14} />
            </span>
          </button>
          {forget}
        </div>
      )}

      {open && (
        <>
          {rows.length === 0 ? (
            <p className="panel__lead">Nadie a la vista. Cuando el detector vea a alguien, aparece aquí con su número.</p>
          ) : (
            <ul className="people-list">
              {rows.map((id) => {
                const isMember = p.members.includes(id);
                const isWaiting = id === p.waitingFor && !isMember;
                const visible = seen.has(id);
                const name = p.names.get(id);
                return (
                  <li
                    key={id}
                    className={[
                      "person-row",
                      isMember || isWaiting ? "person-row--followed" : "",
                      visible ? "" : "person-row--gone",
                    ].join(" ")}
                    onMouseEnter={() => p.onHover(visible ? id : null)}
                    onMouseLeave={() => p.onHover(null)}
                  >
                    <span className="person-row__num" title={`Número ${id} del detector`}>
                      {id}
                    </span>
                    <div className="person-row__who">
                      {editing === id ? (
                        <input
                          ref={input}
                          className="input person-row__input"
                          value={draft}
                          maxLength={MAX_NAME}
                          placeholder={`Nombre para #${id}`}
                          aria-label={`Nombre para la persona ${id}`}
                          onChange={(e) => setDraft(e.target.value)}
                          onBlur={() => finishEdit(true)}
                          onKeyDown={(e) => {
                            if (e.key === "Enter") finishEdit(true);
                            else if (e.key === "Escape") finishEdit(false);
                          }}
                        />
                      ) : (
                        <button
                          type="button"
                          className="person-row__name"
                          onClick={() => startEdit(id)}
                          title="Ponerle o cambiarle el nombre"
                        >
                          <span className={name ? undefined : "muted"}>{name ?? `Persona ${id}`}</span>
                          <Icon name="edit" size={12} />
                        </button>
                      )}
                      <span className="person-row__state">{stateOf(id)}</span>
                    </div>
                    <div className="person-row__actions">
                      {isMember || isWaiting ? (
                        <button
                          className="btn btn--small"
                          onClick={() => (isGroup && isMember ? p.onRemove(id) : p.onReleaseAll())}
                          title={
                            isGroup && isMember
                              ? `Sacar a ${personLabel(p.names, id)} del encuadre: la cámara sigue a las demás`
                              : `Dejar de seguir a ${personLabel(p.names, id)}`
                          }
                        >
                          <Icon name="close" size={12} /> {isWaiting ? "Cancelar" : "Dejar de seguir"}
                        </button>
                      ) : p.canMove && visible ? (
                        <>
                          {p.canGroup && (
                            <button
                              className="btn btn--ghost btn--small btn--icon"
                              onClick={() => p.onAdd(id)}
                              title={`Agregar a ${personLabel(p.names, id)} al encuadre: la cámara las encuadra juntas`}
                              aria-label={`Agregar a ${personLabel(p.names, id)} al encuadre`}
                            >
                              <Icon name="plus" size={14} />
                            </button>
                          )}
                          <button
                            className="btn btn--small"
                            onClick={() => p.onFollow(id)}
                            title={
                              p.members.length
                                ? `Seguir solo a ${personLabel(p.names, id)} (deja a quien sigue ahora)`
                                : `Seguir a ${personLabel(p.names, id)}`
                            }
                          >
                            Seguir
                          </button>
                        </>
                      ) : null}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
          {isGroup && (
            <button className="btn btn--small btn--block" onClick={p.onReleaseAll}>
              Dejar de seguir a todas <kbd>Esc</kbd>
            </button>
          )}
          {p.embedded && rows.length > 0 && (
            <p className="hint">
              Toca el nombre para ponerle uno propio. Al pasar el mouse por una fila se marca su caja en el video.
            </p>
          )}
        </>
      )}
    </Wrap>
  );
}
