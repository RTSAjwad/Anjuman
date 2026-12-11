# Anki import + one-year simulated school — implementation plan

> **Status:** Phases 0–6 **done**; Phase 7 **core tests done** (parser/mapping,
> renderer, sandbox, seed determinism; Playwright browser tests pending, shell).
> Phase 4 **core runtime done** (shell iframe + browser tests pending). Phase 8
> **core import API done** (`POST /import` + core events/views); shell UI pending.
> **This is a reference plan, not a carve-out.** It is deliberately named outside
> the ignored `docs/client/CARVEOUT_*.md` glob so it stays tracked. **What actually
> shipped** (feature-by-feature, with code locations and commands) is recorded in
> [`../support/anki-parity.md`](../support/anki-parity.md).
>
> **Ownership:** the machinery (parser, migrations, renderer, media, JS sandbox,
> simulator) is **core/server** work (`contracts/`, `server/`, `client/shared/`,
> `server/migrations/`). The **shell** contributes the import UI, iframe
> rendering/night-mode and media display — it consumes core `Event`s/views and
> does not author them.

## 1. Goal

Two linked deliverables, so the statistics/analytics screen can be exercised and
tested against realistic, Anki-parity data:

1. **A general, lossless Anki `.apkg` importer.** Not a one-off for the sample
   deck — it must handle any deck built from Anki's built-in features (content,
   rendering, media, cloze, template CSS/JS). Secure by construction.
2. **A one-year simulated school seed** (2 classes, 2 teachers, 20 students,
   1 admin) populated from that deck, so the stats screen shows a realistic
   year of study and tests can assert on a fake-but-real-world usage pattern.

The preceding stage (the full Anki-parity statistics screen: all cards,
reordered, responsive, per-card range toggles) is **done** and committed; see
[`STATS_DECISIONS.md`](./STATS_DECISIONS.md).

---

## 2. Target deck (inspected)

Local, **gitignored** file: `decks/!Spranki Clinical V1 12.9.25.apkg` (~180 MB).
Never commit it and never reference it by hash in tests — generate synthetic
`.apkg` fixtures at test time instead.

| Property | Value |
|---|---|
| Container format | `.apkg` = zip; collection is **`collection.anki21`** (SQLite) with legacy `collection.anki2` and a `meta` entry. **Not** the newer `anki21b` (zstd + protobuf). |
| Content | **6,697 notes**, **8,545 cards**, **953 media** files, **598 decks** |
| Review log | **0 rows** (`revlog` empty) → imported cards start **New** |
| Deck tree | Deep `!Spranki Clinical::…` hierarchy |
| Note type | **1**: `Cloze-Spranki V4`, **kind = cloze**, 8 fields, **1** template, **14.8 KB** CSS |
| Special fields / filters used | conditionals on `AMBOSS`, `Extra`, `Personal Notes`, `References / Additional Resources`, `Tags`, `UK guidelines`; `{{Tags}}`; `{{cloze:Text}}`; `{{edit:cloze:Text}}` |
| Inline JS | yes — timer, blur handler, “Personal Notes” toggle; uses the Anki JS API (`anki.qFade`), `document.getElementById`, etc. |
| Media references | **2,130 notes** embed `<img src="orig.png|jpg|webp">`; **953** files; **0** `[sound:…]`; **0** `[latex]` |
| GUID | the last field holds a GUID-like identifier |

Implications: the importer must at minimum handle SQLite-in-zip, the cloze note
type and `{{cloze:}}`, built-in conditionals/special fields, media extraction +
URL rewrite, CSS injection, and a **sandboxed** template-JS runtime. LaTeX/sound
are not present here but must be supported because the importer is general.

---

## 3. Locked decisions (user-confirmed — do not re-ask)

1. **Complete Anki parity**, including template JS, executed **securely**
   (sandboxed iframe with `allow-scripts` but **not** `allow-same-origin`,
   strict CSP, an Anki-JS-API shim, a `pycmd` allowlist, and execution timeouts).
