// Drives a running canopy page the way a person would and says what broke:
// the first load (what comes with the page, what is fetched once it is up),
// every view from its URL and by switching inside one page, the runs pill's
// menu with two runs going, the prompt rail of a chat of twelve messages (its
// ticks, a card, a click, the keys from an empty message box and not from a
// draft, and a phone's bar), a side question asked from a run's box (its
// line, the ask, the thread beside the run and, on a phone, over it), a
// shell that answers and the board grouped by what is open (FR-097: each
// card where the backend's shells put it, that shell's card under agent
// open while a stand-in agent runs in it, and the card's live row drawing
// the shell as an agent on a board grouped by name), the two load failures
// (a view's chunk and xterm's refused), a phone: the top bar's first row
// on the screen, an open panel's section tabs, and no field small enough for
// iOS to zoom the page onto, and the manager: a goal kept in the run log
// opening as ended; a live goal with five cards at 1440, 900 and 390px, its
// equip sheet on a phone, a card's files chip cut inside its lane, and a
// tree card's lane and a project card's lane whose project opens the sheet
// over the goal; the overview with one goal and a project; and the new box at
// 1440 and 390px on a goal (its @ menu, a file's chip) and on a project (the
// words and chip kept, and at 1440 start project sending the form), opened
// from its address, the command line's new and the top bar's + new.
// It drives a right-click's "open in its own window" (FR-084): a repo's panel
// popped out and back, "waiting on you" in a window of its list, a window
// that offers none of itself, a repo's row opened from that list, the view's
// own window, and a phone's copy. The same row on what stands for a thing
// (FR-085): a chat's chip on a card, an agent's row in "waiting on you", the
// board's tile, a chat's row in a window with no dock, a phone's long press on
// a chip, and a shell's row in the shells list. The shell's own screen
// (FR-086): its menu on nothing selected, copy of a word, a paste that runs,
// Shift and the menu key left alone, its window, and a phone's sheet.
// It also drives the level (FR-079): at intermediate the quiet top bar in
// one row with its menu, a turn's commands folded in a run's timeline and
// the start box, which opens on a new worktree where the checkout is in
// use; at advanced the two rows, every step and the pre-flight;
// the board grouped by state at both; and the bar's rows on a phone at each.
// And agents opened as chats (FR-091): the setting, the shells menu's rows, a
// chat started from one as a tab beside the shells, one from the pre-flight in
// the strip, a tab and a window of its own, and the guided panel's foot at
// 1400 px and on a phone. And what a chat's message takes beside words
// (FR-092): the + menu, commands and skills in a first message, files picked,
// pasted and dropped, and the message they went with, at both sizes.
// And quick replies (FR-094): the list changed in Settings, the chips over a
// waiting chat's box at both sizes, a tap that sends, and "say" on a phone's
// key bar under a shell. The list goes to the backend (FR-095), so a second
// browser shows it and a third puts the defaults back, which a fourth, left
// open, takes with no reload (FR-096).
// And the page inside an app shell (FR-093): a stand-in shell's token on
// the page's calls and none in localStorage, the line for an old shell, the
// waiting count sent to the shell, the line for a shell that refuses hello
// with the page still working as in a browser, and the token on a write
// from the Library's frame.
// check.sh starts a scratch server and runs this; it copies the file into
// the browser folder first, where "playwright" resolves.
//   check.ts <base url> <screenshot folder>
import { mkdirSync } from "node:fs";
import type { Locator, Page } from "playwright";
import { launch } from "./launch.ts";

const [base, shots] = process.argv.slice(2);
if (!base || !shots) {
  console.error("usage: check.ts <base url> <screenshot folder>");
  process.exit(2);
}
mkdirSync(shots, { recursive: true });

const VIEWS = ["library", "ports", "sessions", "agents", "manager", "health", "costs", "triggers", "clock", "work", "kit", "secrets", "people"];
/** the chunks the page loads on demand, by the name vite gives each */
const LAZY = ["Sessions", "Secrets", "Kit", "Costs", "Triggers", "Clock", "Library", "AgentsView", "ManagerView", "Work", "People", "xterm"];

const browser = await launch();
const failures: string[] = [];
const notes: string[] = [];
const check = (ok: boolean, what: string) => {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) failures.push(what);
};

/** a phone held upright, with a finger for a pointer */
const PHONE = { viewport: { width: 390, height: 844 }, deviceScaleFactor: 2, hasTouch: true, isMobile: true };

/** a page of its own; `block` refuses that chunk, with the service worker
 *  off, since a fetch the worker makes passes the page's routes by. `routed`
 *  turns the worker off for a page that sets routes of its own, and `phone`
 *  makes the page a phone's. */
async function fresh(block?: string, routed = Boolean(block), phone = false): Promise<Page> {
  const page = await browser.newPage({ ...(phone ? PHONE : { viewport: { width: 1400, height: 900 } }), ...(routed ? { serviceWorkers: "block" as const } : {}) });
  if (block) await page.route(`**/assets/${block}-*.js`, (r) => r.abort());
  page.on("pageerror", (e) => failures.push(`page error: ${e.message}`));
  page.on("console", (m) => {
    if (m.type() === "error") notes.push(`console${block ? ` (${block} refused)` : ""}: ${m.text().slice(0, 160)}`);
  });
  return page;
}

const textOf = async (page: Page, sel: string) => (await page.locator(sel).innerText()).replace(/\s+/g, " ").trim();

/** a manager lane's stage strip: its labels, the ones cut short (wider than
 *  their segment), and how many rows it takes */
const stripOf = (page: Page, lane: string) =>
  page.evaluate((lane) => {
    const segs = [...document.querySelectorAll<HTMLElement>(`${lane} .mgr-steps .step-seg`)];
    return {
      labels: segs.map((el) => el.textContent?.trim() ?? ""),
      cut: segs.filter((el) => el.scrollWidth > el.clientWidth + 1).map((el) => `${el.textContent?.trim() ?? ""} (${el.clientWidth} of ${el.scrollWidth}px)`),
      rows: new Set(segs.map((el) => Math.round(el.getBoundingClientRect().top))).size,
    };
  }, lane);

/** "t5's 8 stages ... on 2 rows": what a strip check says, with what was cut */
const stripWords = (who: string, strip: { labels: string[]; cut: string[]; rows: number }) =>
  `${who}'s ${strip.labels.length} steps (${strip.labels.join(", ")}) read whole on ${strip.rows} ${strip.rows === 1 ? "row" : "rows"}${strip.cut.length ? `; cut: ${strip.cut.join(", ")}` : ""}`;

/** the fields on the page a finger types into whose text is under 16px, where iOS zooms the page */
const smallFields = (page: Page) =>
  page.evaluate(() =>
    [...document.querySelectorAll<HTMLElement>('input:not([type="checkbox"], [type="radio"], [type="range"], [type="file"], [type="submit"], [type="button"], [type="color"], [type="hidden"]), textarea, select')]
      .filter((el) => parseFloat(getComputedStyle(el).fontSize) < 16)
      .map((el) => `${el.tagName.toLowerCase()}${el.className ? `.${String(el.className).trim().split(/\s+/).join(".")}` : ""} ${getComputedStyle(el).fontSize}`),
  );

/** the buttons on the screen under `sel`: how many (`seen`, so a selector
 *  that matches nothing, or buttons all hidden, cannot pass for none short)
 *  and those less than a finger (44px) tall, each as "class 'words' 30px" */
const shortButtons = (page: Page, sel: string) =>
  page.evaluate((sel) => {
    const shown = [...document.querySelectorAll<HTMLElement>(`${sel} button`)].filter((el) => el.getClientRects().length > 0);
    const short = shown
      .filter((el) => el.getBoundingClientRect().height < 43.5)
      .map((el) => `${el.className || "button"} '${(el.getAttribute("aria-label") ?? el.textContent ?? "").trim().slice(0, 24)}' ${Math.round(el.getBoundingClientRect().height)}px`);
    return { seen: shown.length, short };
  }, sel);

/** the right-click menu's row that opens a thing in a window of its own */
const ROW = "open in its own window";

/** A real right-click on `sel` (at `at` inside it, else its middle), and the
 *  menu's rows as text; none when no menu opens. */
async function rowsAt(p: Page, sel: string, at?: { x: number; y: number }): Promise<string[]> {
  await p.locator(sel).first().click({ button: "right", ...(at ? { position: at } : {}) });
  return menuRows(p);
}

/** whether a text box comes to hold this value within a few seconds */
const expectValue = (box: Locator, value: string): Promise<boolean> =>
  box
    .evaluate((el, want) => new Promise<boolean>((done) => {
      const end = Date.now() + 8000;
      const look = () => (el instanceof HTMLTextAreaElement && el.value === want ? done(true) : Date.now() > end ? done(false) : setTimeout(look, 100));
      look();
    }), value)
    .catch(() => false);

/** the open menu's rows as text; none when no menu opens */
async function menuRows(p: Page): Promise<string[]> {
  const shown = await p.locator(".ctx-menu").first().waitFor({ timeout: 5000 }).then(() => true, () => false);
  // the menu settles in over 140ms
  await p.waitForTimeout(300);
  return shown ? (await p.locator('.ctx-menu [role="menuitem"]').allInnerTexts()).map((t) => t.replace(/\s+/g, " ").trim()) : [];
}

/** A contextmenu event as a browser sends one, at a point: a keyboard's at
 *  0,0, a long press where the finger is. Playwright's own dispatchEvent
 *  makes a plain Event with no point at all. */
const menuEvent = (p: Page, sel: string, at: { x: number; y: number }) =>
  p
    .locator(sel)
    .first()
    .evaluate((el, at) => {
      el.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: at.x, clientY: at.y, button: 2 }));
    }, at);

/** Presses the open menu's first window row; the window it opens, if any,
 *  once it has loaded a web address, since WebKit can hand a new window
 *  over before it has one. */
async function pick(p: Page): Promise<Page | null> {
  const [win] = await Promise.all([
    p.context().waitForEvent("page", { timeout: 8000 }).catch(() => null),
    p.locator('.ctx-menu [role="menuitem"]', { hasText: ROW }).first().click({ timeout: 4000 }).catch(() => undefined),
  ]);
  await win?.waitForURL((u) => u.protocol === "http:" || u.protocol === "https:", { waitUntil: "load", timeout: 8000 }).catch(() => undefined);
  await win?.waitForLoadState("load");
  return win;
}

async function openShell(page: Page) {
  await page.goto(`${base}/`, { waitUntil: "load" });
  await page.waitForSelector(".app", { timeout: 20_000 });
  // the demo card (the sidebar lists it first) opens its panel, where the shells are
  await page.locator(".app-view").getByText("demo", { exact: true }).last().click();
  await page.getByRole("button", { name: "New shell" }).first().click({ timeout: 15_000 });
}

/** Stands in for the canopy app's shell (FR-093) on every load of the page:
 *  a `window.__TAURI__` whose invoke answers `hello` with `hello`, resolves
 *  the other commands hello names, refuses the rest, and records each call
 *  as `{ cmd, args }` in `window.__shellCalls`. A null `hello` refuses every
 *  command, hello too, as the Mac app does for a page on an https backend.
 *  The shell tells the page things by a `canopy-shell` event on its window,
 *  which a check dispatches. */
async function fakeShell(page: Page, hello: ({ commands: string[] } & Record<string, unknown>) | null) {
  await page.addInitScript((hello) => {
    const w = window as unknown as { __TAURI__?: unknown; __shellCalls?: { cmd: string; args?: unknown }[] };
    const calls: { cmd: string; args?: unknown }[] = [];
    w.__shellCalls = calls;
    const off = Object.assign(() => {}, { unregister: () => Promise.resolve() });
    w.__TAURI__ = {
      core: {
        invoke: (cmd: string, args?: unknown) => {
          calls.push(args === undefined ? { cmd } : { cmd, args });
          if (hello === null) return Promise.reject(new Error("hello answers only over the app's own protocol"));
          if (cmd === "hello") return Promise.resolve(hello);
          return hello.commands.includes(cmd) ? Promise.resolve(null) : Promise.reject(new Error(`${cmd} is not a command of this shell`));
        },
        addPluginListener: () => Promise.resolve(off),
      },
    };
  }, hello);
}

