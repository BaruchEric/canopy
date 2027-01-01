# Deploying canopy as a shared backend

This runs canopy headless in a container on an always-on Linux box (the mini,
on Omarchy) and serves it to every device on your tailnet. It is Phases 1 to
4 of `prd-shared-backend.md`: the in-browser core (git, shells, Claude,
search, diffs, history) works from any device; the desktop openers (kitty,
Terminal, VS Code, Finder, the agent, herdr) run on whichever of your machines
runs `canopy helper`, and the launcher is hidden because a container has no
desktop. Without a helper, VS Code stays as a client-side Remote-SSH link.
Every browser on the backend sees the same shells and runs, and the top bar
says which of your devices are on and what they are in.

The shells live in a container of their own (the `shells` service, a tmux
server), so a canopy redeploy or crash leaves them running with whatever is
in them, a `claude` typed into a shell included. A run or chat started from
the console is not a shell: it is a `claude -p` the canopy container spawns,
and it dies with canopy. A reboot of the mini ends the tmux server, and with
`keepShells` on canopy offers each lost shell back: a new shell at the same
repo, under the same name, with what the old one printed ahead of it. The
processes are gone, so a shell that had Claude in it is offered a
`claude --continue`. The switch is in settings and ships off; it is on for the
mini.

## What runs where

- **Backend:** one container on the mini. The mini is already a tailnet node,
  so canopy's port is published on the mini's tailnet address only and every
  device reaches it as `http://macmini-2018:7850` (MagicDNS) or the tailnet
  IP. Nothing listens on the LAN. The in-app browser's preview ports,
  7860-7869, are published the same way (see "Previews" below).
- **Clients:** any browser on the tailnet. Same cockpit everywhere. VS Code
  opens on the client over Remote-SSH into the mini.
- **Helpers:** `canopy helper` on each desktop you want the openers on (the
  laptop, the notebook). It dials the backend and runs kitty, VS Code and the
  rest there when you click them in that machine's browser. See below.
- **Shells and runs:** on the backend, shared by every browser. A shell you
  open on the laptop is a tab on the phone the moment it exists, and joining
  it there shows the same scrollback. A run shows which device started it.
  The shells themselves run in the `shells` container: a tmux server in the
  foreground on the socket in the config volume, which canopy's own tmux
  client joins from the canopy container. Every mount canopy has, that
  container has too, since `git`, `claude` and `codex` typed into a shell run
  there. Its `canopy` command launches only `canopy mcp`, using the shim
  the canopy service copies to `/config/bin/canopy-mcp.js` at each start,
  which hands `mcp` to the `canopy-rs` the service copies beside it
  (`/config/bin/canopy-rs`, put in by a rename so a running server keeps
  its file); the full CLI is not installed in the shells container.

## Prerequisites on the mini

1. Docker and the compose plugin.
2. The repos you want to scan live on the mini, under one root (the default is
   `/home/eric/dev`). This is the mounted, live-watched tree. Since
   2026-09-24 git moves the repos between the Mac and the mini through
   canopy's own peer sync (`peers` and `peerSync: "on"` in each machine's
   config, see the README): each side pulls the other's commits over ssh,
   fast-forwards what it can, and shows the other's uncommitted work as a
   "WIP on mac" chip to take. `_control/scripts/sync-dev-to-mini.sh` still
   runs every two hours, but it now carries only what is not in a repo: every
   repo on either machine is excluded from it, and it deletes on the mini
   what the Mac dropped (each deleted file kept for a week under
   `~/.cache/sync-dev-to-mini/backup/`). It asks the backend to rescan
   afterwards. Peer sync needs, on each machine, a `canopy_peer` key whose
   public half sits in the other machine's `authorized_keys` behind
   `restrict,command="<canopy>/scripts/canopy-runtime peers gate --root dev"`,
   and an ssh alias for the other (`mini-peer` on the Mac, `mac-peer` on the
   mini) using that key. The gate runs from the host checkout, not the
   container, on the checkout's `rust/target/release/canopy-rs`: the Mac's
   launchd agent keeps it built, and on the mini `redeploy` copies it out of
   the canopy container after each deploy. Both machines' keys switched to
   this command on 2026-12-07, when the bun shim `bin/canopy.ts` they had
   named was deleted. Both containers mount the host's
   `~/.config/git`, so a wip snapshot ignores what host git ignores and a
   commit typed into a shell has the host's identity, and
   `git-lfs` must be installed on the host for any repo that uses it, or its
   files read as modified. To stop peer sync, set `peerSync` to `"off"` in
   both configs; nothing else needs undoing.
3. `claude` and `codex` logged in on the mini so `~/.claude` and `~/.codex`
   exist. The container mounts those logins; it uses your subscriptions, never
   an API key. If a token expires, log in again on the mini and the container
   picks it up. The shells container also mounts `~/.convex`, which
   `bun run redeploy` creates on the host. Log in once with
   `bunx convex login --no-open` in a canopy shell (or on the host) and the
   login stays in that folder across rebuilds. Without it `convex dev` asks
   to log in, and under `bun run --filter` (no TTY) that exits 1 with
   "Cannot prompt for input in non-interactive terminals".
   The image also has Google Antigravity's `agy` (FR-081), and both the
   shells and the `canopy` service mount `~/.gemini`, which
   `bun run redeploy` creates on the host too. agy keeps its login there in
   `antigravity-cli/antigravity-oauth-token`, a file, since the containers
   have no keyring. Sign in once from a canopy shell with
   `agy acp --login`: it prints a Google link, and the page that link ends on
   shows a code to paste back. A login copied from another Linux machine's
   `~/.gemini/antigravity-cli/` works as well.
4. An ssh host on each client that reaches the mini, named to match
   `CANOPY_SSH_HOST` (`macmini-2018` on the mini), for VS Code Remote-SSH.

## Configure

Create a `.env` next to `docker-compose.yml` (it is gitignored):

```
CANOPY_LISTEN=100.68.139.95     # the mini's tailnet IP: tailscale ip -4
CANOPY_SSH_HOST=macmini-2018    # the ssh alias clients use for VS Code
DEV_ROOT=/home/eric/dev
HOST_HOME=/home/eric
GH_TOKEN=...                    # gh auth token: git's login for github.com over https (panel push, private fetch), plus PR counts, releases and the PR watch. Without it a push fails "could not read Username"
VERCEL_AI_GATEWAY_API_KEY=...   # optional: lets verdict gates evaluate
# HOST_UID=1000                 # id -u and id -g of that user, when not 1000
# HOST_GID=1000
# COMPOSE_PROFILES=tunnel       # optional: the public name, see "A public name" below
# TUNNEL_TOKEN=eyJ...
# CANOPY_PUBLIC_ORIGIN=https://canopy.beric.ca
# CANOPY_PREVIEW_PUBLIC=https://canopy-p{slot}.beric.ca   # optional: previews on the public page, see "A public name"
# TAILCHAN_URL=http://100.68.139.95:7855   # optional: the tailchan broker, see "tailchan" below
# TAILCHAN_HUMAN=eric                       # the handle the UI speaks tailchan as
# CANOPY_COORD_SOCKET=/run/canopy-coord/runner.sock   # optional: the coordinator, see "The coordinator" below
# CANOPY_COORD_API=http://10.250.14.1:7850
# CANOPY_COORD_PORT=7859                              # the coordinator's own listener, its lane; it needs CANOPY_CALLERS=enforce too
TZ=America/Los_Angeles          # the host's zone by name: canopy's local time (the ranger's crons and daily hour, the history's days)
```

`TZ` is there because Bun takes the time zone from its name. The host's
`/etc/localtime`, mounted into both containers, changes what `date` and sqlite
read but not what Bun reads, since the image's file is a link named `Etc/UTC`.
Without it canopy runs on UTC. canopy hands its `TZ` to every tmux session it
starts (shells, tasks and the ranger), so they get the host's local time too.

`CANOPY_LISTEN` is where docker publishes the port. Leave it unset and canopy
answers on the mini's loopback only, so a missing `.env` never puts it on the
LAN. `DEV_ROOT` is mounted into the container at the same path, so `git` in
the container and VS Code Remote-SSH on the mini both see
`/home/eric/dev/<repo>`. Keep that parity; a different in-container mount path
breaks the VS Code link.

### Where `.env` lives

`DEV_ROOT` is a folder canopy scans and this checkout sits inside it, so a
`.env` kept in the checkout is a file in a repo canopy serves. `GET
/api/repos/raw` hands it to any caller with `operate` (a page, the CLI, a
shell's or a ranger's token), and a shell or a run in the container reads it
by path. On the mini and on De Soto the file is kept outside every folder the
canopy and shells containers mount, and the checkout holds a link to it:

```
mkdir -m 700 ~/.config/canopy-deploy
mv .env ~/.config/canopy-deploy/env
ln -s ~/.config/canopy-deploy/env .env
```

compose on the host follows the link for its own settings, and the move
recreates no container. The secrets container mounts the folder itself, at
the same path, to import the file's keys and keep them as a sink ("Secrets"
below, "canopy's own `.env`"); no other container does. In
the canopy and shells containers the link leads nowhere: a repo read of `.env`
answers 404, and `cat .env` in a shell finds no file. A link whose target a
container could see would be refused as well, since a raw read resolves links
and answers 403 for one that leaves its repo. What each container holds in its
own environment is unchanged, because compose still passes every service the
values its entry names.

Edit the file where it lives. An editor that follows links works through the
checkout's link, but `sed -i` on the link replaces it with a plain file. Keep
backups beside the real file, never in the checkout. A canopy shell cannot
read `.env` any more, so `bun run redeploy` there takes the host's address
from `~/.ssh/canopy_deploy_host`, a line `scripts/redeploy-setup.sh` writes.
Run that script again after changing `CANOPY_LISTEN`.

## Run

```
docker compose up -d --build
```

Then install the unit that brings it back after a reboot (see the gotcha
below for why compose alone does not):

```
sudo cp lib/canopy-backend.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now canopy-backend
```

Reach it from any device on the tailnet at `http://macmini-2018:7850`. The
first load lists your repos; open a shell, start a Claude chat, read a diff. On
a phone the desktop openers are simply absent.

