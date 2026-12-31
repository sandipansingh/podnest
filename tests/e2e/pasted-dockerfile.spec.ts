import type { Page } from "@playwright/test";
import { expect, type Podnest, setUp, test } from "./podnest.ts";

// Only `web` runs here, so the deploys wait. `crates/engine/tests/dockerfile.rs` builds real ones.

const ONE =
  "FROM nginx:1.29\nCOPY <<EOF /usr/share/nginx/html/index.html\n  first\nEOF\n";
const TWO = "FROM nginx:1.29\nRUN echo second\n";

async function newApp(page: Page, podnest: Podnest) {
  await setUp(page, podnest);
  await page.getByRole("button", { name: "New project" }).click();
  await page.getByLabel("Name", { exact: true }).fill("Shop");
  await page.getByRole("button", { name: "Create project" }).click();
  await page.getByRole("link", { name: "New app" }).first().click();
  await page.getByRole("radio", { name: "Dockerfile" }).check();
  await page.getByLabel("Name", { exact: true }).fill("Web");
}

const field = (page: Page) =>
  page.getByRole("textbox", { name: "Dockerfile", exact: true });
const tab = (page: Page, name: string) =>
  page
    .getByRole("navigation", { name: "Parts" })
    .getByRole("link", { name, exact: true });

test("an app is made from a pasted Dockerfile, which is changed and taken back", async ({
  page,
  podnest,
}) => {
  await newApp(page, podnest);
  await field(page).fill("FROM nginx:1.29\nCOPY package.json /app/");
  await page.getByRole("button", { name: "Create and deploy" }).click();
  await expect(field(page)).toHaveAttribute("aria-invalid", "true");
  await expect(
    page.getByText('Line 2 of the Dockerfile takes "package.json"'),
  ).toBeVisible();

  await field(page).fill(ONE);
  await page.getByRole("button", { name: "Create and deploy" }).click();
  await expect(
    page.getByRole("heading", { name: "Web", level: 1 }),
  ).toBeVisible();
  await expect(page.getByText("A pasted Dockerfile").first()).toBeVisible();

  await tab(page, "Settings").click();
  await expect(field(page)).toHaveCount(0);
  await expect(page.getByLabel("How to build")).toHaveCount(0);
  await page.getByRole("button", { name: "Open the Dockerfile" }).click();
  await expect(field(page)).toHaveValue(ONE);
  await page.getByRole("button", { name: "Save settings" }).click();
  await expect(page.getByText("Nothing is different.")).toBeVisible();
  await field(page).fill(TWO);
  await page.getByRole("button", { name: "Save settings" }).click();
  await expect(page.getByText("Saved. The next deploy uses it.")).toBeVisible();
  await page.getByRole("button", { name: "Open the Dockerfile" }).click();
  await expect(field(page)).toHaveValue(TWO);

  // The first deploy still has its own text, which can be used again.
  await tab(page, "Deploys").click();
  await page.getByRole("link", { name: "View logs of deploy 1" }).click();
  await page
    .getByRole("button", { name: "Show the Dockerfile of this deploy" })
    .click();
  const window = page.getByRole("dialog", { name: "Dockerfile of deploy 1" });
  await expect(window.getByLabel("Dockerfile", { exact: true })).toHaveText(
    ONE,
  );
  await window
    .getByRole("button", { name: "Use it for the next deploy" })
    .click();
  await expect(window).toBeHidden();
  await page.getByRole("link", { name: "Web", exact: true }).click();
  await tab(page, "Settings").click();
  await page.getByRole("button", { name: "Open the Dockerfile" }).click();
  await expect(field(page)).toHaveValue(ONE);
});
