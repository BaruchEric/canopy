import { describe, expect, test } from "bun:test";

const compose = Bun.YAML.parse(await Bun.file(new URL("../docker-compose.yml", import.meta.url)).text()) as {
  services: Record<
    string,
    { environment?: string[] | Record<string, string>; volumes?: string[]; network_mode?: string; pid?: string; networks?: unknown; depends_on?: unknown; ports?: string[]; profiles?: string[] }
  >;
  networks?: Record<string, { enable_ipv6?: boolean; driver_opts?: Record<string, string>; ipam?: { config?: { subnet?: string; gateway?: string }[] } }>;
};
const envOf = (s: { environment?: string[] | Record<string, string> }): string[] =>
  Array.isArray(s.environment) ? s.environment : Object.entries(s.environment ?? {}).map(([k, v]) => `${k}=${v}`);

describe("the stages service", () => {
  const stages = compose.services["stages"];
  test("exists, shares no namespace with canopy or the shells", () => {
    expect(stages).toBeDefined();
    expect(stages?.network_mode).toBeUndefined();
    expect(stages?.pid).toBeUndefined();
  });
  test("inherits nothing: no env_file, no merge key, no extends", async () => {
    // read the raw text too: a YAML parser may resolve a merge key and hide where the env came from
    const raw = await Bun.file(new URL("../docker-compose.yml", import.meta.url)).text();
    const start = raw.indexOf("\n  stages:\n");
    expect(start).toBeGreaterThan(-1);
    const rest = raw.slice(start + 1);
    const next = rest.slice(1).search(/\n  [a-z][\w-]*:\n/);
    const block = next === -1 ? rest : rest.slice(0, next + 1);
    expect(block).not.toMatch(/<<:|env_file|extends:/);
    expect(stages).not.toHaveProperty("env_file");
    expect(stages).not.toHaveProperty("extends");
  });
  test("canopy starts only once the runner answers its healthcheck", () => {
    expect((stages as { healthcheck?: { test?: string[] } }).healthcheck?.test).toEqual(["CMD", "/app/canopy-stage-runner", "--health"]);
    expect((compose.services["canopy"]?.depends_on as Record<string, { condition?: string }>)?.["stages"]?.condition).toBe("service_healthy");
  });
  test("canopy still waits for the shells and restarts with them", () => {
    // canopy lives in the shells' network namespace and loses it when they restart
    expect((compose.services["canopy"]?.depends_on as Record<string, unknown>)?.["shells"]).toEqual({ condition: "service_healthy", restart: true });
  });
  test("holds no token, key or secret, and mounts no ssh, git config, .env or docker socket", () => {
    for (const e of envOf(stages ?? {})) expect(e.split("=")[0]).not.toMatch(/TOKEN|KEY|SECRET|PASSWORD/);
    for (const v of stages?.volumes ?? []) expect(v).not.toMatch(/\.ssh|\.config\/git|\.env|docker\.sock|canopy-config|\/\.claude[:/]|\/\.codex[:/]/);
  });
  test("mounts the seeds read-write, .shared read-only over them, and the socket", () => {
    const vols = stages?.volumes ?? [];
    expect(vols.some((v) => /_incubator:\$\{DEV_ROOT[^}]*\}\/_incubator$/.test(v) || v.endsWith("/_incubator"))).toBe(true);
    expect(vols.some((v) => v.includes("_incubator/.shared") && v.endsWith(":ro"))).toBe(true);
    expect(vols).toContain("stage-sock:/run/canopy-stage");
  });
  test("sits on its own network outside ufw's docker range and the tailchan rule", () => {
    const subnet = compose.networks?.["stages-net"]?.ipam?.config?.[0]?.subnet;
    expect(subnet).toBe("10.250.13.0/24");
  });
  test("its network has no IPv6, so the v4 subnet is the whole of its reach", () => {
    expect(compose.networks?.["stages-net"]?.enable_ipv6).toBe(false);
  });
  test("its bridge has the name the fence matches, short enough to be an interface name", async () => {
    const script = await Bun.file(new URL("../scripts/stages-fence.sh", import.meta.url)).text();
    const fenced = /^BRIDGE=(\S+)$/m.exec(script)?.[1];
    const name = compose.networks?.["stages-net"]?.driver_opts?.["com.docker.network.bridge.name"];
    expect(fenced).toBe("br-canopy-stg");
    expect(name).toBe(fenced);
    // IFNAMSIZ is 16 with the NUL: a longer name fails the bridge and the -i match both
    expect((name ?? "").length).toBeLessThanOrEqual(15);
  });
  test("resolves through public servers, since docker forwards queries from the fenced bridge", () => {
    expect((stages as { dns?: string[] }).dns).toEqual(["1.1.1.1", "9.9.9.9"]);
  });
  test("the runner's fence probe target comes from .env, with no default in the file", () => {
    expect(envOf(stages ?? {})).toContain("CANOPY_FENCE_PROBE=${CANOPY_FENCE_PROBE:-}");
  });
  test("canopy reaches it only through the socket", () => {
    const canopy = compose.services["canopy"];
    expect(envOf(canopy ?? {})).toContain("CANOPY_STAGE_SOCKET=/run/canopy-stage/runner.sock");
    expect(canopy?.volumes ?? []).toContain("stage-sock:/run/canopy-stage");
    expect(compose.services["shells"]?.volumes ?? []).not.toContain("stage-sock:/run/canopy-stage");
  });
});

