#!/usr/bin/env bash
# Redeploy a shared canopy backend (docker compose on the mini, or on the
# De Soto box) from wherever this runs:
#
#   on the Mac        ssh to the backend, fast-forward its checkout to the
#                     Mac's main, then deploy there. The mini unless a
#                     backend is named: mini, desoto, or all for each in turn
#   in a canopy shell ssh to the host this container runs on, with the
#                     deploy key whose authorized_keys line only runs this
#                     script, and deploy the checkout the shell sees
#   on the host       deploy directly
#
# Usage: redeploy.sh [mini | desoto | all] [--pull] [--shells] [--restart] [--force] [--expect SHA] | status | log
#        redeploy.sh mac [status]
#   mac       the Mac's own server, not a compose backend: from the mini (a
#             canopy shell or the host) through the key scripts/mac-update-
#             setup.sh made, on the Mac directly. It fast-forwards the Mac's
#             checkout to origin's main, refused unless that is this HEAD,
#             builds, and restarts the server only when its code changed
#             (a restart locks the secrets key until it is unlocked there)
#   mini, desoto, all  on the Mac only: which backend. After a deploy the
#             Mac asks each backend it left alone what it runs, and names
#             the ones on another commit
#   --pull    fast-forward the checkout to the Mac's main first (always on
#             from the Mac). The commits come through the mac peer remote
#             where the checkout has one (the mini), else from its origin
#             (De Soto clones GitHub, so push before deploying there)
#   --shells  go ahead when the deploy would recreate the shells container,
#             which ends every shell, the one running this included
#   --restart recreate the canopy container even when the deploy changes
#             nothing in it; the shells stay
#   --force   go ahead when recreating the canopy container would cut off
#             work it has going (runs, coordinators' cards, flows, fleets,
#             the landing queue), or a running canopy cannot say what it
#             has going; it does not stand in for --shells
#   --expect  refuse unless the checkout's HEAD is this commit after pulling
#   status    what is deployed and running
#   log       the last deploy's log
#
# The compose run is detached on the host and logged under
# ~/.cache/canopy-deploy, so a shell that goes with the shells container, or
# a dropped ssh, does not stop a deploy halfway. One-time setup of the key a
# canopy shell uses: scripts/redeploy-setup.sh on the mini.
set -euo pipefail

HERE=$(cd "$(dirname "$0")/.." && pwd -P)
# The backends a Mac deploys to, as name=ssh-destination words, the default
# first. Each keeps its checkout at the same place under its home.
TARGETS=${CANOPY_DEPLOY_TARGETS:-"mini=${CANOPY_DEPLOY_MINI:-macmini-2018} desoto=eric@desoto-canopy"}
CHECKOUT=${CANOPY_DEPLOY_CHECKOUT:-dev/dev-tools/canopy}
PORT=${CANOPY_DEPLOY_PORT:-7850}
LOGS="$HOME/.cache/canopy-deploy"

die() { printf 'redeploy: %s\n' "$*" >&2; exit 1; }

# a value from the checkout's .env. On a host that keeps the file outside
# every folder canopy's containers mount (docs/deploy.md, "Where .env
# lives"), the checkout's .env is a link that leads nowhere in a canopy
# shell, and this reads as empty there.
envval() { [ -f "$HERE/.env" ] && sed -n "s/^$1=//p" "$HERE/.env" | tail -1 | tr -d '"' || true; }

# ---------- the forced command: only this script's own words get through
if [ "${1:-}" = "--gate" ]; then
  read -r -a words <<<"${SSH_ORIGINAL_COMMAND:-}"
  args=()
  i=0
  while [ $i -lt ${#words[@]} ]; do
    w=${words[$i]}
    case $w in
      redeploy | redeploy.sh) ;;
      --pull | --shells | --restart | --force | status | log) args+=("$w") ;;
      --expect)
        i=$((i + 1))
        sha=${words[$i]:-}
        [[ $sha =~ ^[0-9a-f]{7,40}$ ]] || die "--expect wants a commit hash"
        args+=(--expect "$sha")
        ;;
      *) die "refused: $w" ;;
    esac
    i=$((i + 1))
  done
  CANOPY_DEPLOY_HOST_SIDE=1 exec "$0" "${args[@]}"
