// Finds passwords, keys and tokens that are written into a template, so that every install would
// share them, and gives each install its own instead.
import { environment } from "./compose.ts";
import type { Template, Variable } from "./types.ts";

export interface Fixed { where: string; name: string; value: string }

/** Names of values that only one install may know. */
const SECRET = /pass(word|wd|phrase|code)?s?(\d*|_hash|_default)$|(^|[_.-])(pass|pwd|pw)$|secret|token$|salt$|pepper|credentials$|(^|[_.-])(api|app|auth|account|admin|cookie|cron|crypt|cry|crypto|encrypt|encryption|enc|hash|hmac|jwt|jwk|license|master|private|root|session|sign|signing|signature|security|service|setup|shared|system|webhook)[_.-]?keys?([_.-]|$)|(^|[_.-])keys?$|(api|encryption|encrypt|private|master|app|signing)keys?$|key_val/i;
/** Names that only sound like one. An access key is the user name of a storage. */
const NOT_SECRET = /(_file|_path|_dir|_url|_uri|_host|_port|_name|_user|_users|_username|_header|_type|_algorithm|_alg|_format|_length|_size|_count|_limit|_enabled|_disabled|_policy|_prefix|_provider|_endpoint|_issuer|_audience|_id|_field|_claim|_claim_key|_scope|_method|_mode|_minutes|_seconds|_hours|_days|_time|_store|_symbol|_supply|_version|prefix_key)$|public_?key|allow_empty|random|expir|_ttl|lifetime|(max|min|input|output|cost|total)_?(per_)?tokens?|require_|enable|disable|validity|site_?key|^(?!.*secret).*access_?key$/i;
/** Accounts at other companies. A placeholder there opens nothing. */
const ELSEWHERE = /smtp|mail|openai|anthropic|google|assistants|openrouter|stripe|workos|cloudflare|aws|platinum|zabbix_api/i;

