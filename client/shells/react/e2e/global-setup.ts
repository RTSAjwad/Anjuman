import { chromium } from "@playwright/test"

// Warm the Vite dev server before the tests run. On the first real browser load,
// Vite may discover un-prebundled deps and reload the page — which surfaces as a
// transient "Failed to fetch dynamically imported module: entry.client.tsx"
// error. Doing one throwaway load here absorbs that reload so the measured tests
// see a stable server.
export default async function globalSetup() {
  const baseURL = process.env.ANJUMAN_BASE_URL ?? "http://localhost:5173"
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_PATH,
    args: ["--no-sandbox", "--disable-dev-shm-usage"],
  })
  try {
    const page = await browser.newPage()
    await page.goto(baseURL, { waitUntil: "load", timeout: 30_000 }).catch(() => {})
    // Give Vite a moment to finish optimizing + reloading.
    await page.waitForTimeout(4_000)
  } finally {
    await browser.close()
  }
}
