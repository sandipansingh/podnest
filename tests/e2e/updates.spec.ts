import type { Page } from "@playwright/test";
import { expect, setUp, test } from "./podnest.ts";

/** Podnest's server scripts do the update, so here their answers are made up. */
async function fakeVersion(page: Page) {
  const now: {
    version: string;
    engine: object;
    update: object | null;
    away?: boolean;
  } = {
    version: "0.1.0",
    engine: { status: "ok" },
    update: null,
  };
  await page.route("**/api/v1/system/version", (route) =>
    now.away ? route.abort() : route.fulfill({ json: now }),
  );
  return now;
}

test("Podnest is updated, and the page follows it", async ({
  page,
  podnest,
}) => {
  const now = await fakeVersion(page);
  await setUp(page, podnest);
  await page.goto(`${podnest.url}/settings`);
  await expect(page.getByText("Deploys work")).toBeVisible();

  await page.getByRole("button", { name: "Update Podnest" }).click();
  const question = page.getByRole("dialog", {
    name: "Update Podnest to the newest version?",
  });
  // This one goes to the real server.
  await question.getByRole("button", { name: "Update Podnest" }).click();
  await expect(question).toBeHidden();
  await expect(page.getByText(/^Updating\./)).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Update Podnest" }),
  ).toBeDisabled();

  now.update = {
    state: "running",
    tried: "0.2.0",
    message: "Installing 0.2.0.",
    at: 1000,
  };
  await expect(page.getByText("Updating. Installing 0.2.0.")).toBeVisible();
  now.away = true;
  await page.waitForTimeout(4000);
  await expect(page.getByText("Updating. Installing 0.2.0.")).toBeVisible();

  now.away = false;
  now.version = "0.2.0";
  now.update = {
    state: "done",
    tried: "0.2.0",
    message: "Podnest 0.2.0 runs.",
    at: 2000,
  };
  await expect(page.getByText(/Last update: Podnest 0.2.0 runs/)).toBeVisible({
    timeout: 20_000,
  });
  await expect(
    page.getByRole("button", { name: "Load the new dashboard" }),
  ).toBeVisible();
});

test("a failed update says why and can be tried again", async ({
  page,
  podnest,
}) => {
  const now = await fakeVersion(page);
  now.update = {
    state: "failed",
    tried: "0.2.0",
    message: "It did not start.",
    at: 1000,
  };
  await setUp(page, podnest);
  await page.goto(`${podnest.url}/settings`);
  await expect(page.getByRole("alert")).toHaveText(
    "The last update failed. It did not start.",
  );
  await expect(
    page.getByRole("button", { name: "Update Podnest" }),
  ).toBeEnabled();
});

test("automatic updates are switched on and stay on", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  await page.goto(`${podnest.url}/settings`);
  const automatic = page.getByRole("checkbox", {
    name: "Update by itself once a day",
  });
  await expect(automatic).not.toBeChecked();
  await automatic.click();
  await expect(automatic).toBeChecked();
  await page.reload();
  await expect(automatic).toBeChecked();
  await page
    .getByRole("checkbox", { name: "Update by itself once a day" })
    .click();
  await page.getByRole("button", { name: "Undo" }).click();
  await expect(automatic).toBeChecked();
});
