import { expect, openSettings, setUp, test } from "./podnest.ts";

test("the settings have their own menu, with a way back", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  const main = page.getByRole("navigation", { name: "Main" });
  await expect(main.getByRole("link", { name: "Projects" })).toHaveAttribute(
    "aria-current",
    "page",
  );
  await openSettings(page, "Teams");
  await expect(
    page.getByRole("heading", { name: "Teams", level: 1 }),
  ).toBeVisible();
  await expect(main).toBeHidden();
  await openSettings(page, "General");
  await expect(
    page.getByRole("heading", { name: "Settings", level: 1 }),
  ).toBeVisible();

  await page.getByRole("link", { name: "Back to dashboard" }).click();
  await expect(main).toBeVisible();
  await expect(page.getByRole("navigation", { name: "Settings" })).toBeHidden();
});

test("on a phone, the menu opens with a button and closes after a choice", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  await page.setViewportSize({ width: 390, height: 844 });
  const servers = page
    .getByRole("navigation", { name: "Main" })
    .getByRole("link", { name: "Servers" });
  await expect(servers).toBeHidden();
  await page.getByRole("button", { name: "Menu" }).click();
  await servers.click();
  await expect(
    page.getByRole("heading", { name: "Servers", level: 1 }),
  ).toBeVisible();
  await expect(servers).toBeHidden();
});

test("squares move behind the sign-in, but not for people who want less motion", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  await page.context().clearCookies();
  const squares = () =>
    page.locator("canvas").evaluate((it: HTMLCanvasElement) => it.toDataURL());

  await page.goto(`${podnest.url}/sign-in`);
  const first = await squares();
  await expect.poll(squares).not.toBe(first);

  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.reload();
  await expect(page.getByLabel("Password", { exact: true })).toBeVisible();
  const still = await squares();
  await page.waitForTimeout(1500);
  expect(await squares()).toBe(still);
});

test("on a phone, the chosen tab is in view", async ({ page, podnest }) => {
  await setUp(page, podnest);
  await openSettings(page, "Teams");
  await page
    .getByRole("main")
    .getByRole("link", { name: "Ada" })
    .first()
    .click();
  await page
    .getByRole("main")
    .getByRole("link", { name: "Settings", exact: true })
    .click();
  await page.setViewportSize({ width: 390, height: 844 });
  await page.reload();
  const chosen = page
    .getByRole("main")
    .getByRole("link", { name: "Settings", exact: true });
  await expect(chosen).toHaveAttribute("aria-current", "page");
  await expect(chosen).toBeInViewport({ ratio: 1 });
});
