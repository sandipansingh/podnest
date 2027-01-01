import { createHmac } from "node:crypto";
import type { Page } from "@playwright/test";
import { expect, type Podnest, setUp, test } from "./podnest.ts";

const SECRET = "a-hook-secret-for-tests";
const ONE = "1".repeat(40);
const TWO = "2".repeat(40);
/** The page asks for news every 5 seconds. */
const SOON = { timeout: 15_000 };

/** An app or Compose project from a Git host, made through the real API. Ends on its previews. */
async function openPreviews(
  page: Page,
  { url }: Podnest,
  kind: "app" | "compose" | "image" = "app",
) {
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(`${url}/api/v1${path}`, {
      data,
      headers: { Origin: url },
    });
    expect(answer.ok(), await answer.text()).toBe(true);
    return (await answer.json()) as { id: string };
  };
  const get = async (path: string) =>
    (await page.request.get(`${url}/api/v1${path}`)).json();
  const me = await get("/me");
  const team_id = me.teams[0].id;
  // Nothing calls this host here. It only sends messages, which `pull` does.
  const settings = {
    url: "https://git.example.com",
    token: "x",
    hook_secret: SECRET,
  };
  const connection = await post("/connections", {
    team_id,
    kind: "git",
    provider: "gitea",
    name: "Our Git",
    settings,
  });
  const project = await post("/projects", { team_id, name: "Shop" });
  const environments = await get(`/environments?project_id=${project.id}`);
  const made = {
    environment_id: environments.items[0].id,
    name: "Web",
    source: {
      kind: "git",
      connection_id: connection.id,
      repo: "acme/shop",
      branch: "main",
    },
  };
  if (kind === "compose") {
    const { id } = await post("/compose", made);
    await page.goto(`${url}/compose/${id}`);
    await page.getByRole("link", { name: "Previews" }).click();
    await expect(
      page.getByRole("heading", { name: "Previews of pull requests" }),
    ).toBeVisible();
    return connection.id;
  }
  const source =
    kind === "image" ? { kind, repo: "acme/shop:v1" } : made.source;
  const app = await post("/services", { ...made, source, kind: "app" });
  const database = await post("/services", {
    environment_id: environments.items[0].id,
    kind: "database",
    name: "Shop db",
    database: { engine: "postgres" },
  });
  expect(database.id).toBeTruthy();
  await post(`/services/${app.id}/env-vars`, {
    name: "PGHOST",
    value: "shop-db",
  });
  await page.goto(`${url}/projects/${project.id}/apps/${app.id}`);
  await page.getByRole("link", { name: "Previews" }).click();
  await expect(
    page.getByRole("heading", { name: "Previews of pull requests" }),
  ).toBeVisible();
  return connection.id;
}

type Pull = {
  number: number;
  commit: string;
  from?: string;
  title?: string;
  labels?: string[];
};

/** The signed message of the Git host about a pull request. */
async function pull(
  page: Page,
  { url }: Podnest,
  connection: string,
  one: Pull,
  accepted = true,
) {
  const body = JSON.stringify({
    action: one.labels ? "label_updated" : "synchronized",
    number: one.number,
    pull_request: {
      title: one.title ?? "Make it blue",
      state: "open",
      labels: one.labels?.map((name) => ({ name })),
      head: {
        ref: "blue",
        sha: one.commit,
        repo: { full_name: one.from ?? "acme/shop" },
      },
      base: { ref: "main", sha: ONE, repo: { full_name: "acme/shop" } },
    },
    repository: { full_name: "acme/shop" },
  });
  const answer = await page.request.post(
    `${url}/api/v1/hooks/git/${connection}`,
    {
      data: Buffer.from(body),
      headers: {
        "content-type": "application/json",
        "x-gitea-event": "pull_request",
        "x-gitea-signature": createHmac("sha256", SECRET)
          .update(body)
          .digest("hex"),
      },
    },
  );
  expect(await answer.json()).toEqual({ accepted });
}

