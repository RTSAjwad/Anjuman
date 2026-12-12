# Shell Implementation Guide

A shell is the thin layer that turns the shared core's `ViewModel`, `Event`, and
`Effect` into a visible, interactive app. This document is the **authoritative
reference for building a shell** — the React web shell plus the planned native
targets (SwiftUI, WinUI, Jetpack Compose, Libadwaita). It records the shared
*pattern*; per-shell toolchain gotchas live in each shell's own directory when
they genuinely diverge (see [`CLIENT.md`](./CLIENT.md) for the shared version pinnings).

Read [`ARCHITECTURE.md`](./ARCHITECTURE.md) for the *why* (core-first,
boundaries) and [`CLIENT.md`](./CLIENT.md) for the version-pinned *how*.
This guide is the *what a shell must do*.

## 1. The two access paths — pick one per shell

| Shell kind | Examples | How it drives the core |
|---|---|---|
| **Rust** | Libadwaita (future) | The typed `Core<Anjuman>` API in-process: `core.process_event(event)` → effects → `core.view()`. **No serialization.** |
| **Non-Rust** | React, SwiftUI, WinUI, Compose | The serialized FFI `Bridge` (`shared/src/ffi.rs`, `CoreFfi`) via `BoltFFI`-generated bindings + `Facet` typegen. |

Rust shells must **not** serialize through the FFI `Bridge`; they hold `Rc<Core<Anjuman>>` and call the typed API directly.

## 2. The shell's three responsibilities

A shell is *only* glue. It does three things, nothing more:

1. **Render** the `ViewModel` returned by `core.view()`.
2. **Forward** user actions as `Event`s via `core.process_event(event)`.
3. **Execute** the `Effect`s the core requests, feeding results back via
   `core.resolve(request, payload)`.

There is **no logic in the shell** — no scheduling, no auth decisions, no JSON
parsing of HTTP bodies (the core deserializes). If you find yourself writing
business logic in a shell, it belongs in `client/shared`.

## 3. Routing & navigation (core-owned)

A shell **never holds its own routing state**. The core owns the route and it is
represented in the `ViewModel`, so every shell renders `view()` identically and
forwards the same `Event`s. The concrete rule:

- **The current screen/route is `ViewModel.route`.** It is a core-local `Facet`
  enum `CurrentRoute::{ DeckList, Cards, Notes, Study, DeckOptions }` — the single
  flat source of truth for the top-level destination. A shell renders exactly one
  branch from `match vm.route { … }` and must **not** introduce its own
  `active_view`/`nav_selected`/`route` signal (a `String`-based shell-local route
  drifted here for US-4.12/US-4.13 and was removed). The deck selection fields
  (`ViewModel.selected_deck` + `selected_deck_view`) remain for the two deck
  panels, but the authoritative "which top-level screen" is `route`.

- **Navigation is an `Event`, and the core chains the follow-up fetch.** Opening
  a deck's Study view is `Event::OpenDeck { deck_id }` (sets `route = Study`);
  opening its Options view is `Event::OpenDeckOptions { deck_id }` (sets
  `route = DeckOptions`). Top-level navigation is `Event::ShowDeckList` /
  `ShowCards` / `ShowNotes` — each **wins over an open deck** by clearing the
  deck selection + study state (like `CloseDeck`). The core auto-chains
  `StartStudy` (for `OpenDeck`) or `DeckOptionsRequested` (for
  `OpenDeckOptions`) and returns a `Render`. A shell therefore **forwards the
  event only** — it does not fire `StartStudy`/`DeckOptionsRequested` itself, or
  the fetch would happen twice.

- **Back-navigation resets the route in the core.** Leaving a deck is
  `Event::CloseDeck` (sets `route = DeckList`); the core clears `selected_deck`
  and resets `selected_deck_view` to `Study`. The shell does not need to reset
  anything — the next `OpenDeck`/`OpenDeckOptions` lands on the requested panel.

