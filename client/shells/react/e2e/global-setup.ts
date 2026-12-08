import { chromium } from "@playwright/test"

// Warm the Vite dev server before the tests run. On first load, Vite discovers
// and optimizes dependencies lazily and reloads the page — which shows up as a
// transient "Failed to fetch dynamically imported module" / a Stats screen that
// never renders for whichever test happens to be first. Here we log in and visit
// the heavy routes (Stats includes recharts, plus Dashboard) so that discovery
// and any reload happen before the measured tests. Retries ride out a reload.
export default async function globalSetup() {
  const baseURL = process.env.ANJUMAN_BASE_URL ?? "http://localhost:5173"
  const browser = await chromium.launch({
    executablePath: process.env.CHROMIUM_PATH,
    args: ["--no-sandbox", "--disable-dev-shm-usage"],
  })
  try {
    const page = await browser.newPage()
    for (let attempt = 0; attempt < 3; attempt++) {
      try {
        await page.goto(baseURL, { waitUntil: "load", timeout: 30_000 })
        await page.getByRole("button", { name: "Teacher", exact: true }).click({ timeout: 15_000 })
        await page.getByRole("tab", { name: "Stats" }).click({ timeout: 15_000 })
        await page.getByText("Answer buttons").waitFor({ timeout: 20_000 })
        // Dashboard chunk too.
        await page.getByRole("button", { name: /toggle sidebar/i }).click({ timeout: 5_000 }).catch(() => {})
        await page.getByRole("button", { name: "Dashboard", exact: true }).click({ timeout: 5_000 }).catch(() => {})
        await page.waitForTimeout(1_000)
        break
      } catch {
        await page.waitForTimeout(1_000)
      }
    }
  } finally {
    await browser.close()
  }
}
