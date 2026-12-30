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