async function switchOn(page: Page) {
  await page.getByRole("button", { name: "Switch previews on" }).click();
  const question = page.getByRole("dialog", {
    name: "Give pull requests of Web a preview?",
  });
  await expect(question).toContainText("live data");
  await question.getByRole("button", { name: "Switch on" }).click();
  await expect(
    page.getByText("each pull request gets its own copy"),
  ).toBeVisible();
}

test("previews are switched on, shown, removed and switched off", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  const git = await openPreviews(page, podnest);
  await expect(
    page.getByText("pull requests get no copy of this app."),
  ).toBeVisible();
  await expect(
    page.getByText("At most 10 previews run at once, those of branches too."),
  ).toBeVisible();
  await switchOn(page);
  await expect(page.getByText("There are no open previews.")).toBeVisible();
  const comments = page.getByRole("checkbox", {
    name: "Write the address as a comment",
  });
  await expect(comments).toBeChecked();
  await comments.click();
  await expect(
    page.getByText("Comments about previews of Web were switched off."),
  ).toBeVisible();
  await expect(comments).not.toBeChecked();

  await pull(page, podnest, git, { number: 7, commit: ONE });
  await pull(page, podnest, git, {
    number: 8,
    commit: ONE,
    title: "<b>Bold</b>",
  });
  const row = page.getByRole("listitem").filter({ hasText: "#7 Make it blue" });
  await expect(row).toContainText("Waiting", SOON);
  await expect(page.getByText("#8 <b>Bold</b>")).toBeVisible(SOON);
  // Its own code needs no approval.
  await expect(page.getByRole("button", { name: /Approve/ })).toHaveCount(0);

  // Takes away the offer to undo the switch.
  await page.getByRole("button", { name: "Close", exact: true }).click();
  await page
    .getByRole("button", { name: "Remove the preview of pull request 7" })
    .click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Remove preview" })
    .click();
  await expect(row).toHaveCount(0);
  // Nothing can bring it back, so nothing offers to.
  await expect(page.getByRole("button", { name: "Undo" })).toHaveCount(0);

  // The copy is an app of its own, but has no previews itself.
  await page.getByRole("link", { name: "#8 <b>Bold</b>" }).click();
  await page.getByRole("link", { name: "Previews" }).click();
  await expect(page.getByText("This app is a preview itself.")).toBeVisible();
  await page.goBack();
  await page.goBack();

  await page.getByRole("button", { name: "Switch previews off" }).click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Switch off" })
    .click();
  await expect(page.getByText("There are no open previews.")).toBeVisible();
  await expect(
    page.getByText("pull requests get no copy of this app."),
  ).toBeVisible();
});

test("a pull request without a preview is named with the reason", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  const git = await openPreviews(page, podnest);
  await switchOn(page);
  const touched = page.getByRole("checkbox", {
    name: "Only for pull requests that change",
  });
  await expect(touched).toHaveCount(0);
  for (let number = 1; number <= 10; number++)
    await pull(page, podnest, git, { number, commit: ONE });
  await pull(
    page,
    podnest,
    git,
    { number: 11, commit: ONE, title: "One too many" },
    false,
  );
  const part = page.getByRole("region", { name: "Without a preview" });
  await expect(part).toContainText("#11 One too many", SOON);
  await expect(part).toContainText("already has 10 previews");

  // With folders to watch, a person can choose that the others get none.
  const id = page.url().match(/apps\/([^/]+)/)![1];
  const source = {
    kind: "git",
    connection_id: git,
    repo: "acme/shop",
    branch: "main",
    watch_paths: ["apps/web"],
  };
  const changed = await page.request.patch(
    `${podnest.url}/api/v1/services/${id}`,
    {
      data: { source },
      headers: { Origin: podnest.url },
    },
  );
  expect(changed.ok(), await changed.text()).toBe(true);
  await page.reload();
  await touched.click();
  await expect(
    page.getByText("Web gets previews only for pull requests"),
  ).toBeVisible();
  await expect(touched).toBeChecked();
});

