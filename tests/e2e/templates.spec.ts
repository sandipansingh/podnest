import type { Page } from "@playwright/test";
import { expect, openSettings, type Podnest, setUp, test } from "./podnest.ts";

// Only `web` runs here, and the list, the installation and the deploys are the part of `engine`.
// So these tests play that part. `crates/engine/tests/template_updates.rs` has the real one.

const blog = {
  slug: "blog",
  name: "Blog",
  description: "Write and publish.",
  category: "cms",
  tags: ["writing"],
  version: "2.0",
  needs: ["ports"],
};
const photos = {
  ...blog,
  slug: "photos",
  name: "Photos",
  category: "media",
  tags: [],
  needs: [],
};

const details = {
  ...blog,
  docs: "javascript:alert(1)",
  source: "https://example.com/blog",
  license: "MIT",
  checked_at: 1_798_000_000_000,
  compose: "services: {}",
  uses_address: true,
  variables: [
    { name: "SMTP_HOST", default: null, required: true, secret: false },
    { name: "SMTP_PASSWORD", default: null, required: false, secret: true },
    { name: "THEME", default: "dark", required: false, secret: false },
  ],
};

const failed = {
  id: "dep_2",
  number: 2,
  state: "failed",
  live: false,
  reason: "It crashed.",
};
const ready = {
  id: "dep_1",
  number: 1,
  state: "ready",
  live: true,
  reason: null,
};

async function start(page: Page, podnest: Podnest) {
  await setUp(page, podnest);
  await page.getByRole("button", { name: "New project" }).click();
  await page.getByLabel("Name", { exact: true }).fill("My Shop");
  await page.getByRole("button", { name: "Create project" }).click();
  await expect(
    page.getByRole("heading", { name: "My Shop", level: 1 }),
  ).toBeVisible();
  await page.route(/\/api\/v1\/templates\?/, (route) =>
    route.fulfill({ json: { items: [photos, blog], next: null } }),
  );
  await page.route(/\/api\/v1\/templates\/blog$/, (route) =>
    route.fulfill({ json: details }),
  );
  return /projects\/([^/]+)/.exec(page.url())![1]!;
}

/** A service that is installed. Change what comes back to play an update. */
async function installed(page: Page, project_id: string) {
  const service: Record<string, unknown> = {
    id: "svc_1",
    environment_id: "env_1",
    project_id,
    server_id: "srv_1",
    kind: "template",
    name: "Our blog",
    slug: "our-blog",
    settings: { template: "blog" },
    source: null,
    live_deploy_id: "dep_1",
    version: "1.0",
    url: "https://our-blog.example.com",
    created_at: Date.now(),
  };
  const deploys: object[] = [ready];
  const calls: string[] = [];
  await page.route(/\/api\/v1\/services\/svc_1$/, (route) => {
    const method = route.request().method();
    if (method === "GET") return route.fulfill({ json: service });
    calls.push(method);
    return route.fulfill({ json: { id: "svc_1", audit_event_id: "evt_1" } });
  });
  await page.route(/\/api\/v1\/deploys\?/, (route) => {
    const items = deploys.map((one) => ({
      service_id: "svc_1",
      trigger: "manual",
      created_at: Date.now(),
      ...one,
    }));
    return route.fulfill({ json: { items, next: null } });
  });
  return { service, deploys, calls };
}

const state = (page: Page) =>
  page.getByRole("status", { name: "State of the service" });

test("a service is found, and says what it needs", async ({
  page,
  podnest,
}) => {
  await start(page, podnest);
  await page.getByRole("link", { name: "One-click services" }).click();
  await expect(page.getByText("2 services")).toBeVisible();
  await page.getByRole("searchbox", { name: "Find a service" }).fill("writing");
  await expect(page.getByText("1 service", { exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: /Photos/ })).toHaveCount(0);
  await page.getByRole("button", { name: "Media" }).click();
  await expect(page.getByText("Nothing fits this search.")).toBeVisible();
  await page.getByRole("button", { name: "All", exact: true }).click();

  await page.getByRole("link", { name: /Blog/ }).click();
  await expect(
    page.getByRole("heading", { name: "Blog", level: 1 }),
  ).toBeVisible();
  await expect(page.getByText(/Opens ports on the server/)).toBeVisible();
  await expect(
    page.getByRole("link", { name: "Template (MIT)" }),
  ).toBeVisible();
  // An address that is not a web page is no link.
  await expect(page.getByRole("link", { name: "Its own guide" })).toHaveCount(
    0,
  );
});

