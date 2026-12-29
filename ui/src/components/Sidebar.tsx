import { memo, useMemo, useRef } from "react";
import { useShallow } from "zustand/react/shallow";
import { pickable } from "../flows";
import { onBox } from "../front";
import { peerWipCounts } from "../peers";
import { groupRepos, sectionKey } from "../grouping";
import { pickCount, pickState } from "../select";
import { boardChangedAt, boardFavorite, cardOf, folderIfShared, isFavorite, idText, multi, useStore, visibleCards, visibleRepos } from "../store";
import { backendOf } from "../registry";
import { GLYPH, stateOf } from "../util";
import { GroupHead, GroupSummary } from "./GroupHead";
import { WidgetGear, shareEntries, useGroupFolds, useZoom, zoomStyle } from "./Surface";
import { Tick } from "./SelectBar";
import type { Repo } from "../../../src/core/types";
import { kbKey } from "../kbfocus";
import { useKb } from "../kbring";
import { useOpenOf } from "./useOpenOf";
import { useStateOf } from "./useStateOf";

/** One row of the tree. In select mode it picks the repo like the card
 *  does, shift included, instead of opening it. */
const TreeItem = memo(function TreeItem({ repo }: { repo: Repo }) {
  const openRepo = useStore((s) => s.openRepo);
  const bringOnDouble = useStore((s) => s.bringOnDouble);
  const selecting = useStore((s) => s.selecting);
  const picked = useStore((s) => s.selected.includes(repo.id));
  const toggleSelected = useStore((s) => s.toggleSelected);
  const card = useStore((s) => (multi(s) ? cardOf(s, repo.id) : undefined));
  const folder = useStore((s) => folderIfShared(s, repo));
  const favorite = useStore((s) => isFavorite(s, repo.id));
  const canPick = pickable(repo);
  const state = stateOf(repo);
  // one key with its card, so the keyboard ring is on both (FR-023)
  const kb = useKb(kbKey("repo", repo.id));
  return (
    <button
      type="button"
      {...kb}
      className={`tree-item s-${state}${selecting && picked ? " picked" : ""}${selecting && !canPick ? " unpickable" : ""}`}
      role={selecting ? "checkbox" : undefined}
      aria-checked={selecting ? picked : undefined}
      aria-disabled={selecting && !canPick ? true : undefined}
      onClick={(e) => {
        if (selecting) toggleSelected(repo.id, e.shiftKey);
        // the second click of a double-click is the double-click's
        else if (e.detail <= 1) openRepo(repo.id, e);
      }}
      // a double-click brings the project to the front, as on its card
      onDoubleClick={(e) => {
        if (selecting || !onBox(e.target, e.currentTarget)) return;
        getSelection()?.removeAllRanges();
        bringOnDouble(repo.id);
      }}
      onAuxClick={(e) => {
        if (!selecting && e.button === 1) openRepo(repo.id, { metaKey: true });
      }}
      title={selecting && !canPick ? `${repo.name} cannot join a fleet` : idText(repo.id)}
    >
      {selecting && (
        <span className={`tick${picked ? " on" : ""}`} aria-hidden="true">
          {picked ? "✓" : ""}
        </span>
      )}
      <span className="glyph">{GLYPH[state]}</span>
      <span className="tree-name">{repo.name}</span>
      {folder && <span className="tree-folder">{folder}</span>}
      {favorite && (
        <span className="tree-star" title="A favorite">
          ★
        </span>
      )}
      {repo.host && <span className="host-tag">{repo.host}</span>}
      {repo.archived && (
        <span className="host-tag archived" title={repo.archived === "github" ? "archived on GitHub" : "archived in canopy"}>
          archived
        </span>
      )}
      {(repo.status?.files.length ?? 0) > 0 && (
        <span className="tree-n">{repo.status?.files.length}</span>
      )}
      {peerWipCounts(repo.peers).map((c) => (
        <span key={c.peer} className="tree-peer" title={c.title}>
          {c.text}
        </span>
      ))}
      {(repo.status?.ahead ?? 0) > 0 && (
        <span className="tree-ahead">↑{repo.status?.ahead}</span>
      )}
      {card && (
        <span className="tree-machines" title={`checked out on ${card.checkouts.map((c) => backendOf(c.id)).join(", ")}`}>
          {card.checkouts.map((c) => backendOf(c.id)).join(" ")}
        </span>
      )}
    </button>
  );
});