test("a person approves only the commit of a fork that they saw", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  const git = await openPreviews(page, podnest);
  await switchOn(page);
  await pull(page, podnest, git, { number: 9, commit: ONE, from: "eve/shop" });
  const row = page.getByRole("listitem").filter({ hasText: "#9 Make it blue" });
  await expect(row).toContainText("Needs approval", SOON);
  await page.getByRole("button", { name: "Approve pull request 9" }).click();
  const question = page.getByRole("dialog", {
    name: "Run the code of pull request 9 on your server?",
  });
  await expect(question).toContainText("a stranger's code");
  await expect(question).toContainText(ONE);

  // A newer commit arrives while the question is open. It must not be approved by accident.
  await pull(page, podnest, git, { number: 9, commit: TWO, from: "eve/shop" });
  await expect(row).toContainText(TWO.slice(0, 7), SOON);
  await expect(question).toContainText(ONE);
  await question.getByRole("button", { name: "Approve and build" }).click();
  await expect(question.getByRole("alert")).toContainText("newer commit");
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(row).toContainText("Needs approval");

  await page.getByRole("button", { name: "Approve pull request 9" }).click();
  await expect(question).toContainText(TWO);
  await question.getByRole("button", { name: "Approve and build" }).click();
  await expect(row).toContainText("Waiting");
  await expect(page.getByRole("button", { name: /Approve/ })).toHaveCount(0);
});

test("long names fit on a phone", async ({ page, podnest }) => {
  await setUp(page, podnest);
  const git = await openPreviews(page, podnest);
  await switchOn(page);
  const long = "x".repeat(200);
  await pull(page, podnest, git, {
    number: 9,
    commit: ONE,
    title: long,
    from: `eve/${long}`,
  });
  await page.setViewportSize({ width: 390, height: 800 });
  await page.getByRole("button", { name: "Approve pull request 9" }).click();
  await expect(page.getByRole("dialog")).toContainText(long);
  const tooWide = () =>
    page.evaluate(() => document.body.scrollWidth > window.innerWidth);
  expect(await tooWide()).toBe(false);
});

test("branches get previews by their names, up to a limit", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  await openPreviews(page, podnest);
  const part = page.getByRole("region", { name: "Previews of branches" });
  await expect(part).toContainText(
    "Off: a branch without a pull request gets no copy",
  );
  await part.getByRole("button", { name: "Choose branches" }).click();
  await expect(part).toContainText("live data");
  await part.getByLabel("Branch names").fill("x".repeat(201));
  await part.getByRole("button", { name: "Switch on" }).click();
  await expect(part).toContainText(
    "Each branch name needs 1 to 200 characters.",
  );
  await part.getByLabel("Branch names").fill("feature/*\n\nfix/*");
  await part.getByLabel("Most at once").selectOption("3");
  await part.getByRole("button", { name: "Switch on" }).click();
  await expect(part).toContainText("feature/*, fix/*, at most 3 at once.");
  // The switch for pull requests is another one.
  await expect(
    page.getByText("pull requests get no copy of this app."),
  ).toBeVisible();

  await part.getByRole("button", { name: "Switch branches off" }).click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Switch off" })
    .click();
  await expect(part).toContainText("Off:");
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(part).toContainText("feature/*, fix/*, at most 3 at once.");

  // What the list shows for a branch. Making a real one needs a Git host.
  const row = {
    id: "prv_1",
    service_id: "svc_1",
    environment_id: "env_1",
    copy_id: "svc_2",
    pull_request: null,
    branch: "fix/login",
    title: "Repair the login",
    from_fork: false,
    commit_sha: ONE,
    needs_approval: false,
    url: "https://web-git-fix-login.apps.example.com",
    pages: [],
    created_at: Date.now(),
  };
  await page.route("**/previews?*", (route) =>
    route.fulfill({ json: { items: [row] } }),
  );
  const shown = page.getByRole("listitem").filter({ hasText: "fix/login" });
  await expect(shown).toContainText("Repair the login", SOON);
  await page
    .getByRole("button", { name: "Remove the preview of branch fix/login" })
    .click();
  await expect(page.getByRole("dialog")).toContainText(
    "The branch itself stays",
  );
  if (process.env.SHOT) {
    await page
      .getByRole("dialog")
      .getByRole("button", { name: "Cancel" })
      .click();
    await part.getByRole("button", { name: "Change which branches" }).click();
    await page.setViewportSize({ width: 1440, height: 1100 });
    await page.screenshot({ path: process.env.SHOT, fullPage: true });
  }
});

