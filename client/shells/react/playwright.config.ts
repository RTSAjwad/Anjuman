import { defineConfig } from "@playwright/test"

// Smoke-test harness for the React shell. Drives a real (headless) Chromium so
// the WASM core + client-side routing actually execute — unlike a plain HTTP
// fetch, which would only see the empty SPA shell.
//
// Prereqs:
//   pnpm run test:e2e:install     # one-time: download the Chromium build
//   nix run .#anjuman             # stack up on 127.0.0.1:5173 (+ :3000)
//
// Then: pnpm run test:e2e
//
// Env:
//   ANJUMAN_BASE_URL   default http://127.0.0.1:5173
//   CHROMIUM_PATH      override the browser binary (e.g. a Nix-provided chromium)

const baseURL = process.env.ANJUMAN_BASE_URL ?? "http://localhost:5173"
const chromiumPath = process.env.CHROMIUM_PATH

export default defineConfig({
  testDir: "./e2e",
  outputDir: "./e2e/test-results",
  globalSetup: "./e2e/global-setup.ts",
  timeout: 60_000,
  expect: { timeout: 15_000 },
  fullyParallel: false,
  workers: 1,
  retries: 0,
  reporter: [
    ["list"],
    ["html", { open: "never", outputFolder: "./e2e/playwright-report" }],
  ],
  use: {
    baseURL,
    headless: true,
    screenshot: "only-on-failure",
    trace: "retain-on-failure",
    video: "off",
  },
  projects: [
    {
      name: "chromium",
      use: {
        browserName: "chromium",
        viewport: { width: 1440, height: 900 },
        launchOptions: {
          args: ["--no-sandbox", "--disable-dev-shm-usage"],
          ...(chromiumPath ? { executablePath: chromiumPath } : {}),
        },
      },
    },
  ],
})
