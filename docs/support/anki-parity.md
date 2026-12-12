# Anki parity for the simulated school — delivered features

> **Status:** reference / delivery summary (not a carve-out). This is the
> "what did we actually add" companion to the plan in
> [`../client/IMPORT_AND_SEED_PLAN.md`](../client/IMPORT_AND_SEED_PLAN.md). The
> plan describes phases; this page records what shipped, where it lives, and
> how to exercise it.

This page documents the **extra capabilities** added to Anjuman so the
statistics/analytics screens could be built and tested against a realistic,
Anki-parity dataset: a general lossless `.apkg` importer plus a one-year
simulated school seeded from a real Anki deck (the local, gitignored
Spranki Clinical deck). None of this is part of "normal" Anjuman feature work.

---

## 1. Why this exists

The statistics work needed real-world-shaped data (many decks, cloze cards,
media, a year of FSRS reviews across a class of users). Rather than hand-craft
fixtures, we import a genuine Anki deck losslessly and simulate a school
studying it. Two deliverables:

1. **A general `.apkg` importer** — any deck built from Anki's built-in
   features (content, rendering, media, cloze, template CSS/JS), secure by
   construction.
2. **A one-year simulated school seed** — 1 admin, 2 teachers, 20 students,
   2 classes, driven by the `fsrs` scheduler.

---

## 2. Delivered features

### 2.1 Lossless `.apkg` importer (server)

| Capability | Where |
|---|---|
| Zip → SQLite parser (`collection.anki21`, legacy `collection.anki2` fallback; detects newer `anki21b` as unsupported) | `server/src/apkg.rs` (`parse_apkg`, `--dry-run` feature report) |
| DB mapping: note types (standard/cloze), templates, the full deck tree, notes (+ GUID), cards (+ `cloze_ord`), tags | `server/src/apkg_import.rs` (`import_package`) |
| Idempotent re-import by GUID (updates, never duplicates) | partial unique index `(note_type_id, guid)` |
| Media extraction to ignored `/data/media` + `media` metadata rows | `server/src/apkg_import.rs`, `server/src/media.rs` |
| Import provenance | `import_batches` table |
| Imported cards start **New** (sample revlog is empty) | mapping |

Migrations added: `0028_note_type_kind`, `0029_notes_guid`, `0030_media`,
`0031_import_batches`, `0032_cards_cloze_ord`.

### 2.2 Anki template renderer parity (server)

