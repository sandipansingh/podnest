import type { Page } from "@playwright/test";
import { expect, type Podnest, setUp, test } from "./podnest.ts";

const GUIDE =
  "https://docs.nvidia.com/datacenter/tesla/driver-installation-guide/";
const cards = [
  {
    id: null,
    name: "NVIDIA RTX A6000",
    bus: "0000:0a:00.0",
    apps: [{ id: "svc_1", name: "Chat" }],
  },
  { id: null, name: "NVIDIA RTX A6000", bus: "0000:0b:00.0", apps: [] },
];

/** `engine` looks at the server, and it does not run in these tests. */
const answer = (page: Page, json: object) =>
  page.route("**/api/v1/servers/*/gpus", (route) => route.fulfill({ json }));

async function openCards(page: Page, podnest: Podnest) {
  await setUp(page, podnest);
  await page.getByRole("link", { name: "Servers" }).click();
  await page
    .getByRole("row", { name: /Podnest runs here/ })
    .getByRole("link")
    .click();
  const parts = page.getByRole("navigation", { name: "Parts of the server" });
  await expect(parts.getByRole("link").nth(-2)).toHaveText("Graphics cards");
  await parts.getByRole("link", { name: "Graphics cards" }).click();
}

test("a server is asked for its graphics cards, and says what is missing", async ({
  page,
  podnest,
}) => {
  await openCards(page, podnest);
  const part = page.getByRole("region", { name: "On this server" });
  await expect(part.getByText("Not looked yet")).toBeVisible();
  await expect(
    page.getByText("This was not tried with a real card yet."),
  ).toBeVisible();

  // The question itself is real.
  const looked = page.waitForResponse((response) =>
    response.url().endsWith("/gpus/look"),
  );
  await part.getByRole("button", { name: "Look for cards" }).click();
  expect((await looked).status()).toBe(200);
  await expect(part.getByText("Looking")).toBeVisible();
  await expect(
    part.getByRole("button", { name: "Look for cards" }),
  ).toBeDisabled();

  const problem = `NVIDIA's driver is missing on the server. Install it there: ${GUIDE}`;
  await answer(page, { looked_at: Date.now(), driver: null, problem, cards });
  await expect(part.getByText("Not ready")).toBeVisible();
  await expect(part.getByRole("button", { name: "Look again" })).toBeEnabled();
  await expect(
    page.getByText("NVIDIA's driver is missing on the server."),
  ).toBeVisible();
  await expect(part.getByText("just now")).toBeVisible();
  await expect(
    page.getByRole("link", { name: "NVIDIA's guide" }),
  ).toHaveAttribute("href", GUIDE);
});

test("it shows which app uses which card", async ({ page, podnest }) => {
  await page.route("**/api/v1/services?*", (route) =>
    route.fulfill({
      json: { items: [{ id: "svc_1", name: "Chat", project_id: "prj_1" }] },
    }),
  );
  await answer(page, {
    looked_at: Date.now(),
    driver: "570.86.15",
    problem: null,
    cards,
  });
  await openCards(page, podnest);
  await expect(page.getByText("Ready", { exact: true })).toBeVisible();
  await expect(page.getByText("570.86.15")).toBeVisible();
  const used = page.getByRole("row", { name: /0000:0a:00\.0/ });
  await expect(used.getByRole("link", { name: "Chat" })).toHaveAttribute(
    "href",
    "/projects/prj_1/apps/svc_1",
  );
  await expect(
    page
      .getByRole("row", { name: /0000:0b:00\.0/ })
      .getByText("None of your apps"),
  ).toBeVisible();

  // On a phone, the button stands beside the title, not below it.
  await page.setViewportSize({ width: 390, height: 844 });
  const part = page.getByRole("region", { name: "On this server" });
  const title = await part.getByRole("heading").boundingBox();
  const again = await part
    .getByRole("button", { name: "Look again" })
    .boundingBox();
  expect(again?.y).toBeLessThan((title?.y ?? 0) + (title?.height ?? 0));
});

test("a server without a card says so", async ({ page, podnest }) => {
  const problem = "This server has no NVIDIA card.";
  await answer(page, {
    looked_at: Date.now(),
    driver: null,
    problem,
    cards: [],
  });
  await openCards(page, podnest);
  await expect(page.getByText("No card found")).toBeVisible();
  await expect(page.getByText(`${problem} Looked just now.`)).toBeVisible();
  await expect(page.getByRole("table")).toHaveCount(0);
});