describe("the stages image", () => {
  const docker = async (): Promise<string> => {
    const text = await Bun.file(new URL("../Dockerfile", import.meta.url)).text();
    const start = text.indexOf("FROM shells AS stages");
    return text.slice(start, text.indexOf("\nFROM ", start + 1));
  };

  test("puts only root-owned folders on the PATH, with claude and codex moved out of the runner's home", async () => {
    const stages = await docker();
    expect(stages).toContain("ENV PATH=/opt/stage-tools/bin:/usr/local/bin:/usr/bin:/bin\n");
    expect(stages).toContain("ENV DISABLE_AUTOUPDATER=1\n");
    expect(stages).toContain("chown -R root:root /opt/stage-tools");
    expect(stages).toContain("rm -f /etc/profile.d/canopy-path.sh");
    // nothing the runner runs is copied in as its own user's
    expect(stages).not.toMatch(/COPY[^\n]*--chown=bun/);
    expect(stages).toContain("chown -R root:root /app");
  });

  test("fails the build on a PATH folder, a stage tool or a runner file the runner's user can write", async () => {
    const stages = await docker();
    const checks = stages.slice(stages.indexOf("ENV PATH=/opt/stage-tools/bin"));
    // the checks run as the runner's user, after the PATH they check is set
    expect(stages.lastIndexOf("USER bun")).toBeLessThan(stages.indexOf(checks));
    expect(checks).toContain('if [ -w "$p" ]; then');
    expect(checks).toContain("find /opt/stage-tools /app -writable");
    expect(checks).toContain("! command -v gh && ! command -v vercel && ! command -v vc");
  });

  test("ends as root after the checks, with setpriv and the uids the runner drops to baked in", async () => {
    const stages = await docker();
    const checked = stages.indexOf("find /opt/stage-tools /app -writable");
    const users = [...stages.matchAll(/^USER (\w+)$/gm)];
    expect(users.at(-1)?.[1]).toBe("root");
    expect(users.at(-1)?.index ?? -1).toBeGreaterThan(checked);
    expect(users.at(-2)?.[1]).toBe("bun");
    expect(users.at(-2)?.index ?? Infinity).toBeLessThan(checked);
    expect(stages).toContain("ARG STAGECALLER_GID=7850");
    expect(stages).toContain("ENV CANOPY_STAGE_UID=${UID} CANOPY_STAGE_GID=${GID} CANOPY_STAGE_CALLER_GID=${STAGECALLER_GID}");
    expect(stages).toContain('test -x "$(command -v setpriv)"');
    expect(stages).toContain('chown "root:${STAGECALLER_GID}" /run/canopy-stage && chmod 0750 /run/canopy-stage');
  });
});

