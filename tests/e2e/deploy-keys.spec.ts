import type { Page } from "@playwright/test";
import { expect, setUp, test } from "./podnest.ts";

const call = (page: Page, method: string, path: string, body?: object) =>
  page.evaluate(
    async ([method, path, body]) => {
      const answer = await fetch(`/api/v1${path}`, {
        method,
        headers: { "content-type": "application/json" },
        ...(body && { body: JSON.stringify(body) }),
      });
      if (!answer.ok)
        throw new Error(`${method} ${path}: ${await answer.text()}`);
      return answer.json();
    },
    [method, path, body] as const,
  );

const picture = async (page: Page, name: string) => {
  if (!process.env.PICTURES) return;
  await page.screenshot({
    path: `${process.env.PICTURES}/${name}.png`,
    fullPage: true,
  });
  await page.setViewportSize({ width: 390, height: 844 });
  await page.screenshot({
    path: `${process.env.PICTURES}/${name}-phone.png`,
    fullPage: true,
  });
  await page.setViewportSize({ width: 1440, height: 900 });
};

test("a private app over SSH gets a deploy key before its first deploy", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  const me = await call(page, "GET", "/me");
  const project = await call(page, "POST", "/projects", {
    team_id: me.teams[0].id,
    name: "Shop",
  });

  await page.goto(`${podnest.url}/projects/${project.id}/new-app`);
  await page.getByLabel("Name", { exact: true }).fill("Web");
  const repository = page.getByLabel("Repository", { exact: true });
  const note = page.getByText("This address needs a deploy key");
  await repository.fill("https://github.com/acme/web.git");
  await expect(note).toHaveCount(0);
  await repository.fill("git@github.com:acme/web.git");
  await expect(note).toBeVisible();
  await picture(page, "deploy-key-new-app");
  await page.getByRole("button", { name: "Create and show the key" }).click();

  await expect(page).toHaveURL(/\/apps\/[^/]+\/settings$/);
  const id = new URL(page.url()).pathname.split("/").at(-2);
  const part = page.getByRole("region", { name: "Deploy key" });
  await expect(part.getByText(/^ssh-ed25519 AAAA/)).toBeVisible();
  await expect(part.getByRole("link", { name: "Deploy keys" })).toHaveAttribute(
    "href",
    "https://github.com/acme/web/settings/keys",
  );
  // Nothing was deployed, because the key is not at the Git host yet.
  expect(
    (await call(page, "GET", `/deploys?service_id=${id}`)).items,
  ).toHaveLength(0);
  await expect(
    part.getByRole("button", { name: "Accept a new server key" }),
  ).toHaveCount(0);
  await picture(page, "deploy-key");

  const state = () => call(page, "GET", `/services/${id}/deploy-key`);
  const before = (await state()).key.public_key;
  await part.getByRole("button", { name: "Remove deploy key" }).click();
  await page
    .getByRole("dialog")
    .getByRole("button", { name: "Remove deploy key" })
    .click();
  await expect(
    part.getByRole("button", { name: "Make a deploy key" }),
  ).toBeVisible();
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(part.getByText(before)).toBeVisible();

  // After the address changed, the key is of no use.
  const { source } = await call(page, "GET", `/services/${id}`);
  await call(page, "PATCH", `/services/${id}`, {
    source: { ...source, repo: "git@github.com:acme/other.git" },
  });
  await page.reload();
  await expect(part.getByText(/This key is for another address/)).toBeVisible();
  await picture(page, "deploy-key-other-address");
});

test("a new key of the Git server is accepted only after a question", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  const me = await call(page, "GET", "/me");
  const project = await call(page, "POST", "/projects", {
    team_id: me.teams[0].id,
    name: "Shop",
  });
  const environments = await call(
    page,
    "GET",
    `/environments?project_id=${project.id}`,
  );
  const repo = "ssh://git@git.example:2222/acme/web.git";
  const app = await call(page, "POST", "/services", {
    environment_id: environments.items[0].id,
    kind: "app",
    name: "web",
    source: { kind: "git", repo },
  });
  await call(page, "POST", `/services/${app.id}/deploy-key`);
  const real = await call(page, "GET", `/services/${app.id}/deploy-key`);
  let known = true;
  await page.route(/\/deploy-key$/, (route) =>
    route.fulfill({
      json: {
        ...real,
        key: {
          ...real.key,
          server_fingerprint: known ? "SHA256:9fJ2theServerKey" : null,
        },
      },
    }),
  );
  await page.route(/\/deploy-key\/forget-server$/, async (route) => {
    known = false;
    await route.fulfill({ json: { audit_event_id: "aud_1" } });
  });
  await page.goto(
    `${podnest.url}/projects/${project.id}/apps/${app.id}/settings`,
  );
  const part = page.getByRole("region", { name: "Deploy key" });
  await expect(part.getByText("SHA256:9fJ2theServerKey")).toBeVisible();
  await expect(part.getByRole("link")).toHaveCount(0);
  await part.getByRole("button", { name: "Accept a new server key" }).click();
  const question = page.getByRole("dialog");
  await expect(question).toContainText("only if you know why the key changed");
  if (process.env.PICTURES)
    await page.screenshot({
      path: `${process.env.PICTURES}/deploy-key-server.png`,
    });
  await question.getByRole("button", { name: "Accept the next key" }).click();
  await expect(question).toBeHidden();
  await expect(
    part.getByText(/remembers it at the first deploy/),
  ).toBeVisible();
});