try {
  {
    const page = await fresh();
    // when .app first exists, on the page's own clock: the chunks come in the
    // first idle moment, which on a slow box falls before `load`, since the
    // fonts hold that back, so a time taken after it counts them as the page's
    await page.addInitScript(() => {
      new MutationObserver((_, watch) => {
        if (!document.querySelector(".app")) return;
        document.documentElement.dataset["upAt"] = String(performance.now());
        watch.disconnect();
      }).observe(document, { childList: true, subtree: true });
    });
    await page.goto(`${base}/`, { waitUntil: "load" });
    await page.waitForSelector(".app", { timeout: 20_000 });
    await page.waitForTimeout(7000);
    const { up, js } = await page.evaluate(() => ({
      up: Number(document.documentElement.dataset["upAt"]),
      js: performance.getEntriesByType("resource").filter((e) => e.name.endsWith(".js"))
        .map((e) => ({ name: e.name.split("/").pop()!.replace(/-[A-Za-z0-9_-]{8}\.js$/, ""), at: e.startTime })),
    }));
    const before = js.filter((j) => j.at <= up).map((j) => j.name);
    const after = js.filter((j) => j.at > up).map((j) => j.name);
    check(!LAZY.some((n) => before.includes(n)), `the page loads without the on-demand chunks (with it: ${before.join(" ")})`);
    check(LAZY.every((n) => after.includes(n)), `once it is up it fetches them all (${after.join(" ")})`);
    await page.screenshot({ path: `${shots}/board.png` });
    await page.close();
  }

  for (const v of VIEWS) {
    const page = await fresh();
    await page.goto(`${base}/?view=${v}`, { waitUntil: "load" });
    await page.waitForSelector(".app-view", { timeout: 20_000 });
    await page.waitForTimeout(1000);
    const text = await textOf(page, ".app-view");
    // a view the page does not know shows the board, which has text too; a
    // view of its own has the plain nav over it, not the board's top bar
    const own = (await page.locator("header.app-nav").count()) > 0;
    check(
      own && text.length > 0 && !text.includes("could not load") && !text.startsWith("Loading…"),
      `${v} opens from its URL: ${own ? `"${text.slice(0, 60)}"` : "the page shows the board instead"}`,
    );
    await page.screenshot({ path: `${shots}/${v}.png` });
    await page.close();
  }

  {
    const page = await fresh();
    await page.goto(`${base}/`, { waitUntil: "load" });
    await page.waitForSelector(".app", { timeout: 20_000 });
    const seen: string[] = [];
    for (const v of ["agents", "work", "kit", "sessions", "git"]) {
      // what the view tabs do: a new URL, then the popstate the app listens for
      await page.evaluate((view) => {
        const url = new URL(location.href);
        if (view === "git") url.searchParams.delete("view");
        else url.searchParams.set("view", view);
        history.pushState(null, "", url);
        dispatchEvent(new PopStateEvent("popstate"));
      }, v);
      await page.waitForTimeout(800);
      const text = await textOf(page, ".app");
      if (text.includes("could not load") || text.includes("Loading…")) seen.push(v);
    }
    check(seen.length === 0, `switching views inside one page${seen.length ? `: stuck on ${seen.join(", ")}` : ""}`);
    await page.close();
  }

  {
    // the page inside an app shell: its token comes from the shell's hello,
    // rides on the page's calls and never lands in localStorage; a shell
    // older than the page gets one line, a current one none
    const origin = new URL(base).origin;
    const OLD = "This canopy app is older than this page expects. Update the app.";
    for (const version of [0, 1]) {
      const page = await fresh(undefined, true);
      await fakeShell(page, { version, platform: "macos", commands: ["hello", "token_set", "token_remove", "set_count"], tokens: { [`canopy.token.${origin}`]: "t-fake" }, vault: "ok", notes: "default" });
      const carried = page.waitForRequest((r) => r.url().startsWith(`${origin}/api/`) && r.headers()["x-canopy-token"] === "t-fake", { timeout: 20_000 }).then(() => true, () => false);
      await page.goto(`${base}/`, { waitUntil: "load" });
      await page.waitForSelector(".app", { timeout: 20_000 });
      const sent = await carried;
      await page.waitForTimeout(1000);
      const { kept, asked, counts } = await page.evaluate(() => {
        const calls = (window as unknown as { __shellCalls?: { cmd: string; args?: unknown }[] }).__shellCalls ?? [];
        return {
          kept: Object.keys(localStorage).filter((k) => k.startsWith("canopy.token.")),
          asked: calls.filter((c) => c.cmd === "hello").length,
          counts: calls.filter((c) => c.cmd === "set_count").map((c) => JSON.stringify(c.args)),
        };
      });
      // the page tells the shell what waits on the person, for the menu bar
      // item and the dock badge, once it has loaded
      check(counts.length > 0, `inside a version ${version} app shell the page sends its waiting count once it loads (${counts.join(", ") || "never sent"})`);
      const said = await page.getByText(OLD).isVisible().catch(() => false);
      await page.screenshot({ path: `${shots}/app-shell-v${version}.png` });
      check(
        sent && kept.length === 0 && asked === 1 && said === (version === 0),
        `inside a version ${version} app shell the page asks hello once (${asked}), sends its token on an /api/ call (${sent ? "sent" : "not sent"}), keeps none in localStorage (${kept.length ? kept.join(", ") : "none"}) and ${version === 0 ? "says" : "does not say"} the app is too old (${said ? "said" : "not said"})`,
      );
      if (version === 1) {
        // another page of this origin changed a token: the shell says so by
        // its event on this window, and the page asks hello again for it
        const hellos = () => page.evaluate(() => ((window as unknown as { __shellCalls?: { cmd: string }[] }).__shellCalls ?? []).filter((c) => c.cmd === "hello").length);
        await page.evaluate((key) => window.dispatchEvent(new CustomEvent("canopy-shell", { detail: { type: "token-changed", key, from: "another-page" } })), `canopy.token.${origin}`);
        const again = await page.waitForFunction(() => ((window as unknown as { __shellCalls?: { cmd: string }[] }).__shellCalls ?? []).filter((c) => c.cmd === "hello").length > 1, undefined, { timeout: 5_000 }).then(() => true, () => false);
        check(again, `inside an app shell the page asks hello again when the shell's canopy-shell event tells it of another page's token change (${await hellos()} hellos)`);
      }
      await page.close();
    }
    {
      // a shell that refuses hello, as the Mac app does for a page on an
      // https backend: the page says it cannot reach the bridge and runs as
      // a browser page, its token in localStorage and on its calls
      const NO_BRIDGE = "This canopy app cannot reach its bridge from this address yet";
      const page = await fresh(undefined, true);
      await fakeShell(page, null);
      await page.addInitScript((key) => localStorage.setItem(key, "t-local"), `canopy.token.${origin}`);
      const carried = page.waitForRequest((r) => r.url().startsWith(`${origin}/api/`) && r.headers()["x-canopy-token"] === "t-local", { timeout: 20_000 }).then(() => true, () => false);
      await page.goto(`${base}/`, { waitUntil: "load" });
      await page.waitForSelector(".app", { timeout: 20_000 });
      const sent = await carried;
      await page.waitForTimeout(1000);
      const said = await page.getByText(NO_BRIDGE).isVisible().catch(() => false);
      const old = await page.getByText(OLD).isVisible().catch(() => false);
      const cmds = await page.evaluate(() => ((window as unknown as { __shellCalls?: { cmd: string }[] }).__shellCalls ?? []).map((c) => c.cmd));
      await page.screenshot({ path: `${shots}/app-shell-no-bridge.png` });
      check(
        said && !old && sent && cmds.join(",") === "hello",
        `inside an app shell that refuses hello the page says it cannot reach the bridge (${said ? "said" : "not said"}), sends its localStorage token on an /api/ call as a browser page does (${sent ? "sent" : "not sent"}) and asks the shell nothing more (${cmds.join(", ") || "nothing"})`,
      );
      await page.close();
    }
    for (const phone of [false, true]) {
      // a shell that could not read its token store: the page says so in one
      // line with a way to ask again, which loads the page anew
      const DOWN = "The canopy app could not reach its token store";
      const size = phone ? "on a phone" : "at 1400 px";
      const page = await fresh(undefined, true, phone);
      await fakeShell(page, { version: 1, platform: "macos", commands: ["hello", "token_set", "token_remove", "set_count"], tokens: {}, vault: "unavailable", notes: "default" });
      await page.goto(`${base}/`, { waitUntil: "load" });
      await page.waitForSelector(".app", { timeout: 20_000 });
      const said = await page.getByText(DOWN).isVisible().catch(() => false);
      const over = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      await page.screenshot({ path: `${shots}/app-shell-store-down${phone ? "-phone" : ""}.png` });
      const loaded = page.waitForEvent("load", { timeout: 15_000 }).then(() => true, () => false);
      await page.locator(".app-note button", { hasText: "try again" }).click();
      const again = await loaded;
      check(
        said && over <= 1 && again,
        `inside an app shell whose token store is down, ${size}, the page says so (${said ? "said" : "not said"}) without scrolling sideways (${over}px over), and try again loads it anew (${again ? "loaded" : "did not load"})`,
      );
      await page.close();
    }
    for (const phone of [false, true]) {
      // a sign-in an older app left in the page's own storage: the page uses
      // the shell's token, offers to remove the old one, and removes only it
      const LEFT = "This window's own storage still holds a sign-in";
      const size = phone ? "on a phone" : "at 1400 px";
      const key = `canopy.token.${origin}`;
      const page = await fresh(undefined, true, phone);
      await fakeShell(page, { version: 1, platform: "macos", commands: ["hello", "token_set", "token_remove", "set_count"], tokens: { [key]: "t-fake" }, vault: "ok", notes: "default" });
      await page.addInitScript((key) => {
        localStorage.setItem(key, "t-old");
        localStorage.setItem("canopy.check-kept", "yes");
      }, key);
      const sent = new Set<string>();
      page.on("request", (r) => {
        const token = r.headers()["x-canopy-token"];
        if (token) sent.add(token);
      });
      await page.goto(`${base}/`, { waitUntil: "load" });
      await page.waitForSelector(".app", { timeout: 20_000 });
      await page.waitForTimeout(1000);
      const said = await page.getByText(LEFT).isVisible().catch(() => false);
      await page.screenshot({ path: `${shots}/app-shell-left-token${phone ? "-phone" : ""}.png` });
      await page.locator(".app-note button", { hasText: "remove it" }).click();
      await page.waitForTimeout(300);
      const gone = !(await page.getByText(LEFT).isVisible().catch(() => false));
      const kept = await page.evaluate(() => Object.keys(localStorage).filter((k) => k.startsWith("canopy.token.") || k === "canopy.check-kept"));
      check(
        said && gone && kept.join(",") === "canopy.check-kept" && [...sent].join(",") === "t-fake",
        `inside an app shell, ${size}, a sign-in left in the page's own storage is offered for removal (${said ? "offered" : "not offered"}), never sent (${[...sent].join(", ") || "no token sent"}), and remove it takes only that (${kept.join(", ") || "nothing left"}) and the line with it (${gone ? "gone" : "still there"})`,
      );
      await page.close();
    }
    for (const phone of [false, true]) {
      // a phone's shell keeps no tokens and says so: the page's own storage
      // is the store, as in a browser, so the sign-in there rides on the
      // page's calls, nothing offers to remove it, and no token goes to the
      // shell. Settings names the app and has the way to its backends screen
      const LEFT = "This window's own storage still holds a sign-in";
      const size = phone ? "on a phone" : "at 1400 px";
      const page = await fresh(undefined, true, phone);
      await fakeShell(page, { version: 1, platform: "android", commands: ["hello", "show_backends"], tokens: {}, vault: "page", notes: "denied" });
      await page.addInitScript((key) => localStorage.setItem(key, "t-page"), `canopy.token.${origin}`);
      const carried = page.waitForRequest((r) => r.url().startsWith(`${origin}/api/`) && r.headers()["x-canopy-token"] === "t-page", { timeout: 20_000 }).then(() => true, () => false);
      await page.goto(`${base}/`, { waitUntil: "load" });
      await page.waitForSelector(".app", { timeout: 20_000 });
      const sent = await carried;
      await page.waitForTimeout(1000);
      const offered = await page.getByText(LEFT).isVisible().catch(() => false);
      const notes = await page.locator(".app-note").count();
      await page.getByRole("button", { name: "Settings", exact: true }).first().click();
      await page.locator('[role="tab"][id$="-tab-device"]').click();
      const row = page.locator(".settings-row", { has: page.locator(".panel-label", { hasText: "canopy app" }) });
      await row.scrollIntoViewIfNeeded();
      const words = (await row.locator(".settings-hint").innerText().catch(() => "")).trim();
      const over = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      const install = (await page.locator(".settings-row", { has: page.locator(".panel-label", { hasText: "installed page" }) }).locator(".settings-hint").first().innerText().catch(() => "")).trim();
      check(install.includes("nothing to install here"), `inside the app, ${size}, the installed page row says there is nothing to install (${install || "no row"})`);
      await page.screenshot({ path: `${shots}/app-shell-phone-shell${phone ? "-phone" : ""}.png` });
      await row.getByRole("button", { name: "backends" }).click();
      await page.waitForTimeout(300);
      const { kept, calls } = await page.evaluate(() => ({
        kept: Object.keys(localStorage).filter((k) => k.startsWith("canopy.token.")).length,
        calls: ((window as unknown as { __shellCalls?: { cmd: string }[] }).__shellCalls ?? []).map((c) => c.cmd),
      }));
      const asked = calls.filter((c) => c !== "hello");
      check(
        sent && !offered && notes === 0 && kept === 1 && words.includes("on Android") && over <= 1 && asked.join(",") === "show_backends",
        `inside a phone's app shell, ${size}, the sign-in in the page's own storage rides on its calls (${sent ? "sent" : "not sent"}) and stays there (${kept} kept, ${offered ? "removal offered" : "no removal offered"}, ${notes} app lines), Settings names the app (${words || "no row"}) without scrolling sideways (${over}px over), and its backends button is all the shell is asked (${asked.join(", ") || "nothing"})`,
      );
      await page.close();
    }
    // the Library's frame inside an app shell: a write from the dashboard's
    // own fetch carries the shell's token, which the frame asks its parent
    // page for, since localStorage holds none. The write is answered here.
    const page = await fresh(undefined, true);
    await fakeShell(page, { version: 1, platform: "macos", commands: ["hello", "token_set", "token_remove"], tokens: { [`canopy.token.${origin}`]: "t-fake" }, vault: "ok", notes: "default" });
    let carried = null as string | null;
    await page.route("**/library/check-token", (r) => {
      carried = r.request().headers()["x-canopy-token"] ?? "";
      return r.fulfill({ json: {} });
    });
    await page.goto(`${base}/?view=library`, { waitUntil: "load" });
    // bridge.js moves the dashboard's controls into the rail, so a rail says it ran
    const ran = await page.frameLocator(".library-frame").locator(".wrap > aside.rail").waitFor({ timeout: 30_000 }).then(() => true, () => false);
    const frame = page.frames().find((f) => f !== page.mainFrame() && f.url().startsWith(`${origin}/library/`));
    const status = frame ? await frame.evaluate(() => fetch("/library/check-token", { method: "POST", body: "{}" }).then((r) => r.status, () => 0)) : 0;
    const kept = await page.evaluate(() => Object.keys(localStorage).filter((k) => k.startsWith("canopy.token.")));
    check(
      ran && status === 200 && carried === "t-fake" && kept.length === 0,
      `inside an app shell the Library's frame sends the shell's token on a POST under /library/ (${!ran ? "the frame never ran its bridge" : carried === null ? "no request" : carried ? "token sent" : "no token"}) and the page keeps none in localStorage (${kept.length ? kept.join(", ") : "none"})`,
    );
    await page.close();
  }

  {
    // A phone. Three things broke here unseen until 2026-11-09: the top
    // bar's first row ran past the right edge, an open panel's section tabs
    // were squeezed to no height, and fields under 16px made iOS zoom the
    // page. 344px is a folded phone's cover screen, the narrowest the bar is
    // fitted to; at 280px the row has more than it can hold, which is the
    // owner's full row of chips at 390px, and it has to wrap, not run off.
    // A scratch server has no voice model, so /api/voice is answered here:
    // the mic is the row's widest button. The panel is twin's, which
    // check.sh leaves with work in it.
    const page = await fresh(undefined, true, true);
    await page.route("**/api/voice", (r) => (r.request().method() === "GET" ? r.fulfill({ json: { model: "check", live: null, dictate: false } }) : r.continue()));
    await page.goto(`${base}/`, { waitUntil: "load" });
    await page.waitForSelector(".topbar.phone", { timeout: 20_000 });
    for (const width of [390, 344, 280]) {
      await page.setViewportSize({ width, height: 844 });
      await page.waitForTimeout(500);
      const row = await page.evaluate(() => {
        const edge = document.documentElement.clientWidth;
        const past = [...document.querySelectorAll<HTMLElement>(".topbar.phone > .tb-line:first-child :is(button, a)")]
          .filter((el) => el.getClientRects().length > 0)
          .filter((el) => el.getBoundingClientRect().right > edge + 0.5 || el.getBoundingClientRect().left < -0.5)
          .map((el) => el.getAttribute("aria-label") ?? el.textContent?.trim() ?? el.className);
        return { past, wider: document.documentElement.scrollWidth - edge, buttons: document.querySelectorAll(".topbar.phone > .tb-line:first-child :is(button, a)").length };
      });
      check(
        row.buttons > 3 && row.past.length === 0 && row.wider <= 0,
        `at ${width}px the top bar's first row keeps its ${row.buttons} buttons on the screen${row.past.length ? ` (past the edge: ${row.past.join(", ")})` : ""}${row.wider > 0 ? ` (the page is ${row.wider}px wider than the screen)` : ""}`,
      );
    }
    await page.setViewportSize(PHONE.viewport);
    await page.screenshot({ path: `${shots}/phone.png` });
    // section tabs are the advanced panel's; this new browser opened on
    // intermediate, whose guided panel has none
    await page.evaluate(() => localStorage.setItem("canopy.settings", JSON.stringify({ level: "advanced", onboarded: true })));
    await page.goto(`${base}/?repo=twin`, { waitUntil: "load" });
    const rail = page.locator(".section-rail").first();
    const shown = await rail.waitFor({ timeout: 15_000 }).then(() => true, () => false);
    await page.waitForTimeout(800);
    const height = shown ? ((await rail.boundingBox())?.height ?? 0) : 0;
    const tabs = shown ? await rail.locator('[role="tab"]').count() : 0;
    check(height >= 24 && tabs > 1, `on a phone an open panel shows its section tabs (${tabs} tabs in a rail ${Math.round(height)}px tall)`);
    const small = await smallFields(page);
    check(small.length === 0, `with a finger for a pointer no field is under 16px, where iOS zooms the page${small.length ? `: ${[...new Set(small)].join(", ")}` : ""}`);
    await page.screenshot({ path: `${shots}/phone-panel.png` });
    await page.close();
  }

  {
    // The level (FR-079), which a new browser has at intermediate: the quiet
    // top bar in one row with its menu, a turn's commands folded in a run's
    // timeline, and one start box in place of the pre-flight. Then the same
    // page at advanced: every chip in two rows, every step, the pre-flight's
    // dialog. The board is grouped by state at both. The run is made up, as
    // the runs pill's are, and the tree says the backend has claude: a
    // scratch server has none, which switches a card's jobs off.
    const probe = await fresh(undefined, true);
    const tree = (await (await probe.request.get(`${base}/api/tree`)).json()) as { repos: { id: string; name: string }[] };
    await probe.close();
    const now = Date.now();
    const tool = (id: string, ago: number, title: string) => ({ id, at: now - ago, kind: "tool", tool: { name: "Bash", title, status: "ok", output: "ok" } });
    const runs = [
      {
        id: "level-chat",
        repoId: tree.repos.find((r) => r.name === "demo")?.id ?? "demo",
        action: "chat",
        verb: "chat",
        progress: "replying",
        expectsChange: false,
        chat: true,
        harness: "claude",
        note: "",
        status: "idle",
        startedAt: now - 120_000,
        prompt: null,
        steps: [
          { id: "l1", at: now - 100_000, kind: "user", text: "Does the build pass?" },
          tool("l2", 98_000, "git status"),
          tool("l3", 90_000, "bun run build"),
          tool("l4", 62_000, "ls dist/web"),
          { id: "l5", at: now - 58_000, kind: "text", text: "The build passes." },
        ],
      },
    ];
    /** the lines the top bar's visible controls sit on: two controls whose
     *  middles are within 12px of each other share a line, whatever the
     *  fonts of the machine do to a pixel */
    const barRows = (page: Page) =>
      page.evaluate(() => {
        const mids: number[] = [];
        for (const el of document.querySelectorAll<HTMLElement>(".topbar button, .topbar a, .topbar input")) {
          const r = el.getBoundingClientRect();
          if (r.width === 0 || r.height === 0) continue;
          const mid = r.top + r.height / 2;
          if (!mids.some((m) => Math.abs(m - mid) < 12)) mids.push(mid);
        }
        return mids.length;
      });
    const at = async (level: "intermediate" | "advanced", phone = false, prep?: (page: Page) => Promise<void>) => {
      const page = await fresh(undefined, true, phone);
      await page.addInitScript((saved) => localStorage.setItem("canopy.settings", JSON.stringify(saved)), { level, onboarded: true, sort: "state" });
      await page.route("**/api/runs", (r) => (r.request().method() === "GET" ? r.fulfill({ json: runs }) : r.continue()));
      await page.route("**/api/tree", async (r) => {
        if (r.request().method() !== "GET") return r.continue();
        const res = await r.fetch();
        const body = (await res.json()) as { backend?: Record<string, unknown> };
        return r.fulfill({ response: res, json: { ...body, backend: { ...body.backend, harnesses: ["claude"] } } });
      });
      // last, so its routes run before the ones above
      if (prep) await prep(page);
      await page.goto(`${base}/`, { waitUntil: "load" });
      await page.waitForSelector(".card", { timeout: 20_000 });
      await page.waitForTimeout(500);
      return page;
    };
    const lines = (page: Page) =>
      page.evaluate(() => [...document.querySelectorAll(".sheet-back .steps > li")].map((li) => [...li.classList].find((c) => c.startsWith("k-")) ?? ""));

    {
      // a new browser opens on intermediate and keeps it after a reload: the
      // page writes its layout as it loads, which once made the next load
      // take it for a browser from before levels and drop it on advanced
      const page = await fresh();
      await page.goto(`${base}/`, { waitUntil: "load" });
      await page.waitForSelector(".card", { timeout: 20_000 });
      await page.waitForTimeout(1500);
      const first = await page.locator(".bar-more-btn").count();
      await page.reload({ waitUntil: "load" });
      await page.waitForSelector(".card", { timeout: 20_000 });
      await page.waitForTimeout(500);
      const again = await page.locator(".bar-more-btn").count();
      check(first === 1 && again === 1, `a new browser opens on the quiet page and keeps it after a reload (its more menu ${first ? "there" : "missing"}, then ${again ? "there" : "missing"})`);
      await page.close();
    }

    for (const level of ["intermediate", "advanced"] as const) {
      const quiet = level === "intermediate";
      const page = await at(level);
      const groups = await page.evaluate(() =>
        [...document.querySelectorAll(".grid-group")].map((g) => `${g.querySelector(".head-toggle")?.textContent?.trim().match(/^(needs you|working|unread|idle)/)?.[0] ?? "?"}: ${[...g.querySelectorAll(".card-name")].map((n) => n.textContent).join(",")}`),
      );
      check(groups.join(" | ") === "unread: demo | idle: twin", `at ${level} the board grouped by state reads "${groups.join(" | ")}"`);

      const rows = await barRows(page);
      const more = page.locator(".bar-more-btn");
      if (quiet) {
        check(rows === 1 && (await more.count()) === 1, `at intermediate the top bar is one row with its menu at its end (${rows} rows)`);
        await more.click();
        const picks = page.locator('.bar-more [role="radio"]');
        await picks.first().waitFor({ timeout: 4000 }).catch(() => undefined);
        const names = (await picks.allInnerTexts()).map((t) => t.split("\n")[0]?.trim() ?? "");
        check(names.length >= 10 && names.some((n) => n.startsWith("live runs")) && names.includes("select repos"), `the bar's menu lists each chip by name: ${names.length}, among them "${names.slice(0, 3).join('", "')}"`);
        await page.waitForTimeout(300);
        await page.screenshot({ path: `${shots}/level-bar-menu.png` });
        // a pick does what the chip does, and a chip with something to say is on the bar
        await picks.filter({ hasText: "select repos" }).click();
        await page.waitForTimeout(400);
        const shown = await page.evaluate(() => document.querySelector('[data-tuck="select"]')?.classList.contains("quiet") === false);
        // x is the chip's own key, and it still works with the chip put away
        await page.keyboard.press("x");
        await page.waitForTimeout(400);
        const away = await page.evaluate(() => document.querySelector('[data-tuck="select"]')?.classList.contains("quiet") === true);
        check(shown && away, `a pick of select repos starts the picking and brings its chip to the bar (${shown}); x ends it and the chip leaves (${away})`);
        // a list opened from the menu by the keys closes on Escape, its chip
        // leaves the bar, and the focus goes back to the menu's button
        await more.focus();
        await page.keyboard.press("Enter");
        const grouping = page.locator('.bar-more [role="radio"]', { hasText: "grouping" }).first();
        await grouping.waitFor({ timeout: 4000 }).catch(() => undefined);
        await grouping.focus();
        await page.keyboard.press("Enter");
        const opened = await page.waitForSelector('[data-tuck="sort"] [aria-expanded="true"]', { timeout: 4000 }).then(() => true, () => false);
        await page.keyboard.press("Escape");
        await page.waitForTimeout(400);
        const back = await page.evaluate(() => document.activeElement?.classList.contains("bar-more-btn") === true);
        check(opened && back, `the grouping opened from the menu by the keys (${opened}) hands the focus back to the menu's button on Escape (${back})`);
      } else {
        check(rows === 2 && (await more.count()) === 0, `at advanced the top bar keeps its two rows and has no menu of the rest (${rows} rows)`);
      }
      await page.screenshot({ path: `${shots}/level-${level}.png` });

      // the timeline: one turn of three commands between a message and the reply
      await page.locator(".card", { has: page.locator(".card-name", { hasText: /^demo$/ }) }).first().locator(".card-more button").first().click();
      await page.locator('[role="menuitem"].live').first().click();
      await page.waitForSelector(".sheet-back .steps", { timeout: 5000 });
      const got = await lines(page);
      if (quiet) {
        const fold = page.locator(".sheet-back .fold-line");
        const says = (await fold.first().innerText().catch(() => "")).replace(/\s+/g, " ").trim();
        await fold.first().click();
        const opened = await lines(page);
        await fold.first().click();
        const folded = await lines(page);
        check(
          got.join(" ") === "k-user k-fold k-text" && says === "worked for 40s · 3 steps" && opened.filter((k) => k === "k-tool").length === 3 && folded.join(" ") === got.join(" "),
          `at intermediate a turn's commands fold into one line, "${says}", that a click opens and a second folds (${got.join(" ")}; open: ${opened.join(" ")})`,
        );
        // a fold left open stays open when the sheet closes and opens again
        await fold.first().click();
        await page.keyboard.press("Escape");
        await page.waitForSelector(".sheet-back", { state: "detached", timeout: 5000 }).catch(() => undefined);
        await page.locator(".card", { has: page.locator(".card-name", { hasText: /^demo$/ }) }).first().locator(".card-more button").first().click();
        await page.locator('[role="menuitem"].live').first().click();
        await page.waitForSelector(".sheet-back .steps", { timeout: 5000 });
        const again = await lines(page);
        await page.locator(".sheet-back .fold-line").first().click();
        check(again.filter((k) => k === "k-tool").length === 3, `a fold left open is open when the run's sheet opens again (${again.join(" ")})`);
      } else {
        check(got.join(" ") === "k-user k-tool k-tool k-tool k-text", `at advanced the timeline shows every step (${got.join(" ")})`);
      }
      await page.screenshot({ path: `${shots}/level-${level}-timeline.png` });
      await page.keyboard.press("Escape");
      await page.waitForSelector(".sheet-back", { state: "detached", timeout: 5000 }).catch(() => undefined);

      // the start: ask on twin
      const card = page.locator(".card", { has: page.locator(".card-name", { hasText: /^twin$/ }) }).first();
      await card.locator(".card-more button").first().click();
      await page.locator('[role="menuitem"]', { hasText: "ask the agent" }).first().click();
      await page.waitForSelector(".sheet-back .sheet", { timeout: 5000 });
      await page.waitForTimeout(400);
      if (quiet) {
        const chips = await page.evaluate(() => [...document.querySelectorAll<HTMLElement>(".start-box .start-chip")].map((c) => `${c.dataset["chip"]}${c.tagName === "BUTTON" ? " (menu)" : ""}: ${c.textContent?.trim()}`));
        const focused = await page.evaluate(() => document.activeElement?.classList.contains("start-words") === true);
        check(
          chips.length === 4 && chips[0] === "repo: twin" && chips[1] === "branch (menu): main" && (chips[2]?.startsWith("backend: ") ?? false) && (chips[3]?.startsWith("agent") ?? false) && focused,
          `at intermediate a start is one box with its chips and the focus in its words: ${chips.join(" | ")}`,
        );
        await page.locator('.start-pick[data-chip="branch"]').click();
        await page.locator(".start-menu [role=menuitemradio]").nth(1).click();
        const branch = (await page.locator('.start-chip[data-chip="branch"]').innerText()).trim();
        await page.locator(".start-words").fill("count the parts");
        await page.waitForTimeout(200);
        await page.screenshot({ path: `${shots}/level-${level}-start.png` });
        await page.locator(".start-more").click();
        const kept = await page.evaluate(() => `${document.querySelector<HTMLTextAreaElement>(".sheet-body.plan .plan-note")?.value} / ${document.querySelector<HTMLInputElement>(".plan-branch input[type=checkbox]")?.checked}`);
        check(branch === "new worktree" && kept === "count the parts / true", `the branch chip's menu picks a new worktree ("${branch}"), and more options opens the pre-flight with the words and the pick kept (${kept})`);
        // and fewer options goes back to the box with both
        await page.locator(".sheet-foot .start-fewer").click();
        const boxed = await page.waitForSelector(".start-box", { timeout: 5000 }).then(() => true, () => false);
        const backWords = boxed ? await page.locator(".start-words").inputValue() : "";
        const backBranch = boxed ? (await page.locator('.start-chip[data-chip="branch"]').innerText()).trim() : "";
        check(boxed && backWords === "count the parts" && backBranch === "new worktree", `fewer options goes back to the box with the words and the pick kept ("${backWords}", ${backBranch || "no box"})`);
        // a checkout in use (FR-080): demo holds the chat, so a start there
        // opens on a worktree of its own and the box says why
        await page.keyboard.press("Escape");
        await page.waitForSelector(".sheet-back", { state: "detached", timeout: 5000 }).catch(() => undefined);
        const busy = page.locator(".card", { has: page.locator(".card-name", { hasText: /^demo$/ }) }).first();
        await busy.locator(".card-more button").first().click();
        await page.locator('[role="menuitem"]', { hasText: "ask the agent" }).first().click();
        await page.waitForSelector(".start-box", { timeout: 5000 });
        const own = (await page.locator('.start-chip[data-chip="branch"]').innerText()).trim();
        const why = await page.locator(".sheet .start-note").allInnerTexts();
        check(own === "new worktree" && why.length === 1 && (why[0]?.startsWith("This checkout is in use") ?? false), `on a checkout in use the box opens on a new worktree and says why ("${own}": ${why.join(" | ")})`);
        await page.screenshot({ path: `${shots}/level-${level}-start-busy.png` });
      } else {
        const plan = await page.evaluate(() => `${document.querySelectorAll(".sheet-body.plan .plan-note").length} ${document.querySelectorAll(".start-box").length}`);
        check(plan === "1 0", `at advanced a start is the pre-flight's dialog and no box (${plan})`);
        await page.screenshot({ path: `${shots}/level-${level}-start.png` });
      }
      await page.close();
    }

    // a phone at intermediate: two rows where the advanced bar takes three
    for (const level of ["intermediate", "advanced"] as const) {
      const page = await at(level, true);
      const rows = await barRows(page);
      const want = level === "intermediate" ? 2 : 3;
      const more = level === "intermediate" ? await page.locator(".bar-more-btn").boundingBox() : null;
      check(rows === want && (level === "advanced" || (more !== null && more.x + more.width <= 390)), `on a phone at ${level} the top bar takes ${rows} rows${level === "intermediate" ? ", its menu on the screen" : ""}`);
      if (level === "intermediate") await page.screenshot({ path: `${shots}/level-phone.png` });
      await page.close();
    }

    // A second backend the page cannot reach. Where the bar hides the
    // backends' names (under 940px) it counts them instead, and the quiet
    // bar's menu names each with its state: a phone once saw only "mini
    // connected" there and took the other backends for missing.
    const twoBackends = async (page: Page) => {
      await page.route(`${base}/api/backends`, async (r) => {
        const res = await r.fetch();
        const body = (await res.json()) as { self: string; backends: { name: string }[] };
        return r.fulfill({ response: res, json: { ...body, backends: [...body.backends, { name: "far", tailnet: "http://127.0.0.1:9" }] } });
      });
      // far answers nothing, not even the made-up runs the level's page routes for every host
      await page.route("http://127.0.0.1:9/**", (r) => r.abort("connectionrefused"));
    };
    const chipOf = (page: Page) =>
      page.evaluate(() => {
        const btn = document.querySelector<HTMLElement>(".topbar .backend-btn");
        const shown = (sel: string) => [...(btn?.querySelectorAll<HTMLElement>(sel) ?? [])].filter((el) => el.getClientRects().length > 0);
        const count = shown(".backend-count")[0];
        return {
          names: shown(".backend-names .backend-tag").map((el) => el.textContent ?? ""),
          count: count?.textContent ?? "",
          rust: count?.classList.contains("offline") ?? false,
          title: btn?.title ?? "",
        };
      });
    for (const [level, phone] of [["advanced", true], ["advanced", false], ["intermediate", true]] as const) {
      const page = await at(level, phone, twoBackends);
      await page.waitForTimeout(1500);
      const where = `${phone ? "on a phone" : "at 1400px"} at ${level}`;
      if (level === "advanced") {
        const chip = await chipOf(page);
        const named = /far (not connected|connecting)/.test(chip.title);
        if (phone) {
          check(chip.count === "2" && chip.rust && chip.names.length === 0 && named, `${where} the backend chip counts the two backends in rust in place of their names (${chip.count || "no count"}${chip.rust ? ", rust" : ""}; names ${chip.names.join(" ") || "hidden"}; tooltip ${named ? "names far" : `"${chip.title.replace(/\n/g, " | ")}"`})`);
          await page.screenshot({ path: `${shots}/backends-phone.png` });
        } else {
          check(chip.count === "" && chip.names.length === 2 && chip.names[1] === "far", `${where} the backend chip names both backends and shows no count (${chip.names.join(" ")}${chip.count ? `; count ${chip.count}` : ""})`);
          // narrowed to a Fold's open screen, wider than a phone: the bar drops the names for the count
          await page.setViewportSize({ width: 830, height: 900 });
          await page.waitForTimeout(400);
          const narrow = await chipOf(page);
          check(narrow.count === "2" && narrow.rust && narrow.names.length === 0, `narrowed to 830px at advanced the backend chip counts the two backends where it named them (${narrow.count || "no count"}; names ${narrow.names.join(" ") || "hidden"})`);
          await page.screenshot({ path: `${shots}/backends-830.png` });
        }
      } else {
        const onBar = await page.evaluate(() => document.querySelector('[data-tuck="backend"]')?.classList.contains("quiet") === false);
        await page.locator(".bar-more-btn").click();
        const row = page.locator('.bar-more [role="radio"]').filter({ hasText: /^backend/ });
        await row.first().waitFor({ timeout: 4000 }).catch(() => undefined);
        const said = (await row.first().innerText().catch(() => "")).split("\n").map((l) => l.trim()).find((l) => l.includes("connect")) ?? "";
        check(onBar && /connected, far (not connected|connecting)$/.test(said), `${where} the backend chip is on the bar while far is down (${onBar}), and the menu names both backends: "${said}"`);
        await page.screenshot({ path: `${shots}/backends-phone-menu.png` });
      }
      await page.close();
    }
  }

  {
    // The runs pill with two runs going. A scratch server has no agent to
    // run, so the two are made up, one per repo, and /api/runs is answered
    // here. The older chat is the one a click on the pill never reached
    // while it opened the newest run itself.
    const page = await fresh(undefined, true);
    const tree = (await (await page.request.get(`${base}/api/tree`)).json()) as { repos: { id: string; name: string }[] };
    const run = (id: string, repo: string, extra: Record<string, unknown>) => ({
      id,
      repoId: tree.repos.find((r) => r.name === repo)?.id ?? repo,
      action: "chat",
      verb: "chat",
      progress: "thinking",
      expectsChange: false,
      chat: true,
      harness: "claude",
      note: "",
      status: "working",
      startedAt: Date.now() - 20_000,
      steps: [],
      prompt: null,
      ...extra,
    });
    const runs = [run("check-new", "demo", {}), run("check-old", "twin", { status: "idle", startedAt: Date.now() - 12 * 60_000, note: "the older chat" })];
    await page.route("**/api/runs", (r) => (r.request().method() === "GET" ? r.fulfill({ json: runs }) : r.continue()));
    await page.goto(`${base}/`, { waitUntil: "load" });
    await page.waitForSelector(".pill.runs", { timeout: 20_000 });
    const word = await textOf(page, ".pill.runs");
    await page.locator(".pill.runs").click();
    const rows = page.locator('.runs-pick [role="radio"]');
    await rows.first().waitFor({ timeout: 5000 }).catch(() => undefined);
    const listed = (await rows.allInnerTexts()).map((t) => t.replace(/\s+/g, " ").trim());
    check(
      word === "2 claude runs" && listed.length === 2 && (listed[0]?.startsWith("demo") ?? false) && (listed[1]?.startsWith("twin") ?? false),
      `the runs pill lists two runs, a row each: "${word}" opens "${listed.join('", "')}"`,
    );
    // the menu settles in over 140ms; the picture waits for it
    await page.waitForTimeout(300);
    await page.screenshot({ path: `${shots}/runs-pill.png` });
    const sheet = listed.length === 2
      ? await rows.nth(1).click().then(() => page.waitForSelector(".sheet-back", { timeout: 5000 })).then((e) => e.innerText(), () => "")
      : "";
    check(sheet.includes("twin") && sheet.includes("the older chat"), `a pick opens that run and not the newest: "${sheet.replace(/\s+/g, " ").trim().slice(0, 60)}"`);
    await page.close();
  }

  // A side question (FR-077). A scratch server has no agent whose session
  // could be forked, so the run is made up and /api/runs/side is answered
  // here with the chat the server would start. A message that opens with
  // btw raises the box's line and goes to the side route, never to the run,
  // and the thread shows beside the run on a wide sheet and over it, with a
  // way back, on a phone.
  for (const phone of [false, true]) {
    const where = phone ? "on a phone" : "at 1400px";
    const page = await fresh(undefined, true, phone);
    const tree = (await (await page.request.get(`${base}/api/tree`)).json()) as { repos: { id: string; name: string }[] };
    const repoId = (name: string) => tree.repos.find((r) => r.name === name)?.id ?? name;
    const question = "what does retryBackoff default to?";
    const going = {
      id: "check-par",
      repoId: repoId("demo"),
      action: "ask",
      verb: "Ask",
      progress: "working",
      expectsChange: false,
      chat: false,
      harness: "claude",
      name: "migrate the billing checkout",
      note: "Migrate the billing checkout",
      status: "working",
      session: "check-session",
      startedAt: Date.now() - 60_000,
      steps: [{ id: "p1", at: Date.now() - 50_000, kind: "text", text: "Reading the checkout module." }],
      prompt: null,
    };
    const thread = {
      ...going,
      id: "check-side",
      action: "chat",
      verb: "chat",
      chat: true,
      name: "what does retryBackoff default to",
      note: question,
      status: "idle",
      startedAt: Date.now(),
      sideOf: { run: going.id, title: going.name },
      steps: [
        { id: "s1", at: Date.now(), kind: "user", text: question },
        { id: "s2", at: Date.now(), kind: "text", text: "500 ms, doubling up to 8 s." },
      ],
    };
    const runs: unknown[] = [going, { ...going, id: "check-twin", repoId: repoId("twin"), name: "another run", steps: [] }];
    const sent: string[] = [];
    await page.route("**/api/runs", (r) => (r.request().method() === "GET" ? r.fulfill({ json: runs }) : r.continue()));
    await page.route("**/api/runs/side", async (r) => {
      const body = r.request().postDataJSON() as { id?: string; text?: string };
      sent.push(`side ${body.id}: ${body.text}`);
      runs.push(thread);
      await r.fulfill({ status: 201, json: thread });
    });
    await page.route("**/api/runs/say", async (r) => {
      sent.push("say");
      await r.fulfill({ status: 404, json: { error: "no such run" } });
    });
    await page.goto(`${base}/`, { waitUntil: "load" });
    await page.waitForSelector(".pill.runs", { timeout: 20_000 });
    await page.locator(".pill.runs").click();
    const rows = page.locator('.runs-pick [role="radio"]');
    await rows.first().waitFor({ timeout: 5000 }).catch(() => undefined);
    const at = (await rows.allInnerTexts()).findIndex((t) => t.includes("demo"));
    const sheet = page.locator(".sheet-back .sheet");
    const opened = at >= 0 ? await rows.nth(at).click().then(() => sheet.locator("> .composer .composer-box").waitFor({ timeout: 5000 })).then(() => true, () => false) : false;
    check(opened, `the made-up run's console opens with its box ${where}`);
    if (opened) {
      const box = sheet.locator("> .composer .composer-box");
      const words = async () => (await sheet.locator("> .composer button").allInnerTexts()).map((t) => t.trim()).filter(Boolean);
      const plain = await words();
      await box.fill(`btw ${question}`);
      const hint = await sheet.locator(".side-hint").innerText({ timeout: 3000 }).then((t) => t.replace(/\s+/g, " ").trim(), () => "");
      const asking = await words();
      check(
        plain.includes("btw") && plain.includes("interrupt") && hint.startsWith("Side question.") && asking.includes("ask beside") && !asking.includes("stop & send"),
        `a message that opens with btw raises the side question's line ${where}, and the box stops offering to cut the run's turn: "${hint.slice(0, 60)}" with ${asking.join(", ")}`,
      );
      await page.screenshot({ path: `${shots}/side-question-hint${phone ? "-phone" : ""}.png` });
      await box.press("Enter");
      const column = sheet.locator("> .side-q");
      await column.waitFor({ timeout: 5000 }).catch(() => undefined);
      check(sent.length === 1 && sent[0] === `side check-par: ${question}`, `the question goes to the side route and nothing is said to the run ${where}: ${sent.join("; ") || "nothing sent"}`);
      const head = await column.locator(".side-q-head").innerText().then((t) => t.replace(/\s+/g, " ").trim(), () => "");
      check(head.includes("Side question") && head.includes(question) && head.includes("Started from: migrate the billing checkout"), `the thread's head says what was asked and what it started from ${where}: "${head.slice(0, 120)}"`);
      const geo = await page.evaluate(() => {
        const sheet = document.querySelector<HTMLElement>(".sheet-back .sheet");
        const col = sheet?.querySelector<HTMLElement>(":scope > .side-q");
        const body = sheet?.querySelector<HTMLElement>(":scope > .sheet-body");
        if (!sheet || !col || !body) return null;
        const [s, c, b] = [sheet.getBoundingClientRect(), col.getBoundingClientRect(), body.getBoundingClientRect()];
        return { sheet: s.width, mid: s.left + s.width / 2, colLeft: c.left, colWidth: c.width, colHeight: c.height, bodyRight: b.right, body: getComputedStyle(body).visibility, over: col.classList.contains("over"), wider: document.documentElement.scrollWidth - document.documentElement.clientWidth };
      });
      if (!geo) check(false, `the thread's column is in the run's sheet ${where}`);
      else if (phone) {
        check(geo.over && geo.colWidth >= geo.sheet - 4 && geo.body === "hidden" && geo.colHeight >= 400 && geo.wider <= 0, `on a phone the thread lies over the run: ${Math.round(geo.colWidth)} of ${Math.round(geo.sheet)}px wide, ${Math.round(geo.colHeight)}px tall, the run under it ${geo.body}`);
      } else {
        check(!geo.over && Math.abs(geo.colLeft - geo.mid) <= 2 && geo.bodyRight <= geo.colLeft + 1 && geo.body === "visible" && geo.colHeight >= 400 && geo.wider <= 0, `at 1400px the thread has the sheet's right half and the run keeps the left: a ${Math.round(geo.sheet)}px sheet, the run to ${Math.round(geo.bodyRight)}, the thread from ${Math.round(geo.colLeft)}`);
      }
      await page.waitForTimeout(300);
      await page.screenshot({ path: `${shots}/side-question${phone ? "-phone" : ""}.png` });
      // put away, the thread is still a chat with a tab of its own
      await column.locator(".side-q-head button.close").click();
      const tab = sheet.locator(".run-tabs .rtab", { hasText: "retryBackoff" });
      const closed = await tab.waitFor({ timeout: 3000 }).then(() => true, () => false);
      const mark = closed ? ((await tab.locator(".rtab-side").textContent()) ?? "").trim() : "";
      const back = await sheet.locator("> .sheet-body").evaluate((el) => getComputedStyle(el).visibility).catch(() => "");
      check(closed && mark === "btw" && back === "visible" && (await column.count()) === 0, `closing the thread ${where} shows the run again and leaves the chat a tab marked btw: tab ${closed ? `"${mark}"` : "missing"}, the run ${back}`);
      await tab.click().catch(() => undefined);
      check(await column.waitFor({ timeout: 3000 }).then(() => true, () => false), `its tab brings the thread back ${where}`);
      // the browser keeps which thread shows beside which run, so a reload
      // finds the column open when the run's sheet opens again
      await page.reload({ waitUntil: "load" });
      await page.waitForSelector(".pill.runs", { timeout: 20_000 });
      await page.locator(".pill.runs").click();
      await rows.first().waitFor({ timeout: 5000 }).catch(() => undefined);
      const listed = await rows.allInnerTexts();
      const parent = listed.findIndex((t) => t.includes("billing"));
      if (parent < 0) await page.screenshot({ path: `${shots}/side-question-reload${phone ? "-phone" : ""}.png` });
      // on a phone the thread lies over the run, so the sheet, not the run's box, says it opened
      const reopened = parent >= 0 && (await rows.nth(parent).click().then(() => sheet.waitFor({ timeout: 5000 })).then(() => true, () => false));
      const kept = reopened && (await column.waitFor({ timeout: 3000 }).then(() => true, () => false));
      check(kept, `after a reload the run's sheet opens with the thread beside it ${where} (${reopened ? "the sheet opened" : parent < 0 ? `no row for the run among ${listed.length}: ${listed.join(" | ").replace(/\s+/g, " ").slice(0, 160)}` : "its sheet did not open"})`);
    }
    await page.close();
  }

  // Quick replies (FR-094). A chat that waits for its next message, made up
  // as the runs pill's are, with /api/runs/say answered here. At 1400px the
  // list is changed in Settings first and the chips over the box follow it;
  // the backend is given the list (FR-095), so the phone, a second browser
  // that never changed its own, shows the same chips, a finger tall. A tap
  // sends the reply as it stands and the chips go while the agent works. A
  // third browser then puts the defaults back for the checks that follow,
  // and a phone left open on the page takes them from the backend's frame.
  // Then a phone's shell: "say" on its key bar opens the replies over the
  // shell's last lines, with the screen's height as it was, and a tap goes
  // to /api/terms/say for that shell.
  const waitingChats = async (page: Page) => {
    const tree = (await (await page.request.get(`${base}/api/tree`)).json()) as { repos: { id: string; name: string }[] };
    const repoId = (name: string) => tree.repos.find((r) => r.name === name)?.id ?? name;
    const waiting = {
      id: "check-quick",
      repoId: repoId("demo"),
      action: "chat",
      verb: "chat",
      progress: "",
      expectsChange: false,
      chat: true,
      harness: "claude",
      name: "tidy the README",
      note: "Tidy the README",
      status: "idle",
      session: "check-quick-session",
      startedAt: Date.now() - 60_000,
      steps: [
        { id: "q1", at: Date.now() - 50_000, kind: "user", text: "Tidy the README" },
        { id: "q2", at: Date.now() - 40_000, kind: "text", text: "Done. One heading renamed." },
      ],
      prompt: null,
    };
    const runs: Record<string, unknown>[] = [waiting, { ...waiting, id: "check-quick-twin", repoId: repoId("twin"), name: "another chat" }];
    return { waiting, runs };
  };
  /** the waiting chat in demo, opened from the runs pill: whether its box showed */
  const openWaiting = async (page: Page): Promise<boolean> => {
    await page.locator(".pill.runs").click();
    const rows = page.locator('.runs-pick [role="radio"]');
    await rows.first().waitFor({ timeout: 5000 }).catch(() => undefined);
    const at = (await rows.allInnerTexts()).findIndex((t) => t.includes("demo"));
    if (at < 0) return false;
    await rows.nth(at).click();
    return page.locator(".sheet-back .sheet > .composer .composer-box").waitFor({ timeout: 5000 }).then(() => true, () => false);
  };
  const chipsOf = async (page: Page): Promise<string[]> => (await page.locator(".sheet-back .sheet > .composer .quick-reply").allInnerTexts()).map((t) => t.trim());
  for (const phone of [false, true]) {
    const where = phone ? "on a phone" : "at 1400px";
    const page = await fresh(undefined, true, phone);
    const { waiting, runs } = await waitingChats(page);
    const said: string[] = [];
    await page.route("**/api/runs", (r) => (r.request().method() === "GET" ? r.fulfill({ json: runs }) : r.continue()));
    await page.route("**/api/runs/say", async (r) => {
      const body = r.request().postDataJSON() as { id?: string; text?: string };
      said.push(`${body.id}: ${body.text}`);
      const working = { ...waiting, status: "working", progress: "thinking", steps: [...waiting.steps, { id: "q3", at: Date.now(), kind: "user", text: body.text ?? "" }] };
      runs[0] = working;
      await r.fulfill({ json: working });
    });
    await page.goto(`${base}/`, { waitUntil: "load" });
    await page.waitForSelector(".pill.runs", { timeout: 20_000 });
    const want = ["project status", "ship it"];
    if (!phone) {
      await page.getByRole("button", { name: "Settings" }).first().click();
      await page.getByRole("tab", { name: "this device" }).click({ timeout: 5000 });
      const box = page.getByRole("textbox", { name: "Quick replies, one a line" });
      const was = await box.inputValue({ timeout: 5000 }).catch(() => "no box");
      // the backend gets the list once the typing rests
      const given = page.waitForResponse((r) => r.request().method() === "PUT" && new URL(r.url()).pathname === "/api/quick-replies", { timeout: 8000 }).catch(() => null);
      await box.fill("project status\n\n  ship it  \nproject status").catch(() => undefined);
      await page.waitForTimeout(300);
      await page.screenshot({ path: `${shots}/quick-replies-setting.png` });
      const kept = await page.evaluate(() => (JSON.parse(localStorage.getItem("canopy.settings") ?? "{}") as { quickReplies?: string[] }).quickReplies ?? null);
      check(
        was === "continue\ndo recommendations\ndo it" && JSON.stringify(kept) === JSON.stringify(want),
        `Settings, this device, lists the quick replies one a line ("${was.replace(/\n/g, " | ")}") and keeps a typed list tidied: ${JSON.stringify(kept)}`,
      );
      const answer = await given;
      const held = answer ? ((await answer.json().catch(() => null)) as { replies?: string[]; at?: number } | null) : null;
      check(
        answer?.status() === 200 && JSON.stringify(held?.replies) === JSON.stringify(want) && (held?.at ?? 0) > 0,
        `and gives it to the backend for this person's other devices: ${answer ? `${answer.status()} ${JSON.stringify(held)}` : "no PUT to /api/quick-replies"}`,
      );
      await page.keyboard.press("Escape");
    } else {
      // a browser that never changed its list takes the one the backend keeps
      const took = await page
        .waitForFunction(() => (JSON.parse(localStorage.getItem("canopy.settings") ?? "{}") as { quickReplies?: string[] }).quickReplies?.[0] === "project status", null, { timeout: 8000 })
        .then(() => true, () => false);
      const mine = await page.evaluate(() => (JSON.parse(localStorage.getItem("canopy.settings") ?? "{}") as { quickReplies?: string[] }).quickReplies ?? null);
      check(took, `a second browser, a phone, takes the list the first one changed: ${JSON.stringify(mine)}`);
    }
    const sheet = page.locator(".sheet-back .sheet");
    const opened = await openWaiting(page);
    const chips = sheet.locator("> .composer .quick-reply");
    const labels = opened ? await chipsOf(page) : [];
    // over the box, inside the sheet's width, and a finger tall on a phone
    const fit = opened
      ? await sheet.evaluate((el) => {
          const row = el.querySelector<HTMLElement>(":scope > .composer .quick-replies");
          const box = el.querySelector<HTMLElement>(":scope > .composer .composer-box");
          const chip = el.querySelector<HTMLElement>(":scope > .composer .quick-reply");
          if (!row || !box || !chip) return null;
          const r = row.getBoundingClientRect();
          return { over: r.bottom <= box.getBoundingClientRect().top + 1, inside: r.left >= el.getBoundingClientRect().left - 1 && r.right <= el.getBoundingClientRect().right + 1, tall: Math.round(chip.getBoundingClientRect().height) };
        })
      : null;
    check(
      JSON.stringify(labels) === JSON.stringify(want) && fit !== null && fit.over && fit.inside && (!phone || fit.tall >= 36),
      `a chat that waits shows the quick replies over its box ${where}: ${labels.join(", ") || "none"}${fit ? ` (${fit.over ? "over the box" : "not over the box"}, ${fit.inside ? "inside the sheet" : "past the sheet's edge"}, ${fit.tall}px tall)` : ""}`,
    );
    // the sheet settles in before its picture
    await page.waitForTimeout(400);
    await page.screenshot({ path: `${shots}/quick-replies${phone ? "-phone" : ""}.png` });
    if (opened && labels.length > 1) {
      await chips.nth(1).click();
      await page.waitForTimeout(600);
      const gone = (await chips.count()) === 0;
      const typed = await sheet.locator("> .composer .composer-box").inputValue().catch(() => "?");
      check(
        said.length === 1 && said[0] === `check-quick: ${want[1]}` && gone && typed === "",
        `a tap on "${want[1]}" sends it as it stands ${where}, and the chips go while the agent works: sent ${JSON.stringify(said)}, ${gone ? "no chips" : "chips still shown"}, box "${typed}"`,
      );
    }
    if (!phone) {
      // the list is the browser's: a reload still has it
      await page.reload({ waitUntil: "load" });
      await page.waitForSelector(".pill.runs", { timeout: 20_000 });
      const after = await page.evaluate(() => (JSON.parse(localStorage.getItem("canopy.settings") ?? "{}") as { quickReplies?: string[] }).quickReplies ?? null);
      check(JSON.stringify(after) === JSON.stringify(want), `the list is still the browser's after a reload: ${JSON.stringify(after)}`);
    }
    await page.close();
  }
  {
    // a third browser puts the defaults back, which the backend then keeps
    // as the newest list: the checks from here on read the defaults
    const page = await fresh(undefined, true);
    await page.goto(`${base}/`, { waitUntil: "load" });
    await page.waitForSelector(".pill.runs, .app", { timeout: 20_000 });
    await page.getByRole("button", { name: "Settings" }).first().click();
    await page.getByRole("tab", { name: "this device" }).click({ timeout: 5000 });
    const box = page.getByRole("textbox", { name: "Quick replies, one a line" });
    const arrived = await expectValue(box, "project status\nship it");
    // a fourth browser, a phone left open on a chat that waits: its chips
    // change where they stand when the backend's frame comes, with no
    // reload (FR-096). The mark on the document would go with a reload.
    const open = await fresh(undefined, true, true);
    const { runs } = await waitingChats(open);
    await open.route("**/api/runs", (r) => (r.request().method() === "GET" ? r.fulfill({ json: runs }) : r.continue()));
    await open.goto(`${base}/`, { waitUntil: "load" });
    await open.waitForSelector(".pill.runs", { timeout: 20_000 });
    const shows = (want: string[]): Promise<boolean> =>
      open
        .waitForFunction(
          (labels) => JSON.stringify([...document.querySelectorAll(".sheet-back .sheet > .composer .quick-reply")].map((el) => el.textContent?.trim() ?? "")) === JSON.stringify(labels),
          want,
          { timeout: 8000 },
        )
        .then(() => true, () => false);
    const had = (await openWaiting(open)) && (await shows(["project status", "ship it"]));
    await open.evaluate(() => {
      document.documentElement.dataset.checkOpen = "1";
    });
    const reset = page.waitForResponse((r) => r.request().method() === "PUT" && new URL(r.url()).pathname === "/api/quick-replies", { timeout: 8000 }).catch(() => null);
    await page.getByRole("button", { name: "back to the defaults" }).click({ timeout: 4000 }).catch(() => undefined);
    await reset;
    const defaults = ["continue", "do recommendations", "do it"];
    const now = (await (await page.request.get(`${base}/api/quick-replies`)).json().catch(() => null)) as { replies?: string[] } | null;
    check(
      arrived && JSON.stringify(now?.replies) === JSON.stringify(defaults),
      `Settings in a third browser shows the list from the backend (${arrived ? "shown" : "not shown"}), and "back to the defaults" there is kept by the backend: ${JSON.stringify(now?.replies ?? null)}`,
    );
    const took = await shows(defaults);
    const still = await open.evaluate(() => document.documentElement.dataset.checkOpen === "1");
    check(
      had && took && still,
      `a phone left open on a chat that waits takes that change where it stands, with no reload: its chips were ${had ? "the changed list" : "not the changed list"}, then ${(await chipsOf(open)).join(", ") || "none"}${still ? "" : " (after a reload)"}`,
    );
    await open.screenshot({ path: `${shots}/quick-replies-open-phone.png` });
    await open.close();
    await page.close();
  }
  {
    const phone = await fresh(undefined, true, true);
    // past the tour, whose card lies over the foot of a new browser's panel
    await phone.addInitScript(() => {
      if (!localStorage.getItem("canopy.settings")) localStorage.setItem("canopy.settings", JSON.stringify({ level: "advanced", onboarded: true }));
    });
    const typedIn: string[] = [];
    await phone.route("**/api/terms/say", async (r) => {
      const body = r.request().postDataJSON() as { term?: string; text?: string };
      typedIn.push(`${body.term ? "a shell" : "no shell"}: ${body.text}`);
      await r.fulfill({ json: { ok: true } });
    });
    await phone.goto(`${base}/?repo=demo`, { waitUntil: "load" });
    const SCREEN_Q = ".term-view:not([hidden]) .term-screen";
    const up = await phone.waitForSelector(SCREEN_Q, { timeout: 20_000 }).then(() => true, () => false);
    await phone.waitForTimeout(1200);
    const sayKey = phone.locator(".term-view:not([hidden]) .term-keys").getByRole("button", { name: "Quick replies" });
    const tall = () => phone.locator(SCREEN_Q).first().evaluate((el) => Math.round(el.getBoundingClientRect().height)).catch(() => -1);
    const before = up ? await tall() : -1;
    const hasKey = up && (await sayKey.count()) === 1;
    if (hasKey) await sayKey.click();
    await phone.waitForTimeout(300);
    const row = phone.locator(".term-view:not([hidden]) .term-says .quick-reply");
    const offered = hasKey ? (await row.allInnerTexts()).map((t) => t.trim()) : [];
    const during = up ? await tall() : -1;
    const lit = hasKey ? await sayKey.getAttribute("aria-expanded") : null;
    await phone.screenshot({ path: `${shots}/quick-replies-shell-phone.png` });
    check(
      hasKey && JSON.stringify(offered) === JSON.stringify(["continue", "do recommendations", "do it"]) && lit === "true" && before > 0 && during === before,
      `a phone's key bar has "say", which opens the quick replies over the shell and leaves its screen ${before}px tall (${during}px with the row open): ${offered.join(", ") || "none"}`,
    );
    if (offered.length > 0) {
      await row.first().click();
      await phone.waitForTimeout(500);
      const closed = (await row.count()) === 0;
      check(
        typedIn.length === 1 && typedIn[0] === "a shell: continue" && closed,
        `a tap on "continue" there types it into that shell through /api/terms/say and puts the row away: ${JSON.stringify(typedIn)}, ${closed ? "row closed" : "row still open"}`,
      );
    }
    await phone.close();
  }

  {
    // The prompt rail (FR-078). A chat of twelve messages, made up as the
    // runs pill's two are, each answered with a tool step and a reply long
    // enough that the timeline scrolls. In the run's sheet: a tick a
    // message, the newest marked with the timeline at its end; a tick's
    // card; a click and the keys moving the view and the mark. On a phone:
    // the bar at the timeline's foot, clear of the last step.
    const asker = await fresh();
    const tree = (await (await asker.request.get(`${base}/api/tree`)).json()) as { repos: { id: string; name: string }[] };
    await asker.close();
    const steps: Record<string, unknown>[] = [];
    for (let i = 1; i <= 12; i++) {
      const at = Date.now() - (13 - i) * 60_000;
      steps.push({ id: `u${i}`, at, kind: "user", text: `Message ${i}: why does the row wrap at ${300 + i}px?` });
      steps.push({ id: `t${i}`, at: at + 5000, kind: "tool", tool: { name: "Bash", title: "bun test", status: "ok" } });
      steps.push({ id: `a${i}`, at: at + 9000, kind: "text", text: `Reply ${i}: the row holds seven buttons.\n\nThe widest is the mic.\n\nAt that width the last one drops to a second line.\n\nShrinking the chips to their glyphs keeps all seven on the screen.` });
    }
    const chat = {
      id: "check-rail",
      repoId: tree.repos.find((r) => r.name === "demo")?.id ?? "demo",
      action: "chat",
      verb: "chat",
      progress: "",
      expectsChange: false,
      chat: true,
      harness: "claude",
      note: "",
      status: "idle",
      startedAt: Date.now() - 13 * 60_000,
      steps,
      prompt: null,
    };
    /** the rail of the timeline under `scope`, as the page draws it now */
    const railOf = (page: Page, scope: string) =>
      page.evaluate((scope) => {
        const list = document.querySelector<HTMLElement>(`${scope} .sheet-body.console`);
        if (!list) return null;
        const box = list.getBoundingClientRect();
        const ticks = [...list.querySelectorAll<HTMLElement>(":scope > .prompt-rail .rail-tick")];
        const track = list.querySelector(":scope > .prompt-rail .rail-ticks")?.getBoundingClientRect();
        const bar = list.querySelector<HTMLElement>(":scope > .prompt-rail-foot > .rail-bar");
        const first = [...list.querySelectorAll<HTMLElement>("[data-prompt]")].find((el) => el.getBoundingClientRect().bottom > box.top + 1);
        const last = [...list.querySelectorAll<HTMLElement>(":scope > .steps > li")].pop();
        return {
          ticks: ticks.length,
          marked: ticks.findIndex((t) => t.getAttribute("aria-current") === "true") + 1,
          inside: track ? track.top >= box.top && track.bottom <= box.bottom && track.right <= box.right : false,
          card: list.querySelector<HTMLElement>(":scope > .prompt-rail .rail-card")?.innerText.replace(/\s+/g, " ").trim() ?? "",
          first: first ? `${first.getAttribute("data-prompt")} ${Math.round(first.getBoundingClientRect().top - box.top)}px down` : "none",
          fromEnd: Math.round(list.scrollHeight - list.clientHeight - list.scrollTop),
          bar: bar?.innerText.replace(/\s+/g, " ").trim().slice(0, 40) ?? "",
          short: bar ? [...bar.querySelectorAll("button")].filter((b) => b.getBoundingClientRect().height < 43.5 || b.getBoundingClientRect().width < 43.5).length : -1,
          clear: bar && last ? Math.round(bar.getBoundingClientRect().top - last.getBoundingClientRect().bottom) : null,
          wider: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        };
      }, scope);

    const page = await fresh(undefined, true);
    await page.route("**/api/runs", (r) => (r.request().method() === "GET" ? r.fulfill({ json: [chat] }) : r.continue()));
    await page.goto(`${base}/`, { waitUntil: "load" });
    await page.waitForSelector(".pill.runs", { timeout: 20_000 });
    await page.locator(".pill.runs").click();
    const opened = await page.waitForSelector(".sheet-back .sheet-body.console", { timeout: 5000 }).then(() => true, () => false);
    await page.waitForTimeout(700);
    const open = opened ? await railOf(page, ".sheet-back") : null;
    check(
      open?.ticks === 12 && open.marked === 12 && open.inside && open.fromEnd <= 1,
      `a chat of 12 messages has a rail of 12 ticks inside its timeline, the newest marked at the end (${open ? `${open.ticks} ticks, marked ${open.marked}, ${open.fromEnd}px from the end` : "no sheet"})`,
    );
    if (open?.ticks === 12) {
      const tick = page.locator(".sheet-back .rail-tick").nth(2);
      await tick.hover();
      await page.waitForTimeout(250);
      const card = await railOf(page, ".sheet-back");
      check(
        (card?.card.startsWith("Message 3:") ?? false) && card!.card.includes("Reply 3:") && card!.card.endsWith("3 of 12") && card!.fromEnd <= 1,
        `a tick under the pointer shows the message's first words, the reply's and its place, and scrolls nothing: "${card?.card.slice(0, 40)}… ${card?.card.slice(-7)}"`,
      );
      await page.screenshot({ path: `${shots}/prompt-rail.png` });
      await tick.click();
      await page.waitForTimeout(400);
      const jumped = await railOf(page, ".sheet-back");
      check(jumped?.marked === 3 && /^u3 \d{1,2}px down$/.test(jumped.first), `a click brings message 3 to the timeline's top and marks its tick (marked ${jumped?.marked}, first shown ${jumped?.first})`);
      // the keys, from the message box while it is empty, which keeps the focus
      await page.evaluate(() => {
        // a 1 for each arrow press the page took, a 0 for each it left to
        // the browser. Added after the page's own listener and on the
        // window as it bubbles, so the page has had the press by then.
        const seen = document.documentElement.dataset;
        window.addEventListener("keydown", (e) => {
          if (e.key.startsWith("Arrow")) seen.railKeys = `${seen.railKeys ?? ""}${e.defaultPrevented ? 1 : 0}`;
        });
      });
      await page.locator(".sheet-back .composer-box").click();
      await page.keyboard.press("Alt+ArrowDown");
      await page.waitForTimeout(300);
      const after = await railOf(page, ".sheet-back");
      await page.keyboard.press("Alt+ArrowUp");
      await page.keyboard.press("Alt+ArrowUp");
      await page.waitForTimeout(300);
      const before = await railOf(page, ".sheet-back");
      const typing = await page.evaluate(() => document.activeElement?.classList.contains("composer-box") ?? false);
      check(
        after?.marked === 4 && after.first.startsWith("u4 ") && before?.marked === 2 && before.first.startsWith("u2 ") && typing,
        `Alt and the arrows step to the message after and before, from the empty message box (marked ${after?.marked}, then ${before?.marked}; the box ${typing ? "keeps" : "lost"} the focus)`,
      );
      // with a draft in the box the same keys are the draft's own caret moves
      const box = page.locator(".sheet-back .composer-box");
      await box.fill("half a thought");
      await page.evaluate(() => (document.documentElement.dataset.railKeys = ""));
      await page.keyboard.press("Alt+ArrowDown");
      await page.keyboard.press("Alt+ArrowUp");
      await page.waitForTimeout(300);
      const drafting = await railOf(page, ".sheet-back");
      const taken = await page.evaluate(() => document.documentElement.dataset.railKeys ?? "");
      const words = await box.inputValue();
      await box.fill("");
      await page.keyboard.press("Alt+ArrowDown");
      await page.waitForTimeout(300);
      const emptied = await railOf(page, ".sheet-back");
      check(
        drafting?.marked === 2 && drafting.first === before?.first && taken === "00" && words === "half a thought" && emptied?.marked === 3 && emptied.first.startsWith("u3 "),
        `with a draft in the box the keys stay the browser's and the rail stays put (marked ${drafting?.marked}, presses taken "${taken}"), and with the box emptied they step again (marked ${emptied?.marked})`,
      );
      // by hand: the mark follows the view
      await page.locator(".sheet-back .sheet-body.console").hover();
      await page.mouse.wheel(0, 50_000);
      await page.waitForTimeout(500);
      const end = await railOf(page, ".sheet-back");
      check(end?.marked === 12 && end.fromEnd <= 1, `scrolled to the end by hand, the newest tick is marked again (marked ${end?.marked})`);
    }
    await page.close();

    const phone = await fresh(undefined, true, true);
    await phone.route("**/api/runs", (r) => (r.request().method() === "GET" ? r.fulfill({ json: [chat] }) : r.continue()));
    await phone.goto(`${base}/?view=run&run=check-rail`, { waitUntil: "load" });
    const barred = await phone.waitForSelector(".run-solo .rail-bar", { timeout: 20_000 }).then(() => true, () => false);
    await phone.waitForTimeout(700);
    const bar = barred ? await railOf(phone, ".run-solo") : null;
    check(
      bar !== null && bar.ticks === 0 && bar.bar.includes("12 of 12") && bar.short === 0 && (bar.clear ?? -1) >= 0 && bar.fromEnd <= 1 && bar.wider <= 0,
      `on a phone the rail is a bar at the timeline's foot, its buttons a finger's size, the last step clear of it (${bar ? `"${bar.bar}", ${bar.short} short, ${bar.clear}px clear, ${bar.fromEnd}px from the end` : "no bar"})`,
    );
    if (bar) {
      await phone.screenshot({ path: `${shots}/prompt-rail-phone.png` });
      await phone.locator(".run-solo .rail-where select").selectOption("4");
      await phone.waitForTimeout(350);
      const picked = await railOf(phone, ".run-solo");
      await phone.locator(".run-solo .rail-go").last().tap();
      await phone.waitForTimeout(350);
      const next = await railOf(phone, ".run-solo");
      check(
        (picked?.bar.includes("5 of 12") ?? false) && picked!.first.startsWith("u5 ") && (next?.bar.includes("6 of 12") ?? false) && next!.first.startsWith("u6 "),
        `its place opens the list of messages and its arrows step (a pick: "${picked?.bar.slice(0, 12)}" at ${picked?.first}; then ↓: "${next?.bar.slice(0, 12)}" at ${next?.first})`,
      );
      const small = await smallFields(phone);
      check(small.length === 0, `and its picker is no field iOS would zoom onto${small.length ? `: ${[...new Set(small)].join(", ")}` : ""}`);
    }
    await phone.close();
  }

  {
    // A goal that ended (FR-065). check.sh keeps a coordinator in the run
    // log: it answers by its id and has left /api/runs, and the view says
    // the goal ended and lists the goals going, never a blank page.
    const page = await fresh();
    const kept = await page.request.get(`${base}/api/runs/check-ended`);
    const record = kept.ok() ? ((await kept.json()) as { action?: string; kept?: boolean }) : null;
    const listed = (await (await page.request.get(`${base}/api/runs`)).json()) as { id: string }[];
    await page.goto(`${base}/?view=manager&run=check-ended`, { waitUntil: "load" });
    await page.waitForSelector(".mgr-view", { timeout: 20_000 });
    await page.waitForTimeout(1000);
    const text = await textOf(page, ".mgr-view");
    check(
      record?.action === "coordinate" && record.kept === true && !listed.some((r) => r.id === "check-ended") && text.startsWith("This goal has ended") && text.includes("No coordinator is running"),
      `a coordinator kept in the run log (${kept.status()}, ${record ? "kept" : "not found"}) opens as ended: "${text.slice(0, 80)}"`,
    );
    await page.screenshot({ path: `${shots}/manager-ended.png` });
    await page.close();
  }

  {
    // A goal going, on a desktop, a tablet and a phone. A scratch server
    // runs no coordinator, so the goal is made up and /api/runs, /api/flows,
    // /api/kit and the skills list are answered here, as the runs pill's
    // check answers /api/runs: a coordinator asking a question, with four
    // cards, t1 a flow parked at its review gate, t2 queued after t1, t3
    // proposed and t4 queued while its kept tree is made, and three loadouts
    // for the equip sheet.
    const asker = await fresh();
    const tree = (await (await asker.request.get(`${base}/api/tree`)).json()) as { repos: { id: string; name: string; path: string }[] };
    await asker.close();
    const repo = (name: string) => tree.repos.find((r) => r.name === name)?.id ?? name;
    const repoDir = (name: string) => tree.repos.find((r) => r.name === name)?.path ?? "";
    const TREE_BRANCH = "check/dev-server-for-the-copy-on-a-phone";
    const SPROUT_ID = "sp_0123456789ab";
    const now = Date.now();
    const ago = (min: number) => now - min * 60_000;
    const base0 = { verb: "ask", progress: "", expectsChange: true, chat: false, harness: "claude", note: "", prompt: null };
    const step = (id: string, at: number, kind: string, text: string) => ({ id, at, kind, text });
    const coordinator = {
      ...base0,
      id: "check-coord",
      repoId: repo("demo"),
      action: "coordinate",
      verb: "coordinate",
      chat: true,
      expectsChange: false,
      status: "waiting",
      startedAt: ago(42),
      agentSettings: { harness: "claude", model: "opus", effort: "high" },
      steps: [
        step("c1", ago(42), "user", "Give the check page a manager section: a goal at three widths, its equip sheet, and a goal that ended"),
        step("c2", ago(40), "text", "Three cards: the spec first, then the page, and t3 reads the copy on a phone once you start it."),
      ],
      prompt: {
        id: "q1",
        kind: "question",
        questions: [{ question: "Should t3 wait for t2 to land, or start beside it?", header: "Order", multiSelect: false, options: [{ label: "wait for t2", description: "t3 starts once t2 has landed" }, { label: "beside it", description: "t3 starts as soon as you start it" }] }],
      },
      tasks: [
        { id: "t1", title: "Write the spec for the check page", repo: repo("twin"), note: "Name what each check proves.", action: "ask", state: "running", flow: "check-flow", workflow: "spec", branch: "check-s1", equip: { loadout: "feature" } },
        { id: "t2", title: "Build the page the spec asks for", repo: repo("demo"), note: "Build what t1's spec says.", action: "ask", state: "queued", after: ["t1"], equip: { loadout: "quick", model: "sonnet" } },
        { id: "t3", title: "Read the copy aloud on a phone", repo: repo("demo"), note: "Every label in plain words.", action: "propose", state: "proposed", files: ["shot.png", "the-copy-to-read-aloud-on-a-phone-every-label-in-plain-words.md"] },
        { id: "t4", title: "Try the copy on a dev server", repo: repo("demo"), note: "Run the dev server and read the copy.", action: "ask", state: "queued", tree: TREE_BRANCH, outcome: `making tree ${TREE_BRANCH}` },
        { id: "t5", title: "A shop for the copy", repo: "~goal", note: "A tiny shop.", action: "project", state: "running", sprout: SPROUT_ID, outcome: "the project waits on your answers in the incubator" },
      ],
    };
    const branch = { name: "canopy/t1-spec", target: "main", base: "0000000", dir: "/tmp/check-t1", origin: "check-s1", state: "working" };
    const stepRun = (id: string, name: string, start: number, end: number) => ({
      ...base0,
      id,
      repoId: repo("twin"),
      action: "spec",
      verb: "spec",
      status: "done",
      startedAt: start,
      endedAt: end,
      flowStep: { workflow: "spec", step: name, source: "bundled" },
      agentSettings: { harness: "claude", model: "sonnet", effort: "medium" },
      branch,
      steps: [step(`${id}-1`, end, "text", name === "Draft" ? "Drafted the spec: six checks, one per view." : "Two questions stay open in the spec.")],
    });
    const runs = [coordinator, stepRun("check-s1", "Draft", ago(30), ago(22)), stepRun("check-s2", "Review", ago(22), ago(12))];
    const flows = [
      {
        id: "check-flow",
        repoId: repo("twin"),
        workflow: "spec",
        verb: "spec",
        note: "Name what each check proves.",
        status: "gated",
        current: 1,
        startedAt: ago(30),
        branch,
        steps: [
          { name: "Draft", status: "passed", runId: "check-s1" },
          { name: "Review", status: "gated", runId: "check-s2", reason: "Two questions stay open; answer them before Fill." },
          { name: "Fill", status: "pending" },
        ],
      },
    ];
    const loadout = (name: string, note: string, model: string, effort: string, skills: string[], mcp: string[]) => ({ name, note, harness: "claude", model, effort, skills, mcp, canopyTools: false });
    const kit = {
      ok: true,
      error: null,
      machines: [],
      cells: [],
      loadouts: {
        base: [],
        errors: [],
        loadouts: [
          loadout("quick", "A small change: a typo, a rename, one test", "haiku", "low", [], []),
          loadout("feature", "A change across a few files, with its tests", "sonnet", "medium", ["check-copy"], ["github"]),
          loadout("deep", "A change that needs a plan first", "opus", "high", ["check-copy", "check-phone"], ["github", "linear"]),
        ],
        servers: [
          { name: "github", here: true },
          { name: "linear", here: false },
        ],
      },
    };
    const skill = (name: string, description: string, plugin?: string) => ({ name, kind: "skill", harness: "claude", from: plugin ? `plugin:${plugin.split("@")[0]}` : "user", description, ...(plugin ? { plugin } : {}) });
    const mentions = [
      skill("check-copy", "Reads a page's words for plain English"),
      skill("check-phone", "Drives a page at a phone's width"),
      skill("superpowers:brainstorming", "Turns an idea into a design before any code", "superpowers@claude-plugins-official"),
    ];
    // one kept tree of demo, still being made; its dir is twin's path so the
    // lane finds a card to open
    const keptTrees = {
      root: "/tmp/check-trees",
      ports: "4100-4199",
      repos: [
        {
          repoId: repo("demo"),
          repoPath: repoDir("demo"),
          trees: [
            { slug: "check-dev-server-for-the-copy-on-a-phone", dir: repoDir("twin"), branch: TREE_BRANCH, base: "main", port: 4101, madeAt: ago(1), caches: false, state: "preparing", sync: false, head: "0000000", ahead: 0, behind: 0, files: 0, shells: 0 },
          ],
        },
      ],
    };
    // t5's sprout, clarifying with one question for the user
    const sprout = {
      id: SPROUT_ID,
      slug: "a-shop-for-the-copy",
      title: "A shop for the copy",
      status: "clarifying",
      repoId: "_incubator/a-shop-for-the-copy",
      seedPath: "/tmp/check-incubator/a-shop-for-the-copy",
      prepared: true,
      inputs: [{ n: 1, kind: "text", name: "001-text.md", label: "text", type: "text/plain", at: ago(5), via: "coordinator", bytes: 28, summary: "", processed: true }],
      clarified: false,
      reclarify: false,
      questions: [{ question: "Who buys from the shop?", header: "Buyer", multiSelect: false, options: [{ label: "visitors", description: "anyone who reads the copy" }, { label: "members", description: "people with an account" }] }],
      questionsAt: ago(4),
      flows: [],
      spent: { runs: 1, workMs: 60_000 },
      createdAt: ago(5),
      updatedAt: ago(4),
    };
    const goalPage = async (width: number): Promise<Page> => {
      const phone = width <= 390;
      const page = await fresh(undefined, true, phone);
      if (!phone) await page.setViewportSize({ width, height: 900 });
      const get = (path: string, json: unknown) => page.route((u) => u.pathname === path, (r) => (r.request().method() === "GET" ? r.fulfill({ json }) : r.continue()));
      await get("/api/runs", runs);
      await get("/api/flows", flows);
      await get("/api/kit", kit);
      await get("/api/trees", keptTrees);
      await get("/api/incubator", [sprout]);
      await get("/api/repos/mentions", mentions);
      return page;
    };
    // the fewest buttons each phone check must see before "none is short"
    // means anything (the goal above showed 28, 21 and 16 on 2026-11-13)
    const WORKERS_BUTTONS = 20;
    const CHAT_BUTTONS = 15;
    const SHEET_BUTTONS = 10;
    const settle = async (page: Page) => {
      await page.waitForSelector(".mgr-view .mgr-head", { timeout: 20_000 });
      await page.waitForTimeout(1200);
    };

    // with no goal named, one going and t5's project in the incubator, the
    // overview stays and lists both; the goal's row opens the goal and names
    // it in the address
    let at = "";
    {
      const page = await goalPage(1440);
      await page.goto(`${base}/?view=manager`, { waitUntil: "load" });
      await page.waitForSelector(".mgr-pick .mgr-projects .sprout-card", { timeout: 20_000 }).catch(() => {});
      await page.waitForTimeout(1200);
      const overview = await page.evaluate(() => ({
        search: location.search,
        heading: document.querySelector(".mgr-pick h1")?.textContent?.trim() ?? "",
        goals: document.querySelectorAll(".mgr-pick .mgr-goal-row").length,
        projects: [...document.querySelectorAll(".mgr-projects .sprout-title")].map((t) => t.textContent?.trim() ?? ""),
      }));
      check(
        !overview.search.includes("run=") && overview.heading === "Goals and projects" && overview.goals === 1 && (overview.projects[0] ?? "").startsWith("A shop for the copy"),
        `at 1440px one goal going and a project keep the overview (${overview.search}): "${overview.heading}", ${overview.goals} goal row, projects: ${overview.projects.join(", ") || "none"}`,
      );
      await page.screenshot({ path: `${shots}/manager-1440-overview.png` });
      await page.locator(".mgr-goal-row").first().click();
      await settle(page);
      at = await page.evaluate(() => location.search);
      const rows = await page.evaluate(() => ({
        rings: document.querySelectorAll(".mgr-ring").length,
        needs: document.querySelectorAll(".mgr-need").length,
        lanes: document.querySelectorAll(".mgr-lane").length,
        // wide: the chat sits beside the column of needs and workers
        beside: (document.querySelector(".mgr-chat")?.getBoundingClientRect().left ?? 0) >= (document.querySelector(".mgr-main")?.getBoundingClientRect().right ?? Infinity) - 1,
      }));
      const head = await textOf(page, ".mgr-head");
      check(
        at.includes("run=check-coord") && head.startsWith("Give the check page") && rows.rings === 6 && rows.needs === 4 && rows.lanes === 5 && rows.beside,
        `at 1440px the one goal going opens (${at}): ${rows.rings} rings, ${rows.needs} things that need you, ${rows.lanes} lanes, the chat ${rows.beside ? "beside them" : "not beside them"}`,
      );
      const files = await textOf(page, "#mgr-lane-t3 .mgr-files");
      check(files.startsWith("files: shot.png, the-copy-to-read-aloud"), `at 1440px a card's lane names the goal's files it takes: "${files.slice(0, 48)}"`);
      const tree = await textOf(page, "#mgr-lane-t4 .mgr-tree");
      check(tree === `in tree ${TREE_BRANCH} · preparing`, `at 1440px t4's lane names its tree and the tree's state: "${tree}"`);
      const openTree = page.locator("#mgr-lane-t4").getByRole("button", { name: "open tree" });
      const hasOpen = (await openTree.count()) === 1;
      check(hasOpen, `at 1440px t4's lane has an open tree button`);
      const project = await page.evaluate(() => {
        const lane = document.querySelector("#mgr-lane-t5");
        const buttons = [...(lane?.querySelectorAll("button") ?? [])].map((b) => b.textContent?.trim() ?? "");
        return { facts: lane?.querySelector(".mgr-lane-facts .mono")?.textContent?.trim() ?? "", word: lane?.querySelector(".mgr-word")?.textContent?.trim() ?? "", buttons };
      });
      check(project.facts === "new project" && project.word === "needs you" && project.buttons.includes("open project"), `at 1440px t5's lane reads "${project.facts}", shows "${project.word}" and has ${project.buttons.includes("open project") ? "" : "no "}open project`);
      // the eight stages and a workflow's three steps share one row, none cut
      for (const [who, want] of [["t5", 8], ["t1", 3]] as const) {
        const strip = await stripOf(page, `#mgr-lane-${who}`);
        check(strip.labels.length === want && strip.cut.length === 0 && strip.rows === 1, `at 1440px ${stripWords(who, strip)}`);
      }
      await page.screenshot({ path: `${shots}/manager-1440.png` });
      if (hasOpen) {
        await openTree.click();
        await page.waitForTimeout(500);
        const after = await page.evaluate(() => location.search);
        check(!after.includes("view=manager"), `at 1440px open tree leaves the manager view (${after || "no query"})`);
      }
      // open tree left the view, so come back to it for the project card
      await page.goto(`${base}/${at}`, { waitUntil: "load" });
      await settle(page);
      await page.locator("#mgr-lane-t5").getByRole("button", { name: "open project" }).click();
      // the sprout's sheet says it is open; the check below names what it found if it never does
      await page
        .locator(".sheet-title", { hasText: "A shop for the copy" })
        .waitFor({ timeout: 10_000 })
        .catch(() => {});
      const opened = await page.evaluate(() => ({ search: location.search, sheet: document.querySelector(".sheet-title")?.textContent?.trim() ?? "", eyebrow: document.querySelector(".sheet-head .eyebrow")?.textContent?.trim() ?? "" }));
      check(opened.search === at && opened.sheet.startsWith("A shop for the copy") && opened.eyebrow.startsWith("incubator"), `at 1440px open project opens the sprout's sheet over the goal (${opened.search}; "${opened.eyebrow}", "${opened.sheet}")`);
      await page.screenshot({ path: `${shots}/manager-1440-project-sheet.png` });
      await page.close();
    }
    {
      const page = await goalPage(900);
      await page.goto(`${base}/${at}`, { waitUntil: "load" });
      await settle(page);
      const order = await page.evaluate(() => {
        const top = (sel: string) => document.querySelector(sel)?.getBoundingClientRect().top ?? -1;
        return { rings: top(".mgr-rings"), needs: top(".mgr-needs"), workers: top(".mgr-workers"), chat: top(".mgr-chat"), wider: document.documentElement.scrollWidth - document.documentElement.clientWidth };
      });
      check(
        order.rings < order.needs && order.needs < order.workers && order.workers < order.chat && order.wider <= 0,
        `at 900px one column: rings, needs you, workers, then the chat${order.wider > 0 ? ` (the page is ${order.wider}px wider than the screen)` : ""}`,
      );
      for (const [who, want] of [["t5", 8], ["t1", 3]] as const) {
        const strip = await stripOf(page, `#mgr-lane-${who}`);
        check(strip.labels.length === want && strip.cut.length === 0, `at 900px ${stripWords(who, strip)}`);
      }
      // the view scrolls inside itself, so the workers and the chat need a picture of their own
      await page.screenshot({ path: `${shots}/manager-900.png` });
      await page.evaluate(() => document.querySelector(".mgr-workers")?.scrollIntoView({ block: "start" }));
      await page.screenshot({ path: `${shots}/manager-900-workers.png` });
      await page.close();
    }
    {
      const page = await goalPage(390);
      await page.goto(`${base}/${at}`, { waitUntil: "load" });
      await settle(page);
      const fit = await page.evaluate(() => {
        const view = document.querySelector<HTMLElement>(".mgr-view");
        const strip = document.querySelector<HTMLElement>(".mgr-ring-row");
        const needs = document.querySelector('section[aria-label="needs you"]');
        const rings = document.querySelector('section[aria-label="rings"]');
        return {
          page: document.documentElement.scrollWidth,
          view: view ? view.scrollWidth - view.clientWidth : -1,
          strip: strip ? strip.scrollWidth - strip.clientWidth : 0,
          first: Boolean(needs && rings && needs.compareDocumentPosition(rings) & Node.DOCUMENT_POSITION_FOLLOWING),
        };
      });
      check(
        fit.page <= 390 && fit.view <= 0 && fit.strip > 0 && fit.first,
        `at 390px needs you comes ${fit.first ? "before" : "after"} the rings, the rings scroll sideways in their own strip (${fit.strip}px more), and the page is ${fit.page}px wide${fit.view > 0 ? ` (the view hides ${fit.view}px)` : ""}`,
      );
      // a long file name is cut on one line, never wider than the lane
      const chip = await page.evaluate(() => {
        const el = document.querySelector<HTMLElement>("#mgr-lane-t3 .mgr-files");
        const lane = document.querySelector<HTMLElement>("#mgr-lane-t3");
        return el && lane ? { right: el.getBoundingClientRect().right, lane: lane.getBoundingClientRect().right, cut: el.scrollWidth > el.clientWidth } : null;
      });
      check(chip !== null && chip.right <= chip.lane + 0.5 && chip.cut, `at 390px a card's files chip stays inside its lane${chip ? ` (${Math.round(chip.right)}px of ${Math.round(chip.lane)}px${chip.cut ? ", cut" : ""})` : ": no chip"}`);
      await page.locator("#mgr-lane-t3").screenshot({ path: `${shots}/manager-390-files.png` });
      // the tree line is cut or wrapped inside its lane, never wider than it
      const treeLine = await page.evaluate(() => {
        const el = document.querySelector<HTMLElement>("#mgr-lane-t4 .mgr-tree");
        const lane = document.querySelector<HTMLElement>("#mgr-lane-t4");
        return el && lane ? { right: el.getBoundingClientRect().right, lane: lane.getBoundingClientRect().right } : null;
      });
      check(treeLine !== null && treeLine.right <= treeLine.lane + 0.5, `at 390px t4's tree line stays inside its lane${treeLine ? ` (${Math.round(treeLine.right)}px of ${Math.round(treeLine.lane)}px)` : ": no tree line"}`);
      await page.locator("#mgr-lane-t4").screenshot({ path: `${shots}/manager-390-tree.png` });
      // a project card's lane keeps its facts inside it
      const projectLane = await page.evaluate(() => {
        const lane = document.querySelector<HTMLElement>("#mgr-lane-t5");
        if (!lane) return null;
        const edge = lane.getBoundingClientRect().right;
        const out = [...lane.querySelectorAll<HTMLElement>(".mgr-lane-facts, .mgr-lane-facts > *, .mgr-lane-foot, .mgr-acts button")].filter((el) => el.getBoundingClientRect().right > edge + 0.5).map((el) => el.className || el.tagName);
        return { out, text: lane.querySelector(".mgr-lane-facts")?.textContent?.trim() ?? "" };
      });
      check(projectLane !== null && projectLane.out.length === 0 && projectLane.text.startsWith("new project"), `at 390px t5's lane keeps its facts inside it ("${projectLane?.text ?? "no lane"}"${projectLane?.out.length ? `, past the edge: ${projectLane.out.join(", ")}` : ""})`);
      // every stage label reads whole on a phone: the strip wraps, it never cuts
      const stages = await stripOf(page, "#mgr-lane-t5");
      check(stages.labels.length === 8 && stages.cut.length === 0, `at 390px ${stripWords("t5", stages)}`);
      // a workflow's three steps and a plain card's two arcs still fit one row
      for (const [who, want] of [["t1", 3], ["t2", 2]] as const) {
        const strip = await stripOf(page, `#mgr-lane-${who}`);
        check(strip.labels.length === want && strip.cut.length === 0 && strip.rows === 1, `at 390px ${stripWords(who, strip)}`);
      }
      const waits = await page.evaluate(() => {
        const lane = document.querySelector("#mgr-lane-t5");
        return {
          live: lane?.querySelector(".mgr-live")?.textContent?.trim() ?? "",
          word: lane?.querySelector(".mgr-lane-head .mgr-word")?.textContent?.trim() ?? "",
          open: [...(lane?.querySelectorAll("button") ?? [])].some((b) => b.textContent?.trim() === "open project" && b.getClientRects().length > 0),
        };
      });
      check(
        waits.live === "the project waits on your answers in the incubator" && waits.word === "needs you" && waits.open,
        `at 390px t5's lane says "${waits.live}", reads "${waits.word}" and ${waits.open ? "shows" : "has no"} open project`,
      );
      await page.locator("#mgr-lane-t5").screenshot({ path: `${shots}/manager-390-project.png` });
      // the view's root is .mgr-view; there is no .mgr, so a selector on that would see no button at all
      const workers = await shortButtons(page, ".mgr-view");
      check(
        workers.seen >= WORKERS_BUTTONS && workers.short.length === 0,
        `at 390px every button with the workers showing is a finger tall (${workers.seen} of them, at least ${WORKERS_BUTTONS} wanted)${workers.short.length ? `: ${workers.short.join(", ")}` : ""}`,
      );
      const fields = await smallFields(page);
      await page.screenshot({ path: `${shots}/manager-390.png` });
      await page.evaluate(() => document.querySelector(".mgr-rings")?.scrollIntoView({ block: "start" }));
      await page.screenshot({ path: `${shots}/manager-390-workers.png` });
      await page.locator(".mgr-switch").getByRole("button", { name: "chat" }).click();
      await page.waitForTimeout(500);
      const chat = await shortButtons(page, ".mgr-view");
      check(
        chat.seen >= CHAT_BUTTONS && chat.short.length === 0,
        `at 390px every button with the chat showing is a finger tall (${chat.seen} of them, at least ${CHAT_BUTTONS} wanted)${chat.short.length ? `: ${chat.short.join(", ")}` : ""}`,
      );
      fields.push(...(await smallFields(page)));
      await page.screenshot({ path: `${shots}/manager-390-chat.png` });
      await page.locator(".mgr-switch").getByRole("button", { name: "workers" }).click();
      await page.locator("#mgr-lane-t3").getByRole("button", { name: "equip" }).click();
      const sheet = page.locator(".mgr-equip");
      const open = await sheet.waitFor({ timeout: 5000 }).then(() => true, () => false);
      await page.waitForTimeout(800);
      const box = open ? await sheet.boundingBox() : null;
      // three loadouts and none (FR-069), which takes no loadout at all
      const picks = open ? await sheet.locator(".mgr-equip-pick").count() : 0;
      const skills = open ? await sheet.locator('section[aria-label="skills"] .mgr-equip-opt').count() : 0;
      // the kit's answer holds no providers, so the row offers the route's and the login
      const providers = open ? (await sheet.locator('section[aria-label="model and effort"] .mgr-equip-seg').last().locator("button").allInnerTexts()).map((t) => t.trim()) : [];
      check(
        open && Math.round(box?.width ?? 0) === 390 && Math.round(box?.height ?? 0) === 844 && picks === 4 && skills === 3 && providers.join(",") === "the route's,login",
        `at 390px t3's equip sheet fills the screen (${Math.round(box?.width ?? 0)} by ${Math.round(box?.height ?? 0)}) with ${picks} picks (three loadouts and none), ${skills} skills and the providers ${providers.join(", ") || "none"}`,
      );
      const inSheet = await shortButtons(page, ".mgr-equip");
      check(
        inSheet.seen >= SHEET_BUTTONS && inSheet.short.length === 0,
        `at 390px every button in the equip sheet is a finger tall (${inSheet.seen} of them, at least ${SHEET_BUTTONS} wanted)${inSheet.short.length ? `: ${inSheet.short.join(", ")}` : ""}`,
      );
      fields.push(...(await smallFields(page)));
      check(fields.length === 0, `at 390px no field in the manager view is under 16px, where iOS zooms the page${fields.length ? `: ${[...new Set(fields)].join(", ")}` : ""}`);
      await page.screenshot({ path: `${shots}/manager-390-equip.png` });
      await page.close();
    }

    // The new box (FR-067, and the incubator's intake since 2026-11-18).
    // `?view=manager&new=1` shows it focused over the goals and projects
    // going, on a goal in a browser that has started nothing yet. A scratch
    // server runs no coordinator, so its about is answered here as one that
    // does, which gives the box its backend, model and effort; its stages
    // are answered as a runner's. Typing `@de` offers the repo demo, a pick
    // writes it, and a small PNG attached shows as a chip. Start goal is
    // never pressed. Then the project side: the words and the chip stay,
    // links, a repo and a recorder show, and start project sends the form
    // (answered here) and opens the new project's sheet.
    const PNG = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==", "base64");
    const composerPage = async (width: number): Promise<Page> => {
      const page = await goalPage(width);
      await page.route(
        (u) => u.pathname === "/api/about",
        async (r) => {
          const res = await r.fetch();
          await r.fulfill({ response: res, json: { ...(await res.json()), coordinator: true } });
        },
      );
      await page.route(
        (u) => u.pathname === "/api/incubator/stages",
        (r) => r.fulfill({ json: { isolated: true, mode: "runner", waiting: null } }),
      );
      return page;
    };
    for (const width of [1440, 390]) {
      const page = await composerPage(width);
      await page.goto(`${base}/?view=manager&new=1`, { waitUntil: "load" });
      const box = page.locator(".mgr-new .mgr-new-text");
      await box.waitFor({ timeout: 20_000 });
      await page.waitForTimeout(1200);
      const state = await page.evaluate(() => ({
        search: location.search,
        focused: document.activeElement instanceof HTMLTextAreaElement && document.activeElement.closest(".mgr-new") !== null,
        on: document.querySelector(".mgr-new-on")?.textContent?.trim() ?? "",
        goals: document.querySelectorAll(".mgr-goal-row").length,
        line: document.querySelector(".mgr-new-from")?.textContent?.trim() ?? "",
      }));
      check(
        state.focused && !state.search.includes("run=") && state.goals === 1 && state.on.startsWith("runs on ") && state.line.endsWith("coordinate route)"),
        `at ${width}px ?view=manager&new=1 shows the new box ${state.focused ? "focused" : "not focused"} on a goal over ${state.goals} goal going and stays there (${state.search}); "${state.on}", "${state.line}"`,
      );
      await box.pressSequentially("Tidy the READMEs in @de");
      const rows = page.locator(".mgr-new .mention-menu .mention-name");
      const menu = await rows.first().waitFor({ timeout: 5000 }).then(() => true, () => false);
      const names = menu ? await rows.allInnerTexts() : [];
      check(names.includes("demo"), `at ${width}px typing @de offers the repo demo (${names.join(", ") || "no rows"})`);
      await page.screenshot({ path: `${shots}/manager-new-${width}-menu.png` });
      await page.keyboard.press("Enter");
      const text = await box.inputValue();
      check(text === "Tidy the READMEs in @demo ", `at ${width}px a pick writes the repo into the box: "${text}"`);
      await page.locator('.mgr-new input[type="file"]').setInputFiles({ name: "shot.png", mimeType: "image/png", buffer: PNG });
      const chip = page.locator(".mgr-new-file");
      const chipped = await chip.first().waitFor({ timeout: 5000 }).then(() => true, () => false);
      const chipText = chipped ? await textOf(page, ".mgr-new-file") : "";
      const start = page.locator(".mgr-new").getByRole("button", { name: "start goal" });
      const on = await start.isEnabled();
      check(chipped && chipText.includes("shot.png") && on, `at ${width}px an attached PNG shows as a chip ("${chipText}") and start goal is ${on ? "on" : "off"}`);
      const fit = await page.evaluate(() => {
        const view = document.querySelector<HTMLElement>(".mgr-view");
        return { page: document.documentElement.scrollWidth - document.documentElement.clientWidth, view: view ? view.scrollWidth - view.clientWidth : -1 };
      });
      check(fit.page <= 0 && fit.view <= 0, `at ${width}px the page with the new box on a goal has no side scroll${fit.page > 0 || fit.view > 0 ? ` (${Math.max(fit.page, fit.view)}px past the edge)` : ""}`);
      if (width <= 390) {
        // goal and project, the chip's remove, attach and start goal
        const buttons = await shortButtons(page, ".mgr-new");
        check(buttons.seen >= 5 && buttons.short.length === 0, `at 390px every button in the new box is a finger tall (${buttons.seen} of them)${buttons.short.length ? `: ${buttons.short.join(", ")}` : ""}`);
        const fields = await page.evaluate(() =>
          [...document.querySelectorAll<HTMLElement>(".mgr-new textarea, .mgr-new select")]
            .filter((el) => el.getClientRects().length > 0)
            .map((el) => ({ what: `${el.tagName.toLowerCase()} '${el.getAttribute("aria-label") ?? ""}'`, h: el.getBoundingClientRect().height })),
        );
        const low = fields.filter((f) => f.h < 43.5).map((f) => `${f.what} ${Math.round(f.h)}px`);
        check(fields.length >= 3 && low.length === 0, `at 390px every field in the new box on a goal is a finger tall (${fields.length} of them)${low.length ? `: ${low.join(", ")}` : ""}`);
        const small = await smallFields(page);
        check(small.length === 0, `at 390px no field with the new box is under 16px, where iOS zooms the page${small.length ? `: ${[...new Set(small)].join(", ")}` : ""}`);
      }
      await page.screenshot({ path: `${shots}/manager-new-${width}.png` });

      // the project side keeps the words and the chip, and adds its own fields
      await page.locator(".mgr-new-kind").getByRole("radio", { name: "project" }).click();
      await page.waitForTimeout(400);
      const side = await page.evaluate(() => ({
        kept: document.querySelector<HTMLTextAreaElement>(".mgr-new .mgr-new-text")?.value ?? "",
        holder: document.querySelector<HTMLTextAreaElement>(".mgr-new .mgr-new-text")?.placeholder ?? "",
        chip: document.querySelector(".mgr-new-file")?.textContent ?? "",
        links: document.querySelector('.mgr-new textarea[aria-label="Links"]') !== null,
        repo: document.querySelector('.mgr-new input[aria-label="A git repo to start from"]') !== null,
        record: [...document.querySelectorAll(".mgr-new-files button")].some((b) => /record|voice memo/.test(b.textContent ?? "")),
        on: document.querySelector(".mgr-new-on")?.textContent?.trim() ?? "",
        model: document.querySelector('.mgr-new select[aria-label="The coordinator\'s model"]') !== null,
      }));
      const startProject = page.locator(".mgr-new").getByRole("button", { name: "start project" });
      const canStart = await startProject.isEnabled();
      check(
        side.kept === "Tidy the READMEs in @demo " && side.holder.startsWith("the idea") && side.chip.includes("shot.png") && side.links && side.repo && side.record && !side.model && side.on.includes("stages isolated") && canStart,
        `at ${width}px the project side keeps the words ("${side.kept}") and the chip (${side.chip.includes("shot.png") ? "kept" : "lost"}), shows links ${side.links}, repo ${side.repo}, a recorder ${side.record}, no model ${!side.model}, "${side.on}", and start project ${canStart ? "on" : "off"}`,
      );
      const sideFit = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      check(sideFit <= 0, `at ${width}px the new box on a project has no side scroll${sideFit > 0 ? ` (${sideFit}px past the edge)` : ""}`);
      if (width <= 390) {
        const buttons = await shortButtons(page, ".mgr-new");
        check(buttons.short.length === 0, `at 390px every button on the project side is a finger tall (${buttons.seen} of them)${buttons.short.length ? `: ${buttons.short.join(", ")}` : ""}`);
        const fields = await page.evaluate(() =>
          [...document.querySelectorAll<HTMLElement>(".mgr-new textarea, .mgr-new input:not([type=file]), .mgr-new select")]
            .filter((el) => el.getClientRects().length > 0)
            .map((el) => ({ what: `${el.tagName.toLowerCase()} '${el.getAttribute("aria-label") ?? ""}'`, h: el.getBoundingClientRect().height })),
        );
        const low = fields.filter((f) => f.h < 43.5).map((f) => `${f.what} ${Math.round(f.h)}px`);
        check(fields.length >= 3 && low.length === 0, `at 390px every field on the project side is a finger tall (${fields.length} of them)${low.length ? `: ${low.join(", ")}` : ""}`);
      }
      await page.screenshot({ path: `${shots}/manager-new-${width}-project.png` });
      if (width === 1440) {
        // start project sends the incubator's form; answered here as a new sprout, whose sheet opens
        let sent = "";
        await page.route(
          (u) => u.pathname === "/api/incubator",
          async (r) => {
            if (r.request().method() !== "POST") return r.continue();
            sent = r.request().postData() ?? "";
            await r.fulfill({ json: { ...sprout, id: "sp_0000000c0de1", title: "Tidy the READMEs", slug: "tidy-the-readmes", status: "queued", questions: undefined, updatedAt: Date.now() } });
          },
        );
        await startProject.click();
        const sheet = await page.locator(".sheet-title", { hasText: "Tidy the READMEs" }).waitFor({ timeout: 10_000 }).then(() => true, () => false);
        const after = await page.evaluate(() => ({ text: document.querySelector<HTMLTextAreaElement>(".mgr-new .mgr-new-text")?.value ?? "", chips: document.querySelectorAll(".mgr-new-file").length }));
        check(
          sheet && sent.includes('name="text"') && sent.includes("Tidy the READMEs in @demo") && sent.includes('filename="shot.png"') && after.text === "" && after.chips === 0,
          `at 1440px start project sends the words and the PNG (${sent.includes('filename="shot.png"') ? "with" : "without"} the file), opens the project's sheet (${sheet ? "open" : "not open"}) and empties the box ("${after.text}", ${after.chips} chips)`,
        );
        await page.screenshot({ path: `${shots}/manager-new-1440-started.png` });
      }
      await page.close();
    }
    {
      // the command line's new lands its words on the project side of the box
      const page = await composerPage(1440);
      await page.goto(`${base}/`, { waitUntil: "load" });
      await page.waitForSelector(".app", { timeout: 20_000 });
      await page.waitForTimeout(800);
      await page.keyboard.press(":");
      const line = page.locator(".cli-field input").first();
      const typed = await line.waitFor({ timeout: 10_000 }).then(() => true, () => false);
      if (typed) {
        await line.fill("new a coin counter --url https://coins.example");
        await line.press("Enter");
      }
      const drafted = await page.locator(".mgr-new .mgr-new-text").waitFor({ timeout: 15_000 }).then(() => true, () => false);
      await page.waitForTimeout(600);
      const draft = await page.evaluate(() => ({
        search: location.search,
        text: document.querySelector<HTMLTextAreaElement>(".mgr-new .mgr-new-text")?.value ?? "",
        links: document.querySelector<HTMLTextAreaElement>('.mgr-new textarea[aria-label="Links"]')?.value ?? "",
      }));
      check(
        typed && drafted && draft.text === "a coin counter" && draft.links === "https://coins.example" && draft.search.includes("kind=project"),
        `the command line's new opens the box on a project with its words ("${draft.text}", "${draft.links}", ${draft.search || "no query"})${typed ? "" : "; the command line never showed"}`,
      );
      await page.close();
    }
    {
      // the top bar's entry: from the board, its "+ new" opens the box focused
      const page = await composerPage(1440);
      await page.goto(`${base}/`, { waitUntil: "load" });
      await page.locator(".topbar button.new-btn").click({ timeout: 20_000 });
      const shown = await page.locator(".mgr-new .mgr-new-text").waitFor({ timeout: 15_000 }).then(() => true, () => false);
      await page.waitForTimeout(800);
      const state = await page.evaluate(() => ({
        search: location.search,
        focused: document.activeElement instanceof HTMLTextAreaElement && document.activeElement.closest(".mgr-new") !== null,
      }));
      check(shown && state.focused && state.search === "?view=manager&new=1", `the top bar's + new opens the box ${state.focused ? "focused" : "not focused"} (${state.search})`);
      await page.close();
    }
    {
      // Standing managers (FR-089) driven against the real scratch server's
      // /api/managers routes: add a manager from the overview, open its status
      // digest, edit/save/undo its memory in the sheet, start a new goal with
      // it picked (`for=`), check phone sizes and no sideways scroll at 390px,
      // and remove it cleanly on a second press.
      const page = await composerPage(1440);
      await page.goto(`${base}/?view=manager`, { waitUntil: "load" });
      await page.waitForSelector(".mgr-st", { timeout: 20_000 });
      await page.waitForTimeout(800);
      await page.locator(".mgr-st").getByRole("button", { name: "add a manager" }).click();
      await page.locator(".mgr-st-form input[type='text']").fill("Demo team");
      await page.locator(".mgr-st-checks label", { hasText: "demo" }).locator("input[type='checkbox']").check();
      await page.locator(".mgr-st-form").getByRole("button", { name: "add" }).click();
      const row = page.locator(".mgr-st-row").filter({ hasText: "Demo team" });
      const added = await row.waitFor({ timeout: 10_000 }).then(() => true, () => false);
      check(added, `at 1440px adding a standing manager shows its row in the overview`);

      await row.getByRole("button", { name: "status" }).click();
      const digest = await row.locator(".mgr-st-digest").waitFor({ timeout: 10_000 }).then(() => row.locator(".mgr-st-digest").innerText(), () => "");
      check(digest.startsWith("Demo team:") && digest.includes("demo"), `at 1440px status opens the manager's real digest ("${digest.split("\n")[0] ?? ""}")`);
      await page.screenshot({ path: `${shots}/manager-standing-1440.png` });

      await row.getByRole("button", { name: "memory" }).click();
      const box = page.locator(".mgr-st-sheet .mgr-st-text");
      await box.waitFor({ timeout: 10_000 });
      await box.fill("- keep PRs short\n");
      await page.locator(".mgr-st-sheet").getByRole("button", { name: "save" }).click();
      await page.waitForFunction(() => document.querySelector(".mgr-st-count")?.textContent?.includes("version 1") ?? false, { timeout: 10_000 });
      await box.fill("- keep PRs short\n- run clippy\n");
      await page.locator(".mgr-st-sheet").getByRole("button", { name: "save" }).click();
      await page.waitForFunction(() => document.querySelector(".mgr-st-count")?.textContent?.includes("version 2") ?? false, { timeout: 10_000 });
      await page.locator(".mgr-st-sheet").getByRole("button", { name: "undo" }).click();
      await page.waitForFunction(() => document.querySelector(".mgr-st-count")?.textContent?.includes("version 3") ?? false, { timeout: 10_000 });
      const afterUndo = await box.inputValue();
      const versions = await page.locator(".mgr-st-version").count();
      check(afterUndo === "- keep PRs short\n" && versions === 3, `at 1440px saving twice and undoing brings back version 1 as version 3 (${versions} versions)`);
      await page.screenshot({ path: `${shots}/manager-memory-1440.png` });
      await page.locator(".sheet-head .close").click();
      await page.waitForTimeout(300);

      await row.getByRole("button", { name: "new goal" }).click();
      await page.waitForTimeout(500);
      const picked = await page.evaluate(() => ({
        search: location.search,
        plans: document.querySelector(".mgr-st-plans")?.textContent?.trim() ?? "",
      }));
      check(picked.search.includes("for=") && picked.plans === "plans in: demo", `at 1440px new goal picks the standing manager in the new box (${picked.search}; "${picked.plans}")`);
      await page.close();

      // At 390px: no sideways scroll, every button in the standing managers
      // section and in the memory sheet is at least 44px tall, and no typed
      // field is under 16px.
      const phone = await composerPage(390);
      await phone.goto(`${base}/?view=manager`, { waitUntil: "load" });
      const prow = phone.locator(".mgr-st-row").filter({ hasText: "Demo team" });
      await prow.waitFor({ timeout: 20_000 });
      await phone.waitForTimeout(800);
      const fitRow = await phone.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      const rowBtns = await shortButtons(phone, ".mgr-st");
      check(fitRow <= 0, `at 390px the overview with standing managers has no side scroll${fitRow > 0 ? ` (${fitRow}px past)` : ""}`);
      check(rowBtns.seen >= 6 && rowBtns.short.length === 0, `at 390px every button in standing managers is a finger tall (${rowBtns.seen} of them)${rowBtns.short.length ? `: ${rowBtns.short.join(", ")}` : ""}`);
      await phone.screenshot({ path: `${shots}/manager-standing-390.png` });

      await prow.getByRole("button", { name: "memory" }).click();
      await phone.locator(".mgr-st-sheet .mgr-st-text").waitFor({ timeout: 10_000 });
      await phone.waitForTimeout(400);
      const fitSheet = await phone.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      const sheetBtns = await shortButtons(phone, ".mgr-st-sheet");
      const sheetSmall = await smallFields(phone);
      check(fitSheet <= 0, `at 390px the memory sheet has no side scroll${fitSheet > 0 ? ` (${fitSheet}px past)` : ""}`);
      check(sheetBtns.seen >= 4 && sheetBtns.short.length === 0, `at 390px every button in the memory sheet is a finger tall (${sheetBtns.seen} of them)${sheetBtns.short.length ? `: ${sheetBtns.short.join(", ")}` : ""}`);
      check(sheetSmall.length === 0, `at 390px no field in the memory sheet is under 16px${sheetSmall.length ? `: ${[...new Set(sheetSmall)].join(", ")}` : ""}`);
      await phone.screenshot({ path: `${shots}/manager-memory-390.png` });
      await phone.locator(".sheet-head .close").click();
      await phone.waitForTimeout(300);

      // Remove on a second press (past CONFIRM_GAP_MS) so the scratch server is clean afterwards
      const rm = prow.getByRole("button", { name: /remove/ });
      await rm.click();
      await phone.waitForTimeout(600);
      await rm.click();
      const gone = await prow.waitFor({ state: "detached", timeout: 10_000 }).then(() => true, () => false);
      check(gone, `at 390px a second press removes the standing manager`);
      await phone.close();
    }
  }

  {
    // A right-click's "open in its own window" (FR-084). A repo's panel
    // pops out of the dock and comes back from its window's "back to the
    // dock"; "waiting on you" goes to a window of its list and comes back
    // when that window closes; a window of one thing never offers itself;
    // and a phone gets a copy, with the panel left in the dock.
    const page = await fresh();
    await page.addInitScript(() => localStorage.setItem("canopy.settings", JSON.stringify({ level: "advanced", onboarded: true })));
    await page.goto(`${base}/`, { waitUntil: "load" });
    await page.waitForSelector(".app", { timeout: 20_000 });
    await page.locator(".app-view").getByText("demo", { exact: true }).last().click();
    await page.waitForSelector(".panel[data-repo]", { timeout: 10_000 });
    // a panel still settling in moves from under a menu, which closes it
    await page.waitForTimeout(1200);
    const head = (await rowsAt(page, ".panel[data-repo] .panel-head", { x: 200, y: 10 })).filter((t) => t.length > 1);
    check(head[0] === `${ROW} demo`, `a right-click on a repo panel's head leads with "${ROW}" ("${head.slice(0, 2).join('", "')}")`);
    await page.screenshot({ path: `${shots}/window-row.png` });
    const solo = await pick(page);
    const soloAt = solo ? new URL(solo.url()).search : "";
    await solo?.waitForSelector(".solo .panel", { timeout: 10_000 }).catch(() => undefined);
    await page.waitForTimeout(700);
    const left = await page.locator(".panel[data-repo]").count();
    check(soloAt === "?repo=demo&view=solo&popped=1" && left === 0, `the row pops the panel out to its own window (${soloAt || "no window"}), and the dock lets it go (${left} left)`);
    if (solo) {
      const own = await rowsAt(solo, ".panel[data-repo] .panel-head", { x: 200, y: 10 });
      check(own.length > 0 && !own.includes(`${ROW} demo`), `the window's own panel offers no window of itself (${own.filter((t) => t.startsWith(ROW)).join(", ") || "none"})`);
      await solo.keyboard.press("Escape");
      await solo.getByRole("button", { name: "back to the dock" }).click();
      await page.waitForTimeout(1500);
      const back = await page.locator(".panel[data-repo]").count();
      check(back === 1 && solo.isClosed(), `"back to the dock" puts the panel back and closes the window (${back} in the dock, window ${solo.isClosed() ? "closed" : "open"})`);
    }

    await page.locator(".topbar").first().click({ position: { x: 300, y: 5 } });
    await page.keyboard.press("w");
    const docked = await page.waitForSelector('.panel[data-panel="/waiting"]', { timeout: 5000 }).then(() => true, () => false);
    await page.waitForTimeout(1200);
    const waiting = docked ? await rowsAt(page, '.panel[data-panel="/waiting"] .panel-head', { x: 150, y: 10 }) : [];
    check(waiting[0] === `${ROW} waiting on you`, `"waiting on you", a panel that is no repo's, leads with it too ("${waiting[0] ?? "no menu"}")`);
    const list = docked ? await pick(page) : null;
    const listAt = list ? new URL(list.url()).search : "";
    await list?.waitForSelector(".popup-solo .waiting-body", { timeout: 10_000 }).catch(() => undefined);
    await page.waitForTimeout(700);
    const gone = await page.locator('.panel[data-panel="/waiting"]').count();
    if (list) {
      // the window opens a column wide, like the popover a popup's list hangs in
      await list.setViewportSize({ width: 440, height: 800 });
      await list.waitForTimeout(400);
      const seen = await list.evaluate(() => ({
        text: document.querySelector(".popup-solo-main")?.textContent?.replace(/\s+/g, " ").trim() ?? "",
        wider: document.documentElement.scrollWidth - document.documentElement.clientWidth,
      }));
      check(
        listAt === "?view=popup&popup=waiting&popped=1" && gone === 0 && seen.text.includes("twin") && seen.wider <= 0,
        `its window (${listAt}) holds the list at 440px with nothing off the side (${seen.wider}px), and the dock lets the panel go (${gone} left): "${seen.text.slice(0, 40)}"`,
      );
      await list.screenshot({ path: `${shots}/window-popup.png` });
      const bar = await rowsAt(list, ".popup-solo .topbar", { x: 200, y: 20 });
      check(bar.length > 0 && !bar.some((t) => t.includes("own window")), `a popup's window offers no window of its view (${bar.filter((t) => t.includes("window")).join(", ") || "none"})`);
      // a repo's row has no dock to open a panel in, so the repo gets a window of its own
      await list.keyboard.press("Escape");
      const [repoWin] = await Promise.all([
        page.context().waitForEvent("page", { timeout: 8000 }).catch(() => null),
        list.locator(".popup-solo-main .waiting-row", { hasText: "twin" }).first().click({ timeout: 4000 }).catch(() => undefined),
      ]);
      const repoAt = repoWin ? new URL(repoWin.url()).search : "";
      check(repoAt === "?repo=twin&view=solo" && new URL(list.url()).search === listAt, `a repo's row in that window opens the repo's own window (${repoAt || "nothing"}) and the list stays`);
      await repoWin?.close();
      await list.close();
      const returned = await page.waitForSelector('.panel[data-panel="/waiting"]', { timeout: 6000 }).then(() => true, () => false);
      check(returned, "closing the window brings the panel back to the dock");
    } else {
      check(false, `"waiting on you" opened no window (${waiting.join(", ") || "no menu"})`);
    }
    const view = await rowsAt(page, ".app-view", { x: 400, y: 700 });
    check(view.some((t) => t.startsWith("this view in its own window")), `a right-click on nothing offers the view's own window (${view.filter((t) => t.includes("window")).join(", ") || "none"})`);
    await page.close();

    const phone = await fresh(undefined, false, true);
    await phone.addInitScript(() => localStorage.setItem("canopy.settings", JSON.stringify({ level: "advanced", onboarded: true })));
    await phone.goto(`${base}/?repo=demo`, { waitUntil: "load" });
    await phone.waitForSelector(".panel[data-repo]", { timeout: 20_000 });
    await phone.waitForTimeout(1200);
    // a finger's long press arrives as the same event a right-click sends
    await menuEvent(phone, ".panel[data-repo] .panel-head", { x: 120, y: 80 });
    await phone.locator(".ctx-menu").first().waitFor({ timeout: 5000 }).catch(() => undefined);
    await phone.waitForTimeout(300);
    const copy = await pick(phone);
    const copyAt = copy ? new URL(copy.url()).search : "";
    const kept = await phone.locator(".panel[data-repo]").count();
    check(copyAt === "?repo=demo&view=solo" && kept === 1, `on a phone the row opens a copy (${copyAt || "no window"}) and the panel stays in the dock (${kept})`);
    await phone.screenshot({ path: `${shots}/window-row-phone.png` });
    await phone.close();
  }

  {
    // A right-click on a row that stands for a chat or an agent (FR-085).
    // A chat's chip on a repo's card and an agent's row in "waiting on you"
    // each lead with the thing's own window; only the board's tile offers
    // "focus it"; a window with no dock offers no card in one; and a phone's
    // long press on a chip opens the chat's window too.
    const asker = await fresh();
    const tree = (await (await asker.request.get(`${base}/api/tree`)).json()) as { repos: { id: string; name: string; path: string }[] };
    await asker.close();
    const demo = tree.repos.find((r) => r.name === "demo");
    const at = Date.now() - 60_000;
    const chat = {
      id: "check-row",
      repoId: demo?.id ?? "demo",
      action: "chat",
      verb: "chat",
      progress: "",
      expectsChange: false,
      chat: true,
      harness: "claude",
      note: "",
      status: "idle",
      startedAt: at,
      steps: [
        { id: "u1", at, kind: "user", text: "What does this repo do?" },
        { id: "a1", at: at + 5000, kind: "text", text: "It is a demo." },
      ],
      prompt: null,
    };
    // an agent the broker would list, started outside canopy and waiting
    const card = {
      id: "claude:check",
      handle: "claude-demo",
      node: "scratch",
      harness: "claude",
      session: "check",
      origin: "elsewhere",
      cwd: demo?.path ?? "",
      repo: "demo",
      branch: "main",
      model: null,
      mode: null,
      state: "waiting",
      waiting: "a question",
      caps: [],
      offers: [],
      notifyIdle: false,
      where: { os: "linux", container: false, pid: 4242, term: null, canopy: null },
      transcript: null,
      startedAt: at,
      seenAt: Date.now(),
      endedAt: null,
    };
    const seeded = async (phone = false) => {
      const p = await fresh(undefined, true, phone);
      await p.addInitScript(() => localStorage.setItem("canopy.settings", JSON.stringify({ level: "advanced", onboarded: true })));
      await p.route("**/api/runs", (r) => (r.request().method() === "GET" ? r.fulfill({ json: [chat] }) : r.continue()));
      await p.route("**/api/registry", (r) => (r.request().method() === "GET" ? r.fulfill({ json: { ready: true, cards: [card] } }) : r.continue()));
      return p;
    };
    const search = (p: Page | null) => (p ? decodeURIComponent(new URL(p.url()).search) : "");

    const page = await seeded();
    await page.goto(`${base}/`, { waitUntil: "load" });
    const chipped = await page.waitForSelector(".run-chip[data-run]", { timeout: 20_000 }).then(() => true, () => false);
    await page.waitForTimeout(800);
    const chip = chipped ? await rowsAt(page, ".run-chip[data-run]") : [];
    check(chip[0] === `${ROW} chat · demo` && chip[1] === `${ROW} demo`, `a right-click on a chat's chip leads with the chat's window, then its card's ("${chip.slice(0, 2).join('", "') || "no menu"}")`);
    await page.screenshot({ path: `${shots}/row-chat.png` });
    const chatWin = chip.length ? await pick(page) : null;
    check(search(chatWin) === "?view=run&run=check-row", `the row opens the chat in its own window (${search(chatWin) || "no window"})`);
    await chatWin?.close();

    await page.locator(".topbar").first().click({ position: { x: 300, y: 5 } });
    await page.keyboard.press("w");
    const listed = await page.waitForSelector('.panel[data-panel="/waiting"] li[data-card]', { timeout: 6000 }).then(() => true, () => false);
    await page.waitForTimeout(1200);
    const agent = listed ? await rowsAt(page, '.panel[data-panel="/waiting"] li[data-card]') : [];
    check(
      agent[0] === `${ROW} claude-demo` && agent[1] === `${ROW} waiting on you` && !agent.includes("focus it"),
      `an agent's row in "waiting on you" leads with the agent's window, then the list's, with no "focus it" off the board ("${agent.slice(0, 3).join('", "') || "no menu"}")`,
    );
    await page.screenshot({ path: `${shots}/row-agent.png` });
    const agentWin = agent.length ? await pick(page) : null;
    check(search(agentWin) === "?view=agent&card=claude:check", `the row opens the agent in its own window (${search(agentWin) || "no window"})`);
    await agentWin?.close();

    await page.goto(`${base}/?view=agents`, { waitUntil: "load" });
    const tiled = await page.waitForSelector(".bt[data-card]", { timeout: 15_000 }).then(() => true, () => false);
    await page.waitForTimeout(1200);
    const tile = tiled ? await rowsAt(page, ".bt[data-card]", { x: 30, y: 8 }) : [];
    check(tile.includes("focus it"), `the board's tile keeps "focus it" ("${tile.slice(0, 3).join('", "') || "no menu"}")`);
    await page.close();

    // the list in its own window has no dock, so a chat's row offers no card in one
    const list = await seeded();
    await list.goto(`${base}/?view=popup&popup=waiting`, { waitUntil: "load" });
    const rowed = await list.waitForSelector("li[data-run]", { timeout: 15_000 }).then(() => true, () => false);
    await list.waitForTimeout(1200);
    const lone = rowed ? await rowsAt(list, "li[data-run]") : [];
    check(lone[0] === `${ROW} chat · demo` && lone.includes("open it") && !lone.includes("a card in the dock"), `in a window with no dock a chat's row offers its window and no card in a dock ("${lone.join('", "') || "no menu"}")`);
    const loneWin = lone.length ? await pick(list) : null;
    check(search(loneWin) === "?view=run&run=check-row", `and the row opens the chat's window from there (${search(loneWin) || "no window"})`);
    await loneWin?.close();
    await list.close();

    const phone = await seeded(true);
    await phone.goto(`${base}/`, { waitUntil: "load" });
    await phone.waitForSelector(".run-chip[data-run]", { timeout: 20_000 }).catch(() => undefined);
    await phone.waitForTimeout(1200);
    await menuEvent(phone, ".run-chip[data-run]", { x: 120, y: 200 });
    await phone.locator(".ctx-menu").first().waitFor({ timeout: 5000 }).catch(() => undefined);
    await phone.waitForTimeout(300);
    const sheet = await phone.evaluate(() => ({
      rows: [...document.querySelectorAll('.ctx-menu [role="menuitem"]')].length,
      wider: document.documentElement.scrollWidth - document.documentElement.clientWidth,
    }));
    await phone.screenshot({ path: `${shots}/row-chat-phone.png` });
    const phoneWin = await pick(phone);
    check(search(phoneWin) === "?view=run&run=check-row" && sheet.wider <= 0, `on a phone a long press on the chip opens the chat's window (${search(phoneWin) || "no window"}) from a menu of ${sheet.rows} rows with nothing off the side (${sheet.wider}px)`);
    await phone.close();
  }

  {
    const page = await fresh();
    await openShell(page);
    await page.waitForSelector(".xterm >> visible=true", { timeout: 20_000 });
    await page.waitForTimeout(1500);
    await page.locator(".xterm:visible").first().click();
    await page.keyboard.type("echo canopy-$((40+2))\n");
    const answered = await page
      .waitForFunction(() => [...document.querySelectorAll(".xterm-rows")].some((r) => r.textContent?.includes("canopy-42")), null, { timeout: 15_000 })
      .then(() => true, () => false);
    check(answered, "a new shell loads xterm and answers a command");
    await page.screenshot({ path: `${shots}/shell.png` });

    // the board grouped by what is open (FR-097), in a second browser: the
    // card that shell is on under "shell open", and each card where the
    // backend's own list of shells puts it (a check before this one may
    // have left a shell on twin), with the grouping menu saying what the
    // grouping goes by
    {
      const board = await fresh();
      await board.addInitScript((saved) => localStorage.setItem("canopy.settings", JSON.stringify(saved)), { level: "advanced", onboarded: true, sort: "open" });
      await board.goto(`${base}/`, { waitUntil: "load" });
      await board.waitForSelector(".card", { timeout: 20_000 });
      const tree = (await (await board.request.get(`${base}/api/tree`)).json()) as { repos: { id: string; name: string }[] };
      const terms = (await (await board.request.get(`${base}/api/terms`)).json()) as { repoId: string; task?: string; ranger?: true }[];
      const shelled = new Set(terms.filter((t) => t.task === undefined && !t.ranger).map((t) => t.repoId));
      const under = (label: string, on: boolean) => {
        const names = tree.repos.filter((r) => shelled.has(r.id) === on).map((r) => r.name).sort();
        return names.length ? [`${label}: ${names.join(",")}`] : [];
      };
      const want = [...under("shell open", true), ...under("nothing open", false)].join(" | ");
      const read = () =>
        board.evaluate(() =>
          [...document.querySelectorAll(".grid-group")]
            .map((g) => `${g.querySelector(".head-name")?.textContent?.trim() ?? "?"}: ${[...g.querySelectorAll(".card-name")].map((n) => n.textContent ?? "").sort().join(",")}`)
            .join(" | "),
        );
      // the shells come with the page's first load, a moment after the cards
      for (let i = 0; i < 20 && (await read()) !== want; i++) await board.waitForTimeout(250);
      const groups = await read();
      check(want.startsWith("shell open: demo") && groups === want, `the board grouped by open reads "${groups}", as the backend's shells say ("${want}")`);

      // a third browser, grouped by name: the grid asks tmux at cozy
      // density whatever the grouping, since a card's live row draws a
      // shell tmux says runs an agent as an agent
      const rows = await fresh();
      await rows.addInitScript((saved) => localStorage.setItem("canopy.settings", JSON.stringify(saved)), { level: "advanced", onboarded: true, sort: "name" });
      await rows.goto(`${base}/`, { waitUntil: "load" });
      await rows.waitForSelector(".card", { timeout: 20_000 });
      const demoCard = rows.locator(".card", { has: rows.locator(".card-name", { hasText: /^demo$/ }) });
      /** demo's live row: its words, its marks and what a click on its first group does */
      const rowOf = () =>
        demoCard.evaluate((card) => {
          const row = card.querySelector(".card-live");
          const marks = [...(row?.querySelectorAll(".card-live-mark:not(.gone)") ?? [])].map((m) => m.className);
          return {
            head: row?.querySelector(".card-live-head")?.textContent?.trim() ?? "",
            told: marks.filter((c) => c.includes("k-agent") && c.includes("is-unknown")).length,
            shells: marks.filter((c) => c.includes("k-shell")).length,
            tip: row?.querySelector("button.card-live-group")?.getAttribute("title") ?? "",
            mark: row?.querySelector(".card-live-mark.k-agent")?.getAttribute("title") ?? "",
          };
        });
      const rowHas = (told: number) =>
        demoCard
          .locator(".card-live-mark.k-agent.is-unknown:not(.gone)")
          .first()
          .waitFor({ state: told ? "visible" : "detached", timeout: 30_000 })
          .then(() => true, () => false);
      const demoShells = terms.filter((t) => t.task === undefined && !t.ranger && tree.repos.some((r) => r.id === t.repoId && r.name === "demo")).length;
      for (let i = 0; i < 20 && (await rowOf()).shells !== demoShells; i++) await rows.waitForTimeout(250);
      const bare = await rowOf();
      check(bare.told === 0 && bare.shells === demoShells && /shells? open/.test(bare.head), `on a board grouped by name, demo's live row draws its ${demoShells} shells as shells ("${bare.head}")`);

      // An agent in that shell with no registry card to name it, which is
      // every agent here, since the scratch server has no broker. The board
      // asks tmux what runs in its shells while it groups by open, so demo
      // moves under "agent open" within one round of asking. A pane titled
      // claude with a command that is no shell stands in for the agent, as
      // `agent_in` reads one.
      await page.locator(".xterm:visible").first().click();
      const agentTerm = await page.locator(".term-screen[data-term]:visible").first().getAttribute("data-term");
      await page.keyboard.type("printf '\\033]2;claude\\007'; sleep 60\n");
      const onDemo = (label: string) =>
        board
          .waitForFunction(
            (label) => [...document.querySelectorAll(".grid-group")].some((g) => g.querySelector(".head-name")?.textContent?.trim() === label && [...g.querySelectorAll(".card-name")].some((n) => n.textContent === "demo")),
            label,
            { timeout: 30_000 },
          )
          .then(() => true, () => false);
      check(await onDemo("agent open"), "a shell tmux says runs an agent puts its card under agent open, with no registry card to name it");

      // the live row says the same on the board grouped by name: that shell
      // is an agent's mark and the words are "agent open", the other shell
      // stays a shell, and a click brings the agent's shell up, since the
      // repo's agents list has no row for it
      await rowHas(1);
      const told = await rowOf();
      check(
        told.told === 1 && told.shells === demoShells - 1 && told.head === "agent open" && told.mark.startsWith("claude in a shell"),
        `and the card's live row draws that shell as an agent: "${told.head}", ${told.told} agent and ${told.shells} of ${demoShells} shells ("${told.mark}")`,
      );
      await demoCard.screenshot({ path: `${shots}/live-row-agent.png` });
      check(told.tip === "Bring the agent's shell up", `its group says what a click does: "${told.tip}"`);
      await demoCard.locator("button.card-live-group").first().click();
      const brought = await rows
        .locator(".term-screen[data-term]:visible")
        .first()
        .getAttribute("data-term", { timeout: 15_000 })
        .catch(() => null);
      check(agentTerm !== null && brought === agentTerm, `and the click brings the agent's shell up there (${brought === agentTerm ? "the same shell" : `${brought}, not ${agentTerm}`})`);

      await page.locator(".xterm:visible").first().click();
      await page.keyboard.press("Control+c");
      check(await onDemo("shell open"), "and the card goes back under shell open once the agent has gone");
      await rowHas(0);
      const back = await rowOf();
      check(back.told === 0 && back.shells === demoShells && /shells? open/.test(back.head), `and its live row draws a shell again ("${back.head}")`);
      await rows.close();

      await board.locator('.pick-btn[title^="Grouped by open"]').click({ timeout: 4000 }).catch(() => undefined);
      const line = await board.locator('.pick-pop [role="radio"][aria-checked="true"]').innerText({ timeout: 4000 }).then((t) => t.replace(/\s+/g, " ").trim(), () => "");
      check(/^open .*an agent, a shell, or neither/.test(line), `and the grouping menu says what open groups by: "${line.slice(0, 90)}"`);
      await board.screenshot({ path: `${shots}/open-grouping.png` });
      await board.close();
    }

    // the shell's own screen has canopy's menu: the terminal's copy and a
    // paste, then the shell's window (FR-086, SPEC 2026-11-24)
    const SCREEN = ".term-screen[data-term]:visible";
    const menuRow = (p: Page, word: RegExp) => p.locator('.ctx-menu [role="menuitem"]', { hasText: word }).first();
    // WebKit has no clipboard permission to grant, and asks a person before a
    // read. It is not asked at all: a refused grant there leaves the context's
    // next window from window.open blank, which the shell's link checks open.
    const clip = browser.browserType().name() === "chromium" && (await page.context().grantPermissions(["clipboard-read", "clipboard-write"]).then(() => true, () => false));
    const box = (await page.locator(SCREEN).first().boundingBox()) ?? { x: 0, y: 0, width: 0, height: 0 };
    const blank = { x: box.width - 60, y: box.height - 12 };
    const bare = await rowsAt(page, SCREEN, blank);
    await page.screenshot({ path: `${shots}/shell-menu.png` });
    check(
      bare[0] === "copy nothing selected" && (bare[1] ?? "").startsWith("paste") && bare.includes(`${ROW} this shell`),
      `a right-click in the shell's screen opens copy, paste and the shell's window ("${bare.join('", "') || "no menu"}")`,
    );
    await page.keyboard.press("Escape");
    await page.waitForTimeout(300);

    const word = await page.evaluate(() => {
      const row = [...document.querySelectorAll<HTMLElement>(".xterm-rows > div")].filter((r) => r.getClientRects().length > 0).find((r) => (r.textContent ?? "").trim() === "canopy-42");
      const b = row?.getBoundingClientRect();
      return b ? { x: b.left + 20, y: b.top + b.height / 2 } : null;
    });
    if (word) {
      await page.mouse.dblclick(word.x, word.y);
      await page.waitForTimeout(300);
      await page.mouse.click(word.x, word.y, { button: "right" });
    }
    const picked = word ? await menuRows(page) : [];
    await menuRow(page, /^copy/).click({ timeout: 4000 }).catch(() => undefined);
    await page.waitForTimeout(500);
    const said = await page.locator("p.said").first().innerText().catch(() => "");
    const copied = clip ? await page.evaluate(() => navigator.clipboard.readText()).catch(() => "unreadable") : "";
    check(
      (picked[0] ?? "").startsWith("copy") && !(picked[0] ?? "").includes("nothing selected") && said.includes("copied the selection") && (!clip || copied === "canopy-42"),
      `with a word selected the screen's copy takes it ("${picked[0] ?? "no menu"}", said "${said}"${clip ? `, the clipboard holds "${copied}"` : ", the clipboard not read here"})`,
    );

    if (clip) {
      await page.evaluate(() => navigator.clipboard.writeText("echo pasted-$((20+3))"));
      await rowsAt(page, SCREEN, blank);
      await menuRow(page, /^paste/).click({ timeout: 4000 }).catch(() => undefined);
      await page.waitForTimeout(500);
      // the paste leaves Enter to the person
      const waiting = await page.evaluate(() => [...document.querySelectorAll(".xterm-rows")].some((r) => r.textContent?.includes("pasted-23")));
      await page.keyboard.press("Enter");
      const ran = await page
        .waitForFunction(() => [...document.querySelectorAll(".xterm-rows")].some((r) => r.textContent?.includes("pasted-23")), null, { timeout: 10_000 })
        .then(() => true, () => false);
      check(!waiting && ran, `the screen's paste types the clipboard into the shell and leaves Enter to the person (${waiting ? "ran by itself" : ran ? "ran on Enter" : "never ran"})`);
    }

    // "say" holds this browser's quick replies (FR-094), and a pick types
    // one into the shell with its Enter, through the real /api/terms/say
    const sayMenu = await rowsAt(page, SCREEN, blank);
    await menuRow(page, /^say/).click({ timeout: 4000 }).catch(() => undefined);
    const sayRows = page.locator('.ctx-sub [role="menuitem"]');
    await sayRows.first().waitFor({ timeout: 3000 }).catch(() => undefined);
    const sayList = (await sayRows.allInnerTexts()).map((t) => t.replace(/\s+/g, " ").trim());
    // the submenu settles in as the menu does
    await page.waitForTimeout(300);
    await page.screenshot({ path: `${shots}/shell-menu-say.png` });
    await sayRows.first().click({ timeout: 4000 }).catch(() => undefined);
    // a shell outside a loop answers "continue" with a complaint that names it
    const sayRan = await page
      .waitForFunction(() => [...document.querySelectorAll(".xterm-rows")].some((r) => /continue: /.test(r.textContent ?? "")), null, { timeout: 10_000 })
      .then(() => true, () => false);
    const sayLine = await page.locator("p.said").first().innerText().catch(() => "");
    check(
      sayMenu.some((r) => r.startsWith("say")) && JSON.stringify(sayList) === JSON.stringify(["continue", "do recommendations", "do it"]) && sayRan && sayLine.includes("typed into the shell: continue"),
      `the screen's "say" lists the quick replies (${sayList.join(", ") || "none"}) and a pick runs in the shell (${sayRan ? "the shell answered it" : "never ran"}, said "${sayLine}")`,
    );

    // Shift gives the browser's own menu, and the menu key in a shell is the shell's
    await page.keyboard.down("Shift");
    await page.locator(SCREEN).first().click({ button: "right", position: blank });
    await page.keyboard.up("Shift");
    await page.waitForTimeout(500);
    const onShift = await page.locator(".ctx-menu").count();
    await menuEvent(page, ".xterm:visible textarea", { x: 0, y: 0 });
    await page.waitForTimeout(500);
    const onKey = await page.locator(".ctx-menu").count();
    check(onShift === 0 && onKey === 0, `Shift+right-click and the menu key in the shell's screen open no canopy menu (${onShift}, ${onKey})`);

    await rowsAt(page, SCREEN, blank);
    const own = await pick(page);
    const ownAt = own ? new URL(own.url()).search : "";
    const same = own
      ? await own.waitForFunction(() => [...document.querySelectorAll(".xterm-rows")].some((r) => r.textContent?.includes("canopy-42")), null, { timeout: 15_000 }).then(() => true, () => false)
      : false;
    await own?.waitForTimeout(800);
    const inOwn = own ? await rowsAt(own, SCREEN, { x: 200, y: 200 }) : [];
    await own?.screenshot({ path: `${shots}/shell-menu-window.png` });
    check(
      ownAt.startsWith("?repo=demo&view=shell&term=") && same && (inOwn[0] ?? "").startsWith("copy") && inOwn.includes("open demo") && !inOwn.some((r) => r.startsWith(ROW)),
      `the screen's window row opens the same shell in a window (${ownAt || "no window"}, ${same ? "its screen" : "no screen"}), whose own menu offers no window ("${inOwn.join('", "') || "no menu"}")`,
    );
    await own?.close();

    // Serve the destination in this browser context so a real click can open a
    // new tab without relying on a network or navigating away from the shell.
    const link = "https://example.test/canopy?q=42";
    await page.context().route(link, (route) => route.fulfill({ contentType: "text/html", body: "<title>Shell link</title>" }));
    await page.locator(".xterm:visible textarea").first().focus();
    await page.keyboard.type("echo https://example.test/canopy?q=$((40+2))\n");
    const outputPoint = async (words: string) => {
      const row = page.locator(".xterm:visible .xterm-rows > div").filter({ hasText: words }).last();
      await row.waitFor();
      return row.evaluate((el) => {
        const box = el.getBoundingClientRect();
        return { x: box.left + 4, y: box.top + box.height / 2 };
      });
    };
    const point = await outputPoint(link);
    await page.mouse.move(point.x, point.y);
    const [linked] = await Promise.all([
      page.waitForEvent("popup", { timeout: 3000 }).catch(() => null),
      page.mouse.click(point.x, point.y),
    ]);
    await linked?.waitForLoadState();
    check(linked?.url() === link, "clicking a URL printed by the shell opens its exact destination in a new tab");
    await linked?.close();

    // A program can give a URL a short label with OSC 8. tmux must pass
    // that destination through even when the address is never drawn.
    await page.locator(".xterm:visible textarea").first().focus();
    await page.keyboard.type("printf '\\033]8;;https://example.test/canopy?q=42\\007docs-%s\\033]8;;\\007\\n' 42\n");
    const labelPoint = await outputPoint("docs-42");
    let destinationShown = "";
    page.once("dialog", async (dialog) => {
      destinationShown = dialog.message();
      await dialog.accept();
    });
    const [labeled] = await Promise.all([
      page.waitForEvent("popup", { timeout: 3000 }).catch(() => null),
      page.mouse.click(labelPoint.x, labelPoint.y),
    ]);
    await labeled?.waitForLoadState();
    check(destinationShown.includes(link) && labeled?.url() === link, "a labeled shell link shows and opens the destination supplied by the program");
    await labeled?.close();

    // A file reference after cd goes to that directory in this shell.
    await page.locator(".xterm:visible textarea").first().focus();
    await page.keyboard.type("mkdir -p sub && cd sub && printf 'alpha\\nbeta\\n' > sample.txt && echo sample.txt:$((1+1))\n");
    const filePoint = await outputPoint("sample.txt:2");
    await page.mouse.click(filePoint.x, filePoint.y);
    const fileView = page.getByRole("dialog", { name: "View sub/sample.txt" });
    const openedFile = await fileView.locator(".finder-gutter mark").innerText({ timeout: 5000 }).catch(() => "");
    check(openedFile === "2" && (await fileView.locator(".finder-lines").textContent().catch(() => ""))?.includes("beta") === true, "a relative file reference opens the shell's file at the printed line");
    if (openedFile) await fileView.getByRole("button", { name: "Close", exact: true }).click();

    // the caret beside the + drops the shells with an agent in them (FR-090)
    const caret = page.getByRole("button", { name: "Shell menu" }).first();
    await caret.click();
    const dropped = await menuRows(page);
    const hung = await page.evaluate(() => {
      const b = document.querySelector('[aria-label="Shell menu"]')?.getBoundingClientRect();
      const m = document.querySelector(".ctx-menu")?.getBoundingClientRect();
      return b && m ? Math.round(Math.min(Math.abs(m.top - b.bottom), Math.abs(b.top - m.bottom))) : -1;
    });
    const said1 = await caret.getAttribute("aria-expanded");
    await page.screenshot({ path: `${shots}/shell-drop.png` });
    await caret.click();
    await page.waitForTimeout(300);
    const left = await page.locator(".ctx-menu").count();
    check(
      dropped[0]?.endsWith("plain shell") === true && dropped.some((r) => r.includes("codex shell")) && hung >= 0 && hung <= 4 && said1 === "true" && left === 0,
      `the caret beside the + drops the new shells against its button (${hung}px off: "${dropped.join('", "') || "no menu"}"), and a second press closes them (${left} left)`,
    );
    const tabs = page.locator(".panel-shells .term-tab");
    const had = await tabs.count();
    await caret.click();
    await menuRow(page, /plain shell/).click({ timeout: 4000 }).catch(() => undefined);
    await page.waitForTimeout(600);
    const now = await tabs.count();
    check(now === had + 1, `its "plain shell" opens one more shell here (${had}, then ${now})`);
    if (now > had) await tabs.last().locator(".term-x").click();
    await page.waitForTimeout(300);

    await page.close();

    // a phone: a long press on the screen opens the sheet, and a held key of the bar stays the bar's
    const phone = await fresh(undefined, false, true);
    await phone.goto(`${base}/?repo=demo`, { waitUntil: "load" });
    const onPhone = await phone.waitForSelector(SCREEN, { timeout: 20_000 }).then(() => true, () => false);
    await phone.waitForTimeout(1200);
    if (onPhone) await phone.locator(SCREEN).first().scrollIntoViewIfNeeded();
    const pbox = (onPhone ? await phone.locator(SCREEN).first().boundingBox() : null) ?? { x: 0, y: 0, width: 0, height: 0 };
    const keys = await phone.locator(".term-view .term-keys button:visible").count();
    if (keys) await menuEvent(phone, ".term-view .term-keys button:visible", { x: pbox.x + 20, y: pbox.y + pbox.height + 20 });
    await phone.waitForTimeout(400);
    const onBar = await phone.locator(".ctx-menu").count();
    if (onPhone) await menuEvent(phone, `${SCREEN} .xterm-rows`, { x: pbox.x + pbox.width / 2, y: pbox.y + pbox.height / 2 });
    const pressed = onPhone ? await menuRows(phone) : [];
    const wider = await phone.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    await phone.screenshot({ path: `${shots}/shell-menu-phone.png` });
    check(
      keys > 0 && onBar === 0 && (pressed[0] ?? "").startsWith("copy") && (pressed[1] ?? "").startsWith("paste") && pressed.includes(`${ROW} this shell`) && wider <= 0,
      `on a phone a long press on the shell's screen opens the same rows ("${pressed.join('", "') || "no menu"}") with nothing off the screen, and a held key of the bar (${keys} keys) opens none (${onBar})`,
    );
    await phone.keyboard.press("Escape");
    await phone.waitForTimeout(300);
    await phone.getByRole("button", { name: "Shell menu" }).first().tap({ timeout: 5000 }).catch(() => undefined);
    const onSheet = await menuRows(phone);
    const sheetBox = await phone.locator(".ctx-menu.ctx-sheet").first().boundingBox().catch(() => null);
    await phone.screenshot({ path: `${shots}/shell-drop-phone.png` });
    check(
      onSheet[0]?.endsWith("plain shell") === true && sheetBox !== null && sheetBox.x >= 0 && sheetBox.x + sheetBox.width <= (phone.viewportSize()?.width ?? 0),
      `on a phone the caret's menu comes up as a sheet across the screen (${onSheet.length} rows, ${sheetBox ? `${Math.round(sheetBox.width)}px wide` : "no sheet"})`,
    );
    await phone.close();

    // the shell's row in the shells list opens it in a window of its own (FR-085)
    const lister = await fresh();
    await lister.addInitScript(() => localStorage.setItem("canopy.settings", JSON.stringify({ level: "advanced", onboarded: true })));
    await lister.goto(`${base}/`, { waitUntil: "load" });
    await lister.waitForSelector(".app", { timeout: 20_000 });
    await lister.getByRole("button", { name: /Shells on this backend/ }).first().click({ timeout: 10_000 }).catch(() => undefined);
    const listed = await lister.waitForSelector("li[data-shell]", { timeout: 6000 }).then(() => true, () => false);
    await lister.waitForTimeout(600);
    const shellRows = listed ? await rowsAt(lister, "li[data-shell] .kept-where") : [];
    await lister.screenshot({ path: `${shots}/row-shell.png` });
    const shellWin = shellRows.length ? await pick(lister) : null;
    const shellAt = shellWin ? new URL(shellWin.url()).search : "";
    const joined = shellWin ? await shellWin.waitForSelector(".xterm >> visible=true", { timeout: 15_000 }).then(() => true, () => false) : false;
    check(
      shellRows[0] === `${ROW} the shell at demo` && shellRows.includes("join it") && shellAt.startsWith("?repo=demo&view=shell&term=") && joined,
      `a shell's row in the shells list leads with its window ("${shellRows.slice(0, 2).join('", "') || "no menu"}"), which joins the shell (${shellAt || "no window"}, ${joined ? "a screen" : "no screen"})`,
    );
    await shellWin?.close();
    await lister.close();
  }

  {
    const page = await fresh("Kit");
    await page.goto(`${base}/?view=kit`, { waitUntil: "load" });
    await page.waitForSelector(".app-view", { timeout: 20_000 });
    await page.waitForTimeout(1500);
    const text = await textOf(page, ".app-view");
    const reload = await page.getByRole("button", { name: "reload" }).count();
    check(text.includes("This view could not load") && reload === 1, "a view whose chunk is refused says so and offers a reload");
    await page.screenshot({ path: `${shots}/kit-refused.png` });
    await page.close();
  }

  {
    const page = await fresh("xterm");
    await openShell(page);
    const said = await page
      .waitForSelector('.term-view:not([hidden]) [role="alert"]', { timeout: 15_000 })
      .then((e) => e.textContent(), () => null);
    check(said?.includes("the terminal could not load") ?? false, `a shell whose xterm is refused says so: "${said?.slice(0, 60) ?? ""}"`);
    await page.screenshot({ path: `${shots}/xterm-refused.png` });
    await page.close();
  }

  {
    // Git rows are nested: a commit owns its file rows, while a dirty file owns its checkbox.
    const page = await fresh(undefined, true);
    await page.addInitScript(() => localStorage.setItem("canopy.settings", JSON.stringify({ level: "advanced", onboarded: true, panelSections: "stack" })));
    const need = (ok: boolean, what: string) => {
      check(ok, what);
      if (!ok) throw new Error(what);
    };
    const menuAt = async (selector: string) => {
      await rowsAt(page, selector);
      return page.locator(".ctx-menu");
    };
    const pickAt = async (selector: string, label: string) => {
      const menu = await menuAt(selector);
      const item = menu.getByText(label, { exact: true });
      need((await item.count()) > 0, `the context menu has the exact ${label} row`);
      await item.first().click();
    };
    const checkViewer = async (where: string, added: string) => {
      const viewer = page.locator('.finder-viewer[data-viewer-path="README.md"]');
      await viewer.waitFor({ timeout: 15_000 });
      const toolbar = viewer.locator('[role="toolbar"]');
      const showDiff = toolbar.getByRole("button", { name: "show diff", exact: true });
      need((await showDiff.count()) === 1 && await showDiff.isEnabled(), `${where}'s Files viewer toolbar offers an enabled show diff`);
      const fileMenu = await menuAt(".finder-viewer-body");
      need((await fileMenu.getByText("show diff", { exact: true }).count()) === 1, `${where}'s viewer context menu offers show diff`);
      await fileMenu.getByText("show diff", { exact: true }).click();
      const diff = viewer.locator(".diff");
      const loaded = await diff.waitFor({ timeout: 15_000 }).then(() => true, () => false);
      if (!loaded) {
        const detail = (await viewer.locator(".finder-viewer-body .panel-error").textContent().catch(() => ""))?.replace(/\s+/g, " ").trim();
        need(false, `${where}'s Files viewer did not load its diff${detail ? `: ${detail}` : ""}`);
      }
      const patch = await diff.innerText();
      need(patch.includes(added), `${where}'s Files viewer shows its diff patch (${added})`);
      need((await toolbar.getByRole("button", { name: "show file", exact: true }).count()) === 1, `${where}'s Files viewer toolbar offers show file while the diff is open`);
      const diffMenu = await menuAt(".finder-viewer-body");
      need((await diffMenu.getByText("show file", { exact: true }).count()) === 1, `${where}'s viewer context menu offers show file while the diff is open`);
      await diffMenu.getByText("show file", { exact: true }).click();
      await diff.waitFor({ state: "detached", timeout: 5000 });
    };
    const openSection = async (repo: string, key: string) => {
      const s = page.locator(`[data-repo="${repo}"] section[data-section="${key}"]`);
      await s.waitFor({ timeout: 15_000 });
      const fold = s.locator(".panel-label.fold");
      if ((await fold.getAttribute("aria-expanded")) !== "true") await fold.click();
    };
    await page.goto(`${base}/?repo=demo`, { waitUntil: "load" });
    await openSection("demo", "history");
    const log = '[data-repo="demo"] .rev > .log-row';
    await page.locator(log).waitFor({ timeout: 15_000 });
    for (const label of ["copy subject", "show commit details"]) await pickAt(log, label);
    const file = '[data-repo="demo"] .rev.open .rev-file[data-git-path="README.md"] .file-name';
    await page.locator(file).waitFor({ timeout: 15_000 });
    const nestedMenu = await menuAt(file);
    need((await nestedMenu.getByText("show commit details", { exact: true }).count()) === 0, "a nested commit file does not show commit actions");
    need((await nestedMenu.getByText("show in Files viewer", { exact: true }).count()) === 1, "a historical file menu offers the exact show in Files viewer row");
    await nestedMenu.getByText("copy path", { exact: true }).click();
    await pickAt(file, "show in Files viewer");
    await checkViewer("a historical README", "+# demo");
    const historicalViewer = page.locator(".finder-viewer");
    await historicalViewer.getByRole("button", { name: "Close", exact: true }).click();
    await historicalViewer.waitFor({ state: "detached", timeout: 5000 });
    const selected = page.locator('[data-repo="demo"] section.finder .finder-row[data-finder-path="README.md"].picked');
    need((await selected.count()) === 1 && (await page.locator('[data-repo="demo"] section.finder .finder-look-name').textContent())?.trim() === "README.md", "closing the historical viewer returns to Files with README.md selected");
    await pickAt(file, "show diff");
    const diff = page.locator('[data-repo="demo"] .rev-file[data-git-path="README.md"] .diff, [data-repo="demo"] .rev-file[data-git-path="README.md"] .diff-empty').first();
    await diff.waitFor({ timeout: 15_000 });
    await pickAt(file, "hide diff");
    await diff.waitFor({ state: "detached", timeout: 5000 });
    const expandedLog = '[data-repo="demo"] .rev.open > .log-row';
    for (const label of ["copy full hash", "copy subject", "hide commit details"]) await pickAt(expandedLog, label);
    await page.locator(log).click();
    await page.locator(expandedLog).focus();
    await page.keyboard.press("ContextMenu");
    need((await page.locator(".ctx-menu").getByText("hide commit details", { exact: true }).count()) > 0, "the expanded commit menu opens from the keyboard");
    await page.keyboard.press("Escape");
    await page.goto(`${base}/?repo=twin`, { waitUntil: "load" });
    await openSection("twin", "changes");
    const work = '[data-repo="twin"] .file[data-git-path="README.md"] .file-name';
    await page.locator(work).waitFor({ timeout: 15_000 });
    // the dock is still bringing twin's panel into view, and a menu closes
    // when what it was opened on moves from under it
    await page.waitForFunction(
      (sel) => {
        const w = window as unknown as { __at?: { top: number; left: number; since: number } };
        const r = document.querySelector(sel)?.getBoundingClientRect();
        if (!r) return false;
        if (!w.__at || w.__at.top !== r.top || w.__at.left !== r.left) w.__at = { top: r.top, left: r.left, since: performance.now() };
        return performance.now() - w.__at.since > 400;
      },
      work,
      { timeout: 10_000, polling: 50 },
    );
    const workMenu = await menuAt(work);
    need((await workMenu.getByText("show commit details", { exact: true }).count()) === 0, "a dirty working file does not show commit actions");
    need((await workMenu.getByText("show in Files viewer", { exact: true }).count()) === 1, "a working-tree file menu offers the exact show in Files viewer row");
    await workMenu.getByText("copy path", { exact: true }).click();
    await pickAt(work, "show in Files viewer");
    await checkViewer("twin's dirty README", "+changed");
    const workingViewer = page.locator(".finder-viewer");
    await workingViewer.getByRole("button", { name: "Close", exact: true }).click();
    await workingViewer.waitFor({ state: "detached", timeout: 5000 });
    const workingSelected = page.locator('[data-repo="twin"] section.finder .finder-row[data-finder-path="README.md"].picked');
    need((await workingSelected.count()) === 1, "closing the dirty viewer returns to Files with README.md selected");
    await pickAt(work, "stage file");
    const workRow = page.locator('[data-repo="twin"] .file[data-git-path="README.md"]');
    await workRow.locator("input:checked").waitFor({ timeout: 10_000 });
    await pickAt(work, "unstage file");
    await workRow.locator("input:checked").waitFor({ state: "detached", timeout: 10_000 });

    const sectionWindow = await fresh(undefined, true);
    await sectionWindow.addInitScript(() => localStorage.removeItem("canopy.finder"));
    await sectionWindow.goto(`${base}/?repo=demo&view=section&section=files&file=README.md`, { waitUntil: "load" });
    const sectionViewer = sectionWindow.locator('.finder-viewer[data-viewer-path="README.md"]');
    const sectionOpened = await sectionViewer.waitFor({ timeout: 15_000 }).then(() => true, () => false);
    check(sectionOpened, `a Files section window opens the requested README viewer from its URL${sectionOpened ? "" : " (no viewer)"}`);
    await sectionWindow.close();
    await page.close();
  }

  // agents opened as chats (FR-091): the setting pressed in Settings, the
  // shells menu's rows, a real chat started from one, which lands as a tab
  // beside the shells, the same chat row with "shell in canopy" on strip,
  // tab and window, and the guided panel's foot, which has a chat to offer in
  // place of the shell
  {
    const starts: Record<string, unknown>[] = [];
    const asChats = async (level: string, phone = false) => {
      const p = await fresh(undefined, true, phone);
      await p.addInitScript(
        (saved) => {
          if (!localStorage.getItem("canopy.settings")) localStorage.setItem("canopy.settings", JSON.stringify(saved));
        },
        { level, onboarded: true, ...(level === "intermediate" ? { agentIn: "chat" } : {}) },
      );
      p.on("request", (r) => {
        if (r.method() === "POST" && new URL(r.url()).pathname === "/api/repos/run") starts.push(r.postDataJSON() as Record<string, unknown>);
      });
      return p;
    };
    const page = await asChats("advanced");
    await page.goto(`${base}/?repo=demo`, { waitUntil: "load" });
    await page.locator(".panel-shells .term-tab").first().waitFor({ timeout: 20_000 }).catch(() => undefined);
    await page.waitForTimeout(1200);
    const caret = page.getByRole("button", { name: "Shell menu" }).first();
    await caret.click({ timeout: 10_000 }).catch(() => undefined);
    const asShells = await menuRows(page);
    await page.keyboard.press("Escape");
    await page.getByRole("button", { name: "Settings" }).first().click();
    await page.getByRole("tab", { name: "opening" }).click({ timeout: 5000 });
    const row = page.getByRole("radiogroup", { name: "What starting an agent opens" });
    const was = await row.getByRole("radio", { checked: true }).innerText({ timeout: 5000 }).catch(() => "no row");
    await row.getByRole("radio", { name: "chat" }).click({ timeout: 5000 });
    await row.getByRole("radio", { name: "chat", checked: true }).waitFor({ timeout: 3000 }).catch(() => undefined);
    await page.waitForTimeout(400);
    await page.screenshot({ path: `${shots}/agents-in-chat-setting.png` });
    await page.reload({ waitUntil: "load" });
    await page.locator(".panel-shells .term-tab").first().waitFor({ timeout: 20_000 }).catch(() => undefined);
    // the shell takes the focus as it lands, which closes an open menu
    await page.waitForTimeout(1200);
    await caret.click({ timeout: 10_000 }).catch(() => undefined);
    const asChat = await menuRows(page);
    await page.screenshot({ path: `${shots}/agents-in-chat-menu.png` });
    check(
      was === "shell" && asShells.some((r) => r.includes("codex shell")) && asChat[0]?.endsWith("plain shell") === true && asChat.some((r) => r.includes("codex chat")) && !asChat.some((r) => r.includes("codex shell")),
      `Settings' "open agents in" starts on ${was}, and with chat pressed and the page reloaded the shells menu offers chats ("${asChat.join('", "') || "no menu"}")`,
    );
    const shellsBefore = await page.locator(".panel-shells .term-tab").count();
    await page.locator('.ctx-menu [role="menuitem"]', { hasText: "codex chat" }).first().click({ timeout: 4000 }).catch(() => undefined);
    const tabbed = page.locator(".panel-shells .run-tab .console");
    const opened = await tabbed.waitFor({ timeout: 10_000 }).then(() => true, () => false);
    await page.waitForTimeout(600);
    await page.screenshot({ path: `${shots}/agents-in-chat.png` });
    const shellsAfter = await page.locator(".panel-shells .xterm").count();
    const over = await page.locator(".sheet-back").count();
    const tall = Math.round((await tabbed.boundingBox().catch(() => null))?.height ?? 0);
    const tabsAfter = await page.locator(".panel-shells .term-tab").count();
    check(
      opened && over === 0 && tall >= 120 && starts.length === 1 && starts[0]?.["action"] === "chat" && starts[0]["harness"] === "codex" && tabsAfter === shellsBefore + 1 && shellsAfter === shellsBefore,
      `"codex chat" starts one chat on codex (${JSON.stringify(starts[0] ?? null)}) and shows it as a tab beside the panel's shells (${opened ? `its conversation ${tall}px tall` : "no tab"}, ${over} sheets over the page), with no new shell (${shellsBefore}, then ${shellsAfter})`,
    );
    // the shell's tab picked, then the run asked for: its tab comes forward
    await page.locator(".panel-shells .term-tab").first().click({ timeout: 4000 }).catch(() => undefined);
    const away = await tabbed.isHidden();
    const runId = (await page.locator(".panel-shells .run-tab").getAttribute("data-item").catch(() => null))?.replace(/^run:/, "") ?? "none";
    const pill = page.locator(`.pill.runs[data-run="${runId}"]`);
    if ((await pill.count()) === 0) await page.getByRole("button", { name: "Live runs" }).first().click({ timeout: 4000 }).catch(() => undefined);
    await page.locator(`[data-run="${runId}"]`).first().click({ timeout: 4000 }).catch(() => undefined);
    await page.waitForTimeout(400);
    const back = await tabbed.isVisible();
    check(away && back && (await page.locator(".sheet-back").count()) === 0, `the run's own button brings that tab back (${away ? "hidden behind the shell" : "still showing"}, then ${back ? "showing" : "not showing"}) with no second copy over the page`);
    await page.close();

    // the same start with each other place "shell in canopy" has
    for (const shell of ["strip", "tab", "window"] as const) {
      const p = await fresh(undefined, true);
      await p.addInitScript(
        (saved) => {
          if (!localStorage.getItem("canopy.settings")) localStorage.setItem("canopy.settings", JSON.stringify(saved));
        },
        { level: "advanced", onboarded: true, agentIn: "chat", shell },
      );
      await p.goto(base, { waitUntil: "load" });
      const more = p.locator(".card", { has: p.locator(".card-name", { hasText: /^demo$/ }) }).first().locator(".card-more button").first();
      await more.waitFor({ timeout: 20_000 }).catch(() => undefined);
      await p.waitForTimeout(800);
      const popup = shell === "strip" ? null : p.waitForEvent("popup", { timeout: 10_000 }).catch(() => null);
      await more.click({ timeout: 4000 }).catch(() => undefined);
      // the window's is a picked harness's row, which the pre-flight carries
      const row = shell === "window" ? /new codex chat/ : /chat…\s*(in canopy|own branch)/;
      await p.locator('.menu [role="menuitem"]', { hasText: row }).first().click({ timeout: 4000 }).catch(() => undefined);
      // the checkout holds the chat above, so this one goes by the pre-flight
      await p.getByRole("checkbox", { name: "on a branch of its own" }).uncheck({ timeout: 4000 }).catch(() => undefined);
      const asked = await p.locator(".sheet-back .sheet-foot .mini.strong").click({ timeout: 4000 }).then(() => true, () => false);
      const other = await popup;
      const at = other ?? p;
      const seen = await at.locator(shell === "strip" ? ".termdock .run-tab .console" : ".run-solo .console").waitFor({ timeout: 15_000 }).then(() => true, () => false);
      await at.waitForTimeout(500);
      await at.screenshot({ path: `${shots}/agents-in-chat-${shell}.png` });
      const url = other ? new URL(other.url()).search : "";
      const said = await at.locator(".run-tab .console").boundingBox().catch(() => null);
      const sheets = await p.locator(".sheet-back").count();
      check(
        seen && sheets === 0 && (said?.height ?? 0) >= 120 && (shell === "strip" || url.startsWith("?view=run&run=")),
        `with "shell in canopy" on ${shell}, a new chat${asked ? " from the pre-flight" : ""} opens ${shell === "strip" ? "as a tab in the strip" : `in a ${shell} of its own (${url || "none opened"})`}${seen ? "" : ", but no chat shows there"}, its conversation ${Math.round(said?.height ?? 0)}px tall, and nothing covers the page (${sheets} sheets)`,
      );
      await other?.close();
      await p.close();
    }

    for (const phone of [false, true]) {
      const where = phone ? "on a phone " : "";
      const p = await asChats("intermediate", phone);
      await p.goto(`${base}/?repo=twin`, { waitUntil: "load" });
      await p.waitForSelector(".panel .guided", { timeout: 20_000 }).catch(() => undefined);
      await p.waitForTimeout(1500);
      // a shell an earlier check left here holds the foot, so it is closed first
      const left = p.locator(".panel-shells .term-x");
      for (let i = 0; i < 5 && (await left.count()) > 0; i++) {
        await left.first().click({ timeout: 4000 }).catch(() => undefined);
        await p.waitForTimeout(600);
      }
      const foot = p.locator(".panel-shells.panel-chat button").first();
      await foot.waitFor({ timeout: 10_000 }).catch(() => undefined);
      await p.waitForTimeout(400);
      const words = await foot.innerText({ timeout: 2000 }).catch(() => "no button");
      const box = await foot.boundingBox().catch(() => null);
      const screens = await p.locator(".panel-shells .xterm").count();
      const wide = p.viewportSize()?.width ?? 0;
      await p.screenshot({ path: `${shots}/agents-in-chat-guided${phone ? "-phone" : ""}.png` });
      check(
        words === (phone ? "Back to the chat" : "Chat with Claude Code") && screens === 0 && box !== null && box.x >= 0 && box.x + box.width <= wide && (!phone || box.height >= 43.5),
        `${where}the guided panel's foot offers the chat ("${words}", ${box ? `${Math.round(box.height)}px tall` : "not on the screen"}) and opens no shell of its own (${screens} screens)`,
      );
      await foot.click({ timeout: 4000 }).catch(() => undefined);
      const shown = await p.locator(".run-tab .console, .sheet-back .console").first().waitFor({ timeout: 10_000 }).then(() => true, () => false);
      await p.waitForTimeout(400);
      await p.screenshot({ path: `${shots}/agents-in-chat-guided-open${phone ? "-phone" : ""}.png` });
      check(shown, `${where}a press on it shows the chat`);
      await p.close();
    }
  }
  // what a message takes beside words (FR-092): the + menu in a chat with
  // nothing said yet, a command and a skill offered for its first message, a
  // picture picked, pasted and dropped, its chip, and the message as the
  // timeline shows it, at 1400 px and on a phone
  for (const phone of [false, true]) {
    const where = phone ? "on a phone " : "";
    const tail = phone ? "-phone" : "";
    const p = await fresh(undefined, true, phone);
    await p.addInitScript((saved) => localStorage.setItem("canopy.settings", JSON.stringify(saved)), { level: "advanced", onboarded: true });
    await p.goto(`${base}/?repo=demo`, { waitUntil: "load" });
    await p.waitForSelector(".panel", { timeout: 20_000 }).catch(() => undefined);
    // a chat by the route the page itself calls, so no other check's shell or
    // run decides where it opens
    const id = await p.evaluate(async () => {
      const r = await fetch("/api/repos/run?id=demo", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ action: "chat", harness: "claude", note: "" }) });
      const got = (await r.json()) as { id?: string; error?: string };
      return got.id ?? `refused: ${got.error ?? r.status}`;
    });
    await p.goto(`${base}/?view=run&run=${encodeURIComponent(id)}`, { waitUntil: "load" });
    const field = p.locator(".composer textarea").first();
    const seen = await field.waitFor({ timeout: 15_000 }).then(() => true, () => false);
    await p.waitForTimeout(800);
    const plus = p.getByRole("button", { name: "Add to the message" }).first();
    const row = (words: string) => p.locator('.ctx-menu [role="menuitem"]', { hasText: words }).first();
    await plus.click({ timeout: 5000 }).catch(() => undefined);
    const rows = await menuRows(p);
    await p.screenshot({ path: `${shots}/attach-menu${tail}.png` });
    const wanted = ["photos and files…", phone ? "take a photo" : "take a screenshot", "commands", "skills", "a file in this repo"];
    const box = await plus.boundingBox().catch(() => null);
    check(
      seen && wanted.every((w) => rows.some((r) => r.includes(w))) && rows.length === wanted.length && (!phone || (box?.height ?? 0) >= 43.5),
      `${where}a new chat's + offers "${rows.join('", "') || `no menu (${id})`}"`,
    );

    await row("commands").click({ timeout: 4000 }).catch(() => undefined);
    const menu = p.locator(".composer .mention-menu");
    // the menu is there before its rows are, so a row is what to wait for:
    // on 2026-12-29 a read between the two counted none
    await menu.locator(".mention-name").first().waitFor({ timeout: 5000 }).catch(() => undefined);
    const commands = await menu.locator(".mention-name").allInnerTexts().catch(() => []);
    const typed = await field.inputValue().catch(() => "gone");
    const cut = await menu.locator(".mention-name").evaluateAll((all) => all.filter((el) => el.scrollWidth > el.clientWidth + 1).map((el) => el.textContent ?? "")).catch(() => []);
    await p.screenshot({ path: `${shots}/attach-commands${tail}.png` });
    check(
      typed === "/" && commands.includes("compact") && !commands.includes("tidy") && cut.length === 0,
      `${where}its commands row puts a / in and lists ${commands.length} of them${commands.includes("tidy") ? ", a skill among them" : ""}${cut.length ? `, cut short: ${cut.join(", ")}` : ", each name whole"}`,
    );
    await field.fill("");
    await plus.click({ timeout: 4000 }).catch(() => undefined);
    await row("skills").click({ timeout: 4000 }).catch(() => undefined);
    await menu.locator(".mention-name").first().waitFor({ timeout: 5000 }).catch(() => undefined);
    const skills = await menu.locator(".mention-name").allInnerTexts().catch(() => []);
    await field.press("Enter");
    await p.waitForTimeout(300);
    const picked = await field.inputValue().catch(() => "gone");
    check(skills.length === 1 && picked === "/tidy ", `${where}its skills row lists the skills alone (${skills.join(", ") || "none"}), and Enter puts one in ("${picked}")`);

    // a real picture, drawn here: 2600 px wide, so it goes smaller
    const png = await p.evaluate(async () => {
      const c = document.createElement("canvas");
      c.width = 2600;
      c.height = 1300;
      const g = c.getContext("2d")!;
      g.fillStyle = "#2f6f4f";
      g.fillRect(0, 0, 2600, 1300);
      g.fillStyle = "#f4e9c9";
      g.fillRect(300, 300, 900, 700);
      return c.toDataURL("image/png").split(",")[1] ?? "";
    });
    const picture = { name: "the header.png", mimeType: "image/png", buffer: Buffer.from(png, "base64") };
    const sentFiles: string[] = [];
    p.on("response", (r) => {
      if (r.request().method() === "POST" && new URL(r.url()).pathname === "/api/runs/file") sentFiles.push(`${r.status()}`);
    });
    await field.fill("what is wrong with this header?");
    await p.locator('input[aria-label="Files for the message"]').setInputFiles([picture, { name: "notes.txt", mimeType: "text/plain", buffer: Buffer.from("some notes") }]);
    const chips = p.locator(".attach-chip:not(.going):not(.failed)");
    await chips.nth(1).waitFor({ timeout: 10_000 }).catch(() => undefined);
    await p.evaluate(
      async ({ b64 }) => {
        const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
        const carry = (name: string) => {
          const d = new DataTransfer();
          d.items.add(new File([bytes], name, { type: "image/png" }));
          return d;
        };
        const area = document.querySelector(".composer textarea")!;
        area.dispatchEvent(new ClipboardEvent("paste", { clipboardData: carry("pasted.png"), bubbles: true, cancelable: true }));
        const composer = document.querySelector(".composer")!;
        composer.dispatchEvent(new DragEvent("dragover", { dataTransfer: carry("dropped.png"), bubbles: true, cancelable: true }));
        composer.dispatchEvent(new DragEvent("drop", { dataTransfer: carry("dropped.png"), bubbles: true, cancelable: true }));
      },
      { b64: png },
    );
    await chips.nth(3).waitFor({ timeout: 10_000 }).catch(() => undefined);
    await p.waitForTimeout(300);
    const names = await p.locator(".attach-chip .attach-name").allInnerTexts();
    const wide = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    await p.screenshot({ path: `${shots}/attach-chips${tail}.png` });
    check(names.join() === "the header.png,notes.txt,pasted.png,dropped.png" && (await chips.count()) === 4 && sentFiles.every((s) => s === "201") && wide <= 0, `${where}files picked, pasted and dropped stand as chips (${names.join(", ") || "none"}), each taken by the server (${sentFiles.join(", ")})`);
    await p.getByRole("button", { name: "Take dropped.png off" }).click({ timeout: 4000 }).catch(() => undefined);
    await p.getByRole("button", { name: "Take pasted.png off" }).click({ timeout: 4000 }).catch(() => undefined);
    await p.locator(".composer").getByRole("button", { name: "send" }).click({ timeout: 4000 }).catch(() => undefined);
    const mine = p.locator(".k-user").last();
    await mine.locator(".sent-file.pic img").waitFor({ timeout: 10_000 }).catch(() => undefined);
    await p.waitForTimeout(400);
    const words = await mine.innerText({ timeout: 3000 }).catch(() => "no message");
    const natural = await mine.locator(".sent-file.pic img").evaluate((el) => (el as HTMLImageElement).naturalWidth).catch(() => 0);
    await p.screenshot({ path: `${shots}/attach-sent${tail}.png` });
    check(
      words.includes("what is wrong with this header?") && words.includes("notes.txt") && !words.includes("/pastes/") && natural === 2000 && (await p.locator(".attach-chip").count()) === 0,
      `${where}the message shows its words, the picture (${natural}px wide) and the other file by name, with no path in it ("${words.replace(/\s+/g, " ")}")`,
    );
    await p.close();
  }
  // and the first message of a chat that starts on its words: the start box
  // and the pre-flight, while another chat holds the checkout
  for (const at of ["box", "box on a phone", "pre-flight"] as const) {
    const phone = at === "box on a phone";
    const p = await fresh(undefined, true, phone);
    await p.addInitScript((saved) => localStorage.setItem("canopy.settings", JSON.stringify(saved)), { level: at === "pre-flight" ? "advanced" : "intermediate", onboarded: true });
    const starts: Record<string, unknown>[] = [];
    // held here: a start would make a worktree for an agent that cannot run
    await p.route("**/api/repos/run?*", async (r) => {
      const body = r.request().postDataJSON() as Record<string, unknown>;
      if (body["note"] === "") return r.continue();
      starts.push(body);
      return r.fulfill({ status: 409, contentType: "application/json", body: '{"error":"held by the check"}' });
    });
    await p.goto(base, { waitUntil: "load" });
    await p.evaluate(() => fetch("/api/repos/run?id=demo", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify({ action: "chat", harness: "antigravity", note: "" }) }));
    const card = p.locator(".card", { has: p.locator(".card-name", { hasText: /^demo$/ }) }).first();
    await card.waitFor({ timeout: 20_000 }).catch(() => undefined);
    await p.waitForTimeout(800);
    await card.locator(".card-more button").first().click({ timeout: 4000 }).catch(() => undefined);
    await p.locator('.menu [role="menuitem"]', { hasText: /chat…\s*(in canopy|own branch)/ }).first().click({ timeout: 4000 }).catch(() => undefined);
    const words = p.locator(".sheet-back textarea").first();
    const opened = await words.waitFor({ timeout: 8000 }).then(() => true, () => false);
    await p.locator('input[aria-label="Files for the message"]').setInputFiles([{ name: "header.txt", mimeType: "text/plain", buffer: Buffer.from("the header") }], { timeout: 4000 }).catch(() => undefined);
    await p.locator(".attach-chip:not(.going):not(.failed)").first().waitFor({ timeout: 8000 }).catch(() => undefined);
    await p.locator(".sheet-back").getByRole("button", { name: "Add to the message" }).click({ timeout: 4000 }).catch(() => undefined);
    const rows = await menuRows(p);
    await p.locator('.ctx-menu [role="menuitem"]', { hasText: "commands" }).first().click({ timeout: 4000 }).catch(() => undefined);
    const menu = p.locator(".sheet-back .mention-menu");
    const offered = await menu.waitFor({ timeout: 5000 }).then(() => true, () => false);
    await p.waitForTimeout(300);
    const wide = await p.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    await p.screenshot({ path: `${shots}/attach-${at.replaceAll(" ", "-")}.png` });
    await words.fill("align the header");
    await p.locator(at === "pre-flight" ? ".sheet-back .sheet-foot .mini.strong" : ".start-send").click({ timeout: 4000 }).catch(() => undefined);
    await p.locator(".sheet-back .note.err").waitFor({ timeout: 5000 }).catch(() => undefined);
    const sent = String(starts[0]?.["note"] ?? "");
    check(
      opened && rows.length === 5 && offered && wide <= 0 && /^align the header\n\n@\S+\/pastes\/new-\d+-header\.txt$/.test(sent) && (await p.locator(".attach-chip").count()) === 1,
      `a chat's ${at === "pre-flight" ? "pre-flight" : `start ${at}`} has the + too (${rows.length} rows, ${offered ? "its commands listed" : "no command listed"}), starts with the file named after the words, and keeps its chip when the start is refused`,
    );
    await p.close();
  }
} catch (err) {
  failures.push(`the check stopped: ${err instanceof Error ? err.message.split("\n")[0] : String(err)}`);
} finally {
  await browser.close();
}

if (notes.length) {
  console.log(`\nconsole errors, not counted (a scratch server has no broker, so /api/registry and /api/asks answer 503):`);
  for (const n of new Set(notes)) console.log(`  ${n}`);
}
console.log(`\n${failures.length ? `${failures.length} failed:\n  ${failures.join("\n  ")}` : "every check passed"}; screenshots in ${shots}`);
process.exit(failures.length ? 1 : 0);
