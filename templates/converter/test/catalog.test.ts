import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, readdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { build } from "../src/catalog.ts";
import { parse } from "yaml";

function collections() {
  const root = mkdtempSync(join(tmpdir(), "pn-"));
  const put = (path: string, text: string) => {
    mkdirSync(join(root, path, ".."), { recursive: true });
    writeFileSync(join(root, path), text);
  };
  const dok = (id: string, compose: string, toml = "") => {
    put(`dokploy/blueprints/${id}/docker-compose.yml`, compose);
    put(`dokploy/blueprints/${id}/template.toml`, toml);
    put(`dokploy/blueprints/${id}/meta.json`, `{"id":"${id}","name":"${id}"}`);
  };
  dok("both", "services:\n  a:\n    image: d:1\n");
  dok("checked-elsewhere", "services:\n  a:\n    image: d:1\n");
  dok("broken", "services:\n  a:\n    build: .\n");
  put("coolify/templates/compose/both.yaml", "services:\n  a:\n    image: c:1\n    healthcheck: {test: [CMD, 'true']}\n");
  put("coolify/templates/compose/checked_elsewhere.yaml", "services:\n  a:\n    image: c:1\n");
  put("coolify/templates/compose/only.yaml", "services:\n  a:\n    image: c:2\n");
  return root;
}

const run = (root: string) =>
  build({ dokploy: join(root, "dokploy"), coolify: join(root, "coolify"), out: join(root, "catalog"), fixes: join(root, "fixes"), commits: { dokploy: "d", coolify: "c" } });

const read = (root: string, slug: string) => JSON.parse(readFileSync(join(root, "catalog", slug, "template.json"), "utf8"));
const image = (root: string, slug: string) => parse(readFileSync(join(root, "catalog", slug, "compose.yaml"), "utf8")).services.a.image;

test("lists each app once, preferring the one with a health check", () => {
  const root = collections();
  const report = run(root);
  assert.deepEqual(readdirSync(join(root, "catalog")).sort(), ["both", "checked-elsewhere", "only"]);
  assert.equal(image(root, "both"), "c:1");
  assert.equal(read(root, "both").also.collection, "dokploy");
  assert.match(readFileSync(join(root, "catalog/both/compose.yaml"), "utf8"), /^# Changed by Podnest.*coolify .*Apache-2.0.*commit c/);
  assert.equal(image(root, "checked-elsewhere"), "d:1");
  assert.deepEqual(report.skipped.map((s) => s.slug), ["broken"]);
});

test("applies a fix on top, and drops what is no longer listed", () => {
  const root = collections();
  run(root);
  mkdirSync(join(root, "fixes"));
  writeFileSync(join(root, "fixes/both.json"), JSON.stringify({ use: "dokploy", compose: { services: { a: { image: "fixed:1", restart: null } } }, variables: [{ name: "X", make: "input", value: "1" }] }));
  writeFileSync(join(root, "fixes/only.json"), JSON.stringify({ skip: "image is gone" }));
  const report = run(root);
  assert.equal(image(root, "both"), "fixed:1");
  assert.equal(read(root, "both").fixed, true);
  assert.equal(read(root, "both").variables.at(-1).name, "X");
  assert.deepEqual(readdirSync(join(root, "catalog")).sort(), ["both", "checked-elsewhere"]);
  assert.ok(report.skipped.some((s) => s.slug === "only" && s.reason === "image is gone"));
});

test("leaves out the advertisement at the end of a description", () => {
  const root = collections();
  const describe = (description: string) => {
    writeFileSync(join(root, "dokploy/blueprints/checked-elsewhere/meta.json"), JSON.stringify({ name: "A", description }));
    run(root);
    return read(root, "checked-elsewhere").description;
  };
  assert.equal(describe("Cal.com books. Self-host it on your own server with Dokploy, which deploys Cal.com as a Docker Compose service."), "Cal.com books.");
  assert.equal(describe("It counts. Deploy it with Dokploy in a few clicks."), "It counts.");
  // Some were saved in the wrong encoding.
  assert.equal(describe("\u00f0\u0178\u2014\u201a\u00ef\u00b8\u008fA file list\u00e2\u20ac\u201dwith caf\u00c3\u00a9s."), "A file list\u2014with caf\u00e9s.");
  assert.equal(describe("Caf\u00e9 \u2014 3 cups."), "Caf\u00e9 \u2014 3 cups.");
  assert.equal(describe("It is fast. Self-host it at home."), "It is fast. Self-host it at home.");
});

// The names belong to other projects. They stay in `source`, `also`, the licenses and the header of
// each Compose file, which say where a template comes from.
test("no text that people read names another platform", () => {
  const catalog = new URL("../../catalog/", import.meta.url).pathname;
  const found = readdirSync(catalog).flatMap((slug) => {
    const t = JSON.parse(readFileSync(join(catalog, slug, "template.json"), "utf8"));
    const texts = [t.slug, t.name, t.description, t.category, t.docs, ...t.tags, ...t.variables.flatMap((v: any) => [v.name, v.value])];
    return texts.filter((text) => /dokploy|coolify/i.test(text ?? "")).map((text) => `${slug}: ${text}`);
  });
  assert.deepEqual(found, []);
});

// Without it, MongoDB 8 does not start on Linux 6.19 and newer. See fixes/novu.json.
test("MongoDB 8 starts on new versions of Linux", () => {
  const catalog = join(import.meta.dirname, "../../catalog");
  const wrong = readdirSync(catalog).flatMap((slug) => {
    const { services } = parse(readFileSync(join(catalog, slug, "compose.yaml"), "utf8"));
    return Object.entries<any>(services)
      .filter(([, { image = "" }]) => /(^|[/-])(mongo|percona-server-mongodb|mongodb-community-server)(:(8|9|latest).*)?$/.test(image))
      .filter(([, { environment }]) => environment?.GLIBC_TUNABLES !== "glibc.pthread.rseq=1")
      .map(([name]) => `${slug}: ${name}`);
  });
  assert.deepEqual(wrong, []);
});

test("gives each install its own password, and refuses a template where that is not possible", () => {
  const root = collections();
  const put = (id: string, value: string) => {
    mkdirSync(join(root, "dokploy/blueprints", id));
    writeFileSync(join(root, "dokploy/blueprints", id, "docker-compose.yml"), `services:\n  a:\n    image: d:1\n    environment:\n      APP_KEY: ${value}\n`);
    writeFileSync(join(root, "dokploy/blueprints", id, "template.toml"), "");
  };
  put("simple", "hunter2");
  put("long", "k".repeat(44));
  put("known", "k".repeat(44));
  put("overruled", "hunter2");
  mkdirSync(join(root, "fixes"));
  writeFileSync(join(root, "fixes/overruled.json"), JSON.stringify({ variables: [{ name: "OWN", make: "hex" }], compose: { services: { a: { environment: { APP_KEY: "${OWN}" } } } } }));
  writeFileSync(join(root, "fixes/known.json"), JSON.stringify({ notSecret: ["kkkk"] }));
  const report = run(root);
  assert.deepEqual(read(root, "simple").variables, [{ name: "APP_KEY", make: "password", length: 32 }]);
  assert.deepEqual(readdirSync(join(root, "catalog")).sort(), ["both", "checked-elsewhere", "known", "only", "overruled", "simple"]);
  assert.deepEqual(read(root, "overruled").variables, [{ name: "OWN", make: "hex" }], "no password that nothing uses");
  assert.equal(read(root, "known").notSecret, undefined);
  assert.equal(report.skipped.find((s) => s.slug === "long")?.reason, "has a fixed secret: APP_KEY in a environment");
});