fi

# ---------- the Mac's own server: update it with the key that only runs
# scripts/mac-update there (scripts/mac-update-setup.sh on the mini). The Mac
# pulls origin, so it gets this checkout's HEAD only once that is pushed.
if [ "${1:-}" = mac ]; then
  shift
  case "${1:-}" in
    status) req=status ;;
    "") req="update $(git -C "$HERE" rev-parse HEAD)" ;;
    *) die "mac takes status or nothing: $*" ;;
  esac
  [ $# -le 1 ] || die "mac takes status or nothing: $*"
  if [ "$(uname)" = "Darwin" ]; then
    # shellcheck disable=SC2086 # two plain words
    exec sh "$HERE/scripts/mac-update" $req
  fi
  key="$HOME/.ssh/canopy_mac_update"
  [ -f "$key" ] || die "no Mac update key at $key; run scripts/mac-update-setup.sh on the mini's host once"
  # the file's lines: user@address, then the name the Mac's host key is
  # known under (an address alone may not be in known_hosts)
  at=$(sed -n 1p "${key}_host" 2>/dev/null || true)
  alias=$(sed -n 2p "${key}_host" 2>/dev/null || true)
  [ -n "$at" ] || die "no address in ${key}_host; run scripts/mac-update-setup.sh on the mini's host again"
  exec ssh -i "$key" -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=10 \
    -o HostKeyAlias="${alias:-${at#*@}}" -o CheckHostIP=no -o StrictHostKeyChecking=yes \
    "$at" "$req"
fi

# ---------- the Mac: hand over to a backend
# Plain strings, no arrays: the Mac's own bash is 3.2, where an empty array
# is an unbound variable under set -u.
if [ "$(uname)" = "Darwin" ]; then
  names=""
  for t in $TARGETS; do names="$names ${t%%=*}"; done
  names=${names# }
  dest_of() {
    local t
    for t in $TARGETS; do
      if [ "${t%%=*}" = "$1" ]; then printf '%s' "${t#*=}"; fi
    done
  }
  # a backend's name or "all" picks where this goes; every other word is for
  # the backend's own copy of this script
  want="" rest=""
  for a in "$@"; do
    case " $names all " in
      *" $a "*) want="$want $a" ;;
      *) rest="$rest $a" ;;
    esac
  done
  picked="" count=0
  for n in $names; do
    case "$want " in *" $n "* | *" all "*) picked="$picked $n" count=$((count + 1)) ;; esac
  done
  if [ $count = 0 ]; then picked=" ${names%% *}" count=1; fi

  git -C "$HERE" diff --quiet HEAD -- 2>/dev/null || echo "redeploy: uncommitted changes here do not reach a backend; only commits do" >&2
  head=$(git -C "$HERE" rev-parse HEAD)
  branch=$(git -C "$HERE" branch --show-current)
  [ "$branch" = main ] || die "a backend deploys main; this checkout is on $branch"
  look=0
  case "$rest " in *" status "* | *" log "*) look=1 ;; esac
  if [ $count -gt 1 ]; then
    case "$rest " in *" --shells "* | *" --force "*)
      die "--shells and --force end the shells or the work of the backend they are given: name one backend with them" ;;
    esac
  fi

  worst=0
  for n in $picked; do
    dest=$(dest_of "$n")
    if [ $count -gt 1 ]; then echo "== $n ($dest)"; fi
    code=0
    if [ $look = 1 ]; then
      ssh "$dest" "~/$CHECKOUT/scripts/redeploy.sh$rest" || code=$?
    else
      ssh "$dest" "~/$CHECKOUT/scripts/redeploy.sh --pull --expect $head$rest" || code=$?
    fi
    if [ $code -gt $worst ]; then worst=$code; fi
  done

  # A backend nobody names falls behind without a word, as De Soto did until
  # 2026-11-10, so after a deploy each one left alone is asked what it runs.
  # /api/about answers a caller with no token.
  if [ $look = 0 ] && [ $worst = 0 ]; then
    for n in $names; do
      case "$picked " in *" $n "*) continue ;; esac
      dest=$(dest_of "$n")
      at="${dest#*@}:$PORT"
      theirs=$(curl -fsS -m 4 "http://$at/api/about" 2>/dev/null | sed -n 's/.*"commit":"\([0-9a-f]\{7,40\}\)".*/\1/p' || true)
      if [ -z "$theirs" ]; then
        echo "redeploy: $n did not say what it runs (http://$at/api/about)"
      elif [ "$theirs" != "$head" ]; then
        echo "redeploy: $n runs ${theirs:0:7}, not ${head:0:7}; bun run redeploy $n"
      fi
    done
  fi
  exit $worst