2. **No add-on support.** Behave like **add-on-less Anki**: unknown/add-on
   constructs (e.g. `{{edit:cloze:…}}`) degrade the way stock Anki degrades;
   add-on `pycmd` commands are **no-ops**.
3. **General any-deck importer** — all built-in Anki features; this deck's
   features are the first acceptance target.
4. **Full one-year simulation in dev**; a **small deterministic fixture** for
   automated tests.
5. **Media on the filesystem** (ignored `/data/media`) served via
   `GET /media/{id}`; not stored in Postgres.
6. Imported cards start **New** (the sample revlog is empty; ignore it if present
   for now).
7. Deck(s) owned by **Teacher 1**; **Teacher 2** is a member/collaborator.

---

## 4. Simulation spec

- **One school**: 1 admin, 2 teachers, 20 students, **2 classes** (10 students
  each). The imported deck (the `!Spranki Clinical` root, or a chosen subtree) is
  linked to **both** classes; owned by Teacher 1 with Teacher 2 as collaborator.
- **10 new cards / student / day**, for **365 days**, day by day.
- **No review cap** — each day simply ends when the day's new cards (and all due
  reviews) are done; the user only controls the new-card rate.
- Drive the **`fsrs` crate** so `student_card_states` and `reviews` are
  internally consistent (`state_before`, `interval_before`, `stability_before`,
  `response_time_ms`, ratings). Fixed RNG seed for determinism.
- Batch inserts; CLI flags `--reset`, `--days`, `--students`, `--cards-per-student`.
- Deck lasts ~2.3 years at 10 new/day, so one year fits without exhausting it.
- Estimated **~250k–500k** `reviews` rows. Run via **`nix run .#seed`**.

---

## 5. Data model changes (core, new migrations)

| Change | Detail |
|---|---|
| `notes.guid` | Add a GUID column. **`notes` has no `school_id`** (school is reached via `note_types.school_id`), so enforce uniqueness with a partial unique index on `(note_type_id, guid) WHERE guid IS NOT NULL` — note types are school-scoped, so this is effectively per-school. De-dupe/idempotency key for re-import. (Caveat: a guid is unique per note type, not per school; sufficient for idempotent re-import, revisit only if notes change type between imports.) |
| `note_types.kind` | new enum `note_type_kind AS ENUM ('standard', 'cloze')` + `ALTER TABLE note_types ADD COLUMN kind note_type_kind NOT NULL DEFAULT 'standard'` (drives cloze card generation). |
| `media` | new table `{ id, school_id, original_name, mime, size, sha256, storage_path, created_at }`, unique `(school_id, original_name)`; bytes live on disk under ignored `/data/media` (root `.gitignore` already ignores `/data`). |
| import provenance (optional) | an `import_batch` marker so a re-import/rollback can be traced. |

Existing tables to map into: `note_types` (`field_names JSONB`, `sort_field`,
`styling` — added in migration `0023`), `note_type_templates` (`ord`, `name`, `front_pattern`,
`back_pattern`), `notes` (`note_type_id`, `fields_json`, `created_at`), `cards`
(`note_id`, `deck_id`, `template_id`, `position`, `created_at`),
`student_card_states`, `reviews`.

New server dependencies: `zip`, `rusqlite` (bundled). `zstd` + protobuf only
later, when `anki21b` support is added.

---

## 6. Phases

Build order is **Phase 0 → 1 → 2 first** (get a real deck into the DB), then the
rendering/media/JS phases, then the simulator, tests and shell UI.

```mermaid
flowchart LR
    P0[0. Foundations] --> P1[1. .apkg parser]
    P1 --> P2[2. Map into DB]
    P2 --> P3[3. Renderer parity]
    P2 --> P5[5. Media serving]
    P3 --> P4[4. Secure template JS]
    P3 --> P6[6. Simulation seed]
    P5 --> P4
    P6 --> P7[7. Tests]
    P4 --> P8[8. Shell UI]
    P5 --> P8
```

### Phase 0 — Foundations (core)
- Migrations in §5.
- Write the **exact template/filter/special-field semantics spec** (the contract
  for Phase 3) including the add-on-less handling of unknown filters.