test("a preview waits for its copy of the database", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  const git = await openPreviews(page, podnest);
  await expect(
    page.getByText("previews get the env vars of this app"),
  ).toBeVisible();
  await page
    .getByRole("button", { name: "Use a copy with hidden data" })
    .click();
  await page.getByLabel("Columns that stay").fill("status");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(
    page.getByText("Write each column as table.column"),
  ).toBeVisible();
  await page.getByLabel("Columns that stay").fill("orders.status");
  await page.getByRole("button", { name: "Save" }).click();
  await expect(
    page.getByText("each new preview gets its own copy of"),
  ).toBeVisible();
  await expect(page.getByText("orders.status")).toBeVisible();

  await page.getByRole("button", { name: "Switch previews on" }).click();
  const question = page.getByRole("dialog", {
    name: "Give pull requests of Web a preview?",
  });
  await expect(question).not.toContainText("live data");
  await question.getByRole("button", { name: "Switch on" }).click();
  await pull(page, podnest, git, { number: 7, commit: ONE });
  const row = page.getByRole("listitem").filter({ hasText: "#7 Make it blue" });
  await expect(row).toContainText("Copying data", SOON);
  if (process.env.SCREEN)
    await page.screenshot({ path: process.env.SCREEN, fullPage: true });

  await page.getByRole("button", { name: "Use the real database" }).click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Use the real database" })
    .click();
  await expect(
    page.getByText("previews get the env vars of this app"),
  ).toBeVisible();
  // The open one keeps its copy.
  await expect(row).toContainText("Copying data");
});

test("a Compose project gets previews with volumes of their own", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  const git = await openPreviews(page, podnest, "compose");
  await expect(
    page.getByText("pull requests get no copy of this project."),
  ).toBeVisible();
  await expect(
    page.getByText("Each preview has empty volumes of its own."),
  ).toBeVisible();
  await switchOn(page);
  await pull(page, podnest, git, { number: 7, commit: ONE });
  const row = page.getByRole("listitem").filter({ hasText: "#7 Make it blue" });
  await expect(row).toContainText("Waiting", SOON);
  if (process.env.SHOT)
    await page.screenshot({ path: process.env.SHOT, fullPage: true });

  await row.getByRole("link", { name: "#7 Make it blue" }).click();
  await expect(page.getByText("Docker Compose")).toBeVisible();
  await page.getByRole("link", { name: "Previews" }).click();
  await expect(
    page.getByText("This project is a preview itself."),
  ).toBeVisible();

  // Where a live one answers. Making a real one needs a Git host.
  await page.route("**/previews?*", async (route) => {
    const answer = await route.fetch();
    const { items } = await answer.json();
    const pages = ["web", "admin"].map((name) => ({
      name,
      url: `https://${name}.example.com`,
    }));
    const live = items.map((item: object) => ({
      ...item,
      url: pages[0].url,
      pages,
    }));
    await route.fulfill({ json: { items: live } });
  });
  await page.goBack();
  await page.goBack();
  await expect(
    row.getByRole("link", { name: "https://web.example.com" }),
  ).toBeVisible(SOON);
  await expect(
    row.getByRole("link", { name: "https://admin.example.com" }),
  ).toBeVisible();
});

