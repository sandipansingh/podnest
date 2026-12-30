// Signs a person in against a real Keycloak, with the helper running from its own image without network.
// Needs Docker. Run it with `npm run test:provider`.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import { CALLBACK_URL, ENTITY_ID, makeKey } from "../stand-in.ts";

const KEYCLOAK = "keycloak/keycloak:26.4";
const run = `podnest-saml-test-${process.pid}`;
const docker = (...args: string[]) => execFileSync("docker", args, { encoding: "utf8", stdio: "pipe" }).trim();
const dir = mkdtempSync(join(tmpdir(), "podnest-saml-"));
const socketPath = join(dir, "saml.sock");
let keycloak = "";
let token = "";

function helper(path: string, body?: unknown): Promise<any> {
  return new Promise((resolve, reject) => {
    const req = request({ socketPath, path, method: body ? "POST" : "GET" }, (res) => {
      let text = "";
      res.on("data", (c) => (text += c));
      res.on("end", () => resolve(JSON.parse(text)));
    });
    req.on("error", reject);
    req.end(body && JSON.stringify(body));
  });
}

async function until<T>(what: () => Promise<T>, seconds: number): Promise<T> {
  const end = Date.now() + seconds * 1000;
  for (;;) {
    try {
      return await what();
    } catch (error) {
      if (Date.now() > end) throw error;
      await sleep(500);
    }
  }
}

async function admin(path: string, body: unknown, type = "application/json"): Promise<Response> {
  const res = await fetch(`${keycloak}/admin/realms${path}`, {
    method: "POST",
    headers: { authorization: `Bearer ${token}`, "content-type": type },
    body: typeof body === "string" ? body : JSON.stringify(body),
  });
  assert.ok(res.ok, `${path}: ${res.status} ${await res.clone().text()}`);
  return res;
}

before(async () => {
  const image = `${run}-image`;
  docker(
    ...["run", "-d", "--name", `${run}-keycloak`, "-p", "127.0.0.1::8080"],
    ...["-e", "KC_BOOTSTRAP_ADMIN_USERNAME=admin", "-e", "KC_BOOTSTRAP_ADMIN_PASSWORD=admin", KEYCLOAK, "start-dev"],
  );
  // Such as "--network host" on a machine where containers cannot download by themselves.
  const extra = process.env.PODNEST_TEST_BUILD_ARGS?.split(" ") ?? [];
  docker("build", "-q", ...extra, "-t", image, join(import.meta.dirname, "../.."));
  const user = `${process.getuid!()}:${process.getgid!()}`;
  docker(
    ...["run", "-d", "--name", `${run}-helper`, "--network", "none", "--read-only", "--cap-drop", "ALL"],
    ...["--user", user, "-v", `${dir}:/run/podnest`, image],
  );
  keycloak = `http://${docker("port", `${run}-keycloak`, "8080").split("\n")[0]}`;
  await until(() => helper("/health"), 20);
  token = await until(async () => {
    const res = await fetch(`${keycloak}/realms/master/protocol/openid-connect/token`, {
      method: "POST",
      body: new URLSearchParams({ grant_type: "password", client_id: "admin-cli", username: "admin", password: "admin" }),
    });
    assert.ok(res.ok, `${res.status}`);
    return ((await res.json()) as { access_token: string }).access_token;
  }, 180);
});

after(() => {
  for (const name of ["helper", "keycloak"]) {
    try {
      docker("rm", "-f", "-v", `${run}-${name}`);
    } catch {}
  }
  try {
    docker("rmi", `${run}-image`);
  } catch {}
  rmSync(dir, { recursive: true, force: true });
});