describe("the stages container is read-only", () => {
  const stages = compose.services["stages"] as { read_only?: boolean; tmpfs?: string[] };
  test("with a tmpfs home owned by the stage user and a tmpfs /tmp, nothing else writable but the mounts", () => {
    expect(stages.read_only).toBe(true);
    expect(stages.tmpfs).toEqual([
      "/home/bun:uid=${HOST_UID:-1000},gid=${HOST_GID:-1000},mode=0700,size=2g,exec",
      "/tmp:mode=1777,size=1g,exec",
    ]);
  });
  test("the root runner makes no transpiler cache in the stage user's home", async () => {
    const text = await Bun.file(new URL("../Dockerfile", import.meta.url)).text();
    const start = text.indexOf("FROM shells AS stages");
    const image = text.slice(start, text.indexOf("\nFROM ", start + 1));
    expect(image).toContain("ENV BUN_RUNTIME_TRANSPILER_CACHE_PATH=0");
  });
});

describe("the stage runner's socket", () => {
  const services = compose.services as Record<string, { group_add?: string[]; build?: { args?: Record<string, string> } }>;
  test("canopy holds the stagecaller group, and the stages image is built with the same gid", () => {
    expect(services["canopy"]?.group_add).toContain("${STAGECALLER_GID:-7850}");
    expect(services["stages"]?.build?.args?.["STAGECALLER_GID"]).toBe("${STAGECALLER_GID:-7850}");
  });
  test("neither the shells nor the stages hold it", () => {
    expect(services["shells"]?.group_add).toBeUndefined();
    expect(services["stages"]?.group_add).toBeUndefined();
  });
});

