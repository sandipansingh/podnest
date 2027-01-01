// Reads one blueprint of Dokploy's templates (MIT): docker-compose.yml, template.toml, meta.json.
import { parse as parseToml } from "smol-toml";
import { clean, environment, readCompose, references, safePath } from "./compose.ts";
import { Skip, type Template, type Variable } from "./types.ts";

const HELPER = /\$\{(domain|password|base64|hash|uuid|username|email|jwt|randomPort|timestamp|timestamps|timestampms)(?::([^}]*))?\}/g;

function helper(kind: string, arg: string | undefined): Omit<Variable, "name"> {
  const length = (fallback: number) => Number(arg) || fallback;
  switch (kind) {
    case "password": return { make: "password", length: length(16) };
    case "base64": return { make: "base64", length: length(32) };
    case "hash": return { make: "lowercase", length: length(8) };
    case "randomPort": return { make: "port" };
    case "timestamp":
    case "timestampms": return { make: "timestamp", unit: "ms", ...(arg ? { at: arg } : {}) };
    case "timestamps": return { make: "timestamp", unit: "s", ...(arg ? { at: arg } : {}) };
    case "jwt": {
      // `jwt:32` is the old form for a random hex string; `jwt:secret:payload` signs a token.
      if (!arg || /^\d+$/.test(arg)) return { make: "hex", length: length(32) * 2 };
      const [secret, payload] = arg.split(":");
      return { make: "jwt", secret, ...(payload ? { payload } : {}) };
    }
    default: return { make: kind as Variable["make"] };
  }
}

export interface DokployInput { slug: string; composeText: string; tomlText: string; meta: any; commit: string }

export function convertDokploy({ slug, composeText, tomlText, meta, commit }: DokployInput): Template {
  const toml: any = parseToml(tomlText);
  const variables: Variable[] = [];
  const declared = new Set(Object.keys(toml.variables ?? {}));
  let made = 0;

  /** Gives every helper written inside a text its own generated variable. */
  const lift = (text: string): string =>
    text.replace(HELPER, (all, kind, arg) => {
      if (arg === undefined && declared.has(kind)) return all;
      const name = `PODNEST_${++made}`;
      variables.push({ name, ...helper(kind, arg) });
      return `\${${name}}`;
    });

  for (const [name, raw] of Object.entries(toml.variables ?? {})) {
    const value = String(raw);
    const whole = new RegExp(`^${HELPER.source}$`).exec(value);
    variables.push(whole ? { name, ...helper(whole[1], whole[2]) } : { name, value: lift(value) });
  }

  const env = toml.config?.env ?? {};
  const entries: [string, string][] = Array.isArray(env)
    ? env.map(String).filter((e) => e.includes("=") && !e.trimStart().startsWith("#"))
        .map((e) => [e.slice(0, e.indexOf("=")).trim(), e.slice(e.indexOf("=") + 1)])
    : Object.entries(env).map(([k, v]) => [k, String(v)]);

  const domains = new Set(variables.filter((v) => v.make === "domain").map((v) => v.name));
  const keys: string[] = [];
  for (const [key, raw] of entries) {
    keys.push(key);
    let value = lift(raw);
    // Every domain Podnest serves has HTTPS, so links to one follow the server's scheme.
    value = value.replace(/\bhttps?:\/\/\$\{([^}]+)\}/g, (all, name) =>
      domains.has(name) || variables.find((v) => v.name === name)?.make === "domain" ? `\${PODNEST_SCHEME}://\${${name}}` : all);
    if (value === `\${${key}}` && declared.has(key)) continue;
    const at = variables.findIndex((v) => v.name === key);
    if (at >= 0 && value.includes(`\${${key}}`)) {
      // The value builds on a variable of the same name, which needs a name of its own.
      const own = `${key}__var`;
      variables[at] = { ...variables[at], name: own };
      value = value.replaceAll(`\${${key}}`, `\${${own}}`);
      variables.push({ name: key, value });
    } else if (at >= 0) variables[at] = { name: key, value };
    else variables.push({ name: key, value });
  }

  const web = (toml.config?.domains ?? []).map((d: any) => {
    const host = lift(String(d.host));
    let domain = /^\$\{([^}]+)\}$/.exec(host)?.[1];
    if (!domain) {
      domain = `PODNEST_${++made}`;
      variables.push({ name: domain, value: host });
    }
    return { service: String(d.serviceName), port: Number(d.port), domain, path: String(d.path ?? "/"), ...(d.stripPath === true && { strip: true as const }) };
  });

  const mounts = [...(toml.config?.mounts ?? []), ...(toml.config?.mount ?? [])];
  const files = mounts.map((m: any) => {
    const path = safePath(String(m.filePath ?? ""));
    if (!path) throw new Skip("a mounted file has no path");
    return { path, content: lift(String(m.content ?? "")) };
  });

  const compose = readCompose(composeText);
  for (const [name, service] of Object.entries<any>(compose.services)) {
    const envFiles = [service.env_file ?? []].flat().map((f: any) => String(f.path ?? f));
    if (envFiles.some((f) => !/^(\.\/)?\.env$/.test(f))) throw new Skip(`${name} reads an env file that is not there`);
    delete service.env_file;
    if (envFiles.length) {
      const own = environment(service);
      service.environment = { ...Object.fromEntries(keys.map((k) => [k, `\${${k}}`])), ...own };
    }
  }

  for (const route of web) if (!compose.services[route.service]) throw new Skip(`a domain points at ${route.service}, which does not exist`);

  const names = new Map(variables.map((v) => [v.name, v]));
  /** Whether filling in `from` comes back round to `to`. */
  const leadsTo = (from: string, to: string, seen = new Set<string>()): boolean => {
    if (from === to) return true;
    if (seen.has(from)) return false;
    seen.add(from);
    const next = names.get(from)?.value ?? "";
    return [...next.matchAll(/\$\{(\w+)/g)].some((m) => leadsTo(m[1], to, seen));
  };
  for (const v of variables) {
    if (v.make === "jwt" && (v.secret === v.name || !names.has(v.secret!))) {
      Object.assign(v, { make: "password", length: 64 });
      delete v.secret;
      delete v.payload;
    }
    v.value &&= v.value.replace(/\$\{(\w+):?-([^{}]*)\}/g, (all, name, fallback) => (leadsTo(name, v.name) ? fallback : all));
  }

  // What compose reads and the template does not set is for the person to fill in.
  for (const { name, operator } of references(compose)) {
    const known = names.get(name);
    if (known) {
      if (operator?.endsWith("?") && known.value === "") {
        delete known.value;
        Object.assign(known, { make: "input", required: true });
      }
      continue;
    }
    const input: Variable = { name, make: "input", ...(operator?.endsWith("?") ? { required: true } : {}) };
    names.set(name, input);
    variables.push(input);
  }

  return {
    slug,
    name: meta.name ?? slug,
    description: meta.description,
    category: meta.tags?.[0],
    tags: meta.tags ?? [],
    docs: meta.links?.docs ?? meta.links?.website,
    version: String(meta.version ?? "latest"),
    source: { collection: "dokploy", path: `blueprints/${slug}`, commit, license: "MIT" },
    needs: clean(compose, web),
    variables,
    web,
    files,
    compose,
  };
}
