import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync, statSync, writeFileSync } from "node:fs";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { answer, connection } from "./stand-in.ts";

const dir = mkdtempSync(join(tmpdir(), "podnest-saml-"));
const socketPath = join(dir, "saml.sock");
let output = "";
let helper: ReturnType<typeof spawn>;

function launch(): Promise<void> {
  helper = spawn(process.execPath, [join(import.meta.dirname, "../src/main.ts")], {
    env: { ...process.env, PODNEST_SAML_SOCKET: socketPath },
  });
  return new Promise((resolve, reject) => {
    const onData = (chunk: Buffer) => {
      output += chunk;
      if (output.includes("ready")) resolve();
    };
    helper.stdout!.on("data", onData);
    helper.stderr!.on("data", onData);
    helper.once("exit", (code) => reject(new Error(`stopped with ${code}: ${output}`)));
  });
}

function call(method: string, path: string, body?: unknown): Promise<{ status: number; body: any }> {
  return new Promise((resolve, reject) => {
    const text = body === undefined ? undefined : typeof body === "string" ? body : JSON.stringify(body);
    const req = request({ socketPath, method, path, headers: { "content-type": "application/json" } }, (res) => {
      let answer = "";
      res.on("data", (c) => (answer += c));
      res.on("end", () => resolve({ status: res.statusCode!, body: JSON.parse(answer) }));
    });
    req.on("error", reject);
    req.end(text);
  });
}

before(async () => {
  await launch();
});
after(() => {
  helper.kill("SIGKILL");
  rmSync(dir, { recursive: true });
});

test("answers on a socket that only its owner and group can open", async () => {
  assert.deepEqual(await call("GET", "/health"), { status: 200, body: { status: "ok" } });
  assert.equal(statSync(socketPath).mode & 0o777, 0o660);
});

test("signs a person in, start to finish", async () => {
  const started = await call("POST", "/start", { connection: connection(), relay_state: "s" });
  assert.equal(started.status, 200);
  const requestId = started.body.request_id;
  const finished = await call("POST", "/finish", {
    connection: connection(),
    saml_response: answer({ requestId }),
    request_id: requestId,
  });
  assert.equal(finished.status, 200);
  assert.equal(finished.body.email, "dana@example.com");
});

test("says no with a reason", async () => {
  const got = await call("POST", "/finish", {
    connection: connection(),
    saml_response: answer({ sign: [] }),
    request_id: "_request",
  });
  assert.equal(got.status, 403);
  assert.equal(got.body.error.code, "refused");
});

test("names the field that is wrong", async () => {
  const wrong: [Record<string, unknown>, string][] = [
    [{ idp_certificates: [] }, "idp_certificates"],
    [{ idp_certificates: ["nonsense"] }, "idp_certificates"],
    [{ idp_sign_in_url: "javascript:alert(1)" }, "idp_sign_in_url"],
    [{ callback_url: "" }, "callback_url"],
    [{ idp_issuer: undefined }, "idp_issuer"],
    [{ entity_id: 7 }, "entity_id"],
    [{ private_key: "nonsense", certificate: connection().idp_certificates[0] }, "private_key"],
  ];
  for (const [change, field] of wrong) {
    const got = await call("POST", "/start", { connection: { ...connection(), ...change }, relay_state: "s" });
    assert.equal(got.status, 400, field);
    assert.equal(got.body.error.code, "invalid");
    assert.equal(got.body.error.field, field);
  }
  assert.equal((await call("POST", "/finish", { connection: connection(), saml_response: "x" })).body.error.field, "request_id");
});

test("survives bad input", async () => {
  assert.equal((await call("POST", "/start", "{")).status, 400);
  assert.equal((await call("POST", "/start", "null")).status, 400);
  assert.equal((await call("POST", "/start", "x".repeat(2_000_000))).status, 413);
  assert.equal((await call("GET", "/nothing")).status, 404);
  assert.equal((await call("GET", "/health")).status, 200);
});

test("never prints keys or answers", async () => {
  const secret = "very-secret-key";
  await call("POST", "/start", { connection: connection({ private_key: secret }), relay_state: "s" });
  const got = await call("POST", "/start", { connection: connection({ private_key: secret }), relay_state: "s" });
  assert.ok(!JSON.stringify(got.body).includes(secret));
  assert.ok(!output.includes(secret));
  assert.ok(!output.includes("dana@example.com"));
  assert.ok(!output.includes("Warning"), output);
});

test("starts again after a hard stop, and stops when asked", async () => {
  const gone = new Promise((r) => helper.once("exit", r));
  helper.kill("SIGKILL");
  await gone;
  output = "";
  await launch();
  assert.equal((await call("GET", "/health")).status, 200);
  const code = new Promise((r) => helper.once("exit", r));
  helper.kill("SIGTERM");
  assert.equal(await code, 0);
});

test("does not delete a file that is not a socket", async () => {
  writeFileSync(socketPath, "keep me");
  output = "";
  await assert.rejects(launch(), /not a socket/);
  assert.equal(statSync(socketPath).size, 7);
});
