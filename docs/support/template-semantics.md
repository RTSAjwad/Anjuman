# Anki card-template semantics (renderer contract)

> **Status:** spec (Phase 0 deliverable). This is the contract that the Anki
> renderer (Phase 3) implements. Derived from Anki's `rslib/src/template.rs`
> (`ParsedTemplate`, `render_into`, `field_is_empty`), `template_filters.rs`, and
> `cardgen` — behaviour here matches stock Anki, **without add-ons**.
>
> Plan: [`docs/client/IMPORT_AND_SEED_PLAN.md`](../client/IMPORT_AND_SEED_PLAN.md)
> §6 Phase 3. Roadmap: stage 12.

This document defines how a card's **front/back templates** are combined with a
note's fields (and card context) to produce the rendered question/answer HTML
that is injected into the card iframe. Scripting is **not** covered here — see
[`template-js-sandbox.md`](./template-js-sandbox.md).

## 1. Inputs

For a card render, the renderer has:

- `qfmt` / `afmt` — the front (question) and back (answer) template strings.
- `field_map` — the note's fields keyed by **name** (order preserved by the note
  type's `field_names`), plus the **special pseudo-fields** (§4).
- `card_ord` — the 0-based card-template index (used by cloze numbering).
- `is_cloze` — the note type is `kind = cloze`.
- `side` — `Front` or `Back`.
- Deck/note-type metadata for `{{Deck}}` etc.

Templates are parsed into a small AST (`Text`, `Comment`, `Replacement`,
`Conditional`, `NegatedConditional`), then rendered.

## 2. Syntax

| Construct | Syntax | Meaning |
|---|---|---|
| Field replacement | `{{Field}}` | Insert the field's value (HTML, not escaped). |
| Conditional | `{{#Field}}…{{/Field}}` | Render the block iff `Field` is **non-empty** (§3). |
| Negated conditional | `{{^Field}}…{{/Field}}` | Render the block iff `Field` is **empty**. |
| Filters | `{{filter:Field}}`, `{{a:b:Field}}` | Apply built-in filters, innermost (closest to the field) first. |
| Comment | `<!-- … -->` | Emitted as an HTML comment; template syntax inside is **not** parsed. |
| Legacy alt delimiters | `{{=<% %>=}}` at the very start | Switch delimiters to `<% … %>` for the rest of the template. Rare; support for completeness. |

Whitespace inside a replacement key is trimmed (`{{ tag }}` ≡ `{{tag}}`). A stray
`}}` in plain text is literal.

Filter parsing is `split(':')` from the **right**: the last segment is the field
name, everything before it is a filter chain. `{{type:cloze:Text}}` →
field `Text`, filters `[cloze, type]`, applied cloze-first. Empty filter segments
are ignored (`{{a::text:Text}}` ≡ `{{a:text:Text}}`).

## 3. "Empty" definition (conditionals + empty-card suppression)

A field is **empty** iff its value contains only Unicode whitespace and/or
*empty* `<br>` / `<div>` tags. The exact rule (Anki `field_is_empty`) is:

```
^(?:[[:space:]]|</?(?:br|div)\ ?/?>)*$
```

So `""`, `"  "`, `<br>`, `<div>`, `<div />`, `</div>`, `" <div> <br> </div>"`
are all empty; `" <div>x</div>"` is not.

Conditional evaluation:

- `Field` in the non-empty set → `{{#Field}}` true, `{{^Field}}` false.
- `Field` present but empty → `{{#Field}}` false, `{{^Field}}` true.
- `Field` is a **cloze conditional** (`c1`, `c2`, …) → treated as empty unless
  that cloze ordinal is present in the note (see §7).
- `Field` **absent entirely** → this is a **template error** (`NoSuchConditional`
  / `FieldNotFound` in Anki). The renderer surfaces it as a card-level error
  (never a panic); on import, such notes are flagged in the import report.