const unescape = (html: string) =>
  html.replace(/&#x([0-9a-f]+);/gi, (_, c) => String.fromCharCode(parseInt(c, 16))).replace(/&quot;/g, '"').replace(/&amp;/g, "&");
const field = (html: string, name: string) =>
  unescape(html.match(new RegExp(`name="${name}"\\s+value="([^"]*)"`, "i"))?.[1] ?? "");

/** Does what a browser does: opens the page, sends the form, and returns the page after it. */
async function signInAtKeycloak(url: string, password: string): Promise<string> {
  const page = await fetch(url, { redirect: "manual" });
  const html = await page.text();
  assert.equal(page.status, 200, html);
  const form = html.match(/<form[^>]*action="([^"]*)"/)?.[1];
  assert.ok(form, html);
  const cookie = page.headers.getSetCookie().map((c) => c.split(";")[0]).join("; ");
  const next = await fetch(unescape(form), {
    method: "POST",
    headers: { cookie },
    body: new URLSearchParams({ username: "dana", password }),
    redirect: "manual",
  });
  return next.text();
}

for (const [name, realm, key, attributes] of [
  // Keycloak wants signed requests unless told otherwise, even when our metadata says we do not sign.
  ["without signed requests, and only the assertion signed", "plain", null, { "saml.client.signature": "false", "saml.assertion.signature": "true", "saml.server.signature": "false" }],
  ["with signed requests, and only the response signed", "signed", makeKey(), { "saml.assertion.signature": "false", "saml.server.signature": "true" }],
] as const) {
  test(`a person signs in ${name}`, { timeout: 240_000 }, async () => {
    const service = {
      entity_id: ENTITY_ID,
      callback_url: CALLBACK_URL,
      ...(key ? { private_key: key.privateKey, certificate: key.certificate } : {}),
    };
    // Keycloak learns about us from our metadata.
    await admin("", { realm, enabled: true });
    await admin(`/${realm}/users`, {
      username: "dana",
      email: "dana@example.com",
      firstName: "Dana",
      lastName: "Li",
      enabled: true,
      emailVerified: true,
      credentials: [{ type: "password", value: "right", temporary: false }],
    });
    const { xml } = await helper("/service-metadata", { connection: service });
    const client: any = await (await admin(`/${realm}/client-description-converter`, xml, "text/plain")).json();
    assert.equal(client.clientId, ENTITY_ID);
    assert.equal(client.attributes["saml.client.signature"] ?? "false", String(Boolean(key)));
    const mapper = (attribute: string) => ({
      name: attribute,
      protocol: "saml",
      protocolMapper: "saml-user-property-mapper",
      config: { "user.attribute": attribute, "attribute.name": attribute, "attribute.nameformat": "Basic" },
    });
    await admin(`/${realm}/clients`, {
      ...client,
      attributes: { ...client.attributes, ...attributes, saml_name_id_format: "persistent", "saml_force_name_id_format": "true" },
      protocolMappers: [mapper("email"), mapper("firstName"), mapper("lastName")],
    });

    // We learn about Keycloak from its metadata.
    const descriptor = await (await fetch(`${keycloak}/realms/${realm}/protocol/saml/descriptor`)).text();
    const { wants_signed_requests: _, ...provider } = await helper("/provider-metadata", { xml: descriptor });
    const connection = { ...service, ...provider };

    const { url, request_id } = await helper("/start", { connection, relay_state: "state-1" });
    assert.equal(field(await signInAtKeycloak(url, "wrong"), "SAMLResponse"), "");

    const html = await signInAtKeycloak(url, "right");
    const saml_response = field(html, "SAMLResponse");
    assert.ok(saml_response, html);
    assert.equal(field(html, "RelayState"), "state-1");
    assert.match(html, new RegExp(`action="${CALLBACK_URL}"`, "i"));

    const finish = (changes: object) => helper("/finish", { connection, saml_response, request_id, ...changes });
    // Someone else's browser holds another request.
    const other = await helper("/start", { connection, relay_state: "s" });
    assert.equal((await finish({ request_id: other.request_id })).error?.code, "refused");
    const wrongKey = { ...connection, idp_certificates: [makeKey().certificate] };
    assert.equal((await finish({ connection: wrongKey })).error?.code, "refused");

    const person = await finish({});
    assert.equal(person.error, undefined, JSON.stringify(person));
    assert.equal((await finish({})).error?.code, "refused", "the same answer twice");
    assert.equal(person.email, "dana@example.com");
    assert.equal(person.name, "Dana Li");
    assert.match(person.name_id, /^G-/);
  });
}
