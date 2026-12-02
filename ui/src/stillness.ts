/**
 * Holds the page's endless animations still while its window is not the
 * one in use. A working run's sap and shimmer, a waiting mark's breath and
 * a sprout's pulse loop for as long as the state lasts, and each one keeps
 * the browser's GPU process and the Mac's WindowServer drawing 60 frames a
 * second, also in a window that sits in view behind another app. On
 * 2026-12-01, with an idle board of live runs open on the Mac, the GPU
 * process ran at 13–68% of a core and WindowServer at 30–47%; in a
 * headless shell one endless animation cost the compositor 6–7% of a core
 * and twelve of them about 30%.
 *
 * The page goes away when it is hidden, and when its window blurs and
 * `document.hasFocus()` agrees, which it does not while the focus is in a
 * frame inside the page (a preview, a diagram), so a click into one keeps
 * the page in use. It comes back when the window takes the focus, when the
 * page shows again with the focus, or at a key or a touch inside it. A
 * page that loads out of focus starts away.
 * Away, every endless animation pauses where it is, and one that starts
 * while away pauses as it starts; back, each plays on from where it
 * stopped. A finite one (a mark growing in, a sheet opening) plays
 * through either way, so nothing new waits for the focus to show. The
 * colours and words keep saying what each thing's state is; only the
 * motion stops. canopy sets `animation-play-state` nowhere, which matters:
 * once `pause()` or `play()` has run on a CSS animation, that property no
 * longer moves it.
 */

const endless = (a: Animation): boolean => a.effect?.getComputedTiming().iterations === Infinity;

export function holdStillWhenAway(doc: Document = document): () => void {
  const win = doc.defaultView;
  if (!win || typeof doc.getAnimations !== "function" || typeof doc.hasFocus !== "function") return () => {};
  const held = new Set<Animation>();
  let away = false;
  const holdAll = () => {
    for (const a of doc.getAnimations()) {
      if (a.playState !== "running" || !endless(a)) continue;
      a.pause();
      held.add(a);
    }
  };
  const setAway = (now: boolean) => {
    if (now === away) return;
    away = now;
    if (away) {
      holdAll();
      return;
    }
    // one whose element went, or whose rule did, was cancelled and stays so
    for (const a of held) if (a.playState === "paused") a.play();
    held.clear();
  };
  // several start in one frame (a card's marks), one sweep takes them all
  let sweep = false;
  const started = () => {
    if (!away || sweep) return;
    sweep = true;
    queueMicrotask(() => {
      sweep = false;
      if (away) holdAll();
    });
  };
  // at blur the focus may be on its way into a frame of the page's own
  let soon: ReturnType<typeof setTimeout> | undefined;
  const blurred = () => {
    clearTimeout(soon);
    soon = setTimeout(() => setAway(!doc.hasFocus()), 0);
  };
  const back = () => {
    clearTimeout(soon);
    setAway(false);
  };
  // a phone's browser coming back to the page need not send focus
  const shown = () => {
    clearTimeout(soon);
    if (doc.visibilityState === "hidden") setAway(true);
    else soon = setTimeout(() => setAway(!doc.hasFocus()), 0);
  };
  const used = () => {
    if (away) back();
  };
  win.addEventListener("blur", blurred);
  win.addEventListener("focus", back);
  doc.addEventListener("visibilitychange", shown);
  doc.addEventListener("animationstart", started, true);
  doc.addEventListener("pointerdown", used, true);
  doc.addEventListener("keydown", used, true);
  setAway(doc.visibilityState === "hidden" || !doc.hasFocus());
  return () => {
    clearTimeout(soon);
    win.removeEventListener("blur", blurred);
    win.removeEventListener("focus", back);
    doc.removeEventListener("visibilitychange", shown);
    doc.removeEventListener("animationstart", started, true);
    doc.removeEventListener("pointerdown", used, true);
    doc.removeEventListener("keydown", used, true);
    for (const a of held) if (a.playState === "paused") a.play();
    held.clear();
  };
}
