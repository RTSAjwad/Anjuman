# Smoke tests (Playwright)

End-to-end smoke tests that drive a **real headless Chromium** so the WASM core
and client-side routing actually execute (a plain HTTP fetch only sees the empty
SPA shell).

## One-time setup

```sh
cd client/shells/react
pnpm run test:e2e:install      # downloads the Chromium build
```

Chromium downloads to `~/.cache/ms-playwright` (not the repo). If your
environment provides its own Chromium (e.g. Nix), point at it instead of
downloading:

```sh
CHROMIUM_PATH="$(which chromium)" pnpm run test:e2e
```

## Run

The stack must be running first:

```sh
nix run .#anjuman              # Postgres + API (:3000) + React shell (:5173)
```

Then, in another shell inside the client dev shell:

```sh
cd client/shells/react
pnpm run test:e2e
```

Base URL overrides: `ANJUMAN_BASE_URL` (default `http://127.0.0.1:5173`).

## What it checks

Uses the dev seed quick-login accounts (`teacher@school1.com/teach123`,
`student@school1.com/stud123`). Each test:

- logs in,
- walks the Stats tab (period toggle), the Dashboard, and the deck "Manage"
  dialog (teacher) / the Stats tab + Dashboard nav gating (student),
- screenshots each step to `e2e/artifacts/*.png`,
- **fails** on any uncaught JS/WASM error, `console.error`, or API `5xx`.

Artifacts (`artifacts/`, `playwright-report/`, `test-results/`) are gitignored.
Open the HTML report with `pnpm exec playwright show-report e2e/playwright-report`.
