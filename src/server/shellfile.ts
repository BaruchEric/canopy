import { realpath } from "node:fs/promises";
import { homedir } from "node:os";
import { basename, dirname, isAbsolute, relative, resolve } from "node:path";
import { exec, onHost } from "../core/exec";
import { safeRel } from "../core/finder";
import { parseLocator, toLocator } from "../core/host";
import { sessionName } from "../core/tmux";
import type { TermInfo } from "../core/types";

/** Resolve a printed path on the shell's machine. A local tmux pane knows
 * its current directory even after cd. An SSH pane hosts the SSH client,
 * so only the remote shell's reported directory or launch path applies. */
export async function shellFile(term: TermInfo, tmux: string[] | null, repo: string, file: string, reported?: string) {
  const { host, path } = parseLocator(term.path);
  let cwd = reported && isAbsolute(reported) ? reported : path;
  if (file.startsWith("~/")) {
    let home = homedir();
    if (host) {
      const read = await onHost(host, ["printenv", "HOME"], { timeoutMs: 5000 });
      home = read.stdout.trimEnd();
      if (read.code !== 0 || !isAbsolute(home)) throw new Error("The shell's home directory is unavailable");
    }
    file = resolve(home, file.slice(2));
  } else if (!isAbsolute(file) && !host && tmux) {
    const read = await exec([...tmux, "display-message", "-p", "-t", sessionName(term.id), "#{pane_current_path}"], { timeoutMs: 3000 });
    const current = read.stdout.replace(/\n$/, "");
    if (read.code === 0 && isAbsolute(current)) cwd = current;
  }
  const absolute = resolve(cwd, file);
  const root = parseLocator(repo);
  let preview = root.host === host ? safeRel(relative(root.path, absolute)) : null;
  // On macOS the pane reports /private/tmp for a checkout under /tmp.
  if (!preview && !host && !root.host) {
    const canonical = await realpath(root.path).catch(() => root.path);
    preview = safeRel(relative(canonical, absolute));
  }
  return { path: toLocator(host, dirname(absolute)), file: basename(absolute), preview };
}