describe("the coordinator's runner", () => {
  const coord = compose.services["coord"] as
    | { environment?: string[] | Record<string, string>; image?: string; build?: { target?: string }; read_only?: boolean; networks?: string[]; dns?: string[]; volumes?: string[]; profiles?: string[]; healthcheck?: { test?: string[] } }
    | undefined;
  const net = compose.networks?.["coord-net"];
  const gateway = net?.ipam?.config?.[0]?.gateway;
  test("is the stages image on a read-only container, with no profile so its network is always there", () => {
    expect(coord?.build?.target).toBe("stages");
    expect(coord?.image).toBe("canopy-stages:latest");
    expect(coord?.read_only).toBe(true);
    expect(coord?.profiles).toBeUndefined();
    expect(coord?.healthcheck?.test).toEqual(["CMD", "/app/canopy-stage-runner", "--health"]);
  });
  test("passes the run's address and token on, and nothing else more", () => {
    const env = envOf(coord ?? {});
    expect(env).toContain("CANOPY_STAGE_PASS_ENV=CANOPY_API,CANOPY_TOKEN");
    expect(env).toContain("CANOPY_FENCE_PROBE=${CANOPY_FENCE_PROBE:-}");
    expect(env).toContain("CANOPY_STAGE_SOCKET=/run/canopy-coord/runner.sock");
    // the names are passed through, never held: no value of its own
    for (const e of env) if (!e.startsWith("CANOPY_STAGE_PASS_ENV=")) expect(e.split("=")[0]).not.toMatch(/TOKEN|KEY|SECRET|PASSWORD/);
  });
  test("mounts its seeds, its own logins and its socket, and nothing of the workspace, the stages or the host's logins", () => {
    const vols = coord?.volumes ?? [];
    expect(vols).toContain("coord-sock:/run/canopy-coord");
    expect(vols.some((v) => v.includes("/.config/canopy-coord/claude:/home/bun/.stage-claude"))).toBe(true);
    for (const v of vols) expect(v).not.toMatch(/DEV_ROOT|_incubator|canopy-stages|\.ssh|\.config\/git|\.env|docker\.sock|canopy-config|stage-sock|\/\.claude[:/]|\/\.codex[:/]/);
    const root = envOf(coord ?? {}).find((e) => e.startsWith("CANOPY_STAGE_ROOT="))?.split("=")[1];
    expect(root).toBe("${HOST_HOME:-/home/eric}/.local/share/canopy-coord/seeds");
    expect(vols).toContain(`${root}:${root}`);
  });
  test("sits alone on coord-net, with public resolvers", () => {
    expect(coord?.networks).toEqual(["coord-net"]);
    expect(coord?.dns).toEqual(["1.1.1.1", "9.9.9.9"]);
    for (const [name, svc] of Object.entries(compose.services)) {
      if (name === "coord") continue;
      expect(JSON.stringify(svc.networks ?? null)).not.toContain("coord-net");
    }
  });
  test("coord-net is v4 only, on its own subnet, with the bridge name the fence matches", async () => {
    expect(net?.enable_ipv6).toBe(false);
    expect(net?.ipam?.config?.[0]?.subnet).toBe("10.250.14.0/24");
    expect(gateway).toBe("10.250.14.1");
    const script = await Bun.file(new URL("../scripts/stages-fence.sh", import.meta.url)).text();
    const fenced = /^COORD_BRIDGE=(\S+)$/m.exec(script)?.[1];
    const name = net?.driver_opts?.["com.docker.network.bridge.name"];
    expect(name).toBe("br-canopy-crd");
    expect(name).toBe(fenced);
    expect((name ?? "").length).toBeLessThanOrEqual(15);
    // the fence's one ACCEPT is canopy's port on this gateway
    expect(script).toContain(`-d ${gateway}/32 -p tcp --dport 7850 -j ACCEPT`);
  });
  test("the shells publish canopy's port on coord-net's gateway onto the coordinator's own listener, without joining it", () => {
    const shells = compose.services["shells"];
    expect(shells?.ports ?? []).toContain(`${gateway}:7850:\${CANOPY_COORD_PORT:-7859}`);
    expect(shells?.ports ?? []).not.toContain(`${gateway}:7850:7850`);
    expect(JSON.stringify(shells?.networks ?? null)).not.toContain("coord-net");
  });
  test("canopy reaches it through its socket, with the seeds at the same path, and the coordinator's settings from .env", () => {
    const canopy = compose.services["canopy"];
    const env = envOf(canopy ?? {});
    expect(env).toContain("CANOPY_COORD_SOCKET=${CANOPY_COORD_SOCKET:-}");
    expect(env).toContain("CANOPY_COORD_API=${CANOPY_COORD_API:-}");
    expect(env).toContain("CANOPY_COORD_PORT=${CANOPY_COORD_PORT:-}");
    expect(env.some((e) => e.startsWith("CANOPY_COORD_NET="))).toBe(false);
    expect(env).toContain("CANOPY_COORD_ROOT=${HOST_HOME:-/home/eric}/.local/share/canopy-coord/seeds");
    expect(canopy?.volumes ?? []).toContain("coord-sock:/run/canopy-coord");
    expect(canopy?.volumes ?? []).toContain("${HOST_HOME:-/home/eric}/.local/share/canopy-coord/seeds:${HOST_HOME:-/home/eric}/.local/share/canopy-coord/seeds");
    expect(compose.services["shells"]?.volumes ?? []).not.toContain("coord-sock:/run/canopy-coord");
  });
});

