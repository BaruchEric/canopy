import { agentName, allAgents } from "../allagents";
import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { CSSProperties, DragEvent, KeyboardEvent, PointerEvent as ReactPointerEvent, ReactNode, RefObject } from "react";
import { api, staleOf } from "../api";
import {
  FILE_COL_INFO,
  defaultDir,
  filterFiles,
  groupByFolder,
  markOf,
  moveCol,
  sortFiles,
  stagingOf,
  type FileCol,
  type FileView,
} from "../files";
import { peerable, peerWipCounts } from "../peers";
import { useShallow } from "zustand/react/shallow";
import {
  PANEL,
  activeFlowFor,
  capsFor,
  cardOf,
  connOf,
  flowFor,
  idParts,
  idText,
  multi,
  runFor,
  runsFor,
  sectionsFor,
  takeWords,
  tasksOf,
  useStore,
  dockless,
  dockShapeOf,
  waitingCount,
} from "../store";
import { WAITING_GLYPH, WAITING_GROUPS, WAITING_PANEL, isWaitingPanel } from "../waiting";
import { CLI_GLYPH, CLI_NAME, CLI_PANEL, isCliPanel } from "../cli";
import { HEALTH_GLYPH, HEALTH_NAME, HEALTH_PANEL, isHealthPanel } from "../health";
import { AGENT_GLYPH, cardOfPanel, isAgentPanel } from "../agentpanel";
import { ITEM_GLYPH, isPopupPanel, isReservedPanel, isRunPanel, itemOfPanel, popupOfPanel, runOfPanel } from "../itempanel";
import { Console } from "./RunSheet";
import { PopupTabView } from "./PopupTab";
import { tabEntries } from "./PopGrip";
import { machineOf } from "../agentcards";
import { AgentScreen, AskHere, pageIds, useAgentCard, useShellProbe } from "./AgentFocus";
import { AgentActions, useNow } from "./Registry";
import { HealthList, HealthSection } from "./Health";
import { LandingSection } from "./Landing";
import { TreesSection } from "./Trees";
import { CliBody } from "./CommandLine";
import { WaitingBody } from "./Waiting";
import { benchHolds, benchIs, benchSolo, onBox } from "../front";
import { devTask } from "../tasks";
import { devState } from "../guided";
import { BenchBar, BenchSeams, type BenchPane } from "./Bench";
import { PHONE, useBenchOne, useMedia } from "../media";
import { stableOrder } from "../dock";
import { clipBox, columnVar, dropTarget, gearDrops, gridOf, gridTemplate, placements, resizeSeam, rowsTemplate, seamDrag, seamLabel, seamRange, seamStart, stepPanel, stripDrop, zoneRect, type Arrangement, type Box, type DockLayout, type Drop, type GridPlan, type StripDrop, type TabBox } from "../grid";
import { PAN_SLOP, overflowsX, snapTo, wheelTake } from "../carousel";
import { dragStep, TOUCH_HOLD, type DragInput, type DragPhase } from "../drag";
import { showingAt } from "../swiperow";
import { backendOf, homeName, isHome } from "../registry";
import { useLacks } from "../useLacks";
import { driftLine, driftReport } from "../triggers";
import { openView } from "../clirun";
import { kbKey, triggerKbId } from "../kbfocus";
import { kbRingTo } from "./KbFocus";
import { signinUrl } from "../backends";
import { IdLabel } from "./IdLabel";
import { AgentFix } from "./AgentFix";
import { DropStale } from "./DropStale";
import { fixMove, type FixMove } from "../fixit";
import type { StaleOffer } from "../../../src/core/stalecopy";
import { ago, GLYPH, lockedIndex, stateOf } from "../util";
import { seamTag, shareWord } from "../seamtag";
import { ClaudeSection } from "./Claude";
import { LaunchSection } from "./Launch";
import { TasksSection } from "./Tasks";
import { AgentsSection } from "./Registry";
import { PreviewSection } from "./Preview";
import { MapSection } from "./Map";
import { FinderSection } from "./Finder";
import { GuidedPanel } from "./Guided";
import { Tour } from "./Tour";
import { CommitRow } from "./Commit";
import { DiffView } from "./DiffView";
import { ReviewNotesStrip } from "./ReviewNotes";
import { takesNotes, WORKING_TREE } from "../reviewnotes";
import { baseName, branchText, changesHead, pushText, worktreeText, type HeadPart } from "../elsewhere";
import { ElsewhereChips, PeerChips, Pulls, RemoteTipChip } from "./RemoteTip";
import { RepoLink } from "./RepoLink";
import { Star } from "./Star";
import { RepoMenu } from "./RepoMenu";
import { PaneSeam } from "./PaneSeam";
import { Resizer } from "./Resizer";
import { FlowChip, RunChip } from "./RunChip";
import { TaskChip } from "./Tasks";
import { NoteChip } from "./Notes";
import { SearchSection } from "./Search";
import { PanelShells } from "./TermDock";
import { Gear, type GearEntry } from "./Gear";
import {
  FocusBackdrop,
  PanelRail,
  Section,
  useLeaveOnEscape,
  modeEntries,
  shareEntries,
  useSectionClosed,
  useZoom,
  zoomStyle,
  type PanelRailContext,
} from "./Surface";
import { Icon, type IconName } from "./Icon";
import { SECTION_WORD, foldKeys, moveSection, toggleHidden, type SectionKey, type SurfaceMode } from "../surface";
import { POPUP_WORD, sectionApplies, tabbedKeys, type TabRef } from "../sectiontabs";
import { openElsewhere, soloUrl } from "../routes";
import { enterFull, fullWord, leaveFull, lockEscape, unlockKeys, useFullscreenExit } from "../fullscreen";
import { copyText } from "../share";
import {
  OPENER_IDS,
  type ElsewhereDetail,
  type LogEntry,
  type OpenerId,
  type PushAccess,
  type Repo,
  type RepoFile,
  type SpecHalf,
  type SpecState,
} from "../../../src/core/types";
import { SPEC_TONE, SPEC_WORDS } from "../../../src/core/treelines";
import { isTreeCard } from "../../../src/core/treewords";
import { runRepoName } from "../goals";
import { runPanelLabel } from "../runs";
import { Shimmer } from "./Shimmer";

/** the tool each opener shows as along a panel's action row */
const OPENER_ICON: Record<OpenerId, IconName> = {
  kitty: "window",
  terminal: "terminal",
  code: "code",
  finder: "folder",
  agent: "spark",
  herdr: "herd",
};

/** The width of each column, in the order the settings put them. The
 *  checkbox is always the first track. */
function colTemplate(cols: FileCol[]): string {
  const width: Record<FileCol, string> = {
    mark: "auto",
    file: "minmax(6em, 1fr)",
    time: "auto",
  };
  return ["auto", ...cols.map((c) => width[c])].join(" ");
}

function FileRow({
  repo,
  file,
  cols,
  label,
  onError,
}: {
  repo: Repo;
  file: RepoFile;
  cols: FileCol[];
  /** what the file cell says: the whole path, or the name under a folder heading */
  label: string;
  onError: (message: string, move?: FixMove) => void;
}) {
  const [diff, setDiff] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const reads = useLacks(repo.id, "operate");
  const { staged, split } = stagingOf(file);
  const marker = markOf(file);

  // Re-fetch on every open: the cached text goes stale as soon as the file is
  // edited or its staged/untracked state changes.
  const toggleDiff = async () => {
    if (open) {
      setOpen(false);
      return;
    }
    try {
      const [r, rest] = await Promise.all([
        api.diff(repo.id, file.path, staged, file.untracked),
        split ? api.diff(repo.id, file.path, false, false) : null,
      ]);
      setDiff(rest ? [r.diff, rest.diff].filter((d) => d.trim()).join("\n") : r.diff);
      setOpen(true);
    } catch (err) {
      onError(String(err instanceof Error ? err.message : err));
    }
  };

  const toggleStage = async () => {
    try {
      // a rename's old path goes on or off the index with it; a copy's
      // source is a file of its own and stays as it is
      const renamed = file.index === "R" || file.worktree === "R";
      await api.stage(repo.id, file.path, staged, renamed ? file.orig : undefined);
    } catch (err) {
      onError(String(err instanceof Error ? err.message : err), "stage");
    }
  };

  return (
    <li className={`file${file.conflicted ? " conflicted" : ""}`} data-git-path={file.path} data-git-orig={file.orig}>
      <div className="file-row">
        <input
          type="checkbox"
          title={reads ? (staged ? "Staged" : "Not staged") : staged ? "Unstage" : "Stage"}
          checked={staged}
          disabled={file.conflicted || reads}
          onChange={() => void toggleStage()}
        />
        {cols.map((col) => {
          switch (col) {
            case "mark":
              return (
                <span key={col} className={`mark m-${marker}`}>
                  {marker}
                </span>
              );
            case "file":
              return (
                <button
                  key={col}
                  type="button"
                  className="file-name"
                  aria-expanded={open}
                  onClick={() => void toggleDiff()}
                  title={file.orig ? `${file.orig} → ${file.path}` : file.path}
                >
                  {label}
                </button>
              );
            case "time":
              return (
                <span
                  key={col}
                  className="file-time"
                  title={
                    file.mtime === undefined
                      ? "not on disk"
                      : new Date(file.mtime * 1000).toLocaleString()
                  }
                >
                  {ago(file.mtime)}
                </span>
              );
          }
        })}
      </div>
      {open && diff !== null && (
        <DiffView diff={diff} note={takesNotes(repo) ? { repoId: repo.id, path: file.path, where: WORKING_TREE } : undefined} />
      )}
    </li>
  );
}

/** the title on the gear's two dock arrangements: each regroups the dock */
const ARRANGE_TITLE = "puts every open panel in this arrangement";
/** the same from a split grid, which neither arrangement keeps */
const UNSPLIT_TITLE = "puts every open panel in this arrangement; the split cells and stacked tabs do not come back";
/** the title on the third entry, lit while the dock is a split grid */
const GRID_TITLE = "split by hand, a panel dragged onto another's edge or middle; picking this keeps every split";

/** The gear's layout radio (FR-007): side by side or as tabs, lit by the
 *  shape the dock has (`dockShapeOf`), and while the dock is a grid split
 *  by hand a third entry, lit, that keeps it. From the grid either of the
 *  other two regroups every panel, and its title says the splits go. */
function useArrangeEntries(): GearEntry[] {
  const flat = useMedia(PHONE);
  const shape = useStore((s) => dockShapeOf(s, flat));
  const arrangeDock = useStore((s) => s.arrangeDock);
  const grid = shape === "grid";
  const title = grid ? UNSPLIT_TITLE : ARRANGE_TITLE;
  const pick = (into: Arrangement) => () => arrangeDock(into, { byShape: !flat });
  return [
    { type: "item", label: "panels side by side", on: shape === "columns", run: pick("columns"), title },
    { type: "item", label: "panels as tabs", on: shape === "tabs", run: pick("tabs"), title },
    ...(grid ? [{ type: "item", label: "panels in a split grid", on: true, run: () => undefined, title: GRID_TITLE } satisfies GearEntry] : []),
  ];
}

const VIEWS: readonly { value: FileView; label: string }[] = [
  { value: "list", label: "every file in one list" },
  { value: "folders", label: "files under their folders" },
];

/** The changes list: a filter box, a header row whose buttons sort (click)
 *  and reorder (drag, or Alt with an arrow key), then the rows. Column order
 *  and sort are per-browser settings, so every panel agrees. */
function ChangesList({
  repo,
  files,
  onError,
}: {
  repo: Repo;
  files: RepoFile[];
  onError: (message: string, move?: FixMove) => void;
}) {
  const cols = useStore((s) => s.settings.fileCols);
  const sort = useStore((s) => s.settings.fileSort);
  const setSetting = useStore((s) => s.setSetting);
  const view = useStore((s) => s.settings.fileView);
  const [query, setQuery] = useState("");
  const [dragging, setDragging] = useState<FileCol | null>(null);

  const shown = useMemo(
    () => sortFiles(filterFiles(files, query), sort),
    [files, query, sort],
  );
  const groups = useMemo(
    () => (view === "folders" ? groupByFolder(shown) : null),
    [view, shown],
  );

  const sortBy = (col: FileCol) =>
    setSetting(
      "fileSort",
      sort.col === col
        ? { col, dir: sort.dir === "asc" ? "desc" : "asc" }
        : { col, dir: defaultDir(col) },
    );

  const move = (from: FileCol, to: FileCol) => {
    const next = moveCol(cols, from, to);
    if (next !== cols) setSetting("fileCols", next);
  };

  const onDrop = (e: DragEvent, to: FileCol) => {
    e.preventDefault();
    if (dragging) move(dragging, to);
    setDragging(null);
  };

  // Alt+arrow swaps the column with its neighbour, for keyboards and for
  // anyone who would rather not drag.
  const onKey = (e: KeyboardEvent, col: FileCol) => {
    if (!e.altKey || (e.key !== "ArrowLeft" && e.key !== "ArrowRight")) return;
    e.preventDefault();
    const i = cols.indexOf(col);
    const to = cols[e.key === "ArrowLeft" ? i - 1 : i + 1];
    if (to) move(col, to);
  };

  const arrow = sort.dir === "asc" ? "↑" : "↓";

  return (
    <div
      className="changes"
      style={{ "--file-cols": colTemplate(cols) } as CSSProperties}
    >
      <div className="changes-tools">
        <input
          className="file-filter"
          type="search"
          placeholder="filter files"
          aria-label="Filter changed files"
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
        {query && (
          <span className="changes-count">
            {shown.length} of {files.length}
          </span>
        )}
      </div>
      <div className="file-table">
        <div className="file-head" role="row">
          <span />
          {cols.map((col) => (
            <button
              key={col}
              type="button"
              className={`file-col${sort.col === col ? " sorted" : ""}${dragging === col ? " dragging" : ""}`}
              title={`${FILE_COL_INFO[col].title}. Click to sort, drag or Alt+arrow to move.`}
              aria-sort={
                sort.col === col
                  ? sort.dir === "asc"
                    ? "ascending"
                    : "descending"
                  : undefined
              }
              draggable
              onClick={() => sortBy(col)}
              onKeyDown={(e) => onKey(e, col)}
              onDragStart={(e) => {
                e.dataTransfer.effectAllowed = "move";
                setDragging(col);
              }}
              onDragEnd={() => setDragging(null)}
              onDragOver={(e) => {
                if (dragging) e.preventDefault();
              }}
              onDrop={(e) => onDrop(e, col)}
            >
              {FILE_COL_INFO[col].label || "•"}
              {sort.col === col && <span className="sort-arrow">{arrow}</span>}
            </button>
          ))}
        </div>
        {shown.length === 0 ? (
          <p className="panel-clean">No file matches.</p>
        ) : (
          <ul className="files">
            {groups
              ? groups.map((g) => (
                  <Fragment key={g.folder}>
                    <li className="file-folder" title={g.folder || "repo root"}>
                      <span className="folder-name">{g.folder || "/"}</span>
                      <span className="folder-count">{g.files.length}</span>
                    </li>
                    {g.files.map((f) => (
                      <FileRow
                        key={f.path}
                        repo={repo}
                        file={f}
                        cols={cols}
                        label={f.path.slice(g.folder ? g.folder.length + 1 : 0)}
                        onError={onError}
                      />
                    ))}
                  </Fragment>
                ))
              : shown.map((f) => (
                  <FileRow
                    key={f.path}
                    repo={repo}
                    file={f}
                    cols={cols}
                    label={f.path}
                    onError={onError}
                  />
                ))}
          </ul>
        )}
      </div>
    </div>
  );
}

function WorkspaceMenu({
  repo,
  onError,
}: {
  repo: Repo;
  onError: (message: string) => void;
}) {
  const workspaces = useStore((s) => s.workspaces);
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");

  const report = (err: unknown) =>
    onError(String(err instanceof Error ? err.message : err));

  const add = async (ws: string) => {
    try {
      await api.wsAdd(ws, [repo.id]);
      setOpen(false);
      setName("");
    } catch (err) {
      report(err);
    }
  };
  const remove = async (ws: string) => {
    try {
      await api.wsRemove(ws, repo.id);
    } catch (err) {
      report(err);
    }
  };
  const memberOf = workspaces.filter((w) => w.repos.includes(repo.path));

  return (
    <span className="ws-menu">
      <button
        type="button"
        className={memberOf.length > 0 ? "tool tool-word" : "tool"}
        onClick={() => setOpen(!open)}
        aria-expanded={open}
        aria-label={memberOf.length > 0 ? `In workspace ${memberOf.map((w) => w.name).join(", ")}` : "Add to workspace"}
        title={memberOf.length > 0 ? "The workspaces this repo is in" : "Add to workspace"}
      >
        <Icon name="layers" />
        {memberOf.length > 0 && <span>{memberOf.map((w) => w.name).join(", ")}</span>}
      </button>
      {open && (
        <span className="ws-pop">
          {workspaces.map((w) =>
            w.repos.includes(repo.path) ? (
              <button
                key={w.name}
                type="button"
                className="mini"
                onClick={() => void remove(w.name)}
              >
                − {w.name}
              </button>
            ) : (
              <button
                key={w.name}
                type="button"
                className="mini"
                onClick={() => void add(w.name)}
              >
                + {w.name}
              </button>
            ),
          )}
          <span className="ws-new">
            <input
              type="text"
              placeholder="new workspace"
              value={name}
              onChange={(e) => setName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && name.trim()) void add(name.trim());
              }}
            />
          </span>
        </span>
      )}
    </span>
  );
}

type DrillAt = { worktree: string } | { branch: string };

/** One changed entry in a drilled worktree: a click shows its diff there,
 *  staged and unstaged together the way the changes list does. An untracked
 *  folder (the count reads them whole) has no diff of its own. */
function WorktreeFile({ repo, worktree, file, stamp }: { repo: Repo; worktree: string; file: RepoFile; stamp: string }) {
  const [diff, setDiff] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const { staged, split } = stagingOf(file);
  const folder = file.path.endsWith("/");

  useEffect(() => {
    if (!open) return;
    let live = true;
    Promise.all([
      api.diff(repo.id, file.path, staged, file.untracked, worktree),
      split ? api.diff(repo.id, file.path, false, false, worktree) : null,
    ])
      .then(([r, rest]) => {
        if (!live) return;
        setError(null);
        setDiff(rest ? [r.diff, rest.diff].filter((d) => d.trim()).join("\n") : r.diff);
      })
      .catch((err: unknown) => {
        if (live) setError(String(err instanceof Error ? err.message : err));
      });
    return () => {
      live = false;
    };
  }, [open, repo.id, file.path, file.untracked, staged, split, worktree, stamp]);

  return (
    <li className="worktree-file" title={file.orig ? `${file.orig} → ${file.path}` : file.path}>
      <div className="worktree-file-row">
        <span className="peer-path-mark">{markOf(file)}</span>
        {folder ? (
          <span className="peer-path-name">{file.path}</span>
        ) : (
          <button type="button" className="peer-path-name elsewhere-drill" aria-expanded={open} onClick={() => setOpen(!open)}>
            {file.path}
          </button>
        )}
      </div>
      {open && error && <p className="panel-error">{error}</p>}
      {open && diff !== null && <DiffView diff={diff} />}
    </li>
  );
}