To pick up new canopy code, run `bun run redeploy` in the checkout. On the
Mac it fast-forwards the mini's checkout to the Mac's committed `main` through
the `mac` peer remote and deploys there. A backend's name sends it elsewhere:
`bun run redeploy desoto` deploys the De Soto backend, and `all` each in turn
(see "Deploying the other backends" below). In a canopy shell on the mini it
deploys the mini's own checkout (`--pull` takes the Mac's first) over ssh to
the host, with a key whose `authorized_keys` line runs only
`scripts/redeploy.sh --gate`; `scripts/redeploy-setup.sh` on the mini makes
that key once and writes where a shell dials the host. The compose run is detached and logged under
`~/.cache/canopy-deploy/` (`bun run redeploy log`), `bun run redeploy status`
says what is running, and a deploy that would recreate the shells container
stops unless given `--shells`. A deploy of the commit already running changes
nothing, so compose leaves every container up; `--restart` recreates the
canopy container anyway, and the shells stay. Before an `up` that may recreate
the canopy container, the host asks canopy what it has going (`GET
/api/going`, which answers a caller with no token, as the host is): a run
working or waiting on a prompt, a coordinator between turns with a card queued
or running, a flow working or waiting, a fleet working, and a landing entry
rebasing, in setup, at its gate, running its scenarios or landing. It asks
inside the canopy container (`docker exec canopy-canopy-1 bun -e ...`), not on
the published port: canopy can serve the tunnel while the host has no port
published, which is what a failed bind leaves. A canopy from before that route
answers 404 and is asked through its four lists (`/api/runs`, `/api/flows`,
`/api/fleets`, `/api/landing`) instead. Any of those stops the deploy with
exit 4 and a line for each (its id, repo and what it is doing); wait for them
to finish, or rerun with `--force` to cut them off. `--force` does not stand
in for `--shells`. The check is skipped when the dry run shows the canopy
container staying up and `--restart` is not given. When canopy cannot be
asked, the deploy carries on only if its container is not running (stopped,
restarting in a crash loop, or gone), since then nothing is going. A canopy
whose container is running or paused but that does not answer within 10
seconds stops the deploy with exit 4 too, since nothing says what a restart
would cut off. The host needs `jq` for it. By hand it is the same command as
above; the canopy image rebuilds and its container is replaced. The rsync no longer
carries canopy's checkout, so an uncommitted change on the Mac never reaches
the mini's build, and a dirty checkout on the mini is not fast-forwarded. Config in
the `canopy-config` volume survives, and so do the shells: they are held by
the `shells` container, whose image (the `shells` stage of the Dockerfile,
everything but canopy's code) does not change when canopy's code does, so
compose leaves that container alone. The recreated canopy logs "shells on
tmux (/usr/bin/tmux), n held from before" and every browser's tabs rejoin.

The Dockerfile pins the shared Bun base by digest. Updating that digest is a
planned shells upgrade: it rebuilds the shell tools too and requires
`--shells`. The former floating `oven/bun:1` tag could advance on an ordinary
deploy and cause exit 3 even when no shell source or settings had changed.
Pin the digest the running shells were built on, not upstream's newest: the
Bun version is the `org.opencontainers.image.version` label in
`docker inspect canopy-shells-1`, and Docker Hub's tag for that version gives
the digest. On 2026-11-19 the first pin took 1.4.5, which had landed that
morning, while the shells ran 1.4.4, so the pin itself asked for `--shells`
until it was moved back to 1.4.4. With the build cache intact, the same
digest rebuilds the shells stage to the same image and compose leaves the
container alone.

Two things do drop the shells, and both are visible in the `up` output as
"Container canopy-shells-1 Recreated". A change to the `shells` stage (the
apt line, the user, the claude or codex install, either tmux conf under
`lib/`) rebuilds
that image, and a base image bump (a new digest in the `bun-base` stage) may also move
Debian's tmux, and a tmux client and server of different versions refuse each
other, so after a base bump restart both services in one `up` rather than
canopy alone. Plan either for a moment when nothing is running in a shell.
`docker compose up -d --force-recreate --no-deps canopy` is the crash
rehearsal: canopy alone comes back and the shells stay.

## The runtime: Rust

Every backend's server is `canopy-rs`, from the Cargo workspace in `rust/`
(docs/rust-port.md). It replaced the TypeScript server on 2026-12-06, and
the TypeScript server, CLI and sidecars were deleted the same day, so a
rollback is a git revert and a redeploy. `scripts/canopy-runtime` starts
canopy wherever it is started: the compose canopy service's command, the
Mac's launchd agent (through `scripts/mac-server.sh`), the Mac's two helper
agents and `canopy` on the Mac's PATH (a symlink in `~/.local/bin`). It runs
`rust/target/release/canopy-rs`, says how to build it when it is missing,
and refuses `CANOPY_RUNTIME=bun`. The MCP server a run starts is
`canopy-rs mcp` from the release build (its `mcp.json` names it), and a
shell's on the mini is the `canopy-rs` the canopy service copies beside the
shells' shim. A Mac tenant's launchd agent and the compose registry edit
`canopy tenant` makes go through `scripts/canopy-runtime` too.

- **Compose.** The Dockerfile's `rust-build` stage builds canopy-rs in
  `rust:1.100.1-bookworm` at `/app/rust`, with cache mounts for cargo's
  registry and target folder, so a Rust change rebuilds incrementally (a
  cold build takes several minutes on the mini). The final stage copies the
  binary to `/app/rust/target/release/canopy-rs`. The stage is outside the
  shells lineage, so it never recreates the shells.
- **The Mac.** `mac-server.sh` runs `cargo build --release --locked -p
  canopy-cli` before it starts the server, so a pull that moved `rust/`
  never starts a stale binary (with nothing changed it takes about a
  second). A failed build keeps the binary already there. `scripts/mac-update`
  builds the binary too, and counts a change under `rust/` as server code.
  The plist's PATH lists `~/.bun/bin` before `~/.local/bin`, so
  `mac-server.sh` puts `~/.local/bin` first: a run, a shell or a wake the
  server starts gets the same `canopy` as a terminal.
- **The sidecars.** The `stages` and `coord` services run
  `/app/canopy-stage-runner`, `secrets` runs `/app/canopy-secrets` and
  `coord-proxy` runs `/app/canopy-egress`, all built in the same
  `rust-build` stage and copied into their images under `/app`, root's and
  not writable by the stage user. Each is its image's CMD, and `--health`
  is its health check. The fence check is `/app/canopy-stage-fence-check`.
- **Which one answers.** `/api/about` says `"bun": "rust 0.2.0"`. On the
  Mac, `lsof -nP -iTCP:7850 -sTCP:LISTEN` names the process.

## Host control

Since 2026-10-14 canopy and its shells control the mini the way a canopy running on it directly would: `ssh mini-host` from either container is a shell on the host as `eric`, with Docker (eric is in the `docker` group, so this is root in effect), `systemctl`, `/opt/stacks` and the rest of the home folder. The key is `~/.ssh/canopy_host`, which the containers see through the read-only `~/.ssh` mount. Its `authorized_keys` line carries `from="192.168.48.0/20"` (the `canopy_default` network), so it works from those containers only: not from the stages network, and not from the tailnet or the LAN. `~/.ssh/config` has `Host mini-host` (192.168.48.1, the host's address on that network) and a `canopy_host_known_hosts` file pinned to the host's ed25519 key, since the containers cannot write to `known_hosts`.

To make it again by hand on the mini:

```bash
cd ~/.ssh && ssh-keygen -q -t ed25519 -N "" -C canopy-shells-to-host@mini -f canopy_host
printf 'from="192.168.48.0/20",no-agent-forwarding %s\n' "$(cat canopy_host.pub)" >> authorized_keys
printf '192.168.48.1 %s\n' "$(cut -d' ' -f1,2 /etc/ssh/ssh_host_ed25519_key.pub)" > canopy_host_known_hosts
```

then add the `Host mini-host` block. If Docker ever gives `canopy_default` another subnet, the key stops working until both the `from=` and the `HostName` follow it. To take control away, delete the `authorized_keys` line; `authorized_keys.bak-canopy-host` is the file from before.

### The restart key

The `secrets` service lists the mini's compose projects and restarts one after a rotation through a second, narrower key. `scripts/restart-setup.sh`, run once on the mini from the canopy checkout, makes `~/.config/canopy-restart/{key,key.pub,known_hosts}` and adds one `authorized_keys` line, keeping a copy at `authorized_keys.bak-canopy-restart`:

```
restrict,command="<checkout>/scripts/canopy-restart",from="192.168.48.0/20" ssh-ed25519 … canopy-restart
```

Run the setup script before the first `docker compose up` that carries the mount, or `mkdir -m 700 ~/.config/canopy-restart` as eric first: a missing bind source is made by Docker as root, and the script, running as eric, then cannot write the key into it. The forced command answers two requests and nothing else: `list` and `restart <project>`, for projects whose config files all sit under `/opt/stacks`. It needs `jq` on the host. The compose file mounts the folder read-only at `/restart`, and `redeploy.sh` keeps it 0700. Without the key the service still runs; the page shows why it cannot list projects and offers the copy line only. To take the key away, delete its `authorized_keys` line and the folder. The same subnet caveat as `mini-host` applies to its `from=` and to the pinned `192.168.48.1`.

### The Mac's update key

The Mac's own server (the launchd agent `ca.beric.canopy-server` on :7850) runs from the Mac's checkout, so a deploy to the mini leaves it behind until someone on the Mac pulls, builds and restarts it. A third narrow key lets the mini do that. `scripts/mac-update-setup.sh`, run once on the mini's host (`ssh mini-host`, since canopy's containers mount `~/.ssh` read-only), makes `~/.ssh/canopy_mac_update` and `~/.ssh/canopy_mac_update_host` (the Mac's `user@address` and the name its host key is known under, both read from the `mac-peer` alias) and prints the one line to add on the Mac:

```
restrict,from="<the mini's tailnet IPv4>",command="<the Mac's checkout>/scripts/mac-update" ssh-ed25519 … canopy-mac-update@macmini-2018
```

Then `bun run redeploy mac` from a canopy shell or the mini's host asks the Mac to update to this checkout's HEAD, and `bun run redeploy mac status` asks what it runs. On the Mac itself `bun run redeploy mac` runs the same script with no ssh. `scripts/mac-update` answers `status` and `update [SHA]` and nothing else. An update fetches origin and fast-forwards the Mac's `main` to origin's, refusing when that is not the commit asked for (push first), when the checkout is on another branch, has uncommitted changes to tracked files, or holds commits origin lacks. It runs `bun run build` when the page in `dist/web` was not built from the checkout's commit (the bundle names it), which also catches a checkout peer sync fast-forwarded without building, and `bun install` first when `package.json` or `bun.lock` moved in the pull or the build is of a commit the update did not pull. It then runs `cargo build --release` for the Rust server, which rebuilds only what moved. It restarts the agent only when the code the server loads (`rust/`, `src/`, `bin/`, `lib/`, `spec/`, the package files, `scripts/mac-server.sh` and `scripts/canopy-runtime`; tests aside) differs between the commit the server runs and the new one, or when nothing answers on :7850, and then waits for `/api/about` to name the new commit. A page-only change is served without a restart, because the server reads `dist/web` on each request; its `/api/about` keeps naming the commit it started on. A restart locks the secrets key until `canopy secrets unlock` on the Mac, unless its passphrase is kept in the login Keychain. The update's last line asks the new server (with the CLI's token, for up to 15 seconds) and says whether the key is open, locked or missing.

What the key grants: anyone who can push to `main` on GitHub and use this key can have the Mac build and run that commit. A canopy shell on the mini can already do the same to the mini. `from=` limits the key to the mini's tailnet address. To take the key away, delete its `authorized_keys` line on the Mac; `authorized_keys.bak-canopy-mac-update` is the file from before.

## Previews (the in-app browser)

A repo panel's **preview** section frames the repo's dev server. The dev
server runs in a canopy shell, so it listens on the `shells` container's
loopback; canopy runs in that container's network namespace
(`network_mode: service:shells`), and its process namespace too (`pid:
service:shells`) so it can read which repo each listening process runs in.
Both containers' ports are therefore published on the `shells` service:
7850 for canopy, 7860-7869 for the previews. Each preview gets one of those
ports to itself and canopy proxies it to the dev server's port, websockets
(HMR) included, so a preview is its own origin and the app's absolute paths
work unchanged.

- The first `docker compose up -d` after this layout arrived recreates the
  `shells` container (its ports and network changed), which ends every
  shell once. Pick a quiet moment.
- A preview is plain http on the backend's own port, so it works at the
  tailnet address, not through the Cloudflare tunnel (which carries only
  canopy's port, over https). The section says so there.
- `CANOPY_PREVIEW_PORTS` (default `7860-7869`, `0` for off) sets the pool.
  Change the published range in compose to match.
- Another machine's plain http canopy page (the Mac's loopback one, with
  this backend in its backends list) frames a checkout here at
  `CANOPY_PREVIEW_HOST`, which compose fills from `CANOPY_LISTEN`, the
  tailnet IP the slots are published on. It has to be the IP: `*.ts.net` is
  on the HSTS preload list, so a browser upgrades an http frame on a
  MagicDNS name to https, which the slots do not speak. `/api/ports` hands it
  out as `host`.
- The tunnel's `http://canopy:7850` still resolves: `shells` carries the
  network alias `canopy`.

## A host that is not on the tailnet

Add the sidecar override, which makes a `tailscale/tailscale` container the
tailnet node and joins the shells container (and with it canopy) to its
network. canopy is then reachable as
`http://canopy:7850` (the sidecar's hostname) with no port published on the
host. Put a `TS_AUTHKEY=tskey-auth-…` from the tailscale admin console in
`.env` and run:

```
docker compose -f docker-compose.yml -f docker-compose.sidecar.yml up -d --build
```

## A public name: Cloudflare Tunnel

For a device off the tailnet, the `tunnel` service puts canopy on a public
name (`canopy.beric.ca`) through a Cloudflare Tunnel. cloudflared dials out
to Cloudflare, so nothing new is published on the mini. It sits under the
compose profile `tunnel` and runs only where `.env` turns that on.

**canopy has no login of its own.** Anyone who reaches that hostname gets
every shell, run and git action on the mini. Keep a Cloudflare Access
application on the hostname (Zero Trust → Access → Applications, allowing
only your own email) before the tunnel goes up, and leave it on.

1. In Zero Trust → Networks → Tunnels, create a tunnel (type cloudflared) and
   copy its token. Give it a public hostname, `canopy.beric.ca`, with the
   service `http://canopy:7850`: canopy by its service name on the compose
   network. The ingress lives in the dashboard, not in this repo.
2. Add to `.env`:

   ```
   COMPOSE_PROFILES=tunnel
   TUNNEL_TOKEN=eyJ...
   CANOPY_PUBLIC_ORIGIN=https://canopy.beric.ca
   ```

   `CANOPY_PUBLIC_ORIGIN` is exact: `https://`, the host, no trailing slash.
   canopy only answers `/api` requests for a host other than a local or
   tailnet name when they match it and carry `X-Forwarded-Proto: https`,
   which Cloudflare adds. Without it, the page loads but every API call is
   refused with `Foreign origin`. Invite links are built on it too.
3. `docker compose up -d --build`. `docker compose logs tunnel` should show
   four "Registered tunnel connection" lines.
4. Optional, previews on the public page. That page is https, so it cannot
   frame the preview ports' plain http, and each preview port needs a public
   name of its own: one ingress rule per port, `canopy-p7860.beric.ca` to
   `http://canopy:7860` through `canopy-p7869.beric.ca` to
   `http://canopy:7869`, each with a proxied CNAME to the tunnel, then
   `CANOPY_PREVIEW_PUBLIC=https://canopy-p{slot}.beric.ca` in `.env`. Check
   that the gate covers the new names before a preview runs on them: an
   anonymous `curl https://canopy-p7860.beric.ca/` must answer 401. On
   beric.ca the `*.beric.ca/*` gate route does that, and its `.beric.ca`
   cookie also signs in the framed preview, but only inside a page on
   beric.ca itself: the cookie is `SameSite=Lax`, so a frame under any other
   site (the Mac's `http://127.0.0.1:7850`, a `*.ts.net` address) gets the
   gate's sign-in, and a sign-in there never sticks. The panel uses the
   public names only on such a page.
   canopy reopens the slots it served at its next start (`previews.json` in
   the config dir), so a redeploy cuts a preview name off only while canopy
   is replaced, as it does `canopy.beric.ca`. Before 2026-11-14 a slot stayed
   shut until a panel asked for its preview again, and the tunnel answered
   `dial tcp …:7860: connect: connection refused` meanwhile.

The tunnel publishes no port, so it does not wait for the tailnet the way
canopy does. Its `restart: unless-stopped` brings it back after a reboot, and
`canopy-backend.service` leaves it alone. A redeploy of canopy does not touch
it either. It gets 502s for the moment canopy is being replaced, and that is
all. Error 1033 on the hostname means no cloudflared is connected for the
tunnel: `docker compose ps tunnel` and its logs say why (an empty or revoked
token is the usual one).

If the hostname was served before by a cloudflared on another machine (the
Mac, as `ca.beric.canopy-server`), point the hostname at this tunnel and
stop that one. Two connectors on one tunnel share its traffic, and the
dashboard ingress (`http://canopy:7850`) means nothing on the Mac.

With the sidecar override, canopy shares the `ts` container's network (by way
of the shells container's) and has no name of its own on the compose network: use `http://ts:7850` as the
hostname's service there.

Every browser that comes in through the tunnel reaches canopy from the
cloudflared container's address. Presence tells them apart anyway (it goes
by browser, not by address). The helper auto-pick, which goes by address,
cannot. Pick a helper by name in settings on a device that uses the public
name.

## The desktop openers: canopy helper

A container has no desktop, so the openers run on your own machine through a
helper that dials the backend:

```
canopy helper --backend http://macmini-2018:7850
```

It registers under the machine's hostname with the openers it finds on PATH
(kitty, the `code` CLI, herdr, and on a Mac always Terminal, Finder and the
agent) and keeps the socket up, reconnecting at doubling waits when the
backend restarts. Then, in the browser on that machine, open the settings
popover and pick the helper under "desktop openers"; the pick is saved in that
browser. From then on "open in" and "with claude" in a card's menu, a search
hit, and a workspace's code and kitty buttons all open on that machine, with
the repo reached over ssh as `ssh://$CANOPY_SSH_HOST<path>` (so the ssh alias
in `.env` must resolve on the helper's machine, the same one the VS Code link
uses). A repo added as an ssh source keeps its own host in the locator; the
helper's ssh config has to know that host too. A helper on the backend's own
machine (one dialled in at a loopback address and name, as the Mac's launchd
helper does with `--backend http://127.0.0.1:7850`) is handed the plain path
and needs no `CANOPY_SSH_HOST`. The Mac's plist still sets it, to
`erics-macbook-pro` (its MagicDNS name; Remote Login is on), for a helper on
another machine; that machine's ssh config needs a `Host erics-macbook-pro`
entry with `User ericbaruch`.

Why the pick is by hand: the backend matches a browser to a helper by name,
not by address. Docker's published port hands the container its own gateway
(`192.168.48.1` here) as the source of every connection, so every browser and
every helper look alike to it; the backend reports such an address as shared
and never adopts a helper by it. Where addresses do come through (a backend
run straight on a host, not in a container), a browser with no pick adopts
the one helper at its own address. The settings popover shows the address the
browser is seen as.

`--name` and `--openers kitty,code` override what it registers as and offers;
`CANOPY_BACKEND` stands in for `--backend` when it is an http(s) origin (a
canopy shell sets it to the backend's name, which the helper ignores). On Linux the openers are kitty
(`--detach`, also for the agent, held open), `code`, and `xdg-open` for the
folder; there is no Terminal.app there. Keep it running as a user service: on
a Mac a launchd agent with `/path/to/canopy/scripts/canopy-runtime helper
--backend …` and `KeepAlive` (on the MacBook those are `ca.beric.canopy-helper`
for the mini and `ca.beric.canopy-helper-mac` for the Mac's own server, in
`~/Library/LaunchAgents`, logging to `~/Library/Logs/canopy-helper.log` and
`canopy-helper-mac.log`), on Linux a systemd user unit with `Restart=always`.
Since 2026-12-06 the MacBook's two agents run canopy-rs that way. A
browser with no helper picked still gets the shell, the VS Code link and the
whole in-browser core; the open routes answer 400 saying to run the helper.

## Devices

Every browser profile on the backend is a device: it makes itself an id once
(in localStorage, so a private window is a new device while it lives), names
itself off the user agent ("Mac, Chrome", "Android, Chrome") unless you give it
a name under "this device" in the settings popover, and says both on its event
stream and on every shell socket. The `⌘ n` chip in the top bar counts the
devices on the backend; its popover lists each one with its platform, how long
it has been on, how many windows it has open, and which repos it has a shell in
("in a shell at canopy"). Two windows of one profile are one device.

`GET /api/devices` is the list, `GET /api/terms` lists the held shells with
their `viewers` (the device names with a socket on each), and both broadcast
on the event stream (`devices`, `terms`) whenever they change, so a shell
opened on one device becomes a tab on every other without a reload: in the
strip, or in the repo's panel when it was opened there (the panel opens to
show it). Presence labels; it never authorizes. The id and the name are what
the browser sends, which is fine among one person's devices on a tailnet and
is one more reason nothing here is exposed past it.

## tailchan

[tailchan](../../../homelab/services/tailchan) is the tailnet-only message
broker on the mini (port 7855): channels, DMs, a clipboard channel and a file
drop, with a bash CLI and the homelab `tailchan` skill. canopy uses it in two
ways.

**From a shell.** An agent in a canopy shell runs `tailchan` like one on the
Mac. The CLI is the repo copy under the mounted dev tree, put on PATH by
`~/.claude/shell/bashrc`, and the skill is `~/.claude/skills/tailchan` on the
mini, a symlink into the same tree. Every shell started while canopy knows a
broker runs with `TAILCHAN_AS=<repo>-<4 hex of the shell id>`, so its agent
answers to a name that says where it is; the shells picker shows that handle,
whether it is listening, and a "message" button. The container has no clipboard
tool, so `clip push -` and `clip show` work there and `clip push`/`clip pull`
do not.

**From the UI.** With `TAILCHAN_URL` in `.env` the server keeps a stream open as
`TAILCHAN_HUMAN` and the top bar gets `✉`: conversations, a composer, files,
the clipboard both ways, and who has been around. Messages land in the feed
too. The checkbox at the bottom has canopy post its runs, flows and fleets to
`#canopy` and DM you (a Telegram ping) when a prompt or a gate waits on you.
On a Mac canopy reads the CLI's own `~/.config/tailchan/env`, so it needs
nothing new.

The broker and canopy share the mini, which takes two things on the host,
both done on 2026-09-25: a ufw rule allowing tcp 7855 from canopy's compose
network (192.168.48.0/20; ufw's default only lets 172.16.0.0/12 in), and
`TRUST_NETS=192.168.48.0/20=macmini-2018` in the broker's `.env`, since a
request from the bridge address is not a tailnet address and WhoIs cannot name
it. If the compose network is ever recreated on another subnet, both follow it
(`docker network inspect canopy_default`).

### Asks, presence and guards

An agent's permission prompt, question or guard hit is an *ask* at the
broker, and canopy's `?` chip (top bar, and the agents view's bar) is the
inbox that answers it, beside canopy's own runs on a prompt and workflows at
a gate. Reading asks needs only `TAILCHAN_URL`; answering them, the away
switch, the presence beat and editing guards take an **answer key**, which
each browser holds for itself:

1. Give every device you answer from a secret of its own, in the broker's
   `.env` on the mini: `ANSWER_TOKENS=phone:<secret>,macbook:<secret>`
   (comma-separated `name:secret` pairs). The name is what an answer is
   logged under (`Erics-Phone@phone`), and dropping one pair revokes that
   device alone. Recreate the broker.
2. On each device, open canopy's Settings, paste that device's secret into
   **answer key**, save, and **test key** (one presence beat: "ok" or
   "refused"). The key stays in that browser's storage
   (`canopy.answerKey`); the page sends it to its own backend, as
   `X-Canopy-Answer-Key`, on those four writes only, and canopy passes it to
   the broker as its Bearer token without keeping or logging it.
3. Neither canopy holds a secret: no `TAILCHAN_ANSWER_TOKEN` in this `.env`,
   nothing in the Mac's launchd plist, and never one in
   `~/.config/tailchan/env`, which every agent's CLI reads. A secret in the
   server would answer for anything that can reach it: canopy's API on the
   loopback answers every shell on the machine (each has `CANOPY_API`), and
   on the mini canopy shares the shells' pid namespace as the same user, so
   any agent can read its environment from `/proc`. A deploy that still sets
   `TAILCHAN_ANSWER_TOKEN` should drop it; canopy no longer reads it. Where
   the browser and the agents share a user (the Mac), a determined agent can
   still dig a key out of the browser's storage: the key stops accidents and
   casual prompt-injected tries, not that.
4. On every machine an agent runs on, `tailchan agent install` puts the
   hooks in `~/.claude/settings.json` and `~/.codex/hooks.json`. Codex runs no
   user hook until it is trusted once per machine: open `/hooks` in a codex
   session and trust them (`tailchan agent doctor` checks, and says so).

Without a key the inbox still lists the asks and says to add one in
Settings. How long an ask waits for you depends on presence: typing or
pointing anywhere on a canopy page that holds a key (its shells included)
keeps you `here`, and an ask waits a minute in canopy before it goes back to
the agent's terminal; a quarter hour without makes you `away`, and an ask
then waits half an hour and DMs you (Telegram) a link to
`?view=agents&ask=<id>`. The away switch in the inbox
pins it. An agent in a canopy shell someone typed into within two minutes
keeps its prompt at that terminal (`GET /api/terms/watched`, which the hook
asks). Guards are edited in the agents view's routing tab.

## The incubator

New projects run on the backend that holds the launch root: seeds go to
`<root>/_incubator/<slug>`, the raw inputs and records to
`$CANOPY_CONFIG_DIR/incubator/` (0700, kept after a dismiss under
`.dismissed/`). Only the server that holds the flows lock restores or starts
them; another server on the same config dir lists them read-only and answers
an intake with 503. Two optional settings in the mini's `.env`:

- `CANOPY_VAULT_TOKEN`: a memory gateway token with the `agent` scope,
  minted for canopy alone (`POST /tokens {"name":"canopy-incubator","scopes":["agent"]}`
  with the owner token). Without it there are no vault notes or daily lines.
  `CANOPY_VAULT_URL` overrides `https://mem.beric.ca`.
- `CANOPY_TRANSCRIBE_URL` (the origin of an OpenAI-style server, LiteLLM on
  the mini, for example `http://100.68.139.95:4000`; canopy appends
  `/v1/audio/transcriptions`), `CANOPY_TRANSCRIBE_KEY` and
  `CANOPY_TRANSCRIBE_MODEL` (default `transcribe`). Without a URL a voice
  memo stays raw, marked "not transcribed", and clarify is told.
- `VERCEL_TOKEN` and, for a team that is not the token's own account,
  `VERCEL_SCOPE` (the team's slug). With them, a project that passes its
  accept step gets a private GitHub repo under the `gh` login, a push, a
  Vercel project of its own name and a production deploy, all from
  canopy's own code. Without the token the project parks at deploy with
  "add VERCEL_TOKEN to <backend>'s .env". Make the token at
  vercel.com/account/tokens, scoped to one team kept for incubator
  projects. Before each deploy canopy sets the project's Vercel
  Authentication to protect previews only (`ssoProtection.deploymentType`
  `preview`), on that project alone, never team-wide. The url a project goes
  live on, and the one its smoke GET hits, is the shortest `vercel.app` alias
  the API lists, or the deployment's own hash url when it lists none, and
  Standard Protection keeps a hash url behind Vercel's login. A production
  url still behind a login (password protection, a team policy) answers 401
  and parks the project with that reason. Lift it for that project, then
  resume.
- `FIREBASE_TOKEN` and, optionally, `FIREBASE_LOCATION` (a Firestore
  location id, default `nam5`). With the token, a `vercel+firebase` project
  gets a Firebase project of its own (id from its slug plus six hex
  characters), a default Firestore database at that location and a web app,
  and the web app's config goes into the Vercel project's env before the
  deploy. canopy then deploys the Firestore rules and indexes, and nothing
  else, from a clean clone of what it pushed. Without the token the project
  parks at deploy with "add FIREBASE_TOKEN to <backend>'s .env". Make the
  token with `firebase login:ci` in a real terminal on any machine with the
  CLI (it opens a browser, so it cannot run from a harness), signed in to a
  Google account kept for incubator projects, not your main one. The token
  can create projects on that account, so treat it like the Vercel token.
  firebase-tools 15.32.1 still takes it but warns that `FIREBASE_TOKEN` is
  deprecated in favor of a service account key; the warning goes to stderr,
  not into the `--json` result canopy reads. Check it before bumping the
  pin: a major version that drops the variable breaks this path.
  `firebase-tools` is pinned in the image under `/opt/firebase`, owned by
  root and off the default PATH; compose hands canopy alone
  `CANOPY_FIREBASE_PATH` to find it. Its version and every dependency come
  from `docker/firebase/package.json` and `bun.lock`, installed with
  `--frozen-lockfile`; to move the pin, change the version there, run
  `bun install --lockfile-only` in that folder inside `oven/bun:1`, and
  commit both files.
- `GH_TOKEN` (already in `.env` for the rest of canopy) is also what an
  extend pushes its `new/<slug>` branch with, so it needs contents write on
  the repos you want extended. A fine-grained token limited to some repos is
  fine: before it rebuilds the seed, canopy asks GitHub whether the login
  can push, and a repo it cannot push parks the project with that reason.
  Push rights are not enough: the repo's owner must be the `gh` login
  itself, or an owner listed under `extendOwners` in canopy's
  `config.json` (empty by default), so an employer's or an org's repo the
  token happens to reach is refused. canopy pushes the one branch, never a
  tag or another ref, and opens no pull request. It pushes only after you
  say yes in the inbox: the item lists the commits and files, with any
  change to CI, deploy config, hooks or `package.json` scripts at the top,
  since the push runs the repo's Actions and preview builds with its
  secrets.

canopy reads the vault token, the transcribe key, the Vercel token and the
Firebase token once at start and then deletes all four from its own environment, so no shell, run or tmux server it
starts inherits them. `/proc/<canopy>/environ` still keeps the values the
process started with. The incubator's agents cannot reach it once they run in
the `stages` container (below), which has its own pid namespace; on a backend
that runs them unisolated, they can.
`CANOPY_INCUBATOR_AUTOSTART=0` holds every project queued, for a pause.

## Stages

The incubator's agents and their checks run in the `stages` container, not in
canopy's: no token in its env, its own pid namespace and network
(`stages-net`, 10.250.13.0/24, v4 only, on a host bridge named
`br-canopy-stg`), the seeds under `_incubator/` and nothing else of the
workspace, and its own claude and codex logins. canopy starts processes there
only through the stage runner's socket. The design is
`docs/superpowers/specs/2026-10-02-incubator-token-free-stages-design.md`,
part 3.

The fence is `scripts/stages-fence.sh`. It drops every packet that arrives on
`br-canopy-stg` for a private, tailnet, link-local, multicast or broadcast
address, and every IPv6 packet from it, in the raw table's PREROUTING. That
runs before routing, docker's DNAT and every filter chain, so it covers the
host's own addresses too, and neither ufw, docker nor tailscale's
`ts-forward` can get a packet past it. The internet stays open. Until the
fence is in place the stages network has open outbound to everything the host
can reach, so it goes in before the first `up`.

Setting it up on the mini, once, in one session:

**0. Two things that would undo the fence.** Arch's stock `/etc/nftables.conf`
starts with `flush ruleset`, which would wipe the raw table along with
docker's rules, and ufw with `MANAGE_BUILTINS=yes` flushes the built-in
chains on a reload.

```
systemctl is-enabled nftables.service iptables.service ip6tables.service   # each: disabled (or not-found)
grep MANAGE_BUILTINS /etc/default/ufw                    # MANAGE_BUILTINS=no
```

On Debian the unit is more than its start: `nftables.service` has
`ExecStop=nft flush ruleset`, so `systemctl disable --now nftables.service`
on a host where it is active flushes every table, docker's nat and filter
tables included, and every container loses its way out. The De Soto LXC sat
that way from 2026-11-05 22:37 until the next morning: `curl` from a shell
timed out everywhere while the host answered, `iptables -t nat -S` showed no
MASQUERADE and `nft list tables` only the raw tables. Docker writes its
rules at start and never checks them again, so after the stop,
`systemctl restart docker`. With `"live-restore": true` in
`/etc/docker/daemon.json` (reloadable: write it, then `systemctl reload
docker`) the restart leaves every container and shell running.
`canopy-backend.service` has `Requires=docker.service`, so systemd re-runs
it with the restart and its force-recreate step rebuilds the canopy
container alone: a live run there ends, the shells stay.

**1. Copy the script where only root can change it, and read that copy.**
The checkout is writable by canopy's containers and peer sync, so the file
read and the file installed must be one root-owned copy:

```
sudo install -m 0755 -o root -g root scripts/stages-fence.sh /usr/local/sbin/canopy-stages-fence.new
less /usr/local/sbin/canopy-stages-fence.new
sh /usr/local/sbin/canopy-stages-fence.new   # prints the rules, changes nothing
```

**2. Install the fence** from that copy, then remove it:

```
sudo sh /usr/local/sbin/canopy-stages-fence.new --install
diff /usr/local/sbin/canopy-stages-fence.new /usr/local/sbin/canopy-stages-fence   # only the CHECKOUT line differs
sudo rm /usr/local/sbin/canopy-stages-fence.new
sudo iptables -t raw -S PREROUTING      # eight drops on each of br-canopy-stg and br-canopy-crd, two ACCEPTs above the crd ones and a crd catch-all below them (see "The coordinator")
sudo ip6tables -t raw -S PREROUTING     # the two v6 drops
sudo ufw reload && sudo iptables -t raw -S PREROUTING   # still there
```

`--install` writes a root-owned copy of the script it was run as, read at that
moment, to `/usr/local/sbin/canopy-stages-fence` and the unit
`/etc/systemd/system/canopy-stages-fence.service`, a oneshot that runs the
copy's `--apply`, ordered before `docker.service` and wanted by it. It enables
the unit and runs it. The unit never runs the checkout's script. A copy under
any name but `stages-fence.sh` reads none of the `CANOPY_FENCE_*` test
switches, so the `.new` copy installs the real paths whatever the env holds.
The unit is ordered first but fails open: if its `--apply` fails at boot,
docker still starts stages, unfenced (see "After a reboot" below). The stage
runner then starts nothing: its probe of `CANOPY_FENCE_PROBE` (step 4) gets
an answer, and canopy holds every stage and says "stages unfenced". The rules
need nothing docker makes, since `-i` matches the bridge by name, so they can
go in before the bridge exists. After a change to the script, repeat steps 1
and 2; `--apply` alone adds any missing rule and changes nothing on a rerun.

**3. A `stages-net` from before the bridge name.** One made before
`docker-compose.yml` named the bridge keeps docker's `br-<id>`, and the fence
matches nothing on it. If the network exists (a first deploy has none, and the
inspect says so) and this prints an empty line, remove it:

```
docker network inspect canopy_stages-net -f '{{index .Options "com.docker.network.bridge.name"}}'
docker compose rm -sf stages && docker network rm canopy_stages-net
```

**4. The fence probe, then build and start.** Set the probe target in `.env`:

```
CANOPY_FENCE_PROBE=http://192.168.1.1/
```

It must be a URL past the mini that answers HTTP whenever nothing drops the
packet: the LAN router's page is the usual one. The stage runner probes it at
start and every 5 minutes and starts nothing until a probe times out, which
only the fence makes happen. An answer means the fence is down. A lookup or
certificate failure says nothing either way, and holds the stages too. The
mini's own addresses and the stages bridge gateway will not do: ufw drops
those on INPUT with or without the fence, so their timeout proves nothing.
Unset or empty, every stage waits and the incubator says "stages unfenced"
with "set CANOPY_FENCE_PROBE".

Then build and start with `bun run redeploy`. Before compose runs it makes
the stages' host folders (off `DEV_ROOT` and `HOST_HOME` in `.env`), since
docker would make a missing bind mount as root: a root `.shared` stops canopy
copying a stage's inputs in, and a root login folder keeps the logins out.
`mkdir -p` leaves a folder docker already made alone, so check the owners:

```
stat -c '%U %n' ~/dev/_incubator ~/dev/_incubator/.shared ~/.config/canopy-stages/claude ~/.config/canopy-stages/codex
sudo chown -R "$(id -un):$(id -gn)" <each one that says root>
docker compose exec -u bun stages claude --version
docker compose exec -u bun stages codex --version
```

By hand the folders are
`mkdir -p ~/dev/_incubator/.shared ~/.config/canopy-stages/claude ~/.config/canopy-stages/codex`
and the deploy is `docker compose build stages canopy && docker compose up -d`,
which leaves out the commit stamp and the shells guard that redeploy adds.

canopy `depends_on` stages being healthy, so a broken stages image keeps
canopy down too. If canopy does not come up after a deploy, the first look is
`docker compose ps` and `docker compose logs stages`. The health page's
"stage runner" check goes down when the runner has not answered within a
minute of canopy's start, and when it answers but can start neither claude
nor codex; in the second case queued projects wait with the same words.

In the stages image claude and codex are root's, under `/opt/stage-tools`,
and the PATH holds root-owned folders only, so no stage can change what a
later one runs; the build fails if that is not so. claude does not update
itself there (`DISABLE_AUTOUPDATER=1`): a rebuild of stages is the update,
and the install layer only rebuilds when `TOOLS_AT` in the Dockerfile changes.
That also recreates the shells, so deploy it with `--shells`.
Before every start the stage runner also reads the stages' claude settings
(`settings.json` and `settings.local.json` in
`~/.config/canopy-stages/claude`) and codex config (`config.toml` in
`~/.config/canopy-stages/codex`) and refuses while either holds a key off
its short list, since a stage could have written hooks, an env, an MCP
server or a model provider there for every later stage. The step fails with
the file and the key; remove the key by hand, then retry the step:

```
cat ~/.config/canopy-stages/claude/settings.json ~/.config/canopy-stages/codex/config.toml
```

claude may keep `$schema`, `model`, `theme` and `tui`; codex may keep `model`,
`model_reasoning_effort`, `model_reasoning_summary`, `model_verbosity`,
`personality`, `service_tier`, `preferred_auth_method` and the `[notice]`
table.

**5. The bridge.** `ip -br link show br-canopy-stg` on the host shows it.
Without it the fence has nothing to match: go back to step 3.

**6. DNS, then the fence check.** docker's resolver forwards the container's
queries from inside its namespace, through the fenced bridge, so the stages
service uses public servers (`dns:` in compose). Check what it forwards to:

```
docker compose exec stages cat /etc/resolv.conf   # "# ExtServers:" names 1.1.1.1 and 9.9.9.9, nothing private
```

Then the fence check, inside stages:

```
docker compose exec -e CANOPY_FENCE_TAILNET_IP=$(tailscale ip -4) \
  -e CANOPY_FENCE_LAN_IP=192.168.1.1 stages /app/canopy-stage-fence-check
```

Every line should say `ok`. Only a timeout counts as blocked, since the fence
drops and never answers. canopy itself makes the same test on one target
before it runs any stage: the stage runner holds every spawn until its probe
of `CANOPY_FENCE_PROBE` (step 4) times out, and again from any probe that gets
an answer. This check is still worth running, since that probe covers one
target and a fence that drops it while letting something else through would
pass it. Any answer, or a refused or reset connection, means a
packet reached a host and counts as open, and a lookup or certificate failure
is an error. A target with nothing listening still says `BAD` without the
fence, except where ufw drops the packet on INPUT, which also ends in a
timeout: the bridge gateway and :7855 on the mini's own address read `ok` from
stages with or without the fence. The `iptables -t raw -S` listing in step 2
is what shows the fence there. For the LAN, name a host on the LAN (the
router, 192.168.1.1, or the NAS). The same check from canopy's container,
which is not fenced, is the control that gives the targets meaning: each
target stages should not reach should say `BAD` there (it answers, or refuses,
from a subnet ufw lets in), or an `ok` for it in stages proves nothing:

```
docker compose exec -e CANOPY_FENCE_TAILNET_IP=$(tailscale ip -4) \
  -e CANOPY_FENCE_LAN_IP=192.168.1.1 canopy /app/canopy-stage-fence-check
```

The mini's own tailnet address tests the drop ahead of docker's DNAT. Run the
stages check once more with `CANOPY_FENCE_TAILNET_IP` set to another node,
the Mac (`tailscale status` shows its address): that probe would leave through
`tailscale0`, so it is the one that shows the tailnet part of the fence
holding.
An asleep Mac times out too, so run the control check from canopy with the
Mac's address as well: its line there has to say `BAD` (the Mac answering),
or the `ok` in stages proves nothing.

**7. The logins**, in a real terminal on the mini (they are interactive).

claude signs in one of two ways. Prefer the token.

- **A token** (lasts a year). `bun run stage-token` in a real terminal does
  it in one command. It runs `claude setup-token`, waits for "Authorize" in
  the browser, shows a placeholder where claude prints the token, checks the
  token with one `claude -p` turn, and saves it over ssh as
  `~/.config/canopy-stages/claude/oauth-token.txt` on the host, mode 600. It
  takes a backend (`mini`, `desoto`, or `here` on the host itself) and a
  login (`stages`, `coord`, or `all`), in either order. With neither it is
  the mini's stages from a Mac and this host's anywhere else. The backends
  are the redeploy script's (`CANOPY_DEPLOY_TARGETS`). A host with no such
  folder is refused before any token is made, and a token Anthropic does not
  take is never saved. By hand it is the same three steps: run
  `claude setup-token`, approve it, and save the one line it prints as that
  file, owned by you. `claude setup-token` alone saves nothing; it only
  prints. Nothing restarts: the runner reads the file at each hello
  (every 15 seconds) and each time it starts claude. It hands the token to a
  stage's claude as `CLAUDE_CODE_OAUTH_TOKEN` and to nothing else it starts,
  and a token wins over any `/login` in the same folder, a good one too, so
  a token that Anthropic stops taking fails every stage until the file is
  replaced or deleted. The file must
  be a plain file with one name: the runner will not follow a link. It is
  not in `.env` and not in compose, which name no secret for stages. A
  stage's own commands can still read it, as they can read a login file, so
  mint one for the stages alone: it can then be revoked at claude.ai without
  touching the host's login. Never copy the host's token in.
- **A `/login`** in the container, as below. It lapses about 30 days after
  it is made, used or not: a refresh renews the access token and leaves the
  login's own end date where it was. When it lapses claude empties both
  tokens in `.credentials.json` and every stage answers "OAuth session
  expired".

The runner's hello says which one it holds and whether it still does, never
the token. The health page's "stages' claude login" check reads "signed in
with a token" or "logged in until <day>", and goes down on the day a login
lapses with what to do. While it is down, a queued project whose stages run
claude waits with the same words on its card and on the incubator's bar,
spends no run, and starts on its own at the first hello that says the login
is back.

The file cannot say whether Anthropic still takes the login: a token
revoked at claude.ai, or a copied login whose source refreshed first, reads
well on file. So the runner also checks it with Anthropic: one `claude -p`
turn on haiku, as a stage's claude signs in, once the fence is confirmed,
then at most once a day while the login on file stays the same. A refused
or failed check is tried again after an hour, and a new token or a new
`/login` is checked at its first hello. The health check then reads
"signed in with a token; Anthropic took it on <day>". A refusal puts it
down with claude's own words and the same fix, and holds the queue as a
dead login does. A check that could not run (the network, a timeout) says
so after the login's word and holds nothing. The check never sends the
token: only its word and day are in the hello. The coordinator's runner
checks its own login the same way. A runner from an image older than the
check says nothing of one, and a stage that meets a refused login parks
with claude's words as before.

The stages container runs as root (the stage runner drops each stage to
`bun`), so every exec that acts as a stage names the user. For a `/login`,
first claude, then check where it put its account file:

```
docker compose exec -u bun -it stages claude              # then /login
docker compose exec stages ls -la /home/bun/.stage-claude/.claude.json   # should be there
docker compose exec stages ls -la /home/bun/.claude.json                 # should not
```

With `CLAUDE_CONFIG_DIR` set to `/home/bun/.stage-claude` (the image sets it)
the file belongs inside that folder, which is the mounted
`~/.config/canopy-stages/claude`. If it landed at `/home/bun/.claude.json`
instead, it sits in the home's tmpfs and the next restart of stages loses it,
with the login. Then `touch ~/.config/canopy-stages/claude.json` on the host
(a missing file would be made as a folder), add
`${HOST_HOME:-/home/eric}/.config/canopy-stages/claude.json:/home/bun/.claude.json`
to the stages service's volumes, `docker compose up -d stages`, and log in
again. Then codex:

```
docker compose exec -u bun -it stages codex login --device-auth
```

If OpenAI's page refuses the device code, the account has device code sign-in
off: see "Codex" below for the way that needs no setting.

**After a reboot**, check that the fence came up before docker. The unit is
only ordered ahead of `docker.service`, so if its `--apply` fails, docker
still starts stages, unfenced:

```
systemctl is-active canopy-stages-fence   # active
sudo iptables -t raw -S PREROUTING        # the drops
```

If the unit failed, the incubator says "stages unfenced" and nothing runs
until the fence is back and the next probe, within 5 minutes, times out.

**8. The incubator word.** The projects heading in the manager's overview
should now say "stages isolated". "stages unfenced" means the runner answers but its probe got
through, failed, or has no target: its title says which.

### Hardening (amendment 4)

The design is amendment 4 of
`docs/superpowers/specs/2026-10-01-incubator-design.md`. What changes on the
mini:

- canopy runs no git in a seed. Every git call it makes there (a card's
  status, its commit after scout, the ship's bundle, a mirror sync) runs in
  the stages container through the runner, as the stage user. While the
  runner is away a seed card keeps its last status and canopy's commit
  waits; nothing falls back.
- A seed is busy only while its own stage is, so one sprout's long build no
  longer holds the other sprout.
- The peer gate serves a seed from canopy's mirror at
  `~/dev/.canopy-mirrors/<slug>/.git`, never from the seed, and seeds leave
  the mini's own peer pass. A peer still reads the mini's seeds, at most one
  activity pass behind; a commit made to a peer's copy of a seed stays there.
- The stage runner runs as root and drops every child to `bun` with no
  groups. Its socket folder is `root:7850 0750`, and canopy holds gid 7850
  through `group_add`. No group by that name has to exist on the host.
- The stages container is read-only. The stage user's home and `/tmp` are
  tmpfs, so whatever a stage leaves there ends when stages restarts.

The deploy, once this is on main:

**1. Pick the caller gid.** On the mini, both of these should print
nothing; if either prints a line, put a free gid in `.env` as
`STAGECALLER_GID=<gid>` (it must not be `HOST_GID`):

```
getent group 7850
grep -E '^(HOST_GID|STAGECALLER_GID)=7850' ~/dev/dev-tools/canopy/.env
```

**2. Deploy** with `bun run redeploy`, from the Mac or the mini, as usual.
It rebuilds both images; compose recreates stages for the read-only change
and canopy for the group. Nothing here needs sudo: the runner sets the
socket folder's owner and mode itself at every start, so the `stage-sock`
volume made before (owned by `bun`) needs no hand fix, and canopy makes
`.canopy-mirrors` as the host user.

**3. Check the runner and the socket:**

```
docker compose exec stages ps -eo user,group,args | grep stage-runner
                                        # root root /app/canopy-stage-runner
docker compose exec stages ls -ldn /run/canopy-stage /run/canopy-stage/runner.sock
                                        # drwxr-x--- 0 7850 and srw-rw---- 0 7850
docker compose exec canopy id           # groups=... includes 7850
docker compose exec -u bun stages ls /run/canopy-stage
                                        # Permission denied: a stage cannot reach the socket
docker compose logs stages | grep 'stages run as'
                                        # stages run as 1000:1000 with no groups; the socket is for group 7850 alone
```

**4. Check what a stage can write:**

```
docker compose exec -u bun stages sh -c 'touch /opt/x; touch /usr/local/bin/x; touch ~/ok && echo home ok; touch /tmp/ok && echo tmp ok'
                                        # two "Read-only file system", then home ok and tmp ok
docker compose exec -u bun stages sh -c 'cp /bin/true /tmp/t && /tmp/t && cp /bin/true ~/t && ~/t && echo exec ok'
                                        # exec ok: both tmpfs take exec, which bun create and bunx need
docker compose exec stages ls -la /home/bun/.stage-claude/.claude.json /home/bun/.stage-codex
                                        # the logins are still there (they are mounts, not the tmpfs)
```

If a login is gone, redo step 7 above.

**5. Check the incubator.** The projects heading in the manager's overview
says "stages isolated", and each seed's card shows its status. Start a sprout, or wait for a running
one's next stage, and during it:

```
docker compose exec stages ps -eo user,group,supgrp,args | grep -E 'claude|codex'
                                        # bun bun - ... : the stage user, no supplementary group
```

**6. Check the mirrors and the gate.** After one activity pass (a minute or
so after start):

```
ls ~/dev/.canopy-mirrors
git -C ~/dev/.canopy-mirrors/<slug>/.git log -1 --oneline   # the seed's HEAD
```

Then, on the Mac, a fetch of that seed from the mini goes through the gate
to the mirror:

```
git -C ~/dev/_incubator/<slug> fetch mini && git -C ~/dev/_incubator/<slug> rev-parse mini/main
```

The sha matches the mini's `git -C ~/dev/_incubator/<slug> rev-parse main`.
A seed that has no mirror yet answers "canopy has no mirror of this seed
yet" until the next pass makes one.

**Back out** by redeploying the commit before the merge. The mirrors folder
can stay; nothing reads it then.

**A Mac backend** has no stages container. It runs the incubator only with
`CANOPY_INCUBATOR_UNISOLATED=1`, which gives up all of part 3: stages run as
canopy, in its pid namespace and network. Parts 1 and 2 still hold.

## The coordinator

A `coordinate` run (FR-010, `docs/superpowers/specs/2026-10-16-coordinator-design.md`)
is a chat that proposes branch runs through canopy's API. It runs only in the
`coord` container, never in canopy's and never on the Mac: a backend without
`CANOPY_COORD_SOCKET` refuses the action with 409, and `/api/about` says
`coordinator: false` so the UI hides it. It also runs only while
`CANOPY_CALLERS=enforce`: its agent runs with its permissions bypassed, and in
`log` or `off` nothing would stop it calling any route, so outside enforce the
action is refused with 409 and `/api/about` says `coordinator: false` too.

`coord` is a second stage runner from the stages image. What sets it apart
from `stages`:

- its root is `~/.local/share/canopy-coord/seeds`, where canopy makes a 0700
  folder per run (`<seeds>/<run id>`), starts the run there, and removes the
  folder when the run ends or is deleted; it mounts
  nothing of the workspace, the incubator or `.shared`;
- its own claude and codex logins, `~/.config/canopy-coord/claude` and
  `~/.config/canopy-coord/codex`, never the stages' or the host's;
- `CANOPY_STAGE_PASS_ENV=CANOPY_API,CANOPY_TOKEN`, so the run gets the address
  it calls canopy at and a `coordinator` token bound to its run (read and
  plan, nothing more). The runner refuses to start on any other name there;
- the network `coord-net` (10.250.14.0/24, v4 only, gateway 10.250.14.1) on
  the host bridge `br-canopy-crd`, with the stages' public `dns:`, which the
  fence drops (below): the container has no DNS;
- `CANOPY_STAGE_PROXY=http://10.250.14.1:3128`: the runner hands each child
  `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY` (both cases, `NO_PROXY` the
  gateway and loopback) pointing at the egress proxy, with
  `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1` and `DISABLE_AUTOUPDATER=1`.
  The container's own env does not carry the proxy names: the runner's
  fetch follows `HTTP_PROXY`, so its fence probe would reach the proxy, get
  an answer and read the fence as down. A value that is not
  `http://<IPv4>:<port>` stops the runner at start.

The fence (`scripts/stages-fence.sh`, the same script and unit as the
stages') drops the same ranges on `br-canopy-crd`, lets two things through
ahead of them, and drops everything else from that bridge after them, the
public internet and DNS included (`-i br-canopy-crd -j DROP`, appended at
the bottom of the chain). The two: TCP to 10.250.14.1:7850, canopy, and TCP
to 10.250.14.1:3128, the egress proxy (below). The shells publish 7850 onto
the coordinator's own listener (`10.250.14.1:7850:${CANOPY_COORD_PORT:-7859}`
beside the tailnet one, which stays on canopy's main port) without joining
`coord-net`, since a second network on the shells could move canopy's default
route behind the fence. The reply goes out through host routing, not into the
bridge. canopy's origin gate lets that exact host through, from
`CANOPY_COORD_API`, on the coordinator's listener alone, since 10.250.14.1 is
neither a local nor a tailnet name.

**The egress proxy.** `coord-proxy` (canopy-egress in `rust/crates/`, the
Dockerfile's `egress` target: one binary, as the bun user, read-only,
no capabilities, no mounts) is an HTTPS CONNECT proxy on a network of its
own, `egress-net` (10.250.15.0/24, bridge `br-canopy-egr`), with its port
published on 10.250.14.1:3128 alone. It tunnels `CONNECT <name>:443` for
exactly `api.anthropic.com`, `console.anthropic.com`,
`statsig.anthropic.com`, `claude.ai` and `platform.claude.com`
(`ALLOWED_HOSTS` in canopy-egress's `allow.rs`), and answers anything else with
a refusal: another method 405, another port, an address in place of a name
or a name off the list 403. It resolves the name itself, refuses (403) when
any address it got is private, loopback, tailnet, link-local, reserved or
multicast, and dials the address it checked, so a second lookup cannot
rebind the name. TLS runs end to end; the proxy reads nothing past the
CONNECT head. It holds at most 64 connections, gives a head 10 s and a
connect 10 s, and closes a tunnel idle for 10 minutes. Each refusal is
logged once per host (`docker compose logs coord-proxy`), so a name claude
turns out to need shows up there; add it to `ALLOWED_HOSTS` and redeploy.

What this does not close: claude's own traffic goes to api.anthropic.com,
and so would a request made with someone else's API key. A prompt
injection that gets the coordinator to call the API with a key of its
choosing can still post what it read to that account. A host allowlist
cannot tell the two apart; the coordinator's token reads and plans and
nothing more, which bounds what there is to read.

**No profile, on purpose.** The shells' bind on 10.250.14.1 needs the bridge,
and so does `coord-proxy`'s, and the bridge exists only once a service on
`coord-net` is part of an `up`. A profile cannot take a port off the
shells, so `coord` under a profile would leave an `up` without it unable to
start the shells. `coord` therefore always
runs. Without the `.env` names below it starts nothing: canopy never connects
to it, and its runner refuses every spawn until its fence probe times out.
Bring the stack up with a plain `docker compose up -d` (or `bun run
redeploy`), not `up` on a list of services that leaves `coord` out, on a host
where the network does not exist yet.

Setting it up on the mini, once:

**1. The host folders.** `bun run redeploy` makes them before compose runs,
the same as the stages', since docker would make a missing one as root. By
hand:

```
mkdir -p ~/.local/share/canopy-coord/seeds ~/.config/canopy-coord/claude ~/.config/canopy-coord/codex
chmod 700 ~/.local/share/canopy-coord/seeds
stat -c '%U %n' ~/.local/share/canopy-coord/seeds ~/.config/canopy-coord/claude ~/.config/canopy-coord/codex   # all yours, none root
```

**2. The claude login.** Prefer a token of the coordinator's own:
`bun run stage-token mini coord` from the Mac (`here coord` on the host)
mints one and saves it as `~/.config/canopy-coord/claude/oauth-token.txt` on
the host, mode 600. By hand, run `claude setup-token` in a real terminal and
save the one line it prints as that file. The
coordinator's runner reads it the way the stages' runner reads theirs
(Stages, step 7), so nothing restarts. It lasts a year, it is not the
stages' token (a stage's commands can read theirs), and nothing has to be
copied. The health page's "coordinator's claude login" check says which
login the runner holds, when a `/login` lapses, and what the runner's daily
check with Anthropic said of it (through the egress proxy, as the
coordinator's claude reaches Anthropic).

Without a token, seed a login from the stages' `/login`, copying only the
account files, never the whole folder: a stage can write the stages' folder,
and a hook planted there would run inside the coordinator. A copy lapses on
the same day as the login it was copied from, about 30 days after that one
was made.

```
install -m 0600 ~/.config/canopy-stages/claude/.credentials.json ~/.config/canopy-coord/claude/.credentials.json
f=~/.config/canopy-stages/claude/.claude.json; [ -f "$f" ] && install -m 0600 "$f" ~/.config/canopy-coord/claude/.claude.json
```

Where the stages' account file sits at `~/.config/canopy-stages/claude.json`
instead (the stages' step 7 fallback), copy the credentials alone and log in
once inside `coord` as below.

Two copies of one Max login each refresh on their own, and when the refresh
token rotates, the first to refresh can leave the other's copy invalid. If
the coordinator (or the stages) starts saying the login expired, log in
again inside `coord`, in a real terminal (it is interactive):

```
docker compose exec -u bun -it -e HTTPS_PROXY=http://10.250.14.1:3128 -e NO_PROXY=10.250.14.1 coord claude   # then /login
```

The `-e` names matter: an exec gets the container's env, which has no
proxy, and the fence drops everything else.

**3. The `.env` names:**

```
CANOPY_CALLERS=enforce
CANOPY_COORD_SOCKET=/run/canopy-coord/runner.sock
CANOPY_COORD_API=http://10.250.14.1:7850
CANOPY_COORD_PORT=7859
```

`CANOPY_CALLERS=enforce` is already there on the mini ("Callers and
tokens"); without it no coordinator starts. `CANOPY_COORD_PORT` is the
coordinator's lane: canopy opens a second listener on that port inside the
container, and the shells publish 10.250.14.1:7850 onto it, so a call from
`coord` lands there and nowhere else. `CANOPY_COORD_API` keeps the address
the coordinator dials, 10.250.14.1:7850; only the container port behind it
changes. A GET is the `read` right unless the table files it otherwise, and
a coordinator's token holds `read`, so without the lane the agent in `coord`
could read everything any token reads: every live run's steps through
`GET /api/runs`, the notes, the event stream. On the coordinator's listener a
call must carry a coordinator's token and may only `GET /api/about`,
`/api/tree`, `/api/runs`, `/api/landing`, `/api/loadouts` and
`/api/coordinator/workflows` and `POST /api/coordinator/plan`, the reads
the brief names and the plan. Anything
else there is a 403, `/api/about` with no token included, and the listener
serves no event stream, socket, static file or Library. A coordinator's
token keeps to the same list on canopy's main port too. Unset, or not a
port, no listener starts and no coordinator either, and canopy's log says
why; so does a port the listener cannot take.

The lane holds by which socket a call came in on, which nothing inside
`coord` can forge. An earlier version matched the source address against
`CANOPY_COORD_NET` (coord-net, 10.250.14.0/24), and it never engaged on the
mini: docker's userland proxy (`docker-proxy`, docker 29.7.2) carries the
published port and hands canopy the shells network's gateway, 192.168.48.1,
for every client, so a tokenless `GET /api/about` from `coord` answered 200
and every tokenless read was open from the coordinator's sandbox. Turning
the userland proxy off is host-wide, and a Host header check is the
coordinator's to forge, so the listener replaced both. `CANOPY_COORD_NET` is
gone; drop it from `.env`.

`CANOPY_FENCE_PROBE` (the stages' step 4) is the coordinator runner's probe
target too, and needs nothing new: the LAN router is past the fence from
either bridge.

**4. The fence.** Install the updated script as the stages' steps 1 and 2 do,
as root, from a root-owned copy:

```
sudo install -m 0755 -o root -g root scripts/stages-fence.sh /usr/local/sbin/canopy-stages-fence.new
less /usr/local/sbin/canopy-stages-fence.new
sudo sh /usr/local/sbin/canopy-stages-fence.new --install
sudo rm /usr/local/sbin/canopy-stages-fence.new
sudo iptables -t raw -S PREROUTING | grep br-canopy-crd   # the two ACCEPTs for 10.250.14.1/32 (ports 3128 and 7850) first, then the eight drops, the two "! -i" drops, and "-i br-canopy-crd -j DROP" last
sudo iptables -t raw -S PREROUTING | grep 10.250.14.1     # for each port, the -i lo ACCEPT above its "! -i br-canopy-crd" DROP, and the bridge's ACCEPT
sudo ip6tables -t raw -S PREROUTING | grep br-canopy-crd  # one drop
```

The rules match the bridge by name, so they can go in before it exists. A
rerun of `--apply` puts both ACCEPTs back on top if a drop was put back
above either. On a host the earlier fence covers, `--apply` adds the
proxy's rules at the top and the catch-all at the bottom and moves nothing,
so canopy's port never drops out.

**The fence and the deploy go together.** The catch-all takes the
coordinator off the internet until the deploy that brings up `coord-proxy`
and gives `coord` its `CANOPY_STAGE_PROXY`; a deploy before the fence leaves
`coord` sending its claude to 10.250.14.1:3128, which the earlier fence
drops (10.0.0.0/8). Either way the coordinator is down between the two,
so do both back to back with no `coordinate` run going. Fence first: on its
own it only takes away, and the deploy right after it gives back the one
way out.

The published address 10.250.14.1:7850 is the host's own, and Linux takes a
packet for any of its addresses on any interface, while docker's DNAT for
the port matches anything not from the shells' bridge. So without more, a
LAN machine with a route to 10.250.14.0/24 through the mini would reach
canopy there. The fence drops TCP to 10.250.14.1:7850 from every interface
but `br-canopy-crd` and loopback (`! -i br-canopy-crd ... -j DROP`, with a
`-i lo` ACCEPT kept above it, since a rule takes one `-i`). Check it from
another LAN machine:

```
sudo ip route add 10.250.14.1/32 via <the mini's LAN address>   # on that machine, for the check only
curl -sS -m 5 http://10.250.14.1:7850/api/about                 # times out
curl -sS -m 5 -x http://10.250.14.1:3128 https://api.anthropic.com/   # times out too
sudo ip route del 10.250.14.1/32
```

**5. Deploy.** The deploy that adds `coord-proxy` (with the fence of step
4) changes nothing on the shells, so it needs no `--shells`: compose builds
the `egress` image and starts `coord-proxy`, and recreates `coord` and
`stages`, whose image carries the changed stage runner. An incubator stage
running then ends, so deploy while none is. Nothing else on the mini may hold 3128 on all addresses (`ss -ltn |
grep ':3128 '` is empty first). The first deploy with `coord` adds a port to the shells, so
it recreates the shells container and ends every shell; `bun run redeploy`
stops with exit 3 without `--shells`. The deploy that moves the
10.250.14.1:7850 mapping from container port 7850 to the coordinator's
listener recreates the shells the same way, and until it does, `coord`
still reaches canopy's main listener, where a call with no token gets what
the main listener gives one. When nothing needs the
shells:

```
bun run redeploy --shells --restart
```

Later deploys need neither flag for the coordinator. `ip -br addr show
br-canopy-crd` shows the bridge with 10.250.14.1, and `bun run redeploy
status` lists `canopy-coord-1` and `canopy-coord-proxy-1`.

**6. Check the fence and the lane from inside `coord`.** canopy's port on
the gateway answers, with the lane's refusal, and nothing else private does:

```
docker compose exec coord curl -sS -m 5 http://10.250.14.1:7850/api/about   # 403 {"error":"a call on the coordinator's listener needs a coordinator's token"}
docker compose exec coord curl -sS -m 5 http://192.168.1.1/                 # curl: (28) timed out
docker compose exec coord curl -sS -m 5 http://10.250.14.1:7851/            # times out: only 7850 is let through
docker compose exec coord curl -sS -m 5 "http://$(tailscale ip -4):7850/"   # times out
docker compose exec coord curl -sS -m 5 https://example.com/                 # times out: no internet past the proxy (and no DNS)
docker compose exec coord curl -sS -m 5 --noproxy '*' https://api.anthropic.com/   # times out, Anthropic included
docker compose exec coord getent hosts example.com                           # nothing, after a wait: no DNS
docker compose exec coord curl -sS -m 8 -x http://10.250.14.1:3128 -o /dev/null -w '%{http_code}\n' https://api.anthropic.com/   # a status code (404): through the proxy
docker compose exec coord curl -sS -m 5 -x http://10.250.14.1:3128 https://example.com/             # CONNECT tunnel failed, response 403
docker compose exec coord curl -sS -m 5 -x http://10.250.14.1:3128 http://example.com/              # 405: CONNECT only
docker compose logs coord-proxy | grep refused                              # example.com and GET, once each
```

The exec has no proxy in its env (only the runner's children do), so the
checks through the proxy name it with `-x`. To see the env a child gets,
start a coordinator and read `/proc/<claude pid>/environ` as `-u bun`
(`HTTPS_PROXY`, `NO_PROXY`, never print the token). Claude's own calls to
canopy go direct: `NO_PROXY` names 10.250.14.1. A proxy check that times
out is the 3128 ACCEPT missing (step 4) or a host firewall in the way of
the published port, as with 7850 below; `docker compose ps coord-proxy`
says whether the proxy is up and healthy.

The first answering and the second timing out is the pair that matters. A
first that times out is the ACCEPT missing or below a drop (step 4), or a
host firewall in the way of the published port. A second that answers is
the fence down: the coordinator's runner then starts nothing, since its own
probe gets the same answer.

The first must be the 403. JSON with `"coordinator":true` instead means
the call reached canopy's main listener: the shells still carry the old
mapping onto container port 7850 (step 5 did not recreate them), or
`CANOPY_COORD_PORT` in `.env` differs from what the shells were created
with. A connection refused or reset means nothing listens on the
coordinator's port: `CANOPY_COORD_PORT` unset or not a port, or the listener
could not take it. Look with:

```
docker port canopy-shells-1 7859    # 10.250.14.1:7850, and nothing on 7850 names 10.250.14.1
docker compose logs canopy | grep -E "coordinator: its listener|coordinator's listener|coordinator lane refused|CANOPY_COORD_PORT"
canopy auth status                  # the refused count goes up by one for each lane refusal
```

`coordinator: its listener is on 0.0.0.0:7859` is the listener up, and
`coordinator lane refused none GET /api/about from <addr>` is the lane
working, said once for each kind, method and path. The address there is
whatever docker hands canopy (192.168.48.1 behind the userland proxy) and
decides nothing.

**Back out of the proxy** by reverting the commit that added it and
installing that fence (step 4) with its deploy: the earlier fence has no
catch-all. Removing the catch-all alone (`sudo iptables -t raw -D
PREROUTING -i br-canopy-crd -j DROP`) gives `coord` the open internet again
until the unit's next `--apply` puts it back.

**Back out** by emptying `CANOPY_COORD_SOCKET` and `CANOPY_COORD_API` and
`bun run redeploy --restart`: canopy refuses `coordinate` again, and `coord`
idles. With no runner set up canopy opens no coordinator's listener, so
10.250.14.1:7850 has nothing behind it and `coord` stays unable to read
through canopy while it idles. Keep `CANOPY_COORD_PORT` and the shells'
mapping as they are; moving the mapping back onto 7850 would hand `coord`
the main listener.

## The kit

The kit knows the `canopy` MCP server and writes `canopy mcp` for Claude and
Codex on backend machines without a manifest entry. Its first deploy needs
`redeploy --shells` to install the launcher in the shells image; later
server changes refresh the shared bundle without restarting shells. As with
the MCP mounts below, `redeploy` exits 3 until that first shell restart is
explicitly allowed.

The kit links one set of skills into every agent's folder on every machine
(`docs/superpowers/specs/2026-10-14-kit-design.md`, "The kit" in
`docs/architecture.md`). On the mini the `canopy` service reads and writes
`~/.claude`, `~/.codex` and `~/.hermes` through its `/home/bun` mounts.
`~/.hermes` must exist on the host before `compose up`, or docker creates it
as root and Hermes can no longer write there:

```bash
ssh macmini-ts 'mkdir -p ~/.hermes/skills'
```

The mini needs a one-time setup before the kit can manage it. As of
2026-10-14 these steps are written but not yet run. Update this section with
what actually happened when they are.

1. A read-only deploy key, so the mini can fetch dotclaude (it has no GitHub
   login):

   ```bash
   ssh macmini-ts 'ssh-keygen -q -t ed25519 -N "" -C "macmini-2018 dotclaude read" -f ~/.ssh/dotclaude_read && cat ~/.ssh/dotclaude_read.pub' > /tmp/claude-501/dotclaude_read.pub
   gh repo deploy-key add /tmp/claude-501/dotclaude_read.pub -R eric-M3Max/dotclaude --title "macmini-2018 read"
   ```

   plus a `Host github-dotclaude` entry in the mini's `~/.ssh/config`
   (`HostName github.com`, `User git`, `IdentityFile ~/.ssh/dotclaude_read`,
   `IdentitiesOnly yes`). `git ls-remote git@github-dotclaude:eric-M3Max/dotclaude.git HEAD`
   prints one hash when it works.

2. The mini's `~/.claude` becomes a sparse dotclaude checkout that leaves out
   `settings.json`, `settings.local.json` and `skills/omarchy/`, so the mini
   keeps its own settings and Omarchy's skill link. Rehearse on a copy first,
   then convert after a backup to `~/.claude.pre-kit-<date>`:

   ```bash
   cd ~/.claude
   git init -q -b main
   git remote add origin git@github-dotclaude:eric-M3Max/dotclaude.git
   git config core.sparseCheckout true
   git config sparse.expectFilesOutsideOfPatterns true
   git sparse-checkout set --no-cone "/*" "!/settings.json" "!/settings.local.json" "!/skills/omarchy/"
   git fetch -q origin main
   git reset -q --mixed origin/main
   git branch -q -u origin/main
   git ls-files -d -z | xargs -0 -r git checkout --
   ```

   The rehearsal copy holds `.credentials.json` and `oauth-token.txt`; delete
   it when done.

3. gpd is already a checkout: `ssh gpd 'git -C ~/.claude pull --ff-only'`.

Then `canopy kit status`, `canopy kit apply --dry-run` and
`canopy kit apply --machine <name>` per machine.

MCP servers (phase 2) write through `claude mcp` and an in-place splice of `~/.codex/config.toml`, so both bind mounts stay single-file mounts with their inode. The `canopy` and `shells` services also mount `${HOST_HOME}/.claude` at its host path, and `canopy` gets `CANOPY_HOST_HOME`, so a server written as `/home/eric/.claude/bin/canopy-mcp-env` runs inside the containers and on the host. That wrapper is dotclaude's `bin/canopy-mcp-env`, a copy of canopy's `scripts/canopy-mcp-env`; pull dotclaude on the mini and gpd after it changes. A server with secrets is written only after its allowance (the allow sheet in the kit view, on the gate page with a passkey session) and once its env sink on that machine is in step. The new mounts change the `canopy`, `shells` and `secrets` containers' config, so the first deploy after this change recreates all three and `redeploy` stops with exit 3 until it runs with `--shells`, which ends every shell on the mini. Run it when nothing needs them.

## Codex

The Dockerfile installs `codex` via `bun add -g @openai/codex` and `nodejs`
next to it, since the codex npm wrapper launches on node. If that package
name is wrong for your setup, install codex your own way in the final image (a
`RUN` line, or a mounted binary that is a linux-x64 build), and rebuild. codex
runs inside the in-browser shell on your Codex subscription, using the mounted
`~/.codex`; canopy does not shell out to it directly, so a missing codex does
not stop canopy from starting.

To sign codex in on a backend that has no browser, `codex login --device-auth`
works only when the ChatGPT account allows device code sign-in (ChatGPT's
security settings); with that off, OpenAI's page refuses the code and names the
setting. The other way leaves the setting off. `codex login` in the container
waits for the browser's callback on the container's own `127.0.0.1:1455`, a
port the container does not publish, so an `ssh -L` to the host never reaches
it. Carry it from a machine with a browser instead: a listener on that
machine's `127.0.0.1:1455` that pipes each connection through
`ssh <host> 'cd ~/dev/dev-tools/canopy && docker compose exec -T -u bun canopy bun <relay.ts>'`,
where the relay is a few lines of bun that join stdin and stdout to
`127.0.0.1:1455` in the container. Open the address `codex login` printed in
that machine's browser and pick the account, and `codex login status` in the
container reads "Logged in using ChatGPT". De Soto's canopy container was
signed in this way on 2026-12-17. Sign each machine in on its own and never
copy `auth.json` between them: the refresh token in it rotates, so a copy stops
working on one machine once the other has refreshed.

## Try it on a Mac first

To see the shared-backend UI without a container, run canopy on your Mac with
the headless behaviour forced:

```
CANOPY_NO_DESKTOP=1 CANOPY_SSH_HOST=canopy scripts/canopy-runtime ui ~/dev --port 7899
```

The desktop openers and the launcher drop from the menus, and VS Code shows as a
Remote-SSH link, exactly as they will on the mini. The in-browser shells and
Claude still work locally.

## What is off in this mode

- The launcher (install, build, launch): it needs the checkout and a desktop
  on one machine. The server refuses it with a clear message and the UI hides
  it. Release and pull request listings read through `gh`, which the image
  carries (the shells stage, so the shells have it too), logged in by
  `GH_TOKEN` from `.env`. That login is also git's credential helper for
  github.com in both containers (`GIT_CONFIG_*` in `docker-compose.yml`), so
  the panel's push, the background fetch of a private https remote and a
  `git push` typed into a shell all work. The desktop openers are not off,
  they moved: see the helper section above.
- The history section (the rings, sessions, the Claude panel). It reads
  through the claude-history CLI, and the archive it reads lives in the vault
  on the Mac alone. The archive's projects are keyed by Mac paths
  (`/Users/ericbaruch/dev/...`) while the mini's repos sit at
  `/home/eric/dev/...`, and canopy matches the two by realpath. So pointing
  `historyBin` at the mini's checkout would show nothing. Turning it on takes
  a copy of the archive on the mini plus a path map, or a CLI run over ssh on
  the Mac. Until then the overview answers `available: false` and the section
  stays empty.
- Without a helper, VS Code is the one opener kept, as a
  `vscode-remote://ssh-remote+<host>` link built from `CANOPY_SSH_HOST`, and a
  search hit's file open answers 400. With a helper picked, both go through it.

## ssh sources

Repos you keep on another host (not on the mini) can still appear: add them in
the UI as ssh sources. The mounted `~/.ssh` gives the container the keys and
host aliases. Those repos are re-read on a timer rather than live-watched, and a
shell into them is an ssh session, so that host needs its own git, `claude`, and
`codex` if you want the AI tools there.

## Gotchas met on the way

- The backend does not come back from a reboot on its own, which is what
  `lib/canopy-backend.service` is for. At boot docker starts its
  `unless-stopped` containers before tailscaled has assigned the tailnet
  address, so publishing the port on that address fails with "cannot assign
  requested address" and the canopy container exits 255. Docker does not
  retry a networking failure, and a later `docker compose up -d` on that
  container starts it with no published port at all (`NetworkSettings.Ports`
  comes back empty), so the fix is to recreate it: the unit waits for an
  address on `tailscale0`, brings the shells container up, and recreates
  canopy alone. The shells container has no published port, so it is never
  the one that fails. Seen and fixed on the mini 2026-09-22.
- `depends_on … service_healthy` orders a compose `up`; it does not order
  the daemon's `unless-stopped` restarts after a host reboot. If canopy is up
  before the shells container's socket and a browser opens a shell in that
  window, canopy's tmux client starts a server of its own inside the canopy
  container, and those shells die with the next redeploy while the log says
  nothing. Two reboots of the mini did not hit it (`docker top
  canopy-canopy-1 | grep tmux` came back empty both times, and the unit above
  starts the shells container first), but the check is worth doing after a
  reboot; the image has no `ps`, so `docker top` is the way. If a tmux is
  there, `docker compose up -d --force-recreate --no-deps canopy` once
  nothing is running in a shell.

- No container that runs agents had a memory limit, so a runaway build could
  take the whole host's memory, and the mini's shells have peaked at 12 of its
  31 GB beside fifty other containers. Since 2027-01-01 every deploy ends with
  `cap_memory` (`scripts/redeploy.sh`): the shells, canopy, the stages and the
  coordinator each get half of the host's memory and an eighth of it in swap.
  At the cap the kernel kills the largest process in that container; tried in
  a throwaway shells container, a runaway python died and tmux and its other
  session stayed up. It is set with `docker update`, which reaches a running
  container. Do not move it into `docker-compose.yml`: that changes the
  shells' config hash, and the next deploy would have to end every shell. A
  container recreated by hand has no cap until the next deploy. Read one with
  `docker inspect -f '{{.HostConfig.Memory}}' canopy-shells-1`.

- The server bound `127.0.0.1` inside the container, so docker's published
  port DNAT'd to the container's ethernet address and hit a wall. The compose
  sets `CANOPY_BIND=0.0.0.0`; the published port on the tailnet address is
  what keeps it off the LAN.
- The container first ran as root. git over a tree owned by the host user
  was "dubious ownership" everywhere, and claude refuses
  `--dangerously-skip-permissions` as root, which is what every canopy run
  passes. So the container runs as the image's `bun` user, remapped to the
  host uid and gid by build args (`HOST_UID`/`HOST_GID` in `.env`, 1000 by
  default), and the tree, `~/.claude` and `~/.codex` are its own files. The
  image keeps `safe.directory '*'` for a tree owned by a uid the build args
  did not name.
- A container sets no `SHELL`, and the image has no zsh, so the in-browser
  shell used to start `/bin/zsh` and die at once. `userShell()` now falls back
  to bash off a Mac, and the image sets `SHELL=/bin/bash` besides.
- `codex` is an npm wrapper whose launcher runs on node; bun does not satisfy
  its shebang, so the image installs `nodejs` too. The image also points
  `bun add -g` at `/usr/local/bin`, which the `bun` user cannot write, so
  `BUN_INSTALL_BIN` is moved under its home.
- The Library (the `/library/*` workspace manager) refused every request as a
  "Foreign origin": its CSRF guard took only localhost or a configured HTTPS
  proxy origin. With `CANOPY_BIND` set beyond loopback it now takes a
  same-origin request by a tailnet name too (an address in 100.64/10, a
  `.ts.net` name, or a bare machine name); a dotted public name is still
  refused, since a domain someone else controls could resolve to the same
  address.
- `~/.claude.json` in the shells container is the host's file, bind-mounted
  over the one the native installer wrote into the image at build, and that
  installer is what writes `installMethod: "native"`. A host that never ran
  the installer itself (the De Soto LXC) has no such key, so `claude update`
  in a shell warns "Running native installation but config install method is
  'unknown'" and stops; the mini never saw it because its own claude had put
  the key in its file. Set it in place, `jq '.installMethod = "native"'` to a
  temp file and `cat` over the original: a rename would break the bind mount
  (the kit's `inplaceWrite` keeps the inode for the same reason). An update
  run inside the shells container lands in that container's writable layer
  and lasts until the shells are recreated, which a `TOOLS_AT` change does.
  Seen on the De Soto LXC 2026-11-06.

## Other canopy pages (multi-backend)

A backend answers another canopy page only when that page's origin is in
`CANOPY_ORIGINS`, comma separated, exact origins. This is a separate list
from each machine's own `backends` config (what `GET /api/backends` answers,
which URLs to dial): `CANOPY_ORIGINS` says who may call *this* machine,
`backends` says which *other* machines this page should call. The mini's
`.env` and the Mac's launchd plist each list the other machine's public and
tailnet origins plus their own ts.net origin. Prefer an https origin in
`CANOPY_ORIGINS` where the page allows it: a plain http page sends no
`Sec-Fetch-Site` header, which the origin gate otherwise uses to tell a
same-origin request apart from a cross-site one.

What each machine's `CANOPY_ORIGINS` should hold, once the rollout below has
added the mini's two loopback entries:

```
# the mini's .env
CANOPY_ORIGINS=https://canopy-mac.beric.ca,https://erics-macbook-pro.tail2d2c60.ts.net:7850,https://macmini-2018.tail2d2c60.ts.net:7849,http://127.0.0.1:7850,http://localhost:7850,https://desoto-canopy.tail2d2c60.ts.net:7849,http://desoto-canopy:7850,http://100.84.82.123:7850

# the Mac's launchd plist (ca.beric.canopy-server)
CANOPY_ORIGINS=https://canopy.beric.ca,https://macmini-2018.tail2d2c60.ts.net:7849,https://erics-macbook-pro.tail2d2c60.ts.net:7850,http://macmini-2018:7850,http://100.68.139.95:7850,https://desoto-canopy.tail2d2c60.ts.net:7849,http://desoto-canopy:7850,http://100.84.82.123:7850

# the De Soto LXC's .env (homelab services/rio-store-router/canopy-lxc.sh writes it)
CANOPY_ORIGINS=https://canopy.beric.ca,https://canopy-mac.beric.ca,https://macmini-2018.tail2d2c60.ts.net:7849,https://erics-macbook-pro.tail2d2c60.ts.net:7850,https://desoto-canopy.tail2d2c60.ts.net:7849,http://127.0.0.1:7850,http://localhost:7850,http://macmini-2018:7850,http://100.68.139.95:7850
```

Since 2026-11-05 there is a third backend, `desoto`, on the De Soto store's Proxmox box
(homelab `services/rio-store-router/README.md`, "Canopy on the box"): an LXC that is its own
tailnet node, served at `https://desoto-canopy.tail2d2c60.ts.net:7849` and published plain at
`http://desoto-canopy:7850`. The Mac and the mini list those three origins so a page opened
there can drive them; the LXC lists both public names, every tailnet https origin and the
plain addresses the other two pages can be open at. It has no public name.
Its `.env` needs `GH_TOKEN` like the mini's (see Configure). It went up without
one, and every push from it failed "could not read Username" until the token
was added on 2026-11-06. The box sits in the store, so a fine-grained token
limited to the repos pushed from there is safer than a full `gh` login.

Both machines list both tailnet https origins (each `tailscale serve` name,
amendment 2), since a page opened from either tailnet address may reach
either backend, and each other's public `beric.ca` origin, since a page
opened from one public name is home to that machine and needs the other's
permission to call it as a foreign backend. The mini also lists the Mac's own
page, `http://127.0.0.1:7850` and `http://localhost:7850`: the Mac's canopy
binds loopback only, so its own page is home there at that address, and it
needs the mini's permission the same way (amendment 7). The Mac lists the
mini's plain http tailnet addresses, `http://macmini-2018:7850` and
`http://100.68.139.95:7850`, for the matching case when the mini's own page
is open off `tailscale serve`, at the plain port canopy publishes directly.
Add a machine's origins on both sides before its client code ships, so a page
never sends a foreign origin nobody has listed yet.

**After a deploy**, check the multi-backend page actually reaches every
backend:

1. Run `~/.claude/skills/verify-build/clean-rebuild.sh verify checkoutPref`
   on the Mac and inside the mini's container, so a stale `dist/web` is not
   what you are about to check.
2. `GET /api/backends` on each machine and confirm its `backends` array
   names the other one with the right public and tailnet URLs (this is that
   machine's own config, not `CANOPY_ORIGINS`).
3. Open the page in a browser, both at a public name
   (`https://canopy.beric.ca` or `https://canopy-mac.beric.ca`) and at the
   Mac's own `http://127.0.0.1:7850`, the amendment 7 case the mini's
   loopback origins exist for. Look for the backends chip in the top bar:
   it shows as soon as this machine's own `backends` config names another
   one, whether or not that other one currently answers, so a missing chip
   means the config (or `GET /api/backends`) is wrong, not that the other
   backend is unreachable.
4. Open the chip's popover: both backends should read "online", each with the
   URL this page is actually using (`this page` for home, an origin for the
   other). Tell the reasons apart before touching `CANOPY_ORIGINS`: "*did not
   answer*" is a fetch that got no response at all (check the URL is right
   and reachable, e.g. `curl <url>/api/about`, before suspecting the origin
   gate); "*the event stream dropped*" can mean the backend is down just as
   easily as a CORS refusal on the stream, so confirm a plain fetch to that
   backend works before chasing `CANOPY_ORIGINS`; "*no URL this page can
   use*" means the `backends` entry itself has no public or tailnet URL this
   page's protocol can reach, which is a config problem on this machine, not
   the other one.

   A backend that has only a tailnet URL (desoto) fails one more way, and it
   looks like none of these: from a public page (`https://canopy.beric.ca`,
   `https://canopy-mac.beric.ca`) the chip reads *connecting* and never moves,
   while `curl` on the same machine answers at once. Chrome counts a tailnet
   address (100.64/10) as the local network, so a public site's first request
   to it waits on the browser's *local network access* permission, and the
   page's fetches and event stream hang until someone answers the prompt
   (`navigator.permissions.query({ name: "local-network-access" })` on the
   page says `prompt`). Allow it once for the site, in the prompt or under
   Chrome's site settings, Local network access. A page opened at a tailnet
   or loopback origin (`https://macmini-2018.tail2d2c60.ts.net:7849`, the
   Mac's `http://127.0.0.1:7850`) is local already and never asks. Seen
   2026-11-05 with desoto on Chrome 156.
5. Find a repo checked out on both machines: its card should carry two
   machine chips, and clicking the non-home one should open that checkout's
   panel and, from there, a shell on the other machine.

## Tenants

A tenant (FR-074, plan 3) is a canopy of its own for a group that must not reach the owner's files. Make one on the host, never in a canopy shell, since the container cannot run docker or launchd:

```bash
ssh macmini-ts
cd ~/dev/dev-tools/canopy
CANOPY_DIR=$PWD rust/target/release/canopy-rs tenant add acme --root /home/eric/clients/acme
```

That binary is the one `redeploy` copied out of the canopy image, built where the image keeps canopy (`/app`), so `CANOPY_DIR` points it at this checkout and its `docker-compose.tenant.yml`.

On the mini that writes `~/.local/share/canopy-tenants/acme/` (`tenant.json`, the project's `.env` and the tenant's `home/`) and runs `docker compose -p canopy-t-acme -f docker-compose.tenant.yml up -d` from the images the main stack built, so deploy first. The project mounts the tenant's folder and its own home and nothing of the owner's: no `~/.claude`, `~/.claude.json`, `~/.ssh`, `~/.codex`, `GH_TOKEN` or secrets socket. Its one port (the first free of 7880 to 7899) is on loopback, and `sudo -n tailscale serve --bg --https=<port>` puts it on the tailnet at `https://macmini-2018.tail2d2c60.ts.net:<port>`; the main stack's registry names it there, through `docker exec canopy-canopy-1`. It answers every page in the main stack's `CANOPY_ORIGINS` and `CANOPY_PUBLIC_ORIGIN`. A redeploy leaves tenants running on the image they started with; `canopy tenant up acme` on the host then recreates the project on the new one.

What comes next is printed: open its address and type the first code its log printed (`docker logs canopy-t-acme-canopy-1`), then give it a claude login of its own, a provider file in its config's `providers/` (`docker exec -it canopy-t-acme-canopy-1 sh`) on a key the group pays for, or `claude` signed in from one of its shells.

`canopy tenant list` says which are up. `canopy tenant remove acme` takes the project down, turns serve off and drops the registry entry, keeping the volume `canopy-t-acme_config` and the folder; `--purge` deletes both.

On a Mac the same command makes a launchd agent, `canopy.tenant.<name>`, on loopback with its own config dir and `HOME` under `~/.config/canopy/tenants/<name>/`. It keeps the roster and the claude login apart and runs as your OS user, so it is no wall for files.

## Deploying the other backends

`scripts/redeploy.sh` keeps a list of the backends a Mac deploys to, as
`name=ssh-destination` words: `mini=macmini-2018 desoto=eric@desoto-canopy`.
`CANOPY_DEPLOY_TARGETS` replaces the list, and each backend keeps its checkout
at `~/dev/dev-tools/canopy` (`CANOPY_DEPLOY_CHECKOUT`). From the Mac:

```
bun run redeploy                  # the mini, the first in the list
bun run redeploy desoto           # the De Soto backend
bun run redeploy all              # each in turn; the exit code is the worst one
bun run redeploy status desoto    # status and log take a name too
```

The Mac hands each backend the same words, `--pull --expect <the Mac's HEAD>`,
and the backend's own copy of the script works out where the commits come
from. A checkout with a `mac` remote (the mini) fetches from the Mac. One
without (De Soto, a clone of GitHub with no way in to the Mac) fetches from
its origin, so the commit has to be pushed first. When it is not there the
deploy stops with "origin does not have <commit>; this host pulls from origin,
so push first". `--shells` and `--force` are refused with more than one
backend named, because each ends the shells or the work of the backend it is
given.

After a deploy that worked, the Mac asks each backend it left alone for `GET
/api/about` on port 7850 (`CANOPY_DEPLOY_PORT`) and prints a line for one that
runs another commit, or that did not answer:

```
redeploy: desoto runs d1db8db, not e0ea870; bun run redeploy desoto
```

Until 2026-11-10 the script reached only the mini, and De Soto was updated by
hand (`ssh eric@desoto-canopy`, `git pull --ff-only`, `bash
scripts/redeploy.sh`) whenever someone remembered, which is how it fell
behind.

## Voice

The mic in the top bar opens a spoken conversation with an Eleven Realtime model or GPT-Live (`docs/architecture.md`, "Voice"). It shows only when the page's home backend has a key for one of them. Eleven's:

- `CANOPY_VOICE_KEY`: an ElevenLabs API key whose workspace has Realtime models (minting answers 403 "Realtime models are not available for this workspace" otherwise). It needs the Agents (convai) permission; text to speech is not used. canopy deletes it from its own env once read, as with the transcribe key.
- `CANOPY_VOICE_MODEL`: `eleven_realtime_v1_mini` (the default, cheapest and fastest) or `eleven_realtime_v1_max` (reasons before it answers).
- `CANOPY_VOICE_VOICE`: an ElevenLabs voice name or id, default `brian`.

GPT-Live's:

- `CANOPY_LIVE_KEY`: an OpenAI project key with access to `gpt-live-1` (the Free tier has none). The backend starts each session with it and deletes it from its own env once read. It is a separate name from `OPENAI_API_KEY` on purpose, since codex runs may read that one.
- `CANOPY_LIVE_MODEL`: default `gpt-live-1`.
- `CANOPY_LIVE_VOICE`: a GPT-Live voice, default `marin`.
- `CANOPY_LIVE_BACKEND`: the Responses model the live one delegates lookups to, default `gpt-6-luna`.

With both keys set, the panel offers the other engine and the browser keeps the pick. On the mini these go in `.env` (`docker-compose.yml` passes each by name), then `bun run redeploy --restart`. On the Mac they stay out of the launchd plist. The agent `ca.beric.canopy-server` runs `scripts/mac-server.sh`, which exports every `CANOPY_` name under `providers.canopy.env` in the credentials bundle (`~/.claude/credentials/.credentials.json`, mode 600, or the file `CANOPY_KEYS_FILE` names) and then becomes the server. `CANOPY_TRANSCRIBE_KEY` sits there too. After a change there, run `launchctl kickstart -k gui/$(id -u)/ca.beric.canopy-server`. The server's log names the keys the script loaded, never a value. The plist held them until 2026-11-10, and each edit of it left a copy with the keys beside it. The secret store can own those three values without the script changing: scan on the Mac's secrets page, then approve the `providers.canopy.env.*` proposals on the gate page with a sink. The bundle becomes a JSON sink on `mac`, whose writer splices only the values it manages, so a rotation on the gate page reaches the bundle the next time the Mac's key is open, and the restart above picks it up. With neither key the backend logs `voice: no CANOPY_VOICE_KEY or CANOPY_LIVE_KEY, so the mic stays off` once at start.

The page needs a secure context for the mic: https or `localhost`. A plain-http tailnet address shows the button disabled. Minting is `operate`, so a page must be signed in where caller tokens are enforced. Billing is ElevenLabs' per-minute Agents rate plus the model's tokens, and a session ends itself after ten minutes. GPT-Live bills $0.05 a minute of session plus the backend model's tokens, and each start bills 15 seconds up front, credited once the session runs.

## Push to the Android app

A backend that the Android app calls home needs a Firebase key to push to it: a service account's JSON key at `push/fcm.json` in the backend's config dir, mode 600. The backend reads it when it needs it, so nothing is restarted. canopy's Firebase project is `canopy-beric`, and its service account `canopy-push` can send messages and do nothing else. From the Mac, whose own copy is `~/.config/canopy/push/fcm.json`, the key goes to the mini on standard input, so it is in no command line:

```bash
ssh macmini-ts 'docker exec -i canopy-canopy-1 sh -c "umask 077; cat > /config/push/fcm.json"' < ~/.config/canopy/push/fcm.json
```

The mini and the Mac have it. De Soto does not, and needs it only when a phone calls it home. The `web push` health check reads down when a phone has push on and the key is missing, open to others or no use. A new key, from a shell where `umask 077` is set so the file is made with mode 600:

```bash
gcloud iam service-accounts keys create ~/.config/canopy/push/fcm.json --iam-account=canopy-push@canopy-beric.iam.gserviceaccount.com --project=canopy-beric --account=<the account that owns the project>
```

Delete the old key once each backend has the new one.

## The Linux AppImage

```bash
bash app/scripts/linux-box.sh appimage   # builds it in the container on the mini, checks it on X11 and Wayland, copies it to app/linux/out
```

It is for x86-64 and holds its own WebKitGTK, so the system needs glibc 2.36 or newer, a session bus, a keyring service and `fusermount3` (the package `fuse3`, which Omarchy has) to mount the file. Without that one, start it with `APPIMAGE_EXTRACT_AND_RUN=1`, which is how the container starts it. It is not signed and does not update itself. Each release holds the AppImage and the Android APK together, since the README sends phones to the latest release. The first with an AppImage is 0.4.0, the latest release since 2026-12-29. It waited as a draft from 2026-12-23 for the pass on the GPD, and Eric said on 2026-12-28 to publish before that pass, since the Android 0.3.0 people could download still crashed when opened again after the back key. Its notes say the Linux app has not been tried on a laptop's own desktop. A release is uploaded as a draft, which only the repository's owner sees, and goes out with `gh release edit app-v<version> --draft=false --latest` and a `git fetch --tags` after it. Before that, run `check-android-release.py --apk` on the signed APK with nothing else building on the machine: under load the emulator drops touches and doubles typed characters, and the check fails somewhere different each time.

## A signed Android release

```bash
bash app/scripts/release-android.sh          # builds, signs and checks the APK
python3 app/scripts/check-android-release.py --apk app/src-tauri/target/release-android/canopy-<version>-arm64.apk
```

The second command drives that same APK on canopy's emulator, a push through Google included (start it with `android-emulator.sh start`). The APK is for arm64 phones. Nothing is published by either. To publish, with the change pushed and that same file checked:

```bash
gh release create app-v<version> app/src-tauri/target/release-android/canopy-<version>-arm64.apk --target "$(git rev-parse HEAD)" --title "canopy app <version>" --notes-file <notes>
git fetch --tags   # gh makes the tag on GitHub alone, and the script looks for it here
```

The repository is public, so the download is too, and the README links to the newest release. The APK holds no page, no backend address and no token, and the build script stops when it names the home folder of the Mac that built it (`rustc-no-home.sh`). It does hold the ids of the Firebase project `canopy-beric`, its API key included, as every app with Firebase does. They register a phone for push and cannot send one. Google serves that API key only to `ca.beric.canopy` signed with the release key or with the Mac's Android debug key. A build signed on another machine gets no push until its certificate is on the list too. This command replaces the whole list, so name every certificate in it, one `--allowed-application` each:

```bash
keytool -list -v -keystore ~/.android/debug.keystore -storepass android | grep SHA1
gcloud services api-keys list --project=canopy-beric --account=<the account that owns the project>   # the Android key's UID
gcloud services api-keys update <UID> --project=canopy-beric --account=<the same> --allowed-application=sha1_fingerprint=<SHA-1>,package_name=ca.beric.canopy --allowed-application=...
```

Every release is signed with one key, for good. Android refuses an update signed by another, so with the key lost each person has to remove the app, and their sign-in with it, before a new one goes on. The key (`release.p12`) and its password are in `~/.config/canopy/signing/android` on the Mac, mode 600, and never in the repository, which is public. The certificate's fingerprint is public and in `app/android-release-cert.sha256`; the script stops when the APK's signer is any other.

- **The version.** Android puts an update on only over a lower number, which Tauri makes from `version` in `app/src-tauri/tauri.conf.json` (0.3.0 is 3000). Raise it for each release and tag the commit `app-v<version>`. The script stops when that tag is there already.
- **The backup.** `release-android.sh backup FILE...` seals the key and password with age to the homelab's offline recipient and writes them to each file. Before it writes, it opens the sealed file with an identity made for the moment and compares the certificate with the pinned one. Copies from 2026-12-21 are in Google Drive (`Backups/canopy-signing/`) and on the NAS (`/share/Arik/backups/canopy-signing/`).
- **The restore.** Take the homelab's age identity from the break-glass bundle, then:

```bash
umask 077; mkdir -p ~/.config/canopy/signing/android
age -d -i <identity file> canopy-android-signing-<date>.tar.age | tar -C ~/.config/canopy/signing/android -xf -
```

**Google's registration.** `ca.beric.canopy` and the release certificate are registered with Google since 2026-12-22, under a free limited distribution account in the [Android Developer Console](https://android.google.com/developerconsole). Google says that from 2027 certified phones everywhere will install only registered apps, a downloaded APK included, unless their owner has gone through Android's advanced steps, which take a day (read 2026-12-22, no month given). adb installs any app without it.

- **Each phone has to be let in, 50 at most.** Google's help says a phone that is not on the account's list can neither install nor update a registered app of this kind. Its FAQ says the checks do not reach downloaded APKs yet, so an unlisted phone should still install the app today. That was not tried.
- **To add a phone.** In the console, Devices, Add device, name it, then scan the QR code with that phone or send its owner the link, which lasts 7 days. The phone shows the developer's name, asks its owner to agree and gives a code. Paste the code in the same dialog.
- **A new signing key** has to be added to the package there before an APK signed with it installs on those phones.
- **More than 50 phones** needs the full account, which costs $25 and asks for a government ID. Google's FAQ says a limited account can move up to a full one and not back.

## Caller tokens

Every call to the API carries a caller token (`docs/architecture.md`, "Callers and tokens"). `CANOPY_CALLERS` sets what the backend does about it: `off` checks nothing, `log` (the default, and what an empty or unknown value reads as) lets every call through and counts the ones `enforce` would refuse, `enforce` answers them 401 or 403. Set it where the backend's environment lives:

- The mini: `CANOPY_CALLERS=enforce` in `.env`. `docker-compose.yml` passes it to the canopy container; `bun run redeploy --restart` picks up a change.
- The Mac: an `EnvironmentVariables` entry `CANOPY_CALLERS` in the launchd plist `ca.beric.canopy-server`, then reload the agent (kill the bun pid, as for any change there).

Rollback is `log`, or `off`. The `canopy:callers` health check always reads ok, with the refused count in its detail. `GET /api/auth` with a page's or the CLI's token (or `canopy auth status`) lists the newest 20 refusals by kind, route, Origin and user agent, which is how to find a caller outside this repo that calls with no token, such as a Claude hook or a script in `~/dev`. Without an admin's token it answers the mode, who the caller is and the count.

**What a caller with no token gets** under `enforce`: the page's own files, `GET /api/auth`, `/api/about`, `/api/going`, `/api/terms/watched`, the pairing routes, `POST /api/remembered/check`, the trigger hooks, Linear's install navigation and the Library's frame. Every other call is a 401 that names the right it wanted, the tree and the lists included, so a script that reads the board sends `X-Canopy-Token` (a shell's `$CANOPY_TOKEN`, or the CLI's token file). `scripts/redeploy.sh` needs none: it asks `GET /api/going`. A page opens its event stream with a one-use ticket, so after a deploy that brings this in, reload every open page: one loaded before it dials the stream bare and is refused until reloaded.

**Where the first code prints.** While a backend holds no live page or CLI session of an owner's (one unused for 30 days has expired and does not count; on a backend with one person every session is the owner's, and a member's or a viewer's never counts, FR-074) it logs `canopy: first sign-in code XXXXXX` at start, and logs a new one when a pair request is made after the old code was spent. On the Mac that is `~/Library/Logs/canopy-server.log`; on the mini, `docker compose logs canopy` (from a canopy shell, `ssh mini-host` first). A page's sign-in strip or `canopy auth login --code XXXXXX` spends it, once. After the first session exists, a signed-in page approves new pairs from its inbox.

**Locked out.** When no signed-in page or CLI is left to approve a pair and no first code prints (the book still holds a session that has not expired, but nobody has its token), start the book over: stop canopy, move `callers.json` aside, and start it again. The first code prints again at start. Every page, CLI and helper then pairs again, and shells that are already running lose their tokens until they are reopened.

- The Mac: `launchctl bootout gui/$(id -u)/ca.beric.canopy-server`, then `mv ~/.config/canopy/callers.json ~/.config/canopy/callers.json.aside`, then `launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/ca.beric.canopy-server.plist`. Killing the bun pid is not enough here, since launchd restarts it at once and it would read the old file.
- The mini (on the host, in the canopy checkout): `docker compose stop canopy`, then `docker compose run --rm --no-deps --entrypoint mv canopy /config/callers.json /config/callers.json.aside`, then `docker compose start canopy`. The book lives in the `canopy-config` volume, not on the host's disk.

A stream of pair requests blocks the first code too: it approves a waiting request, and at most three wait at once. To find the asker, read the address on the inbox cards, or in `GET /api/auth` with an admin's token (`pending`, each with its label, address and kind). On the mini, docker-proxy gives every client one address, so the label is the only other clue. A signed-in page frees a slot by denying a request; without one, the requests expire after 10 minutes.

Run `canopy ranger fresh` afterwards, once a CLI has signed in again, so the ranger's session carries a token the new book knows.

**Rollout**, in this order:

1. Ship with `CANOPY_CALLERS` unset, so `log`. Pair the Mac page, the phone and the CLI on both machines: open each page and press the sign-in strip, and run `canopy auth login --backend <url>` on each machine for the backend it uses (the mini's address from the Mac, the loopback one on the mini). A helper runs `canopy helper --pair` once.
2. Restart the ranger fresh on both machines (`canopy ranger fresh`, an admin call), so its session carries a token.
3. Watch `GET /api/auth` for a week on each. Shells opened before the release hold no token. They work in `log`, and under `enforce` their CLI writes get a 401 that says to open a new shell, but only on a machine with no CLI token file for that backend. The token file comes before `$CANOPY_TOKEN` on purpose, so `canopy secrets unlock` typed in a canopy shell carries admin: on a machine where `canopy auth login` has run, a CLI call inside any canopy shell, old or new, carries the CLI's admin token, not the shell's.
4. Set `CANOPY_CALLERS=enforce` on both and restart. The coordinator (FR-010) merges only once both machines enforce.

Pairing needs a reachable page or CLI per backend, and a page signs in to each backend it calls on its own, so the Mac page signs in to the mini separately.

## Secrets

The secret store's writer is the `secrets` service. These steps run once, in order, and each one marked "ask" waits for Eric.

1. **Forgejo (ask).** Create `eric/secrets`, private, with no push mirror; the keeper's GitHub mirroring must leave it out. The remote is `ssh://git@192.168.1.76:2222/eric/secrets.git`.
2. **Settings.** In the mini's `~/dev/dev-tools/canopy/.env`, set `CANOPY_SECRETS_REMOTE` to that URL. Leave `SECRETSCALLER_GID` unset unless 7851 is taken (`getent group 7851`). Each backend's `CANOPY_ORIGINS` must let in the other's page: the mini's the Mac page's origin, the Mac's `https://canopy.beric.ca`.
3. **Redeploy (ask).** `bun run redeploy` builds `canopy-secrets` and starts it before canopy. Its first start prints, in `docker compose logs secrets`: the deploy key's public half, the mini's age recipient, the signing public key, and a first-passkey code. All but the code are public keys; the code works once.
4. **Deploy key (ask).** Add the printed public half to `eric/secrets` as a deploy key with write access. Until then every change waits as `unpushed` on the gate page. Then protect `main` with a push allowlist that names no users and lets deploy keys in, so a key that logs in as eric (the mini's `id_ed25519` is one, and shells can read it) cannot rewrite the store.
5. **First passkey.** Open `https://canopy.beric.ca/?view=secrets`, enter the code and a label, and approve the prompt. Five wrong codes print a new one.
6. **The Mac reads.** `canopy secrets pin <signing public key> --remote ssh://git@192.168.1.76:2222/eric/secrets.git`. The Mac pulls with Eric's own Forgejo key and refuses any commit the pinned key did not sign. Off the LAN the pull fails and the last good copy stays.
7. **The Mac's key.** On the Mac's page, `?view=secrets`, "make a key" with a passphrase of 8 characters or more (12 until 2026-11-10; the floor is `LIMITS.passphrase` in `core/secretwire.ts`, held by the reader, the page and the CLI alike). The page and `canopy secrets status` show the key's recipient whenever the key is open. The Mac page's "the gate page" link, shown after a key is made and while the store does not seal to it, opens the gate page with that recipient filled into the machine-key form under passkeys. Open a passkey session there, check the form shows the Mac's recipient, and set it as machine key `mac`; the store reseals what the Mac's sinks need. Copying the recipient into that form by hand does the same. `canopy secrets unlock` (or the page) opens it after each Mac canopy start. `canopy secrets key` makes the key from a terminal instead, with the passphrase typed twice.

   **A lost passphrase.** Nothing recovers it, and nothing needs to: every value is also sealed to the mini and to break-glass. Run `canopy secrets key --replace` on the Mac, or click "lost it?" on the Mac page's locked form, type a new passphrase twice, and set the recipient it prints as machine key `mac` on the gate page, under passkeys. The store seals every value the Mac's sinks need to the new key, the Mac pulls that commit within its next pass, and the sinks go from waiting to written. The old key file is overwritten. Until the gate page has the new recipient, the Mac's page and `canopy secrets status` say "the store does not seal to this key yet" and every Mac sink reads "does not open with this key".

   **A passphrase kept in the Keychain.** A restart of the Mac's canopy locks the key. `canopy secrets unlock --keep` also puts the passphrase in the macOS login Keychain, and canopy then opens the key by itself at each start. Know what that gives up before running it: any process running as Eric on the Mac, an agent in a shell included, can read that Keychain item with no prompt, so the passphrase no longer stands between such a process and the Mac's key. The 2026-10-14 design chose a passphrase for that reason. `canopy secrets forget` takes it out again, and so does making a new key. Nothing is kept unless that command is run.
8. **Check.** The gate page shows `unpushed` 0 after an add; `canopy secrets status` on the Mac names the same head and no refusal; `/api/secrets` from any page holds no value.

Recovery when the mini's keys are gone: `canopy secrets recover <checkout of eric/secrets> --breakglass <identity file> --out <dir>` rebuilds a file sealed to new keys from the break-glass identity, which lives offline. It commits nothing; read its output, then put the new keys in the volume by hand.

Rollback: `docker compose stop secrets`. canopy shows the store as away; sinks keep what was last written. `docker compose rm secrets` and dropping the two volumes removes it for good, keys included, so take a copy of `secrets-data` first.

Nothing secret goes into canopy's environment: canopy shares the shells' pid namespace, and a shell can read `/proc/<canopy>/environ`. Host control (above) goes further: an agent in a shell can `ssh mini-host` and read the `secrets-data` volume, which holds the mini's age identity and signing key, and `docker compose logs secrets`, which prints the first-passkey code. On the mini the store keeps its values away from the API and out of every container's environment, but not away from an agent that sets out to read them. Eric chose that on 2026-10-14 so canopy would control the mini as a native install would. The store's keys stay in `secrets-data` with no passphrase, also by choice (2026-10-14): a passphrase unlocked after each start would keep them from an agent, but the store would stay shut after every restart until someone unlocked it.

**canopy's own `.env`.** The `secrets` service mounts `${HOST_HOME}/.config/canopy-deploy` at that host path, lists it in `CANOPY_SECRETS_SINK_ROOTS` and names the file in it as `CANOPY_SECRETS_IMPORT`, so the backend's own keys (`GH_TOKEN`, the voice keys and the rest) are an import source and can be a sink. `redeploy` makes the folder 0700 before `up`. To bring a key under the store, open a passkey session on the gate page, press "scan the mini's sources" under import, and approve the key with "keep this file in step as a sink"; the sink's id comes filled in as `canopy-deploy`. From then on a rotation writes the new value into the file, and `bun run redeploy --restart` hands it to canopy; the rotation's reach on the gate page lists canopy with that command, and the sinks tab says the same on the sink's line. The store never restarts canopy itself: `scripts/canopy-restart` refuses canopy's own project, since a restart from inside would end the session that asked for it. A key the shells container reads (`GH_TOKEN`) makes that deploy stop with exit 3 until `--shells`, as any change to it does. A host that still keeps a plain `.env` in its checkout has an empty folder here and no import of it; move the file first ("Where `.env` lives"). The same key on the Mac lives in the credentials bundle: `canopy secrets propose --match CANOPY_` there sends the Mac's copies for approval, and approving one under the name the mini's copy got, with a sink, makes the bundle a sink of the same secret.

**Notes files.** A dotenv source with lines that are not `KEY=value` (the Mac's `~/dev/.env` holds notes beside its keys) is read for the pairs it does hold. The scan says which line numbers it left out. On the Mac such a file can still be a sink: tick "keep this file in step as a sink" on its keys, and from then on a rotation rewrites that key's own line and leaves every line canopy cannot read exactly as it was. Do not turn those lines into comments to tidy the file: `_control`'s credentials adapter reads three of them in `~/dev/.env` by their labels, and the sudoku deploy scripts one of those. The Mac refuses the write, and says which line, when a quote in the file never closes or when a line it cannot read seems to set the key it is writing. On the mini a file with such a line is never a sink, since compose could not read it either.

**Waiting proposals.** What waits under import lasts 24 hours and is kept in the `secrets-data` volume (`proposals.json`, each value still sealed to the mini's key), so a deploy that recreates the `secrets` container no longer loses it. The service's log says how many it took back at start, by count only.

**MCP env files.** The `secrets` service mounts `${HOST_HOME}/.claude/mcp-env` at that host path and lists it in `CANOPY_SECRETS_SINK_ROOTS` beside `/opt/stacks`. `redeploy` makes the folder 0700 before `up`; the service runs as root and chowns each file to the folder's owner. dotclaude's `.gitignore` must ignore `mcp-env/` on every machine before the first `mcp-allow`, and canopy's relay refuses the act until it does. A rotation reaches a server only when a new agent session starts it; sessions already running keep the old value.

## The memory vault

A canopy shell reads and writes Eric's memory vault through `vault`, the client in `~/dev/infra/memory-gateway`, the same way the mini and the notebook do. The image carries a wrapper (`docker/vault`, in `/usr/local/bin`) that runs the mounted tree's checkout of the client (`VAULT_CLI`), so a client change needs no rebuild. Its config, token and cache live on the config volume under `/config/vault` (`VAULT_CONFIG`, `VAULT_HOME`), apart from the host's: the client's lock tells a live holder by pid, and pids do not carry across the container's edge, so sharing the host's `~/.local/share/vault` could let one side take the other's lock. Only the shells and the canopy server mount that volume; the stages and the coordinator do not, so no incubator agent or coordinator sees the token.

With no config file every `vault` command does nothing and exits 0, and the SessionStart hook (`~/.claude/hooks/vault-pull-session-start.sh`) skips its pull, so a fresh deploy changes nothing until the setup below.

**Setup, once.** The token is one of its own, named `canopy-mini`, with the `agent` scope: everything but `06 - Personal/` and the raw Claude history, and no writes under `07 - Archive/`. Issue it where an owner token lives (the Mac) and pipe it straight into the shells container, so it never lands in a file, an argument or a terminal:

```sh
auth() { printf 'header = "authorization: Bearer %s"\n' "$(cat "$1")"; }
auth ~/.config/vault/token \
  | curl -sS --fail -K - https://mem.beric.ca/tokens -H 'content-type: application/json' \
      -d '{"name": "canopy-mini", "scopes": ["agent"]}' \
  | jq -er .token \
  | ssh macmini-ts docker exec -i canopy-shells-1 /home/eric/dev/dev-tools/canopy/scripts/vault-setup.sh
```

`scripts/vault-setup.sh` keeps the token at `/config/vault/token` (0600), writes the config and runs a first `vault pull` and `vault status`, which prove the token. Run again with a new token to rotate it; revoke the old one with `DELETE /tokens/canopy-mini` from an owner client. Rollback: `rm -r /config/vault` in a shell.