Conditionals nest; bodies of false branches are still *parsed* (so syntax errors
are reported) but their output is discarded.

## 4. Special (pseudo-)fields

These are injected into the field map before rendering and may be used like
ordinary fields:

| Pseudo-field | Value |
|---|---|
| `FrontSide` | The **rendered front HTML**. Special-cased: on the *front* template it resolves to the empty string; on the *back* template it is the answer's question section. |
| `Tags` | The note's tags, joined by single spaces. |
| `Type` | The note type's name. |
| `Deck` | The deck's full name (e.g. `!Spranki Clinical::Cardiology`). |
| `Subdeck` | The final path component of the deck name. |
| `Card` | The card template's name. |
| `CardFlag` | The card's flag label (empty when unflagged). |

`{{FrontSide}}` is the only one handled at the render step (it isn't a stored
field); the rest are added to the field map by the caller.

## 5. Built-in filters

Applied from the field outward; unknown filters are handled per §6.

| Filter | Effect |
|---|---|
| `text:Field` | Strip/escape HTML so the value is shown as literal text. |
| `cloze:Field` | Expand Anki cloze deletions for the **current card ordinal** (§7). |
| `type:Field` | Render a type-in-the-answer box on the *back*; on the *front* shows the prompt. |
| `type:cloze:Field` | Cloze expansion first, then the type-answer wrapper. |
| `furigana:Field` | Render `kanji[reading]` as ruby `<ruby>kanji<rt>reading</rt></ruby>`. |
| `kana:Field` / `kanji:Field` | Japanese reading helpers (rare; general-case support). |

Filters compose: `{{type:cloze:Text}}` = cloze-expand, then wrap for typing.

## 6. Add-on-less degradation (explicit)

Anjuman behaves like **stock Anki with no add-ons**:

- **Unknown filters are no-ops.** An unknown filter segment (e.g. `edit:` in
  `{{edit:cloze:Text}}`) is dropped and the remaining known filters still apply;
  the field is then inserted as-is. So `{{edit:cloze:Text}}` renders exactly as
  `{{cloze:Text}}`. (Anki defers unknown filters to the add-on/Python layer; with
  no such layer they are simply not applied.)
- **Unknown fields/conditionals are template errors**, surfaced as a card error
  and reported by the importer — they are **not** silently emptied.
- **Add-on `pycmd` commands are no-ops** (see the sandbox spec).
- **Malformed template syntax** (unclosed conditional, mismatched
  `{{/Field}}`, missing `}}`) is a template error, reported per card.

## 7. Cloze cards

For a `kind = cloze` note type, the field used with `{{cloze:Field}}` (or a
`type:cloze` chain) contains Anki cloze syntax:

```
{{c1::answer}}  {{c1::answer::hint}}  {{c2::another}}
```

- A note generates **one card per distinct cloze ordinal** (`c1`, `c2`, …), in
  ascending order. Materialising cards happens at **import** (Phase 2 / card
  generation), not per render.
- Rendering card ordinal `N`:
  - **Front**: the active cloze `cN` is hidden — `[hint]` if a hint exists, else
    `[…]`; every *other* cloze is shown as plain revealed text.
  - **Back**: the active cloze is revealed (Anki wraps it in
    `<span class="cloze">…</span>` / bold), others already plain.
- If the card's ordinal has **no matching cloze** in the note, the card is
  **empty** (§8).
