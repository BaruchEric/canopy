import { hasOtherBackend } from "../backends";
import { GateSignIn } from "./GateSignIn";
import { sameBuild } from "../../../src/core/version";
import { PAGE_BUILD } from "../build";
import { connOf, useStore } from "../store";

/** what a backend's state reads as in the popover */
const STATE_WORD: Record<string, string> = {
  connecting: "connecting",
  online: "online",
  offline: "offline",
  signin: "sign in",
  permission: "needs permission",
};

/** The backends as the bar names them: one word per backend this page
 *  shows, rust for any state but online. */
export function BackendTags() {
  const backendOrder = useStore((s) => s.backendOrder);
  const conns = useStore((s) => s.conns);
  return (
    <>
      {backendOrder.map((name) => {
        const online = (conns[name]?.status.state ?? "connecting") === "online";
        return (
          <span key={name} className={online ? "backend-tag" : "backend-tag offline"}>
            {name}
          </span>
        );
      })}
    </>
  );
}

/** The backends where the bar has no room for their names (styles.css,
 *  "the top bar narrowing"): how many this page shows, rust while one is not
 *  online, so a phone still sees there are several. The button's name and
 *  tooltip carry the words; absent while the page shows one. */
export function BackendCount() {
  const shown = useStore((s) => s.backendOrder.length);
  const down = useStore((s) => s.backendOrder.some((name) => connOf(s, name).status.state !== "online"));
  if (shown < 2) return null;
  return (
    <span className={down ? "backend-count offline" : "backend-count"} aria-hidden="true">
      {shown}
    </span>
  );
}

/**
 * The backends section of the backend menu: every backend the home one
 * named, hidden ones included, with its state, why it is offline, the URL
 * this page uses for it, a version note when it runs another build, a retry
 * for a non-home backend that is not online, a sign-in link when the gate
 * asked for one, and the "show here" checkbox that hides it or brings it
 * back. Gated on the registry (home named at least one other backend), not
 * on how many are currently shown, so hiding the last other backend cannot
 * also hide the one control that un-hides it. Absent with one backend.
 */
export function BackendsSection() {
  const home = useStore((s) => s.home);
  const backendOrder = useStore((s) => s.backendOrder);
  const entries = useStore((s) => s.settings.backends);
  const conns = useStore((s) => s.conns);
  const retryBackend = useStore((s) => s.retryBackend);
  const hideBackend = useStore((s) => s.hideBackend);

  if (!hasOtherBackend(entries, home)) return null;

  // every backend the home one named, home first, hidden ones included:
  // a hidden one has no entry in conns (hideBackend drops it) or in
  // backendOrder, so it is told apart by name alone
  const names = [home, ...entries.map((e) => e.name).filter((n) => n !== home)];

  return (
    <section className="settings-row">
      <h3 className="panel-label">backends</h3>
      <ul className="backends-list">
        {names.map((name) => {
          const shown = backendOrder.includes(name);
          const conn = connOf({ conns, home }, name);
          const status = conn.status;
          const stale = Boolean(shown && conn.about && PAGE_BUILD && !sameBuild(PAGE_BUILD, conn.about));
          return (
            <li key={name} className="backend-row">
              <span className="backend-main">
                <span className="backend-name">{name}</span>
                <span className={shown && status.state === "online" ? "backend-state" : "backend-state offline"}>
                  {shown ? (STATE_WORD[status.state] ?? status.state) : "hidden"}
                </span>
              </span>
              {shown && <span className="backend-fact">{name === home ? "this page" : conn.base || "no url yet"}</span>}
              {shown && status.reason && <span className="backend-fact">{status.reason}</span>}
              {stale && <span className="backend-fact">another build</span>}
              <span className="backend-acts">
                {shown && name !== home && status.state !== "online" && (
                  <button type="button" className="mini" onClick={() => void retryBackend(name)}>
                    {status.state === "permission" ? "allow" : "retry"}
                  </button>
                )}
                {shown && status.state === "signin" && status.login && (
                  <GateSignIn login={status.login} base={conn.base} className="mini">
                    sign in
                  </GateSignIn>
                )}
                <label className="settings-line">
                  <input
                    type="checkbox"
                    checked={shown}
                    disabled={name === home}
                    onChange={(e) => hideBackend(name, !e.target.checked)}
                  />
                  show here
                </label>
              </span>
            </li>
          );
        })}
      </ul>
      <p className="settings-hint">
        Every backend the home one named. Unchecking one hides its checkouts and shells here; the backend itself keeps running.
      </p>
    </section>
  );
}
