// Converts both collections into one catalog: each app once, with our fixes applied on top.
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { stringify } from "yaml";
import { convertCoolify } from "./coolify.ts";
import { convertDokploy } from "./dokploy.ts";
import { fixedSecrets, replaceSecrets } from "./secrets.ts";
import type { Template } from "./types.ts";

export interface BuildOptions {
  dokploy: string;
  coolify: string;
  out: string;
  fixes: string;
  commits: { dokploy: string; coolify: string };
}

type Attempt = { template?: Template; reason?: string };

const slugOf = (name: string) => name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "");
const sameApp = (slug: string) => slug.replaceAll("-", "");
const read = (path: string) => readFileSync(path, "utf8");

const attempt = (convert: () => Template): Attempt => {
  try {
    return { template: convert() };
  } catch (error) {
    return { reason: (error as Error).message.split("\n")[0] };
  }
};

/** JSON merge patch (RFC 7386): objects merge, null removes, anything else replaces. */
function merge(base: any, patch: any): any {
  if (!patch || typeof patch !== "object" || Array.isArray(patch)) return patch;
  const out = base && typeof base === "object" && !Array.isArray(base) ? { ...base } : {};
  for (const [key, value] of Object.entries(patch)) {
    if (value === null) delete out[key];
    else out[key] = merge(out[key], value);
  }
  return out;
}

function fixed(template: Template, fix: any): Template {
  const { use, skip, notSecret, variables = [], compose, ...rest } = fix;
  const byName = new Map(template.variables.map((v) => [v.name, v]));
  for (const v of variables) byName.set(v.name, v);
  return { ...template, ...rest, fixed: true, variables: [...byName.values()], compose: merge(template.compose, compose ?? {}) };
}

/** Many descriptions end with an advertisement for the platform they were written for. */
const AD = /\s+(Self-host|Deploy) it\b.*\b(Dokploy|Coolify)\b.*$/s;

const LATIN = new TextDecoder("windows-1252");
const BYTES = new Map(Array.from({ length: 256 }, (_, byte) => [LATIN.decode(new Uint8Array([byte])), byte]));

/** Text that was read in the wrong encoding once, such as `â€”` for a dash. */
function readable(text: string): string {
  const bytes = [...text].map((char) => BYTES.get(char));
  if (bytes.includes(undefined)) return text;
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(new Uint8Array(bytes as number[]));
  } catch {
    return text;
  }
}

/** A picture in front of the text only disturbs in a list. */
const PICTURE = /^[\p{Extended_Pictographic}\uFE0F\u200D\s]+/u;

const describe = (text: string) => readable(text.replace(AD, "")).replace(PICTURE, "");

/** Whether the services people reach say themselves that they are up. Safe updates depend on it. */
const healthy = (t: Template) => {
  const services = t.web.length ? t.web.map((r) => r.service) : Object.keys(t.compose.services).slice(0, 1);
  return services.every((s) => t.compose.services[s].healthcheck);
};

/** Both licenses ask that a changed file says so, and where it came from. */
const header = ({ source }: Template) =>
  `# Changed by Podnest's converter from ${source.collection} ${source.path} (${source.license}), commit ${source.commit}.\n`;

export function build({ dokploy, coolify, out, fixes, commits }: BuildOptions) {
  const apps = new Map<string, { slug: string; dokploy?: () => Template; coolify?: () => Template; outdated?: boolean }>();
  const app = (slug: string) => {
    const key = sameApp(slug);
    if (!apps.has(key)) apps.set(key, { slug });
    return apps.get(key)!;
  };

  for (const id of readdirSync(join(dokploy, "blueprints")).sort()) {
    const dir = join(dokploy, "blueprints", id);
    app(slugOf(id)).dokploy = () => convertDokploy({
      slug: id,
      composeText: read(join(dir, "docker-compose.yml")),
      tomlText: read(join(dir, "template.toml")),
      meta: existsSync(join(dir, "meta.json")) ? JSON.parse(read(join(dir, "meta.json"))) : {},
      commit: commits.dokploy,
    });
  }
  const compose = join(coolify, "templates/compose");
  for (const file of readdirSync(compose).filter((f) => /\.ya?ml$/.test(f)).sort()) {
    const id = file.replace(/\.ya?ml$/, "");
    const text = read(join(compose, file));
    const entry = app(slugOf(id));
    entry.coolify = () => convertCoolify({ slug: id, text, commit: commits.coolify });
    entry.outdated = /^#\s*outdated:\s*true/m.test(text);
  }

  rmSync(out, { recursive: true, force: true });
  const listed: Template[] = [];
  const skipped: { slug: string; reason: string }[] = [];

  for (const entry of [...apps.values()].sort((a, b) => (a.slug < b.slug ? -1 : 1))) {
    const { slug } = entry;
    const path = join(fixes, `${slug}.json`);
    const fix = existsSync(path) ? JSON.parse(read(path)) : undefined;
    if (fix?.skip) {
      skipped.push({ slug, reason: fix.skip });
      continue;
    }
    const tried = {
      dokploy: entry.dokploy && attempt(entry.dokploy),
      coolify: entry.coolify && attempt(entry.coolify),
    };
    const c = tried.coolify?.template;
    const d = tried.dokploy?.template;
    const chosen = (fix?.use && tried[fix.use as keyof typeof tried]?.template) || (c && healthy(c) && !entry.outdated ? c : d ?? c);
    if (!chosen) {
      skipped.push({ slug, reason: [tried.dokploy?.reason, tried.coolify?.reason].filter(Boolean).join("; ") });
      continue;
    }
    const other = chosen === c ? d : c;
    let template: Template = { ...chosen, slug };
    if (other) template.also = { collection: other.source.collection, path: other.source.path };
    if (template.description) template.description = describe(template.description);
    const before = new Set([...template.variables, ...(fix?.variables ?? [])].map((v) => v.name));
    template = replaceSecrets(template, fix?.notSecret);
    if (fix) template = fixed(template, fix);
    // A fix may have taken over from a new password. People should not see one that opens nothing.
    const text = JSON.stringify(template);
    template.variables = template.variables.filter((v) => before.has(v.name) || text.includes(`\${${v.name}}`));
    const secret = fixedSecrets(template, fix?.notSecret)[0];
    if (secret) {
      skipped.push({ slug, reason: `has a fixed secret: ${secret.name} in ${secret.where}` });
      continue;
    }
    listed.push(template);

    const dir = join(out, slug);
    mkdirSync(dir, { recursive: true });
    const { compose: composeFile, ...info } = template;
    writeFileSync(join(dir, "template.json"), JSON.stringify(info, null, 2) + "\n");
    writeFileSync(join(dir, "compose.yaml"), header(template) + stringify(composeFile, { lineWidth: 0, aliasDuplicateObjects: false }));
  }

  return { listed, skipped };
}
