import { useEffect, useRef, useState } from "react";
import { useStore } from "../store";
import { originOf, readToken, tokenHeaders } from "../callerToken";
import { WidgetGear, shareEntries, useZoom } from "./Surface";

declare global {
  interface Window {
    /** The token this page holds for an origin, for the Library's frame
     *  (lib/devhub/bridge.js). Inside the app the page's tokens are in the
     *  shell's store, where the frame cannot read them. It is here while the
     *  Library is on the page, and it answers for the page's own origin only. */
    canopyTokenFor?: (origin: string) => string | null;
  }
}

export function Library({ ports, project, onRepo, onPorts }: {
  ports: boolean;
  project: string | null;
  onRepo: (id: string) => void;
  onPorts: () => void;
}) {
  const root = useStore((s) => s.root);
  const [ready, setReady] = useState(false);
  const [error, setError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const [refreshing, setRefreshing] = useState(false);
  const [revision, setRevision] = useState(0);
  const frame = useRef<HTMLIFrameElement>(null);
  const { zoom, entry: zoomEntry } = useZoom("library");
  // the library is a page of its own, same origin: zoom its root, since css
  // zoom on the iframe would size the frame as well as what is in it. Its
  // sizes are the engine's fixed px, so the screen's --ui has to come in here.
  const zoomFrame = () => {
    const root = frame.current?.contentDocument?.documentElement;
    if (!root) return;
    const scale = zoom * (Number(getComputedStyle(document.documentElement).getPropertyValue("--ui")) || 1);
    root.style.zoom = scale === 1 ? "" : String(scale);
  };
  useEffect(zoomFrame);
  useEffect(() => {
    const tokenFor = (origin: string): string | null => (origin === location.origin ? readToken(origin) : null);
    window.canopyTokenFor = tokenFor;
    return () => {
      if (window.canopyTokenFor === tokenFor) delete window.canopyTokenFor;
    };
  }, []);
  useEffect(() => {
    const controller = new AbortController();
    setReady(false);
    setError("");
    void fetch("/api/library", { signal: controller.signal, headers: tokenHeaders(originOf("")) }).then(async (response) => {
      const result = await response.json() as { error?: string };
      if (!response.ok) throw new Error(result.error || "Could not load library");
      setReady(true);
    }).catch((err: unknown) => {
      if (!controller.signal.aborted) setError(err instanceof Error ? err.message : String(err));
    });
    return () => controller.abort();
  }, [attempt]);
  useEffect(() => {
    const receive = (event: MessageEvent) => {
      const frame = document.querySelector<HTMLIFrameElement>(".library-frame");
      if (event.origin !== location.origin || event.source !== frame?.contentWindow) return;
      const data = event.data as { type?: string; path?: string } | null;
      if (data?.type === "canopy:ports") { onPorts(); return; }
      if (data?.type !== "canopy:open-repo" || typeof data.path !== "string") return;
      const repo = useStore.getState().repos.find((r) => r.path === data.path);
      if (repo) onRepo(repo.id);
      else setError("This project is outside the current Git scan. Rescan the cockpit to add it.");
    };
    window.addEventListener("message", receive);
    return () => window.removeEventListener("message", receive);
  }, [onRepo, onPorts]);
  const refresh = async () => {
    setRefreshing(true);
    setError("");
    try {
      // a write to the Library engine needs admin: the page token rides along
      const response = await fetch("/library/refresh", { method: "POST", headers: tokenHeaders(originOf("")) });
      if (!response.ok) {
        const result = await response.json() as { error?: string };
        throw new Error(result.error || "Refresh failed");
      }
      setRevision((n) => n + 1);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setRefreshing(false);
    }
  };
  return <section className="library-view" aria-label={ports ? "Ports and dev servers" : "Project library"}>
    <div className="library-toolbar">
      <span title={root}>{root}</span>
      <span className="library-hint">{ports ? "Dev servers and port assignments" : "Projects, references, tags, notes and relations"}</span>
      <button type="button" className="mini" disabled={!ready || refreshing} onClick={() => void refresh()}>
        {refreshing ? "refreshing…" : "refresh library"}
      </button>
      <WidgetGear
        // one zoom for both: the ports are a page of the library
        label={ports ? "the ports" : "the library"}
        what={ports ? "ports" : "library"}
        zoom={zoomEntry}
        share={shareEntries({
          el: () => frame.current?.contentDocument?.body ?? null,
          label: ports ? "ports" : "library",
          copy: () => frame.current?.contentDocument?.body.innerText ?? "",
          noCapture: "the library is a page of its own, which a capture cannot see into",
        })}
      />
    </div>
    {error && <div className="library-message" role="alert">{error} <button type="button" className="mini" onClick={() => setAttempt(n => n + 1)}>retry</button></div>}
    {!ready && !error && <div className="loading" role="status">Loading library and scanning projects…</div>}
    {ready && <iframe ref={frame} onLoad={zoomFrame} key={`${revision}:${ports}:${project}`} className="library-frame"
      title={ports ? "Canopy ports and dev servers" : "Canopy project library"}
      src={`/library/${ports ? "ports" : ""}${project ? `?project=${encodeURIComponent(project)}` : ""}`} />}
  </section>;
}