describe("the Firebase deploy's settings", () => {
  const names = (svc: string): string[] => envOf(compose.services[svc] ?? {}).map((e) => e.split("=")[0] ?? "");
  test("canopy holds the token, the location and the CLI's own PATH", () => {
    expect(names("canopy")).toEqual(expect.arrayContaining(["FIREBASE_TOKEN", "FIREBASE_LOCATION", "CANOPY_FIREBASE_PATH"]));
    expect(envOf(compose.services["canopy"] ?? {})).toContain("CANOPY_FIREBASE_PATH=/opt/firebase/bin:/usr/local/bin:/usr/bin:/bin");
  });
  test("neither the shells nor the stages do", () => {
    for (const svc of ["shells", "stages"]) for (const n of names(svc)) expect(n).not.toMatch(/FIREBASE/);
  });
  test("the CLI is an exact version installed from its own lockfile, which the build may not change", async () => {
    const pkg = (await Bun.file(new URL("../docker/firebase/package.json", import.meta.url)).json()) as { dependencies?: Record<string, string> };
    expect(pkg.dependencies).toEqual({ "firebase-tools": "15.32.1" });
    const lock = await Bun.file(new URL("../docker/firebase/bun.lock", import.meta.url)).text();
    expect(lock).toContain('"firebase-tools": ["firebase-tools@15.32.1"');
    const docker = await Bun.file(new URL("../Dockerfile", import.meta.url)).text();
    expect(docker).toContain("COPY docker/firebase/package.json docker/firebase/bun.lock /opt/firebase/");
    expect(docker).toContain("bun install --frozen-lockfile --production");
    expect(docker).not.toMatch(/bun add -g firebase-tools/);
  });
});

describe("the kit", () => {
  test("the canopy service, and only it, mounts the host's ~/.hermes under /home/bun", () => {
    const want = "${HOST_HOME:-/home/eric}/.hermes:/home/bun/.hermes";
    expect(compose.services["canopy"]!.volumes).toContain(want);
    expect(compose.services["shells"]!.volumes ?? []).not.toContain(want);
    expect(compose.services["stages"]!.volumes ?? []).not.toContain(want);
  });
});