/**
 * One worktree's or branch's work, under its row once clicked: a
 * worktree's changed entries, then the commits on its branch that this
 * checkout lacks, each opening in place the way History's do (the commits
 * share this repo's objects). Read again whenever the row's own counts or
 * the repo move.
 */
function ElsewhereDrill({ repo, at, stamp }: { repo: Repo; at: DrillAt; stamp: string }) {
  const updatedAt = useStore((s) => s.updatedAt[repo.id]);
  const [detail, setDetail] = useState<ElsewhereDetail | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [drilled, setDrilled] = useState<string | null>(null);
  const worktree = "worktree" in at ? at.worktree : null;
  const branch = "branch" in at ? at.branch : null;

  useEffect(() => {
    let live = true;
    setError(null);
    api
      .elsewhere(repo.id, worktree !== null ? { worktree } : { branch: branch ?? "" })
      .then((d) => {
        if (live) setDetail(d);
      })
      .catch((e: unknown) => {
        if (live) setError(e instanceof Error ? e.message : String(e));
      });
    return () => {
      live = false;
    };
  }, [repo.id, worktree, branch, stamp, updatedAt]);

  if (error) return <p className="panel-error elsewhere-drilled">{error}</p>;
  if (!detail) return <p className="panel-clean elsewhere-drilled">Reading…</p>;
  if (detail.files.length === 0 && detail.commits.length === 0) {
    return <p className="panel-clean elsewhere-drilled">Nothing waiting here now.</p>;
  }
  return (
    <div className="elsewhere-drilled">
      {detail.files.length > 0 && worktree !== null && (
        <ul className="peer-paths">
          {detail.files.map((f) => (
            <WorktreeFile key={f.path} repo={repo} worktree={worktree} file={f} stamp={`${stamp}:${updatedAt ?? ""}`} />
          ))}
        </ul>
      )}
      {detail.commits.length > 0 && (
        <ul className="log peers-drill">
          {detail.commits.map((c) => (
            <CommitRow
              key={c.hash}
              repo={repo}
              hash={c.hash}
              subject={c.subject}
              meta={`${c.author} · ${c.when}`}
              open={drilled === c.hash}
              onToggle={() => setDrilled(drilled === c.hash ? null : c.hash)}
            />
          ))}
        </ul>
      )}
      {detail.more > 0 && <p className="panel-clean">and {detail.more} more</p>}
    </div>
  );
}

/**
 * What the repo holds outside this checkout, a row each: a linked worktree
 * with work in it, an unmerged branch checked out nowhere, the stash. A
 * click on a worktree or branch drills into its files and commits, one at
 * a time; a worktree that is a card of its own also opens that card's panel.
 */
function ElsewhereList({ repo }: { repo: Repo }) {
  useNow();
  const e = repo.status?.elsewhere;
  const here = repo.status?.branch || "HEAD";
  const cards = useStore((s) => s.repos);
  const openPanel = useStore((s) => s.openPanel);
  const [drilled, setDrilled] = useState<string | null>(null);
  if (!e) return null;
  const toggle = (key: string) => setDrilled(drilled === key ? null : key);
  return (
    <>
      {e.worktrees.map((w) => {
        const card = cards.find((r) => r.path === w.path);
        const key = `wt:${w.path}`;
        return (
          <Fragment key={key}>
            <div className="peers-row">
              <button
                type="button"
                className="peers-text elsewhere-worktree elsewhere-drill"
                title={`${worktreeText(w, here)}. Click for its files and commits.`}
                aria-expanded={drilled === key}
                onClick={() => toggle(key)}
              >
                {drilled === key ? "▾" : "▸"} ⧉ {w.branch ?? "detached"} · {baseName(w.path)}
                {w.files > 0 && ` · ${w.files} changed`}
                {w.unmerged > 0 && ` · ${w.unmerged} unmerged`}
              </button>
              <span
                className="file-time"
                title={w.at === undefined ? "Last activity unavailable" : `Last file change or commit: ${new Date(w.at * 1000).toLocaleString()}`}
              >
                {ago(w.at)}
              </span>
              {card && (
                <button type="button" className="mini" onClick={() => openPanel(card.id)}>
                  open
                </button>
              )}
            </div>
            {drilled === key && <ElsewhereDrill repo={repo} at={{ worktree: w.path }} stamp={`${w.files}:${w.unmerged}:${w.at ?? ""}`} />}
          </Fragment>
        );
      })}
      {e.branches.map((b) => {
        const key = `br:${b.name}`;
        return (
          <Fragment key={key}>
            <div className="peers-row">
              <button
                type="button"
                className="peers-text elsewhere-branch elsewhere-drill"
                title={`${branchText(b, here)}. Click for its commits.`}
                aria-expanded={drilled === key}
                onClick={() => toggle(key)}
              >
                {drilled === key ? "▾" : "▸"} ⑂ {b.name}
                {b.unmerged !== undefined && ` · ${b.unmerged} unmerged`} · {pushText(b)} · {ago(b.at)}
              </button>
            </div>
            {drilled === key && <ElsewhereDrill repo={repo} at={{ branch: b.name }} stamp={`${b.at}:${b.unmerged ?? ""}`} />}
          </Fragment>
        );
      })}
      {e.stash && (
        <div className="peers-row">
          <span className="peers-text elsewhere-stash" title={e.stash.subject}>
            ≡ {e.stash.count} stashed · newest {ago(e.stash.at)}: {e.stash.subject}
          </span>
        </div>
      )}
    </>
  );
}

/**
 * Each peer's uncommitted work on this repo, a row per WIP with take and
 * view. The peers section lists it among what the peers have; the changes
 * section lists it under this checkout's own files, with the paths shown,
 * so a clean tree here still says what is waiting on another machine.
 */
function PeerWipList({ repo, paths = false }: { repo: Repo; paths?: boolean }) {
  const takeWip = useStore((s) => s.takeWip);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [took, setTook] = useState<string | null>(null);
  // One WIP's commit drill open at a time, by hash, the way History does.
  const [drilled, setDrilled] = useState<string | null>(null);
  const wip = repo.peers?.wip ?? [];
  if (wip.length === 0) return took ? <p className="panel-hint">{took}</p> : null;

  const take = (peer: string, branch: string, hash: string) => {
    setBusy(hash);
    setError(null);
    setTook(null);
    takeWip(repo.id, peer, branch)
      .then((got) => setTook(takeWords(got)))
      .catch((err: unknown) => setError(String(err instanceof Error ? err.message : err)))
      .finally(() => setBusy(null));
  };

  return (
    <>
      {error && (
        <p className="panel-error">
          {error}
          <span className="note-acts">
            <AgentFix repoId={repo.id} move="take" text={error} />
          </span>
        </p>
      )}
      {took && <p className="panel-hint">{took}</p>}
      {wip.map((w) => {
        const listed = w.paths ?? [];
        return (
          <Fragment key={`wip:${w.peer}:${w.branch}:${w.hash}`}>
            <div className="peers-row">
              <span className="peers-text peer-wip" title={`uncommitted on ${w.peer}, snapshot ${ago(w.at / 1000)}`}>
                {paths
                  ? `on ${w.peer} · ${w.branch} · ${w.files} file${w.files === 1 ? "" : "s"} · ${ago(w.at / 1000)}`
                  : `WIP on ${w.peer} · ${w.branch} · ${w.files} files`}
              </span>
              <button
                type="button"
                className="mini"
                disabled={busy !== null}
                onClick={() => take(w.peer, w.branch, w.hash)}
              >
                {busy === w.hash ? "taking…" : "take"}
              </button>
              <button
                type="button"
                className="mini"
                onClick={() => setDrilled(drilled === w.hash ? null : w.hash)}
              >
                {drilled === w.hash ? "hide" : "view"}
              </button>
            </div>
            {paths && listed.length > 0 && drilled !== w.hash && (
              <ul className="peer-paths">
                {listed.map((f) => (
                  <li key={f.path} title={f.path}>
                    <span className="peer-path-mark">{f.status}</span>
                    <span className="peer-path-name">{f.path}</span>
                  </li>
                ))}
                {w.files > listed.length && <li className="peer-path-more">and {w.files - listed.length} more</li>}
              </ul>
            )}
            {drilled === w.hash && (
              <ul className="log peers-drill">
                <CommitRow
                  repo={repo}
                  hash={w.hash}
                  subject={`WIP on ${w.branch}`}
                  meta={`${w.peer} · ${ago(w.at / 1000)}`}
                  open
                  onToggle={() => setDrilled(null)}
                />
              </ul>
            )}
          </Fragment>
        );
      })}
    </>
  );
}

/**
 * What this repo's peers know that this checkout does not: a peer's
 * uncommitted work to take, a branch that diverged, or a branch that
 * exists only on a peer. Folded by default, and only shown at all when
 * the backend has peer sync on (dry or live) — off means nothing here is
 * ever populated. */
function PeersSection({ repo }: { repo: Repo }) {
  const peerSync = useStore((s) => s.peerSync);
  const trackBranch = useStore((s) => s.trackBranch);
  const seedRepo = useStore((s) => s.seedRepo);
  const syncPeers = useStore((s) => s.syncPeers);
  const openTerm = useStore((s) => s.openTerm);
  const openChat = useStore((s) => s.openChat);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<Note | null>(null);

  if (peerSync === "off" || !peerable(repo)) return null;

  const st = repo.peers;
  const wip = st?.wip ?? [];
  const diverged = st?.diverged ?? [];
  const peerOnly = st?.peerOnly ?? [];
  const count = wip.length + diverged.length + peerOnly.length;

  // a move the agent can finish offers it beside the error
  const run = (label: string, fn: () => Promise<unknown>, move?: FixMove) => {
    setBusy(label);
    setError(null);
    fn()
      .catch((err: unknown) => setError({ kind: "err", text: String(err instanceof Error ? err.message : err), move }))
      .finally(() => setBusy(null));
  };

  return (
    <Section
      repo={repo}
      k="peers"
      className="peers"
      label="Peers"
      head={count}
      title="What this repo's peers have that this checkout does not"
    >
      <div className="peers-body">
        {error && (
          <p className="panel-error">
            {error.text}
            {error.move && (
              <span className="note-acts">
                <AgentFix repoId={repo.id} move={error.move} text={error.text} />
              </span>
            )}
          </p>
        )}
        {st === undefined ? (
          <p className="panel-clean">Not synced yet.</p>
        ) : count === 0 ? (
          <p className="panel-clean">In step with every peer.</p>
        ) : (
          <>
            <PeerWipList repo={repo} />
            {diverged.map((d) => (
              <div key={`div:${d.peer}:${d.branch}`} className="peers-row">
                <span className="peers-text peer-diverged">
                  {d.branch} diverged from {d.peer}
                </span>
                <button type="button" className="mini" onClick={() => openTerm(repo.id)}>
                  shell
                </button>
                <button
                  type="button"
                  className="mini"
                  disabled={busy !== null}
                  onClick={() =>
                    run(`merge:${d.peer}:${d.branch}`, () =>
                      openChat(
                        repo.id,
                        `Merge ${d.peer}/${d.branch} into ${d.branch}. It diverged: resolve conflicts, run the tests, and commit the merge. Do not push.`,
                      ),
                    )
                  }
                >
                  {busy === `merge:${d.peer}:${d.branch}` ? "starting…" : "merge with the agent"}
                </button>
              </div>
            ))}
            {peerOnly.map((po) => (
              <div key={`only:${po.peer}:${po.branch}`} className="peers-row">
                <span className="peers-text">
                  {po.peer}/{po.branch}
                </span>
                <button
                  type="button"
                  className="mini"
                  disabled={busy !== null}
                  onClick={() => run(`track:${po.peer}:${po.branch}`, () => trackBranch(repo.id, po.peer, po.branch), "track")}
                >
                  {busy === `track:${po.peer}:${po.branch}` ? "tracking…" : "track"}
                </button>
              </div>
            ))}
          </>
        )}
        <div className="peers-foot">
          <button
            type="button"
            className="mini"
            disabled={busy !== null}
            onClick={() => run("sync", () => syncPeers(repo.id), "peer sync")}
          >
            {busy === "sync" ? "syncing…" : "sync now"}
          </button>
          <button
            type="button"
            className="mini"
            disabled={busy !== null}
            onClick={() => run("seed", () => seedRepo(repo.id))}
          >
            {busy === "seed" ? "seeding…" : "seed .env"}
          </button>
        </div>
      </div>
    </Section>
  );
}

const unpushedIn = (log: LogEntry[]): number =>
  log.filter((c) => c.unpushed).length;

/** The commits a push would send, under the changes: what is waiting to
 *  leave this machine, committed or not, in one place. Read off the same log
 *  history shows, so a branch more than a log's length ahead says how many
 *  more there are rather than listing them. */