const REFERENCE = /\$\$?\{[^{}]*\}|\$\$?[A-Za-z_]\w*|\{\{[^}]*\}\}/;
const FALLBACK = /^\$\{([A-Za-z_]\w*):?-([^{}]*)\}$/;
const WORD = /^[\w<][^\s"'`(){}[\],;\\]*$/;

/** The text that is the same for every install, or nothing if it cannot be a secret. */
function literal(raw: unknown): string | undefined {
  if (typeof raw !== "string" && typeof raw !== "number") return;
  const text = String(raw).trim().replace(/^(["'])(.*)\1$/, "$2").trim();
  if (!WORD.test(text) || REFERENCE.test(text)) return;
  if (/^(true|false|yes|no|on|off|null|none|nil|undefined|disabled|enabled|optional|required|\d{1,5}[smhd]?)$/i.test(text)) return;
  if (/^(https?:|file:|env:|os\.)/.test(text)) return;
  return text;
}

const isSecret = (name: string) => SECRET.test(name) && !NOT_SECRET.test(name) && !ELSEWHERE.test(name);

const ADDRESS = /(\b[a-z][a-z0-9+.-]*:\/\/[^\s:@/"'`]*:)([^\s@/"'`{}$%]+)(?=@)/gi;
const FLAG = /((?:^|\s)--?([a-z][\w-]*)[= ]+["']?)([^\s"'$-][^\s"']*)/gi;
const ASSIGNED = /(\b([A-Z][A-Z0-9_]+)=["']?)([^\s"';$]+)/g;
const LINE = /^(\s*(?:export\s+|-\s+)?["']?([A-Za-z_][\w.-]*)["']?\s*[:=]\s*["']?)([^\s"',]+)(["']?\s*,?\s*(?:#.*)?)$/;
/** Text that a computer made: hashes of passwords, and long random keys. Checksums of files are fine. */
const HASH = /\$(?:2[aby]|argon2\w*|6|5|1)\$[^\s"']+/g;
const LONG = /(?<![\w/.:@-])(?:[0-9a-f]{32,}|(?=[\w+/-]*\d)(?=[\w+/-]*[a-z])(?=[\w+/-]*[A-Z])[\w+/-]{40,}={0,2})(?![\w/.-]|\s+[\w.-]+\/[\w.-])/g;

/** Gets the name and value of each fixed secret, and may return something to put in its place. */
type Visit = (fixed: Fixed) => string | undefined;

function inText(where: string, text: string, visit: Visit): string {
  return text
    .replace(ADDRESS, (all, before, password) => {
      const value = literal(password);
      const own = value && visit({ where, name: "address", value });
      return own ? before + own : all;
    })
    .replace(HASH, (all) => visit({ where, name: "hash", value: all }) ?? all)
    .replace(LONG, (all) => visit({ where, name: "random", value: all }) ?? all);
}

function named(where: string, name: string, text: string, visit: Visit): string {
  if (text.includes("\n")) return inFile(name, text, visit);
  const value = isSecret(name) ? literal(text) : undefined;
  return value ? (visit({ where, name, value }) ?? text) : inText(where, text, visit);
}

function inScript(where: string, text: string, visit: Visit): string {
  const swap = (all: string, before: string, name: string, raw: string) => {
    const value = literal(raw);
    const own = value && (name === "requirepass" || isSecret(name.replaceAll("-", "_"))) && visit({ where, name, value });
    return own ? before + own : all;
  };
  return inText(where, text.replace(FLAG, swap).replace(ASSIGNED, swap), visit);
}

function inFile(path: string, text: string, visit: Visit): string {
  if (/\.(md|ts|js|mjs|py|exs|sql|html|css|svg)$/.test(path)) return inText(path, text, visit);
  return text.split("\n").map((line) => {
    if (/^\s*(#|\/\/|;)/.test(line)) return line;
    const at = LINE.exec(line);
    if (!at) return inText(path, line, visit);
    return at[1] + named(path, at[2], at[3], visit) + at[4];
  }).join("\n");
}

/** Goes through every place of a template that can hold a secret, and changes it in place. */
function walk(template: Pick<Template, "variables" | "files" | "compose">, visit: Visit) {
  const variables = new Map(template.variables.map((v) => [v.name, v]));
  const change = (where: string, name: string, raw: unknown): unknown => {
    if (typeof raw !== "string" && typeof raw !== "number") return raw;
    const text = String(raw);
    const fallback = FALLBACK.exec(text);
    if (!fallback) {
      const own = named(where, name, text, visit);
      return own === text ? raw : own;
    }
    const known = variables.get(fallback[1]);
    // A variable that always has a value never needs its fallback.
    if (known?.value || (known?.make && known.make !== "input")) return raw;
    const own = named(where, name, fallback[2], visit);
    if (own === fallback[2]) return raw;
    if (!known) return own;
    // A question that nobody answers gets a made value instead of the fallback.
    delete known.make;
    delete known.required;
    known.value = own;
    return `\${${known.name}}`;
  };

  for (const v of template.variables) {
    if (v.value === undefined || (v.make && v.make !== "input")) continue;
    const own = change("variable", v.name, v.value) as string;
    if (own === v.value) continue;
    v.value = own;
    delete v.make;
    delete v.required;
  }
  for (const [service, spec] of Object.entries<any>(template.compose.services)) {
    if (spec.environment) {
      const env = environment(spec);
      let changed = false;
      for (const [name, value] of Object.entries(env)) {
        env[name] = change(`${service} environment`, name, value);
        changed ||= env[name] !== value;
      }
      if (changed) spec.environment = env;
    }
    const script = (where: string, value: any): any => {
      if (typeof value === "string") return inScript(where, value, visit);
      if (!Array.isArray(value)) return value;
      // A flag and its value can be two entries.
      return value.map((part, n) => {
        const flag = /^--?([a-z][\w-]*)$/i.exec(String(value[n - 1] ?? ""))?.[1];
        const fixed = flag && isSecret(flag.replaceAll("-", "_")) ? literal(part) : undefined;
        return (fixed && visit({ where, name: flag!, value: fixed })) ?? (typeof part === "string" ? inScript(where, part, visit) : part);
      });
    };
    for (const part of ["command", "entrypoint"]) if (spec[part]) spec[part] = script(`${service} ${part}`, spec[part]);
    if (spec.healthcheck?.test) spec.healthcheck.test = script(`${service} healthcheck`, spec.healthcheck.test);
  }
  for (const file of template.files) file.content = inFile(file.path, file.content, visit);
  for (const [name, config] of Object.entries<any>(template.compose.configs ?? {})) {
    if (typeof config?.content === "string") config.content = inFile(name, config.content, visit);
  }
}

const isAllowed = (value: string, allowed: string[]) => allowed.some((start) => value.startsWith(start));

/** `allowed`: how values start that a person has looked at, and that are no secret. */
export function fixedSecrets(template: Pick<Template, "variables" | "files" | "compose">, allowed: string[] = []): Fixed[] {
  const found: Fixed[] = [];
  walk(structuredClone({ variables: template.variables, files: template.files, compose: template.compose }), (fixed) => {
    if (!isAllowed(fixed.value, allowed)) found.push(fixed);
    return undefined;
  });
  return found;
}

/**
 * Every fixed password becomes a variable that Podnest fills in at each install. The same password
 * in two places becomes the same variable. Long keys are left for a person, because a program may
 * want them in a form of its own.
 */
export function replaceSecrets(template: Template, allowed: string[] = []): Template {
  const out = structuredClone(template);
  const made = new Map<string, Variable>();
  const taken = new Set(out.variables.map((v) => v.name));
  walk(out, ({ name, value }) => {
    if (name === "hash" || name === "random" || value.length >= 40 || isAllowed(value, allowed)) return undefined;
    let own = made.get(value);
    if (!own) {
      const base = name === "address" ? "PASSWORD" : name.replace(/\W/g, "_").toUpperCase();
      let free = base;
      for (let n = 2; taken.has(free); n++) free = `${base}_${n}`;
      taken.add(free);
      own = { name: free, make: "password", length: 32 };
      made.set(value, own);
    }
    return `\${${own.name}}`;
  });
  out.variables.push(...made.values());
  return out;
}