test("an installation shows its passwords once", async ({ page, podnest }) => {
  const project = await start(page, podnest);
  await installed(page, project);
  const sent: unknown[] = [];
  let answer: { status?: number; json: object } = {
    status: 400,
    json: {
      error: { code: "invalid", message: "This name is taken.", field: "name" },
    },
  };
  await page.route(/\/api\/v1\/templates\/blog\/install$/, (route) => {
    sent.push(route.request().postDataJSON());
    return route.fulfill(answer);
  });
  await page.goto(`${podnest.url}/templates/blog`);
  await expect(page.getByLabel("SMTP_PASSWORD")).toHaveAttribute(
    "type",
    "password",
  );
  await page.getByLabel("Name", { exact: true }).fill("Our blog");
  await page.getByLabel("SMTP_HOST").fill("mail.example.com");
  await page.getByRole("button", { name: "Install" }).click();
  await expect(page.getByText("This name is taken.")).toBeVisible();

  answer = {
    json: {
      id: "svc_1",
      made: { ADMIN_PASSWORD: "made-1" },
      audit_event_id: "evt_1",
    },
  };
  await page.getByRole("button", { name: "Install" }).dblclick();
  await expect(page.getByText("made-1")).toBeVisible();
  expect(sent).toHaveLength(2);
  expect(sent[1]).toMatchObject({
    name: "Our blog",
    // Not the default of THEME, nor what was left empty.
    variables: { SMTP_HOST: "mail.example.com" },
  });
  expect(Object.keys((sent[1] as { variables: object }).variables)).toEqual([
    "SMTP_HOST",
  ]);

  await page.context().grantPermissions(["clipboard-read", "clipboard-write"]);
  await page.getByRole("button", { name: "Copy all of them" }).click();
  await expect(
    page.getByRole("status").filter({ hasText: /^Copied$/ }),
  ).toBeAttached();
  expect(await page.evaluate(() => navigator.clipboard.readText())).toContain(
    "=made-1",
  );
  await page.getByRole("button", { name: "I saved them" }).click();
  await expect(page.getByRole("heading", { name: "Our blog" })).toBeVisible();
  await expect(page.getByText("made-1")).toHaveCount(0);
});

test("an install says how much memory it needs, and warns if the server has less", async ({
  page,
  podnest,
}) => {
  await start(page, podnest);
  let uses_mb: number | null = 1552;
  let too_little = true;
  const asked: string[] = [];
  await page.route(/\/api\/v1\/templates\/blog$/, (route) =>
    route.fulfill({ json: { ...details, uses_mb } }),
  );
  await page.route(/\/api\/v1\/templates\/blog\/memory/, (route) => {
    asked.push(new URL(route.request().url()).search);
    return route.fulfill({ json: { uses_mb, too_little } });
  });
  const warning = page.getByText(/this server has less than that free/);
  await page.goto(`${podnest.url}/templates/blog`);
  await expect(page.getByText("About 1.5 GB at the start")).toBeVisible();
  await expect(warning).toBeVisible();
  expect(asked[0]).toMatch(/^\?server_id=./);
  // It is only a warning.
  await expect(page.getByRole("button", { name: "Install" })).toBeEnabled();

  too_little = false;
  await page.reload();
  await expect(page.getByText("About 1.5 GB at the start")).toBeVisible();
  await expect.poll(() => asked.length).toBeGreaterThan(1);
  await expect(warning).toHaveCount(0);

  const before = asked.length;
  uses_mb = null;
  await page.reload();
  await expect(page.getByRole("button", { name: "Install" })).toBeVisible();
  await expect(page.getByText("at the start")).toHaveCount(0);
  expect(asked).toHaveLength(before);
});