function Unpushed({ repo }: { repo: Repo }) {
  const updatedAt = useStore((s) => s.updatedAt[repo.id]);
  const st = repo.status;
  // with no upstream, ahead is 0 but every commit may still be unpushed
  const worth = (st?.ahead ?? 0) > 0 || (!!st && !st.upstream);
  const [log, setLog] = useState<LogEntry[] | null>(null);
  const [drilled, setDrilled] = useState<string | null>(null);

  useEffect(() => {
    if (!worth) {
      setLog(null);
      return;
    }
    let live = true;
    api
      .log(repo.id)
      .then((entries) => {
        if (live) setLog(entries.filter((c) => c.unpushed));
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [worth, repo.id, updatedAt]);

  if (!worth || !log || log.length === 0) return null;
  const more = (st?.ahead ?? 0) - log.length;
  return (
    <div className="unpushed-list">
      <p className="panel-label">
        not pushed{" "}
        <span title={st?.upstream ? `past ${st.upstream}` : "on no remote branch yet"}>
          ↑{Math.max(st?.ahead ?? 0, log.length)}
        </span>
      </p>
      <ul className="log">
        {log.map((c) => (
          <CommitRow
            key={c.hash}
            repo={repo}
            hash={c.hash}
            subject={c.subject}
            meta={`${c.author} · ${c.when}`}
            open={drilled === c.hash}
            onToggle={() => setDrilled(drilled === c.hash ? null : c.hash)}
          />
        ))}
      </ul>
      {more > 0 && <p className="panel-clean">and {more} more</p>}
    </div>
  );
}

function History({ repo }: { repo: Repo }) {
  // Bumped by the repo SSE event, so a commit made in a terminal refreshes
  // this list too — not just one made from the panel.
  const updatedAt = useStore((s) => s.updatedAt[repo.id]);
  const closed = useSectionClosed(repo.id, "history");
  const [log, setLog] = useState<LogEntry[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  // One commit open at a time, by hash, so it survives the log refreshing
  // underneath it and closes itself if the commit is rewritten away.
  const [drilled, setDrilled] = useState<string | null>(null);

  useEffect(() => {
    if (closed) return;
    let live = true;
    setError(null);
    api
      .log(repo.id)
      .then((entries) => {
        if (live) setLog(entries);
      })
      .catch((e: unknown) => {
        if (live) setError(e instanceof Error ? e.message : String(e));
      });
    return () => {
      live = false;
    };
  }, [closed, repo.id, updatedAt]);

  return (
    <Section
      repo={repo}
      k="history"
      className="history"
      label="History"
      tab={log && unpushedIn(log) ? `↑${unpushedIn(log)}` : null}
      head={log ? `${unpushedIn(log) ? `↑${unpushedIn(log)} not pushed · ` : ""}${log.length}` : "…"}
    >
      {error ? (
        <p className="panel-error">Could not read the log: {error}</p>
      ) : log === null ? (
        <p className="panel-clean">Reading log…</p>
      ) : log.length === 0 ? (
        <p className="panel-clean">No commits yet.</p>
      ) : (
        <ul className="log">
          {log.map((c) => (
            <CommitRow
              key={c.hash}
              repo={repo}
              hash={c.hash}
              subject={c.subject}
              meta={`${c.author} · ${c.when}`}
              open={drilled === c.hash}
              onToggle={() => setDrilled(drilled === c.hash ? null : c.hash)}
              unpushed={c.unpushed}
            />
          ))}
        </ul>
      )}
    </Section>
  );
}

/**
 * The changes section: the changed files, the commit box under them and
 * the commits not pushed yet. Its commit draft and its notes are its own,
 * so the section can move anywhere in the panel, or into a window.
 */
function ChangesSection({ repo }: { repo: Repo }) {
  const id = repo.id;
  const view = useStore((s) => s.settings.fileView);
  const setSetting = useStore((s) => s.setSetting);
  const st = repo.status;
  const files = st?.files ?? [];
  const hasStaged = files.some((f) => f.index !== "." && !f.untracked);
  const [message, setMessage] = useState("");
  // Off by default: on, it runs `git add -A` and silently commits everything
  // the per-file checkboxes were used to exclude.
  const [stageAll, setStageAll] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [note, setNote] = useState<Note | null>(null);
  const reads = useLacks(id, "operate");

  useEffect(() => setNote(null), [id]);

  const showError = (text: string, move?: FixMove) => setNote({ kind: "err", text, move });

  const run = async (label: string, fn: () => Promise<string | void>) => {
    setBusy(label);
    setNote(null);
    try {
      const out = await fn();
      if (typeof out === "string" && out) setNote({ kind: "ok", text: out });
    } catch (err) {
      setNote(failedNote(label, err));
    } finally {
      setBusy(null);
    }
  };

  const suggest = () =>
    run("suggest", async () => {
      const s = await api.suggest(id);
      setMessage(s.message);
      return s.source === "heuristic"
        ? "the agent CLI did not answer — heuristic message used"
        : undefined;
    });

  // commit + push is the one-click path: it fills in a blank message and an
  // empty stage instead of refusing. Plain commit stays strict, so the
  // checkboxes remain a way to commit exactly one thing.
  const doCommit = (thenPush: boolean) => {
    // the box's own checks, not git's refusals, so they offer no agent
    if (files.length === 0) return showError("nothing to commit");
    if (!thenPush && !message.trim()) return showError("write or suggest a message first");
    // Only auto-stage when nothing is staged at all — an explicit checkbox
    // selection must never be widened into `git add -A`.
    const autoStage = !hasStaged && !stageAll;
    if (autoStage && !thenPush) return showError("nothing staged — tick “stage everything”");

    return run(thenPush ? "commit+push" : "commit", async () => {
      let msg = message.trim();
      let heuristic = false;
      if (!msg) {
        const s = await api.suggest(id);
        msg = s.message.trim();
        heuristic = s.source === "heuristic";
        if (!msg) throw new Error("could not generate a commit message");
        setMessage(msg);
      }

      await api.commit(id, msg, stageAll || autoStage);
      setMessage("");
      if (thenPush) await api.push(id);

      const done = thenPush ? "committed and pushed" : "committed";
      const extras = [
        autoStage ? "staged everything" : null,
        heuristic ? "heuristic message — the agent CLI did not answer" : null,
      ].filter(Boolean);
      return extras.length ? `${done} (${extras.join("; ")})` : done;
    });
  };

  const views: GearEntry[] = VIEWS.map((v) => ({
    type: "item",
    label: v.label,
    on: view === v.value,
    run: () => setSetting("fileView", v.value),
  }));
  const headParts = changesHead(st, peerWipCounts(repo.peers));

  return (
    <Section
      repo={repo}
      k="changes"
      className="changes-section"
      label="Changes"
      tab={(st?.files.length ?? 0) > 0 ? st?.files.length : null}
      head={headLine(headParts)}
      bar={headLine(headParts.slice(1))}
      layout={views}
      copy={() => files.map((f) => `${markOf(f)} ${f.orig ? `${f.orig} → ${f.path}` : f.path}`).join("\n")}
      // a paste lands in the commit message, after what is there
      paste={files.length > 0 && !reads ? (text) => setMessage((m) => (m ? `${m}\n${text}` : text)) : null}
    >
      {files.length === 0 ? (
        <p className="panel-clean">Working tree clean.</p>
      ) : (
        <ChangesList repo={repo} files={files} onError={showError} />
      )}
      <PeerWipList repo={repo} paths />
      <ElsewhereList repo={repo} />

      {files.length > 0 && !reads && (
        <div className="commit-box">
          <textarea
            placeholder="commit message"
            value={message}
            rows={3}
            onChange={(e) => setMessage(e.target.value)}
          />
          <div className="commit-row">
            <button
              type="button"
              className="mini"
              disabled={busy !== null}
              onClick={() => void suggest()}
            >
              {busy === "suggest" ? <Shimmer>thinking…</Shimmer> : "suggest"}
            </button>
            <label className="toggle">
              <input
                type="checkbox"
                checked={stageAll}
                onChange={(e) => setStageAll(e.target.checked)}
              />
              stage everything
            </label>
            <span className="spacer" />
            <button
              type="button"
              className="mini"
              disabled={busy !== null}
              onClick={() => void doCommit(false)}
            >
              {busy === "commit" ? "committing…" : "commit"}
            </button>
            <button
              type="button"
              className="mini strong"
              disabled={busy !== null}
              title="Suggests a message and stages everything if you left either blank"
              onClick={() => void doCommit(true)}
            >
              {busy === "commit+push" ? <Shimmer>working…</Shimmer> : "commit + push"}
            </button>
          </div>
        </div>
      )}
      <GitNote id={id} note={note} setNote={setNote} />

      <Unpushed repo={repo} />
    </Section>
  );
}

/** a move's outcome; a failed one names the move when an agent can finish
 *  it, and a push upstream holds an amend for carries the offer (FR-048) */
type Note = { kind: "ok" | "err"; text: string; move?: FixMove; stale?: StaleOffer };

/** the note for a move that threw */
function failedNote(label: string, err: unknown): Note {
  const stale = staleOf(err);
  return { kind: "err", text: String(err instanceof Error ? err.message : err), move: fixMove(label) ?? undefined, ...(stale && { stale }) };
}

/** A git move's note. When git refused over the index lock it offers to
 *  clear a stale one (the server refuses a lock young enough that git may
 *  still hold it), then runs `retry`, the move that hit it, when there is
 *  one, or says to try again. Any failed move an agent can finish offers
 *  it the failure (`AgentFix`). */
function GitNote({ id, note, setNote, retry }: { id: string; note: Note | null; setNote: (n: Note | null) => void; retry?: (() => void) | null }) {
  const [busy, setBusy] = useState(false);
  if (!note) return null;
  const unlock = () => {
    setBusy(true);
    api
      .unlock(id)
      .then(({ cleared }) => {
        if (retry) retry();
        else setNote({ kind: "ok", text: `cleared ${cleared}; try again` });
      })
      .catch((err: unknown) => setNote({ kind: "err", text: String(err instanceof Error ? err.message : err) }))
      .finally(() => setBusy(false));
  };
  const locked = note.kind === "err" && lockedIndex(note.text);
  const fix = note.kind === "err" ? note.move : undefined;
  const stale = note.kind === "err" ? note.stale : undefined;
  return (
    <p className={`note ${note.kind}`}>
      {note.text}
      {(locked || fix || stale) && (
        <span className="note-acts">
          {locked && (
            <button type="button" className="mini note-act" disabled={busy} title="Remove the lock if it is stale" onClick={unlock}>
              {busy ? "clearing…" : retry ? "clear lock and retry" : "clear lock"}
            </button>
          )}
          {stale && (
            <DropStale
              repoId={id}
              offer={stale}
              onDone={(text) => setNote({ kind: "ok", text })}
              onError={(err) => setNote(failedNote("push", err))}
            />
          )}
          {/* canopy has the fix for a stale copy, so the agent waits for a press */}
          {fix && <AgentFix repoId={id} move={fix} text={note.text} wait={stale !== undefined} onDone={(text) => setNote({ kind: "ok", text })} />}
        </span>
      )}
    </p>
  );
}

/** what each spec state means for this checkout, in a sentence */
const SPEC_SAYS: Record<SpecState, string> = {
  "in-sync": "SPEC.md and its pointer blocks match the shared spec this canopy carries.",
  behind: "The shared spec has moved on since this repo last took it.",
  drifted: "Someone edited a block the spec owns. A sync puts the spec's text back.",
  "not-adopted": "This repo has not taken the shared spec yet.",
};

/**
 * Where the checkout stands against the shared repo spec, and the sync
 * that `canopy spec sync <repo>` runs: as it took it before, with the
 * DESIGN.md visual half (--visual), or SPEC.md alone (--doc). Folded by
 * default; absent where the scan read no spec state.
 */
function SpecSection({ repo, state }: { repo: Repo; state: SpecState }) {
  const applyEvent = useStore((s) => s.applyEvent);
  // the newest spec-converge report for this checkout (FR-041 plan 2),
  // from its backend's trigger events; the events array only changes on
  // a triggers event, so the join is cheap
  const backend = backendOf(repo.id);
  const events = useStore((s) => s.triggers[backend]?.events);
  const drift = useMemo(() => driftReport(events, repo.id), [events, repo.id]);
  const [busy, setBusy] = useState<string | null>(null);
  const [note, setNote] = useState<Note | null>(null);
  const sync = (key: string, halves: SpecHalf[] | null) => {
    setBusy(key);
    setNote(null);
    api
      .specSync(repo.id, halves)
      .then((got) => {
        applyEvent({ type: "repo", repo: got.repo });
        const removed = got.removed ?? [];
        const did = [got.written.length ? `Wrote ${got.written.join(", ")}` : "", removed.length ? `Removed ${removed.join(", ")}` : ""].filter(Boolean).join("; ");
        setNote({ kind: "ok", text: did ? `${did} (spec v${got.version}).` : `Already in sync with spec v${got.version}.` });
      })
      .catch((err: unknown) => setNote({ kind: "err", text: String(err instanceof Error ? err.message : err), move: "spec sync" }))
      .finally(() => setBusy(null));
  };
  const adopted = state !== "not-adopted";
  return (
    <Section
      repo={repo}
      k="spec"
      className="spec"
      label="Spec"
      tab={null}
      head={<span className={`spec-state t-${SPEC_TONE[state]}`}>{SPEC_WORDS[state]}</span>}
      title="Where this checkout stands against the shared repo spec"
    >
      <div className="spec-body">
        <p className="spec-says">{SPEC_SAYS[state]}</p>
        {drift && (
          <p className={`spec-drift${drift.report.drift > 0 && drift.event.status !== "merged" ? " rust" : ""}`} title={drift.report.lines.join("\n") || "The check found every section true"}>
            <span>{driftLine(drift, ago(drift.event.firstAt / 1000))}</span>
            <button
              type="button"
              className="mini"
              title="The triggers view, where the check's run, its report and its fix are"
              onClick={() => {
                openView("triggers");
                // the ring lands once the view has rendered its rows
                const key = kbKey("trigger", triggerKbId(backend, drift.event.id));
                setTimeout(() => kbRingTo("triggers", key), 0);
              }}
            >
              see the run
            </button>
          </p>
        )}
        <div className="spec-acts">
          {adopted && (
            <button type="button" className="mini strong" disabled={busy !== null} onClick={() => sync("sync", null)} title="canopy spec sync, keeping the halves this repo took">
              {busy === "sync" ? "syncing…" : "sync"}
            </button>
          )}
          <button type="button" className={adopted ? "mini" : "mini strong"} disabled={busy !== null} onClick={() => sync("doc", ["doc"])} title="canopy spec sync --doc: SPEC.md and its pointers, no DESIGN.md">
            {busy === "doc" ? "syncing…" : adopted ? "SPEC.md only" : "adopt SPEC.md"}
          </button>
          <button type="button" className="mini" disabled={busy !== null} onClick={() => sync("visual", ["doc", "visual"])} title="canopy spec sync --visual: SPEC.md and the DESIGN.md visual system">
            {busy === "visual" ? "syncing…" : adopted ? "with DESIGN.md" : "adopt with DESIGN.md"}
          </button>
        </div>
        <GitNote id={repo.id} note={note} setNote={setNote} />
      </div>
    </Section>
  );
}

/** One section of a repo's panel by its key, or nothing where it does not
 *  apply (a preview for a repo on another host). */
export function PanelSection({ k, repo }: { k: SectionKey; repo: Repo }) {
  // sectionApplies holds which sections a repo has nothing for: a branch
  // run, the files, the tasks and the agents on another host's disk, an
  // unscanned spec, a preview of another backend's ports
  if (!sectionApplies(k, repo)) return null;
  switch (k) {
    case "changes":
      return <ChangesSection repo={repo} />;
    case "landing":
      return <LandingSection repo={repo} />;
    case "worktrees":
      return <TreesSection repo={repo} />;
    case "search":
      return <SearchSection repo={repo} />;
    case "files":
      return <FinderSection repo={repo} />;
    case "history":
      return <History repo={repo} />;
    case "peers":
      return <PeersSection repo={repo} />;
    case "spec":
      return repo.spec === undefined ? null : <SpecSection repo={repo} state={repo.spec} />;
    case "preview":
      return <PreviewSection repo={repo} />;
    case "map":
      return <MapSection repo={repo} />;
    case "tasks":
      return <TasksSection repo={repo} />;
    case "health":
      return <HealthSection repo={repo} />;
    case "launch":
      return <LaunchSection repo={repo} />;
    case "claude":
      return <ClaudeSection repo={repo} />;
    case "agents":
      return <AgentsSection repo={repo} />;
  }
}

/** A gear's "move left" and "move right" for panel `id`, each run dry
 *  first, so it is greyed out where it would do nothing. */
function stepEntries(id: string, panels: string[], layout: DockLayout, movePanel: (id: string, to: number) => void): GearEntry[] {
  const at = panels.indexOf(id);
  return [
    {
      type: "item",
      label: "move left",
      run: () => movePanel(id, at - 1),
      off: stepPanel(layout, id, at - 1) ? undefined : at <= 0 ? "already first" : "no further left from here",
    },
    {
      type: "item",
      label: "move right",
      run: () => movePanel(id, at + 1),
      off: stepPanel(layout, id, at + 1) ? undefined : at >= panels.length - 1 ? "already last" : "no further right from here",
    },
  ];
}

/** The gear line that turns the docked panels' close controls on or off.
 *  It lives in every docked panel's gear, so turning them off is never a
 *  one-way trip. */
function closeEntry(on: boolean, setSetting: (key: "panelClose", value: boolean) => void): GearEntry {
  return {
    type: "item",
    label: "close buttons",
    on,
    title: on
      ? "Every docked panel can be closed: its ✕, its tab's × and a middle click on the tab. Pick to take them away"
      : "Off: no docked panel closes, so none goes by accident. Pick to bring the close buttons back",
    run: () => setSetting("panelClose", !on),
  };
}

/** The panel's gear: its zoom, how it sits, the dock's layout, its
 *  sections' order and which show, and sharing it. */
function PanelGear({
  repo,
  mode,
  setMode,
  body,
  solo,
  screen,
  toggleScreen,
}: {
  repo: Repo;
  mode: SurfaceMode;
  setMode: (m: SurfaceMode) => void;
  body: () => HTMLElement | null;
  solo: boolean;
  /** the browser is full screen for this panel */
  screen: boolean;
  toggleScreen: () => void;
}) {
  // the bench applies no zoom of its own: the line is always the one in place
  const { entry: zoom } = useZoom("panel");
  const arrange = useArrangeEntries();
  const order = useStore((s) => s.settings.sectionOrder);
  const hidden = useStore((s) => s.settings.sectionsHidden);
  const setSetting = useStore((s) => s.setSetting);
  const level = useStore((s) => s.settings.level);
  const panels = useStore((s) => s.panels);
  const movePanel = useStore((s) => s.movePanel);
  const dockLayout = useStore((s) => s.dockLayout);
  const dropPanel = useStore((s) => s.dropPanel);
  const popOut = useStore((s) => s.popOut);
  const carousel = useStore((s) => s.settings.dockCarousel);
  const panelClose = useStore((s) => s.settings.panelClose);
  const sectionsAs = useStore((s) => s.settings.panelSections);
  // a phone's dock stays as it was, without the moves, the carousel or
  // pop out
  const phone = useMedia(PHONE);
  // the drag's moves, for the keyboard: each a drop the pointer could make
  const drops = gearDrops(dockLayout, repo.id);
  const dropEntry = (label: string, d: Drop | null, off: string): GearEntry => ({
    type: "item",
    label,
    run: () => {
      if (d) dropPanel(repo.id, d.cell, d.zone);
    },
    off: d ? undefined : off,
  });
  const moves: GearEntry[] = phone
    ? []
    : [
        { type: "item", label: "carousel", on: carousel, run: () => setSetting("dockCarousel", !carousel) },
        ...stepEntries(repo.id, panels, dockLayout, movePanel),
        dropEntry("split below the panel on the left", drops.splitLeft, "no column on the left"),
        dropEntry("move to a new column", drops.newColumn, "already a column of its own"),
        dropEntry("join the cell on the left", drops.joinLeft, "no column on the left"),
      ];
  // out of the dock into a window of its own, and back to its slot from
  // there; a new tab is a copy and leaves the dock as it is. Not on a
  // phone, where the window is a tab the browser may freeze or drop
  // without a word, so the dock would never hear it go.
  const moreWindows: GearEntry[] = phone ? [] : [{ type: "item", label: "pop out", run: () => popOut(repo.id) }];
  // where the browser cannot go full screen, "fill the window" already is
  // the fallback in the dock's gear; the solo window's gear dropped it
  const canFull = document.fullscreenEnabled;
  const full: GearEntry = { type: "item", label: fullWord(canFull), on: screen || (!canFull && mode === "full"), run: toggleScreen };
  const layout: GearEntry[] = [
    ...(solo
    ? [...modeEntries(mode, setMode, "window").slice(2), full]
    : [
        ...modeEntries(mode, setMode, "window"),
        ...(canFull ? [full] : []),
        ...arrange,
        ...moves,
        { type: "item", label: "open in a new tab", run: () => openElsewhere(repo.id, "tab") },
        ...moreWindows,
        closeEntry(panelClose, setSetting),
      ] satisfies GearEntry[]),
    { type: "item", label: "intermediate level", title: "The quiet page: this panel as the guided one, and the top bar, a run's timeline and the start box at their simplest", on: level === "intermediate", run: () => setSetting("level", "intermediate") },
    { type: "item", label: "advanced level", title: "Everything, in this panel and across the page", on: level === "advanced", run: () => setSetting("level", "advanced") },
    {
      type: "item",
      label: "sections as tabs",
      on: sectionsAs === "tabs",
      title: sectionsAs === "tabs" ? "One section in view at a time. Pick for a stack where several fold open at once" : "A stack of folding sections. Pick for one in view at a time",
      run: () => setSetting("panelSections", sectionsAs === "tabs" ? "stack" : "tabs"),
    },
  ];
  const rows: GearEntry[] = order.map((k, i) => ({
    type: "row",
    label: SECTION_WORD[k],
    on: !hidden.includes(k),
    toggle: () => setSetting("sectionsHidden", toggleHidden(hidden, k)),
    up: i > 0 ? () => setSetting("sectionOrder", moveSection(order, k, -1)) : null,
    down: i < order.length - 1 ? () => setSetting("sectionOrder", moveSection(order, k, 1)) : null,
  }));
  // Folds are this repo's own, unlike the rows above: every section this
  // panel shows and its shells, less what the bench holds open.
  const folds = useStore((s) => sectionsFor(s.closedSections, repo.id));
  const front = useStore((s) => s.front);
  const foldSections = useStore((s) => s.foldSections);
  const foldable = foldKeys(order, hidden, (k) => benchHolds(front, repo.id, k));
  const foldAll: GearEntry[] = sectionsAs === "tabs" && mode !== "focus" ? [] : [
    {
      type: "item",
      label: `fold every section of ${repo.name}`,
      title: "This panel's folds only; the other panels keep theirs",
      run: () => foldSections(repo.id, true),
      off: foldable.every((k) => folds.includes(k)) ? "every section here is folded" : undefined,
    },
    {
      type: "item",
      label: `unfold every section of ${repo.name}`,
      title: "This panel's folds only; the other panels keep theirs",
      run: () => foldSections(repo.id, false),
      off: foldable.some((k) => folds.includes(k)) ? undefined : "every section here is open",
    },
  ];
  return (
    <Gear
      label={repo.name}
      groups={[
        { label: "panel · every one", entries: [zoom] },
        { label: "layout", entries: layout },
        { label: "sections · every panel", entries: [...rows, ...foldAll] },
        {
          label: "share",
          entries: [
            ...shareEntries({ el: body, label: `panel ${idText(repo.id)}` }),
            {
              type: "item",
              label: "copy link",
              title: "A link that opens this panel on its own",
              stay: true,
              run: async () => {
                await copyText(soloUrl(repo.id));
                return "link copied";
              },
            },
          ],
        },
      ]}
    />
  );
}

/** The machines a panel's repo is checked out on, when more than one: the
 *  one showing is lit, and choosing another shows that checkout here. */
function PanelMachines({ id }: { id: string }) {
  const card = useStore((s) => cardOf(s, id));
  const conns = useStore((s) => s.conns);
  const switchCheckout = useStore((s) => s.switchCheckout);
  if (!card || card.checkouts.length < 2) return null;
  return (
    <div className="seg panel-machines" role="radiogroup" aria-label={`${card.name} on which machine`}>
      {card.checkouts.map((c) => {
        const b = backendOf(c.id);
        const state = conns[b]?.status.state ?? "connecting";
        return (
          <button
            key={c.id}
            type="button"
            role="radio"
            aria-checked={c.id === id}
            className={state === "online" ? undefined : "away"}
            title={state === "online" ? `show the checkout on ${b}` : `${b} is ${state === "signin" ? "asking for a sign-in" : state}`}
            onClick={() => switchCheckout(id, c.id)}
          >
            {b}
          </button>
        );
      })}
    </div>
  );
}

/** Under the head of a panel whose machine is not answering: what is wrong,
 *  and the machines that do have the repo and answer. */
function PanelAway({ id }: { id: string }) {
  const b = backendOf(id);
  const conn = useStore((s) => connOf(s, b));
  const status = conn.status;
  const card = useStore((s) => cardOf(s, id));
  const conns = useStore((s) => s.conns);
  const switchCheckout = useStore((s) => s.switchCheckout);
  const retry = useStore((s) => s.retryBackend);
  if (status.state === "online") return null;
  const others = (card?.checkouts ?? []).filter((c) => c.id !== id && conns[backendOf(c.id)]?.status.state === "online");
  return (
    <p className="panel-away" role="status">
      <AwayWords name={b} state={status.state} reason={status.reason} login={status.login} base={conn.base} onRetry={() => void retry(b)} />
      {others.map((c) => (
        <button key={c.id} type="button" className="mini" onClick={() => switchCheckout(id, c.id)}>
          show {backendOf(c.id)}
        </button>
      ))}
    </p>
  );
}

/** What a panel says of a machine that is not answering. */
function AwayWords({
  name,
  state,
  reason,
  login,
  base,
  onRetry,
}: {
  name: string;
  state: string;
  reason?: string;
  login?: string;
  base: string;
  onRetry?: () => void;
}) {
  if (state === "signin")
    return (
      <>
        {login ? (
          <a href={signinUrl(login, base)} target="_blank" rel="noreferrer">
            sign in to {name}
          </a>
        ) : (
          <span>sign in to {name}</span>
        )}
        {onRetry && (
          <button type="button" className="mini" onClick={onRetry}>
            try again
          </button>
        )}
      </>
    );
  if (state === "permission")
    return (
      <>
        <span>{reason ?? `${name} needs local network access`}</span>
        {onRetry && (
          <button type="button" className="mini" onClick={onRetry}>
            allow
          </button>
        )}
      </>
    );
  if (state === "connecting") return <span>waiting for {name}…</span>;
  return (
    <>
      <span title={reason}>{name} is offline</span>
      {onRetry && (
        <button type="button" className="mini" onClick={onRetry}>
          try again
        </button>
      )}
    </>
  );
}

/** What the drag layer shows while a panel is dragged: its name by the
 *  pointer and, over a cell it would land in, the part of it the drop
 *  takes, or over a tab strip the gap it would go in (`mark`). Kept
 *  outside React state, so a move redraws the layer alone. */
interface DragView {
  label: string;
  x: number;
  y: number;
  box: Box | null;
  mark: boolean;
}
let dragView: DragView | null = null;
const dragSubs = new Set<() => void>();
const readDrag = (): DragView | null => dragView;
const subscribeDrag = (f: () => void) => {
  dragSubs.add(f);
  return () => {
    dragSubs.delete(f);
  };
};
function showDrag(v: DragView | null) {
  dragView = v;
  for (const f of dragSubs) f();
}

/** The open panel cell under (x, y) in `dock`, and its rect: the drag
 *  layer covers the panels, so it is found among everything at that point.
 *  Row seams carry `data-cell` too, hence the panels alone. */
function cellAt(dock: HTMLElement, x: number, y: number): { cell: string; rect: Box } | null {
  for (const el of document.elementsFromPoint(x, y)) {
    if (el instanceof HTMLElement && el.parentElement === dock && el.classList.contains("panel") && el.dataset.cell !== undefined) {
      const r = el.getBoundingClientRect();
      return { cell: el.dataset.cell, rect: { left: r.left, top: r.top, width: r.width, height: r.height } };
    }
  }
  return null;
}

/** The tab strip under (x, y) in `dock`: its cell, its rect and where each
 *  of its tabs is drawn. Like `cellAt`, it looks beneath the drag layer. */
function stripAt(dock: HTMLElement, x: number, y: number): { cell: string; rect: Box; tabs: TabBox[] } | null {
  for (const el of document.elementsFromPoint(x, y)) {
    if (!(el instanceof HTMLElement) || el.parentElement !== dock || !el.classList.contains("cell-strip")) continue;
    const cell = el.dataset.cell;
    if (cell === undefined) continue;
    const tabs: TabBox[] = [];
    for (const tab of el.children) {
      if (!(tab instanceof HTMLElement) || tab.dataset.id === undefined) continue;
      const t = tab.getBoundingClientRect();
      tabs.push({ id: tab.dataset.id, left: t.left, width: t.width });
    }
    const r = el.getBoundingClientRect();
    return { cell, rect: { left: r.left, top: r.top, width: r.width, height: r.height }, tabs };
  }
  return null;
}

/** The part of the window `dock` shows its row in, inside its border: a
 *  cell scrolled partly out of it is drawn there only. */
function shown(dock: HTMLElement): Box {
  const r = dock.getBoundingClientRect();
  return { left: r.left + dock.clientLeft, top: r.top + dock.clientTop, width: dock.clientWidth, height: dock.clientHeight };
}

/** where a drag would land: beside or in a cell, or on a cell's tab strip */
type PanelDrop = { on: "cell"; drop: Drop } | { on: "strip"; drop: StripDrop };

/** The release that ends a drag or a pan is not a click on what it ends
 *  over. */
function swallowClick() {
  const swallow = (c: MouseEvent) => {
    c.stopPropagation();
    c.preventDefault();
  };
  window.addEventListener("click", swallow, { capture: true, once: true });
  setTimeout(() => window.removeEventListener("click", swallow, { capture: true }), 0);
}

/** Ends the drag in progress, if any, as a cancel: everything comes down
 *  and nothing moves. The drag layer calls it when it unmounts (the dock
 *  going, or leaving its grid), since the drag's listeners are on window. */
let cancelPanelDrag = () => {};
/** Takes the drag in progress down as Escape does: nothing moves, and the
 *  release still to come is swallowed rather than taken as a click. */
let haltPanelDrag = () => {};

/** the seam drags in progress, a column's or a row's, each by its cancel */
const seamCancels = new Set<() => void>();
/** Holds `cancel` while a seam drag runs; the drag lets go of it (the
 *  returned function) before it commits, so its own commit never cancels
 *  it. */
function holdSeam(cancel: () => void): () => void {
  seamCancels.add(cancel);
  return () => {
    seamCancels.delete(cancel);
  };
}

// A layout changed from outside a gesture (another kind of screen's taken
// up, a scan pruning a panel) can reuse the ids a gesture holds: the drag's
// drop cell, a seam's column and index. Each gesture still live ends then,
// leaving the dock as the new layout draws it. A gesture's own commit comes
// after it has let go of its hook, so it never ends itself.
useStore.subscribe((s, prev) => {
  if (s.dockLayout === prev.dockLayout) return;
  haltPanelDrag();
  for (const cancel of seamCancels) cancel();
});

/**
 * Picks panel `id` up by one of its handles (the name or glyph on its head,
 * or its strip tab) with the pointer, on the dock's grid only. What each
 * event does is `dragStep`'s (ui/src/drag.ts).
 *
 * - Under `PAN_SLOP` it stays a click. A finger instead picks the panel up
 *   by resting on the handle for `TOUCH_HOLD`; one that moves sooner is
 *   scrolling the row, and the drag lets it. Once picked up, the finger's
 *   moves are kept from scrolling (`keepStill`) and the long press's own
 *   context menu is kept from showing.
 * - Past it the drag layer shows over the dock: a shield, so a preview's
 *   iframe never takes the pointer, the part of the cell under the pointer
 *   the drop would take (`dropTarget`, `zoneRect`) or, over a tab strip,
 *   a mark at the gap the tab would go in (`stripDrop`), and the panel's
 *   name.
 *   A scroll under it (a wheel) redraws them from the last pointer place.
 * - Letting go over a cell drops the panel in it or beside it (the store's
 *   `dropPanel`), and over a strip makes it a tab of that cell at the gap
 *   (`dropTab`). Either changes grid areas and never the DOM.
 * - Escape before letting go, a cancelled pointer, a lost capture, a blur,
 *   a context menu, or a move with no button held (a release the page
 *   never heard) leaves everything where it was and saves nothing.
 */
function startPanelDrag(e: ReactPointerEvent<HTMLElement>, id: string, label: string) {
  const dock = e.currentTarget.closest(".dock.grid");
  const t = e.target;
  if (e.button !== 0 || !(dock instanceof HTMLElement) || !(t instanceof Element)) return;
  // a tab's close is its own, and a panel over the window keeps the dock
  // behind it still
  if (t.closest("button") || rowCovered(dock, t)) return;
  cancelPanelDrag();
  const { pointerId, clientX: x0, clientY: y0 } = e;
  const touch = e.pointerType === "touch";
  let phase: DragPhase = "pressed";
  let target: PanelDrop | null = null;
  let at = { x: x0, y: y0 };
  const track = () => {
    const layout = useStore.getState().dockLayout;
    // Over a strip the drop is a tab of its cell at the gap under the
    // pointer, a reorder along its own strip; it never splits, and where
    // it would change nothing there is no drop at all.
    const strip = stripAt(dock, at.x, at.y);
    if (strip) {
      const drop = stripDrop(layout, id, strip.cell, at.x, strip.tabs);
      target = drop && { on: "strip", drop };
      const box = drop && clipBox({ left: drop.at - 1, top: strip.rect.top, width: 3, height: strip.rect.height }, shown(dock));
      showDrag({ label, x: at.x, y: at.y, box, mark: true });
      return;
    }
    const hit = cellAt(dock, at.x, at.y);
    const drop = dropTarget(layout, id, hit, at.x, at.y);
    target = drop && { on: "cell", drop };
    showDrag({ label, x: at.x, y: at.y, box: drop && hit ? clipBox(zoneRect(hit.rect, drop.zone), shown(dock)) : null, mark: false });
  };
  const hide = () => {
    document.body.classList.remove("dragging-panel");
    showDrag(null);
  };
  const stop = () => {
    window.removeEventListener("pointermove", move);
    window.removeEventListener("pointerup", up);
    window.removeEventListener("pointercancel", lost);
    window.removeEventListener("keydown", key, { capture: true });
    window.removeEventListener("blur", gone);
    window.removeEventListener("contextmenu", menu, { capture: true });
    window.removeEventListener("scroll", scrolled, { capture: true });
    clearTimeout(holding);
    fingerHolds = false;
    dock.removeEventListener("lostpointercapture", lost);
    if (dock.isConnected && dock.hasPointerCapture(pointerId)) dock.releasePointerCapture(pointerId);
    hide();
    cancelPanelDrag = () => {};
    haltPanelDrag = () => {};
  };
  const step = (input: DragInput) => {
    const next = dragStep(phase, input, PAN_SLOP, touch);
    const drop = target;
    if (next.phase === "ended") stop();
    else phase = next.phase;
    if (next.swallow) swallowClick();
    switch (next.effect) {
      case "start":
        if (touch) {
          fingerHolds = true;
          navigator.vibrate?.(10);
        }
        dock.setPointerCapture(pointerId);
        document.body.classList.add("dragging-panel");
        getSelection()?.removeAllRanges();
        track();
        break;
      case "track":
        track();
        break;
      case "hide":
        target = null;
        hide();
        break;
      case "drop":
        if (drop?.on === "cell") useStore.getState().dropPanel(id, drop.drop.cell, drop.drop.zone);
        else if (drop?.on === "strip") useStore.getState().dropTab(id, drop.drop.cell, drop.drop.index);
        break;
      default:
        break;
    }
  };
  const move = (m: PointerEvent) => {
    if (m.pointerId !== pointerId) return;
    at = { x: m.clientX, y: m.clientY };
    step({ type: "move", dx: m.clientX - x0, dy: m.clientY - y0, buttons: m.buttons });
  };
  const up = (u: PointerEvent) => {
    if (u.pointerId === pointerId) step({ type: "up" });
  };
  const lost = (c: PointerEvent) => {
    if (c.pointerId === pointerId) step({ type: "cancel" });
  };
  const gone = () => step({ type: "cancel" });
  // a long press opens the browser's menu, which on a touch is the hold
  // picking the panel up, not a sign the release went missing
  const menu = (c: Event) => {
    if (touch) c.preventDefault();
    else gone();
  };
  const holding = touch ? setTimeout(() => step({ type: "hold" }), TOUCH_HOLD) : undefined;
  const key = (k: globalThis.KeyboardEvent) => {
    if (k.key !== "Escape") return;
    // mid-drag the key is the drag's alone; under the slop it goes on
    if (phase === "dragging") {
      k.preventDefault();
      k.stopPropagation();
    }
    step({ type: "escape" });
  };
  // a wheel scrolls the dock under a still pointer: the cell under it changed
  const scrolled = () => {
    if (phase === "dragging") track();
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up);
  window.addEventListener("pointercancel", lost);
  window.addEventListener("keydown", key, { capture: true });
  window.addEventListener("blur", gone);
  window.addEventListener("contextmenu", menu, { capture: true });
  window.addEventListener("scroll", scrolled, { capture: true, passive: true });
  dock.addEventListener("lostpointercapture", lost);
  cancelPanelDrag = gone;
  haltPanelDrag = () => step({ type: "escape" });
}

/** whether a finger holds a panel now (`startPanelDrag`) */
let fingerHolds = false;

/** A handle's own touchmove listener, not passive (React's are), so the
 *  browser knows from the moment a touch starts there that it may cancel
 *  its moves: while a finger holds a panel they move the panel, never the
 *  row. Only on the handles, so every other touch in the dock still
 *  scrolls without waiting on the page. */
function keepStill(el: HTMLElement | null) {
  if (!el) return;
  const still = (m: TouchEvent) => {
    if (fingerHolds) m.preventDefault();
  };
  el.addEventListener("touchmove", still, { passive: false });
  return () => el.removeEventListener("touchmove", still);
}

/** Props that make an element a handle that picks panel `id` up: a strip
 *  tab, or the name and glyph on a panel head. Only those two on a head,
 *  since the rest of it is left for panning the dock (`NOT_PAN` skips the
 *  attribute). The browser's own drag of its text never starts. */
function dragHandle(id: string, label: string) {
  return {
    "data-drag-handle": "",
    ref: keepStill,
    onPointerDown: (e: ReactPointerEvent<HTMLElement>) => startPanelDrag(e, id, label),
    onDragStart: (e: DragEvent<HTMLElement>) => e.preventDefault(),
  };
}

/** The drag layer while a panel is dragged (`startPanelDrag`): the shield
 *  over the whole dock, the drop's preview and the panel's name by the
 *  pointer. It renders after the panels, so showing it moves none. */
function DragLayer() {
  const view = useSyncExternalStore(subscribeDrag, readDrag);
  // a drag outliving the dock's grid would keep its listeners on window
  useEffect(() => () => cancelPanelDrag(), []);
  if (!view) return null;
  const { box } = view;
  return (
    <>
      <div className="drag-shield" aria-hidden="true" />
      {box && (
        <div
          className={`drop-preview${view.mark ? " drop-mark" : ""}`}
          style={{ left: box.left, top: box.top, width: box.width, height: box.height }}
        />
      )}
      <div className="drag-ghost" aria-hidden="true" style={{ left: view.x + 12, top: view.y + 12 }}>
        {view.label}
      </div>
    </>
  );
}

/** Alt+Shift+Left/Right moves panel `id` one place along the dock; true
 *  when the key was that. */
function movePanelKey(e: KeyboardEvent<HTMLElement>, id: string): boolean {
  if (!e.altKey || !e.shiftKey || (e.key !== "ArrowLeft" && e.key !== "ArrowRight")) return false;
  e.preventDefault();
  const { panels, movePanel } = useStore.getState();
  movePanel(id, panels.indexOf(id) + (e.key === "ArrowLeft" ? -1 : 1));
  return true;
}

/** A docked panel head's own props: it takes the focus for the move keys
 *  (only while focused itself, not a button in it). */
function panelHead(id: string, name: string, movable: boolean | undefined) {
  if (!movable) return {};
  return {
    tabIndex: 0,
    "aria-label": `${name} panel`,
    "aria-keyshortcuts": "Alt+Shift+ArrowLeft Alt+Shift+ArrowRight",
    onKeyDown: (e: KeyboardEvent<HTMLElement>) => {
      if (e.target !== e.currentTarget || !movePanelKey(e, id)) return;
      // the move changes grid areas, laid out on the next frame: then the
      // head, which keeps the focus, is brought into sight
      const head = e.currentTarget;
      requestAnimationFrame(() => revealHead(head));
    },
  };
}

/** Whether a panel has been a tab of a strip since it mounted. It keeps
 *  the tab's fade then: a cell dropping to one tab would otherwise change
 *  its animation and slide it in again, with a transform that a section in
 *  front inside it must not have. */
function useWasTab(strip: boolean | undefined): boolean {
  const [was, setWas] = useState(false);
  if (strip && !was) setWas(true);
  return was || strip === true;
}

/** A panel whose repo is on a machine that has not answered, or no longer
 *  has it: its name, where it lives, and why it is empty. It keeps the
 *  panel's place in the dock until the machine comes back. */
function PanelWaiting({
  id,
  width,
  hidden,
  order,
  area,
  cell,
  strip,
  movable,
  onClose,
}: {
  id: string;
  width?: number;
  hidden?: boolean;
  order?: number;
  area?: string;
  cell?: string;
  strip?: boolean;
  movable?: boolean;
  /** none while the panel close setting is off */
  onClose?: () => void;
}) {
  const [b, plain] = idParts(id);
  const conn = useStore((s) => connOf(s, b));
  const status = conn.status;
  const shown = useStore((s) => s.backendOrder.includes(b));
  const retry = useStore((s) => s.retryBackend);
  const wasTab = useWasTab(strip);
  return (
    <section
      className={`panel panel-waiting${strip ? " has-strip" : ""}${wasTab ? " was-tab" : ""}`}
      aria-label={`${plain} on ${b}`}
      hidden={hidden}
      data-cell={cell}
      style={{ ...(width !== undefined && { "--panel-w": `${width}px` }), order, gridArea: area } as CSSProperties}
    >
      <div className="panel-body">
        <header className="panel-head" {...panelHead(id, plain, movable)}>
          <span className="glyph" {...(movable && dragHandle(id, plain))}>
            ○
          </span>
          <span className="panel-name" title={`${plain} on ${b}`} {...(movable && dragHandle(id, plain))}>
            {plain}
            <span className="backend-word">{b}</span>
          </span>
          <span className="spacer" />
          {onClose && (
            <button type="button" className="mini close" onClick={onClose} aria-label={`Close ${plain}`}>
              ✕
            </button>
          )}
        </header>
        <p className="panel-away" role="status">
          {!shown ? (
            <span>{b} is hidden on this page</span>
          ) : status.state === "online" ? (
            <span>
              {b} has no repo called {plain} now
            </span>
          ) : (
            <AwayWords
              name={b}
              state={status.state}
              reason={status.reason}
              login={status.login}
              base={conn.base}
              onRetry={() => void retry(b)}
            />
          )}
        </p>
      </div>
    </section>
  );
}

const WAITING_NAME = "waiting on you";

/** a panel's name for a label: its repo's id, or a reserved panel's name */
const panelText = (id: string): string =>
  isWaitingPanel(id)
    ? WAITING_NAME
    : isCliPanel(id)
      ? CLI_NAME
      : isHealthPanel(id)
        ? HEALTH_NAME
        : isAgentPanel(id)
          ? agentPanelName(id)
          : isRunPanel(id)
            ? runPanelName(id)
            : isPopupPanel(id)
              ? popupPanelName(id)
              : idText(id);

/** what a run's panel is called: its name, or its verb without one, and
 *  its repo (FR-047, FR-073) */
function runPanelName(id: string): string {
  const s = useStore.getState();
  const run = s.runs[runOfPanel(id) ?? ""];
  return run ? runPanelLabel(run, runRepoName(s.repos, run.repoId)) : "chat";
}

/** what a popup's panel is called: the popup's word (FR-047) */
function popupPanelName(id: string): string {
  const name = popupOfPanel(id);
  return name ? POPUP_WORD[name] : "popup";
}

/** what an agent's panel is called: its repo, else its handle */
function agentPanelName(id: string): string {
  const s = useStore.getState();
  const want = cardOfPanel(id);
  const card = s.registry[want ?? ""] ?? allAgents({ cards: [], runs: Object.values(s.runs), shells: s.shells, shellAgents: s.shellAgents, repos: s.repos, ids: pageIds }).find((c) => c.id === want);
  return card ? agentName(card) : "agent";
}

/** The gear of the "waiting on you" panel: its zoom, the dock's layout and
 *  moves, popping it out (FR-084), the close setting, folding its groups,
 *  and sharing it. No new tab or bench: those are a repo's. */
function WaitingGear({ zoom, body }: { zoom: GearEntry; body: () => HTMLElement | null }) {
  const arrange = useArrangeEntries();
  const setSetting = useStore((s) => s.setSetting);
  const carousel = useStore((s) => s.settings.dockCarousel);
  const panelClose = useStore((s) => s.settings.panelClose);
  const panels = useStore((s) => s.panels);
  const dockLayout = useStore((s) => s.dockLayout);
  const movePanel = useStore((s) => s.movePanel);
  const folds = useStore((s) => sectionsFor(s.closedSections, WAITING_PANEL));
  const foldSections = useStore((s) => s.foldSections);
  const popOut = useStore((s) => s.popOut);
  const phone = useMedia(PHONE);
  const layout: GearEntry[] = [
    ...arrange,
    ...(phone
      ? []
      : ([
          { type: "item", label: "carousel", on: carousel, run: () => setSetting("dockCarousel", !carousel) },
          ...stepEntries(WAITING_PANEL, panels, dockLayout, movePanel),
        ] satisfies GearEntry[])),
    {
      type: "item",
      label: "a tab in the shells strip",
      title: "Out of the dock into a tab in the strip and the sessions view (FR-030)",
      run: () => {
        useStore.getState().tabItem("strip", { kind: "popup", ref: "waiting", label: POPUP_WORD.waiting });
        useStore.getState().closePanel(WAITING_PANEL);
      },
    },
    ...(phone ? [] : ([{ type: "item", label: "pop out", run: () => popOut(WAITING_PANEL) }] satisfies GearEntry[])),
    closeEntry(panelClose, setSetting),
  ];
  return (
    <Gear
      label={WAITING_NAME}
      groups={[
        { label: WAITING_NAME, entries: [zoom] },
        { label: "layout", entries: layout },
        {
          label: "groups",
          entries: [
            {
              type: "item",
              label: "fold every group",
              title: "Alt+click on a group's name does this too",
              run: () => foldSections(WAITING_PANEL, true),
              off: WAITING_GROUPS.every((k) => folds.includes(k)) ? "every group is folded" : undefined,
            },
            {
              type: "item",
              label: "unfold every group",
              title: "Alt+click on a group's name does this too",
              run: () => foldSections(WAITING_PANEL, false),
              off: WAITING_GROUPS.some((k) => folds.includes(k)) ? undefined : "every group is open",
            },
          ],
        },
        { label: "share", entries: shareEntries({ el: body, label: WAITING_NAME }) },
      ]}
    />
  );
}

/** The "waiting on you" panel (`WAITING_PANEL`), the one dock panel that
 *  is no repo's: everything that needs you, in one place. It tabs, moves
 *  and sizes like a repo's panel and obeys the close setting. */
function WaitingPanel({
  hidden,
  order,
  area,
  cell,
  strip,
  movable,
}: {
  hidden?: boolean;
  order?: number;
  area?: string;
  cell?: string;
  strip?: boolean;
  movable?: boolean;
}) {
  const id = WAITING_PANEL;
  const count = useStore(waitingCount);
  const closable = useStore((s) => s.settings.panelClose);
  const closePanel = useStore((s) => s.closePanel);
  const wasTab = useWasTab(strip);
  const box = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const { zoom, entry: zoomEntry } = useZoom("waiting");
  // brought into the row's sight when it comes forward, as a repo's panel is
  const forward = useStore((s) => s.activePanel === id);
  const sideBySide = (area !== undefined && !hidden) || order !== undefined;
  useEffect(() => {
    if (!forward || !sideBySide) return;
    const frame = requestAnimationFrame(() => revealHead(box.current?.querySelector(".panel-head") ?? null));
    return () => cancelAnimationFrame(frame);
  }, [forward, sideBySide, area]);
  return (
    <section
      ref={box}
      className={`panel waiting-panel${strip ? " has-strip" : ""}${wasTab ? " was-tab" : ""}`}
      data-panel={id}
      aria-label={WAITING_NAME}
      hidden={hidden}
      data-cell={cell}
      style={{ order, gridArea: area }}
    >
      <div className="panel-body">
        <header className="panel-head" {...panelHead(id, WAITING_NAME, movable)}>
          <span className="glyph" {...(movable && dragHandle(id, WAITING_NAME))}>
            {WAITING_GLYPH}
          </span>
          <span className="panel-name" {...(movable && dragHandle(id, WAITING_NAME))}>
            {WAITING_NAME}
          </span>
          <span className="waiting-count" aria-label={`${count} ${count === 1 ? "thing" : "things"}`}>
            {count}
          </span>
          <span className="spacer" />
          <WaitingGear zoom={zoomEntry} body={() => bodyRef.current} />
          {closable && (
            <button type="button" className="mini close" onClick={() => closePanel(id)} aria-label={`Close ${WAITING_NAME}`}>
              ✕
            </button>
          )}
        </header>
        <div className="waiting-body" ref={bodyRef} style={zoomStyle(zoom)}>
          <WaitingBody hidden={hidden} />
        </div>
      </div>
    </section>
  );
}

/** The health panel's gear: its zoom, the dock's layout and moves, popping
 *  it out (FR-084), the close setting, and sharing it. */
function HealthGear({ zoom, body }: { zoom: GearEntry; body: () => HTMLElement | null }) {
  const arrange = useArrangeEntries();
  const setSetting = useStore((s) => s.setSetting);
  const carousel = useStore((s) => s.settings.dockCarousel);
  const panelClose = useStore((s) => s.settings.panelClose);
  const panels = useStore((s) => s.panels);
  const dockLayout = useStore((s) => s.dockLayout);
  const movePanel = useStore((s) => s.movePanel);
  const popOut = useStore((s) => s.popOut);
  const phone = useMedia(PHONE);
  const layout: GearEntry[] = [
    ...arrange,
    ...(phone
      ? []
      : ([
          { type: "item", label: "carousel", on: carousel, run: () => setSetting("dockCarousel", !carousel) },
          ...stepEntries(HEALTH_PANEL, panels, dockLayout, movePanel),
          { type: "item", label: "pop out", run: () => popOut(HEALTH_PANEL) },
        ] satisfies GearEntry[])),
    closeEntry(panelClose, setSetting),
  ];
  return (
    <Gear
      label={HEALTH_NAME}
      groups={[
        { label: HEALTH_NAME, entries: [zoom] },
        { label: "layout", entries: layout },
        { label: "share", entries: shareEntries({ el: body, label: HEALTH_NAME }) },
      ]}
    />
  );
}

/** Health as a dock panel (`HEALTH_PANEL`): every check on every backend
 *  shown here, the broken first, each with its heal. It tabs, moves and
 *  sizes like a repo's panel and obeys the close setting. */
function HealthPanel({
  hidden,
  order,
  area,
  cell,
  strip,
  movable,
}: {
  hidden?: boolean;
  order?: number;
  area?: string;
  cell?: string;
  strip?: boolean;
  movable?: boolean;
}) {
  const id = HEALTH_PANEL;
  const closable = useStore((s) => s.settings.panelClose);
  const closePanel = useStore((s) => s.closePanel);
  const wasTab = useWasTab(strip);
  const box = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const { zoom, entry: zoomEntry } = useZoom("health");
  const forward = useStore((s) => s.activePanel === id);
  const sideBySide = (area !== undefined && !hidden) || order !== undefined;
  useEffect(() => {
    if (!forward || !sideBySide) return;
    const frame = requestAnimationFrame(() => revealHead(box.current?.querySelector(".panel-head") ?? null));
    return () => cancelAnimationFrame(frame);
  }, [forward, sideBySide, area]);
  return (
    <section
      ref={box}
      className={`panel health-panel${strip ? " has-strip" : ""}${wasTab ? " was-tab" : ""}`}
      data-panel={id}
      aria-label={HEALTH_NAME}
      hidden={hidden}
      data-cell={cell}
      style={{ order, gridArea: area }}
    >
      <div className="panel-body">
        <header className="panel-head" {...panelHead(id, HEALTH_NAME, movable)}>
          <span className="glyph" {...(movable && dragHandle(id, HEALTH_NAME))}>
            {HEALTH_GLYPH}
          </span>
          <span className="panel-name" {...(movable && dragHandle(id, HEALTH_NAME))}>
            {HEALTH_NAME}
          </span>
          <span className="spacer" />
          <HealthGear zoom={zoomEntry} body={() => bodyRef.current} />
          {closable && (
            <button type="button" className="mini close" onClick={() => closePanel(id)} aria-label={`Close ${HEALTH_NAME}`}>
              ✕
            </button>
          )}
        </header>
        <div className="health-body" ref={bodyRef} style={zoomStyle(zoom)}>
          {!hidden && <HealthList />}
        </div>
      </div>
    </section>
  );
}

/** The gear of a panel that is no repo's and holds one thing, an agent's,
 *  a chat's or a popup's: its zoom, the dock's layout and moves, the ways
 *  out into a shell window's tab (`tab`, FR-030), the close setting, and
 *  sharing it. `label` names it for the menu, `share` for a capture. */
function ItemGear({
  id,
  name,
  label,
  share,
  tab,
  zoom,
  body,
}: {
  id: string;
  name: string;
  label: string;
  share: string;
  tab?: TabRef;
  zoom: GearEntry;
  body: () => HTMLElement | null;
}) {
  const arrange = useArrangeEntries();
  const setSetting = useStore((s) => s.setSetting);
  const carousel = useStore((s) => s.settings.dockCarousel);
  const panelClose = useStore((s) => s.settings.panelClose);
  const panels = useStore((s) => s.panels);
  const dockLayout = useStore((s) => s.dockLayout);
  const movePanel = useStore((s) => s.movePanel);
  const popOut = useStore((s) => s.popOut);
  const phone = useMedia(PHONE);
  // a chat's, an agent's and a popup's panel can each go to a window of
  // its own and come back to its slot, as a repo's can (not on a phone,
  // for the same reason)
  const windows: GearEntry[] = !phone && itemOfPanel(id) !== null ? [{ type: "item", label: "pop out", run: () => popOut(id) }] : [];
  const layout: GearEntry[] = [
    ...arrange,
    ...(phone
      ? []
      : ([
          { type: "item", label: "carousel", on: carousel, run: () => setSetting("dockCarousel", !carousel) },
          ...stepEntries(id, panels, dockLayout, movePanel),
        ] satisfies GearEntry[])),
    ...(tab ? tabEntries(tab, "the dock") : []),
    ...windows,
    closeEntry(panelClose, setSetting),
  ];
  return (
    <Gear
      label={label}
      groups={[
        { label: name, entries: [zoom] },
        { label: "layout", entries: layout },
        { label: "share", entries: shareEntries({ el: body, label: share }) },
      ]}
    />
  );
}

/** One agent as a dock panel (`/agent/<card id>`), the board's "your own
 *  arrangement": its live shell, or its transcript and facts, and the ask
 *  it waits on. It tabs, moves and sizes like a repo's panel; an agent no
 *  longer on the registry says so and waits to be closed. */
function AgentPanel({
  id,
  hidden,
  order,
  area,
  cell,
  strip,
  movable,
}: {
  id: string;
  hidden?: boolean;
  order?: number;
  area?: string;
  cell?: string;
  strip?: boolean;
  movable?: boolean;
}) {
  useShellProbe();
  const card = useAgentCard(cardOfPanel(id));
  const closable = useStore((s) => s.settings.panelClose);
  const closePanel = useStore((s) => s.closePanel);
  const wasTab = useWasTab(strip);
  const box = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const { zoom, entry: zoomEntry } = useZoom("agents");
  const now = useNow(15_000);
  const forward = useStore((s) => s.activePanel === id);
  const sideBySide = (area !== undefined && !hidden) || order !== undefined;
  useEffect(() => {
    if (!forward || !sideBySide) return;
    const frame = requestAnimationFrame(() => revealHead(box.current?.querySelector(".panel-head") ?? null));
    return () => cancelAnimationFrame(frame);
  }, [forward, sideBySide, area]);
  const name = card ? agentName(card) : "agent";
  return (
    <section
      ref={box}
      className={`panel agent-panel${strip ? " has-strip" : ""}${wasTab ? " was-tab" : ""}`}
      data-panel={id}
      aria-label={`agent ${name}`}
      hidden={hidden}
      data-cell={cell}
      style={{ order, gridArea: area }}
    >
      <div className="panel-body">
        <header className="panel-head" {...panelHead(id, name, movable)}>
          <span className="glyph" {...(movable && dragHandle(id, name))}>
            {AGENT_GLYPH}
          </span>
          <span className="panel-name" {...(movable && dragHandle(id, name))}>
            {name}
          </span>
          {card && <span className={`reg-state rs-${card.state}`}>{card.state}</span>}
          {card && <span className="agents-fact">{machineOf(card)}</span>}
          <span className="spacer" />
          {card && (
            <span className="reg-actions">
              <AgentActions card={card} />
            </span>
          )}
          <ItemGear
            id={id}
            name={name}
            label={`the agent at ${name}`}
            share={`agent ${name}`}
            tab={card ? { kind: "agent", ref: card.id, label: name } : undefined}
            zoom={zoomEntry}
            body={() => bodyRef.current}
          />
          {closable && (
            <button type="button" className="mini close" onClick={() => closePanel(id)} aria-label={`Close the agent at ${name}`}>
              ✕
            </button>
          )}
        </header>
        <div className="agent-panel-body" ref={bodyRef} style={zoomStyle(zoom)}>
          {card ? (
            <>
              <AskHere card={card} />
              <AgentScreen card={card} live active={!hidden} now={now} />
            </>
          ) : (
            <p className="agent-panel-gone">This agent is no longer on the registry. Close the panel when you are done with it.</p>
          )}
        </div>
      </div>
    </section>
  );
}

/** A run as a dock panel (`/run/<run id>`, FR-047): an agent's chat or a
 *  coordinator as the run sheet shows it, docked to tab, move and size like
 *  a repo's panel. The console's ✕ and its hide close the panel. A run the
 *  server no longer has says so and waits to be closed. */
function RunPanel({
  id,
  hidden,
  order,
  area,
  cell,
  strip,
  movable,
}: {
  id: string;
  hidden?: boolean;
  order?: number;
  area?: string;
  cell?: string;
  strip?: boolean;
  movable?: boolean;
}) {
  const runId = runOfPanel(id) ?? "";
  const run = useStore((s) => s.runs[runId]);
  const repo = useStore((s) => (run ? s.repos.find((r) => r.id === run.repoId) : undefined));
  const repoName = useStore((s) => (run ? runRepoName(s.repos, run.repoId) : ""));
  const closable = useStore((s) => s.settings.panelClose);
  const closePanel = useStore((s) => s.closePanel);
  const wasTab = useWasTab(strip);
  const box = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const { zoom, entry: zoomEntry } = useZoom("chat");
  const forward = useStore((s) => s.activePanel === id);
  const sideBySide = (area !== undefined && !hidden) || order !== undefined;
  useEffect(() => {
    if (!forward || !sideBySide) return;
    const frame = requestAnimationFrame(() => revealHead(box.current?.querySelector(".panel-head") ?? null));
    return () => cancelAnimationFrame(frame);
  }, [forward, sideBySide, area]);
  const name = run ? runPanelLabel(run, repoName) : "chat";
  const tab: TabRef | undefined = run ? { kind: "run", ref: runId, label: name, repoId: run.repoId } : undefined;
  const close = () => closePanel(id);
  return (
    <section
      ref={box}
      className={`panel run-panel${strip ? " has-strip" : ""}${wasTab ? " was-tab" : ""}`}
      data-panel={id}
      aria-label={`chat ${name}`}
      hidden={hidden}
      data-cell={cell}
      style={{ order, gridArea: area }}
    >
      <div className="panel-body">
        <header className="panel-head" {...panelHead(id, name, movable)}>
          <span className="glyph" {...(movable && dragHandle(id, name))}>
            {ITEM_GLYPH}
          </span>
          <span className="panel-name" {...(movable && dragHandle(id, name))}>
            {name}
          </span>
          <span className="spacer" />
          <ItemGear id={id} name={name} label={`the chat ${name}`} share={`chat ${name}`} tab={tab} zoom={zoomEntry} body={() => bodyRef.current} />
          {closable && (
            <button type="button" className="mini close" onClick={close} aria-label={`Close the chat ${name}`}>
              ✕
            </button>
          )}
        </header>
        <div className="run-panel-body" ref={bodyRef} style={zoomStyle(zoom)}>
          {run ? (
            <div className="sheet run-tab">
              <Console run={run} repo={repo} onClose={close} />
            </div>
          ) : (
            <p className="agent-panel-gone">That run is not on the server now. Close the panel when you are done with it.</p>
          )}
        </div>
      </div>
    </section>
  );
}

/** A top-bar popup as a dock panel (`/popup/<name>`, FR-047): the inbox,
 *  the tasks, the shells, the shells from before, the ranger or tailchan,
 *  the same body its popover draws, docked to tab, move and size like a
 *  repo's panel. Waiting on you and health have panels of their own. */
function PopupPanel({
  id,
  hidden,
  order,
  area,
  cell,
  strip,
  movable,
}: {
  id: string;
  hidden?: boolean;
  order?: number;
  area?: string;
  cell?: string;
  strip?: boolean;
  movable?: boolean;
}) {
  const popup = popupOfPanel(id);
  const name = popup ? POPUP_WORD[popup] : "popup";
  const closable = useStore((s) => s.settings.panelClose);
  const closePanel = useStore((s) => s.closePanel);
  const wasTab = useWasTab(strip);
  const box = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const { zoom, entry: zoomEntry } = useZoom("popup");
  const forward = useStore((s) => s.activePanel === id);
  const sideBySide = (area !== undefined && !hidden) || order !== undefined;
  useEffect(() => {
    if (!forward || !sideBySide) return;
    const frame = requestAnimationFrame(() => revealHead(box.current?.querySelector(".panel-head") ?? null));
    return () => cancelAnimationFrame(frame);
  }, [forward, sideBySide, area]);
  const tab: TabRef | undefined = popup ? { kind: "popup", ref: popup, label: name } : undefined;
  return (
    <section
      ref={box}
      className={`panel popup-panel${strip ? " has-strip" : ""}${wasTab ? " was-tab" : ""}`}
      data-panel={id}
      aria-label={name}
      hidden={hidden}
      data-cell={cell}
      style={{ order, gridArea: area }}
    >
      <div className="panel-body">
        <header className="panel-head" {...panelHead(id, name, movable)}>
          <span className="glyph" {...(movable && dragHandle(id, name))}>
            {ITEM_GLYPH}
          </span>
          <span className="panel-name" {...(movable && dragHandle(id, name))}>
            {name}
          </span>
          <span className="spacer" />
          <ItemGear id={id} name={name} label={`the ${name} panel`} share={name} tab={tab} zoom={zoomEntry} body={() => bodyRef.current} />
          {closable && (
            <button type="button" className="mini close" onClick={() => closePanel(id)} aria-label={`Close ${name}`}>
              ✕
            </button>
          )}
        </header>
        <div className="popup-panel-body" ref={bodyRef} style={zoomStyle(zoom)}>
          {popup && !hidden && <PopupTabView name={popup} />}
        </div>
      </div>
    </section>
  );
}

/** The command line's gear: its zoom, the dock's layout and moves, the
 *  close setting, emptying the transcript, and sharing it. */
function CliGear({ zoom, body }: { zoom: GearEntry; body: () => HTMLElement | null }) {
  const arrange = useArrangeEntries();
  const setSetting = useStore((s) => s.setSetting);
  const carousel = useStore((s) => s.settings.dockCarousel);
  const panelClose = useStore((s) => s.settings.panelClose);
  const panels = useStore((s) => s.panels);
  const dockLayout = useStore((s) => s.dockLayout);
  const movePanel = useStore((s) => s.movePanel);
  const cliClear = useStore((s) => s.cliClear);
  const empty = useStore((s) => s.cliLog.length === 0);
  const phone = useMedia(PHONE);
  const layout: GearEntry[] = [
    ...arrange,
    ...(phone
      ? []
      : ([
          { type: "item", label: "carousel", on: carousel, run: () => setSetting("dockCarousel", !carousel) },
          ...stepEntries(CLI_PANEL, panels, dockLayout, movePanel),
        ] satisfies GearEntry[])),
    closeEntry(panelClose, setSetting),
  ];
  return (
    <Gear
      label={CLI_NAME}
      groups={[
        { label: "command line", entries: [zoom, { type: "item", label: "clear the transcript", title: "the clear command does this too", run: cliClear, off: empty ? "nothing to clear" : undefined }] },
        { label: "layout", entries: layout },
        { label: "share", entries: shareEntries({ el: body, label: CLI_NAME }) },
      ]}
    />
  );
}

/** The command line's transcript (`CLI_PANEL`): each command as typed and
 *  what it printed, with a prompt at its foot. It tabs, moves and sizes
 *  like a repo's panel and obeys the close setting. */
function CliPanel({
  hidden,
  order,
  area,
  cell,
  strip,
  movable,
}: {
  hidden?: boolean;
  order?: number;
  area?: string;
  cell?: string;
  strip?: boolean;
  movable?: boolean;
}) {
  const id = CLI_PANEL;
  const count = useStore((s) => s.cliLog.length);
  const closable = useStore((s) => s.settings.panelClose);
  const closePanel = useStore((s) => s.closePanel);
  const wasTab = useWasTab(strip);
  const box = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const { zoom, entry: zoomEntry } = useZoom("cli");
  const forward = useStore((s) => s.activePanel === id);
  const sideBySide = (area !== undefined && !hidden) || order !== undefined;
  useEffect(() => {
    if (!forward || !sideBySide) return;
    const frame = requestAnimationFrame(() => revealHead(box.current?.querySelector(".panel-head") ?? null));
    return () => cancelAnimationFrame(frame);
  }, [forward, sideBySide, area]);
  return (
    <section
      ref={box}
      className={`panel cli-panel${strip ? " has-strip" : ""}${wasTab ? " was-tab" : ""}`}
      data-panel={id}
      aria-label={CLI_NAME}
      hidden={hidden}
      data-cell={cell}
      style={{ order, gridArea: area }}
    >
      <div className="panel-body">
        <header className="panel-head" {...panelHead(id, CLI_NAME, movable)}>
          <span className="glyph" {...(movable && dragHandle(id, CLI_NAME))}>
            {CLI_GLYPH}
          </span>
          <span className="panel-name" {...(movable && dragHandle(id, CLI_NAME))}>
            {CLI_NAME}
          </span>
          <span className="waiting-count" aria-label={`${count} ${count === 1 ? "command" : "commands"}`}>
            {count || ""}
          </span>
          <span className="spacer" />
          <CliGear zoom={zoomEntry} body={() => bodyRef.current} />
          {closable && (
            <button type="button" className="mini close" onClick={() => closePanel(id)} aria-label={`Close ${CLI_NAME}`}>
              ✕
            </button>
          )}
        </header>
        <div className="cli-zoom" ref={bodyRef} style={zoomStyle(zoom)}>
          <CliBody hidden={hidden} />
        </div>
      </div>
    </section>
  );
}

/** a changes head's parts on one line */
function headLine(parts: readonly HeadPart[]): ReactNode {
  return parts.map((p, i, all) => (
    <Fragment key={i}>
      {/* +12 −3 read as one figure, the rest apart */}
      {i > 0 && (p.cls === "n-del" && all[i - 1]?.cls === "n-add" ? " " : " · ")}
      <span className={p.cls} title={p.title}>
        {p.text}
      </span>
    </Fragment>
  ));
}

/** How many of its own text's ems a panel needs before its summary moves
 *  beside its sections. In ems so a bigger screen class or zoom moves the
 *  line with the words. */
const WIDE_PANEL_EMS = 58;
/** px on the screen the sections keep, however wide a wide panel's summary
 *  column is dragged */
const LEDE_LEAVES = 360;

/** Whether the panel body has room for two columns. A class set from here
 *  and not a container query, since a size container traps the fixed boxes
 *  inside it in the browsers that still apply layout containment. */
function useWideBody(body: RefObject<HTMLElement | null>, on: boolean): boolean {
  const [wide, setWide] = useState(false);
  useLayoutEffect(() => {
    const el = body.current;
    if (!on || !el) {
      setWide(false);
      return;
    }
    const measure = () => setWide(el.clientWidth >= WIDE_PANEL_EMS * parseFloat(getComputedStyle(el).fontSize));
    const watch = new ResizeObserver(measure);
    watch.observe(el);
    measure();
    return () => watch.disconnect();
  }, [body, on]);
  return wide;
}

export function RepoPanel({
  id,
  width,
  onClose,
  hidden,
  order: place,
  area,
  cell,
  strip,
  movable,
}: {
  id: string;
  /** its own width, where it has one: not on the dock's grid, whose
   *  column tracks size it */
  width?: number;
  /** its CSS order in the flat dock on a phone, where the DOM order never
   *  moves */
  order?: number;
  /** its grid-area on the dock's grid, and the cell it is a tab of */
  area?: string;
  cell?: string;
  /** whether its cell shows a strip of tabs over it */
  strip?: boolean;
  /** whether it moves in the dock (drag, keys): not on a phone, where the
   *  dock stays as it was, nor in a window of its own */
  movable?: boolean;
  /** replaces "unpin from the dock", for a panel that owns its window */
  onClose?: () => void;
  /** a tab that is not showing: the panel stays mounted (its shell keeps
   *  its pty, its commit box its draft) but takes no room */
  hidden?: boolean;
}) {
  const repo = useStore((s) => s.repos.find((r) => r.id === id));
  // a viewer's panel offers no menu of things to start (FR-074)
  const reads = useLacks(id, "operate");
  const repoRun = useStore((s) => runFor(s, id));
  // every run going here: several get a chip each, by name (FR-073)
  const repoLive = useStore(useShallow((s) => runsFor(s, id)));
  const repoFlow = useStore((s) => flowFor(s, id));
  const repoActiveFlow = useStore((s) => activeFlowFor(s, id));
  const unpin = useStore((s) => s.closePanel);
  const openApp = useStore((s) => s.openApp);
  // Only the openers this browser can reach, as in RepoMenu: a headless
  // backend with no helper picked has none, and VS Code falls back to the
  // Remote-SSH link.
  const backend = useStore((s) => connOf(s, backendOf(id)).backend);
  const openers = useStore(useShallow((s) => capsFor(s, backendOf(id)))).openers;
  const many = useStore(multi);
  const order = useStore((s) => s.settings.sectionOrder);
  const hiddenSections = useStore((s) => s.settings.sectionsHidden);
  // a section sitting as a tab in a shell window is out of the card (FR-030)
  const sectionTabs = useStore((s) => s.settings.sectionTabs);
  const tabbed = useMemo(() => tabbedKeys(sectionTabs, id), [sectionTabs, id]);
  const level = useStore((s) => s.settings.level);
  // "show more" on a guided panel, until the panel closes or shows another repo
  const [more, setMore] = useState(false);
  const runRef = useRef<HTMLButtonElement>(null);
  const saveRef = useRef<HTMLButtonElement>(null);
  const onboarded = useStore((s) => s.settings.onboarded);
  const setSetting = useStore((s) => s.setSetting);
  // one tour at a time: the showing panel's, or the only one
  const isActive = useStore((s) => s.activePanel === id || s.panels.length === 1);
  const finishTour = useCallback(() => setSetting("onboarded", true), [setSetting]);
  const tourTargets = useMemo(
    () => [() => box.current?.querySelector(".panel-shells") ?? null, () => runRef.current, () => saveRef.current],
    [],
  );
  const closePanel = onClose ? (_id: string) => onClose() : unpin;
  // the close setting is the dock's; a window of its own keeps its close
  const closable = useStore((s) => s.settings.panelClose) || onClose !== undefined;
  const [busy, setBusy] = useState<string | null>(null);
  // A pull or push says how it went under its own row; a commit's result
  // shows under the commit box, in the changes section.
  const [note, setNote] = useState<Note | null>(null);
  const [placed, setPlaced] = useState<"normal" | "full">("normal");
  const wasTab = useWasTab(strip);
  const box = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  // In front, a panel is its project's bench: its column along the side,
  // the preview, the shells and the task log beside it, in one box.
  const inBench = useStore((s) => benchIs(s.front, id));
  const bringProject = useStore((s) => s.bringProject);
  // the part filling the bench, which the part's own ⧉ or the bar picks
  const benchPart = useStore((s) => benchSolo(s.front, id));
  const soloBench = useStore((s) => s.soloBench);
  const phone = useBenchOne();
  const hasTasks = useStore((s) => tasksOf(s, id).length > 0);
  // a guided panel shows the preview only while the app runs
  const devUp = useStore((s) => devState(devTask(tasksOf(s, id))) === "running");
  const setMode = (m: SurfaceMode) => {
    if (m === "focus") {
      bringProject(id);
      return;
    }
    if (inBench) bringProject(null);
    setPlaced(m);
  };
  // a tab that is not showing is neither over the window nor in front
  const mode: SurfaceMode = hidden ? "normal" : inBench ? "focus" : placed;
  const bench = mode === "focus";
  const benchRail = useStore((s) => s.settings.benchRail);
  const benchDock = useStore((s) => s.settings.benchDock);
  const benchSplit = useStore((s) => s.settings.benchSplit);
  // The rail of section tabs: its sections show one at a time, the one
  // picked for this repo or else the first the order has. The bench lays
  // its sections out itself, and a guided panel shows none.
  const asTabs = useStore((s) => s.settings.panelSections) === "tabs" && !bench && !(level === "intermediate" && !more);
  const wide = useWideBody(bodyRef, !!repo && !bench && !(level === "intermediate" && !more));
  const [railEl, setRailEl] = useState<HTMLElement | null>(null);
  const [offered, setOffered] = useState<readonly SectionKey[]>([]);
  const addTab = useCallback((k: SectionKey) => setOffered((now) => (now.includes(k) ? now : [...now, k])), []);
  const dropTab = useCallback((k: SectionKey) => setOffered((now) => now.filter((x) => x !== k)), []);
  const pickedTab = useStore((s) => s.panelTabs[id]);
  const setPanelTab = useStore((s) => s.setPanelTab);
  const pickTab = useCallback((k: SectionKey) => setPanelTab(id, k), [id, setPanelTab]);
  const tabShowing = offered.find((k) => k === pickedTab) ?? order.find((k) => offered.includes(k)) ?? null;
  // A tab once shown stays open behind the others, the way an unfolded
  // section did, so a preview keeps its page and a picked file stays picked.
  const [seenTabs, setSeenTabs] = useState<readonly SectionKey[]>([]);
  if (tabShowing && !seenTabs.includes(tabShowing)) setSeenTabs([...seenTabs, tabShowing]);
  const rail = useMemo<PanelRailContext | null>(
    () => (asTabs ? { el: railEl, active: tabShowing, pick: pickTab, add: addTab, drop: dropTab, keys: order.filter((k) => offered.includes(k)), seen: seenTabs } : null),
    [asTabs, railEl, tabShowing, pickTab, addTab, dropTab, order, offered, seenTabs],
  );
  // a narrow rail scrolls sideways: the tab showing stays in it, without
  // moving the dock the way scrollIntoView would
  useEffect(() => {
    const on = railEl?.querySelector<HTMLElement>(".section-tab.on");
    const row = on?.parentElement;
    if (!on || !row) return;
    const left = on.offsetLeft - row.offsetLeft;
    const right = left + on.offsetWidth;
    if (left < row.scrollLeft) row.scrollLeft = left;
    else if (right > row.scrollLeft + row.clientWidth) row.scrollLeft = right - row.clientWidth;
  }, [railEl, tabShowing]);
  // true full screen: the browser's, over the whole page, with the panel
  // in its fill-the-window mode. Leaving by any road ends it. Where the
  // browser can, Escape is locked to the page while it lasts, so a shell
  // gets its Escape (an agent's interrupt) and a held Escape leaves.
  const [screen, setScreen] = useState(false);
  const [locked, setLocked] = useState(false);
  // Escape steps back one level: a part filling the bench gives it back
  // first, the bench goes the next time. With Escape locked, a press in a
  // text field is the field's, as one in a shell always is.
  useLeaveOnEscape(
    mode,
    (m) => {
      if (bench && m === "normal" && benchPart !== null) soloBench(id, null);
      else setMode(m);
    },
    locked,
  );
  const toggleScreen = () => {
    if (screen || (!document.fullscreenEnabled && mode === "full")) {
      leaveFull(document);
      setScreen(false);
      setLocked(false);
      setMode("normal");
      return;
    }
    setMode("full");
    void enterFull(document).then((went) => {
      // the panel closed while the browser was asking: nobody owns it now
      if (!alive.current) {
        if (went) leaveFull(document);
        return;
      }
      setScreen(went);
      if (!went) return;
      void lockEscape().then((ok) => {
        if (!ok) return;
        // full screen ended (or the panel closed) while the lock was asked
        if (!alive.current || !document.fullscreenElement) unlockKeys();
        else setLocked(true);
      });
    });
  };
  // a closed panel takes the browser's full screen with it
  const alive = useRef(true);
  const screenNow = useRef(false);
  screenNow.current = screen;
  const modeNow = useRef(mode);
  modeNow.current = mode;
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      if (screenNow.current) leaveFull(document);
    };
  }, []);
  useFullscreenExit(screen, () => {
    // a held Escape or F11 ended it: the lock goes too, or it would be
    // armed again on the next full screen
    unlockKeys();
    setLocked(false);
    setScreen(false);
    // a pick of another mode that raced the browser's exit stays
    if (modeNow.current === "full") setMode("normal");
  });
  useEffect(() => {
    if (screen && mode !== "full") {
      leaveFull(document);
      setScreen(false);
      setLocked(false);
      // a tab hidden by another one showing (a pop-out returning) does not
      // come back filling the window without full screen
      if (hidden) setPlaced("normal");
    }
  }, [screen, mode, hidden]);
  // The panel that comes forward (opened from its card, back from a
  // pop-out, dropped somewhere new) is brought into the row's sight, on the
  // grid once it shows and in a phone's flat dock, and again whenever it
  // moves to another area while forward, since a drop of the panel already
  // forward changes only its area; a cell's strip keeps its own tab in sight.
  const forward = useStore((s) => s.activePanel === id);
  const sideBySide = (area !== undefined && !hidden) || place !== undefined;
  useEffect(() => {
    if (!forward || !sideBySide) return;
    const frame = requestAnimationFrame(() => revealHead(box.current?.querySelector(".panel-head") ?? null));
    return () => cancelAnimationFrame(frame);
  }, [forward, sideBySide, area]);
  const { zoom: panelZoom } = useZoom("panel");
  // the bench's panes sit outside the column's scroll, where a zoom on it
  // would scale their size and place too
  const zoom = bench ? 1 : panelZoom;

  const [access, setAccess] = useState<PushAccess>("unknown");

  useEffect(() => setNote(null), [id]);
  useEffect(() => setMore(false), [id]);

  // Answered from remote URLs alone for repos you own, so this costs nothing
  // for almost every panel. Failures stay "unknown" and render nothing.
  // Asked again when the repo turns up: another machine's panel mounts
  // before that machine has answered.
  const present = repo !== undefined;
  useEffect(() => {
    let live = true;
    setAccess("unknown");
    api
      .access(id)
      .then((r) => {
        if (live) setAccess(r.access);
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [id, present]);
  // the move a lock note retries once the lock is cleared
  const [lastMove, setLastMove] = useState<(() => void) | null>(null);

  if (!repo) {
    // a home repo gone from the scan is pruned with it; another machine's
    // keeps its place until that machine says
    if (idParts(id)[0] === homeName()) return null;
    return (
      <PanelWaiting
        id={id}
        width={width}
        hidden={hidden}
        order={place}
        area={area}
        cell={cell}
        strip={strip}
        movable={movable}
        onClose={closable ? () => closePanel(id) : undefined}
      />
    );
  }
  const st = repo.status;
  const solo = onClose !== undefined;
  const guided = level === "intermediate" && !more;

  const showError = (text: string) => setNote({ kind: "err", text });
  const run = async (label: string, fn: () => Promise<string | void>) => {
    setBusy(label);
    setNote(null);
    try {
      const out = await fn();
      if (typeof out === "string" && out) setNote({ kind: "ok", text: out });
    } catch (err) {
      setNote(failedNote(label, err));
    } finally {
      setBusy(null);
    }
  };
  const pull = () => {
    setLastMove(() => pull);
    void run("pull", async () => (await api.pull(id)).out);
  };
  const push = () => {
    setLastMove(() => push);
    void run("push", async () => (await api.push(id)).out);
  };

  const modeClass = mode === "full" ? " surface-full" : bench ? ` panel-bench${phone ? " bench-one" : ""}` : "";
  // what the bench has to show one part at a time
  const has: Record<BenchPane, boolean> = {
    files: true,
    app: !repo.host && !hiddenSections.includes("preview") && (!guided || devUp),
    shell: true,
    log: !guided && hasTasks && !hiddenSections.includes("tasks"),
  };
  // a part picked that has gone (its section hidden, the app stopped)
  // leaves every part showing, and a phone its first
  const picked: BenchPane | null = benchPart && has[benchPart] ? benchPart : null;
  const shownPane: BenchPane | null = picked ?? (phone ? (has.app ? "app" : "shell") : null);
  return (
    <>
      {bench && <FocusBackdrop onLeave={() => setMode("normal")} />}
    <section
      ref={box}
      className={`panel s-${stateOf(repo)}${guided ? " guided-panel" : ""}${asTabs ? " panel-tabbed" : ""}${wide ? " panel-wide" : ""}${strip ? " has-strip" : ""}${wasTab ? " was-tab" : ""}${modeClass}`}
      aria-label={repo.name}
      hidden={hidden}
      // which repo a right-click inside it is about (FR-056)
      data-repo={repo.id}
      data-pane={bench ? (shownPane ?? undefined) : undefined}
      data-cell={cell}
      style={
        {
          ...(width !== undefined && { "--panel-w": `${width}px` }),
          order: place,
          gridArea: area,
          // the bench's seams, which styles.css reads as the parts' sizes
          ...(bench && {
            ...(benchRail !== null && { "--bench-rail-user": `${benchRail}px` }),
            "--bench-dock-f": String(benchDock),
            "--bench-split-user": String(benchSplit),
          }),
        } as CSSProperties
      }
    >
      {bench && <BenchBar repoId={id} pane={shownPane} setPane={(p) => soloBench(id, p)} has={has} />}
      {bench && <BenchSeams />}
      {/* Everything but the shells scrolls in here; the shells sit below it,
          along the panel's bottom edge, whatever the scroll position. */}
      <div className="panel-body" ref={bodyRef} style={zoomStyle(zoom)}>
      <header
        className="panel-head"
        {...panelHead(id, repo.name, movable)}
        // a double-click on the head brings the project to the front, and
        // puts it back from there; its buttons keep theirs
        onDoubleClick={(e) => {
          if (repo.forge || !onBox(e.target, e.currentTarget)) return;
          getSelection()?.removeAllRanges();
          setMode(bench ? "normal" : "focus");
        }}
      >
        <span className="glyph" {...(movable && dragHandle(id, repo.name))}>
          {GLYPH[stateOf(repo)]}
        </span>
        <span className="panel-name" title={repo.path} {...(movable && dragHandle(id, repo.name))}>
          <IdLabel id={repo.id} name={isTreeCard(repo) ? repo.name : undefined} folder />
        </span>
        <Star repoId={repo.id} name={repo.name} onError={showError} />
        {!guided && repo.link && <RepoLink url={repo.link} name={repo.name} />}
        {!guided && many && <PanelMachines id={id} />}
        <span className="spacer" />
        {!repo.forge && (
          <button
            type="button"
            className={`term-new term-focus panel-bench-btn${bench ? " on" : ""}`}
            title={bench ? "Put the project back (Esc, or double-click the head)" : "Bring the project to the front: its changes, shells, app and log in one box (or double-click the head)"}
            aria-label={bench ? "Put the project back" : "Bring the project to the front"}
            aria-pressed={bench}
            onClick={() => setMode(bench ? "normal" : "focus")}
          >
            <Icon name="front" />
          </button>
        )}
        <PanelGear repo={repo} mode={mode} setMode={setMode} body={() => bodyRef.current} solo={solo} screen={screen} toggleScreen={toggleScreen} />
        {!guided && !reads && <RepoMenu repo={repo} onError={showError} />}
        {closable && (
          <button
            type="button"
            className="mini close"
            onClick={() => closePanel(id)}
            aria-label={`Close ${repo.name}`}
          >
            <Icon name="close" />
          </button>
        )}
      </header>

      {guided ? (
        <>
          {many && <PanelAway id={id} />}
          <GuidedPanel repo={repo} onMore={() => setMore(true)} targets={{ run: runRef, save: saveRef }} />
        </>
      ) : (
        <>
          {level === "intermediate" && (
            <div className="guided-less">
              <button type="button" className="mini" onClick={() => setMore(false)}>
                show less
              </button>
            </div>
          )}
          <div className="panel-lede">
            {many && <PanelAway id={id} />}
            {repo.description && (
              <p className="panel-desc" title={repo.description}>
                {repo.description}
              </p>
            )}

            <div className="panel-sub">
              <span className="branch">{st?.branch ?? "—"}</span>
              {st?.upstream && <span className="upstream">⇢ {st.upstream}</span>}
              {(st?.ahead ?? 0) > 0 && <span className="ahead">↑{st?.ahead}</span>}
              {(st?.behind ?? 0) > 0 && <span className="behind">↓{st?.behind}</span>}
              {st?.tip && <RemoteTipChip tip={st.tip} upstream={st.upstream} />}
              <ElsewhereChips st={st} />
              <PeerChips st={repo.peers} />
              {repo.pulls && <Pulls pulls={repo.pulls} name={repo.name} />}
              <TaskChip repoId={repo.id} />
              <NoteChip repoId={repo.id} />
              <span className="when" title={st?.user ? `commits as ${st.user.name} <${st.user.email}>` : undefined}>
                {ago(st?.lastCommit?.at)}
              </span>
            </div>

            {(repoFlow || repoRun) && (
              <div className="panel-run">
                {repoActiveFlow ? (
                  // the runs going beside the workflow keep their chips (FR-073)
                  <>
                    <FlowChip flow={repoActiveFlow} long />
                    {repoLive.map((r) => (
                      <RunChip key={r.id} run={r} named />
                    ))}
                  </>
                ) : repoLive.length > 1 ? (
                  repoLive.map((r) => <RunChip key={r.id} run={r} named />)
                ) : repoRun ? (
                  <RunChip run={repoRun} long />
                ) : (
                  repoFlow && <FlowChip flow={repoFlow} long />
                )}
              </div>
            )}

            <div className="panel-actions">
              <div className="panel-tools" role="group" aria-label={`Open ${repo.name}`}>
                {OPENER_IDS.filter((app) => openers.includes(app)).map((app) => (
                  <button
                    key={app}
                    type="button"
                    className="tool"
                    aria-label={`Open in ${app}`}
                    title={
                      app === "agent"
                        ? "Start the repo's agent (its shell route: Claude Code or Codex) in a terminal here"
                        : app === "herdr"
                          ? "Open this repo as a herdr workspace with the repo's agent running in it"
                          : `Open in ${app}`
                    }
                    onClick={() =>
                      void run(`open-${app}`, async () => {
                        await openApp(id, app);
                      })
                    }
                  >
                    <Icon name={OPENER_ICON[app]} />
                  </button>
                ))}
                {!openers.includes("code") && !repo.host && !repo.forge && backend.sshHost && (
                  <a
                    className="tool"
                    href={`vscode-remote://ssh-remote+${backend.sshHost}${repo.path}`}
                    aria-label="Open in VS Code over Remote-SSH"
                    title="Open this repo in VS Code over Remote-SSH on your own machine"
                  >
                    <Icon name="code" />
                  </a>
                )}
                {!repo.host && !repo.forge && isHome(repo.id) && (
                  <a
                    className="tool panel-library"
                    href={`?view=library&project=${encodeURIComponent(repo.path)}`}
                    aria-label="Library"
                    title="The Library: this repo's tags, notes, links and dev server"
                  >
                    <Icon name="book" />
                  </a>
                )}
                {isHome(repo.id) && <WorkspaceMenu repo={repo} onError={showError} />}
              </div>
              {/* a viewer pulls and pushes nothing (FR-074) */}
              {!reads && (
              <div className="panel-sync">
                <button
                  type="button"
                  className="mini"
                  disabled={busy !== null}
                  onClick={pull}
                >
                  pull
                </button>
                <button
                  type="button"
                  className={st?.ahead ? "mini strong" : "mini"}
                  // A branch with no upstream reports ahead: 0 but still needs its
                  // first push, so only a tracked-and-level branch disables this.
                  disabled={busy !== null || ((st?.ahead ?? 0) === 0 && !!st?.upstream)}
                  title={
                    st?.ahead
                      ? `send ${st.ahead} commit${st.ahead === 1 ? "" : "s"} to ${st.upstream ?? "the remote"}; history marks them ↑ not pushed`
                      : undefined
                  }
                  onClick={push}
                >
                  {busy === "push"
                    ? "pushing…"
                    : `push${st?.ahead ? ` ↑${st.ahead}` : ""}`}
                </button>
              </div>
              )}
            </div>
            <GitNote id={id} note={note} setNote={setNote} retry={lastMove} />

            {access === "denied" && (
              <p className="panel-hint">
                No remote accepts your pushes. Fork the repo, then add your copy as a
                remote to push this branch.
              </p>
            )}

            <ReviewNotesStrip repo={repo} onNote={(kind, text) => setNote({ kind, text })} />

            {rail && !repo.error && <div className="section-rail" role="tablist" aria-orientation={wide ? "vertical" : "horizontal"} aria-label={`Sections of ${repo.name}`} ref={setRailEl} />}
          </div>
          {wide && (
            <PaneSeam
              pane="lede"
              className="lede-seam"
              label={`Width of the summary column of ${repo.name}`}
              dir={1}
              target={(h) => h.parentElement}
              // the section showing keeps LEDE_LEAVES of the body
              room={(h) => (h.parentElement?.getBoundingClientRect().width ?? Infinity) - LEDE_LEAVES}
            />
          )}

          {repo.error ? (
            <p className="panel-error">Could not read this repo: {repo.error}</p>
          ) : (
            <PanelRail.Provider value={rail}>
              {order
                .filter((k) => !hiddenSections.includes(k) && !tabbed.has(k))
                .map((k) => (
                  <PanelSection key={k} k={k} repo={repo} />
                ))}
            </PanelRail.Provider>
          )}
        </>
      )}
      </div>
      {!repo.error && <PanelShells repo={repo} />}
      {/* the tour shows how to ask an agent, run the app and save, none of which a viewer does (FR-074) */}
      {guided && isActive && !onboarded && !hidden && !reads && !dockless() && <Tour targets={tourTargets} onDone={finishTour} />}
    </section>
    </>
  );
}

/** The tab strip over a cell of more than one panel, or over a phone's
 *  tabbed dock: one tab per panel in it, the showing one lit, each with the
 *  repo's state glyph and its own close. Arrow keys move along the strip,
 *  wrapping at either end, and take the focus with them. */
function CellStrip({
  panels,
  active,
  movable,
  label,
  cell,
  area,
}: {
  panels: string[];
  active: string | null;
  movable: boolean;
  /** its name for a screen reader, told apart from the other strips' */
  label: string;
  cell?: string;
  area?: string;
}) {
  const repos = useStore((s) => s.repos);
  const showPanel = useStore((s) => s.showPanel);
  const closePanel = useStore((s) => s.closePanel);
  const closable = useStore((s) => s.settings.panelClose);
  const strip = useRef<HTMLDivElement>(null);
  // The tabs follow `panels`, so a move by keys reorders their nodes and the
  // browser drops the focus from the moved one; it is given back here.
  const refocus = useRef<string | null>(null);
  useEffect(() => {
    const id = refocus.current;
    refocus.current = null;
    if (id === null) return;
    for (const tab of strip.current?.children ?? []) {
      if (tab instanceof HTMLElement && tab.dataset.id === id) tab.focus();
    }
  }, [panels]);
  // the strip scrolls without a scrollbar, so the showing tab must be kept
  // in sight itself: a card click far down the list opens a tab far right
  useEffect(() => {
    strip.current
      ?.querySelector('[aria-selected="true"]')
      ?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [active]);
  const step = (from: HTMLElement, by: 1 | -1) => {
    const row = from.parentElement;
    if (!row) return;
    const next =
      by === 1
        ? (from.nextElementSibling ?? row.firstElementChild)
        : (from.previousElementSibling ?? row.lastElementChild);
    const id = next instanceof HTMLElement ? next.dataset.id : undefined;
    if (id === undefined || !(next instanceof HTMLElement)) return;
    showPanel(id);
    next.focus();
  };
  return (
    <div
      className="dock-tabs cell-strip"
      role="tablist"
      aria-label={label}
      ref={strip}
      data-cell={cell}
      style={{ gridArea: area }}
    >
      {panels.map((id) => {
        const repo = repos.find((r) => r.id === id);
        // a reserved panel is no repo's and keeps its tab, as another
        // machine's panel that is waiting for it does
        const waiting = isReservedPanel(id);
        if (!repo && !waiting && idParts(id)[0] === homeName()) return null;
        const on = id === active;
        const state = repo ? stateOf(repo) : "clean";
        const name = waiting ? panelText(id) : (repo?.name ?? idText(id));
        return (
          <div
            key={id}
            role="tab"
            tabIndex={on ? 0 : -1}
            aria-selected={on}
            data-id={id}
            className={`dock-tab s-${state}${on ? " on" : ""}${repo || waiting ? "" : " waiting"}`}
            title={repo?.path ?? name}
            onClick={() => showPanel(id)}
            // middle click closes, as browser tabs do, while panels close
            onAuxClick={(e) => {
              if (e.button === 1 && closable) closePanel(id);
            }}
            {...(movable && {
              ...dragHandle(id, name),
              "aria-keyshortcuts": "Alt+Shift+ArrowLeft Alt+Shift+ArrowRight",
            })}
            onKeyDown={(e) => {
              // before the plain arrows, which step along the strip
              if (movable && movePanelKey(e, id)) {
                refocus.current = id;
              } else if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                showPanel(id);
              } else if (e.key === "ArrowRight") {
                e.preventDefault();
                step(e.currentTarget, 1);
              } else if (e.key === "ArrowLeft") {
                e.preventDefault();
                step(e.currentTarget, -1);
              }
            }}
          >
            <span className="glyph" aria-hidden="true">
              {isCliPanel(id)
                ? CLI_GLYPH
                : isHealthPanel(id)
                  ? HEALTH_GLYPH
                  : isAgentPanel(id)
                    ? AGENT_GLYPH
                    : isRunPanel(id) || isPopupPanel(id)
                      ? ITEM_GLYPH
                      : waiting
                        ? WAITING_GLYPH
                        : GLYPH[state]}
            </span>
            <span className="dock-tab-name">
              {waiting ? name : <IdLabel id={id} name={repo && isTreeCard(repo) ? repo.name : undefined} />}
            </span>
            {closable && (
              <button
                type="button"
                className="term-x"
                aria-label={`Close the ${name} tab`}
                title="close"
                onClick={(e) => {
                  e.stopPropagation();
                  closePanel(id);
                }}
              >
                ×
              </button>
            )}
          </div>
        );
      })}
    </div>
  );
}

/** what one panel may take: the dock's own max-width (the window less the
 *  tree, a feed on a side and the cards' floor, styles.css) less its 6px
 *  handle; Infinity where nothing caps it. The carousel lifts the cap: there
 *  a panel may be as wide as the body (the window less a feed on a side)
 *  less its handle. */
function dockRoom(dock: HTMLElement | null): number {
  if (!dock) return Infinity;
  const body = dock.parentElement;
  if (body?.classList.contains("carousel")) return body.clientWidth - 6;
  const cap = Number.parseFloat(getComputedStyle(dock).maxWidth);
  return Number.isFinite(cap) ? cap - 6 : Infinity;
}

/** a press here is a control's, never a pan: the head's buttons, links and
 *  menus, a strip's tabs, and the name and glyph that pick the panel up to
 *  move it (`dragHandle`, a pointer drag of its own) */
const NOT_PAN = 'button, a, input, select, textarea, label, [role="button"], [role="tab"], [data-drag-handle], .gear, .star';

/** whether `el`, or anything between it and the dock, scrolls sideways
 *  itself (a wide diff); the dock always does, so it is left out */
function scrollsX(el: Element, dock: HTMLElement): boolean {
  for (let at: Element | null = el; at && at !== dock; at = at.parentElement) {
    if (overflowsX(at.scrollWidth, at.clientWidth, getComputedStyle(at).overflowX)) return true;
  }
  return false;
}

/** each column's left edge along the row, in the dock's scroll px: its
 *  seam's, since the seam is the column's left edge; in visual order. A
 *  phone's row has no seams, so its dots read the panels' own edges (`of`). */
function panelEdges(dock: HTMLElement, of = ":scope > .seam-col"): number[] {
  const base = dock.getBoundingClientRect().left + dock.clientLeft - dock.scrollLeft;
  const edges = new Set<number>();
  for (const el of dock.querySelectorAll(of)) {
    if (el instanceof HTMLElement && el.offsetParent !== null) edges.add(Math.round(el.getBoundingClientRect().left - base));
  }
  return [...edges].sort((a, b) => a - b);
}

/** The dots over a phone's swipe row (FR-008): one per panel in the row's
 *  order, the one showing filled, so the row says what else is open as the
 *  strip does in tabs mode. Each is named in its title, and a tap scrolls
 *  its panel in and shows it. The showing one follows the row's scroll,
 *  read again on every scroll and resize rather than once, so it moves
 *  mid-swipe once the next panel is more than half in (`showingAt`). */
function RowDots({ row, ids }: { row: RefObject<HTMLDivElement | null>; ids: string[] }) {
  const repos = useStore((s) => s.repos);
  const showPanel = useStore((s) => s.showPanel);
  const [at, setAt] = useState(0);
  useEffect(() => {
    const dock = row.current;
    if (!dock) return;
    const read = () => setAt(showingAt(panelEdges(dock, ROW_PANELS), dock.scrollLeft));
    read();
    dock.addEventListener("scroll", read, { passive: true });
    window.addEventListener("resize", read);
    return () => {
      dock.removeEventListener("scroll", read);
      window.removeEventListener("resize", read);
    };
  }, [row, ids]);
  const go = (i: number, id: string) => {
    const dock = row.current;
    const left = dock ? panelEdges(dock, ROW_PANELS)[i] : undefined;
    if (dock && left !== undefined) {
      const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
      dock.scrollTo({ left, behavior: still ? "auto" : "smooth" });
    }
    showPanel(id);
  };
  return (
    <nav className="dock-dots" aria-label="Open panels">
      {ids.map((id, i) => {
        const repo = repos.find((r) => r.id === id);
        const name = isReservedPanel(id) ? panelText(id) : (repo?.name ?? idText(id));
        return (
          <button
            key={id}
            type="button"
            className="dock-dot"
            title={name}
            aria-label={name}
            aria-current={i === at ? "true" : undefined}
            onClick={() => go(i, id)}
          />
        );
      })}
    </nav>
  );
}

/** the swipe row's panels, whose own left edges the dots go by */
const ROW_PANELS = ":scope > .panel";

/** a panel over the window (full screen, filling it, or the bench): a
 *  fixed box that is still the dock's child, so the row behind it must
 *  not pan from its events */
const OVER_ROW = ".panel.surface-full, .panel.panel-bench";

/** whether a panel is over the window now, or `t` is inside one */
function rowCovered(dock: HTMLElement, t: Element | null): boolean {
  if (dock.querySelector(":scope > .panel.surface-full, :scope > .panel.panel-bench")) return true;
  return (t?.closest(OVER_ROW) ?? null) !== null;
}

/** brings a panel's head into the row's sight after it moved or came
 *  forward, without a smooth scroll where the user asked for less motion */
function revealHead(head: Element | null) {
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  head?.scrollIntoView({ inline: "nearest", block: "nearest", behavior: still ? "auto" : "smooth" });
}

/**
 * The carousel's panning, while `on`: the side-by-side row scrolls sideways
 * by a drag, a wheel and Ctrl+Alt+arrow.
 *
 * - A drag on a panel head or a strip's empty space pans, past `PAN_SLOP`,
 *   and so does one on the dock's own background past the last column. The head's name and glyph
 *   stay the handle that picks the panel up to move it (`startPanelDrag`),
 *   and its buttons stay buttons: a press on any of them is theirs, never a pan. A touch
 *   is left alone, since the row already scrolls under a finger.
 * - A vertical wheel over a head or a strip pans; shift+wheel anywhere pans unless what
 *   is under the pointer scrolls sideways itself (`wheelPan`), and a ctrl or
 *   cmd wheel never does, since it is a zoom. The listener captures, so a
 *   terminal in mouse mode never sees a wheel the row took, and a wheel the
 *   row did not take, or could not (it is at that end), is left to whatever
 *   is under it.
 * - Ctrl+Alt+Left/Right anywhere on the page goes to the previous or next
 *   column's edge, captured before a focused terminal can take the keys.
 */
function useCarousel(ref: RefObject<HTMLDivElement | null>, on: boolean) {
  useEffect(() => {
    const dock = ref.current;
    if (!on || !dock) return;
    const onWheel = (e: WheelEvent) => {
      const t = e.target;
      if (!(t instanceof Element) || rowCovered(dock, t)) return;
      const over = t.closest(".panel-head, .cell-strip") ? "head" : "content";
      const dx = wheelTake(e, over, () => scrollsX(t, dock), dock);
      if (dx === 0) return;
      e.preventDefault();
      e.stopPropagation();
      // scrollBy, not scrollLeft: the browser reads it as a scroll with a
      // direction and snaps forward the way a native wheel does, where a
      // new scrollLeft is snapped back to the nearest edge, which is
      // usually the one it left
      dock.scrollBy({ left: dx });
    };
    let stop = () => {};
    const onDown = (e: PointerEvent) => {
      stop();
      const t = e.target;
      if (e.button !== 0 || e.pointerType === "touch" || !(t instanceof Element)) return;
      if (rowCovered(dock, t)) return;
      if (t !== dock && (!t.closest(".panel-head, .cell-strip") || t.closest(NOT_PAN))) return;
      const x0 = e.clientX;
      const left0 = dock.scrollLeft;
      let panning = false;
      const move = (m: PointerEvent) => {
        if (m.pointerId !== e.pointerId) return;
        const d = m.clientX - x0;
        if (!panning) {
          // under the slop it is still a click, which focuses the head
          if (Math.abs(d) < PAN_SLOP) return;
          panning = true;
          dock.setPointerCapture(e.pointerId);
          dock.classList.add("panning");
          getSelection()?.removeAllRanges();
        }
        dock.scrollLeft = left0 - d;
      };
      const up = (u: PointerEvent) => {
        if (u.pointerId !== e.pointerId) return;
        stop();
        // the release that ends a pan is not a click on what it ends over
        if (panning) swallowClick();
      };
      stop = () => {
        window.removeEventListener("pointermove", move);
        window.removeEventListener("pointerup", up);
        window.removeEventListener("pointercancel", up);
        dock.classList.remove("panning");
        stop = () => {};
      };
      window.addEventListener("pointermove", move);
      window.addEventListener("pointerup", up);
      window.addEventListener("pointercancel", up);
    };
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (!e.ctrlKey || !e.altKey || e.shiftKey || e.metaKey) return;
      if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
      // a panel over the window has no row to move behind it
      if (rowCovered(dock, e.target instanceof Element ? e.target : null)) return;
      e.preventDefault();
      e.stopPropagation();
      const left = snapTo(panelEdges(dock), dock.scrollLeft, e.key === "ArrowRight" ? 1 : -1);
      const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
      dock.scrollTo({ left, behavior: still ? "auto" : "smooth" });
    };
    dock.addEventListener("wheel", onWheel, { passive: false, capture: true });
    dock.addEventListener("pointerdown", onDown);
    window.addEventListener("keydown", onKey, { capture: true });
    return () => {
      stop();
      dock.removeEventListener("wheel", onWheel, { capture: true });
      dock.removeEventListener("pointerdown", onDown);
      window.removeEventListener("keydown", onKey, { capture: true });
    };
  }, [ref, on]);
}

/** Lays a draft plan straight onto the dock, as a row seam's drag does
 *  between renders: the row tracks, every cell's area (its panels, its
 *  strip and the seam above it carry `data-cell`) and the column seams'
 *  areas, which reach the last row line. A seam moved past another
 *  column's boundary renumbers the row lines, so the rows alone would
 *  leave the areas on the wrong tracks. */
function paintGrid(dock: HTMLElement, plan: GridPlan) {
  const cells = new Map<string, string>();
  for (const p of Object.values(plan.panels)) cells.set(p.cell, p.area);
  dock.style.gridTemplateRows = rowsTemplate(plan.rows);
  let seam = 0;
  for (const el of dock.children) {
    if (!(el instanceof HTMLElement)) continue;
    const area = el.classList.contains("seam-col")
      ? plan.colSeams[seam++]?.area
      : el.dataset.cell !== undefined
        ? cells.get(el.dataset.cell)
        : undefined;
    if (area !== undefined) el.style.gridArea = area;
  }
}

/** The seam between two cells of a column, at the top of the lower one.
 *  A drag lays the layout it would make onto the dock as it goes, through
 *  the same `resizeSeam` and `gridOf` the store and the render use, so
 *  what shows while dragging is what the release keeps. */
function RowSeam({ seam, layout }: { seam: GridPlan["rowSeams"][number]; layout: DockLayout }) {
  const commit = useStore((s) => s.resizeSeam);
  const [dragging, setDragging] = useState(false);
  // A seam unmounted mid-drag (its cell closed, the window narrowing past
  // PHONE) never sees its pointerup: it ends the drag here, letting go of
  // its cancel too, so a later layout change does not paint it back.
  const ending = useRef<(() => void) | null>(null);
  useEffect(
    () => () => {
      ending.current?.();
      document.body.classList.remove("resizing-rows");
    },
    [],
  );
  const { column, index, area } = seam;
  const start = seamStart(layout, column, index);
  const range = seamRange(layout, column, index);
  const below = layout.columns.find((c) => c.id === column)?.cells[index + 1]?.id;
  const onPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    const dock = e.currentTarget.parentElement;
    if (e.button !== 0 || start === null || !dock) return;
    e.preventDefault();
    const handle = e.currentTarget;
    const { pointerId } = e;
    const y0 = e.clientY;
    // every column spans the dock's height; clientHeight leaves out a
    // sideways scrollbar along the bottom
    const height = dock.clientHeight;
    let at = start;
    let moved = false;
    let release = () => {};
    handle.setPointerCapture(pointerId);
    setDragging(true);
    document.body.classList.add("resizing-rows");
    const move = (ev: globalThis.PointerEvent) => {
      moved = true;
      at = seamDrag(start, ev.clientY - y0, height);
      paintGrid(dock, gridOf(resizeSeam(layout, column, index, at)));
      seamTag(shareWord(at), ev);
    };
    const end = () => {
      ending.current = null;
      release();
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", up);
      handle.removeEventListener("pointercancel", cancel);
      if (handle.isConnected && handle.hasPointerCapture(pointerId)) handle.releasePointerCapture(pointerId);
      setDragging(false);
      document.body.classList.remove("resizing-rows");
      seamTag(null);
    };
    // a click that moved nothing saves nothing
    const up = () => {
      end();
      if (moved) commit(column, index, at);
    };
    // A gesture the system took back, or a layout changed from outside
    // it, paints back the layout this seam was pressed on, which is what
    // React last drew; a new layout then renders over it as usual.
    const cancel = () => {
      end();
      if (moved) paintGrid(dock, gridOf(layout));
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", up);
    handle.addEventListener("pointercancel", cancel);
    release = holdSeam(cancel);
    ending.current = end;
  };
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (start === null || range === null) return;
    // Home and End go to the seam's limits; at a limit, as at a held
    // arrow, resizeSeam keeps the layout and nothing is saved
    const to =
      e.key === "Home"
        ? range.min
        : e.key === "End"
          ? range.max
          : e.key === "ArrowUp" || e.key === "ArrowDown"
            ? start + (e.shiftKey ? 0.08 : 0.02) * (e.key === "ArrowDown" ? 1 : -1)
            : null;
    if (to === null) return;
    e.preventDefault();
    commit(column, index, to);
  };
  return (
    <div
      className={`seam-row${dragging ? " dragging" : ""}`}
      role="separator"
      aria-orientation="horizontal"
      aria-label={seamLabel(layout, column, index, idText)}
      aria-valuenow={Math.round((start ?? 0) * 100)}
      aria-valuemin={Math.round((range?.min ?? 0) * 100)}
      aria-valuemax={Math.round((range?.max ?? 1) * 100)}
      tabIndex={0}
      data-cell={below}
      style={{ gridArea: area }}
      onPointerDown={onPointerDown}
      onKeyDown={onKeyDown}
      // as a column seam resets its width: the two cells share evenly
      onDoubleClick={() => {
        if (range) commit(column, index, range.middle);
      }}
    />
  );
}

/**
 * The panels pinned open on the right, on one grid: columns side by side,
 * each with a seam down its left edge, and cells stacked in a column, each
 * with a seam along its top and, holding more than one panel, a strip of
 * tabs with the one showing below it. Below `PHONE` there is no grid: the
 * flat row of panels a phone has always had, one panel to a page.
 *
 * The panels are the same keyed children of the same element whatever the
 * layout, and their DOM order never changes: they render sorted by id and
 * take their place from `grid-area` (on a phone, CSS `order`), so a move or
 * a change of layout moves no element. Moving one would reload a preview's
 * iframe, and a remount would drop a shell. Strips and seams come after the
 * panels, so their churn never moves one either.
 */
export function Dock() {
  const panels = useStore((s) => s.panels);
  const layout = useStore((s) => s.dockLayout);
  const resizeColumn = useStore((s) => s.resizeColumn);
  const resizeColumns = useStore((s) => s.resizeColumns);
  const carousel = useStore((s) => s.settings.dockCarousel);
  const setSetting = useStore((s) => s.setSetting);
  // below PHONE the dock stays as it was: no grid, nothing drags or moves
  // by keys, and there is no carousel
  const movable = !useMedia(PHONE);
  // no grid either before the layout holds a panel, so nothing auto-places
  const gridded = movable && layout.columns.length > 0;
  // a lone column under the carousel takes the cards' room, as the one
  // panel of a tabbed dock did, with no seam to size it
  const fill = gridded && carousel && layout.columns.length === 1;
  // tabs on a phone: the one strip over the one panel showing, as before
  // there were cells
  const tabbed = useStore((s) => s.settings.openIn === "tabs");
  const active = useStore((s) => s.activePanel);
  const phoneTabs = !movable && tabbed;
  // side by side on a phone with more than one panel: the swipe row, with
  // a band of dots over it saying what else is open (FR-008)
  const phoneRow = !movable && !tabbed && panels.length > 1;
  const showing = phoneTabs ? (active !== null && panels.includes(active) ? active : panels[0]) : undefined;
  const g = useMemo(() => gridOf(layout), [layout]);
  const t = useMemo(() => gridTemplate(layout, g, fill), [layout, g, fill]);
  const placed = useMemo(
    () => placements(layout, panels, gridded ? g : null, showing),
    [layout, panels, gridded, g, showing],
  );
  // the phone's panels in the order they show in, for its strip or its dots
  const rowIds = useMemo(
    () => (movable ? [] : [...panels].sort((a, b) => (placed[a]?.order ?? 0) - (placed[b]?.order ?? 0))),
    [movable, panels, placed],
  );
  const ref = useRef<HTMLDivElement>(null);
  // one column has no row to pan
  useCarousel(ref, carousel && movable && layout.columns.length > 1);
  if (panels.length === 0) return null;
  return (
    <div
      ref={ref}
      className={gridded ? "dock grid" : phoneTabs ? "dock phone-tabs" : phoneRow ? "dock phone-row" : "dock"}
      style={
        gridded ? ({ gridTemplateColumns: t.columns, gridTemplateRows: t.rows, ...t.vars } as CSSProperties) : undefined
      }
    >
      {stableOrder(panels).map((id) => {
        const p = placed[id];
        // the one panel that is no repo's
        if (isWaitingPanel(id)) {
          return <WaitingPanel key={id} area={p?.area} cell={p?.cell} order={p?.order} hidden={p?.hidden} strip={p?.strip} movable={movable} />;
        }
        if (isCliPanel(id)) {
          return <CliPanel key={id} area={p?.area} cell={p?.cell} order={p?.order} hidden={p?.hidden} strip={p?.strip} movable={movable} />;
        }
        if (isHealthPanel(id)) {
          return <HealthPanel key={id} area={p?.area} cell={p?.cell} order={p?.order} hidden={p?.hidden} strip={p?.strip} movable={movable} />;
        }
        if (isAgentPanel(id)) {
          return <AgentPanel key={id} id={id} area={p?.area} cell={p?.cell} order={p?.order} hidden={p?.hidden} strip={p?.strip} movable={movable} />;
        }
        if (isRunPanel(id)) {
          return <RunPanel key={id} id={id} area={p?.area} cell={p?.cell} order={p?.order} hidden={p?.hidden} strip={p?.strip} movable={movable} />;
        }
        if (isPopupPanel(id)) {
          return <PopupPanel key={id} id={id} area={p?.area} cell={p?.cell} order={p?.order} hidden={p?.hidden} strip={p?.strip} movable={movable} />;
        }
        return (
          <RepoPanel
            key={id}
            id={id}
            area={p?.area}
            cell={p?.cell}
            order={p?.order}
            hidden={p?.hidden}
            strip={p?.strip}
            movable={movable}
          />
        );
      })}
      {gridded &&
        g.strips.map(({ cell, area, panels: tabs, active: on }) => (
          <CellStrip
            key={cell}
            cell={cell}
            area={area}
            panels={tabs}
            active={on}
            movable={movable}
            label={`Tabs with ${panelText(on)} showing`}
          />
        ))}
      {phoneTabs && <CellStrip panels={rowIds} active={showing ?? null} movable={false} label="Open repos" />}
      {phoneRow && <RowDots row={ref} ids={rowIds} />}
      {gridded &&
        !fill &&
        g.colSeams.map(({ column, area }) => {
          const at = layout.columns.findIndex((c) => c.id === column);
          const col = layout.columns[at];
          // the column to the left, which a shrink at the dock's widest
          // widens so the seam stays under the pointer; the first has none
          const left = at > 0 ? layout.columns[at - 1] : undefined;
          // the first has the last column instead, whose hidden part it
          // pulls in so the dock can narrow under the pointer
          const last = at === 0 ? layout.columns.at(-1) : undefined;
          const lead = col?.cells[0]?.active;
          return (
            <Resizer
              key={column}
              className="panel-resizer seam-col"
              style={{ gridArea: area }}
              label={lead ? `Width of the ${panelText(lead)} column` : "Width of the column"}
              value={col?.width ?? PANEL.initial}
              min={PANEL.min}
              max={PANEL.max}
              initial={PANEL.initial}
              // the seam sits on the column's left edge, so rightwards shrinks it
              dir={-1}
              cssVar={columnVar(column)}
              target={(h) => h.parentElement}
              fit={(h) => dockRoom(h.parentElement)}
              hold={holdSeam}
              follow
              neighbour={left && { cssVar: columnVar(left.id), value: left.width }}
              trailing={last && { cssVar: columnVar(last.id), value: last.width }}
              onCommit={(px, wider, trail) =>
                left && wider !== undefined
                  ? resizeColumns({ [column]: px, [left.id]: wider })
                  : last && trail !== undefined
                    ? resizeColumns({ [column]: px, [last.id]: trail })
                    : resizeColumn(column, px)
              }
            />
          );
        })}
      {gridded && g.rowSeams.map((seam) => <RowSeam key={`${seam.column}:${seam.index}`} seam={seam} layout={layout} />)}
      {/* after the panels, so showing it or not moves no panel */}
      {movable && (
        <div className="dock-corner">
          <button
            type="button"
            className="mini dock-carousel"
            aria-pressed={carousel}
            aria-label="Carousel"
            title={
              carousel
                ? "Carousel: on. The cards get their column back when it is off"
                : layout.columns.length > 1
                  ? "Carousel: the dock takes the cards' room and scrolls sideways a column at a time"
                  : "Carousel: the dock takes the cards' room"
            }
            onClick={() => setSetting("dockCarousel", !carousel)}
          >
            ⇄
          </button>
        </div>
      )}
      {/* last in the DOM, so a drag's layer coming and going moves nothing */}
      {gridded && <DragLayer />}
    </div>
  );
}
