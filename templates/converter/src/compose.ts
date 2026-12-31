// Turns a compose file from either collection into one that plain Docker Compose can run.
import { parse } from "yaml";
import { posix } from "node:path";
import { Skip, type Route } from "./types.ts";

export function readCompose(text: string): any {
  const doc = parse(text, { merge: true, maxAliasCount: 1000 });
  if (!doc?.services || typeof doc.services !== "object") throw new Skip("no services");
  return doc;
}

/** Environment in its map form. A bare name has the value null. */
export function environment(service: any): Record<string, any> {
  const env = service.environment;
  if (!Array.isArray(env)) return { ...(env ?? {}) };
  return Object.fromEntries(env.map((entry: unknown) => {
    const text = String(entry);
    const at = text.indexOf("=");
    return at < 0 ? [text, null] : [text.slice(0, at), text.slice(at + 1)];
  }));
}

// `$$` is a literal dollar sign for compose, so what follows it is not a reference.
const REFERENCE = /\$\$|\$(?:\{([A-Za-z_]\w*)(?:(:?[-?+])([^{}]*))?|([A-Za-z_]\w*))/g;

/** Every variable that compose would fill in anywhere in this file. */
export function* references(value: unknown): Generator<{ name: string; operator?: string; fallback?: string }> {
  if (typeof value === "string") {
    for (const match of value.matchAll(REFERENCE)) {
      const name = match[1] ?? match[4];
      if (name) yield { name, operator: match[2], fallback: match[3] };
    }
  } else if (value && typeof value === "object") {
    for (const [key, inner] of Object.entries(value)) if (key !== "content") yield* references(inner);
  }
}

export function safePath(path: string): string {
  const clean = posix.normalize(path.replace(/^\/+/, ""));
  if (clean === ".." || clean.startsWith("../")) throw new Skip(`path leaves the template's folder: ${path}`);
  return clean === "." ? "" : clean.replace(/\/$/, "");
}

/** Every relative mount ends up under ./files, so a template only ever writes there. */
function source(value: string): string {
  if (!value.startsWith(".")) return value;
  const inside = safePath(value.replace(/^(\.\.?\/)?(files(\/|$))?/, ""));
  return inside ? `./files/${inside}` : "./files";
}

const target = (port: any): number =>
  Number(typeof port === "object" ? port.target : String(port).split("/")[0].split(":").pop());

// MinIO removed its images from Docker Hub. This community fork is the one Coolify's own MinIO
// template uses.
const REMOVED: [RegExp, string][] = [[/^(docker\.io\/)?minio\/minio([:@].*)?$/, "pgsty/minio:RELEASE.2026-06-18T00-00-00Z"]];

// From version 18 on, the image refuses to start when a volume is at the old place.
const OLD_DATA = "/var/lib/postgresql/data";
const movedData = (image: unknown) =>
  Number(/^(?:docker\.io\/)?(?:library\/)?postgres:(\d+)/.exec(String(image))?.[1] ?? 0) >= 18;

export function clean(doc: any, web: Route[], oneTime: Set<string> = new Set()): string[] {
  // Compose waits until these have ended, so they must not be started again and again.
  const once = new Set(oneTime);
  for (const { depends_on } of Object.values<any>(doc.services)) {
    for (const [name, wait] of Object.entries<any>(depends_on ?? {})) {
      if (wait?.condition !== "service_completed_successfully") continue;
      once.add(name);
      if (["always", "unless-stopped"].includes(doc.services[name]?.restart)) delete doc.services[name].restart;
    }
  }
  const needs = new Set<string>();
  delete doc.version;
  delete doc.name;
  if (doc.include) throw new Skip("uses include");

  for (const [name, service] of Object.entries<any>(doc.services)) {
    if (service.extends) throw new Skip("uses extends");
    if (service.build) {
      if (!service.image) throw new Skip(`${name} has to build its image`);
      delete service.build;
    }
    delete service.container_name;
    for (const [gone, instead] of REMOVED) service.image &&= String(service.image).replace(gone, instead);
    delete service.exclude_from_hc;
    delete service.networks;

    if (Array.isArray(service.labels)) service.labels = service.labels.filter((l: string) => !String(l).startsWith("traefik."));
    else if (service.labels) {
      for (const key of Object.keys(service.labels)) if (key.startsWith("traefik.")) delete service.labels[key];
    }
    if (service.labels && Object.keys(service.labels).length === 0) delete service.labels;

    // Web ports are reached through Podnest's proxy, so they are not published on the server.
    if (service.ports) {
      service.ports = service.ports.filter((p: any) => !web.some((r) => r.service === name && r.port === target(p)));
      if (service.ports.length === 0) delete service.ports;
      else needs.add("ports");
    }

    if (service.volumes) {
      if (movedData(service.image)) {
        service.volumes = service.volumes.map((volume: any) => {
          if (volume.target === OLD_DATA) return { ...volume, target: "/var/lib/postgresql" };
          return typeof volume === "string" && volume.endsWith(`:${OLD_DATA}`) ? volume.slice(0, -"/data".length) : volume;
        });
      }
      service.volumes = service.volumes.map((volume: any) => {
        const from = typeof volume === "string" ? (volume.includes(":") ? volume.split(":")[0] : "") : volume.source ?? "";
        if (from.includes("docker.sock")) needs.add("docker_socket");
        else if (from.startsWith("/") && !["/etc/localtime", "/etc/timezone", "/dev/urandom", "/dev/random"].includes(from)) needs.add("host_path");
        if (!from) return volume;
        // Coolify creates named volumes by itself; compose wants them declared.
        const named = typeof volume === "string" ? /^[\w-][\w.-]*$/.test(from) : volume.type !== "bind" && /^[\w-][\w.-]*$/.test(from);
        if (named && !(doc.volumes && from in doc.volumes)) (doc.volumes ??= {})[from] = null;
        if (typeof volume === "string") return source(from) + volume.slice(from.length);
        return { ...volume, source: source(from) };
      });
    }

    if (service.privileged) needs.add("privileged");
    if (service.network_mode === "host") needs.add("host_network");
    if (service.pid === "host") needs.add("host_pid");
    if (service.devices) needs.add("devices");
    if (service.cap_add) needs.add("cap_add");
    if (service.gpus || service.deploy?.resources?.reservations?.devices || service.runtime === "nvidia") needs.add("gpu");

    if (!service.restart && !once.has(name)) service.restart = "unless-stopped";
  }

  // The proxy's network belongs to the other platform. Compose gives each project its own.
  delete doc.networks;
  for (const volume of Object.values<any>(doc.volumes ?? {})) if (volume?.external) delete volume.external;
  for (const kind of ["configs", "secrets"]) {
    if (Object.values<any>(doc[kind] ?? {}).some((c) => c?.file)) throw new Skip(`uses a ${kind} file`);
  }
  return [...needs].sort();
}