describe("the secrets service", () => {
  const secrets = compose.services["secrets"];
  const canopy = compose.services["canopy"];
  /** a volume's host side, with ${HOST_HOME:-x} read as its default, so two
   *  HOST_HOME mounts compare by path and not by the text "${HOST_HOME" */
  const named = (v: string): string => v.replace(/\$\{HOST_HOME:-([^}]*)\}/g, "$1").split(":")[0] ?? v;
  const MCP_ENV = "${HOST_HOME:-/home/eric}/.claude/mcp-env";
  const OWN_ENV = "${HOST_HOME:-/home/eric}/.config/canopy-deploy";
  const HOST_CLAUDE = "${HOST_HOME:-/home/eric}/.claude:${HOST_HOME:-/home/eric}/.claude";

  test("exists in a network and process namespace of its own", () => {
    expect(secrets).toBeDefined();
    expect(secrets?.network_mode).toBeUndefined();
    expect(secrets?.pid).toBeUndefined();
  });
  test("inherits nothing: no env_file, no merge key, no extends", async () => {
    const raw = await Bun.file(new URL("../docker-compose.yml", import.meta.url)).text();
    const start = raw.indexOf("\n  secrets:\n");
    expect(start).toBeGreaterThan(-1);
    const rest = raw.slice(start + 1);
    const next = rest.slice(1).search(/\n  [a-z][\w-]*:\n/);
    const block = next === -1 ? rest : rest.slice(0, next + 1);
    expect(block).not.toMatch(/<<:|env_file|extends:/);
    expect(secrets).not.toHaveProperty("env_file");
  });
  test("its env is its own settings and no token, key or password", () => {
    for (const e of envOf(secrets ?? {})) {
      const name = e.split("=")[0] ?? "";
      expect(name === "LANG" || name.startsWith("CANOPY_SECRETS_")).toBe(true);
      expect(name).not.toMatch(/TOKEN|KEY|PASSWORD|PASSPHRASE/);
    }
    expect(envOf(secrets ?? {})).toContain("CANOPY_SECRETS_CALLER_GID=${SECRETSCALLER_GID:-7851}");
  });
  test("mounts its data, the stacks, the folder of canopy's own .env and the socket, and nothing the shells mount", () => {
    const vols = secrets?.volumes ?? [];
    expect(vols).toContain("secrets-data:/data");
    expect(vols).toContain("/opt/stacks:/opt/stacks");
    expect(vols).toContain(`${OWN_ENV}:${OWN_ENV}`);
    expect(vols).toContain("secrets-sock:/run/canopy-secrets");
    const shells = (compose.services["shells"]?.volumes ?? []).map(named);
    for (const v of vols) expect(shells).not.toContain(named(v));
  });
  test("shares only the socket with canopy, and only canopy holds it", () => {
    const mine = (secrets?.volumes ?? []).map(named);
    expect((canopy?.volumes ?? []).filter((v) => mine.includes(named(v)))).toEqual(["secrets-sock:/run/canopy-secrets"]);
    for (const [name, s] of Object.entries(compose.services)) {
      if (name === "canopy" || name === "secrets") continue;
      expect((s.volumes ?? []).map(named)).not.toContain("secrets-sock");
      expect((s.volumes ?? []).map(named)).not.toContain("secrets-data");
    }
  });
  test("writes the MCP env files at their host path, a sink root, and nothing else of ~/.claude", () => {
    expect(secrets?.volumes).toContain(`${MCP_ENV}:${MCP_ENV}`);
    expect(envOf(secrets ?? {})).toContain(`CANOPY_SECRETS_SINK_ROOTS=/opt/stacks:${MCP_ENV}:${OWN_ENV}`);
    expect((secrets?.volumes ?? []).filter((v) => v.includes(".claude"))).toEqual([`${MCP_ENV}:${MCP_ENV}`]);
  });
  test("keeps canopy's own .env as a sink: its folder at the host path, writable, a sink root, and the file an import source", () => {
    // the folder, never the one file: a sink write renames a new file over the old, which a one-file mount would not show
    expect((secrets?.volumes ?? []).filter((v) => v.includes(".env"))).toEqual([]);
    expect(envOf(secrets ?? {})).toContain(`CANOPY_SECRETS_IMPORT=${OWN_ENV}/env`);
    // the canopy and shells containers must never see that folder (docs/deploy.md "Where .env lives")
    for (const [name, s] of Object.entries(compose.services)) {
      if (name === "secrets") continue;
      expect((s.volumes ?? []).filter((v) => v.includes("canopy-deploy"))).toEqual([]);
    }
  });
  test("reads the restart key's folder and nothing else of the host's home config, read-only", () => {
    const restart = "${HOST_HOME:-/home/eric}/.config/canopy-restart:/restart:ro";
    expect(secrets?.volumes).toContain(restart);
    expect((secrets?.volumes ?? []).filter((v) => v.includes(".config") || v.includes(".ssh"))).toEqual([`${OWN_ENV}:${OWN_ENV}`, restart]);
    for (const name of ["canopy", "shells", "stages"]) expect(compose.services[name]?.volumes ?? []).not.toContain(restart);
  });
  test("canopy and the shells see ~/.claude at its host path too, so the wrapper's path runs in both", () => {
    for (const name of ["canopy", "shells"]) {
      const vols = compose.services[name]?.volumes ?? [];
      expect(vols).toContain("${HOST_HOME:-/home/eric}/.claude:/home/bun/.claude");
      expect(vols).toContain(HOST_CLAUDE);
      // the env files reach them only inside ~/.claude, never as a mount of their own
      expect(vols.map(named)).not.toContain(named(MCP_ENV));
    }
    expect(compose.services["stages"]?.volumes ?? []).not.toContain(HOST_CLAUDE);
    expect(envOf(canopy ?? {})).toContain("CANOPY_HOST_HOME=${HOST_HOME:-/home/eric}");
  });
  test("canopy holds the caller group and the socket path, and does not wait on the service's health", () => {
    expect((canopy as { group_add?: string[] }).group_add).toContain("${SECRETSCALLER_GID:-7851}");
    expect(envOf(canopy ?? {})).toContain("CANOPY_SECRETS_SOCKET=/run/canopy-secrets/secrets.sock");
    // the same origin as the service's, or every gated act answers 403
    const origin = envOf(secrets ?? {}).find((e) => e.startsWith("CANOPY_SECRETS_ORIGIN="));
    expect(origin).toBeTruthy();
    expect(envOf(canopy ?? {})).toContain(origin ?? "");
    expect((canopy?.depends_on as Record<string, { condition?: string }>)?.["secrets"]?.condition).toBe("service_started");
    for (const [name, s] of Object.entries(compose.services)) {
      if (name === "canopy") continue;
      expect(envOf(s).some((e) => e.startsWith("CANOPY_SECRETS_SOCKET="))).toBe(false);
    }
  });
  test("is read-only with a small tmpfs /tmp, and answers a healthcheck", () => {
    const s = secrets as { read_only?: boolean; tmpfs?: string[]; healthcheck?: { test?: string[] } };
    expect(s.read_only).toBe(true);
    expect(s.tmpfs).toEqual(["/tmp:mode=1777,size=64m"]);
    expect(s.healthcheck?.test).toEqual(["CMD", "/app/canopy-secrets", "--health"]);
  });
});