test("an install has daily backups, unless there is no place or nobody wants them", async ({
  page,
  podnest,
}) => {
  await start(page, podnest);
  await page.route(/\/api\/v1\/templates\/blog$/, (route) =>
    route.fulfill({
      json: { ...details, needs: [], variables: [], keeps_data: true },
    }),
  );
  const sent: { backups?: object }[] = [];
  await page.route(/\/api\/v1\/templates\/blog\/install$/, (route) => {
    sent.push(route.request().postDataJSON());
    const message = "This place for backups was not found.";
    const error = { code: "invalid", message, field: "store_id" };
    return route.fulfill({ status: 400, json: { error } });
  });
  const install = page.getByRole("button", { name: "Install" });
  await page.goto(`${podnest.url}/templates/blog`);
  await expect(page.getByText(/no place to keep them yet/)).toBeVisible();
  await install.click();
  await expect.poll(() => sent).toHaveLength(1);
  expect(sent[0]).not.toHaveProperty("backups");

  // A place is added, and is found without another choice.
  await page.getByRole("link", { name: "Add a place for backups" }).click();
  await expect(page).toHaveURL(/\/backups\/stores$/);
  const team_id = await page.evaluate(async () => {
    const me = await (await fetch("/api/v1/me")).json();
    const settings = { url: "https://nas.example.com/b" };
    const body = {
      team_id: me.teams[0].id,
      kind: "webdav",
      name: "NAS",
      settings,
    };
    const headers = { "content-type": "application/json" };
    await fetch("/api/v1/backup-stores", {
      method: "POST",
      headers,
      body: JSON.stringify(body),
    });
    return body.team_id;
  });
  expect(team_id).toBeTruthy();
  await page.goto(`${podnest.url}/templates/blog`);
  const daily = page.getByRole("checkbox", { name: "Back it up every day" });
  await expect(daily).toBeChecked();
  await expect(
    page.getByText(/offline while its files are copied/),
  ).toBeVisible();
  await page.getByLabel("Time of the backup").fill("04:30");
  await install.click();
  await expect(
    page.getByText("This place for backups was not found."),
  ).toBeVisible();
  expect(sent[1]?.backups).toMatchObject({
    store_id: expect.stringMatching(/^bst_/),
    schedule: "30 4 * * *",
    time_zone: expect.stringMatching(/./),
    keep_count: 7,
  });

  await daily.uncheck();
  await expect(page.getByText(/nobody can bring it back/)).toBeVisible();
  await install.click();
  await expect.poll(() => sent).toHaveLength(3);
  expect(sent[2]).not.toHaveProperty("backups");
});

test("an update that breaks says why, and that the old version runs", async ({
  page,
  podnest,
}) => {
  const { service, deploys } = await installed(
    page,
    await start(page, podnest),
  );
  await page.route(/\/api\/v1\/services\/svc_1\/update$/, (route) => {
    deploys.unshift({ ...failed, state: "starting", reason: null });
    return route.fulfill({ json: { id: "svc_1", audit_event_id: "evt_2" } });
  });
  await page.goto(`${podnest.url}/templates/installed/svc_1`);
  await expect(state(page)).toHaveText("Running");
  await page.getByRole("button", { name: "Update to 2.0" }).click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Update to 2.0" })
    .click();
  await expect(state(page)).toHaveText("Updating");
  await expect(page.getByRole("button", { name: "Update to 2.0" })).toHaveCount(
    0,
  );

  service.settings = { template: "blog", update: { deploy_id: "dep_2" } };
  deploys[0] = failed;
  await expect(state(page)).toHaveText("Going back");
  await expect(page.getByText("It crashed.")).toBeVisible();
  service.settings = { template: "blog" };
  await expect(state(page)).toHaveText("Running", { timeout: 10_000 });
  await expect(
    page.getByText("The version before runs again, with its data."),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Update to 2.0" }),
  ).toBeVisible();
});

