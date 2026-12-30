/** Runs the example against a real `podnest-server web` with an empty database. */
import assert from "node:assert/strict";
import { execFile, execFileSync, spawn } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

const repo = fileURLToPath(new URL("../..", import.meta.url));

/** The server given in `PODNEST_SERVER`, or the one built from this repository. */
function server(): string {
  if (process.env.PODNEST_SERVER) return process.env.PODNEST_SERVER;
  const options = { cwd: repo, encoding: "utf8" as const };
  execFileSync("cargo", ["build", "-q", "-p", "podnest-server"], { ...options, stdio: "inherit" });
  const metadata = execFileSync("cargo", ["metadata", "--format-version=1", "--no-deps"], options);
  return join(JSON.parse(metadata).target_directory, "debug", "podnest-server");
}

test("the example runs against the real server", { timeout: 15 * 60_000 }, async (t) => {
  const program = server();
  const data = await mkdtemp(join(tmpdir(), "podnest-sdk-"));
  t.after(() => rm(data, { recursive: true, force: true }));
  // The installer writes this file, and the setup link carries the code.
  await writeFile(join(data, "setup-token"), "sdk-test-token");

  const env: NodeJS.ProcessEnv = { ...process.env, PODNEST_DATA_DIR: data, PODNEST_WEB_ADDR: "127.0.0.1:0" };
  delete env.PODNEST_DATABASE_URL;
  const web = spawn(program, ["web"], { env, stdio: ["ignore", "ignore", "pipe"] });
  t.after(() => web.kill());
  const address = await new Promise<string>((resolve, reject) => {
    let log = "";
    createInterface({ input: web.stderr }).on("line", (line) => {
      log += `${line}\n`;
      const found = /listens on (\S+)/.exec(line);
      if (found?.[1]) resolve(found[1]);
    });
    web.on("error", reject);
    web.on("exit", () => reject(new Error(`the server stopped:\n${log}`)));
  });

  const example = () =>
    promisify(execFile)(process.execPath, ["examples/projects.ts"], {
      cwd: join(repo, "sdk"),
      env: {
        ...process.env,
        PODNEST_URL: `http://${address}`,
        PODNEST_EMAIL: "sdk@example.com",
        PODNEST_PASSWORD: "a long test password",
        PODNEST_SETUP_TOKEN: "sdk-test-token",
      },
    });

  const first = await example();
  assert.match(first.stdout, /Created the project "Made with the SDK"/);
  assert.match(first.stdout, /Moved it to the bin/);
  // The second run finds Podnest set up, and signs in.
  const second = await example();
  assert.match(second.stdout, /Moved it to the bin/);
});