/** A tree heading's tick and count in select mode, the same `picked/total`
 *  the grid heading says. */
function TreePick({ label, ids, total }: { label: string; ids: string[]; total: number }) {
  const state = useStore((s) => pickState(s.selected, ids));
  const n = useStore((s) => pickCount(s.selected, ids));
  const pickGroup = useStore((s) => s.pickGroup);
  return (
    <>
      {ids.length > 0 && (
        <Tick
          state={state}
          label={state === "all" ? `Unpick every repo in ${label}` : `Pick every repo in ${label}`}
          onClick={() => pickGroup(ids)}
        />
      )}
      <span className="c-picked" title={`${n} of ${ids.length} picked`}>
        {n}/{total}
      </span>
    </>
  );
}

/** The repo tree: a column beside the cards, or with `drawer` the same tree
 *  sliding over the page where there is no room for the column. */
export function Sidebar({ drawer = false }: { drawer?: boolean }) {
  const repos = useStore(useShallow(visibleRepos));
  const setDrawer = useStore((s) => s.setDrawer);
  const cards = useStore(useShallow(visibleCards));
  const many = useStore(multi);
  const sort = useStore((s) => s.settings.sort);
  const collapsed = useStore((s) => s.collapsed);
  const toggleGroup = useStore((s) => s.toggleGroup);
  const selecting = useStore((s) => s.selecting);
  const box = useRef<HTMLElement>(null);
  const { zoom, entry: zoomEntry } = useZoom("sidebar");

  // the same `at` the grid groups by, so a heading means the same in both
  const stateOf = useStateOf(sort === "state");
  const openOf = useOpenOf(sort === "open");
  const groups = useMemo(
    () => groupRepos(
        repos,
        sort,
        undefined,
        many && cards.length > 0 ? boardChangedAt(useStore.getState()) : undefined,
        many && cards.length > 0 ? boardFavorite(useStore.getState()) : undefined,
        stateOf,
        openOf,
      ),
    [repos, cards, many, sort, stateOf, openOf],
  );
  // the groups showing, which the gear's and Alt+click's folds act on
  const shownKeys = groups.map((g) => sectionKey(sort, g.key));
  const folds = useGroupFolds(shownKeys);
  const foldGroups = useStore((s) => s.foldGroups);

  return (
    <aside
      ref={box}
      id="sidebar"
      className={`sidebar${drawer ? " drawer" : ""}${selecting ? " selecting" : ""}`}
      aria-label="Repository tree"
    >
      {drawer && (
        <div className="drawer-head">
          <span className="eyebrow">repos · {repos.length}</span>
          <button type="button" className="icon-btn" aria-label="Close the repo tree" title="Close (Esc)" onClick={() => setDrawer(false)}>
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" aria-hidden="true">
              <path d="M6 6l12 12M18 6 6 18" />
            </svg>
          </button>
        </div>
      )}
      {groups.map(({ key, label, hint, repos: members }, i) => {
        const id = sectionKey(sort, key);
        const open = !collapsed.includes(id);
        return (
          <section key={key} className="tree-group">
            <GroupHead
              className="tree-head"
              label={label}
              hint={hint}
              open={open}
              onToggle={() => toggleGroup(id)}
              onToggleAll={() => foldGroups(shownKeys, open)}
            >
              {i === 0 && (
                <WidgetGear
                  label="the repo tree"
                  what="repo tree"
                  zoom={zoomEntry}
                  extra={folds}
                  share={shareEntries({ el: () => box.current, label: "repos" })}
                />
              )}
              <span className="tree-counts">
                {selecting ? (
                  <TreePick label={label} ids={members.filter(pickable).map((r) => r.id)} total={members.length} />
                ) : (
                  <>
                    <GroupSummary repos={members} compact />
                    <span>{members.length}</span>
                  </>
                )}
              </span>
            </GroupHead>
            {open && (
              <ul className="tree-list" style={zoomStyle(zoom)}>
                {members.map((r) => (
                  <li key={r.id}>
                    <TreeItem repo={r} />
                  </li>
                ))}
              </ul>
            )}
          </section>
        );
      })}
      {groups.length === 0 && (
        <p className="empty">
          Nothing matches. Clear the filters or turn off "needs attention".
        </p>
      )}
    </aside>
  );
}
