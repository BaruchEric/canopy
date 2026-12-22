import { useEffect, useState, useSyncExternalStore } from "react";
import { appInfo, askNotes, inApp, noteState, offersPush, onNotesChanged, refreshNotes, type AppPlatform } from "../appshell";
import { lacks } from "../callerToken";
import { pushWhyNot, PUSH_WORDS } from "../push";
import { disablePush, enablePush, pushPlace, pushState, subscribePush, testPush } from "../pushclient";
import { useStore } from "../store";

type Permission = NotificationPermission | "none";

/** what the app's shell, else the browser, lets this page do; "none" where
 *  a browser has no Notification at all, which is every plain-http page off
 *  localhost */
const permissionNow = (): Permission => noteState() ?? (typeof Notification === "undefined" ? "none" : Notification.permission);

/** asks the app's shell, else the browser, to let this page notify */
const askPermission = (): Promise<NotificationPermission> => (noteState() !== null ? askNotes() : Notification.requestPermission());

/** in an app whose shell names no notifications of its own */
export const APP_NONE = "This canopy app has no system notifications yet.";

/** in an app the person has not answered the system's prompt for */
export const APP_ASKED = "The system has no answer for canopy yet. Turn this off and on again and answer its prompt.";

/** The switch's words, and how long notices keep coming once the person has
 *  left. A phone has no tab, and its system stops an app that is not in
 *  front; the times are measured (docs/architecture.md, "Native apps"). */
export function awayWords(platform: AppPlatform | null, pushed = false): { label: string; stops: string | null } {
  if (platform === "ios") {
    return {
      label: "notify me when I leave canopy, and count what waits on its icon",
      stops: "iOS stops canopy about 30 seconds after you leave it. Nothing new reaches you after that until you open it again.",
    };
  }
  if (platform === "android") {
    return {
      label: "notify me when I leave canopy",
      stops: pushed
        ? "Android stops canopy about a minute after you leave it. From then on push brings you what waits."
        : "Android stops canopy about a minute after you leave it. Nothing new reaches you after that until you open it again, unless push is on.",
    };
  }
  return { label: "notify me while this tab is hidden, and count what waits in its title", stops: null };
}

/** why notifications cannot show, in a line, or null when they can (or the
 *  setting is off, when there is nothing to explain) */
function whyNot(on: boolean, permission: Permission): string | null {
  if (!on) return null;
  if (permission === "none") {
    // an app from before its shell had notifications, or on a system without them
    if (appInfo() !== null) return APP_NONE;
    return typeof window !== "undefined" && !window.isSecureContext
      ? "This page is on plain http, and browsers give notifications only to https or localhost. The tab title still counts what waits."
      : "This browser has no system notifications. The tab title still counts what waits.";
  }
  if (permission === "denied") {
    return noteState() !== null
      ? "The system blocks notifications for canopy. Allow them in the system's settings."
      : "The browser blocks notifications for this site. Allow them in its site settings; the tab title still counts what waits.";
  }
  if (permission === "default") return noteState() !== null ? APP_ASKED : PUSH_WORDS.asked;
  return null;
}

/** The device tab's notifications row. Turning either switch on asks the
 *  browser for permission, since a page may only ask in answer to a click.
 *  The second switch is web push (FR-042): the home backend pushes what
 *  waits on you to this browser when no page of yours is open. */
export function NotifyRow() {
  const on = useStore((s) => s.settings.notify);
  const pushOn = useStore((s) => s.settings.push);
  const setSetting = useStore((s) => s.setSetting);
  const [permission, setPermission] = useState<Permission>(permissionNow);
  // In the app the person can change the permission in the system's settings:
  // read it again on mount, and draw again whenever it changes.
  useEffect(() => {
    const stop = onNotesChanged(() => setPermission(permissionNow()));
    void refreshNotes();
    return stop;
  }, []);
  const why = whyNot(on, permission);
  // a test push is the admin's to send
  const mayTest = useStore((s) => !lacks(s.authByBackend[s.home], "admin"));
  const push = useSyncExternalStore(subscribePush, pushState);
  const pushWhy = pushWhyNot(pushPlace(pushOn, push));
  const subscribed = pushOn && push.mine !== null && pushWhy === null;
  const away = awayWords(appInfo()?.platform ?? null, subscribed);

  const toggle = (next: boolean) => {
    setSetting("notify", next);
    if (!next || permissionNow() !== "default") {
      setPermission(permissionNow());
      return;
    }
    void askPermission()
      .then(setPermission)
      .catch(() => setPermission(permissionNow()));
  };

  const togglePush = (next: boolean) => {
    setSetting("push", next);
    void (next ? enablePush() : disablePush()).then(() => setPermission(permissionNow()));
  };

  return (
    <section className="settings-row">
      <h3 className="panel-label">notifications</h3>
      <label className="settings-line">
        <input type="checkbox" checked={on} onChange={(e) => toggle(e.target.checked)} />
        {away.label}
      </label>
      <p className="settings-hint">
        A chat whose turn it is, an ask, a run that finished or failed. Only the main window notifies, so a pop-out never doubles one.
      </p>
      {away.stops && <p className="settings-hint">{away.stops}</p>}
      {why && <p className="settings-hint">{why}</p>}
      <label className="settings-line">
        <input type="checkbox" checked={pushOn} disabled={push.busy} onChange={(e) => togglePush(e.target.checked)} />
        push when {inApp() ? "canopy" : "the page"} is closed
      </label>
      <p className="settings-hint">
        A new ask, a run that failed, a branch sent back, a check that gave up, a trigger that needs you: the home backend pushes it to this {offersPush() ? "phone" : "browser"} when no page of yours is open. A push carries a title and a link, never a token.
        {offersPush() && " It goes through Google, which can read the title and the text. If canopy is also installed from the browser on this phone, turn push off there, or each one comes twice."}
      </p>
      {pushWhy && (
        <p className="settings-hint">
          {pushWhy}
          {pushWhy === PUSH_WORDS.stale && <> <button type="button" className="mini" disabled={push.busy} onClick={() => { void enablePush(true); }}>resubscribe</button></>}
        </p>
      )}
      {subscribed && push.mine && (
        <p className="settings-hint">
          Subscribed as {push.mine.device || "this device"} on {push.mine.backend}.{" "}
          {mayTest && <button type="button" className="mini" disabled={push.busy} onClick={() => { void testPush(); }}>send a test</button>}
          {push.tested && <> {push.tested}.</>}
        </p>
      )}
      {push.error && <p className="settings-hint error">{push.error}</p>}
    </section>
  );
}
