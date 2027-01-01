import { test } from "node:test";
import { clean } from "../src/compose.ts";
import assert from "node:assert/strict";
import { convertDokploy } from "../src/dokploy.ts";

const compose = `
version: "3.8"
services:
  app:
    image: example/app:1.2
    container_name: app
    ports: ["3000", "2222:22"]
    env_file: [.env]
    environment:
      - MODE=prod
      - SHARED=from-compose
    volumes:
      - ../files/conf/app.ini:/etc/app.ini:ro
      - data:/data
    networks: [dokploy-network]
    labels: ["traefik.enable=true"]
volumes:
  data:
networks:
  dokploy-network:
    external: true
`;

const toml = `
[variables]
main_domain = "\${domain}"
db_password = "\${password:32}"
secret = "\${jwt:db_password}"

[[config.domains]]
serviceName = "app"
port = 3000
host = "\${main_domain}"

[config.env]
BASE_URL = "http://\${main_domain}"
DB_PASSWORD = "\${db_password}"
DATABASE_URL = "postgres://u:\${DB_PASSWORD}@db/x"
KEY = "\${base64:64}"
SHARED = "from-env"

[[config.mounts]]
filePath = "/conf/app.ini"
content = """url=\${main_domain}
shell=\${HOME}
"""
`;

const convert = () =>
  convertDokploy({ slug: "app", composeText: compose, tomlText: toml, meta: { name: "App", version: "1.2", description: "An app", tags: ["tools"] }, commit: "abc" });

const variable = (t: ReturnType<typeof convert>, name: string) => t.variables.find((v) => v.name === name);

test("keeps the description and records where it came from", () => {
  const t = convert();
  assert.equal(t.name, "App");
  assert.equal(t.category, "tools");
  assert.deepEqual(t.source, { collection: "dokploy", path: "blueprints/app", commit: "abc", license: "MIT" });
});

test("turns helpers into generated variables", () => {
  const t = convert();
  assert.deepEqual(variable(t, "main_domain"), { name: "main_domain", make: "domain" });
  assert.deepEqual(variable(t, "db_password"), { name: "db_password", make: "password", length: 32 });
  assert.deepEqual(variable(t, "secret"), { name: "secret", make: "jwt", secret: "db_password" });
  const key = variable(t, "KEY")!;
  const inner = variable(t, /^\$\{(PODNEST_\d+)\}$/.exec(key.value!)![1])!;
  assert.deepEqual([inner.make, inner.length], ["base64", 64]);
});

test("uses the server's scheme for links to a generated domain", () => {
  assert.equal(variable(convert(), "BASE_URL")!.value, "${PODNEST_SCHEME}://${main_domain}");
});

test("maps domains to web routes", () => {
  assert.deepEqual(convert().web, [{ service: "app", port: 3000, domain: "main_domain", path: "/" }]);
});

test("keeps that a service does not get the path of its route", () => {
  const api = `
[[config.domains]]
serviceName = "app"
port = 3001
host = "\${main_domain}"
path = "/api"
stripPath = true
`;
  const { web } = convertDokploy({ slug: "app", composeText: compose, tomlText: toml + api, meta: { name: "App", version: "1" }, commit: "abc" });
  assert.deepEqual(web[1], { service: "app", port: 3001, domain: "main_domain", path: "/api", strip: true });
});

test("cleans the compose file", () => {
  const { compose } = convert();
  const app = compose.services.app;
  assert.equal(compose.version, undefined);
  assert.equal(compose.networks, undefined);
  assert.equal(app.container_name, undefined);
  assert.equal(app.labels, undefined);
  assert.equal(app.networks, undefined);
  assert.equal(app.env_file, undefined);
  assert.equal(app.restart, "unless-stopped");
  assert.deepEqual(app.ports, ["2222:22"]);
  assert.deepEqual(app.volumes, ["./files/conf/app.ini:/etc/app.ini:ro", "data:/data"]);
});

test("moves env_file values into the service, its own values winning", () => {
  const env = convert().compose.services.app.environment;
  assert.equal(env.SHARED, "from-compose");
  assert.equal(env.MODE, "prod");
  assert.equal(env.BASE_URL, "${BASE_URL}");
  assert.equal(env.DATABASE_URL, "${DATABASE_URL}");
});

test("carries mounted files", () => {
  assert.deepEqual(convert().files, [{ path: "conf/app.ini", content: "url=${main_domain}\nshell=${HOME}\n" }]);
});

test("reads env given as a list, and mounts given as an empty list", () => {
  const t = convertDokploy({
    slug: "a", commit: "c", meta: {},
    composeText: "services:\n  a:\n    image: x:1\n",
    tomlText: `[variables]\np="\${password}"\n[config]\nmounts=[]\nenv=["A=\${p}", "B=1=2", "# note"]`,
  });
  assert.deepEqual(t.variables.map((v) => v.name), ["p", "A", "B"]);
  assert.equal(t.variables[2].value, "1=2");
});

