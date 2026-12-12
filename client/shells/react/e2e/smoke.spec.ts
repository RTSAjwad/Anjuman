import { test, expect, type Page, type TestInfo, type APIRequestContext } from "@playwright/test"
import { mkdirSync } from "node:fs"
import { resolve } from "node:path"

// Smoke tests for the statistics / analytics surfaces. Each test logs in with a
// dev seed account (quick-login buttons), walks a screen, screenshots it, and
// fails on any uncaught JS error, WASM panic, or API 5xx.
//
// Screenshots land in e2e/artifacts/*.png for inspection.

const ARTIFACTS = resolve("e2e/artifacts")
const API = "http://127.0.0.1:3000"

// Console errors that are environmental noise, not app bugs.
const IGNORE_CONSOLE = [
  /Download the React DevTools/i,
  /favicon/i,
  /Failed to load resource.*favicon/i,
]

type Collected = { console: string[]; pageErrors: string[]; serverErrors: string[] }

function track(page: Page): Collected {
  const c: Collected = { console: [], pageErrors: [], serverErrors: [] }
  page.on("console", (m) => {
    if (m.type() !== "error") return
    const text = m.text()
    if (IGNORE_CONSOLE.some((re) => re.test(text))) return
    c.console.push(text)
  })
  page.on("pageerror", (e) => c.pageErrors.push(e.message))
  page.on("response", (r) => {
    // The API lives on :3000 (cross-origin from the Vite dev server).
    if (r.status() >= 500 && r.url().includes(":3000")) {
      c.serverErrors.push(`${r.status()} ${r.request().method()} ${r.url()}`)
    }
  })
  return c
}

async function loginAs(page: Page, who: "Teacher" | "Admin" | "Student") {
  await page.goto("/")
  await page.getByRole("button", { name: who, exact: true }).click()
  // The Decks screen (with its Decks/Stats tabs) only renders once authenticated.
  await expect(page.getByRole("tab", { name: "Stats" })).toBeVisible({ timeout: 20_000 })
}

/** API login for test fixtures that need a bearer token without the UI. */
async function apiLogin(request: APIRequestContext, email: string, password: string): Promise<string> {
  const res = await request.post(`${API}/auth/login`, { data: { email, password } })
  expect(res.ok(), `login ${email}`).toBeTruthy()
  return ((await res.json()) as { token: string }).token
}

/** Open the sidebar if collapsed, then click the named nav item. */
async function openNav(page: Page, name: string) {
  const target = page.getByRole("button", { name, exact: true })
  if ((await target.count()) === 0 || !(await target.first().isVisible())) {
    await page.getByRole("button", { name: /toggle sidebar/i }).click()
  }
  await page.getByRole("button", { name, exact: true }).click()
}

async function shot(page: Page, name: string) {
  mkdirSync(ARTIFACTS, { recursive: true })
  await page.screenshot({ path: resolve(ARTIFACTS, `${name}.png`), fullPage: true })
}

async function assertClean(info: TestInfo, c: Collected) {
  await info.attach("console-errors", { body: JSON.stringify(c.console, null, 2), contentType: "application/json" })
  await info.attach("server-errors", { body: JSON.stringify(c.serverErrors, null, 2), contentType: "application/json" })
  expect(c.pageErrors, `uncaught JS/WASM errors:\n${c.pageErrors.join("\n")}`).toEqual([])
  expect(c.serverErrors, `API 5xx responses:\n${c.serverErrors.join("\n")}`).toEqual([])
  expect(c.console, `console errors:\n${c.console.join("\n")}`).toEqual([])
}