- A cloze note type where the template references a field **without** the
  `cloze:` filter is a template error in Anki ("no cloze filter on cloze note
  type"); report it, don't guess.

## 8. Empty-card suppression

Mirroring Anki `render_card`:

- **Standard note type:** if the front template does not render given the
  non-empty fields (`renders_with_fields` is false), the front is **blank** →
  the card is flagged empty. Anki shows a "front is blank" notice in preview;
  on import, empty cards are **suppressed** (not created) and counted in the
  import report.
- **Cloze note type:** if the card's cloze ordinal is absent → empty.
- Browser/preview mode may show the blank-card notice instead of suppressing.

## 9. Media references

Anki stores media references **inline in field HTML**, not as a separate index:
`<img src="orig.png">`, `<audio src="gen.mp3">`, and `[sound:gen.mp3]`.

- Note fields are stored **losslessly** (raw Anki references preserved).
- At **render time** the renderer resolves each reference against the importer's
  media map (`(school_id, original_name)` → `media.id`) and rewrites it to the
  app URL (`GET /media/{id}`).
- `[sound:file.mp3]` is rewritten to an Anki-style **replay control**: a visible
  `.replay-button` (inline speaker SVG) whose click calls `pycmd("play:file.mp3")`.
  The sandbox shim resolves that name against the injected media map and plays
  the signed URL internally. (A bare `<audio>` with no `controls` renders nothing
  and never plays, so it is not used.)
- One side's sounds **autoplay in document order** on load (front on card load,
  back on reveal) unless the deck sets `dont_play_audio_automatically`. Autoplay
  uses only that side's own controls.
- **Replay** (host `{type:"anki:replay"}` — the R key / “Replay audio”) matches
  Anki's `replay_audio`: on the **front** it replays the front's sounds; on the
  **back** it replays the question (front) sounds followed by the answer (back)
  sounds — unless the deck sets `skip_question_when_replaying_answer`, in which
  case it replays only the answer sounds. (Question/Autoplay are distinct: the
  answer does **not** autoplay the question audio.)
- **Unresolved** references degrade gracefully: an unresolved `[sound:…]` is
  dropped (no broken element, no literal tag), and an unresolved `src=` is left
  as-is (and reported).

This keeps stored data Anki-faithful while serving bytes from `/data/media`.

## 10. CSS / styling

- The note type's `styling` (the `.card { … }` block, 14.8 KB in the sample
  deck) is injected into the card iframe's `<style>`, scoped to that iframe.
- The study frame mirrors Anki's DOM: the `card card{N}` classes (1-based,
  `N = template ordinal + 1`) sit on `<body>` (plus `nightMode` in night mode),
  and the rendered side is placed **unwrapped** in `<div id="qa">` — there is no
  `.card` wrapper around the content. Standalone previews (browser / notes /
  summary) instead wrap the side in `<div class="card card{N}">`, so the same
  `.card`/`.cardN` author rules bind there.
- Anki's **night mode** adds a `nightMode`/`night_mode` class and honours
  `@media (prefers-color-scheme: dark)`; see
  [`CARVEOUT_CARD_NIGHT_MODE.md`](../client/CARVEOUT_CARD_NIGHT_MODE.md).
- Styles never leak to the host app (separate sandboxed document — §1 of the
  sandbox spec).

## 11. LaTeX / math

General decks may contain `[latex]…[/latex]`, `[$]…[/$]`, `\(…\)`, `\[…\]`.
These are preprocessed into **MathJax** delimiters and rendered by MathJax inside
the sandbox (`script-src` allows the bundled MathJax local resource only — §CSP in
the sandbox spec). The sample deck uses none; this is general-case support.

## 12. Non-goals

- Add-on filters/behaviour (explicitly out of scope).
- SM-2-specific rendering.
- Editing/preview round-tripping (`{{edit:…}}`) — degrades per §6.

## 13. Validation (what Phase 3 tests must prove)

- Conditionals (`#`/`^`), nesting, and the exact `field_is_empty` rule.
- `FrontSide` (empty on front, rendered front on back).
- Every special field.
- `cloze:` expansion produces the correct **card count** and front/back forms.
- `type:`/`text:`/`furigana:` filters (incl. `type:cloze:` chains).
- Unknown filter = no-op; unknown field/conditional = reported error.
- Media rewrite (`<img>`/`[sound:]`) resolves through the media map; no raw paths
  leak.
- Empty-card suppression for standard and cloze.
- No unresolved `{{…}}` remains in output.