fi

# ---------- a canopy shell: ask the host
if [ -z "${CANOPY_DEPLOY_HOST_SIDE:-}" ] && ! command -v docker >/dev/null 2>&1; then
  [ -f /.dockerenv ] || die "no docker here and not in a canopy container"
  key="$HOME/.ssh/canopy_deploy"
  [ -f "$key" ] || die "no deploy key at $key; run scripts/redeploy-setup.sh on the mini once"
  # where the host answers ssh: the environment, then the checkout's .env,
  # then what redeploy-setup.sh wrote beside the key for a shell that
  # cannot read .env
  host=${CANOPY_DEPLOY_HOST:-$(envval CANOPY_LISTEN)}
  home=$(envval HOST_HOME)
  user=${CANOPY_DEPLOY_USER:-${home##*/}}
  if [ -z "$host" ] && [ -f "${key}_host" ]; then
    at=$(head -1 "${key}_host")
    host=${at#*@}
    case $at in *@*) user=${CANOPY_DEPLOY_USER:-${at%@*}} ;; esac
  fi
  [ -n "$host" ] || die "no host to reach: set CANOPY_DEPLOY_HOST, or run scripts/redeploy-setup.sh on the mini again"
  exec ssh -i "$key" -o IdentitiesOnly=yes -o BatchMode=yes \
    -o HostKeyAlias=canopy-deploy-host -o UserKnownHostsFile="$HOME/.ssh/canopy_deploy_known_hosts" \
    -o StrictHostKeyChecking=yes "${user:-eric}@$host" redeploy "$@"
fi

# ---------- the host
pull=0 shells=0 restart=0 force=0 expect=""
cmd=deploy
while [ $# -gt 0 ]; do
  case $1 in
    --pull) pull=1 ;;
    --shells) shells=1 ;;
    --restart) restart=1 ;;
    --force) force=1 ;;
    --expect) expect=${2:-}; shift ;;
    status | log) cmd=$1 ;;
    *) die "unknown argument: $1" ;;
  esac
  shift
done

cd "$HERE"
mkdir -p "$LOGS"