- Finalize the **JS sandbox security model** (Phase 4 contract).
- **AC:** migrations apply cleanly on a fresh DB and on the existing dev DB.

### Phase 1 — `.apkg` parser (core)
- `zip` → locate `collection.anki21` (fall back to `collection.anki2`) → open with
  `rusqlite`.
- Read `col` (note types, decks, config), `notes`, `cards`, `revlog`, `media`
  manifest. A `--dry-run` mode prints a feature report (counts, note-type kinds,
  filters/tokens used, media stats) before any write.
- **AC:** dry-run on the sample deck reports **6,697 notes / 8,545 cards / 953
  media / 598 decks / 1 cloze note type**, matching §2.

### Phase 2 — Map into the DB (core)
- Note types (incl. `kind = cloze`), templates, the 598-node deck tree, notes
  (+ `guid`, tags), cards, and media (extract bytes to `/data/media`, insert
  `media` rows).
- **Idempotent by `guid`**; re-import updates rather than duplicates.
- Imported cards are **New**.
- **AC:** importing the real deck yields exactly 6,697 / 8,545 / 953 / 598, and a
  second import is a no-op (no duplicates).

### Phase 3 — Renderer parity (server + shell)

The exact rendering contract (conditionals, special fields, filters, cloze,
media rewrite, CSS, empty-card suppression, add-on-less degradation) is
specified in
[`docs/support/template-semantics.md`](../support/template-semantics.md).

- Extend `server/src/note_types.rs::render_template` (today it only substitutes
  `{{Field}}`) to support:
  - **conditionals** (`{{#Field}}…{{/Field}}`, `{{^Field}}…{{/Field}}`),
  - **`FrontSide`**, **special fields** (`{{Tags}}`, `{{Type}}`, `{{Deck}}`,
    `{{Subdeck}}`, `{{Card}}`, `{{CardFlag}}`, …),
  - **built-in filters** (`{{cloze:…}}`, `{{text:…}}`, `{{type:…}}`, …),
  - **cloze** expansion (`{{cloze:Text}}` → per-card blanks; one note → N cards),
  - **media URL rewrite** (`<img src>`/`[sound:]` → `GET /media/{id}`),
  - **CSS injection** (note-type styling + card template),
  - **empty-card suppression** (skip cards that render empty on the front),
  - **LaTeX/MathJax** for the general case.
- **AC:** every note type in the sample deck renders front/back; cloze produces
  the correct number of cards; no unresolved `{{…}}` or raw media paths leak.

### Phase 4 — Secure template-JS runtime (server + shell)

The exact sandbox/security contract (iframe flags, CSP, JS-API shim, `pycmd`
allowlist, timeouts, messaging) is specified in
[`docs/support/template-js-sandbox.md`](../support/template-js-sandbox.md).

- Run template scripts in a **sandboxed iframe**: `sandbox="allow-scripts"` with
  **no** `allow-same-origin`; strict CSP (no network); an **Anki JS API shim**
  (`anki.*` documented surface only); a **`pycmd` allowlist**; execution
  **timeouts**; add-on commands are no-ops.
- **AC (security tests):** template JS cannot reach the parent app, call its API,
  read app-origin storage, or make network requests; infinite loops are killed.

### Phase 5 — Media serving (server)
- `GET /media/{id}`: authorize by deck access, correct `Content-Type`, caching
  headers and byte-range support. Bytes resolve from ignored `/data/media`.
- **AC:** images render in cards; unauthorized callers get 403/404; range
  requests work.

### Phase 6 — Simulation seed (core)
- `server/src/bin/seed_sim.rs` per §4: create the school/users/classes, import
  the deck (owned by Teacher 1, linked to both classes), then simulate 10
  new cards/student/day for 365 days via `fsrs`, batched and deterministic.
- `nix run .#seed` entry point.
- **AC:** a fresh DB seeded in one command shows a year of realistic stats; two
  runs with the same seed are identical.

