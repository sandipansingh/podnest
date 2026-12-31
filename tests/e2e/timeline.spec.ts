import { expect, setUp, test } from "./podnest.ts";

const MINUTE = 60_000;
const MB = 1024 ** 2;

test("the timeline shows a change, and a bad deploy beside its alert", async ({
  page,
  podnest,
}) => {
  await setUp(page, podnest);
  const api = `${podnest.url}/api/v1`;
  const headers = { Origin: podnest.url };
  const get = async (path: string) =>
    (await page.request.get(api + path)).json();
  const post = async (path: string, data: unknown) => {
    const answer = await page.request.post(api + path, { data, headers });
    expect(answer.ok(), await answer.text()).toBe(true);
    return answer.json();
  };
  const team_id = (await get("/me")).teams[0].id;
  const project = await post("/projects", { team_id, name: "Shop" });
  const environment_id = (await get(`/environments?project_id=${project.id}`))
    .items[0].id;
  const app = await post("/services", {
    environment_id,
    kind: "app",
    name: "Web",
    source: { kind: "image", repo: "nginx" },
  });
  await post(`/services/${app.id}/env-vars`, {
    name: "API_KEY",
    value: "hunter2",
    secret: true,
  });
  await post(`/services/${app.id}/deploys`, {});

  // What the server itself says.
  await page.goto(`${podnest.url}/projects/${project.id}/apps/${app.id}`);
  const parts = page.getByRole("navigation", { name: "Parts" });
  await parts.getByRole("link", { name: "Timeline" }).click();
  await expect(page.getByText("Env var created")).toBeVisible();
  await expect(page.getByText("API_KEY")).toBeVisible();
  await expect(page.getByText("Deploy 1 is on its way")).toBeVisible();
  await expect(page.getByText("hunter2")).toHaveCount(0);

  // Running a deploy, watching a site and measuring are the work of `engine`, which does not run here.
  const now = Date.now();
  const empty = { deploy: null, change: null, alert: null };
  const deploy = (id: string, ago: number, number: number, more = {}) => ({
    ...empty,
    id,
    at: now - ago * MINUTE,
    deploy: {
      id,
      number,
      state: "ready",
      live: false,
      trigger: "push",
      commit_message:
        "Search is faster now, also for shops with many thousand products",
      created_at: now - ago * MINUTE - MINUTE,
      live_at: now - ago * MINUTE,
      ...more,
    },
  });
  const change = (id: string, ago: number, more: object) => ({
    ...empty,
    id,
    at: now - ago * MINUTE,
    change: {
      action: "services.change",
      actor_type: "person",
      actor_name: "Ada Lovelace",
      target_type: "service",
      fields: [],
      ...more,
    },
  });
  const alert = (id: string, ago: number, lasted: number) => ({
    ...empty,
    id,
    at: now - ago * MINUTE,
    alert: {
      rule: "site.down",
      about_server: false,
      closed_at: now - (ago - lasted) * MINUTE,
    },
  });
  const items = [
    deploy("dep_5", 20, 16, {
      live: true,
      commit_message: "Go back to the old search",
    }),
    alert("alr_2", 176, 150),
    deploy("dep_4", 180, 15),
    change("evt_4", 200, {
      fields: ["settings.memory_mb", "settings.health_path"],
    }),
    deploy("dep_3", 330, 14, {
      state: "failed",
      live_at: null,
      commit_message: "Try the new builder",
    }),
    change("evt_3", 420, {
      action: "env_vars.change",
      target_type: "env var",
      name: "DATABASE_URL",
      scope: "project",
    }),
    change("evt_2", 900, {
      action: "domains.create",
      target_type: "domain",
      name: "shop.example.com",
      actor_name: "Grace Hopper",
    }),
    alert("alr_1", 1000, 12),
    deploy("dep_2", 1100, 13),
  ];
  await page.route("**/services/*/timeline?*", (route) => {
    const hours = Number(
      new URL(route.request().url()).searchParams.get("hours"),
    );
    const from = now - hours * 60 * MINUTE;
    return route.fulfill({
      json: {
        from,
        to: now,
        more: false,
        deploys: true,
        alerts: true,
        changes: "all",
        items: items.filter((item) => item.at > from),
      },
    });
  });
  await page.route("**/services/*/usage/history?*", (route) => {
    const steps = Array.from({ length: 118 }, (_, at) => {
      const ago = (118 - at) * 12;
      const bad = ago < 178 && ago > 26;
      const cpu_milli = bad
        ? 20
        : 260 + 120 * Math.sin(at / 9) + 40 * Math.sin(at * 2);
      const memory_bytes = (bad ? 60 : 210 + (at % 40)) * MB;
      return {
        at: now - ago * MINUTE,
        cpu_milli,
        cpu_highest_milli: cpu_milli,
        memory_bytes,
        memory_highest_bytes: memory_bytes,
        disk_bytes: 0,
        net_in_bytes: 0,
        net_out_bytes: 0,
      };
    });
    const json = {
      on: true,
      from: now - 1440 * MINUTE,
      to: now,
      step_ms: 12 * MINUTE,
      items: steps,
    };
    return route.fulfill({ json });
  });
  await page.reload();
  await expect(
    page.getByText("4 min after: Deploy 15 went live"),
  ).toBeVisible();
  await expect(page.getByText("Memory, Health check")).toBeVisible();
  await expect(
    page.getByText("DATABASE_URL, for the whole project"),
  ).toBeVisible();
  if (process.env.PICTURES) {
    for (const [width, height] of [
      [1440, 900],
      [1280, 720],
      [390, 844],
    ] as const) {
      await page.setViewportSize({ width, height });
      await page.getByText("Deploy 15 went live", { exact: true }).hover();
      await page.screenshot({
        path: `${process.env.PICTURES}/timeline-${width}.png`,
        fullPage: true,
      });
    }
    await page.setViewportSize({ width: 1440, height: 900 });
  }

  await page.getByRole("button", { name: "Hour" }).click();
  await expect(page.getByText("Deploy 16 went live")).toBeVisible();
  await expect(
    page.getByText("Deploy 15 went live", { exact: true }),
  ).toHaveCount(0);
  await page.getByRole("link", { name: "Open deploy 16" }).focus();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/\/deploys\/dep_5$/);
});
