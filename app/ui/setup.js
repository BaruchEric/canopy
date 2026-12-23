// The setup screen. It reads ?why= and calls the shell's screen commands.

const invoke = window.__TAURI__.core.invoke;
const LOCAL = "http://127.0.0.1:7850";
const query = new URLSearchParams(location.search);
const why = query.get("why") ?? "manage";

const $ = (id) => document.getElementById(id);

function showError(err) {
  $("error").textContent = String(err);
}

async function run(command, args) {
  $("error").textContent = "";
  try {
    await invoke(command, args);
  } catch (err) {
    showError(err);
  }
}

function drawList(rows) {
  const list = $("backends");
  list.replaceChildren();
  for (const row of rows) {
    const item = document.createElement("li");
    const origin = document.createElement("span");
    origin.className = "origin";
    origin.textContent = row.origin;
    const state = document.createElement("span");
    state.className = "state";
    state.textContent = row.answers ? "answers" : "no answer";
    const open = document.createElement("button");
    open.type = "button";
    open.textContent = "Open";
    open.addEventListener("click", () => run("backend_open", { origin: row.origin }));
    const remove = document.createElement("button");
    remove.type = "button";
    remove.textContent = "Remove";
    remove.addEventListener("click", async () => {
      await run("backend_remove", { origin: row.origin });
      await refresh();
    });
    item.append(origin, state, open, remove);
    list.append(item);
  }
  $("none").hidden = rows.length > 0;
}

async function refresh() {
  try {
    const rows = await invoke("backend_list");
    drawList(rows);
    return rows;
  } catch (err) {
    showError(err);
    return [];
  }
}

async function retry() {
  $("retry-words").textContent = "Checking the backends.";
  const rows = await refresh();
  const first = rows.find((row) => row.answers);
  if (first) {
    $("retry-words").textContent = "";
    await run("backend_open", { origin: first.origin });
  } else {
    $("retry-words").textContent = "None of them answered.";
  }
}

async function signIn() {
  $("signin-words").textContent = "";
  try {
    await invoke("gate_open");
    $("signin-words").textContent = "Finish in your browser. You can press the button again if its page is gone.";
  } catch (err) {
    $("signin-words").textContent = String(err);
  }
}

async function start() {
  $("signin").hidden = why !== "signin" && why !== "signin-again";
  $("signin-again").hidden = why !== "signin-again";
  $("signin-host").textContent = query.get("host") ?? "";
  $("signin-open").addEventListener("click", signIn);

  $("heading").hidden = why !== "first-run";
  $("unreachable").hidden = why !== "unreachable";
  $("retry-row").hidden = why !== "unreachable";
  $("refused").hidden = why !== "refused";

  $("connect").addEventListener("submit", (event) => {
    event.preventDefault();
    run("backend_add", { input: $("address").value });
  });
  $("local").addEventListener("click", () => run("backend_add", { input: LOCAL }));
  $("retry").addEventListener("click", retry);

  const jobs = [refresh()];
  if (why === "first-run") {
    jobs.push(
      invoke("offer_local").then((offer) => {
        $("local-row").hidden = !offer;
      }),
    );
  }
  await Promise.allSettled(jobs);
  document.body.dataset.ready = "yes";
}

start();