test("an update to a version of the team says what it runs", async ({
  page,
  podnest,
}) => {
  const { service } = await installed(page, await start(page, podnest));
  service.settings = { template: "otpl_1" };
  await page.route(/\/api\/v1\/templates\/otpl_1$/, (route) =>
    route.fulfill({ json: { ...details, slug: "otpl_1", team_id: "team_1" } }),
  );
  const sent: string[] = [];
  await page.route(/\/api\/v1\/services\/svc_1\/update(\?|$)/, (route) => {
    const { search } = new URL(route.request().url());
    sent.push(search);
    const before = { total_memory_mb: 1024 };
    const after = {
      images: { app: "example/blog:2" },
      open_ports: true,
      total_memory_mb: 7168,
      too_little_memory: true,
    };
    const json = search
      ? { plan_id: "plan_1", change: { before, after, warnings: [] } }
      : { id: "svc_1", audit_event_id: "evt_2" };
    return route.fulfill({ json });
  });
  await page.goto(`${podnest.url}/templates/installed/svc_1`);
  await page.getByRole("button", { name: "Update to 2.0" }).click();
  const question = page.getByRole("dialog");
  await expect(question.getByText("app: example/blog:2")).toBeVisible();
  await expect(question.getByText(/opens ports on the server/)).toBeVisible();
  await expect(
    question.getByText(/up to 7 GB of memory. Now it is 1 GB/),
  ).toBeVisible();
  await expect(question.getByText(/too little memory free/)).toBeVisible();
  expect(sent).toEqual(["?plan=true"]);
  await question.getByRole("button", { name: "Update to 2.0" }).click();
  await expect(question).toHaveCount(0);
  expect(sent).toEqual(["?plan=true", ""]);
});

test("an installation that did not work can be tried again", async ({
  page,
  podnest,
}) => {
  const { service, deploys } = await installed(
    page,
    await start(page, podnest),
  );
  Object.assign(service, { live_deploy_id: null, version: null });
  deploys[0] = { ...failed, id: "dep_1", number: 1 };
  await page.goto(`${podnest.url}/templates/installed/svc_1`);
  await expect(state(page)).toHaveText("Not running");
  await expect(page.getByText("The installation did not work")).toBeVisible();
  await expect(page.getByRole("button", { name: "Try again" })).toBeVisible();
});

test("a service is stopped after a question, and started again", async ({
  page,
  podnest,
}) => {
  const { service } = await installed(page, await start(page, podnest));
  await page.route(/\/api\/v1\/services\/svc_1\/(stop|start)$/, (route) => {
    service.settings = {
      template: "blog",
      stopped: route.request().url().endsWith("/stop"),
    };
    return route.fulfill({ json: { id: "svc_1", audit_event_id: "evt_3" } });
  });
  await page.goto(`${podnest.url}/templates/installed/svc_1`);
  await page.getByRole("button", { name: "Stop", exact: true }).click();
  const question = page.getByRole("dialog", { name: "Stop Our blog?" });
  await question.getByRole("button", { name: "Stop service" }).click();
  await expect(state(page)).toHaveText("Stopped");
  await expect(page.getByRole("button", { name: "Restart" })).toHaveCount(0);
  await page.getByRole("button", { name: "Start", exact: true }).click();
  await expect(state(page)).toHaveText("Running");
});

test("a service is deleted after a question, and Undo is offered", async ({
  page,
  podnest,
}) => {
  const { calls } = await installed(page, await start(page, podnest));
  await page.goto(`${podnest.url}/templates/installed/svc_1/settings`);
  await page.getByRole("button", { name: "Delete service" }).click();
  const question = page.getByRole("dialog", {
    name: "Delete the service Our blog?",
  });
  await question.getByRole("button", { name: "Delete service" }).click();
  await expect(
    page.getByRole("heading", { name: "My Shop", level: 1 }),
  ).toBeVisible();
  await expect(page.getByRole("button", { name: "Undo" })).toBeVisible();
  expect(calls).toEqual(["DELETE"]);
});

test("a phone has one button in the bar, and the others under the title", async ({
  page,
  podnest,
}) => {
  await installed(page, await start(page, podnest));
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`${podnest.url}/templates/installed/svc_1`);
  const title = await page
    .getByRole("heading", { name: "Our blog" })
    .boundingBox();
  const top = async (name: string) =>
    (await page.getByRole("button", { name, exact: true }).boundingBox())!.y;
  expect(await top("Update to 2.0")).toBeLessThan(title!.y);
  expect(await top("Restart")).toBeGreaterThan(title!.y);
  expect(await top("Stop")).toBeGreaterThan(title!.y);
});

