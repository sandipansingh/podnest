// podnest templates: `convert --dokploy <dir> --coolify <dir>` and `check <slug>... | --letters a-c`.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseArgs } from "node:util";
import { parse } from "yaml";
import { build } from "./catalog.ts";
import { check } from "./check.ts";

const templates = join(import.meta.dirname, "../..");
const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    dokploy: { type: "string" },
    coolify: { type: "string" },
    letters: { type: "string" },
    timeout: { type: "string" },
    memory: { type: "string" },
    "prune-images": { type: "boolean" },
  },
});
const [command, ...slugs] = positionals;

if (command === "convert" && values.dokploy && values.coolify) {
  const commit = (dir: string) => execFileSync("git", ["-C", dir, "rev-parse", "HEAD"], { encoding: "utf8" }).trim();
  const report = build({
    dokploy: values.dokploy,
    coolify: values.coolify,
    out: join(templates, "catalog"),
    fixes: join(templates, "fixes"),
    commits: { dokploy: commit(values.dokploy), coolify: commit(values.coolify) },
  });
  const from = (c: string) => report.listed.filter((t) => t.source.collection === c).length;
  const summary = { listed: report.listed.length, from_dokploy: from("dokploy"), from_coolify: from("coolify"), skipped: report.skipped };
  writeFileSync(join(templates, "report.json"), JSON.stringify(summary, null, 2) + "\n");
  console.log(`${summary.listed} listed (${summary.from_dokploy} Dokploy, ${summary.from_coolify} Coolify), ${report.skipped.length} skipped`);
} else if (command === "check") {
  let wanted = slugs;
  if (values.letters) {
    const [a, b = a] = values.letters.split("-");
    wanted = readdirSync(join(templates, "catalog")).filter((s) => s[0] >= a && s[0] <= b);
  }
  if (!wanted.length) throw new Error("name templates, or give --letters a-c");
  mkdirSync(join(templates, "checks"), { recursive: true });
  let passed = 0;
  for (const slug of wanted) {
    const dir = join(templates, "catalog", slug);
    if (!existsSync(dir)) throw new Error(`no template called ${slug}`);
    const template = { ...JSON.parse(readFileSync(join(dir, "template.json"), "utf8")), compose: parse(readFileSync(join(dir, "compose.yaml"), "utf8")) };
    const result = await check(template, { timeoutSeconds: values.timeout ? Number(values.timeout) : undefined, memoryMb: values.memory ? Number(values.memory) : undefined });
    writeFileSync(join(templates, "checks", `${slug}.json`), JSON.stringify(result, null, 2) + "\n");
    if (result.ok) passed++;
    console.log(`${result.ok ? "ok  " : "FAIL"} ${slug} ${result.seconds}s ${result.reason ?? ""}`);
    if (result.memory_mb) console.log(`     MB: ${JSON.stringify(result.memory_mb)}${result.out_of_memory ? ` out of memory: ${result.out_of_memory.join(", ")}` : ""}`);
    if (values["prune-images"]) execFileSync("docker", ["image", "prune", "-af"], { stdio: "ignore" });
  }
  console.log(`${passed} of ${wanted.length} passed`);
} else {
  console.error("usage: cli.ts convert --dokploy <dir> --coolify <dir> | check <slug>... [--letters a-c] [--timeout 300] [--prune-images]");
  process.exit(2);
}
