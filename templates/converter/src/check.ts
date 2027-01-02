// Starts one template for real, asks each of its web ports for a page, and removes it again.
import { execFile } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { promisify } from "node:util";
import { stringify } from "yaml";
import { envFile, render } from "./render.ts";
import type { Template } from "./types.ts";

const run = promisify(execFile);
const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

// These would hand a third-party image the machine that runs the test.
const POWERFUL = ["docker_socket", "privileged", "host_network", "host_pid", "host_path", "devices", "gpu"];

// What Podnest gives each container without a limit of its own.
const MEMORY_MB = 1024;

export interface Result { ok: boolean; version: string; checked_at: string; seconds: number; memory_mb?: Record<string, number>; out_of_memory?: string[]; reason?: string; log?: string }

function get(port: number, host: string, path: string): Promise<number> {
  return new Promise((done) => {
    const req = request({ host: "127.0.0.1", port, path, headers: { host, "x-forwarded-proto": "https" }, timeout: 5000 }, (res) => {
      res.resume();
      done(res.statusCode ?? 0);
    });
    req.on("timeout", () => req.destroy());
    req.on("error", () => done(0));
    req.end();
  });
}

/** Why an image did not download. A host the network refuses says nothing about the template. */
export function pullFailure(stderr: string): string {
  const last = stderr.trim().split("\n").pop()!;
  if (/no space left on device/.test(last)) return "not tested: its images need more disk than this machine has";
  if (/toomanyrequests|rate limit/i.test(last)) return "not tested: the image registry allows no more downloads right now";
  const host = /https?:\/\/([^/"]+)/.exec(last)?.[1];
  if (host && /Forbidden/.test(last)) return `not tested: this machine's network blocks ${host}`;
  return `an image could not be pulled: ${last.replace(/\?[^\s"]+/g, "")}`;
}

/** The limit that Podnest gives each service without one of its own. */
export function withLimits(services: Record<string, any>, memoryMb: number): Record<string, { mem_limit?: string; deploy?: object }> {
  const limits: Record<string, { mem_limit?: string; deploy?: object }> = {};
  for (const [name, { mem_limit, deploy }] of Object.entries(services)) {
    if (mem_limit || deploy?.resources?.limits?.memory) continue;
    const memory = `${memoryMb}m`;
    // Compose refuses `mem_limit` beside other limits under `deploy`.
    limits[name] = deploy?.resources?.limits ? { deploy: { resources: { limits: { memory } } } } : { mem_limit: memory };
  }
  return limits;
}

export async function check(template: Template, options: { timeoutSeconds?: number; settleSeconds?: number; memoryMb?: number } = {}): Promise<Result> {
  const started = Date.now();
  const timeout = (template.test?.timeoutSeconds ?? options.timeoutSeconds ?? 300) * 1000;
  const settle = (options.settleSeconds ?? 15) * 1000;
  const memory: Record<string, number> = {};
  const killed = new Set<string>();
  const result = (reason?: string, log?: string): Result => ({
    ok: !reason,
    version: template.version,
    checked_at: new Date().toISOString(),
    seconds: Math.round((Date.now() - started) / 1000),
    ...(Object.keys(memory).length ? { memory_mb: memory } : {}),
    ...(killed.size ? { out_of_memory: [...killed] } : {}),
    ...(reason ? { reason } : {}),
    ...(log ? { log } : {}),
  });

  const power = template.needs.filter((n) => POWERFUL.includes(n));
  if (power.length) return result(`not tested: it needs ${power.join(", ")}`);
  const missing = template.variables.filter((v) => v.required && !v.value && template.test?.values?.[v.name] === undefined);
  if (missing.length) return result(`not tested: needs a test value for ${missing.map((v) => v.name).join(", ")}`);

  const { env, files } = render(template, {
    domain: (name) => `${name.toLowerCase().replace(/[^a-z0-9]+/g, "-")}.${template.slug}.localhost`,
    scheme: "https",
    given: template.test?.values,
  });

  const dir = mkdtempSync(join(tmpdir(), "podnest-check-"));
  mkdirSync(join(dir, "files"));
  chmodSync(dir, 0o755);
  for (const file of files) {
    const path = join(dir, "files", file.path);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, file.content);
    chmodSync(path, file.content.startsWith("#!") ? 0o755 : 0o644);
  }
  writeFileSync(join(dir, "compose.yaml"), stringify(template.compose, { lineWidth: 0, aliasDuplicateObjects: false }));
  const publish: Record<string, { ports?: string[]; mem_limit?: string; deploy?: object }> = withLimits(template.compose.services, options.memoryMb ?? MEMORY_MB);
  for (const r of template.web) ((publish[r.service] ??= {}).ports ??= []).push(`127.0.0.1::${r.port}`);
  writeFileSync(join(dir, "check.yaml"), stringify({ services: publish }));
  writeFileSync(join(dir, ".env"), envFile(env), { mode: 0o600 });

  // Compose prefers the shell's variables to the env file, so it gets none of ours.
  const clean = { PATH: process.env.PATH, HOME: process.env.HOME, DOCKER_HOST: process.env.DOCKER_HOST } as NodeJS.ProcessEnv;
  const compose = async (args: string[], ms = 120_000) =>
    (await run("docker", ["compose", "-p", `pn-${template.slug}`, "--env-file", ".env", "-f", "compose.yaml", "-f", "check.yaml", ...args],
      { cwd: dir, env: clean, timeout: ms, maxBuffer: 16 * 1024 * 1024 })).stdout;

  const secrets = Object.values(env).filter((v) => v.length >= 8);
  const log = async () => {
    let text = await compose(["logs", "--no-color", "--tail", "25"]).catch(() => "");
    for (const secret of secrets) text = text.replaceAll(secret, "***");
    return text.slice(-4000);
  };

  /** The most that each service used whenever it was looked at, without the cache of files. */
  const measure = async () => {
    const ids = (await compose(["ps", "-aq"])).trim().split("\n").filter(Boolean);
    if (!ids.length) return;
    const look = '{{.Id}} {{index .Config.Labels "com.docker.compose.service"}} {{.State.OOMKilled}}';
    const names = new Map<string, string>();
    for (const line of (await run("docker", ["inspect", "--format", look, ...ids])).stdout.trim().split("\n")) {
      const [id, service, oom] = line.split(" ");
      names.set(id, service);
      if (oom === "true") killed.add(service);
    }
    const stats = (await run("docker", ["stats", "--no-stream", "--no-trunc", "--format", "{{.ID}} {{.MemUsage}}", ...ids])).stdout;
    for (const line of stats.trim().split("\n")) {
      const [id, used] = line.split(" ");
      const [, number, unit] = /^([\d.]+)([KMG]?i?B)$/.exec(used) ?? [];
      const mb = Math.ceil(Number(number) * ({ GiB: 1024, MiB: 1, KiB: 1 / 1024 }[unit] ?? 0));
      const service = names.get(id);
      if (service) memory[service] = Math.max(memory[service] ?? 0, mb);
    }
  };

  /** Why the template is not up right now, or nothing when it is. */
  const problem = async (): Promise<string | undefined> => {
    const containers = (await compose(["ps", "-a", "--format", "json"])).trim().split("\n").filter(Boolean).map((l) => JSON.parse(l)).flat();
    for (const c of containers) {
      if (c.State === "restarting") return `${c.Service} keeps restarting`;
      if (c.State === "exited" && c.ExitCode !== 0) return `${c.Service} stopped with exit code ${c.ExitCode}`;
      if (c.Health === "unhealthy" || c.Health === "starting") return `${c.Service} is ${c.Health}`;
    }
    for (const r of template.web) {
      const published = Number((await compose(["port", r.service, String(r.port)]).catch(() => "")).trim().split(":").pop());
      const domain = env[r.domain] ?? "localhost";
      const status = published ? await get(published, domain, r.path) : 0;
      if (status === 0 || status >= 500) return `${r.service}:${r.port} ${status ? `answers ${status}` : "does not answer"}`;
    }
  };

  try {
    // An earlier run that was interrupted may have left containers and data behind.
    await compose(["down", "-v", "--remove-orphans"]).catch(() => {});
    try {
      await compose(["pull", "--quiet"], 900_000);
    } catch (error) {
      return result(pullFailure(String((error as any).stderr)));
    }
    const deadline = Date.now() + timeout;
    try {
      await compose(["up", "-d", "--quiet-pull"], timeout);
    } catch (error) {
      return result(`did not start: ${String((error as any).stderr).trim().split("\n").pop()}`, await log());
    }
    let reason = await problem();
    while (reason && Date.now() < deadline) {
      await sleep(2000);
      await measure().catch(() => {});
      reason = await problem();
    }
    if (!reason) {
      // Some apps answer once and then fall over, so look a second time.
      await sleep(settle);
      reason = await problem();
    }
    await measure().catch(() => {});
    return reason ? result(reason, await log()) : result();
  } finally {
    await compose(["down", "-v", "--remove-orphans", "--timeout", "10"]).catch(() => {});
    try {
      rmSync(dir, { recursive: true, force: true });
    } catch (error) {
      // Containers can leave files of other owners. The result counts all the same.
      console.warn(`${dir} was not removed: ${(error as Error).message}`);
    }
  }
}
