// Reads one file of Coolify's templates/compose (Apache 2.0), including its SERVICE_* magic values.
import { clean, environment, readCompose, references, safePath } from "./compose.ts";
import { Skip, type File, type Route, type Template, type Variable } from "./types.ts";

const ADDRESS = /^SERVICE_(URL|FQDN)_([A-Z0-9_]+?)(?:_(\d+))?$/;
const MAGIC = /^SERVICE_(PASSWORDWITHSYMBOLS|PASSWORD|LOWERCASEUSER|USER|REALBASE64|BASE64|HEX)(?:_(32|64|128))?_(.+)$/;
function header(text: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const line of text.split("\n")) {
    const match = /^#\s*([a-z_]+):\s*(.*)$/.exec(line);
    if (match) out[match[1]] = match[2].trim().replace(/^"(.*)"$/, "$1");
    else if (line.trim() && !line.startsWith("#")) break;
  }
  return out;
}

export function convertCoolify({ slug, text, commit }: { slug: string; text: string; commit: string }): Template {
  const head = header(text);
  if (head.ignore === "true") throw new Skip("hidden by its own project");
  const compose = readCompose(text);
  const variables = new Map<string, Variable>();
  const declarations: { id: string; service: string; port?: number; path?: string }[] = [];
  const oneTime = new Set<string>();
  const files: File[] = [];

  const add = (variable: Variable) => {
    const old = variables.get(variable.name);
    if (!old) variables.set(variable.name, variable);
    else if (variable.required || (variable.value && !old.value)) variables.set(variable.name, { ...old, ...variable });
  };

  const want = (name: string, operator = "", fallback = "") => {
    const address = ADDRESS.exec(name);
    const magic = MAGIC.exec(name);
    if (address) {
      const host = `SERVICE_FQDN_${address[2]}`;
      add({ name: host, make: "domain" });
      if (address[1] === "URL") add({ name, value: `\${PODNEST_SCHEME}://\${${host}}` });
      else if (name !== host) add({ name, value: `\${${host}}` });
    } else if (name.startsWith("SERVICE_SUPABASEANON") || name.startsWith("SERVICE_SUPABASESERVICE")) {
      want("SERVICE_PASSWORD_JWT");
      add({ name, make: "jwt", secret: "SERVICE_PASSWORD_JWT", role: name.includes("ANON") ? "anon" : "service_role" });
    } else if (name.startsWith("SERVICE_NAME_")) {
      const wanted = name.slice("SERVICE_NAME_".length).toLowerCase();
      const service = Object.keys(compose.services).find((s) => s.toLowerCase().replace(/[^a-z0-9]/g, "_") === wanted);
      add({ name, value: service ?? wanted });
    } else if (magic) {
      const [, kind, size] = magic;
      const n = (fallbackLength: number) => Number(size) || fallbackLength;
      const made: Record<string, Omit<Variable, "name">> = {
        PASSWORD: { make: "password", length: n(32) },
        PASSWORDWITHSYMBOLS: { make: "symbols", length: n(32) },
        USER: { make: "string", length: 16 },
        LOWERCASEUSER: { make: "lowercase", length: 16 },
        BASE64: { make: "string", length: n(32) }, // Not base64 despite the name.
        REALBASE64: { make: "base64", length: n(32) },
        HEX: { make: "hex", length: n(32) },
      };
      add({ name, ...made[kind] });
    } else if (operator.endsWith("?")) {
      add({ name, make: "input", required: true, ...(fallback && !/\s/.test(fallback) ? { value: fallback } : {}) });
    } else add({ name, make: "input", ...(operator.endsWith("-") && fallback && !fallback.includes("$") ? { value: fallback } : {}) });
  };

  for (const [name, service] of Object.entries<any>(compose.services)) {
    if (service.exclude_from_hc) oneTime.add(name);
    if (service.environment) {
      const env = environment(service);
      for (const [key, value] of Object.entries(env)) {
        const address = ADDRESS.exec(key);
        const path = typeof value === "string" && value.startsWith("/") ? value : undefined;
        if (address && (value === null || value === "" || path)) {
          declarations.push({ id: address[2], service: name, port: address[3] ? Number(address[3]) : undefined, path });
        }
        if (value === null || (address && (value === "" || path))) {
          env[key] = `\${${key}}`;
          want(key);
        }
      }
      service.environment = env;
    }

    service.volumes &&= service.volumes.map((volume: any) => {
      if (typeof volume !== "object") return volume;
      const { content, is_directory, isDirectory, mode, ...rest } = volume;
      if (typeof content === "string") {
        const path = safePath(String(rest.source).replace(/^\.?\//, ""));
        if (!path) throw new Skip("a mounted file has no path");
        files.push({ path, content });
        for (const m of content.matchAll(/\$\{(SERVICE_\w+)\}/g)) want(m[1]);
        return `./${path}:${rest.target}${rest.read_only ? ":ro" : ""}`;
      }
      return rest;
    });
  }

  for (const { name, operator, fallback } of references(compose)) want(name, operator, fallback);

  const headerPort = Number(head.port) || undefined;
  const exposed = (service: string) => headerPort ?? (Number(compose.services[service].expose?.[0]) || undefined);
  const web: Route[] = [];
  const route = (id: string, service: string, port: number | undefined, path = "/") => {
    if (port && !web.some((r) => r.service === service && r.port === port && r.path === path)) {
      web.push({ service, port, domain: `SERVICE_FQDN_${id}`, path });
    }
  };
  for (const id of new Set(declarations.map((d) => d.id))) {
    const mine = declarations.filter((d) => d.id === id);
    const exact = mine.filter((d) => d.port || d.path);
    for (const d of exact.length ? exact : mine.slice(0, 1)) route(id, d.service, d.port ?? exposed(d.service), d.path);
  }
  if (web.length === 0 && headerPort) {
    const domain = [...variables.values()].find((v) => v.make === "domain");
    if (domain) {
      const id = domain.name.slice("SERVICE_FQDN_".length);
      const names = Object.keys(compose.services);
      route(id, names.find((s) => s.toUpperCase().replace(/[^A-Z0-9]/g, "_") === id) ?? names[0], headerPort);
    }
  }

  const needs = clean(compose, web, oneTime);
  const image = compose.services[web[0]?.service ?? Object.keys(compose.services)[0]].image ?? "";
  // People see the version, so a tag that can be changed counts as its default: `${TAG:-1.2}` is 1.2.
  const first = image.replace(/\$\{\w+:?-([^}]*)\}/g, "$1");
  const tag = /:([^:/@]+)(@|$)/.exec(first)?.[1];

  return {
    slug,
    name: slug.split("-").map((w) => w.charAt(0).toUpperCase() + w.slice(1)).join(" "),
    description: head.slogan,
    category: head.category,
    tags: head.tags?.split(",").map((t) => t.trim()).filter(Boolean) ?? [],
    docs: head.documentation?.replace(/[?&]utm_source=coolify\.io/, ""),
    version: tag ?? "latest",
    source: { collection: "coolify", path: `templates/compose/${slug}.yaml`, commit, license: "Apache-2.0" },
    needs,
    variables: [...variables.values()],
    web,
    files,
    compose,
  };
}
