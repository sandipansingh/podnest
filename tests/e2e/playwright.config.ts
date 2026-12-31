import { defineConfig } from "@playwright/test";

export default defineConfig({
  fullyParallel: true,
  forbidOnly: Boolean(process.env.CI),
  reporter: "list",
  timeout: 60_000,
  use: { trace: "off", screenshot: "only-on-failure" },
  outputDir: "../../target/e2e",
});
