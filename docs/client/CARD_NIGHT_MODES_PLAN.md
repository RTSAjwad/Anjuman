# Card dark modes — Anki / AnkiMobile vs AnkiDroid (plan)

> **Status:** Phase 1 (contracts/core/server) **implemented** — `CardFrame` /
> `StudyFrameRequested` / `StudyFrameView` carry `card_dark_style`; the server
> normalizes it (`anki` default / `ankidroid` / `ankidroid-dark`), renders the
> exact Anki (`#2c2c2c`/`#fcfcfc`) and AnkiDroid (`#000`/`#fff`, `#303030` dark)
> bases, and echoes it. **Shell wiring is implemented** (preference + Appearance
> control + theme-switcher section + pass-through + style-aware pre-paint colours
> + Playwright), including the `ankidroid-dark` UI option (client-side only).
> An **Anjuman** style (card canvas = the app's dark `--background`) is selectable
> now; it is pending the core/server carve-out
> (`docs/client/CARVEOUT_ANJUMAN_CARD_STYLE.md`, gitignored) and renders the Anki
> palette until that lands. Remaining follow-up: server-side syncing of the
> preference. This is a
> reference design for the **card dark style** choice on top of the existing
> Light/Dark/Automatic app theme. It touches `contracts`/`client/shared` (a
> small frame-request field), `server` (the card document), and the React shell
> (the preference + UI).

## 1. Goal

Today Anjuman has one card dark style that mimics **Anki desktop**. We want the
**AnkiDroid night look** as a second option, with a user toggle between them.
The **app chrome** theme (Light / Dark / Automatic) stays as-is; only the
**card rendering** switches style. This matches the Anki ecosystem, where the
app's theme and the card's night styling are separate concerns.

---

## 2. How each client approaches it

### Anki desktop
- App palette from `ThemeManager` (`qt/aqt/theme.py`) with a `night_mode` flag.
- Card body classes from `body_classes_for_card_ord(ord)`:
  `card card{ord+1} <platform classes> nightMode night_mode` (in dark).
- Card base (shared reviewer CSS, `ts/reviewer/reviewer.scss`):
  ```css
  body.nightMode { background-color: var(--canvas); color: var(--fg); }
  .nightMode .latex { filter: invert(100%); }
  .nightMode img.drawing { filter: invert(1) hue-rotate(180deg); }
  ```
- Dark tokens (`ts/lib/sass/_vars.scss` + `_color-palette.scss`):
  **`--canvas = #2c2c2c`** (`darkgray[5]`), **`--fg = #fcfcfc`** (`lightgray[0]`).
- Author overrides use `.card.nightMode` / `.nightMode .x`.
- Content is inside `#qa`.

### AnkiMobile (iOS)
- Uses the **same shared Anki card CSS** as desktop: `nightMode` class,
  `var(--canvas)`/`var(--fg)`, `.nightMode` author hooks.
- The manual's "Night Mode Styling" page documents only `.card.nightMode` /
  `.nightMode .myclass`.
- Preferences → **Theme** only changes **bar colours**; card appearance is
  changed via templates. Night mode is driven by iOS dark mode and/or its own
  night-mode setting.
- **Conclusion: iOS and desktop are one style** — there is no separate iOS
  palette. Exact dark values = `#2c2c2c` / `#fcfcfc`.

### AnkiDroid
- Separate `AppTheme` (Follow system / Day / Night) and `NightTheme`/`DayTheme`
  pickers (`Themes.currentTheme`).
- `CardAppearance.getCssClasses()` appends to `card card{N}`:
  - night theme → **`night_mode nightMode`** (both classes),
  - `NightTheme.DARK` additionally → **`ankidroid_dark_mode`**.
- `flashcard.css`:
  ```css
  body.night_mode          { color: #fff; background-color: #000; }
  body.ankidroid_dark_mode { background-color: #303030; }
  .nightMode .latex        { filter: invert(100%); }
  .night_mode .replay-button svg { fill: #fff; }
  .night_mode input#typeans, .night_mode .typeGood/.typeBad { … }
  ```
- Content root is also `#qa`.
- **So AnkiDroid = the same `nightMode` author hook + `night_mode` + a black
  canvas (or `#303030` for its "Dark" theme).**

### Anjuman today
- App chrome: client-only `light`/`dark`/`system` (`theme-provider.tsx`,
  `localStorage`), `.dark` on `<html>`, shadcn tokens.
- Card: server-owned `srcdoc`. Core `StudyFrameRequested { card_id, side, night }`
  → `GET /cards/{id}/frame?side&night`; `server/src/sandbox.rs::build_card_document`
  emits `<body class="card cardN [nightMode]">`, content in `<div id="qa">`, and
  injects `NIGHT_MODE_BASE` after author styling.
- **Current night values are approximations: `#1f1f1f` / `#e5e5e5`.** These are
  **not** Anki's values and will be **replaced** (see §3).

---

## 3. Decisions

1. **Two card dark styles**, not three: **Anki** (desktop + AnkiMobile) and
   **AnkiDroid**. Anki iOS adds no separate work.
2. **Exact colours** (arbitrary values, matching the sources):
   - Anki: canvas **`#2c2c2c`**, foreground **`#fcfcfc`**.
   - AnkiDroid: canvas **`#000000`**, foreground **`#ffffff`**;
     optional "Dark" variant canvas **`#303030`** (`ankidroid_dark_mode`).
   - **Drop Anjuman's `#1f1f1f` / `#e5e5e5`.** No "Anjuman-only" dark value is
     kept; the "Anki" style is literal Anki parity.
3. **App chrome and card style are separate.** The existing Theme setting keeps
   controlling the chrome. The new **Card dark style** setting only affects the
   card iframe, and only when the resolved theme is dark.
4. **Default = Anki** (preserves current behaviour for existing users).
5. **Persist client-side** initially (`localStorage`, like theme). Promoting it
   to server `/preferences` later is a follow-up, not part of this plan.
6. The card style is **not** Android-only: "AnkiDroid" is just CSS, so it can be
   selected on desktop/iOS too.

---

## 4. Interface & boundary

The card HTML is server-owned, so the style must travel with the frame request.

| Layer | Change |
|---|---|
| Shell | `CardDarkStyle = "anjuman" \| "anki" \| "ankidroid" \| "ankidroid-dark"`. Stored in `localStorage` (`anjuman-card-dark-style`). Exposed in the theme switcher and Settings → Appearance. Passed into the frame request; used for the iframe/placeholder pre-paint colour. |
| Core (`client/shared`) | Extend `Event::StudyFrameRequested` with `card_dark_style`; include it in `Model.pending_frame` and the `frameMatches` staleness check; add `&card_dark_style=…` to the URL; echo it on `CardFrame`/`StudyFrameView`. **This is the carve-out.** |
| Server | `CardFrameQuery` gains `card_dark_style: Option<String>` (unknown → `anki`); `SandboxOptions` gains the style; `build_card_document` selects the class set and base CSS; `CardFrame` echoes the style. |

No DB migration. Regenerate OpenAPI and TS bindings.

---

## 5. Server styling contract

Author `styling` is injected **first**, then the selected base, so
`.card.nightMode` overrides still win.

### `anki` (Anki desktop + AnkiMobile)
- `<body class="card card{N} nightMode night_mode">`
  (platform classes such as `isLin`/`isMac` are intentionally omitted in the
  web app; `night_mode` included for desktop parity).
- Injected base:
  ```css
  :root { --canvas: #2c2c2c; --fg: #fcfcfc; }
  body.nightMode { background-color: var(--canvas); color: var(--fg); }
  .nightMode .latex { filter: invert(100%); }
  .nightMode img.drawing { filter: invert(1) hue-rotate(180deg); }
  ```
- Define `--canvas`/`--fg` so author CSS that uses Anki's variables resolves.

### `ankidroid`
- `<body class="card card{N} night_mode nightMode">`
- Injected base:
  ```css
  body.night_mode { background-color: #000; color: #fff; }
  .nightMode .latex { filter: invert(100%); }
  .night_mode .replay-button svg { fill: #fff; }
  /* type-answer colours, if/when type-answer is implemented */
  ```
- Optional `ankidroid-dark`: additionally `ankidroid_dark_mode` on the body and
  ```css
  body.ankidroid_dark_mode { background-color: #303030; }
  ```

### `anjuman` (pending core/server — see the carve-out)
- Same class set as `anki` (`card card{N} nightMode night_mode`) so author
  `.nightMode` / `var(--canvas)` rules keep working; only the palette differs.
- Uses the app chrome's dark tokens so the card blends with the top/bottom bars:
  ```css
  :root { --canvas: oklch(0.145 0 0); --fg: oklch(0.985 0 0); }
  body.nightMode { background-color: var(--canvas); color: var(--fg); }
  .nightMode .latex { filter: invert(100%); }
  .nightMode img.drawing { filter: invert(1) hue-rotate(180deg); }
  ```
  (`oklch(0.145 0 0)` ≈ `#0a0a0a`, `oklch(0.985 0 0)` ≈ `#fafafa`, matching
  `app.css` `.dark`; the shell pre-paints the same `oklch` value.)

The content root stays `<div id="qa">` (already matches Anki/AnkiDroid).

---

## 6. Shell changes

- New `useCardDarkStyle()` hook (or extend the theme provider) reading/writing
  `localStorage`.
- **Settings → Appearance**: a segmented control "Card dark style"
  (Anki / AnkiDroid / AnkiDroid dark), shown when Dark/Automatic is active (or
  always, with the control disabled in light). Also exposed in the theme
  switcher dropdown.
- `study.tsx`:
  - `const cardStyle = isDark ? cardDarkStyle : "anki"`.
  - Include it in `requestKey` and `frameMatches`; pass to
    `eventStudyFrameRequested(card_id, side, isDark, cardStyle)`.
  - Pre-paint colour (`iframe` background **and** the not-ready placeholder):
    `anki → #2c2c2c`, `ankidroid → #000`, `ankidroid-dark → #303030`.
- The current `NIGHT_MODE_CANVAS = "#1f1f1f"` is replaced by this style-aware
  value.

---

## 7. Phases & tests

1. **Core + server** (carve-out): add `card_dark_style` to the event/view/query;
   implement the two bases with the exact colours; default `anki`.
   - Server unit: class set + base per style; exact hex values; `night_mode`
     present; `ankidroid_dark_mode` only for the dark variant.
   - Core tests: request URL includes the style; stale frame with a different
     style is dropped; default is `anki`.
2. **Shell**: preference + Appearance control + pass-through + pre-paint colour.
   - Playwright: in dark, switch to AnkiDroid → `srcdoc` has `night_mode` and
     `background-color: #000`; switch back → `nightMode` and `#2c2c2c`; the
     iframe pre-paint colour matches; screenshots for both.
3. **Optional**: `#303030` "AnkiDroid Dark" variant; promote the preference to
   server `/preferences` for cross-device sync; optional app-chrome palette
   alignment (out of scope by default).

---

## 8. Open questions

1. Expose one AnkiDroid style (black) or both black **and** `#303030` "Dark"?
   *(Resolved: both are exposed — "AnkiDroid" is black, "AnkiDroid dark" is `#303030`; default Anki.)*
2. Should the app chrome also shift to the selected palette, or stay on the
   Anjuman theme? *(Recommend card-only; AnkiDroid's chrome is Android Material
   and not reproducible/needed.)*
3. Client-only `localStorage` vs server `/preferences`? *(Recommend client-only
   now, consistent with Theme.)*
4. UI wording: "Card dark style", "Dark card mode", or fold into the Theme menu?
   *(Recommend a separate "Card dark style" control.)*

---

## 9. References

- Anki desktop: `qt/aqt/theme.py` (`body_class`, `body_classes_for_card_ord`),
  `qt/aqt/reviewer.py`, `ts/reviewer/reviewer.scss`,
  `ts/lib/sass/_vars.scss`, `ts/lib/sass/_color-palette.scss`.
- AnkiMobile: <https://docs.ankiweb.net/ankimobile/night-mode>,
  <https://docs.ankiweb.net/ankimobile/preferences>.
- AnkiDroid: `AnkiDroid/src/main/assets/flashcard.css`,
  `.../cardviewer/CardAppearance.kt`, `.../cardviewer/AndroidCardRenderContext.kt`,
  `.../themes/Themes.kt`.
- Anjuman: `server/src/sandbox.rs` (`build_card_document`, `NIGHT_MODE_BASE`),
  `server/src/handlers/study.rs::card_frame`,
  `client/shared/src/app.rs::StudyFrameRequested`,
  `client/shells/react/app/components/study.tsx`,
  `client/shells/react/app/lib/theme-provider.tsx`,
  `client/shells/react/app/components/settings-dialog.tsx`.
