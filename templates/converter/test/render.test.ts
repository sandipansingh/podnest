import { test } from "node:test";
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { render, envFile } from "../src/render.ts";
import type { Variable } from "../src/types.ts";

const run = (variables: Variable[], files: { path: string; content: string }[] = [], given: Record<string, string> = {}) =>
  render({ variables, files }, { domain: (name) => `${name.toLowerCase().replaceAll("_", "-")}.test`, scheme: "https", given });

test("generates each kind of value in its shape", () => {
  const { env } = run([
    { name: "p", make: "password", length: 40 },
    { name: "s", make: "symbols", length: 20 },
    { name: "l", make: "lowercase", length: 12 },
    { name: "b", make: "base64", length: 32 },
    { name: "h", make: "hex", length: 64 },
    { name: "u", make: "uuid" },
    { name: "e", make: "email" },
    { name: "n", make: "username" },
    { name: "o", make: "port" },
    { name: "t", make: "timestamp", unit: "s", at: "2030-01-01T00:00:00Z" },
  ]);
  assert.match(env.p, /^[A-Za-z0-9]{40}$/);
  assert.equal(env.s.length, 20);
  assert.match(env.l, /^[a-z0-9]{12}$/);
  assert.equal(Buffer.from(env.b, "base64").length, 32);
  assert.match(env.h, /^[0-9a-f]{64}$/);
  assert.match(env.u, /^[0-9a-f-]{36}$/);
  assert.match(env.e, /^[a-z0-9]+@[a-z0-9.-]+$/);
  assert.match(env.n, /^[a-z][a-z0-9]+$/);
  assert.ok(Number(env.o) >= 20000);
  assert.equal(env.t, "1893456000");
});

test("fills in values that point at other values", () => {
  const { env, files } = run(
    [
      { name: "URL", value: "${PODNEST_SCHEME}://${d}" },
      { name: "DB", value: "x:${P}@h/${NAME:-main}" },
      { name: "P", value: "${p}" },
      { name: "d", make: "domain" },
      { name: "p", make: "password", length: 8 },
    ],
    [{ path: "a", content: "${URL} ${HOME} $p" }],
  );
  assert.equal(env.URL, "https://d.test");
  assert.equal(env.DB, `x:${env.p}@h/main`);
  assert.equal(files[0].content, "https://d.test ${HOME} $p");
});

test("signs tokens with the named secret", () => {
  const { env } = run([
    { name: "a", make: "jwt", secret: "k", role: "anon" },
    { name: "b", make: "jwt", secret: "k", payload: "pl" },
    { name: "pl", value: '{"role":"custom","exp":1893456000}' },
    { name: "k", make: "password", length: 32 },
  ]);
  for (const [token, role] of [[env.a, "anon"], [env.b, "custom"]]) {
    const [head, body, sig] = token.split(".");
    assert.equal(createHmac("sha256", env.k).update(`${head}.${body}`).digest("base64url"), sig);
    assert.equal(JSON.parse(Buffer.from(body, "base64url").toString()).role, role);
  }
});

test("leaves unfilled inputs out, so compose defaults apply", () => {
  const { env } = run([{ name: "TZ", make: "input" }, { name: "N", make: "input", value: "3000" }, { name: "G", make: "input" }], [], { G: "mine" });
  assert.deepEqual(env, { N: "3000", G: "mine" });
});

test("writes an env file that compose reads literally", () => {
  assert.equal(envFile({ A: "it's $HOME", B: "" }), "A='it\\'s $HOME'\nB=''\n");
});