test("previews get env vars of their own", async ({ page, podnest }) => {
  await setUp(page, podnest);
  const git = await openPreviews(page, podnest);
  await switchOn(page);
  await expect(
    page.getByText("Previews get the env vars of the app as they are."),
  ).toBeVisible();
  const add = async (text: string, secret: boolean) => {
    await page.getByRole("button", { name: "Add for previews" }).click();
    const form = page.getByRole("dialog", {
      name: "Add env vars for previews",
    });
    await form.getByRole("textbox", { name: "Env vars" }).fill(text);
    if (secret) await form.getByRole("checkbox", { name: "Secret" }).check();
    await form.getByRole("button", { name: "Save" }).click();
    await expect(form).toHaveCount(0);
  };
  await add("APP_URL=${PODNEST_URL}", false);
  await add("KEY=hunter2", true);
  const table = page.getByRole("table", { name: "Env vars only for previews" });
  await expect(table.getByRole("row", { name: /APP_URL/ })).toContainText(
    "${PODNEST_URL}",
  );
  await expect(table.getByRole("row", { name: /KEY/ })).toContainText(
    "Saved, hidden",
  );

  await pull(page, podnest, git, { number: 7, commit: ONE });
  await page.getByRole("link", { name: "#7 Make it blue" }).click(SOON);
  await page.getByRole("link", { name: "Env vars" }).click();
  const all = page.getByRole("table", { name: "Env vars", exact: true });
  await expect(all.getByRole("row", { name: /APP_URL/ })).toContainText(
    "${PODNEST_URL}",
  );
  await expect(all.getByRole("row", { name: /KEY/ })).toContainText(
    "Saved, hidden",
  );
  await page.goBack();
  await page.goBack();

  await table.getByRole("row", { name: /KEY/ }).hover();
  await page.getByRole("button", { name: "Delete KEY for previews" }).click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Delete env var" })
    .click();
  await expect(table.getByRole("row", { name: /KEY/ })).toHaveCount(0);
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(table.getByRole("row", { name: /KEY/ })).toBeVisible();
});

test("a preview comes with a label, or when somebody asks", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  const git = await openPreviews(page, podnest);
  await page.getByRole("button", { name: "Make a preview" }).click();
  const form = page.getByRole("dialog", { name: "Make a preview of a branch" });
  await form.getByRole("textbox", { name: "Branch" }).fill("main");
  await form.getByRole("button", { name: "Make it" }).click();
  await expect(form).toContainText("This is the branch of the app itself.");
  await form.getByRole("textbox", { name: "Branch" }).fill("blue");
  await form.getByRole("button", { name: "Make it" }).click();
  await expect(
    page.getByText("The preview of blue is on its way."),
  ).toBeVisible();

  await switchOn(page);
  const label = page.getByRole("textbox", { name: "Only with this label" });
  await label.fill("preview");
  await page.getByRole("button", { name: "Save label" }).click();
  await expect(
    page.getByText("only for pull requests with the label preview"),
  ).toBeVisible();
  await pull(page, podnest, git, { number: 7, commit: ONE }, false);
  await pull(page, podnest, git, {
    number: 7,
    commit: ONE,
    labels: ["preview"],
  });
  await expect(page.getByRole("link", { name: "#7 Make it blue" })).toBeVisible(
    SOON,
  );
  await page.reload();
  await expect(label).toHaveValue("preview");
});

test("an image gets a preview by its tag and a number", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  await openPreviews(page, podnest, "image");
  await expect(page.getByText("This app runs a finished image.")).toBeVisible();
  await page.getByRole("button", { name: "Make a preview" }).click();
  const form = page.getByRole("dialog", { name: "Make a preview of an image" });
  await form
    .getByRole("textbox", { name: "Tag of the image" })
    .fill("evil/shop");
  await form
    .getByRole("spinbutton", { name: "Number of the pull request" })
    .fill("12");
  await form.getByRole("button", { name: "Make it" }).click();
  await expect(form).toContainText("This is not the tag of an image");
  await form.getByRole("textbox", { name: "Tag of the image" }).fill("pr-12");
  await form.getByRole("button", { name: "Make it" }).click();
  await expect(
    page.getByText("The preview of pull request 12 is on its way."),
  ).toBeVisible();
  await expect(page.getByRole("link", { name: "#12 pr-12" })).toBeVisible(SOON);
  await expect(page.getByText("if nobody asks again")).toBeVisible();
  await page
    .getByRole("button", { name: "Remove the preview of pull request 12" })
    .click();
  const question = page.getByRole("dialog", {
    name: "Remove the preview of pull request 12?",
  });
  await expect(question).toContainText(
    "the next call for it makes a new preview",
  );
  await question.getByRole("button", { name: "Remove preview" }).click();
  await expect(page.getByText("There are no open previews.")).toBeVisible(SOON);
});
