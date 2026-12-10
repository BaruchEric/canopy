/**
 * A standing manager's memory (FR-089): the text every goal of it starts
 * with, in a box Eric edits, its count against the limit, save, undo, the
 * earlier versions with a look and a restore each, the lines its goals
 * proposed with keep and drop, and the file's path on the backend.
 *
 * The sheet reads the memory when it opens and saves over the version it
 * read. A save the server refuses because the memory moved on says so and
 * offers the newer text, keeping Eric's words in the box until he picks.
 * Unsaved words hold the sheet (Escape and a click beside it ask first),
 * and hold undo, restore, keep and drop, each of which makes a version.
 */
import { useEffect, useRef, useState } from "react";
import { useShallow } from "zustand/react/shallow";
import { charCount, memoryWhy, STANDING_LIMITS, type ManagerMemory } from "../../../src/core/standing";
import { backendOf, isHome, plainOf } from "../registry";
import { charsWords, localStamp, versionBy } from "../standing";
import { managersAll, useStore } from "../store";

const errText = (err: unknown): string => (err instanceof Error ? err.message : String(err));

const statusOf = (err: unknown): unknown => (err as { status?: unknown } | null)?.status;

/** what Escape or a click beside the sheet asks while the box holds unsaved words */
export const LEAVE_MEMORY = "Leave the memory without saving? Your changes are lost.";

/** why undo, restore, keep and drop wait while the box holds unsaved words */
export const SAVE_FIRST = "Save or discard your changes first: each of these makes a new version of the memory.";

/** An earlier version open under its row: its text once read. */
interface Look {
  n: number;
  text: string | null;
}

/** `seed` is what the sheet starts from in a test, which renders no effects;
 *  the page leaves it out and the sheet reads the memory itself. */
