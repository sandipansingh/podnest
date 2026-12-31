import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { parse } from "yaml";
import { fixedSecrets, replaceSecrets } from "../src/secrets.ts";

const template = (parts: any): any => ({ variables: [], files: [], compose: { services: {} }, ...parts });
const env = (environment: any) => template({ compose: { services: { a: { image: "x", environment } } } });
const values = (t: any, allowed?: string[]) => fixedSecrets(t, allowed).map((f) => f.value);

test("finds a fixed secret in every place that can hold one", () => {
  const cases: [string, any][] = [
    ["variable", template({ variables: [{ name: "ADMIN_PASSWORD", value: "hunter2" }] })],
    ["default of a question", template({ variables: [{ name: "ADMIN_PASSWORD", make: "input", value: "hunter2" }] })],
    ["environment", env({ JWT_SECRET: "hunter2" })],
    ["environment as a list", env(["JWT_SECRET=hunter2"])],
    ["fallback", env({ JWT_SECRET: "${JWT_SECRET:-hunter2}" })],
    ["fallback of an empty variable", { ...env({ JWT_SECRET: "${JWT_SECRET:-hunter2}" }), variables: [{ name: "JWT_SECRET", value: "" }] }],
    ["settings inside a variable", env({ CONFIGURATION: "db:\n  password: hunter2\n" })],
    ["address", env({ DATABASE_URL: "postgres://me:hunter2@db/app" })],
    ["command", template({ compose: { services: { a: { command: "redis-server --requirepass hunter2" } } } })],
    ["command as a list", template({ compose: { services: { a: { command: ["serve", "--password", "hunter2"] } } } })],
    ["health check", template({ compose: { services: { a: { healthcheck: { test: ["CMD", "mysqladmin", "--password=hunter2"] } } } } })],
    ["file", template({ files: [{ path: "app.yml", content: "db:\n  password: hunter2\n" }] })],
    ["config", template({ compose: { services: {}, configs: { c: { content: "secret = \"hunter2\"" } } } })],
  ];
  for (const [place, t] of cases) assert.deepEqual(values(t), ["hunter2"], place);
});

test("finds passwords in unusual forms", () => {
  const cases: [string, any, string][] = [
    ["only digits", env({ DB_PASSWORD: "12345" }), "12345"],
    ["a number", env({ DB_PASSWORD: 12345 }), "12345"],
    ["starts with a sign", env({ DB_PASSWORD: "!changeme" }), "!changeme"],
    ["has a space", env({ DB_PASSWORD: "change me" }), "change me"],
    ["has a space, in a file", template({ files: [{ path: "a.yml", content: "password: \"change me\"" }] }), "change me"],
    ["fallback in an address", { ...env({ URL: "postgres://u:${PW:-hunter2}@db" }), variables: [{ name: "PW", make: "input" }] }, "hunter2"],
    ["fallback in a command", template({ compose: { services: { a: { command: "redis-server --requirepass ${REDIS_PASSWORD:-hunter2}" } } } }), "hunter2"],
    ["question in an address", env({ URL: "postgres://db/app?user=a&password=hunter2" }), "hunter2"],
    ["config line", template({ files: [{ path: "redis.conf", content: "port 6379\nrequirepass hunter2" }] }), "hunter2"],
    ["XML", template({ files: [{ path: "users.xml", content: "<user><password>hunter2</password></user>" }] }), "hunter2"],
  ];
  for (const [form, t, value] of cases) {
    assert.deepEqual(values(t), [value], form);
    const out = replaceSecrets(t);
    assert.deepEqual(fixedSecrets(out), [], form);
    assert.ok(!JSON.stringify(out).includes(value), form);
  }
});

test("a password that an app shares with its own storage changes in both", () => {
  const t = env({ AWS_SECRET_ACCESS_KEY: "minio123", MINIO_ROOT_PASSWORD: "minio123", MINIO_ROOT_USER: "minio123" });
  assert.deepEqual(values(t), ["minio123", "minio123"]);
  assert.deepEqual(replaceSecrets(t).compose.services.a.environment, {
    AWS_SECRET_ACCESS_KEY: "${MINIO_ROOT_PASSWORD}", MINIO_ROOT_PASSWORD: "${MINIO_ROOT_PASSWORD}", MINIO_ROOT_USER: "minio123",
  });
});

