import type { Page } from "@playwright/test";
import { expect, openSettings, setUp, test } from "./podnest.ts";

const LOST =
  "2 backups are deleted soon after this, and Undo does not bring them back.";

async function newProject(page: Page, name: string) {
  await page.getByRole("button", { name: "New project" }).click();
  await page.getByLabel("Name", { exact: true }).fill(name);
  await page.getByRole("button", { name: "Create project" }).click();
  await expect(page.getByRole("heading", { name, level: 1 })).toBeVisible();
}

/** The real server takes the change back. Only the look first gets a warning. Gives what was sent. */
async function warn(page: Page) {
  const sent: string[] = [];
  await page.route(/\/audit-events\/[^/]+\/undo/, async (route) => {
    const plan = route.request().url().endsWith("?plan=true");
    sent.push(plan ? "look" : "undo");
    if (!plan) return route.continue();
    const change = { before: null, after: null, warnings: [LOST] };
    return route.fulfill({ json: { plan_id: null, change } });
  });
  return sent;
}

test("the history shows what taking a change back costs, before it does", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  await newProject(page, "First");
  await openSettings(page, "History");
  const sent = await warn(page);
  const main = page.getByRole("main");
  await main.getByRole("button", { name: "Project created First" }).click();
  const entry = main.getByRole("region", { name: "Project created" });
  await entry.getByRole("button", { name: "Take back" }).click();
  const question = page.getByRole("dialog", {
    name: "Take back “Project created: First”?",
  });
  await expect(question).toContainText(LOST);
  await question.getByRole("button", { name: "Cancel" }).click();
  await expect(question).toBeHidden();
  await expect(entry.getByText("Taken back")).toHaveCount(0);
  expect(sent).toEqual(["look"]);

  await entry.getByRole("button", { name: "Take back" }).click();
  await expect(question).toContainText(LOST);
  await question.getByRole("button", { name: "Take back" }).click();
  await expect(entry.getByText("Taken back")).toBeVisible();
  expect(sent).toEqual(["look", "look", "undo"]);

  // The entry is still open over the page, and must not hide the offer to take that back.
  const offer = page
    .getByRole("status")
    .filter({ hasText: "The change was taken back." });
  await offer.getByRole("button", { name: "Undo" }).click();
  await expect(offer).toBeHidden();
  await page.getByRole("link", { name: "Podnest", exact: true }).click();
  await expect(page.getByRole("link", { name: "First" })).toBeVisible();
});