describe("the secrets image", () => {
  test("is the bun base with git and ssh, and carries only the service's binary", async () => {
    const text = await Bun.file(new URL("../Dockerfile", import.meta.url)).text();
    const start = text.indexOf("FROM bun-base AS secrets");
    expect(start).toBeGreaterThan(-1);
    const end = text.indexOf("\nFROM ", start + 1);
    const stage = end === -1 ? text.slice(start) : text.slice(start, end);
    expect(stage).toContain("git openssh-client ca-certificates");
    expect(stage.match(/^COPY .*$/gm)).toEqual(["COPY --from=rust-build /out/canopy-secrets /app/canopy-secrets"]);
    expect(stage).toContain('CMD ["/app/canopy-secrets"]');
    expect(stage).not.toMatch(/^USER /m);
  });
});

describe("the sidecars", () => {
  const sidecars = ["stages", "coord", "coord-proxy", "secrets"];
  test("take no runtime switch: the TypeScript they could fall back to is gone", () => {
    for (const name of [...sidecars, "canopy"]) expect(envOf(compose.services[name] ?? {}).some((e) => e.startsWith("CANOPY_RUNTIME="))).toBe(false);
  });
  test("each answers its healthcheck from its own binary", () => {
    for (const name of sidecars) {
      const test = (compose.services[name] as { healthcheck?: { test?: string[] } }).healthcheck?.test ?? [];
      expect(test).toHaveLength(3);
      expect(test[0]).toBe("CMD");
      expect(test[1]).toStartWith("/app/canopy-");
      expect(test[2]).toBe("--health");
    }
  });
  test("each image carries its Rust binary alone and starts it", async () => {
    const text = await Bun.file(new URL("../Dockerfile", import.meta.url)).text();
    const stage = (from: string): string => {
      const start = text.indexOf(from);
      expect(start).toBeGreaterThan(-1);
      const end = text.indexOf("\nFROM ", start + 1);
      return end === -1 ? text.slice(start) : text.slice(start, end);
    };
    expect(text).toContain("cargo build --release --locked -p canopy-cli -p canopy-stage -p canopy-secrets -p canopy-egress");
    expect(text).not.toContain("--outfile /app/dist/stage-runner.js");
    const stages = stage("FROM shells AS stages");
    expect(stages).toContain("COPY --from=rust-build /out/canopy-stage-runner /out/canopy-stage-fence-check /app/");
    expect(stages).not.toContain("COPY --from=build");
    expect(stages).toContain('CMD ["/app/canopy-stage-runner"]');
    const egress = stage("FROM bun-base AS egress");
    expect(egress.match(/^COPY .*$/gm)).toEqual(["COPY --from=rust-build /out/canopy-egress /app/canopy-egress"]);
    expect(egress).toContain('CMD ["/app/canopy-egress"]');
  });
});

