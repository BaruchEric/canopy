/* The device tab's row about the canopy app this page runs in (FR-093):
   which system the app is on, and the way to the app's own backends screen.
   A desktop app also opens that screen from its menu bar item. A phone has
   no such item, so this row is its only way there. The row is not drawn in
   a browser. */

import { appInfo, has, showBackends, type AppPlatform } from "../appshell";

const SYSTEMS: Record<AppPlatform, string> = { macos: "a Mac", windows: "Windows", linux: "Linux", android: "Android", ios: "an iPhone or iPad" };

/** what the row says about an app on this system */
export const appWords = (platform: AppPlatform): string => `This page runs in the canopy app on ${SYSTEMS[platform]}. The app keeps its own list of backends.`;

export function AppRow() {
  const info = appInfo();
  if (!info) return null;
  return (
    <section className="settings-row">
      <h3 className="panel-label">canopy app</h3>
      <p className="settings-hint">{appWords(info.platform)}</p>
      {has("show_backends") && (
        <button type="button" className="mini" title="Open the app's own screen, where you add, open and remove backends" onClick={showBackends}>
          backends
        </button>
      )}
    </section>
  );
}