test("a service has the same tabs as an app", async ({ page, podnest }) => {
  const project = await start(page, podnest);
  await installed(page, project);
  const lists: Record<string, object[]> = {
    "services/svc_1/domains": [],
    "services/svc_1/crons": [],
    "services/svc_1/containers": [],
    "services/svc_1/volumes": [],
    "compose/svc_1/services": [
      { name: "db", state: "running", restarts: 0, url: null },
      {
        name: "web",
        state: "running",
        restarts: 0,
        url: "https://our-blog.example.com",
      },
    ],
  };
  for (const [path, items] of Object.entries(lists)) {
    await page.route(new RegExp(`/api/v1/${path}(\\?|$)`), (route) =>
      route.fulfill({ json: { items, next: null } }),
    );
  }
  await page.route(/\/services\/svc_1\/login-gate$/, (route) =>
    route.fulfill({ json: { on: false } }),
  );
  const rules = {
    maintenance: false,
    login: null,
    allow_ips: [],
    block_ips: [],
    bots: { ai: false, probes: false, names: [], paths: [] },
    redirects: [],
    headers: {},
    pages: {},
    searchable: false,
  };
  await page.route(/\/services\/svc_1\/site-rules$/, (route) =>
    route.fulfill({ json: rules }),
  );
  const asked: string[] = [];
  await page.route(/\/services\/svc_1\/logs\?/, (route) => {
    asked.push(
      new URL(route.request().url()).searchParams.get("service") ?? "",
    );
    return route.fulfill({
      contentType: "text/event-stream",
      body: `id: 1\ndata: ${JSON.stringify({ at_ms: Date.now(), source: "web", stream: "out", text: "It listens." })}\n\nevent: end\ndata: {}\n\n`,
    });
  });
  const tab = (name: string) =>
    page
      .getByRole("navigation", { name: "Parts" })
      .getByRole("link", { name, exact: true });

  // Lists of domains lead to an app's address, which leads on to this page.
  await page.goto(`${podnest.url}/projects/${project}/apps/svc_1/domains`);
  await expect(page).toHaveURL(/\/templates\/installed\/svc_1\/domains$/);
  await expect(
    page.getByText("This service has no domain of its own yet."),
  ).toBeVisible();
  await expect(page.getByText("Everyone can open this service")).toBeVisible();
  await expect(page.getByRole("button", { name: "Add domain" })).toBeVisible();

  await tab("Logs").click();
  await expect(page.getByLabel("Service", { exact: true })).toHaveValue("web");
  await expect(page.getByText("It listens.")).toBeVisible();
  await page.getByLabel("Service", { exact: true }).selectOption("db");
  await expect.poll(() => asked.includes("db")).toBe(true);

  await tab("Site rules").click();
  await expect(
    page.getByText("These rules hold at every address of this service."),
  ).toBeVisible();

  await tab("Files").click();
  await expect(page.getByText("This service has no volume.")).toBeVisible();
  await tab("Terminal").click();
  await expect(page.getByText("This service is not running")).toBeVisible();

  await tab("Scheduled jobs").click();
  await expect(
    page.getByText("This service has no scheduled jobs yet."),
  ).toBeVisible();
  await page.getByRole("button", { name: "Add job" }).click();
  await expect(
    page.getByLabel("Service", { exact: true }).getByRole("option"),
  ).toHaveText(["db", "web"]);
});

test("a registry for private images is chosen, and changed later", async ({
  page,
  podnest,
}) => {
  const project = await start(page, podnest);
  const { service } = await installed(page, project);
  await openSettings(page, "Connections");
  await page.getByRole("button", { name: "New connection" }).click();
  await page.getByLabel("Provider").selectOption("registry/github");
  await page.getByLabel("Name", { exact: true }).fill("Our images");
  await page.getByLabel("User name").fill("acme");
  await page.getByLabel(/token/i).fill("very secret");
  await page.getByRole("button", { name: "Save connection" }).click();
  await expect(page.getByText("Our images", { exact: true })).toBeVisible();

  const sent: { registries: string[] }[] = [];
  await page.route(
    /\/api\/v1\/(templates\/blog\/install|services\/svc_1\/registries)$/,
    (route) => {
      const body = route.request().postDataJSON() as { registries: string[] };
      sent.push(body);
      service.settings = { template: "blog", registries: body.registries };
      return route.fulfill({ json: { id: "svc_1", audit_event_id: "evt_1" } });
    },
  );
  await page.goto(`${podnest.url}/templates/blog`);
  await page.getByLabel("SMTP_HOST").fill("mail.example.com");
  await page.getByLabel("Our images").check();
  await expect(
    page.getByText(/Everyone who can update this service/),
  ).toBeVisible();
  await page.getByRole("button", { name: "Install" }).click();
  await expect(page.getByRole("heading", { name: "Our blog" })).toBeVisible();
  expect(sent[0]!.registries).toHaveLength(1);

  await page.goto(`${podnest.url}/templates/installed/svc_1/settings`);
  await expect(page.getByLabel("Our images")).toBeChecked();
  await page.getByLabel("Our images").uncheck();
  await page.getByRole("button", { name: "Save registries" }).click();
  await expect(
    page.getByText("Saved. The next version that starts uses it."),
  ).toBeVisible();
  expect(sent[1]).toEqual({ registries: [] });
  await expect(page.getByLabel("Our images")).not.toBeChecked();
});