describe("the memory vault", () => {
  test("the shells keep its config, token and cache on the config volume", () => {
    const env = envOf(compose.services["shells"] ?? {});
    expect(env).toContain("VAULT_CONFIG=/config/vault/config.json");
    expect(env).toContain("VAULT_HOME=/config/vault/data");
    expect(env.some((e) => e.startsWith("VAULT_CLI=") && e.endsWith("/infra/memory-gateway/src/client/cli.ts"))).toBe(true);
    expect(compose.services["shells"]?.volumes ?? []).toContain("canopy-config:/config");
  });

  test("no stage or coordinator sees it", () => {
    for (const name of ["stages", "coord"]) {
      const s = compose.services[name] ?? {};
      expect(envOf(s).filter((e) => e.startsWith("VAULT_"))).toEqual([]);
      expect((s.volumes ?? []).some((v) => v.startsWith("canopy-config:"))).toBe(false);
    }
  });
});

describe("the memory caps", () => {
  // cap_memory out of redeploy.sh, run against a docker that only writes down what it was asked
  const capped = async (memTotal: string): Promise<{ out: string; asked: string[] }> => {
    const script = await Bun.file(new URL("../scripts/redeploy.sh", import.meta.url)).text();
    const fn = /^cap_memory\(\) \{\n[\s\S]*?^\}$/m.exec(script)?.[0] ?? "";
    expect(fn).not.toBe("");
    const stub = `docker() { if [ "$1" = info ]; then echo "${memTotal}"; else echo "docker $*" >&3; fi; }`;
    const proc = Bun.spawnSync(["bash", "-c", `exec 3>&2\n${stub}\n${fn}\ncap_memory`]);
    expect(proc.exitCode).toBe(0);
    return { out: proc.stdout.toString(), asked: proc.stderr.toString().split("\n").filter(Boolean) };
  };

  test("give each container that runs agents half of the host, with some swap on top", async () => {
    const { out, asked } = await capped("8000000000");
    expect(asked).toEqual(
      ["shells", "canopy", "stages", "coord"].map((s) => `docker update --memory 4000000000 --memory-swap 5000000000 canopy-${s}-1`),
    );
    expect(out).toContain("capped each agent container");
  });
  test("are skipped with a warning when docker does not say how much memory there is", async () => {
    for (const none of ["", "0", "<no value>"]) {
      const { out, asked } = await capped(none);
      expect(asked).toEqual([]);
      expect(out).toContain("warning:");
    }
  });
  test("stay out of docker-compose.yml, where a cap on the shells would end every shell at the next deploy", () => {
    expect(compose.services["shells"]).not.toHaveProperty("mem_limit");
    expect(compose.services["shells"]).not.toHaveProperty("deploy");
  });
});

describe("every compose file", () => {
  // `environment:` with nothing under it parses as null, which docker compose
  // refuses ("must be a mapping") and stops a redeploy before it builds
  test.each(["docker-compose.yml", "docker-compose.tenant.yml"])("%s gives each service's keys a value", async (name) => {
    const file = Bun.YAML.parse(await Bun.file(new URL(`../${name}`, import.meta.url)).text()) as { services: Record<string, Record<string, unknown>> };
    const empty = Object.entries(file.services).flatMap(([service, keys]) =>
      Object.entries(keys)
        .filter(([, value]) => value === null)
        .map(([key]) => `${service}.${key}`),
    );
    expect(empty).toEqual([]);
  });
});