test("flags what gives a template power over the server", () => {
  const t = convertDokploy({
    slug: "a", commit: "c", meta: {}, tomlText: "",
    composeText: "services:\n  a:\n    image: x:1\n    privileged: true\n    network_mode: host\n    volumes: ['/var/run/docker.sock:/var/run/docker.sock', '/etc:/host']\n",
  });
  assert.deepEqual(t.needs, ["docker_socket", "host_network", "host_path", "privileged"]);
});

test("refuses a template that has to build its image", () => {
  assert.throws(() => convertDokploy({ slug: "a", commit: "c", meta: {}, tomlText: "", composeText: "services:\n  a:\n    build: .\n" }), /build/);
});

test("refuses a mounted file that leaves its folder", () => {
  assert.throws(() => convertDokploy({
    slug: "a", commit: "c", meta: {}, composeText: "services:\n  a:\n    image: x:1\n",
    tomlText: `[[config.mounts]]\nfilePath="../../etc/passwd"\ncontent="x"`,
  }), /path/);
});

const small = (tomlText: string, composeText = "services:\n  a:\n    image: x:1\n") =>
  convertDokploy({ slug: "a", commit: "c", meta: {}, composeText, tomlText });

test("asks for what compose reads and the template does not set", () => {
  const t = small("", "services:\n  a:\n    image: x:1\n    environment: ['T=${TOKEN:?Set a token}', 'U=${USER_NAME:-me}']\n");
  assert.deepEqual(t.variables, [{ name: "TOKEN", make: "input", required: true }, { name: "USER_NAME", make: "input" }]);
});

test("replaces a value that falls back on itself with its fallback", () => {
  const t = small('[variables]\np="${PORT:-5000}"\n[config.env]\nPORT="${p}"');
  assert.deepEqual(t.variables, [{ name: "p", value: "5000" }, { name: "PORT", value: "${p}" }]);
});

test("makes a random secret for a token that would sign itself", () => {
  const t = small('[variables]\njwt_secret="${jwt:jwt_secret}"');
  assert.deepEqual(t.variables, [{ name: "jwt_secret", make: "password", length: 64 }]);
});

test("marks an empty value as required when compose insists on it", () => {
  const t = small('[config.env]\nTOKEN=""', "services:\n  a:\n    image: x:1\n    environment: ['T=${TOKEN:?Set a token}']\n");
  assert.deepEqual(t.variables, [{ name: "TOKEN", make: "input", required: true }]);
});

test("does not count the clock or the random source as access to the server's files", () => {
  const t = small("", "services:\n  a:\n    image: x:1\n    volumes: ['/dev/urandom:/dev/random:ro', '/etc/localtime:/etc/localtime:ro']\n");
  assert.deepEqual(t.needs, []);
});

test("replaces an image that was removed from Docker Hub", () => {
  for (const image of ["minio/minio", "docker.io/minio/minio:latest@sha256:ab", "minio/minio:RELEASE.2025-04-22T22-12-26Z"]) {
    const t = small("", `services:\n  a:\n    image: ${image}\n`);
    assert.equal(t.compose.services.a.image, "pgsty/minio:RELEASE.2026-06-18T00-00-00Z");
  }
  assert.equal(small("", "services:\n  a:\n    image: quay.io/minio/minio:x\n").compose.services.a.image, "quay.io/minio/minio:x");
});

test("a step that others wait for runs only once", () => {
  const doc = {
    services: {
      init: { image: "busybox:1" },
      asked: { image: "busybox:1", restart: "unless-stopped" },
      retried: { image: "busybox:1", restart: "on-failure" },
      app: {
        image: "app:1",
        depends_on: {
          init: { condition: "service_completed_successfully" },
          asked: { condition: "service_completed_successfully" },
          retried: { condition: "service_completed_successfully" },
        },
      },
    },
  };
  clean(doc, []);
  const restarts = Object.values<any>(doc.services).map((service) => service.restart);
  assert.deepEqual(restarts, [undefined, undefined, "on-failure", "unless-stopped"]);
});

test("PostgreSQL 18 and newer keeps its data one folder higher", () => {
  const db = (image: string, volume: any = "data:/var/lib/postgresql/data") => {
    const doc = { services: { db: { image, volumes: [volume] } } };
    clean(doc, []);
    return doc.services.db.volumes[0];
  };
  assert.equal(db("postgres:18.7"), "data:/var/lib/postgresql");
  assert.equal(db("docker.io/library/postgres:18-alpine"), "data:/var/lib/postgresql");
  assert.equal(db("postgres:17-alpine"), "data:/var/lib/postgresql/data");
  assert.equal(db("example/postgres:18"), "data:/var/lib/postgresql/data");
  assert.equal(db("postgres:18", { type: "volume", source: "data", target: "/var/lib/postgresql/data" }).target, "/var/lib/postgresql");
});