Contract: [`template-semantics.md`](./template-semantics.md) (derived from
Anki's `rslib/src/template.rs`). Implemented in `server/src/note_types.rs`
(`render_card*`, `rendered_is_empty`), extending the old field-only
substitution to stock-Anki behaviour:

- FIELD replacement + conditionals `{{#Field}}` / `{{^Field}}` with Anki's
  exact `field_is_empty` rule;
- built-in filters (`cloze`, `text`, `type`, `edit`, …) parsed right-to-left;
- special fields (`{{Tags}}`, `{{Type}}`, `{{Deck}}`, `{{Subdeck}}`,
  `{{Card}}`, `{{CardFlag}}`, `FrontSide`, …);
- **cloze expansion** (one note → N cards);
- media URL rewrite to signed capability URLs, CSS injection;
- **empty-card suppression**;
- **add-on-less degradation** (unknown filters/conditionals behave like stock
  Anki without add-ons).

### 2.3 Secure template-JS runtime

Contract: [`template-js-sandbox.md`](./template-js-sandbox.md). Implemented in
`server/src/sandbox.rs` (`build_card_document`):

- each card renders in its **own `sandbox="allow-scripts"` iframe** with
  **no** `allow-same-origin` (opaque origin) and a strict no-network CSP;
- an **Anki JS-API shim** (`anki.*`), a `pycmd` **allowlist**, `play:` media,
  execution timeouts; add-on commands are no-ops;
- **night-mode** base injected server-side; exact Anki canvas `#2c2c2c` /
  foreground `#fcfcfc` (plus an AnkiDroid `night_mode` palette, `#000`/`#303030`),
  with only LaTeX and drawings inverted. See
  [`client/CARD_NIGHT_MODES_PLAN.md`](../client/CARD_NIGHT_MODES_PLAN.md).

The shell hosts the server-owned `srcdoc` in an iframe and runs the
`postMessage` bridge (`anki:ready` / `anki:rendered` / `anki:error` /
`anki:resize` / `anki:pycmd`).

### 2.3.1 Card rendering: Anki updates in place; Anjuman reloads an ephemeral iframe

This is a deliberate architectural difference and the source of the brief study
flicker we accept for now.

- **Anki** renders into a long-lived reviewer document and updates it **in
  place**: `_updateQA` hides `#qa` (`opacity: 0`), sets `#qa.innerHTML` to the
  new side, preloads resources, then shows it (`opacity: 1`), optionally animating
  with `qFade`. The document, its event loop and its compositor layer already
  exist — no navigation happens.
- **Anjuman** treats each rendered side as an **ephemeral, server-built sandboxed
  iframe**: the shell requests a fresh frame (`Event::StudyFrameRequested` →
  server `build_card_document`) and hosts it as a new `srcdoc`. Switching
  side/card means loading a **new document** (parse → layout → first paint →
  compositor raster), then discarding it.

Consequences:

- A brief **content flicker** on side/card changes is inherent to reloading a
  document. It is **accepted for now**; the shell does not try to eliminate it.
  An optional **cross-fade** (`Fade in new card` in Settings → Appearance, off by
  default, stored client-side like the theme) can hide it for users who prefer
  that.
- The shell keeps the **previous iframe visible until the new one reports
  `anki:rendered`** (double-buffered: the next frame loads behind the current
  one and is raised when ready), so there is no flicker from an *absent* iframe —
  only the document-load content flicker remains.
- Eliminating it entirely would need an in-place update path (send the new side +
  Styling + body class to the existing iframe instead of a new `srcdoc`),
  mirroring Anki's `_updateQA`. That is a larger core/server change and is
  deferred.

### 2.4 Media serving

Signed, short-lived capability URLs — `/media/{id}?exp=…&sig=…` — because
`<img>` / `<audio>` requests cannot carry the bearer token. Authorized by deck
access, correct `Content-Type`, caching, and byte-range support
(`server/src/media.rs`).

### 2.5 Import API + shell UI

- `POST /import` accepts a raw `.apkg` body in one synchronous request and
  returns written counts plus the package feature report
  (`server/src/handlers/import.rs`).
- Core surface: `Event::ImportDeck { filename, bytes }` → `import_result` /
  `import_error` (`ImportDeckView`).
- Shell **"Import deck"** dialog, gated on `can_manage_decks`
  (`client/shells/react/app/components/import-deck-dialog.tsx`).

### 2.6 Simulated school seed

`server/src/bin/seed_sim.rs`, run with `nix run .#seed`:

- one "Simulation" school: 1 admin, 2 teachers, 20 students across 2 classes;
- the imported Spranki deck owned by Teacher 1, Teacher 2 collaborator, linked
  to both classes;
- **10 new cards / student / day for 365 days** (+ all due reviews), driven by
  the `fsrs` crate so `student_card_states` and `reviews` are internally
  consistent (`state_before`, `interval_before`, `stability_before`,
  `response_time_ms`, ratings);
- deterministic (fixed RNG seed reproduces the same study pattern); batched
  inserts; flags `--reset`, `--days`, `--students`, `--cards-per-student`,
  `--seed`, `--deck`.

A separate small fixture, `server/src/bin/seed_smoke.rs`
(`nix run .#seed-smoke -- --reset`), feeds the Playwright smoke tests.

---

## 3. Commands

```sh
nix run .#seed                                   # full one-year simulation
nix run .#seed-smoke -- --reset                  # small deterministic fixture
nix run .#anjuman                                # dev stack (:5173 + :3000)

# importer dry-run (feature report only, no writes):
cargo run --manifest-path server/Cargo.toml --bin apkg -- --dry-run \
  "decks/!Spranki Clinical V1 12.9.25.apkg"
```

Sim users log in with the `sim.*` quick-login buttons (`teach123`). The
long-standing dev-seed logins (`teacher@school1.com/teach123`,
`admin@school1.com/admin123`, `student@school1.com/stud123`) are kept working
for the smoke suite.

---

## 4. Security invariants (do not regress)

- Template JS is **untrusted**: `allow-scripts` only, no `allow-same-origin`,
  no network, shim only the documented Anki API, `pycmd` allowlist, timeouts.
- Never commit the deck or media: `decks/`, `*.apkg`, and `/data/media` are
  gitignored. Tests must generate synthetic `.apkg` fixtures at test time.
- Imported content cannot reach app-origin storage, the JWT, or the host DOM.

---

## 5. Deferred / out of scope

- `anki21b` containers (zstd + protobuf).
- `revlog` import (the sample has none; imported cards start New).
- Full LaTeX pipeline beyond MathJax (not present in the sample; needed for
  general decks).
- Add-on compatibility (explicitly out of scope — add-on-less parity only).
- On test coverage: import + iframe security are covered by core unit and
  integration tests; their Playwright browser tests are the remaining shell
  item.
