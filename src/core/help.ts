/**
 * The CLI's usage text, plain. The CLI prints it with the name in bold; the
 * web UI's command line reads its verbs, usage and words from it, so the
 * two never describe different commands. Browser-safe.
 */

export const HELP_TEXT = `canopy — multi-repo git cockpit

usage:
  canopy [dir]                       tree of every repo under dir (default: .)
  canopy status [dir]                only repos that need attention
  canopy ui [dir] [--port N]        start the web UI and open the browser
    --no-open                       start it without opening a browser tab
  canopy helper [--backend URL]     lend this machine's desktop openers to a shared backend
    --name N | --openers a,b        what to register as (default: the hostname, what is installed)
    --pair [--code CODE]            first get a helper token from the backend (approve it in the inbox)
    --no-emulators                  offer no iOS simulators or Android emulators for previews
  canopy auth login [--backend URL] [--code CODE]   sign this CLI in to a backend
  canopy auth logout | status       sign out (ends this CLI's session) | show the mode, who you are and what your token holds
  canopy auth join <invite code>    sign this CLI in with an invite, as the person it was made for
  canopy people [list]              who is on the backend: id, name, role, teams, who is on now and invites waiting
  canopy people add "<name>"        add a person and print their invite; --role owner|admin|member|viewer (member), --team <team>, --no-invite, --hours N
  canopy people invite <person>     a new invite for a person (good once, 72 hours unless --hours N); uninvite <person> drops theirs
  canopy people role <person> <role>   change a role; rename <person> "<name>"; team <person> <team>[,<team>] | none
  canopy people off | on | remove <person>   sign a person out of everything and hold them off | let them back | remove them
  canopy people me [--name "<name>"]   who this token is held for and what it holds; --name renames you
  canopy people teams               the teams; teams add "<name>" [--folder <path>]..., teams set <team> [--name N] [--folder P]..., teams remove <team>
  canopy people activity            who did what, newest first; --person <person>, --limit N
  canopy tenant add <name> --root <dir>   a canopy of its own on this host for a group that must not reach your files (run on the host)
                                    --port 7880-7899, --origins <origin,...>, --url <address your page dials>, --dry-run
  canopy tenant list | up <name> | remove <name> [--purge]   the tenants here | start one again on the new build | stop one and drop it from the registry
  canopy commit <repo> -m "msg"     commit staged changes
  canopy commit <repo> --ai [--all] [--push]   AI message; --all stages everything
  canopy suggest <repo>              print an AI-suggested commit message
  canopy push <repo>                 push the checked-out branch
  canopy pull <repo>                 fast-forward the checked-out branch
  canopy open <repo> [--app <app>]   open the repo in an app (default: kitty)
    --app kitty|terminal|code|finder|agent|herdr
                                     agent: the repo's agent (claude or codex, as
                                     its shell route says) in a terminal
                                     herdr: the same, in a herdr workspace
  canopy ws                          list workspaces
  canopy ws create <name> <dirs...>  group repos into a workspace
  canopy ws add <name> <dirs...>
  canopy ws rm <name> [dir]          remove a repo, or the whole workspace
  canopy ws open <name> [--app code|kitty|terminal|finder|agent|herdr]
  canopy launch <repo>               builds here, then the repo's releases and open pull requests
  canopy launch <repo> <tag>         install that release for this machine if needed, then launch it
  canopy launch <repo> --pr N        check the pull request out as a worktree, build it, launch it
  canopy launch <repo> --here        build this checkout with its build line, then launch it
  canopy launch <repo> --rm <build>  remove an installed release (release:<tag>) or worktree (pr:N)
  canopy launch <repo> --build "…" | --run "…" | --asset "glob" | --open "…"   set the launch lines
  canopy library [--root dir] <command> [args...]
                                     organize projects, links, tags, health, and dev servers
  canopy library sync [--status]     pull the other backends' Library entries now, or show where that stands
  canopy library sync --seed | --adopt <backend>   join: this copy starts it, or take that backend's whole
  canopy library sync --accept <backend>           let a held mass deletion from that backend through
  canopy source                      list the extra folders the UI scans
  canopy source add <dir> [--host h] [--label l]   scan another folder; --host for one over ssh
  canopy source add --forgejo <url> [--token f]    list a self-hosted Forgejo's repos
  canopy source rm <id>              stop scanning it
  canopy peers status                this machine's name, sync mode, and its peers
  canopy peers init                  set up each peer's git remote in every repo
  canopy peers sync [id]             fetch every peer once, fast-forward, list WIP
  canopy peers take <id> <peer> [branch]    land a peer's WIP here
  canopy peers track <id> <peer> <branch>   a local branch at a peer's tip
  canopy peers seed <id>             copy allowlisted ignored files from a peer
    [--root dir] [--backend URL]     init/sync/take/track/seed work on the folder this machine's
                                     backend scans, or --root; never the current directory
  canopy peers gate --root dir       what a peer key's authorized_keys entry runs
  canopy new "<idea>" [--file f]... [--url u]... [--repo url]
                                     start a project in the incubator; prints its link
                                     one url alone is the repo when it reads as one, else a link; -- ends the flags
    --backend URL                    the backend (default: $CANOPY_API, else 127.0.0.1:7850)
  canopy incubator [list] [--json]   the incubator's projects: id, status, title, and why each waits
  canopy incubator show <id> [--json]   one project: why it waits, clarify's questions, a hand-off's review, intent, inputs
  canopy incubator answer <id> "<answer>"...   answer clarify's questions in order; a number picks that option, "" skips one
  canopy incubator answer <id> --skip   go on assumptions: research goes on with what clarify assumed
  canopy incubator resume <id> [--retry]   a parked project goes on; past a judge's no, with the work as it is;
                                     --retry runs the step again, or sends the work back to the step that made it
  canopy incubator stop <id>         end the project; the seed, the inputs and the vault note stay
  canopy incubator dismiss <id>      take an ended project off the list
  canopy incubator add <id> ["<words>"] [--file f]... [--url u]...   more input; clarify reads it before the next stage
  canopy incubator handoff <id> --yes <head> | --no ["<reason>"]   push an extend's branch at the head show printed, or decline it
  canopy incubator pick-check        run in a seed by scout's check: is .canopy/pick.json one canopy takes
    --backend URL                    the backend (default: $CANOPY_API, else 127.0.0.1:7850)
  canopy ranger [status]             the always-on agent on a backend, and its wakes
    --backend URL                    the backend (default: $CANOPY_API, else 127.0.0.1:7850)
  canopy ranger on | off | restart | fresh   turn it on or off, restart it, or a fresh conversation
  canopy ranger say "message"        DM it through the backend's tailchan
  canopy ranger wake <when> "prompt" wake it later: in 30m, 14:00, an ISO time
    --cron "0 8 * * *" | --run <id>  on a cron line instead, or when a run ends
  canopy ranger unwake <id>          remove a wake
  canopy sweep                       idle shells, chats, runs and PRs a backend offers for closing
  canopy sweep --yes [--kind shell,chat,run,transcript,pr]   close the ticked ones; a kind named closes all it may (pr only when named, never a draft)
    --backend URL                    the backend (default: $CANOPY_API, else 127.0.0.1:7850)
  canopy note add "<text>"           jot a note on the backend; --repo <id or path> puts it on a repo
    --at <time>                      and remind: in 30m, 14:00, an ISO time; it lands in the inbox then
  canopy note list [--all]           the open notes, reminders first; --all shows the done ones too
  canopy note done <id>              mark a note done; canopy note delete <id> removes it
    --backend URL                    the backend (default: $CANOPY_API, else 127.0.0.1:7850)
  canopy clip "<text>"               keep text on canopy's clipboard, on every page and device; no text reads stdin
  canopy clip --file <path>          keep a picture, a PDF or any file up to 25 MB as a clip
  canopy clip list [-n N] [--json]   the newest clips on every backend: count, id, when, source, kind, text or name
  canopy clip get [N | id] [-o path] print a clip's text as copied (the newest by default), or write a file clip to path
  canopy clip pin|unpin|rm <id>      keep a clip past the cap and the age, or drop it; canopy clip clear drops the unpinned
    --backend URL, --on NAME         one backend only (default: every backend the home one lists)
  canopy run                         the runs kept on disk, newest first: id, when, repo, what, status, cost
  canopy run show <id>               a kept run's head and timeline (a live run's too)
  canopy run show <id> --wire        a finished run's steps as its kept wire replays them, with the prompts it asked
  canopy run export <id> [--out f]   its transcript as markdown, to stdout or a file, secrets redacted
  canopy run prune                   remove kept runs past the sweep's transcript span; a live branch's or an open PR's stays
  canopy run ls                      the runs still going, oldest first: id, started, repo, state, what, and the name each goes by
  canopy run name <id> <words…>      give a live run a name of your own; canopy names each from its first message otherwise
  canopy run side <id> <words…>      ask a side question beside a live run: a chat forked from its session answers, and the run gets no message and works on
    --model NAME                     the model that answers, for this chat alone (default: the repo's chat setting)
  canopy run model <id> <model>      another model for a side question's next messages, between its turns
  canopy run stop <id>               end a live run; a chat between turns closes
    --backend URL                    the backend (default: $CANOPY_API, else 127.0.0.1:7850)
  canopy awake [off|always|working]  keep the backend's machine from idle sleep: never, always, or while an agent there works
    --backend URL                    the backend (default: $CANOPY_API, else 127.0.0.1:7850)
  canopy push test | ls              one push to every subscribed browser and phone | what is subscribed on the backend
    --backend URL                    the backend (default: $CANOPY_API, else 127.0.0.1:7850)
  canopy costs [--days 1|7|30] [--share]
                                     what the paid services spent across every backend the home one lists, by service and by repo;
                                     --share adds the tooling share, dollars and Claude sessions, and eight weeks of it
    --on NAME / --backend URL        as canopy health
  canopy loadouts [--json]           the loadouts kit.json offers a run, the skills always on, the defaults by repo,
                                     machine and everywhere, each provider's state on the backend, and what kit.json got wrong
  canopy loadouts resolve <repo> [--action propose]
                                     the loadout a start in the repo takes when it names none, and the defaults passed over
  canopy loadouts adopt|restore <provider>
                                     move the backend's own providers/<id>.json aside for kit.json's, or put it back
    --backend URL | --on NAME        select the backend
  canopy capacity [--json]           each backend's usage windows, the limit hit that holds work, and the starts held for capacity
  canopy capacity read               read the windows now
  canopy capacity release <id>       start one held start now, as interactive
  canopy capacity set [--low N] [--normal N] [--weekly N] [--usd N|none]
                                     the governor's holds (0.7 or 70%) and what a 5-hour window is worth in Claude dollars
    --on NAME / --backend URL        as canopy health
  canopy health [--bad] [--repo R] [--canopy] [--json]
                                     every check on every backend the home one lists; exit 1 while one is down
    --on NAME                        only that backend (checks, add and rm speak to it too)
    --backend URL                    the home backend, asked alone (default: $CANOPY_API, else 127.0.0.1:7850)
  canopy health show <id>            one check: why, how it heals, its last 20 changes
  canopy health heal <id>            heal one check now (--on NAME when two backends have it)
  canopy health watch [--bad] [--repo R]   follow the checks as they change
  canopy health checks <repo>        a repo's checks as defined, and its file's errors
  canopy health add <repo> <name> --http URL | --port N | --task T | --compose S | --command CMD
                    [--fix CMD] [--heal auto|button|none] [--while TASK] [--every S]
                                     a check in canopy's config; --while runs it only while that task does
  canopy health rm <repo> <name>     take one of canopy's checks away
  canopy kit [status|apply]          the skills every agent has on every machine, and linking them
    --machine M | --dry-run          one machine only; apply says what it would do and changes nothing
  canopy plugins [list] [--machine M] [--agent claude|codex]   every agent plugin on every machine, its state and MCP servers
  canopy plugins install|uninstall|update|enable|disable <name@marketplace> --machine M [--agent claude|codex]
                                     one plugin op through the agent's CLI there (codex's on and off: config.toml); --accept SHA256 runs a command the marketplace declares
  canopy plugins search [words] --machine M [--agent claude|codex] [--limit N]   what that machine's marketplaces offer
  canopy plugins marketplace add <source> | remove <name> | update <name> --machine M [--agent claude|codex]
  canopy plugins commit [--machine M] [--dry-run]   commit and push dotclaude's settings.json where kit.json marks commits; --dry-run shows it only
  canopy mcp                         an MCP server on stdio for the agent that started it: canopy's tools with the rights of $CANOPY_TOKEN
  canopy mcp tools                   the tools that token holds, one per line
  canopy run <repo> <action> [-m note] [--times 1|2|3] [--profiles a,b,c] [--reviewers 2] [--auto-land] [--pr]   start one branch run or a group to compare
  canopy run <repo> <action> --tools|--no-tools   canopy's tools on or off for this run, over its settings
  canopy run <repo> <action> --name "words"   the run's name, in place of one cut from its note
  canopy run <repo> <action> --loadout NAME   start one run with a loadout from kit.json: its model, effort, skills and servers;
                                     with none, a run takes no loadout; without the flag, the repo's, machine's or kit's default
    --priority interactive|normal|low  who goes first when the plan's window runs low; a group is low unless raised
    --backend URL | --on NAME       select the backend that owns the repo
  canopy runs child <repo> --note text --parent <run> [--action ask|propose]   start a child of a live run, as its canopy_run_start would
    --backend URL | --on NAME       select the backend that owns the repo
  canopy run pickup <flow>          take up a stopped flow; prints its id and status
    --backend URL | --on NAME       select the backend that owns the flow
  canopy coordinator [--json]       the live coordinators: id, repo, held, card counts, the goal's first line
  canopy coordinator <run> [--json]   one coordinator's cards: id, state, repo, loadout, workflow, after, files, tree, sprout <id>, title
  canopy coordinator hold <run>     start no card of the goal until resumed; running children go on
  canopy coordinator resume <run>   lift a hold
  canopy coordinator start <run> [id ...]   start these cards, or every proposed one
  canopy coordinator new <goal> [--repo R ...] [--file PATH ...] [--model M] [--effort E] [--manager M] [--on NAME]
                                    start a goal from the top at no repo; prints the run id and its link
                                    --manager runs it under that standing manager, on its repos unless --repo names others
    --backend URL | --on NAME       select the backend that owns the goal
  canopy manager [--json]           the standing managers: id, name, repos, goals, memory lines, proposed lines
                                    name a manager by its id or by its name in any case
  canopy manager add <name> --repo <id>...   make one over these repos; prints its id
  canopy manager edit <manager> [--name N] [--repo <id>...]   rename it, or give it these repos in place of its own
  canopy manager rm <manager>       remove it; its folder is kept under managers/.removed
  canopy manager status <manager> [--json]   the status digest of its repos: branch, runs, trees, PRs, landing
  canopy manager memory <manager> [--json]   print what it remembers
  canopy manager memory <manager> set <file|->   replace the memory from a file, or stdin for -
  canopy manager memory <manager> add <line>   append one line
  canopy manager memory <manager> undo   bring back the text before the newest, as a new version
  canopy manager memory <manager> versions [--json]   the kept texts, newest first: number, time, by, size, first line
  canopy manager memory <manager> restore <n>   bring back version n's text, as a new version
  canopy manager proposed <manager> [--json]   the lines the manager wants kept
  canopy manager keep <manager> <proposal>   add a proposed line to the memory
  canopy manager drop <manager> <proposal>   throw a proposed line away
    --backend URL | --on NAME       select the backend that holds the manager
  canopy groups [repo]              list best-of-N groups and each member's branch, state and profile
  canopy groups pick <group> <run>  choose a green member as the winner
    --backend URL | --on NAME       select the backend that owns the group
  canopy land <run>                  a ready branch run into its repo's landing queue: rebase, gates, fast-forward; never a push
  canopy land followup <branch> [-m words]   send a ready, stopped or failed branch run back for another pass; prints the new run's id
  canopy queue [repo]                every landing queue: queued in order, sent back and why, ready to land
  canopy collisions [repo]           runs on one repo editing the same files right now, and what they share; never a hold
  canopy worktrees [repo] [--json]   every run and warm worktree on the backend, the failed refills, the orphans and the free disk
  canopy worktrees warm <repo> [N]   keep N prepared worktrees for the repo on this machine; no N takes the gates file's warm
  canopy worktrees prune [repo]      remove orphans and stale warm trees and forget failed refills, so the pool tries again
  canopy worktrees add <repo> <branch> [--base REF] [--no-caches] [--no-sync]   keep a worktree on the branch (new, from the base) with setup run and build caches cloned in; it follows its base unless --no-sync
  canopy worktrees sync <repo> <branch>   rebase a kept worktree onto its base now, uncommitted work stashed and put back
  canopy worktrees auto <repo> <branch> on|off   whether the worktree follows its base by itself, rebased whenever the base moves
  canopy worktrees merge <repo> <branch> [--no-squash] [--no-commit] [--keep]   commit, squash, rebase onto the base, run the gates, fast-forward the base, remove the tree and branch
  canopy worktrees clean [repo]      remove the kept worktrees already merged into their base (the default branch when the base branch is gone) that hold nothing and no run, branch and all
  canopy worktrees rm <repo> <branch> [--force] [--delete-branch]   remove a kept worktree; refused while it holds changes, commits or shells unless forced
  canopy worktrees path <repo> <branch>   print a kept worktree's folder
  canopy worktrees start <repo> <run branch> [task]   run a task, the dev task unless named, in a run's worktree on a port of its own
  canopy worktrees stop <repo> <run branch> [task]    stop it; the worktree stays
  canopy worktrees shell-init        print the cw function: cw <branch> changes into the kept worktree for the repo the shell sits in
  canopy floorplan <repo> [--json]   the repo's map (Floorplan): whether there is one, its size and age, what changed since, its server and the run drawing it
  canopy floorplan <repo> make|update [-m note] [--developers]   a Claude run draws the map into floorplan/, or refreshes it; --developers writes it for developers
  canopy floorplan <repo> open|stop  start the map's own server on the backend (the map section frames it), or stop it
    --backend URL | --on NAME       select the backend that owns the repo
  canopy archify <repo> [--json]     the repo's diagrams (Archify) under .archify/: each one's folder, title, type, age and checks, and the run drawing one
  canopy archify <repo> make [--type T] [-m note]   a Claude run draws a checked, interactive diagram (auto, architecture, workflow, sequence, dataflow, lifecycle, erd, class, tree, timeline, waterfall or explainer); no note draws the architecture
  canopy archify <repo> revise <diagram> -m note   a Claude run changes a diagram as the note says and checks it again
  canopy archify <repo> save <diagram> [file]   save a diagram's page here as one HTML file
  canopy archify <repo> rm <diagram>            remove a diagram's folder; one the repo tracks is refused
    --backend URL | --on NAME       select the backend that owns the repo
  canopy diagnosis <repo> [--json]   the repo's Architecture Diagnosis in .archify/diagnosis/: its findings, what to look at first and what changed since the analysis before
  canopy diagnosis <repo> run [--language L] [--no-wait]   the backend reads the code with Archify's Code Analysis (auto, ts, py, java, go, rust, c, cpp) and waits for the result; no model runs
  canopy diagnosis <repo> save [file]   save the diagnosis's page here as one HTML file
  canopy diagnosis <repo> rm         remove the diagnosis's folder; one the repo tracks is refused
    --backend URL | --on NAME       select the backend that owns the repo
  canopy fr [--all] [--json]         the feature numbers reserved in the repo this shell sits in, who holds each, and the next free one
  canopy fr reserve [-m title]       take the next free FR number before writing it anywhere: no other session in this repo, in any worktree or on any machine that shares its origin, gets the same one
  canopy fr next                     the next free number, reserving nothing
  canopy fr check                    exit 1 when FEATURES.md gives one number to two entries
    -C dir                          the repo, in place of the folder the shell sits in
  canopy understand <repo> [--json]  the repo's knowledge graph (Understand-Anything) in .ua/: its nodes, files and layers, its age, the commits since, its viewer and the run making it
  canopy understand <repo> make|update|rebuild [-m note]   a Claude run makes the graph, refreshes what changed, or rebuilds it from nothing; the first on a backend prepares the plugin there
  canopy understand <repo> open|stop|prepare   start the graph's viewer on the backend (the map section frames it), stop it, or only prepare the plugin
    --backend URL | --on NAME       select the backend that owns the repo
  canopy scenarios <repo>            the repo's holdout scenarios, name and kind; the text never leaves the server's config dir
  canopy scenarios <repo> add <name> [--judge] [--run CMD]   a new scenario file under <configDir>/scenarios/<repo key>/; edit it there
  canopy scenarios <repo> run [<run>]   run the set against a branch run's worktree, else against the main checkout
  canopy workflow show <name> [--repo R] [--dot]   a workflow's steps, one line each, indented by what they wait for;
                                     --dot prints Graphviz DOT; --repo asks the backend, which marks the repo's modes (repo)
  canopy workflow check <file>       parse a workflow file and print its error, or its steps; exit 1 when it does not parse
  canopy workflow list [--repo R]    the workflows a repo can run, or this machine's bundled and user ones, with their problems
  canopy pr <run> [--draft]          push a ready branch run and open a PR on GitHub in place of landing it
  canopy pr rebase <run>             rebase a PR's branch onto its target by hand and push it with a lease on the commit canopy pushed last
  canopy prs [repo]                  every PR branch runs opened: where it stands, its checks, auto-fix and auto-merge
  canopy issues [repo] [--needs-you]  every GitHub or Forgejo issue a trigger rule took: its state, branch, PR and what it needs; --needs-you keeps the ones waiting on you
  canopy work [--repo R] [--state S] every work item: id, state, repos, title and its newest line
  canopy work show <id>              the item in full: what served it and every line on it
  canopy work note [<id>] "<text>"   a line on an item; in a run's worktree the id is read off the branch
  canopy work close <id> --landed | --dropped [-m why]  end an item by hand; refused while a run on it is going
  canopy secrets [list] [--json]     the secret store's names, tags, rotation dates and sinks; never a value
  canopy secrets status [--json]     this backend's copy: commit, refusals, the key's lock, sink drift; exit 1 on drift
  canopy secrets unlock              unlock this machine's key (asks for its passphrase); its sinks are written then
  canopy secrets pin <key> [--remote URL]   trust the mini's signing key, and where to pull eric/secrets from
  canopy secrets recover <checkout> --breakglass FILE --out DIR
                                     rebuild the mini's keys from the break-glass identity; commits nothing
  canopy health lint [dir]           read a repo's .canopy/health.json, exit 1 on a bad entry
  canopy health init [dir]           write a starter .canopy/health.json
  canopy spec status [dir]           every repo against the shared repo spec
  canopy spec sync <repo> [--visual | --doc]   write the spec's blocks into a repo
                                     --visual adds DESIGN.md, --doc keeps only SPEC.md
  canopy spec check [repo]           exit 1 unless the repo's spec text is in sync
  canopy spec drift [repo] [--all]   the newest spec-converge report per repo and where its fix stands
                                     --all keeps the repos whose check found nothing
  canopy version                     the version and the commit this canopy was built from

canopy help <command>, or --help after one, prints only that command's lines and runs nothing.

every command except source also takes:
    --token T                        the caller token to send (default: the token file for the backend, else $CANOPY_TOKEN)
`;

/** --help or -h among a command's words, before any -- that hands the rest
 *  to another program */
export function asksHelp(args: readonly string[]): boolean {
  const end = args.indexOf("--");
  return (end === -1 ? args : args.slice(0, end)).some((a) => a === "--help" || a === "-h");
}

/** words the CLI takes for another command's: notes is note, and tree is
 *  the bare canopy [dir] */
const SAME_AS: Readonly<Record<string, string>> = { notes: "note", clips: "clip", sources: "source", tenants: "tenant", tree: "[dir]" };

/** one command's lines from the help: each "  canopy <verb> ..." line and
 *  the deeper-indented lines under it; undefined for a verb it does not list */
export function verbHelp(verb: string, text: string = HELP_TEXT): string | undefined {
  const want = SAME_AS[verb] ?? verb;
  const out: string[] = [];
  let inside = false;
  for (const line of text.split("\n")) {
    const head = /^ {2}canopy (\S+)/.exec(line);
    if (head) inside = head[1] === want;
    else if (!/^ {3,}\S/.test(line)) inside = false;
    if (inside) out.push(line);
  }
  return out.length > 0 ? `usage:\n${out.join("\n")}` : undefined;
}
