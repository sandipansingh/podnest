import { test } from "node:test";
import assert from "node:assert/strict";
import { convertCoolify } from "../src/coolify.ts";

const text = `# documentation: https://x.dev/docs
# slogan: "Does things."
# category: analytics
# tags: a, b
# port: 8000

services:
  web:
    image: x/web:2.0
    environment:
      - SERVICE_URL_WEB_8000
      - BASE_URL=\${SERVICE_URL_WEB}
      - HOST=$SERVICE_FQDN_WEB
      - DB=postgres://\${SERVICE_USER_DB}:\${SERVICE_PASSWORD_64_DB}@db
      - K=\${SERVICE_REALBASE64_32_K}
      - ANON=\${SERVICE_SUPABASEANON_KEY}
      - MAIL=\${MAIL_HOST}
      - TZ=\${TZ:-UTC}
      - NEEDED=\${NEEDED:?}
      - PREFILLED=\${PREFILLED:?3000}
      - SCRIPT=$\${NOT_OURS}
      - OPTIONAL
    volumes:
      - type: bind
        source: ./conf/a.xml
        target: /etc/a.xml
        read_only: true
        content: '<a>\${SERVICE_PASSWORD_64_DB} \${KEEP}</a>'
      - ./data:/data
  db:
    image: postgres:16
  migrate:
    image: x/web:2.0
    exclude_from_hc: true
`;

const convert = () => convertCoolify({ slug: "thing", text, commit: "def" });
const variable = (name: string) => convert().variables.find((v) => v.name === name);

test("reads the header", () => {
  const t = convert();
  assert.equal(t.description, "Does things.");
  assert.equal(t.category, "analytics");
  assert.deepEqual(t.tags, ["a", "b"]);
  assert.equal(t.docs, "https://x.dev/docs");
  assert.equal(t.version, "2.0");
  assert.deepEqual(t.source, { collection: "coolify", path: "templates/compose/thing.yaml", commit: "def", license: "Apache-2.0" });
});

test("a version that can be changed is its default", () => {
  for (const [tag, version] of [["${TAG:-v1.4}", "v1.4"], ["${TAG-1.46.0}", "1.46.0"], ["3.1", "3.1"]]) {
    const changed = text.replace("image: x/web:2.0\n    env", `image: x/web:${tag}\n    env`);
    assert.equal(convertCoolify({ slug: "thing", text: changed, commit: "def" }).version, version);
  }
});

test("turns magic variables into generated values", () => {
  assert.deepEqual(variable("SERVICE_FQDN_WEB"), { name: "SERVICE_FQDN_WEB", make: "domain" });
  assert.equal(variable("SERVICE_URL_WEB")!.value, "${PODNEST_SCHEME}://${SERVICE_FQDN_WEB}");
  assert.equal(variable("SERVICE_URL_WEB_8000")!.value, "${PODNEST_SCHEME}://${SERVICE_FQDN_WEB}");
  assert.deepEqual(variable("SERVICE_USER_DB"), { name: "SERVICE_USER_DB", make: "string", length: 16 });
  assert.deepEqual(variable("SERVICE_PASSWORD_64_DB"), { name: "SERVICE_PASSWORD_64_DB", make: "password", length: 64 });
  assert.deepEqual(variable("SERVICE_REALBASE64_32_K"), { name: "SERVICE_REALBASE64_32_K", make: "base64", length: 32 });
  assert.deepEqual(variable("SERVICE_SUPABASEANON_KEY"), { name: "SERVICE_SUPABASEANON_KEY", make: "jwt", secret: "SERVICE_PASSWORD_JWT", role: "anon" });
  assert.equal(variable("SERVICE_PASSWORD_JWT")!.make, "password");
});

test("lists what a person may or must fill in", () => {
  assert.deepEqual(variable("MAIL_HOST"), { name: "MAIL_HOST", make: "input" });
  assert.deepEqual(variable("TZ"), { name: "TZ", make: "input", value: "UTC" });
  assert.deepEqual(variable("NEEDED"), { name: "NEEDED", make: "input", required: true });
  assert.deepEqual(variable("PREFILLED"), { name: "PREFILLED", make: "input", required: true, value: "3000" });
  assert.deepEqual(variable("OPTIONAL"), { name: "OPTIONAL", make: "input" });
  assert.equal(variable("NOT_OURS"), undefined);
});

test("routes the port named in the declaration", () => {
  assert.deepEqual(convert().web, [{ service: "web", port: 8000, domain: "SERVICE_FQDN_WEB", path: "/" }]);
});

test("routes a declaration without a port to the header port, and keeps its path", () => {
  const t = convertCoolify({ slug: "p", commit: "c", text: "# port: 80\nservices:\n  api:\n    image: x\n    environment:\n      - SERVICE_URL_API=/v1\n" });
  assert.deepEqual(t.web, [{ service: "api", port: 80, domain: "SERVICE_FQDN_API", path: "/v1" }]);
});

test("completes declarations and writes mounted files", () => {
  const t = convert();
  const web = t.compose.services.web;
  assert.equal(web.environment.SERVICE_URL_WEB_8000, "${SERVICE_URL_WEB_8000}");
  assert.equal(web.environment.OPTIONAL, "${OPTIONAL}");
  assert.equal(web.environment.SCRIPT, "$${NOT_OURS}");
  assert.deepEqual(web.volumes, ["./files/conf/a.xml:/etc/a.xml:ro", "./files/data:/data"]);
  assert.deepEqual(t.files, [{ path: "conf/a.xml", content: "<a>${SERVICE_PASSWORD_64_DB} ${KEEP}</a>" }]);
});

test("does not restart a one-time step", () => {
  const { services } = convert().compose;
  assert.equal(services.migrate.restart, undefined);
  assert.equal(services.migrate.exclude_from_hc, undefined);
  assert.equal(services.db.restart, "unless-stopped");
});

test("skips a template its own project hides", () => {
  assert.throws(() => convertCoolify({ slug: "p", commit: "c", text: "# ignore: true\nservices:\n  a:\n    image: x\n" }), /hidden/);
});

test("declares the named volumes Coolify creates by itself", () => {
  const t = convertCoolify({ slug: "p", commit: "c", text: "services:\n  a:\n    image: x\n    volumes: [a-data:/data, './b:/b', {type: volume, source: c-data, target: /c}]\n" });
  assert.deepEqual(t.compose.volumes, { "a-data": null, "c-data": null });
});

test("reads a declaration written with an empty value", () => {
  const t = convertCoolify({ slug: "p", commit: "c", text: "services:\n  a:\n    image: x\n    environment:\n      SERVICE_URL_A_7880: ''\n" });
  assert.equal(t.compose.services.a.environment.SERVICE_URL_A_7880, "${SERVICE_URL_A_7880}");
  assert.ok(t.variables.some((v) => v.name === "SERVICE_FQDN_A" && v.make === "domain"));
});

test("gives a default written in one place to every place, as Coolify does", () => {
  const t = convertCoolify({ slug: "p", commit: "c", text: "services:\n  a:\n    image: x\n    environment: ['D=${DB}']\n  b:\n    image: y\n    environment: ['D=${DB-ghost}', 'E=${DB:-other}']\n" });
  assert.deepEqual(t.variables.find((v) => v.name === "DB"), { name: "DB", make: "input", value: "ghost" });
});
