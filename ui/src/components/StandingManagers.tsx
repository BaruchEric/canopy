/**
 * The standing managers in the manager's overview (FR-089), between the new
 * box and the goals: a row per manager with its repos, its goals, what it
 * remembers and the lines it proposed, and its actions. status opens the
 * digest of its repos under the row, memory opens its sheet, new goal opens
 * the new box with it picked, earlier goals lists them under the row, edit
 * opens the form, and remove asks for a second press. "add a manager" opens
 * the same form empty.
 *
 * Shown where a backend can run a coordinator and has said what managers it
 * holds. A page its teams' folders hold may not list them, so it never
 * hears, and the section stays away. The words are standing.ts's.
 */
import { useEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import { cardsWords, liveGoal, nameWhy, STANDING_LIMITS, type ManagerStatus, type StandingManager } from "../../../src/core/standing";
import { clockWord } from "../agentcards";
import { coordBackends, goalRepoChoices } from "../goals";
import { backendOf, isHome, plainOf } from "../registry";
import { managerUrl, openManager, type ManagerOpen } from "../routes";
import { FILTER_PAST, goalsWords, localDate, memoryWords, repoRows, repoWords, reposWhy, sameRepos } from "../standing";
import { managersAll, useStore } from "../store";
import { useNow } from "./Registry";
import { useSecondPress } from "./RunSheet";

const errText = (err: unknown): string => (err instanceof Error ? err.message : String(err));

/** a link that opens a goal (or the new box) in place, and in a new tab when asked to */
function follow(e: MouseEvent, runId: string | null, opts?: ManagerOpen): void {
  if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
  e.preventDefault();
  openManager(runId, opts);
}

export function StandingManagers() {
  const conns = useStore((s) => s.conns);
  const order = useStore((s) => s.backendOrder);
  const held = useStore((s) => s.managers);
  const all = useStore(managersAll);
  const coords = useMemo(() => coordBackends(conns, order), [conns, order]);
  const [adding, setAdding] = useState(false);
  // the backends a manager can be made on: they run a coordinator and said what they hold
  const offered = coords.filter((b) => held[b] !== undefined);
  if (offered.length === 0 && all.length === 0) return null;
  return (
    <section className="mgr-st" aria-label="standing managers">
      <div className="mgr-st-head">
        <h2 className="mgr-h">
          standing managers {all.length > 0 && <span className="mgr-count">{all.length}</span>}
        </h2>
        {offered.length > 0 && (
          <button type="button" className="mini" aria-expanded={adding} title="Name a manager that stays with a set of repos across goals" onClick={() => setAdding(!adding)}>
            add a manager
          </button>
        )}
      </div>
      {adding && offered.length > 0 && <ManagerForm backends={offered} onDone={() => setAdding(false)} />}
      {all.length === 0 ? (
        <p className="mgr-empty">No standing managers yet. One stays with a set of repos across goals and keeps a memory you can edit.</p>
      ) : (
        <ul className="mgr-goals mgr-st-list">
          {all.map((m) => (
            <ManagerRow key={m.id} manager={m} canEdit={offered.includes(backendOf(m.id))} />
          ))}
        </ul>
      )}
    </section>
  );
}

/** what opens under a row */
type Open = "status" | "goals" | "edit" | null;

function ManagerRow({ manager: m, canEdit }: { manager: StandingManager; canEdit: boolean }) {
  const now = useNow();
  const repos = useStore((s) => s.repos);
  const removeManager = useStore((s) => s.removeManager);
  const showMemory = useStore((s) => s.showMemory);
  const [open, setOpen] = useState<Open>(null);
  const [error, setError] = useState<string | null>(null);
  const live = liveGoal(m);
  // a second press removes it; the server keeps its folder aside, and
  // refuses while a goal of it is going, in its own words
  const removing = useSecondPress(() => {
    setError(null);
    removeManager(m.id).catch((err: unknown) => setError(errText(err)));
  });
  const toggle = (o: Exclude<Open, null>) => setOpen(open === o ? null : o);
  const lines = m.proposed.length;
  return (
    <li className="mgr-st-row">
      <div className="mgr-st-main">
        <span className="mgr-goal-name">{m.name}</span>
        <span className="mgr-goal-facts mgr-st-facts">
          <span>{repoWords(m.repos, repos)}</span>
          <span>{goalsWords(m.goals, now)}</span>
          <span>{memoryWords(m.memory.lines)}</span>
          {lines > 0 && (
            <span className="mgr-chip mgr-st-proposed" title="Lines it wants to remember; keep or drop them in its memory">
              {lines} proposed
            </span>
          )}
          {!isHome(m.id) && <span>on {backendOf(m.id)}</span>}
        </span>
      </div>
      <div className="mgr-st-acts">
        {live && (
          <a className="mini strong" href={managerUrl(live.run)} title={live.goal} onClick={(e) => follow(e, live.run)}>
            goal going
          </a>
        )}
        <button type="button" className={open === "status" ? "mini on" : "mini"} aria-expanded={open === "status"} title="Where its repos stand: branches, runs, trees, PRs and landings" onClick={() => toggle("status")}>
          status
        </button>
        <button type="button" className="mini" title="What it remembers, its earlier versions and the lines it proposed" onClick={() => showMemory(m.id)}>
          memory
        </button>
        <button
          type="button"
          className="mini"
          disabled={live !== undefined}
          title={live ? "It has a goal going; one goal at a time" : "Open the new box with this manager picked"}
          onClick={() => openManager(null, { manager: m.id })}
        >
          new goal
        </button>
        <button type="button" className={open === "goals" ? "mini on" : "mini"} aria-expanded={open === "goals"} onClick={() => toggle("goals")}>
          earlier goals
        </button>
        {canEdit && (
          <button type="button" className={open === "edit" ? "mini on" : "mini"} aria-expanded={open === "edit"} title="Rename it or change its repos" onClick={() => toggle("edit")}>
            edit
          </button>
        )}
        <button
          type="button"
          className={`mini mgr-end${removing.armed ? " on" : ""}`}
          title={removing.armed ? "Removes it; the backend keeps its folder aside" : "Remove it. A second press removes it"}
          onClick={removing.press}
          onBlur={removing.disarm}
        >
          {removing.armed ? "press again to remove" : "remove"}
        </button>
      </div>
      {error && (
        <p className="note err mgr-st-err" role="alert">
          {error}
        </p>
      )}
      {open === "status" && <StatusBlock id={m.id} />}
      {open === "goals" && <EarlierGoals manager={m} />}
      {open === "edit" && <ManagerForm manager={m} backends={[backendOf(m.id)]} onDone={() => setOpen(null)} />}
    </li>
  );
}

/** The status digest under a row: read when it opens and on refresh, not on every draw. */
function StatusBlock({ id }: { id: string }) {
  const read = useStore((s) => s.readManagerStatus);
  const [got, setGot] = useState<ManagerStatus | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // the newest read wins, and none lands once the block has closed
  const asked = useRef(0);
  const load = (): void => {
    const n = ++asked.current;
    setBusy(true);
    setError(null);
    read(id).then(
      (st) => {
        if (asked.current !== n) return;
        setGot(st);
        setBusy(false);
      },
      (err: unknown) => {
        if (asked.current !== n) return;
        setError(errText(err));
        setBusy(false);
      },
    );
  };
  useEffect(() => {
    load();
    return () => {
      asked.current += 1;
    };
    // read once when the block opens; refresh reads again
  }, [id]);
  return (
    <div className="mgr-st-status">
      <div className="mgr-st-bar">
        <span className="mgr-st-when">{got ? `as of ${clockWord(got.at)}` : busy ? "reading…" : ""}</span>
        <button type="button" className="mini" disabled={busy} onClick={load}>
          {busy && got ? "reading…" : "refresh"}
        </button>
      </div>
      {error && (
        <p className="note err mgr-st-err" role="alert">
          {error}
        </p>
      )}
      {got && <pre className="mgr-st-digest">{got.text}</pre>}
    </div>
  );
}

/** The goals run under a manager, newest first: the day, the goal's line and its cards, or a link while it goes. */
function EarlierGoals({ manager }: { manager: StandingManager }) {
  if (manager.goals.length === 0) return <p className="mgr-empty mgr-st-none">No goals yet. new goal starts one with this manager picked.</p>;
  return (
    <ul className="mgr-st-goals" aria-label={`goals of ${manager.name}`}>
      {manager.goals.map((g) => (
        <li key={g.run} className="mgr-st-goal">
          <span className="mgr-st-date">{localDate(g.startedAt)}</span>
          <span className="mgr-st-line">{g.goal}</span>
          {g.endedAt === undefined ? (
            <a className="mgr-st-cards" href={managerUrl(g.run)} onClick={(e) => follow(e, g.run)}>
              going
            </a>
          ) : (
            <span className="mgr-st-cards">{cardsWords(g.cards)}</span>
          )}
        </li>
      ))}
    </ul>
  );
}

/** Add a manager, or edit one: a name, the backend when more than one can
 *  take it (add only), and the repos ticked from that backend's own. Save
 *  waits for a name the server would take and 1 to 20 repos; the server's
 *  words show under the form when it refuses. */
export function ManagerForm({ manager, backends, onDone }: { manager?: StandingManager; backends: readonly string[]; onDone: () => void }) {
  const all = useStore(managersAll);
  const repos = useStore((s) => s.repos);
  const home = useStore((s) => s.home);
  const addManager = useStore((s) => s.addManager);
  const editManager = useStore((s) => s.editManager);
  const [pick, setPick] = useState(manager ? backendOf(manager.id) : (backends[0] ?? ""));
  const backend = manager ? backendOf(manager.id) : backends.includes(pick) ? pick : (backends[0] ?? "");
  const [name, setName] = useState(manager?.name ?? "");
  const [touched, setTouched] = useState(false);
  const [picked, setPicked] = useState<readonly string[]>(manager?.repos ?? []);
  const [filter, setFilter] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const choices = useMemo(() => goalRepoChoices(repos, backend), [repos, backend]);
  const rows = useMemo(() => repoRows(choices, manager?.repos ?? [], filter), [choices, manager, filter]);
  const many = repoRows(choices, manager?.repos ?? [], "").length > FILTER_PAST;
  // the other managers' names on that backend: a rename that only changes case passes
  const others = all.filter((m) => backendOf(m.id) === backend && m.id !== manager?.id).map((m) => m.name);
  const why = nameWhy(name, others);
  const full = picked.length >= STANDING_LIMITS.repos;
  const ok = !busy && why === null && reposWhy(picked.length) === null;
  const tick = (id: string, on: boolean) => setPicked((now) => (on ? (now.includes(id) ? now : [...now, id]) : now.filter((x) => x !== id)));
  const save = async () => {
    if (!ok) return;
    setBusy(true);
    setError(null);
    try {
      if (manager) {
        const n = name.trim();
        const change = { ...(n !== manager.name ? { name: n } : {}), ...(!sameRepos(picked, manager.repos) ? { repos: picked } : {}) };
        if (change.name !== undefined || change.repos !== undefined) await editManager(manager.id, change);
      } else {
        await addManager(backend, name.trim(), picked);
      }
      onDone();
    } catch (err) {
      // the server's own words; the form keeps what was typed and ticked
      setError(errText(err));
      setBusy(false);
    }
  };
  return (
    <div className="mgr-st-form coord-form">
      <input
        type="text"
        className="settings-input"
        value={name}
        placeholder="a name, such as the project's"
        aria-label="The manager's name"
        onChange={(e) => setName(e.target.value)}
        onBlur={() => setTouched(true)}
        onKeyDown={(e) => {
          if (e.key === "Enter") void save();
        }}
      />
      {why && (touched || name !== "") && <p className="note err mgr-st-why">{why}</p>}
      {!manager && backends.length > 1 && (
        <label className="mgr-st-on">
          on
          <select
            className="settings-input"
            value={backend}
            aria-label="The backend it stays on"
            onChange={(e) => {
              setPick(e.target.value);
              // another backend's repos are its own
              setPicked([]);
            }}
          >
            {backends.map((b) => (
              <option key={b} value={b}>
                {b}
              </option>
            ))}
          </select>
        </label>
      )}
      <fieldset className="mgr-st-repos">
        <legend>
          repos{!manager && backends.length === 1 && backend !== home ? ` on ${backend}` : ""}{" "}
          <span className="mgr-count">
            {picked.length} of at most {STANDING_LIMITS.repos}
          </span>
        </legend>
        {many && <input type="search" className="settings-input mgr-st-filter" value={filter} placeholder="filter repos" aria-label="Filter the repos" onChange={(e) => setFilter(e.target.value)} />}
        {rows.length === 0 ? (
          <p className="mgr-empty">{filter.trim() === "" ? `${backend} has no repos a manager can name.` : "No repo matches."}</p>
        ) : (
          <ul className="mgr-st-checks">
            {rows.map((r) => {
              const on = picked.includes(r.id);
              return (
                <li key={r.id}>
                  <label className="mgr-st-check">
                    <input type="checkbox" checked={on} disabled={!on && full} onChange={(e) => tick(r.id, e.target.checked)} />
                    <span className="mgr-st-repo">{r.name}</span>
                    {r.name !== plainOf(r.id) && <span className="mgr-st-id">{plainOf(r.id)}</span>}
                  </label>
                </li>
              );
            })}
          </ul>
        )}
      </fieldset>
      {error && (
        <p className="note err mgr-st-err" role="alert">
          {error}
        </p>
      )}
      <div className="coord-actions">
        <span className="spacer" />
        <button type="button" className="mini" onClick={onDone}>
          cancel
        </button>
        <button type="button" className="mini strong" disabled={!ok} title={reposWhy(picked.length) ?? why ?? undefined} onClick={() => void save()}>
          {busy ? "saving…" : manager ? "save" : "add"}
        </button>
      </div>
    </div>
  );
}
