// Fills in one template: the values for compose's env file and the text of its mounted files.
import { createHmac, randomBytes, randomInt, randomUUID } from "node:crypto";
import type { File, Variable } from "./types.ts";

const ALNUM = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
const LOWER = "abcdefghijklmnopqrstuvwxyz0123456789";
const SYMBOLS = ALNUM + "!@#%^*_-+=";

const pick = (from: string, length: number) => Array.from({ length }, () => from[randomInt(from.length)]).join("");
const base64url = (value: object | string) =>
  Buffer.from(typeof value === "string" ? value : JSON.stringify(value)).toString("base64url");

export interface Options {
  domain: (variable: string) => string;
  scheme: "http" | "https";
  given?: Record<string, string>;
}

export function render(template: { variables: Variable[]; files: File[] }, { domain, scheme, given = {} }: Options) {
  const byName = new Map(template.variables.map((v) => [v.name, v]));
  const done = new Map<string, string | undefined>([["PODNEST_SCHEME", scheme]]);

  const expand = (text: string, busy: Set<string>): string =>
    text.replace(/\$\{([A-Za-z_][\w.-]*)(?:(:?[-?])([^{}]*))?\}/g, (all, name, operator, fallback) => {
      const value = byName.has(name) || done.has(name) ? resolve(name, busy) : undefined;
      if (operator?.endsWith("-")) return value || fallback;
      return value ?? all;
    });

  const make = (v: Variable, busy: Set<string>): string | undefined => {
    const length = v.length ?? 32;
    switch (v.make) {
      case "domain": return domain(v.name);
      case "password": return pick(ALNUM, length);
      case "string": return pick(ALNUM, length);
      case "symbols": return pick(SYMBOLS, length);
      case "lowercase": return pick(LOWER, length);
      case "base64": return randomBytes(length).toString("base64");
      case "hex": return randomBytes(Math.ceil(length / 2)).toString("hex").slice(0, length);
      case "uuid": return randomUUID();
      case "username": return "u" + pick(LOWER, 9);
      case "email": return `${pick(LOWER, 8)}@example.com`;
      case "port": return String(randomInt(20000, 60000));
      case "timestamp": {
        const ms = v.at ? Date.parse(v.at) : Date.now();
        return String(v.unit === "s" ? Math.floor(ms / 1000) : ms);
      }
      case "jwt": {
        const secret = resolve(v.secret!, busy);
        if (!secret) throw new Error(`${v.name} needs the secret ${v.secret}`);
        const now = Math.floor(Date.now() / 1000);
        const custom = v.payload ? JSON.parse(resolve(v.payload, busy) ?? "{}") : {};
        const body = { iss: "supabase", iat: now, exp: now + 100 * 365 * 86400, ...(v.role ? { role: v.role } : {}), ...custom };
        const signed = `${base64url({ alg: "HS256", typ: "JWT" })}.${base64url(body)}`;
        return `${signed}.${createHmac("sha256", secret).update(signed).digest("base64url")}`;
      }
      default: return v.value === undefined ? undefined : expand(v.value, busy);
    }
  };

  function resolve(name: string, busy: Set<string>): string | undefined {
    if (done.has(name)) return done.get(name);
    const variable = byName.get(name);
    if (!variable || busy.has(name)) return undefined;
    busy.add(name);
    const value = given[name] ?? make(variable, busy);
    busy.delete(name);
    done.set(name, value);
    return value;
  }

  const env: Record<string, string> = {};
  for (const variable of template.variables) {
    const value = resolve(variable.name, new Set());
    if (value !== undefined) env[variable.name] = value;
  }

  const files = template.files.map((file) => ({
    path: file.path,
    content: file.content.replace(/\$\{([A-Za-z_][\w.-]*)\}/g, (all, name) => done.get(name) ?? all),
  }));

  return { env, files };
}

export const envFile = (env: Record<string, string>): string =>
  Object.entries(env)
    .filter(([name]) => /^[A-Za-z_][\w.-]*$/.test(name))
    .map(([name, value]) => `${name}='${value.replaceAll("'", "\\'")}'\n`)
    .join("");