test("an installed service gets more memory", async ({ page, podnest }) => {
  const project = await start(page, podnest);
  const { service } = await installed(page, project);
  const sent: { memory_mb: number | null }[] = [];
  await page.route(/\/api\/v1\/services\/svc_1\/memory$/, (route) => {
    const body = route.request().postDataJSON() as { memory_mb: number | null };
    sent.push(body);
    service.settings = {
      template: "blog",
      memory_mb: body.memory_mb ?? undefined,
    };
    return route.fulfill({ json: { id: "svc_1", audit_event_id: "evt_1" } });
  });
  await page.goto(`${podnest.url}/templates/installed/svc_1/settings`);
  const memory = page.getByLabel("Memory in MB for each container");
  await expect(memory).toHaveValue("");
  await memory.fill("4096");
  await page.getByRole("button", { name: "Save memory" }).click();
  await expect(
    page.getByText("Saved. The next version that starts uses it."),
  ).toBeVisible();
  await expect(memory).toHaveValue("4096");
  await memory.fill("");
  await page.getByRole("button", { name: "Save memory" }).click();
  await expect
    .poll(() => sent)
    .toEqual([{ memory_mb: 4096 }, { memory_mb: null }]);
});

const wiki = [
  "services:",
  "  web:",
  "    image: example/wiki:1.0",
  "    environment:",
  "      URL: https://${HOST}",
  "      MAIL: ${MAIL}",
  "      DB_PASSWORD: ${DB_PASSWORD}",
].join("\n");

/** Saves a template with the form. `web` itself keeps these, so nothing is played here. */
async function saveOwn(page: Page, podnest: Podnest) {
  await page.goto(`${podnest.url}/templates`);
  await page.getByRole("link", { name: "New template" }).click();
  await page.getByLabel("Name", { exact: true }).fill("Our wiki");
  await page.getByLabel("Description").fill("Notes for the whole team.");
  await page.getByLabel("Compose file").fill(wiki);
  await page.getByRole("button", { name: "Add page" }).click();
  await page.getByLabel("Service", { exact: true }).fill("web");
  await page.getByLabel("Port", { exact: true }).fill("80");
}

test("a team saves, changes and deletes a template of its own", async ({
  page,
  podnest,
}) => {
  await start(page, podnest);
  await saveOwn(page, podnest);
  const row = (name: string) => page.getByRole("group", { name, exact: true });
  await expect(row("HOST").getByLabel("Value")).toHaveValue("address");
  await expect(row("MAIL").getByLabel("Value")).toHaveValue("person");
  await expect(row("DB_PASSWORD").getByLabel("Value")).toHaveValue("password");
  await page.getByRole("button", { name: "Save template" }).click();

  await expect(
    page.getByRole("heading", { name: "Our wiki", level: 1 }),
  ).toBeVisible();
  await expect(page.getByText("Your team wrote it")).toBeVisible();
  // Only what a person has to fill in is asked for.
  await expect(page.getByLabel("MAIL")).toBeVisible();
  await expect(page.getByLabel("DB_PASSWORD")).toHaveCount(0);

  await page.getByRole("link", { name: "Edit" }).click();
  await expect(page.getByLabel("Compose file")).toHaveValue(wiki);
  await page.getByLabel("Compose file").fill(wiki.replace("1.0", "1.1"));
  await page.getByRole("button", { name: "Save template" }).click();
  await expect(
    page.getByRole("heading", { name: "Our wiki", level: 1 }),
  ).toBeVisible();
  await expect(
    page.getByText("example/wiki:1.1", { exact: true }),
  ).toBeVisible();

  await page.getByRole("button", { name: "Delete" }).click();
  await page.getByRole("button", { name: "Delete template" }).click();
  await expect(
    page.getByRole("heading", { name: "One-click services", level: 1 }),
  ).toBeVisible();
  await expect(page.getByRole("link", { name: /Our wiki/ })).toHaveCount(0);
  await page.getByRole("button", { name: "Undo" }).click();
  await page.getByRole("button", { name: "Your own" }).click();
  await expect(page.getByText("1 service", { exact: true })).toBeVisible();
  await expect(page.getByRole("link", { name: /Our wiki/ })).toBeVisible();
});