- **Transient UI state stays shell-local.** While the *route* belongs to the
  core, purely presentational state that no behaviour depends on (e.g. the
  Leptos shell's card `revealed` flag, an expanded/collapsed tree) may live in
  the shell. The test: if another shell can't see it and no `Event`/`ViewModel`
  field needs it, it may be shell-local; anything that affects *what the user
  can do* (which screen, which deck) is core-owned (i.e. `route`).

This is the Crux-idiomatic answer to routing: URLs are web-only and would
duplicate core state. All shells share one routing model carried by the
`ViewModel` + `Event`s, not per-shell URL frameworks. (The React shell is the
sole web target now; it maps `ViewModel.route` ↔ a hash-based URL projection —
see its `router.ts`/`use-hash-router.ts` — but still renders from `route`.)

## 4. Feature gating (permissions)

The core resolves each user's capabilities server-side (`US-9.5`) and exposes
them as `ViewModel.permissions` (a `Facet`-friendly struct of booleans). The
shell's job is **UX gating only** — hiding (or dimming/locking) what the user
isn't allowed to do. The server enforces every permission regardless; the client
must merely mirror it so the two never drift.

- **Read `permissions`, never re-derive a role.** The shell must not hard-code
  `is_teacher`/`is_admin` checks or inspect `UserRole`. The only source of truth
  is `ViewModel.permissions.*`: `can_administer_school`, `can_manage_users`,
  `can_manage_decks`, `can_manage_notes`, `can_manage_presets`,
  `can_manage_note_types`, `can_manage_tags`, `can_manage_classes`,
  `can_view_dashboard`, `can_view_analytics`.

- **Study is a separate layer.** Study is per-deck, gated by
  `DeckSummary.studyable` — **not** in `permissions`. Never conflate the two:
  anyone with a study grant has `studyable == true` regardless of role.
  Study-side card actions (bury/suspend/reschedule/flag) are student-per-card and
  are therefore governed by study access, not the management permission bundle.

- **Hide vs. lock.** For management affordances, prefer *hiding* what the user
  can't do (e.g. an "assign preset" picker). Where a read-only *view* should
  remain reachable (e.g. the deck-options preset), keep the view but lock the
  edit/save controls — dim the form and omit the Save button, with a
  "you don't have permission" hint. This mirrors the existing `studyable`
  disabled-row pattern.

- **If a capability is missing, file a carve-out.** Do not invent a shell-local
  permission check. If the `ViewModel` lacks a field a new affordance needs,
  request it from the core agent rather than approximating it in the shell.

- **New screens inherit the pattern.** When a management screen (decks, notes,
  note-types, tags, classes, users, dashboard/analytics) lands, thread
  `vm.permissions` the same way: gate each affordance on the matching `can_*`
  field. Since `PermissionsView` is server-derived, a future DB-backed
  permission table will not require shell changes.

## 5. The effect loop (canonical shape)

Every shell implements this loop. The Rust example below is illustrative of the
typed in-process path; translate `task::spawn_local` + `async` to each platform's
concurrency idiom (Swift `Task`, Kotlin `viewModelScope` + `suspend`, C# `async`,
or the React shell's `core.ts` effect loop).

```rust
fn process_effect(core: &AppCore, effect: Effect, render: WriteSignal<ViewModel>) {
    match effect {
        Effect::Render(_) => {
            render.update(|view| *view = core.view());
        }
        Effect::Http(mut request) => {
            task::spawn_local({
                let core = core.clone();
                async move {
                    let response = http::request(&request.operation).await;
                    for effect in core.resolve(&mut request, response.into()).expect("resolve http") {
                        process_effect(&core, effect, render);
                    }
                }
            });
        }
        Effect::KeyValue(mut request) => {
            task::spawn_local({
                let core = core.clone();
                async move {
                    let result = kv::execute(&request.operation).await;
                    for effect in core.resolve(&mut request, result).expect("resolve kv") {
                        process_effect(&core, effect, render);
                    }
                }
            });
        }
    }
}
```

Key points:

- `process_effect` takes `Effect` **by value** (not `&Effect`) because `resolve`
  needs to move the request.
- The effect payload is a `crux_core::Request<Op>`; the *actual* operation is at
  `request.operation`.
- `resolve` returns a new batch of effects (usually just `Render`); recurse over
  them, don't drop them.

## 6. Implementing each capability

### HTTP (`crux_http`)

The shell performs the fetch and returns a `crux_http::Result<HttpResponse>`
(`HttpResponse::status(status).body(bytes).build()`). Reference: the React
shell's `core.client.ts` (`fetch` — method/headers/body → `HttpResponse`).

- The core sends a `crux_http::protocol::HttpRequest` (plain `method`/`url`/
  `headers`/`body` as `String`/`Vec<u8>`). Validate nothing — pass through to the
  native client.
- Handle at least `GET` and `POST`; add more verbs as the core needs them.
- Errors map to `HttpError::Io(String)` (or the platform-appropriate variant).

### Key-value (`crux_kv`)

The shell persists bytes and returns a `crux_kv::KeyValueResult` (`Ok { response:
KeyValueResponse::Get/Set/Delete { .. } }`). Reference: the React shell's
`core.client.ts` (`localStorage` via `getItem`/`setItem`/`removeItem`).

- `Get { key }` → `KeyValueResponse::Get { value: Value::Bytes(v) | Value::None }`.
- `Set { key, value }` → store, return `KeyValueResponse::Set { previous }`.
- `Delete { key }` → remove, return `KeyValueResponse::Delete { previous }`.
- On platform error, return `KeyValueResult::Err { error: KeyValueError::Other { .. } }`.

### Time (`crux_time`) — when added

`crux_time` is not yet a dependency. When a story needs it, the shell supplies
platform time and the pattern is identical: an `Effect::Time(op)` variant resolved
with the platform's clock.

## 7. Where a shell's work is *specified*

A shell agent does **not** read the user stories and invent behaviour — it
satisfies the **shell contract** and the **coverage matrix**:

- **`ROADMAP.md`** ([`docs/process/ROADMAP.md`](../process/ROADMAP.md)) — each story ends with a `Shell contract` checklist (render X,
  forward Y, execute Z). That is the shell's work order.
- **`SCREENS_SUPPORT.md`** ([`docs/support/screens.md`](../support/screens.md)) — the "Shell coverage" matrix is the parity
  ledger; tick your shell's column as you complete a contract.

If the contract is silent on something a shell needs (an ambiguous prop, a
missing event), ask — don't invent a convention. The contract is the interface
between the core agent and the shell agent.

## 8. Per-shell gotchas (live here, not in the shared docs)

- **SwiftUI / WinUI / Compose** — FFI shells; see [`CLIENT.md`](./CLIENT.md) §BoltFFI for
  the binding + typegen flow (`boltffi generate <lang>`).
- **React** (`client/shells/react/`) — the primary web shell as of stage 4. React
  Router (framework mode), SPA (`ssr: false`), non-Rust FFI shell driving the
  core over the `Bridge` as WASM + `bincode`. Toolchain + decisions:
  - **Build**: `boltffi pack wasm` (→ `shared` npm package) + `codegen
    --language typescript` (→ `shared_types`), both pinned to the same BoltFFI
    version. `@boltffi/runtime` is pinned to match `boltffi_cli` (0.30.1) via a
    `pnpm-workspace.yaml` override — a version skew here breaks `CoreFfi` init.
  - **Styling**: shadcn/ui over **Base UI** + Tailwind v4 (no daisyUI). Components
    own their styling; the import alias is `~/` (not `@/`). Base UI `GroupLabel`
    must sit inside a `Group` (Select `SelectLabel` in `SelectGroup`, Dropdown
    `DropdownMenuLabel` in `DropdownMenuGroup`).
  - **Routing (Caveat A = A2)**: React Router owns the URL/history; the rendered
    screen still reads `ViewModel.route` (single source of truth). Web-local
    `router.ts` mirrors route↔hash and turns `hashchange`/deep-links back into
    `Show*`/`OpenDeck*` events (see `use-hash-router.ts`).
  - **State**: single `CoreProvider` holds the latest `ViewModel`; controls are
    controlled (`value` in from `ViewModel`, event out). Form inputs are
    shell-local `useState` (correct — they commit via a `Save` event).
  - **Browser table**: TanStack Table v9 in **manual mode** (sort/filter/
    pagination stay server-owned via `CardsRequested`/`NotesRequested`; TanStack
    only models columns/rows).
  - **Study card transitions**: the study screen **double-buffers** the card
    iframe — the current frame stays mounted and visible while the next frame
    loads **behind** it, and is raised on `anki:rendered`. The only guarantee is
    that the previous iframe stays until the new one is ready, so there is no
    flicker from a *missing* iframe. A brief content flicker during the new
    document's load is **expected and accepted**: Anjuman renders every
    side/card as a fresh sandboxed iframe, whereas Anki updates the existing
    card DOM in place. An optional cross-fade (**Fade in new card** in
    Settings → Appearance, off by default, `localStorage`-backed like the theme)
    can mask it. See [`support/anki-parity.md`](../support/anki-parity.md) §2.3.1.
  - **Gotchas**: generated code needs `verbatimModuleSyntax:false`; WASM-dependent
    modules must be `.client.ts(x)` (SPA prerender would otherwise import the wasm
    package server-side); generated KV bytes are `number[]` vs HTTP `Uint8Array`;
    `int64` is `bigint` in the generated types.

Add a section here for each shell as it is implemented.

## 9. Styling & self-containment

The Leptos shell (and its daisyUI/Tailwind styling contract) has been removed; the
React shell is the sole web target. Its styling contract — shadcn/ui over Base UI
+ Tailwind v4, components owning their styling, no scoped CSS — is recorded in
§8 (React bullet) and [`REACT_SHELL_PLAN.md`](./REACT_SHELL_PLAN.md) §2.
