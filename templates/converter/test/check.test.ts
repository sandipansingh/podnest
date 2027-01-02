import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { check, pullFailure, withLimits } from "../src/check.ts";
import type { Template } from "../src/types.ts";

const docker = (() => { try { execFileSync("docker", ["info"], { stdio: "ignore" }); return true; } catch { return false; } })();

const nginx = (command?: string[]): Template => ({
  slug: "pn-check-test", name: "t", version: "1", tags: [], needs: [], files: [{ path: "html/index.html", content: "${SECRET}" }],
  source: { collection: "dokploy", path: "p", commit: "c", license: "MIT" },
  variables: [{ name: "host", make: "domain" }, { name: "SECRET", make: "password", length: 12 }],
  web: [{ service: "web", port: 80, domain: "host", path: "/" }],
  compose: { services: { web: { image: "nginx:alpine", volumes: ["./files/html:/usr/share/nginx/html:ro"], ...(command ? { command, restart: "no" } : {}) } } },
});

test("passes a template that starts and answers", { skip: !docker }, async () => {
  const result = await check(nginx(), { timeoutSeconds: 60, settleSeconds: 2 });
  assert.equal(result.ok, true, result.reason);
});

test("measures what each service used", { skip: !docker }, async () => {
  const { memory_mb } = await check(nginx(), { timeoutSeconds: 60, settleSeconds: 2 });
  assert.deepEqual(Object.keys(memory_mb!), ["web"]);
  assert.ok(memory_mb!.web > 0 && memory_mb!.web < 1024, `${memory_mb!.web} MB`);
});

test("says which service ran out of memory", { skip: !docker }, async () => {
  const greedy = nginx(["sh", "-c", "tail /dev/zero"]);
  const result = await check(greedy, { timeoutSeconds: 10, settleSeconds: 1, memoryMb: 32 });
  assert.equal(result.ok, false);
  assert.deepEqual(result.out_of_memory, ["web"]);
});

test("limits only the services that have no limit of their own", () => {
  const limits = withLimits({
    plain: {}, own: { mem_limit: "2g" }, deploy: { deploy: { resources: { limits: { memory: "2g" } } } },
    cpus: { deploy: { resources: { limits: { cpus: "0.8" } } } },
  }, 1024);
  assert.deepEqual(limits, { plain: { mem_limit: "1024m" }, cpus: { deploy: { resources: { limits: { memory: "1024m" } } } } });
});

test("fails a template whose container stops, and says why", { skip: !docker }, async () => {
  const result = await check(nginx(["sh", "-c", "echo broken-config; exit 3"]), { timeoutSeconds: 60, settleSeconds: 2 });
  assert.equal(result.ok, false);
  assert.match(result.reason!, /web/);
  assert.match(result.log!, /broken-config/);
});

test("does not run a template that wants power over the server", async () => {
  const result = await check({ ...nginx(), needs: ["docker_socket"] }, { timeoutSeconds: 5, settleSeconds: 0 });
  assert.equal(result.ok, false);
  assert.match(result.reason!, /not tested.*docker_socket/);
});

test("says a download the network refused is untested, and keeps signed links out", () => {
  const refused = 'Error: failed to copy: Get "https://host.example/blob?sig=abc": Forbidden (agent proxy: no rule)';
  assert.equal(pullFailure(refused), "not tested: this machine's network blocks host.example");
  assert.equal(pullFailure("a\nmanifest for x:9 not found"), "an image could not be pulled: manifest for x:9 not found");
  assert.match(pullFailure("write /var/lib/docker/x: no space left on device"), /^not tested: .*disk/);
  assert.match(pullFailure("toomanyrequests: You have reached your unauthenticated pull rate limit"), /^not tested: .*registry/);
});