test("teacher: stats + dashboard + deck-manage render cleanly", async ({ page }, info) => {
  const errs = track(page)
  await loginAs(page, "Teacher")

  // --- Stats tab ---
  await page.getByRole("tab", { name: "Stats" }).click()
  await expect(page.getByText("Answer buttons")).toBeVisible()
  // Today card: text summary (studied-today line, or the empty state).
  await expect(page.getByText(/Studied \d+ cards? in|No cards studied today/)).toBeVisible()
  await expect(page.getByText("Days studied", { exact: true })).toBeVisible()
  await expect(page.getByText("Hourly breakdown")).toBeVisible()
  await expect(page.getByText("Calendar", { exact: true })).toBeVisible()
  await expect(page.getByRole("button", { name: "Previous year" })).toBeVisible()
  await expect(page.getByRole("button", { name: "Next year" })).toBeVisible()

  // Split distribution cards + empty placeholders for the pending cards.
  await expect(page.getByText("Intervals", { exact: true })).toBeVisible()
  await expect(page.getByText("Stability", { exact: true })).toBeVisible()
  await expect(page.getByText("Difficulty", { exact: true })).toBeVisible()
  await expect(page.getByText("Future due", { exact: true })).toBeVisible()
  await expect(page.getByText("Card retrievability", { exact: true })).toBeVisible()

  // Future due card: footer stats + backlog toggle, and range switching works.
  const futureDueCard = page
    .locator('[data-slot="card"]')
    .filter({ has: page.getByText("Future due", { exact: true }) })
  await expect(futureDueCard.getByText("Daily load", { exact: true })).toBeVisible()
  await expect(futureDueCard.getByText("Due tomorrow", { exact: true })).toBeVisible()
  await expect(futureDueCard.getByRole("button", { name: "Backlog", exact: true })).toBeVisible()
  await futureDueCard.getByRole("button", { name: "3M", exact: true }).click()
  await futureDueCard.getByRole("button", { name: "1Y", exact: true }).click()
  await futureDueCard.getByRole("button", { name: "1M", exact: true }).click()

  // Added card: Total + Average footer, and range switching.
  const addedCard = page
    .locator('[data-slot="card"]')
    .filter({ has: page.getByText("Added", { exact: true }) })
  await expect(addedCard.getByText("Total", { exact: true })).toBeVisible()
  await expect(addedCard.getByText("Average", { exact: true })).toBeVisible()
  await addedCard.getByRole("button", { name: "3M", exact: true }).click()
  await addedCard.getByRole("button", { name: "1Y", exact: true }).click()
  await addedCard.getByRole("button", { name: "All", exact: true }).click()
  await addedCard.getByRole("button", { name: "1M", exact: true }).click()

  // Card retrievability: histogram footer.
  const retrievabilityCard = page
    .locator('[data-slot="card"]')
    .filter({ has: page.getByText("Card retrievability", { exact: true }) })
  await expect(retrievabilityCard.getByText("Average retrievability", { exact: true })).toBeVisible()
  await expect(retrievabilityCard.getByText("Estimated total knowledge", { exact: true })).toBeVisible()

  // Retention table: caption, rows, mode pills, and the ? help tooltip.
  const retentionCard = page
    .locator('[data-slot="card"]')
    .filter({ has: page.getByText("Retention", { exact: true }) })
  await expect(
    retentionCard.getByText("Pass rate of cards with an interval ≥ 1 day."),
  ).toBeVisible()
  await expect(retentionCard.getByText("Today", { exact: true })).toBeVisible()
  await retentionCard.getByRole("button", { name: "Young", exact: true }).click()
  await retentionCard.getByRole("button", { name: "Mature", exact: true }).click()
  await retentionCard.getByRole("button", { name: "All", exact: true }).click()
  const retentionHelp = retentionCard.getByRole("button", { name: "About retention" })
  await retentionHelp.hover()
  await expect(page.getByText(/If you are using FSRS/)).toBeVisible()
  await page.mouse.move(0, 0)

  // Calendar hover: a day with reviews shows the date + count tooltip.
  const reviewCell = page.locator('[data-count]:not([data-count="0"])').first()
  await reviewCell.scrollIntoViewIfNeeded()
  await reviewCell.hover()
  await expect(page.locator("[data-calendar-tooltip]")).toBeVisible()
  await page.mouse.move(0, 0)
  await shot(page, "teacher-stats")

  const cardOf = (title: string) =>
    page.locator('[data-slot="card"]').filter({ has: page.getByText(title, { exact: true }) })

  // Answer buttons: switch its range to 3M.
  const answerCard = cardOf("Answer buttons")
  await answerCard.getByRole("button", { name: "3M", exact: true }).click()
  await expect(page.getByText("Answer buttons")).toBeVisible()
  await shot(page, "teacher-stats-3m")

  // Reviews card: reviews<->time toggle + 1Y.
  const reviewsCard = cardOf("Reviews")
  await reviewsCard.getByRole("button", { name: "Time", exact: true }).click()
  await expect(page.getByText("Days studied", { exact: true })).toBeVisible()
  await shot(page, "teacher-stats-time")
  await reviewsCard.getByRole("button", { name: "1Y", exact: true }).click()
  await page.waitForTimeout(400)
  await shot(page, "teacher-stats-1y")

  // Hourly breakdown: switch to 3M.
  const hourlyCard = cardOf("Hourly breakdown")
  await hourlyCard.getByRole("button", { name: "3M", exact: true }).click()
  await page.waitForTimeout(400)
  await shot(page, "teacher-stats-hours-3m")

  // --- Dashboard ---
  await openNav(page, "Dashboard")
  await expect(page.getByText("Needs attention", { exact: true })).toBeVisible()

  // Seeded by `seed-smoke`: Charlie (inactive_7d) and Dana (low_retention) in
  // class "Biology 101". Assert both reason labels render and the class shows a
  // non-zero retention figure. (Avoid exact global counts — the dev DB may hold
  // unrelated manual data.)
  const attentionCard = page
    .locator('[data-slot="card"]')
    .filter({ has: page.getByText("Needs attention", { exact: true }) })
  const bioAttention = attentionCard.locator("tr").filter({ hasText: "Biology 101" })
  await expect(bioAttention.getByText("Inactive 7+ days")).toBeVisible()
  await expect(bioAttention.getByText("Low retention")).toBeVisible()

  const bioClassRow = page
    .locator('[data-slot="card"]')
    .filter({ has: page.getByText("Classes", { exact: true }) })
    .locator("li")
    .filter({ hasText: "Biology 101" })
  await expect(bioClassRow.getByText(/\d+ students/)).toBeVisible()
  await expect(bioClassRow.getByText(/%/)).toBeVisible()

  await shot(page, "teacher-dashboard")

  // Drill into the first class if any are listed.
  const classRows = page.locator("main button:has-text('students')")
  if ((await classRows.count()) > 0) {
    await classRows.first().click()
    await page.waitForTimeout(500)
    await shot(page, "teacher-class-analytics")
  }

  // --- Deck manage dialog ---
  await openNav(page, "Decks")

  // Import deck affordance (teachers/admins): visible, and opens the dialog.
  await expect(page.getByRole("button", { name: "Import deck" })).toBeVisible()
  await page.getByRole("button", { name: "Import deck" }).click()
  await expect(page.getByRole("heading", { name: "Import deck" })).toBeVisible()
  await expect(page.getByText(/Maximum upload size is 512 MiB/)).toBeVisible()
  await shot(page, "teacher-import-deck")
  await page.getByRole("button", { name: "Cancel", exact: true }).click()
  await expect(page.getByRole("heading", { name: "Import deck" })).toHaveCount(0)

  const actions = page.locator('button[aria-label^="Actions for "]')
  await expect(actions.first()).toBeVisible()
  await actions.first().click()
  await page.getByRole("menuitem", { name: "Manage" }).click()
  await expect(page.getByRole("heading", { name: "Manage deck" })).toBeVisible()
  await shot(page, "teacher-deck-manage")

  await assertClean(info, errs)
})