test("finds hashes and long keys whatever they are called", () => {
  assert.equal(values(env({ USERS: "admin:$2y$10$jsRWHw54uxTUIfhjgUrB9u8HSzPk7TUuQri9sXZrKzRXcScvwYor." })).length, 1);
  assert.equal(values(env({ THING: "aa093264ef885029653eea20dfcf51ae" })).length, 1);
});

test("leaves alone what is made, public or somebody else's", () => {
  const t = env({
    JWT_SECRET: "${JWT_SECRET}", DB_PASSWORD_FILE: "/run/secrets/db", TOKEN_TTL: "3600", JWT_SECRET_KEY: "@/jwks/jwks.json", SSL_KEY: "etc/server.key", PUBLIC_KEY: "abc",
    SMTP_PASSWORD: "change-me", PASSWORD_LOGIN_ENABLED: "true", API_KEY: "", DATABASE_URL: "postgres://me:${DB}@db/app",
  });
  assert.deepEqual(fixedSecrets(t), []);
});

test("a value that a fix calls not secret is neither found nor replaced", () => {
  const t = env({ S3_KEY: "enteadmin", BLOB: "aa093264ef885029653eea20dfcf51ae" });
  assert.deepEqual(values(t, ["enteadmin", "aa093264"]), []);
  assert.deepEqual(replaceSecrets(t, ["enteadmin", "aa093264"]), t);
});

test("the same password in two places becomes the same new one", () => {
  const out = replaceSecrets(template({
    compose: { services: { db: { environment: { POSTGRES_PASSWORD: "postgres" } }, app: { environment: { URL: "postgres://postgres:postgres@db/x" } } } },
    files: [{ path: "a.env", content: "DB_PASSWORD=postgres\nDB_USER=postgres" }],
  }));
  assert.deepEqual(out.variables, [{ name: "POSTGRES_PASSWORD", make: "password", length: 32 }]);
  assert.equal(out.compose.services.app.environment.URL, "postgres://postgres:${POSTGRES_PASSWORD}@db/x");
  assert.equal(out.files[0].content, "DB_PASSWORD=${POSTGRES_PASSWORD}\nDB_USER=postgres");
  assert.deepEqual(fixedSecrets(out), []);
});

test("does not take the name of a variable that exists", () => {
  const out = replaceSecrets(template({ variables: [{ name: "DB_PASSWORD", value: "hunter2" }] }));
  assert.deepEqual(out.variables, [{ name: "DB_PASSWORD", value: "${DB_PASSWORD_2}" }, { name: "DB_PASSWORD_2", make: "password", length: 32 }]);
});

test("a fallback makes way for a variable of its own", () => {
  const out = replaceSecrets(env({ JWT_SECRET: "${JWT:-hunter2}" }));
  assert.equal(out.compose.services.a.environment.JWT_SECRET, "${JWT_SECRET}");
  assert.deepEqual(out.variables, [{ name: "JWT_SECRET", make: "password", length: 32 }]);
});

test("a fallback that is never used is no secret", () => {
  const t = { ...env({ JWT_SECRET: "${JWT:-hunter2}" }), variables: [{ name: "JWT", make: "password" }] };
  assert.deepEqual(fixedSecrets(t), []);
  assert.deepEqual(replaceSecrets(t), t);
});

test("hashes and long keys are left for a person", () => {
  const t = env({ APP_KEY: "x".repeat(44), USERS: "$2y$10$jsRWHw54uxTUIfhjgUrB9u8HSzPk7TUuQri9sXZrKzRXcScvwYor." });
  assert.equal(fixedSecrets(replaceSecrets(t)).length, 2);
});

test("no template in the catalog has a fixed secret", () => {
  const root = join(import.meta.dirname, "../..");
  for (const slug of readdirSync(join(root, "catalog"))) {
    const t = JSON.parse(readFileSync(join(root, "catalog", slug, "template.json"), "utf8"));
    t.compose = parse(readFileSync(join(root, "catalog", slug, "compose.yaml"), "utf8"));
    const fix = join(root, "fixes", `${slug}.json`);
    const { notSecret } = existsSync(fix) ? JSON.parse(readFileSync(fix, "utf8")) : {} as any;
    // Never the value itself: this may run where others can read it.
    assert.deepEqual(fixedSecrets(t, notSecret).map((f) => `${slug}: ${f.name} in ${f.where}`), []);
  }
});