export function MemorySheet({ id, seed }: { id: string; seed?: { memory: ManagerMemory; text?: string } }) {
  const manager = useStore((s) => managersAll(s).find((m) => m.id === id));
  const { close, holdSheet, readMemory, saveMemory, undoMemory, restoreMemory, answerProposal } = useStore(
    useShallow((s) => ({
      close: s.closeSheet,
      holdSheet: s.holdSheet,
      readMemory: s.readMemory,
      saveMemory: s.saveMemory,
      undoMemory: s.undoMemory,
      restoreMemory: s.restoreMemory,
      answerProposal: s.answerProposal,
    })),
  );
  // the memory as last read or saved: its text, version and versions
  const [memory, setMemory] = useState<ManagerMemory | null>(seed?.memory ?? null);
  const [text, setText] = useState(seed?.text ?? seed?.memory.text ?? "");
  const [readErr, setReadErr] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  // the action on its way: "save", "undo", "newer", "restore:<n>", "keep:<id>" or "drop:<id>"
  const [busy, setBusy] = useState<string | null>(null);
  // a save refused because the memory moved on since it was read
  const [conflict, setConflict] = useState(false);
  // the newer text, read after that refusal, beside Eric's words
  const [newer, setNewer] = useState<string | null>(null);
  const [look, setLook] = useState<Look | null>(null);
  // an answer that comes after the sheet closed lands nowhere
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  const dirty = memory !== null && text !== memory.text;
  // Escape or a click beside the sheet asks before it loses the words
  useEffect(() => {
    if (!dirty) return;
    holdSheet(LEAVE_MEMORY);
    return () => holdSheet(null);
  }, [dirty, holdSheet]);

  /** an answer that is the memory as it now stands: the box takes it */
  const take = (m: ManagerMemory) => {
    setMemory(m);
    setText(m.text);
    setConflict(false);
    setNewer(null);
  };

  useEffect(() => {
    if (seed) return;
    let cancelled = false;
    readMemory(id).then(
      (m) => {
        if (!cancelled && alive.current) take(m);
      },
      (err: unknown) => {
        if (!cancelled && alive.current) setReadErr(errText(err));
      },
    );
    return () => {
      cancelled = true;
    };
    // read once as the sheet opens
  }, [id]);

  // a version saved elsewhere (another page, a kept line, the CLI) comes in
  // when the box holds nothing of Eric's; typing cancels an in-flight read
  const listed = manager?.memory.version;
  useEffect(() => {
    if (seed || memory === null || dirty || busy !== null || listed === undefined || listed <= memory.version) return;
    let cancelled = false;
    readMemory(id).then(
      (m) => {
        if (!cancelled && alive.current) take(m);
      },
      () => {},
    );
    return () => {
      cancelled = true;
    };
  }, [listed, memory, dirty, busy]);

  const act = async (key: string, fn: () => Promise<void>) => {
    if (busy !== null) return;
    setBusy(key);
    setError(null);
    try {
      await fn();
    } catch (err) {
      if (alive.current) setError(errText(err));
    } finally {
      if (alive.current) setBusy(null);
    }
  };

  const over = memoryWhy(text);
  const save = () =>
    void act("save", async () => {
      if (memory === null) return;
      try {
        const m = await saveMemory(id, text, memory.version);
        if (alive.current) take(m);
      } catch (err) {
        if (statusOf(err) !== 409) throw err;
        if (alive.current) setConflict(true);
      }
    });
  // the newer text comes in as the base; Eric's words stay in the box
  const loadNewer = () =>
    void act("newer", async () => {
      const m = await readMemory(id);
      if (!alive.current) return;
      setMemory(m);
      setNewer(m.text);
      setConflict(false);
    });
  const discard = () => {
    if (memory) take(memory);
  };
  const lookAt = (n: number) => {
    if (look?.n === n) {
      setLook(null);
      return;
    }
    setLook({ n, text: null });
    readMemory(id, n).then(
      (m) => {
        if (alive.current) setLook((now) => (now?.n === n ? { n, text: m.text } : now));
      },
      (err: unknown) => {
        if (!alive.current) return;
        setLook(null);
        setError(errText(err));
      },
    );
  };
  const proposed = manager?.proposed ?? [];
  const versions = memory?.versions ?? [];
  const held = dirty || busy !== null;

  return (
    <>
      <header className="sheet-head">
        <div>
          <div className="eyebrow">standing manager · memory{isHome(id) ? "" : ` · on ${backendOf(id)}`}</div>
          <h2 className="sheet-title">{manager?.name ?? plainOf(id)}</h2>
        </div>
        <button type="button" className="mini close" onClick={close} aria-label="Close">
          ✕
        </button>
      </header>
      <div className="sheet-body mgr-st-sheet">
        {memory === null ? (
          readErr ? (
            <p className="note err" role="alert">
              {readErr}
            </p>
          ) : (
            <p className="mgr-empty">Reading the memory…</p>
          )
        ) : (
          <>
            <p className="mgr-sub mgr-st-blurb">Every goal of {manager?.name ?? "this manager"} starts with this text. Lines it proposes wait below until you keep or drop them.</p>
            <textarea
              className="plan-note mgr-st-text"
              rows={12}
              value={text}
              placeholder="Nothing yet. Write what every goal should know: how you like PRs, which repo leads, what to leave alone."
              aria-label="The memory"
              onChange={(e) => setText(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) {
                  e.preventDefault();
                  if (dirty && over === null) save();
                }
              }}
            />
            <p className={`mgr-st-count${over ? " over" : ""}`}>
              {charCount(text)} of {STANDING_LIMITS.memory} characters{memory.version > 0 ? ` · version ${memory.version}` : ""}
              {dirty ? " · not saved" : ""}
            </p>
            {over && <p className="note err mgr-st-why">{over}</p>}
            {conflict && (
              <div className="mgr-st-conflict" role="alert">
                <p className="note err">The memory changed since you opened it.</p>
                <button type="button" className="mini strong" disabled={busy !== null} title="Read it again; your words stay in the box until you pick" onClick={loadNewer}>
                  {busy === "newer" ? "reading…" : "load the newer text"}
                </button>
              </div>
            )}
            {newer !== null && (
              <div className="mgr-st-newer">
                <p className="mgr-sub">The newer text, version {memory.version}. Save to put your words over it, or take it into the box.</p>
                <pre className="mgr-st-look">{newer === "" ? "(empty)" : newer}</pre>
                <button type="button" className="mini" onClick={() => take(memory)}>
                  take the newer text
                </button>
              </div>
            )}
            {error && (
              <p className="note err mgr-st-err" role="alert">
                {error}
              </p>
            )}
            <div className="mgr-st-sheet-acts">
              <button
                type="button"
                className="mini"
                disabled={held || versions.length < 2}
                title={versions.length < 2 ? "There is no earlier version to go back to" : "Bring back the text before the newest, as a new version"}
                onClick={() =>
                  void act("undo", async () => {
                    const m = await undoMemory(id);
                    if (alive.current) take(m);
                  })
                }
              >
                {busy === "undo" ? "undoing…" : "undo"}
              </button>
              <span className="spacer" />
              {dirty && (
                <button type="button" className="mini" disabled={busy !== null} onClick={discard}>
                  discard changes
                </button>
              )}
              <button type="button" className="mini strong" disabled={!dirty || over !== null || busy !== null} title="⌘↩" onClick={save}>
                {busy === "save" ? "saving…" : "save"}
              </button>
            </div>

            <h3 className="mgr-h mgr-st-h">
              proposed <span className="mgr-count">{proposed.length}</span>
            </h3>
            {proposed.length === 0 ? (
              <p className="mgr-empty">No lines wait. A goal proposes one when it learns something the next goal should know.</p>
            ) : (
              <>
                {dirty && <p className="note mgr-st-hold">{SAVE_FIRST}</p>}
                <ul className="mgr-st-proposals">
                  {proposed.map((p) => (
                    <li key={p.id} className="mgr-st-proposal">
                      <span className="mgr-st-line">{p.text}</span>
                      <span className="mgr-st-at">{localStamp(p.at)}</span>
                      <span className="mgr-st-pacts">
                        <button
                          type="button"
                          className="mini strong"
                          disabled={held}
                          title="Add it to the end of the memory, as a new version"
                          onClick={() =>
                            void act(`keep:${p.id}`, async () => {
                              await answerProposal(id, p.id, true);
                              const m = await readMemory(id);
                              if (alive.current) take(m);
                            })
                          }
                        >
                          {busy === `keep:${p.id}` ? "keeping…" : "keep"}
                        </button>
                        <button type="button" className="mini" disabled={held} onClick={() => void act(`drop:${p.id}`, () => answerProposal(id, p.id, false).then(() => {}))}>
                          {busy === `drop:${p.id}` ? "dropping…" : "drop"}
                        </button>
                      </span>
                    </li>
                  ))}
                </ul>
              </>
            )}

            <h3 className="mgr-h mgr-st-h">
              earlier versions <span className="mgr-count">{versions.length}</span>
            </h3>
            {versions.length === 0 ? (
              <p className="mgr-empty">None yet. Each save keeps the text before it, {STANDING_LIMITS.versions} at most.</p>
            ) : (
              <>
                {dirty && <p className="note mgr-st-hold">{SAVE_FIRST}</p>}
                <ul className="mgr-st-versions">
                  {versions.map((v) => (
                    <li key={v.n} className="mgr-st-version">
                      <div className="mgr-st-vhead">
                        <span className="mgr-st-n">{v.n}</span>
                        <span>{localStamp(v.at)}</span>
                        <span>{versionBy(v)}</span>
                        <span>{charsWords(v.chars)}</span>
                      </div>
                      <p className="mgr-st-first">{v.first === "" ? "(empty)" : v.first}</p>
                      <div className="mgr-st-pacts">
                        <button type="button" className={look?.n === v.n ? "mini on" : "mini"} aria-expanded={look?.n === v.n} onClick={() => lookAt(v.n)}>
                          look
                        </button>
                        <button
                          type="button"
                          className="mini"
                          disabled={held || v.n === memory.version}
                          title={v.n === memory.version ? "This is the memory as it stands" : "Bring this text back, as a new version"}
                          onClick={() =>
                            void act(`restore:${v.n}`, async () => {
                              const m = await restoreMemory(id, v.n);
                              if (alive.current) take(m);
                            })
                          }
                        >
                          {busy === `restore:${v.n}` ? "restoring…" : "restore"}
                        </button>
                      </div>
                      {look?.n === v.n && (look.text === null ? <p className="mgr-empty">Reading…</p> : <pre className="mgr-st-look">{look.text === "" ? "(empty)" : look.text}</pre>)}
                    </li>
                  ))}
                </ul>
              </>
            )}
          </>
        )}
      </div>
      <footer className="sheet-foot">
        {memory && (
          <span className="mgr-st-path" title="The file on the backend; you may edit it by hand too">
            {memory.path}
          </span>
        )}
        <span className="spacer" />
        <button type="button" className="mini" onClick={close}>
          close
        </button>
      </footer>
    </>
  );
}