test("student: own stats work; dashboard nav hidden", async ({ page }, info) => {
  const errs = track(page)
  await loginAs(page, "Student")

  // Students cannot author decks, so the Import deck affordance is hidden.
  await expect(page.getByRole("button", { name: "Import deck" })).toHaveCount(0)

  await page.getByRole("tab", { name: "Stats" }).click()
  await expect(page.getByText("Answer buttons")).toBeVisible()
  await shot(page, "student-stats")

  // Study card frame: the core renders the sandboxed document; the shell hosts
  // it and bridges the narrow pycmd channel.
  await openNav(page, "Decks")
  await page.getByRole("tab", { name: "Decks" }).click()
  await page.getByRole("button", { name: "Biology 101", exact: true }).first().click()
  const cardFrame = page.locator('iframe[title="Study card"]')
  // The card-canvas colour lives on the host wrapper (the iframe element itself
  // is transparent); assert the wrapper's background.
  const cardHost = page.locator('[data-slot="study-card-host"]')
  await expect(cardFrame).toBeVisible({ timeout: 20_000 })
  await expect(cardFrame).toHaveAttribute("sandbox", /allow-scripts/)
  await expect(cardFrame).toHaveAttribute("srcdoc", /<html/i)
  // Double-buffered: only the rendered frame carries the "Study card" title; the
  // incoming one is titled differently. Assert exactly one active frame.
  await expect(page.locator('iframe[title="Study card"]')).toHaveCount(1)
  const cardBody = page.frameLocator('iframe[title="Study card"]').locator("body")
  await expect(cardBody).toContainText(/\S/)

  // The bottom bar keeps a constant height across the question/answer sides
  // (four rating buttons + interval labels are taller than one "Show answer").
  const studyFooter = page.locator("[data-study-footer]")
  await expect(studyFooter).toBeVisible()
  const questionFooterHeight = (await studyFooter.boundingBox())!.height

  // Audio: the frame opts into autoplay, and the actions menu exposes "Replay
  // audio" (R) which signals the server-owned document over the postMessage
  // bridge. The seeded cards have no sound, so this is a no-op playback — it
  // asserts the wiring (and shortcut hints), not the audio itself.
  await expect(cardFrame).toHaveAttribute("allow", /autoplay/)
  await page.getByRole("button", { name: "Card actions" }).click()
  const replayItem = page.getByRole("menuitem", { name: /Replay audio/ })
  await expect(replayItem).toBeVisible()
  await expect(replayItem.locator('[data-slot="dropdown-menu-shortcut"]')).toHaveText("R")
  const buryItem = page.getByRole("menuitem", { name: /Bury Card/ })
  await expect(buryItem.locator('[data-slot="dropdown-menu-shortcut"]')).toHaveText("-")
  await replayItem.click()
  await page.keyboard.press("r")

  // Reveal via the Anki keyboard shortcut with focus *inside* the card iframe:
  // the sandbox shim forwards Space to the host, which requests the back side.
  // Without that forwarding the key is swallowed by the frame. (Rating keys 1-4
  // work the same way but aren't pressed here, to avoid consuming the shared
  // student's due cards.)
  await cardBody.click()
  await page.keyboard.press("Space")
  await expect(page.getByRole("button", { name: "Again", exact: true })).toBeVisible()
  const answerFooterHeight = (await studyFooter.boundingBox())!.height
  expect(answerFooterHeight, "footer height is stable across sides").toBe(questionFooterHeight)
  await expect(cardBody).toContainText(/\S/)
  await shot(page, "student-study")

  // Dark mode: with the theme on "Automatic" (the default), the browser's dark
  // color scheme resolves to night, the shell re-requests, and the core applies
  // Anki's night base to the frame (`body.nightMode` + the #2c2c2c canvas).
  await expect(cardFrame).not.toHaveAttribute("srcdoc", /body\.nightMode/)
  await page.emulateMedia({ colorScheme: "dark" })
  await expect(cardFrame).toHaveAttribute("srcdoc", /body\.nightMode/)
  await expect(cardFrame).toHaveAttribute("srcdoc", /#2c2c2c/)
  // The host wrapper's pre-paint canvas matches the card's night base, so the
  // not-ready state (same colour) never flashes the app background.
  await expect(cardHost).toHaveCSS("background-color", "rgb(44, 44, 44)")
  await shot(page, "student-study-dark")

  // Card dark style: AnkiDroid uses `night_mode` and a black canvas. Switch it
  // in Preferences and confirm the frame + pre-paint colour follow.
  const account = page.getByRole("button", { name: /Charlie Smith/ })
  if ((await account.count()) === 0 || !(await account.first().isVisible())) {
    await page.getByRole("button", { name: /toggle sidebar/i }).click()
  }
  await account.click()
  await page.getByRole("menuitem", { name: "Preferences" }).click()
  const prefs = page.getByRole("dialog")
  await expect(prefs.getByRole("heading", { name: "Preferences" })).toBeVisible()
  await prefs.getByRole("button", { name: "AnkiDroid", exact: true }).click()
  // "Fade in new card" toggles the iframe's opacity transition (default off).
  const fadeSwitch = prefs.getByRole("switch", { name: "Fade in new card" })
  await fadeSwitch.click()
  await expect(cardFrame).toHaveCSS("transition-duration", "0.15s")
  await fadeSwitch.click()
  await expect(cardFrame).toHaveCSS("transition-duration", "0s")
  await page.keyboard.press("Escape")
  await expect(prefs).toBeHidden()
  await expect(cardFrame).toHaveAttribute(
    "srcdoc",
    /body\.night_mode\s*\{\s*background-color:\s*#000\b/,
  )
  await expect(cardHost).toHaveCSS("background-color", "rgb(0, 0, 0)")
  await shot(page, "student-study-ankidroid")

  // AnkiDroid "Dark" variant is selectable from the theme switcher and swaps the
  // canvas to #303030 (adds `ankidroid_dark_mode`).
  await page.getByRole("button", { name: "Theme", exact: true }).click()
  await page.getByRole("menuitemradio", { name: "AnkiDroid dark" }).click()
  await expect(cardFrame).toHaveAttribute("srcdoc", /ankidroid_dark_mode/)
  await expect(cardFrame).toHaveAttribute("srcdoc", /background-color:\s*#303030/)
  await expect(cardHost).toHaveCSS("background-color", "rgb(48, 48, 48)")
  await shot(page, "student-study-ankidroid-dark")

  // Anjuman (blend with the app chrome): the server emits the chrome-palette base
  // (same class set as Anki, oklch canvas) and the frame matches exactly.
  await page.getByRole("button", { name: "Theme", exact: true }).click()
  await page.getByRole("menuitemradio", { name: "Anjuman", exact: true }).click()
  await expect(cardFrame).toHaveAttribute("srcdoc", /body\.nightMode/)
  await expect(cardFrame).toHaveAttribute("srcdoc", /--canvas:\s*oklch\(0\.145 0 0\)/)
  await expect(cardFrame).toHaveAttribute("srcdoc", /background-color:\s*var\(--canvas\)/)
  await expect(cardFrame).not.toHaveAttribute("srcdoc", /ankidroid_dark_mode/)
  await shot(page, "student-study-anjuman")

  // The Dashboard nav item is gated on can_view_dashboard (teacher/admin only).
  const target = page.getByRole("button", { name: "Dashboard", exact: true })
  if ((await target.count()) === 0 || !(await target.first().isVisible())) {
    await page.getByRole("button", { name: /toggle sidebar/i }).click()
  }
  await expect(page.getByRole("button", { name: "Dashboard", exact: true })).toHaveCount(0)

  await assertClean(info, errs)
})

test("browser: columns + inspector + pagination", async ({ page }, info) => {
  const errs = track(page)
  await loginAs(page, "Teacher")
  await openNav(page, "Browser")
  await expect(page.locator('[data-browser-loading="false"]')).toBeVisible()

  // Cards table: the rich column set is back (front preview + metadata).
  for (const name of [
    "Card",
    "Deck",
    "Note type",
    "Card type",
    "Sort field",
    "Tags",
    "State",
    "Due",
    "Position",
    "Status",
    "Flag",
  ]) {
    await expect(page.getByRole("columnheader", { name, exact: true })).toBeVisible()
  }

  // Pagination/footer is present (pinned below the table area). Anchor the
  // regex so a note's *content* mentioning "… cards" can't satisfy it.
  await expect(page.getByText(/^\d+ cards$/)).toBeVisible()

  // Selecting a row shows the card inspector (preview + scheduling) and the note
  // fields/tags editor.
  await page.locator("tbody tr").first().click()
  await expect(page.getByRole("heading", { name: "Card", exact: true })).toBeVisible()
  await expect(page.getByRole("heading", { name: "Note Details", exact: true })).toBeVisible()
  await shot(page, "teacher-browser-cards")

  // Notes tab: its columns and inspector work too.
  await page.getByRole("tab", { name: "Notes", exact: true }).click()
  await expect(page.locator('[data-browser-loading="false"]')).toBeVisible()
  await expect(page.getByRole("columnheader", { name: "Cards", exact: true })).toBeVisible()
  await expect(page.getByRole("columnheader", { name: "Tags", exact: true })).toBeVisible()
  await page.locator("tbody tr").first().click()
  await expect(page.getByRole("heading", { name: "Note Details", exact: true })).toBeVisible()
  await shot(page, "teacher-browser-notes")

  await assertClean(info, errs)
})

test("admin: browser is empty without deck access", async ({ page }, info) => {
  const errs = track(page)
  await loginAs(page, "Admin")
  await openNav(page, "Browser")
  await expect(page.locator('[data-browser-loading="false"]')).toBeVisible()

  // The admin has no owner/collaborator/class grant on the fixture decks, so the
  // card browser must not leak cards (only /notes used to be scoped).
  await expect(page.getByText("0 cards")).toBeVisible()
  await expect(page.getByText("No results.")).toBeVisible()

  // Notes follow the same access rule.
  await page.getByRole("tab", { name: "Notes", exact: true }).click()
  await expect(page.locator('[data-browser-loading="false"]')).toBeVisible()
  await expect(page.getByText("0 notes")).toBeVisible()
  await expect(page.getByText("No results.")).toBeVisible()

  await shot(page, "admin-browser-empty")
  await assertClean(info, errs)
})

test("collaborator on a parent deck sees the subdeck in decks + browser", async ({ page, request }, info) => {
  const errs = track(page)
  const suffix = Date.now().toString(36)
  const collabEmail = `collab-smoke-${suffix}@school1.com`
  const parentTitle = `Smoke Parent ${suffix}`
  const childTitle = `Smoke Child ${suffix}`
  const childFront = `Smoke subdeck card ${suffix}`

  async function apiLogin(email: string, password: string): Promise<string> {
    const res = await request.post(`${API}/auth/login`, { data: { email, password } })
    expect(res.ok(), `login ${email}`).toBeTruthy()
    return ((await res.json()) as { token: string }).token
  }

  const adminToken = await apiLogin("admin@school1.com", "admin123")
  const ownerToken = await apiLogin("teacher@school1.com", "teach123")

  // A fresh teacher collaborator. POST /users is admin-only; use the admin
  // bearer and the admin's own school (school 1).
  const userRes = await request.post(`${API}/users`, {
    headers: { Authorization: `Bearer ${adminToken}` },
    data: {
      school_id: 1,
      email: collabEmail,
      password: "teach123",
      role: "teacher",
      first_name: "Collab",
      last_name: "Smoke",
    },
  })
  expect(userRes.ok(), "create collaborator").toBeTruthy()
  const collabId = ((await userRes.json()) as { id: number }).id

  let parentId: number | null = null
  try {
    // Alice owns a parent deck; the child deck holds one card/note. The parent
    // (not the child) is shared with the collaborator.
    const parentRes = await request.post(`${API}/decks`, {
      headers: { Authorization: `Bearer ${ownerToken}` },
      data: { title: parentTitle, description: null, parent_id: null },
    })
    expect(parentRes.ok(), "create parent deck").toBeTruthy()
    parentId = ((await parentRes.json()) as { id: number }).id

    const childRes = await request.post(`${API}/decks`, {
      headers: { Authorization: `Bearer ${ownerToken}` },
      data: { title: childTitle, description: null, parent_id: parentId },
    })
    expect(childRes.ok(), "create child deck").toBeTruthy()
    const childId = ((await childRes.json()) as { id: number }).id

    const noteRes = await request.post(`${API}/notes`, {
      headers: { Authorization: `Bearer ${ownerToken}` },
      data: {
        note_type_id: 1,
        deck_id: childId,
        fields: { Front: childFront, Back: "answer" },
        tags: [],
      },
    })
    expect(noteRes.ok(), "create subdeck note").toBeTruthy()

    const shareRes = await request.post(`${API}/decks/${parentId}/share`, {
      headers: { Authorization: `Bearer ${ownerToken}` },
      data: { user_id: collabId },
    })
    expect(shareRes.ok(), "share parent deck").toBeTruthy()

    // --- UI: the collaborator signs in with the form (no quick-login button). ---
    await page.goto("/")
    await page.getByLabel("Email").fill(collabEmail)
    await page.getByLabel("Password").fill("teach123")
    await page.getByRole("button", { name: "Sign in", exact: true }).click()
    await expect(page.getByRole("tab", { name: "Stats" })).toBeVisible({ timeout: 20_000 })

    // Deck list: the child is listed under the parent and studyable (a button).
    const parentRow = page.getByRole("treeitem").filter({ hasText: parentTitle })
    await expect(parentRow).toBeVisible()
    await parentRow.locator("button").first().click()
    await expect(page.getByRole("button", { name: childTitle, exact: true })).toBeVisible()
    await shot(page, "collaborator-subdeck-decks")

    // Browser: the subdeck's card and note are visible to the collaborator.
    await openNav(page, "Browser")
    await expect(page.locator('[data-browser-loading="false"]')).toBeVisible()
    await expect(page.getByText(childFront).first()).toBeVisible()
    await shot(page, "collaborator-subdeck-cards")

    await page.getByRole("tab", { name: "Notes", exact: true }).click()
    await expect(page.locator('[data-browser-loading="false"]')).toBeVisible()
    await expect(page.getByText(childFront).first()).toBeVisible()
  } finally {
    // Cleanup the fixture rows so the shared dev DB stays tidy.
    if (parentId !== null) {
      await request
        .delete(`${API}/decks/${parentId}?cascade=true`, {
          headers: { Authorization: `Bearer ${ownerToken}` },
        })
        .catch(() => {})
    }
    await request
      .delete(`${API}/users/${collabId}`, {
        headers: { Authorization: `Bearer ${adminToken}` },
      })
      .catch(() => {})
  }

  await assertClean(info, errs)
})

test("deck counts: exhausting one deck's new limit leaves another deck's new cards", async ({ request }) => {
  const suffix = Date.now().toString(36)
  const token = await apiLogin(request, "teacher@school1.com", "teach123")
  const auth = { Authorization: `Bearer ${token}` }

  // A preset allowing exactly one new card/day, shared by both decks, so the
  // "exhausted" state is reached with a single review (deterministic, and
  // independent of the local imported decks or the time of day).
  const presetRes = await request.post(`${API}/deck-options`, {
    headers: auth,
    data: { name: `Per-deck cap ${suffix}`, new_per_day: 1 },
  })
  expect(presetRes.ok(), "create preset").toBeTruthy()
  const presetId = ((await presetRes.json()) as { id: number }).id

  let deckA: number | null = null
  let deckB: number | null = null
  try {
    async function createDeck(title: string): Promise<number> {
      const res = await request.post(`${API}/decks`, {
        headers: auth,
        data: { title, description: null, parent_id: null },
      })
      expect(res.ok(), `create deck ${title}`).toBeTruthy()
      const id = ((await res.json()) as { id: number }).id

      const opt = await request.patch(`${API}/decks/${id}/options`, {
        headers: auth,
        data: { options_id: presetId },
      })
      expect(opt.ok(), `assign preset to ${title}`).toBeTruthy()

      const note = await request.post(`${API}/notes`, {
        headers: auth,
        data: {
          note_type_id: 1,
          deck_id: id,
          fields: { Front: `${title} front`, Back: "answer" },
          tags: [],
        },
      })
      expect(note.ok(), `add a card to ${title}`).toBeTruthy()
      return id
    }

    const a = await createDeck(`Cap A ${suffix}`)
    deckA = a
    const b = await createDeck(`Cap B ${suffix}`)
    deckB = b

    // Study deck A's only new card: this fills A's one-new-per-day budget. Before
    // the fix this also spent the *global* budget, zeroing every other deck.
    const start = (await (await request.get(`${API}/decks/${a}/study`, { headers: auth })).json()) as {
      next_card: { card_id: number } | null
    }
    expect(start.next_card, "deck A has a new card to study").not.toBeNull()
    const advance = await request.post(`${API}/decks/${a}/study`, {
      headers: auth,
      data: { card_id: start.next_card!.card_id, rating: 3, response_time_ms: null },
    })
    expect(advance.ok(), "grade deck A's card").toBeTruthy()

    // Deck B must be unaffected: non-zero new count in both endpoints...
    const decks = (await (await request.get(`${API}/decks`, { headers: auth })).json()) as Array<{
      id: number
      new_count: number | null
      studyable: boolean
    }>
    const bDeck = decks.find((d) => d.id === b)
    expect(bDeck, "deck B in /decks").toBeTruthy()
    expect(bDeck!.new_count ?? 0, "deck B new_count from /decks").toBeGreaterThan(0)
    expect(bDeck!.studyable, "deck B is studyable").toBe(true)

    const counts = (await (await request.get(`${API}/decks/counts`, { headers: auth })).json()) as {
      decks: Array<{ deck_id: number; new_count: number }>
    }
    const bCount = counts.decks.find((d) => d.deck_id === b)
    expect(bCount, "deck B in /decks/counts").toBeTruthy()
    expect(bCount!.new_count, "deck B new_count from /decks/counts").toBeGreaterThan(0)

    // ...and it still yields a card to study.
    const bStart = (await (await request.get(`${API}/decks/${b}/study`, { headers: auth })).json()) as {
      next_card: unknown
    }
    expect(bStart.next_card, "deck B still yields a new card").not.toBeNull()
  } finally {
    for (const id of [deckA, deckB]) {
      if (id !== null) {
        await request.delete(`${API}/decks/${id}?cascade=true`, { headers: auth }).catch(() => {})
      }
    }
    await request.delete(`${API}/deck-options/${presetId}`, { headers: auth }).catch(() => {})
  }
})

test("card templates match Anki's DOM classes in dark mode", async ({ request }) => {
  const suffix = Date.now().toString(36)
  const token = await apiLogin(request, "teacher@school1.com", "teach123")
  const auth = { Authorization: `Bearer ${token}` }

  let deckId: number | null = null
  try {
    // A fresh deck + a note on "Basic (and reversed)" (note type 2), which has
    // two templates: ord 0 ("Card 1") and ord 1 ("Card 2"). `POST /notes`
    // creates one card per template.
    const deckRes = await request.post(`${API}/decks`, {
      headers: auth,
      data: { title: `Two templates ${suffix}`, description: null, parent_id: null },
    })
    expect(deckRes.ok(), "create deck").toBeTruthy()
    deckId = ((await deckRes.json()) as { id: number }).id

    const noteRes = await request.post(`${API}/notes`, {
      headers: auth,
      data: {
        note_type_id: 2,
        deck_id: deckId,
        fields: { Front: `Second template ${suffix}`, Back: "answer" },
        tags: [],
      },
    })
    expect(noteRes.ok(), "create two-template note").toBeTruthy()
    const note = (await noteRes.json()) as { cards: Array<{ id: number; template_name: string }> }
    expect(note.cards.length, "note type 2 generates two cards").toBe(2)

    const first = note.cards.find((c) => c.template_name === "Card 1")
    const second = note.cards.find((c) => c.template_name === "Card 2")
    expect(first, "first-template card").toBeTruthy()
    expect(second, "second-template card").toBeTruthy()

    // Anki puts `card card{N}` (1-based) on `<body>` and renders the side inside
    // `<div id="qa">` with no `.card` content wrapper. Night adds `nightMode`.
    const secondFrameRes = await request.get(`${API}/cards/${second!.id}/frame?side=front&night=true`, {
      headers: auth,
    })
    expect(secondFrameRes.ok(), "render second-template frame").toBeTruthy()
    const secondFrame = (await secondFrameRes.json()) as { srcdoc: string }
    expect(secondFrame.srcdoc, "ord-1 body is card card2").toContain(
      '<body class="card card2 nightMode night_mode">',
    )
    expect(secondFrame.srcdoc, "content lives in #qa").toContain('<div id="qa">')
    expect(secondFrame.srcdoc, "no .card content wrapper").not.toContain('<div class="card')
    expect(secondFrame.srcdoc, "note-type styling injected").toContain("font-family: arial")

    const firstFrameRes = await request.get(`${API}/cards/${first!.id}/frame?side=front&night=true`, {
      headers: auth,
    })
    expect(firstFrameRes.ok(), "render first-template frame").toBeTruthy()
    const firstFrame = (await firstFrameRes.json()) as { srcdoc: string }
    expect(firstFrame.srcdoc, "ord-0 body is card card1").toContain(
      '<body class="card card1 nightMode night_mode">',
    )
  } finally {
    if (deckId !== null) {
      await request.delete(`${API}/decks/${deckId}?cascade=true`, { headers: auth }).catch(() => {})
    }
  }
})

test("audio replay button: deck Styling overrides Anki's base", async ({ request }) => {
  // No `POST /media`, and audio only arrives via `.apkg` import, so a real
  // `[sound:]` button can't be rendered CI-safely. Lock the observable theming
  // contract instead: Anki's reviewer.scss base is injected, and a deck's own
  // `.replay-button svg path { … }` rule lands after it (so it wins at equal
  // specificity), exactly like Anki.
  const suffix = Date.now().toString(36)
  const token = await apiLogin(request, "teacher@school1.com", "teach123")
  const auth = { Authorization: `Bearer ${token}` }
  const noteTypeId = 2

  // Capture the shared note type's styling so we can restore it afterwards.
  const beforeRes = await request.get(`${API}/note-types/${noteTypeId}`, { headers: auth })
  expect(beforeRes.ok(), "read note type").toBeTruthy()
  const before = (await beforeRes.json()) as { styling: string }

  let deckId: number | null = null
  try {
    const authorRule = ".replay-button svg path { fill: red; }"
    const patchRes = await request.patch(`${API}/note-types/${noteTypeId}`, {
      headers: auth,
      data: { styling: `${before.styling}\n${authorRule}` },
    })
    expect(patchRes.ok(), "patch note type styling").toBeTruthy()

    const deckRes = await request.post(`${API}/decks`, {
      headers: auth,
      data: { title: `Audio css ${suffix}`, description: null, parent_id: null },
    })
    expect(deckRes.ok(), "create deck").toBeTruthy()
    deckId = ((await deckRes.json()) as { id: number }).id

    const noteRes = await request.post(`${API}/notes`, {
      headers: auth,
      data: {
        note_type_id: noteTypeId,
        deck_id: deckId,
        fields: { Front: `Audio css ${suffix}`, Back: "answer" },
        tags: [],
      },
    })
    expect(noteRes.ok(), "create note").toBeTruthy()
    const note = (await noteRes.json()) as { cards: Array<{ id: number }> }
    expect(note.cards.length, "note type generates cards").toBeGreaterThan(0)

    const frameRes = await request.get(
      `${API}/cards/${note.cards[0].id}/frame?side=front&night=false`,
      { headers: auth },
    )
    expect(frameRes.ok(), "render frame").toBeTruthy()
    const { srcdoc } = (await frameRes.json()) as { srcdoc: string }

    // Anki's reviewer.scss base (the real theming hooks) is present.
    expect(srcdoc, "Anki audio circle base injected").toContain(
      ".replay-button svg circle { fill: #fff; stroke: #414141; }",
    )
    expect(srcdoc, "Anki audio path base injected").toContain(
      ".replay-button svg path { fill: #414141; }",
    )
    // The deck's rule comes *after* the base, so it overrides at equal
    // specificity — matching Anki (reviewer.css precedes the card's <style>).
    const baseIdx = srcdoc.indexOf(".replay-button svg path { fill: #414141; }")
    const authorIdx = srcdoc.indexOf(authorRule)
    expect(baseIdx, "base rule present").toBeGreaterThanOrEqual(0)
    expect(authorIdx, "author rule present").toBeGreaterThan(baseIdx)
  } finally {
    if (deckId !== null) {
      await request
        .delete(`${API}/decks/${deckId}?cascade=true`, { headers: auth })
        .catch(() => {})
    }
    // Restore the shared note type's styling.
    await request
      .patch(`${API}/note-types/${noteTypeId}`, { headers: auth, data: { styling: before.styling } })
      .catch(() => {})
  }
})

test("preferences dialog populates from the server and saves", async ({ page }, info) => {
  const errs = track(page)
  await loginAs(page, "Teacher")

  // Open the account menu (sidebar footer) → Preferences.
  await page.getByRole("button", { name: /toggle sidebar/i }).click()
  await page.getByRole("button", { name: /Alice Johnson/ }).click()
  await page.getByRole("menuitem", { name: "Preferences" }).click()

  const dialog = page.getByRole("dialog")
  await expect(dialog.getByRole("heading", { name: "Preferences" })).toBeVisible()

  const learn = dialog.getByLabel("Learn ahead limit (minutes)")
  await expect(dialog.getByLabel("Timezone (IANA name)")).not.toHaveValue("")

  // Toggle a value, save, and confirm the core's echo lands (then restore, so the
  // seeded DB is left unchanged for repeat runs).
  const initial = await learn.inputValue()
  const target = initial === "20" ? "21" : "20"
  await learn.fill(target)
  await dialog.getByRole("button", { name: "Save", exact: true }).click()
  await expect(learn).toHaveValue(target)
  await shot(page, "teacher-preferences")

  await learn.fill(initial)
  await dialog.getByRole("button", { name: "Save", exact: true }).click()
  await expect(learn).toHaveValue(initial)

  await assertClean(info, errs)
})