test("a template with a password in it is refused, with the reason", async ({
  page,
  podnest,
}) => {
  await start(page, podnest);
  await saveOwn(page, podnest);
  await page
    .getByLabel("Compose file")
    .fill(wiki.replace("${DB_PASSWORD}", "correct-horse-battery"));
  await page.getByRole("button", { name: "Save template" }).click();
  const file = page.getByLabel("Compose file");
  await expect(file).toBeFocused();
  await expect(file).toHaveAccessibleDescription(
    /^Line 7 has a fixed value for DB_PASSWORD\./,
  );
  await expect(file).not.toHaveAccessibleDescription(/correct-horse/);
  await expect(
    page.getByRole("heading", { name: "New template", level: 1 }),
  ).toBeVisible();
});

test("a template starts from a Compose project, without its values", async ({
  page,
  podnest,
}) => {
  const project = await start(page, podnest);
  const api = `${podnest.url}/api/v1`;
  const places = await (
    await page.request.get(`${api}/environments?project_id=${project}`)
  ).json();
  const made = await page.request.post(`${api}/compose`, {
    headers: { origin: podnest.url },
    data: { environment_id: places.items[0].id, name: "Wiki", compose: wiki },
  });
  expect(made.ok(), await made.text()).toBe(true);
  await page.goto(`${podnest.url}/templates/own/new`);
  await page
    .getByLabel("Start from one of your Compose projects")
    .selectOption("Wiki (My Shop)");
  await page.getByRole("button", { name: "Use its file" }).click();
  await expect(page.getByLabel("Compose file")).toHaveValue(wiki);
  await expect(
    page.getByText(/values of its env vars were left out/),
  ).toBeVisible();
});

test("an own domain becomes the main address of a service", async ({
  page,
  podnest,
}) => {
  const project = await start(page, podnest);
  const { service } = await installed(page, project);
  const domain = {
    id: "dom_1",
    host: "shop.example.org",
    path: "/",
    port: null,
    redirect_to: null,
    headers: {},
    access_rules: {},
    status: "waiting_for_dns",
  };
  await page.route(/\/services\/svc_1\/domains(\?|$)/, (route) =>
    route.fulfill({ json: { items: [domain], next: null } }),
  );
  await page.route(/\/services\/svc_1\/login-gate$/, (route) =>
    route.fulfill({ json: { on: false } }),
  );
  const asked: unknown[] = [];
  await page.route(/\/services\/svc_1\/main-address$/, (route) => {
    asked.push(route.request().postDataJSON());
    service.settings = {
      template: "blog",
      main_addresses: { HOST: "shop.example.org" },
    };
    return route.fulfill({ json: { id: "svc_1", audit_event_id: "evt_1" } });
  });
  const use = page.getByRole("button", {
    name: "Use shop.example.org as the main address",
  });
  const address = `${podnest.url}/templates/installed/svc_1/domains`;
  await page.goto(address);
  await expect(page.getByRole("link", { name: "shop.example.org" })).toBeVisible();
  await expect(use).toBeHidden();

  domain.status = "live";
  await page.goto(address);
  await expect(
    page.getByText("Our blog uses our-blog.example.com in its links"),
  ).toBeVisible();
  await use.click();
  await page.getByRole("button", { name: "Use it and start again" }).click();
  await expect(
    page.getByText("Our blog uses shop.example.org in its links"),
  ).toBeVisible();
  await expect(
    page.getByRole("button", {
      name: "Use our-blog.example.com as the main address",
    }),
  ).toBeVisible();
  await expect(page.getByRole("button", { name: "Undo" })).toBeVisible();
  expect(asked).toEqual([{ host: "shop.example.org" }]);
});