### Phase 7 — Tests (core + shell)
- **Synthetic `.apkg` fixtures generated at test time** (never the 180 MB deck;
  `*.apkg` is gitignored — generate in-test or use a narrow negation for a tiny
  fixture only).
- Parser + mapping golden tests (counts, guid idempotency). ✅ core
  (`server/tests/apkg_import.rs` + `apkg::tests`).
- Renderer golden tests (conditionals, cloze, filters, media rewrite). ✅ core
  (`note_types::tests`).
- Security tests from Phase 4. ✅ core unit tests (`sandbox::tests`); ⏳ Playwright
  in the shell.
- Simulator invariants + determinism. ✅ verified on a scratch DB.
- Playwright: stats-with-simulated-data and the import flow (shell). ⏳ shell.

### Phase 8 — Shell UI (shell agent)
- **Core prerequisite (done):** `POST /import` accepts a raw `.apkg` body in one
  synchronous request and returns `ImportDeckResponse` (written counts + the
  package feature report). Core events: `Event::ImportDeck { filename, bytes }`
  → `ImportDeckDone`; `ViewModel.import_result` / `import_error`.
- Teacher **“Import deck”** upload dialog: read the chosen file in the shell →
  emit `Event::ImportDeck { filename, bytes }`, then render the returned report
  (note types/kinds, tokens, media refs, counts) in a rich result dialog.
- Card iframe: media display and **night-mode** for card content (phase 2 of dark
  mode — see [`CARVEOUT_CARD_NIGHT_MODE.md`](./CARVEOUT_CARD_NIGHT_MODE.md)).
- Consumes core `Event`s/views only; regenerate bindings after the core surface
  lands. Any missing surface is filed as a carve-out.

---

## 7. Security model (template JS)

Full specification: [`docs/support/template-js-sandbox.md`](../support/template-js-sandbox.md).
Template JavaScript is **untrusted**. Invariants:

- Runs in a sandboxed iframe: `allow-scripts`, **not** `allow-same-origin`.
- Strict CSP; **no network** egress.
- Only the documented **Anki JS API** is shimmed; nothing else from the host.
- `pycmd` goes through an **allowlist**; add-on commands are ignored (add-on-less
  parity).
- Every script has a **timeout**; runaway loops are terminated.

---

## 8. Commands & conventions

From `client/shells/react`:

```sh
# Bindings regen after core changes
nix develop ../../../.#client --command bash -c 'pnpm run wasm:build && pnpm run types:build'

# Typecheck
nix develop ../../../.#client --command pnpm run typecheck

# Smoke
bash e2e/run-smoke.sh   # CHROMIUM_PATH defaults to /tmp/nix-chromium/bin/chromium
```

Dev stack: `nix run .#anjuman` (server `:3000`, Vite `:5173`, Postgres `:5432`).
Seed: `nix run .#seed`.

Seed logins used by Playwright — keep these working (or update the tests) if the
simulation replaces the current seed: `teacher@school1.com/teach123`,
`admin@school1.com/admin123`, `student@school1.com/stud123`.

---

## 9. Risks & pitfalls

- **Template JS is the highest-risk item** — treat as hostile; no app-origin
  access; shim only the documented API; block add-on `pycmd`.
- **Don't commit the deck or media.** `decks/`, `*.apkg` and `/data/media` are
  ignored. Tests must not depend on the 180 MB file.
- **Reserved words in codegen** — avoid `class`, `new`, `export` as TS-facing
  field names (boltffi emits Rust field names verbatim).
- **`anki21b`** (newer decks) is out of scope for the first pass; the parser
  should detect it and report “unsupported format” clearly until zstd+protobuf
  support lands.
- **FSRS difficulty** is stored `1..=10`; percentages use `(D−1)/9×100` (already
  done for the difficulty stats card).

---

## 10. Deferred / open

- `anki21b` (zstd + protobuf) container support.
- `revlog` import (sample has none; imported cards start New per decision 6).
- Full LaTeX rendering pipeline beyond MathJax (not present in the sample deck,
  but needed for general decks — verify during Phase 3).
- Add-on compatibility (explicitly out of scope).