if [ "$cmd" = log ]; then
  last=$(ls -1t "$LOGS"/*.log 2>/dev/null | head -1)
  [ -n "$last" ] || die "no deploy logged yet"
  echo "== $last"
  cat "$last"
  exit 0
fi

if [ "$cmd" = status ]; then
  echo "checkout  $(git log -1 --format='%h %s' HEAD)"
  [ -f "$LOGS/deployed" ] && echo "deployed  $(cat "$LOGS/deployed")"
  for c in canopy-shells-1 canopy-canopy-1 canopy-coord-1 canopy-coord-proxy-1 canopy-tunnel-1; do
    docker inspect -f "$c  {{.State.Status}} since {{.State.StartedAt}}" "$c" 2>/dev/null || echo "$c  missing"
  done
  # the shells also publish the coordinator bridge's gateway
  # (10.250.14.1:7850), onto the coordinator's own listener, not 7850; the
  # filter keeps it out should that mapping ever name 7850 again
  echo "port      $(docker port canopy-shells-1 7850 2>/dev/null | grep -v '^10\.250\.14\.1:' | head -1 || true)"
  echo "running   $(docker exec canopy-canopy-1 scripts/canopy-runtime version 2>/dev/null || echo unknown)"
  # /api/about's "bun" names the runtime that answers, "rust <version>"
  runtime=$(docker exec canopy-canopy-1 bun -e '
    try {
      const res = await fetch("http://127.0.0.1:7850/api/about", { signal: AbortSignal.timeout(4000) });
      const about = await res.json();
      console.log(about.bun);
    } catch { console.log("unknown"); }
  ' 2>/dev/null || echo unknown)
  echo "runtime   $runtime"
  docker compose logs canopy --tail 3 --no-log-prefix 2>/dev/null | sed 's/^/log       /'
  exit 0
fi

exec 9>"$LOGS/lock"
flock -n 9 || die "another deploy is running; redeploy.sh log shows it"

from=""
if [ $pull = 1 ]; then
  self=$(git hash-object "$HERE/scripts/redeploy.sh")
  # Where the Mac's commits come from: its own checkout, through the peer
  # remote, on a host that has one (the mini). A host with no way in to the
  # Mac (De Soto, a clone of GitHub) takes them from its origin.
  from=origin whose="origin's"
  if git remote get-url mac >/dev/null 2>&1; then from=mac whose="the Mac's"; fi
  git fetch -q "$from" main || die "could not fetch main from the $from remote"
  if git merge-base --is-ancestor "$from/main" HEAD; then
    :
  elif git merge-base --is-ancestor HEAD "$from/main"; then
    git merge -q --ff-only "$from/main" || die "could not fast-forward: the checkout has changes in the way"
  else
    die "main here and $whose have both moved; merge them first"
  fi
  # the pull brought a new copy of this script: run that one, or the deploy
  # it describes waits for the next run
  if [ "$(git hash-object "$HERE/scripts/redeploy.sh")" != "$self" ]; then
    again=()
    [ "$shells" = 1 ] && again+=(--shells)
    [ "$restart" = 1 ] && again+=(--restart)
    [ "$force" = 1 ] && again+=(--force)
    [ -n "$expect" ] && again+=(--expect "$expect")
    exec 9>&-
    exec bash "$HERE/scripts/redeploy.sh" "${again[@]}"
  fi
fi
if [ -n "$expect" ] && [ "$(git rev-parse HEAD)" != "$(git rev-parse "$expect^{commit}" 2>/dev/null)" ]; then
  # a host that pulls from origin has only what was pushed there
  if [ "$from" = origin ] && ! git cat-file -e "$expect^{commit}" 2>/dev/null; then
    die "the checkout is at $(git rev-parse --short HEAD), and origin does not have ${expect:0:7}; this host pulls from origin, so push first"
  fi
  die "the checkout is at $(git rev-parse --short HEAD), not ${expect:0:7}"
fi

log="$LOGS/$(date +%Y%m%d-%H%M%S).log"
rc="$log.rc"
sha=$(git log -1 --format='%h %s' HEAD)
# the image has no .git; these stamp /api/about and the UI with the commit
CANOPY_COMMIT=$(git rev-parse HEAD)
CANOPY_COMMITTED=$(git log -1 --format=%cI HEAD)
echo "redeploy: $sha (log $log)"

# The stages service's bind mounts, resolved the way compose resolves them
# (the environment, then .env, then the default in docker-compose.yml).
# job() runs in a detached shell that has neither envval nor .env, so they
# are worked out here and exported.
STAGE_DEV_ROOT=${DEV_ROOT:-$(envval DEV_ROOT)}
STAGE_DEV_ROOT=${STAGE_DEV_ROOT:-/home/eric/dev}
STAGE_HOST_HOME=${HOST_HOME:-$(envval HOST_HOME)}
STAGE_HOST_HOME=${STAGE_HOST_HOME:-/home/eric}

# Why compose would recreate the shells container, so the refusal names the
# cause. compose recreates when the service's config hash (environment,
# mounts, ports; not the build) moved, or when its image did. The image is
# inferred from a matching hash rather than read: on the containerd image
# store the tag's ID is the manifest list, whose provenance attestation is new
# on every build, while the container keeps the platform manifest. Names
# only, never values: they can be tokens.
shells_why() {
  local have want env names
  have=$(docker inspect -f '{{index .Config.Labels "com.docker.compose.config-hash"}}' canopy-shells-1 2>/dev/null) || {
    echo "  (no canopy-shells-1 to compare with)"
    return 0
  }
  want=$(docker compose config --hash shells 2>/dev/null | awk '$1 == "shells" { print $2 }' || true)
  if [ -n "$want" ] && [ "$want" = "$have" ]; then
    echo "  its settings are the same, so its image changed (the Dockerfile's shells stage)"
    return 0
  fi
  if command -v jq >/dev/null 2>&1; then
    env=$(docker inspect -f '{{json .Config.Env}}' canopy-shells-1 2>/dev/null || echo '[]')
    names=$(docker compose config --format json shells 2>/dev/null | jq -r --argjson env "$env" '
      ($env | map(capture("^(?<k>[^=]*)=(?<v>.*)$"; "s") | {(.k): .v}) | add // {}) as $have
      | (.services.shells.environment // {}) | to_entries[]
      | select($have[.key] != (.value // "")) | .key' | paste -sd, - | sed 's/,/, /g' || true)
  fi
  if [ -n "${names:-}" ]; then
    echo "  its environment changed: $names (compose reads it from .env)"
  else
    echo "  its settings in docker-compose.yml or .env changed (a mount, a port or the like)"
  fi
}

# A memory cap on each container that runs agents, half of the host's memory
# apiece. Without one a runaway build in a shell takes the whole host down to
# the kernel's last resort, and the other stacks with it (the mini's shells
# have peaked at 12 of its 31 GB). At the cap the kernel kills the largest
# process inside that container and nothing else. `docker update` reaches a
# running container, and a cap in docker-compose.yml would change the shells'
# config hash, so the next deploy would have to end every shell to set it.
cap_memory() {
  local total c
  total=$(docker info -f '{{.MemTotal}}' 2>/dev/null) || total=0
  case $total in '' | 0 | *[!0-9]*) echo "warning: docker did not say how much memory this host has, so no container is capped"; return 0 ;; esac
  for c in canopy-shells-1 canopy-canopy-1 canopy-stages-1 canopy-coord-1; do
    docker update --memory "$((total / 2))" --memory-swap "$((total / 2 + total / 8))" "$c" >/dev/null 2>&1 ||
      echo "warning: could not cap the memory of $c"
  done
  echo "capped each agent container at $((total / 2 / 1048576)) MB"
}

# the whole deploy, detached from this session
job() {
  set -o pipefail
  echo "== $(date) deploying $sha"
  docker compose build || { echo "build failed"; return 1; }
  # a bind mount's missing host folder is made by docker, as root, and the
  # shells container's user could never write a login into it
  mkdir -p "$HOME/.convex" || { echo "could not make $HOME/.convex"; return 1; }
  # agy's login folder (FR-081), mounted into the shells and canopy
  mkdir -p "$HOME/.gemini" || { echo "could not make $HOME/.gemini"; return 1; }
  # the same for the stages: a root .shared would stop canopy copying a
  # stage's inputs in, and a root login folder would keep the stages' own
  # claude and codex logins out
  mkdir -p "$STAGE_DEV_ROOT/_incubator" "$STAGE_DEV_ROOT/_incubator/.shared" \
    "$STAGE_HOST_HOME/.config/canopy-stages/claude" "$STAGE_HOST_HOME/.config/canopy-stages/codex" ||
    { echo "could not make the stages folders; up would make them as root"; return 1; }
  # the coordinator's runner: its seeds (canopy makes a 0700 folder per run
  # there) and its own claude and codex logins. Made whether or not .env
  # turns the coordinator on, since coord always runs and canopy always
  # mounts the seeds
  mkdir -p "$STAGE_HOST_HOME/.local/share/canopy-coord/seeds" \
    "$STAGE_HOST_HOME/.config/canopy-coord/claude" "$STAGE_HOST_HOME/.config/canopy-coord/codex" &&
    chmod 700 "$STAGE_HOST_HOME/.local/share/canopy-coord/seeds" ||
    { echo "could not make the coordinator's folders; up would make them as root"; return 1; }
  # the secrets service writes the MCP env files here as root and chowns each
  # to the folder's owner; a folder docker made would be root's, and 0700
  # keeps every other user out
  mkdir -p "$STAGE_HOST_HOME/.claude/mcp-env" && chmod 700 "$STAGE_HOST_HOME/.claude/mcp-env" ||
    { echo "could not make $STAGE_HOST_HOME/.claude/mcp-env; up would make it as root"; return 1; }
  # the folder of canopy's own .env (docs/deploy.md "Where .env lives"); the
  # secrets service mounts it to keep that file as a sink. A host that keeps
  # .env in the checkout has none yet, and docker would make it as root
  mkdir -p "$STAGE_HOST_HOME/.config/canopy-deploy" && chmod 700 "$STAGE_HOST_HOME/.config/canopy-deploy" ||
    { echo "could not make $STAGE_HOST_HOME/.config/canopy-deploy; up would make it as root"; return 1; }
  # the restart key's folder (scripts/restart-setup.sh fills it); the
  # secrets service mounts it read-only, so a root-made one would stay empty
  mkdir -p "$STAGE_HOST_HOME/.config/canopy-restart" && chmod 700 "$STAGE_HOST_HOME/.config/canopy-restart" ||
    { echo "could not make $STAGE_HOST_HOME/.config/canopy-restart; up would make it as root"; return 1; }
  # what up would do, read once; a grep -q on the pipe itself can exit before
  # compose has written everything, and pipefail turns that SIGPIPE into a miss
  plan=$(docker compose --dry-run up -d 2>&1 || true)
  if grep -q 'canopy-shells-1.*Recreate' <<<"$plan"; then
    if [ "$shells" != 1 ]; then
      echo "this deploy recreates the shells container, which ends every shell:"
      shells_why
      echo "run it again with --shells when nothing needs them."
      return 3
    fi
    echo "recreating the shells container, which ends every shell:"
    shells_why
  fi
  # Recreating canopy cuts off what it has going: a run working or waiting on
  # a prompt, a coordinator with cards queued or running, a flow or fleet
  # mid-step, a landing entry rebasing, in setup, at its gate, running its
  # scenarios or landing. Any of those stops the deploy with exit 4 unless
  # --force. Only a plan that leaves canopy running as it is (the same commit
  # rebuilds to the same image) without --restart skips the check; a plan
  # this cannot read is checked. canopy is asked inside its container, where
  # it serves whether or not the host has its port: a failed bind publishes
  # none, and the tunnel reaches canopy all the same. A canopy that cannot be
  # asked has nothing going only when its container is not running; one
  # whose container runs (or is paused) but that does not answer stops the
  # deploy with exit 4 as well, since this cannot tell what a restart would
  # cut off.
  if [ "$force" != 1 ] && { [ "$restart" = 1 ] || ! grep -q 'canopy-canopy-1.*Running' <<<"$plan" ||
    grep -Eq 'canopy-(canopy|shells)-1.*Recreate' <<<"$plan"; }; then
    # GET one of canopy's routes from inside its container, where the
    # readiness probe below asks too: the body on a 2xx, exit 22 on another
    # status (as curl -f), any other code when canopy could not be asked (no
    # container to run in, no answer within 10 seconds)
    ask_canopy() {
      docker exec canopy-canopy-1 bun -e '
        try {
          const res = await fetch("http://127.0.0.1:7850/api/" + process.argv[1], { signal: AbortSignal.timeout(10000) });
          if (!res.ok) process.exit(22);
          await Bun.write(Bun.stdout, await res.text());
        } catch { process.exit(7); }
      ' "$1" 2>/dev/null
    }
    got=0
    older=0
    # /api/going is what canopy has going, and it answers a caller with no
    # token, which this host is. A canopy from before that route (a 404)
    # is asked the old way, through the four lists it still tells anyone.
    # Once every backend has been deployed from a canopy with /api/going,
    # the older branch below can go.
    going=$(ask_canopy going) || got=$?
    if [ "$got" = 22 ]; then
      got=0
      older=1
      runs=$(ask_canopy runs) || got=$?
    fi
    if [ "$got" != 0 ] && [ "$got" != 22 ]; then
      # a restarting container (a crash loop) holds no canopy to cut off; a
      # paused one holds canopy as it was
      state=$(docker inspect -f '{{.State.Status}}' canopy-canopy-1 2>/dev/null || true)
      case $state in
        running | paused)
          echo "canopy's container is $state, but canopy did not say what it has going, so this cannot tell what a restart cuts off."
          echo "check canopy, or run it again with --force."
          return 4
          ;;
      esac
      echo "canopy is not running${state:+ (its container is $state)}, so nothing there is cut off"
    elif [ "$got" = 22 ]; then
      echo "canopy answers but would not say what it has going, so this cannot tell what a restart cuts off."
      echo "check canopy, or run it again with --force."
      return 1
    elif ! command -v jq >/dev/null 2>&1; then
      echo "canopy answers, but this host has no jq to read what it has going."
      echo "install jq, or run it again with --force."
      return 1
    else
      if [ "$older" = 1 ]; then
        # a route that does not answer (an older backend) has nothing going
        # a coordinator between turns still has work going while any of its
        # cards is queued or running: recreating canopy drops its queue
        work=$(
          jq -r '.[] | ([.tasks[]? | select(.state == "queued" or .state == "running")] | length) as $cards
            | select(.status == "working" or .status == "waiting" or (.action == "coordinate" and .status == "idle" and $cards > 0))
            | "  run \(.id)  \(.repoId)  \(.verb), \(if .status == "waiting" then "waiting on a prompt"
              elif .status == "idle" then "idle with \($cards) card\(if $cards == 1 then "" else "s" end) queued or running"
              elif (.progress // "") != "" then .progress else "working" end)"' <<<"$runs"
          ask_canopy flows | jq -r '.[] | select(.status == "working" or .status == "waiting")
            | "  flow \(.id)  \(.repoId)  \(.verb), at step \(.steps[.current].name // .current)\(if .status == "waiting" then ", waiting on a prompt" else "" end)"'
          ask_canopy fleets | jq -r '.[] | select(.status == "working")
            | [.repos[].repoId] as $r
            | "  fleet \(.id)  \($r[:3] | join(", "))\(if ($r | length) > 3 then " and \(($r | length) - 3) more" else "" end)  \(.verb)"'
          ask_canopy landing | jq -r '.entries[]?
            | select(.state == "rebasing" or .state == "setup" or .state == "gate" or .state == "scenarios" or .state == "landing")
            | "  landing \(.id)  \(.repoId)  \(.state)\(if .gate then " (\(.gate))" else "" end), \(.branch)"'
        )
      else
        # canopy picks what counts (src/core/going.ts): a run working or
        # waiting on a prompt, a coordinator between turns with a card queued
        # or running, a flow working or waiting, a fleet working, a landing
        # entry rebasing, in setup, at its gate, running its scenarios or
        # landing
        work=$(jq -r '.going[] | "  \(.kind) \(.id)  \(.repo)  \(.doing)"' <<<"$going" 2>/dev/null) || {
          echo "canopy answers, but what it said it has going could not be read."
          echo "check canopy, or run it again with --force."
          return 1
        }
      fi
      if [ -n "$work" ]; then
        echo "canopy has work going that recreating its container would cut off:"
        printf '%s\n' "$work"
        echo "wait for it to finish, or run it again with --force to cut it off."
        return 4
      fi
      echo "canopy has no work going that recreating it would cut off"
    fi
  fi
  before=$(docker inspect -f '{{.Id}}' canopy-canopy-1 2>/dev/null || true)
  docker compose up -d || {
    echo "up failed; what holds 7850:"
    ss -ltnp 2>/dev/null | grep ':7850 ' || true
    return 1
  }
  # up leaves a container alone when nothing in it changed (the same commit
  # rebuilds to the same image); --restart asks for a fresh one anyway
  if [ "$restart" = 1 ] && [ "$(docker inspect -f '{{.Id}}' canopy-canopy-1 2>/dev/null || true)" = "$before" ]; then
    echo "recreating the canopy container: nothing in it changed"
    docker compose up -d --no-deps --force-recreate canopy || { echo "could not recreate the canopy container"; return 1; }
  fi
  ready=0
  for _ in $(seq 1 30); do
    # Probe inside the container's network namespace and require this build:
    # an old startup log or a published port does not prove it is serving.
    if docker compose exec -T canopy bun -e '
      try {
        const res = await fetch("http://127.0.0.1:7850/api/about", { signal: AbortSignal.timeout(1000) });
        const about = await res.json();
        process.exit(res.ok && about.commit === process.argv[1] ? 0 : 1);
      } catch { process.exit(1); }
    ' "$CANOPY_COMMIT" >/dev/null 2>&1; then ready=1; break; fi
    sleep 1
  done
  if [ "$ready" != 1 ]; then
    echo "backend did not become ready at $CANOPY_COMMIT"
    docker compose logs canopy --tail 20 --no-log-prefix
    return 1
  fi
  cap_memory
  # A peer's ssh key runs `peers gate` on this host through
  # scripts/canopy-runtime, which runs the release build in this checkout, so
  # the host gets the canopy-rs this image built. A rename, so a running gate
  # keeps its file.
  if mkdir -p rust/target/release &&
    docker cp canopy-canopy-1:/app/rust/target/release/canopy-rs rust/target/release/canopy-rs.new >/dev/null 2>&1 &&
    mv -f rust/target/release/canopy-rs.new rust/target/release/canopy-rs; then
    echo "copied canopy-rs to rust/target/release for a peer's gate on this host"
  else
    echo "warning: could not copy canopy-rs out of the canopy container; a peer's gate on this host will fail"
  fi
  port=$(docker port canopy-shells-1 7850 2>/dev/null | grep -v '^10\.250\.14\.1:' | head -1 || true)
  [ -n "$port" ] || { echo "the shells container has no published port; free 7850 and run: docker compose up -d --force-recreate shells canopy"; return 1; }
  docker compose logs canopy --tail 4 --no-log-prefix
  echo "$sha on $port, $(date)" >"$LOGS/deployed"
  echo "== deployed $sha on $port"
}
export -f job shells_why cap_memory
export sha shells restart force LOGS CANOPY_COMMIT CANOPY_COMMITTED STAGE_DEV_ROOT STAGE_HOST_HOME
setsid nohup bash -c 'job; echo $? > "$0"' "$rc" >"$log" 2>&1 </dev/null &

# follow along; if this session goes, the deploy carries on
tail -n +1 -F "$log" 2>/dev/null &
tailer=$!
while [ ! -s "$rc" ]; do sleep 1; done
sleep 0.5
kill $tailer 2>/dev/null || true
code=$(cat "$rc")
ls -1t "$LOGS"/*.log | tail -n +21 | xargs -r rm -f
find "$LOGS" -name '*.rc' -mtime +7 -delete 2>/dev/null || true
exit "$code"
