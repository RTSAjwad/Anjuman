# Template-JS sandbox security model

> **Status:** spec (Phase 0 deliverable). This is the contract the template-JS
> runtime (Phase 4) implements, and the security tests (Phase 7) verify.
>
> Plan: [`docs/client/IMPORT_AND_SEED_PLAN.md`](../client/IMPORT_AND_SEED_PLAN.md)
> §6 Phase 4 + §7. Roadmap: stage 12. Rendering semantics:
> [`template-semantics.md`](./template-semantics.md).

Imported deck templates may contain arbitrary **JavaScript**. That script is
**untrusted**: it comes from user-supplied `.apkg` files. This document defines
the isolation boundary, the exact API surface exposed to card scripts, and the
guarantees the implementation must uphold.

## 1. Threat model

Card script is treated as hostile. It must **not** be able to:

- reach the host application's DOM, JS objects, or `window.parent`/`opener`;
- read or write app-origin storage (`localStorage`, `sessionStorage`,
  IndexedDB, cookies) or the user's JWT;
- make network requests (exfiltrate data, beacon, WebSocket, load remote code);
- navigate the app, open windows, submit forms, or download files;
- run unbounded (infinite loops / runaway timers).
- access anything from Anki's add-on/Python layer.

## 2. Isolation: sandboxed iframe with an opaque origin

Each card renders in its **own `<iframe>`** with:

```
sandbox="allow-scripts"
```

and **only** that flag. Explicitly **not** granted: `allow-same-origin`,
`allow-top-navigation*`, `allow-popups`, `allow-forms`, `allow-modals`,
`allow-downloads`, `allow-pointer-lock`, `allow-presentation`, `allow-storage-access-by-user-activation`.

Consequences (enforced by the platform):

- The frame runs at an **opaque origin** (`null`); it cannot read the app origin's
  DOM, storage, or cookies, and `window.parent` is cross-origin (its properties
  throw).
- `allow-same-origin` is deliberately omitted — leaving it in would let the
  frame remove its own sandbox and reach the app.
- The card document is assembled by the server/core and loaded via `srcdoc` (or
  a `blob:` URL), so **no app script** runs in the frame's origin before the CSP
  is active.

## 3. Content-Security-Policy (no network)

Every card document begins with this CSP as the **first element in `<head>`**
(a `<meta http-equiv="Content-Security-Policy">`), and the serving route also
sends the same policy as a response header (defense in depth):

```
default-src 'none';
script-src 'unsafe-inline' <bundled-mathjax-url>;
style-src 'unsafe-inline';
img-src <media-origin> data: blob:;
media-src <media-origin> data: blob:;
font-src <media-origin>;
connect-src 'none';
frame-src 'none';
child-src 'none';
worker-src 'none';
object-src 'none';
base-uri 'none';
form-action 'none';
```

Rationale:

- **`script-src 'unsafe-inline'`** is required because templates embed inline
  `<script>`. **`'unsafe-eval'` is NOT granted**, so `eval` / `new Function` /
  `setTimeout("code")` are blocked. The only external script allowed is the
  bundled MathJax (local, content-hashed); there are no remote script hosts.
- **`connect-src 'none'`** blocks `fetch`, `XMLHttpRequest`, `WebSocket`,
  `EventSource`, and `navigator.sendBeacon` — no exfiltration channel.
- **`img-src`/`media-src`** are limited to the media origin + `data:`/`blob:` so
  a template cannot use `<img>` as an exfil beacon to an arbitrary host.
- **`default-src 'none'` + `frame-src`/`object-src 'none'`** forbid nested
  frames, plugins, and any resource type not explicitly listed.
- **`base-uri 'none'` / `form-action 'none'`** prevent base-tag hijacking and
  form submission.

### Media origin

Media URLs referenced by cards are **signed, short-lived capability URLs** on a
**separate media origin** (not the authenticated app origin). This means the
opaque-origin card frame loads images/audio without relying on ambient cookies,
and a malicious template can only ever load media it was already handed — never
arbitrary app endpoints. `GET /media/{id}` authorizes by deck access (Phase 5)
and the signed token (see that phase).

## 4. The Anki JS API shim (exact surface)

Card scripts see only a **minimal, documented** surface. Everything else is
absent (references throw inside the sandbox, are caught, and reported as a card
script error).

Provided globals:

| Global | Signature | Behaviour |
|---|---|---|
| `pycmd` | `pycmd(cmd: string): void` | Sends a command to the host over the validated channel. Unknown/allow-listed-off commands are **no-ops** (§5). |
| `anki` | `{ qFade(el: Element, ...): void }` (and only the members listed below) | The documented Anki helper namespace. |

Initial `anki.*` allowlist (the surface we commit to shimming):

- `anki.qFade(element, from, to, duration)` — the fade helper used by the sample
  deck's timer/toggle script.

Standard, but bounded:

- `setTimeout` / `clearTimeout` / `setInterval` / `clearInterval` — available;
  all timers are tracked and cleared when the card frame is torn down.
- Normal DOM (`document`, `window`, `getElementById`, events) **within the
  opaque-origin frame only**.

Explicitly **not** provided (deliberate surface reduction; general-case decks
that need them degrade — a `ReferenceError` is caught and surfaced as a script
error rather than a crash):

- `$` / jQuery / Underscore and other third-party libraries.
- Any `anki.*` member not listed above.
- `localStorage`, `sessionStorage`, `indexedDB`, `document.cookie` (opaque origin
  denies these anyway).

## 5. `pycmd` allowlist

`pycmd` commands are matched against a **central allowlist**; anything not listed
(including every add-on command) is a **no-op** (add-on-less parity). Initial
allowlist:

| Command | Effect |
|---|---|
| `ans` | Reveal the answer (front → back). |
| `play:<name>` | Play a media file, resolved through the media map / media origin only. |

The allowlist lives in one place (core) and is unit-tested: an unknown command
must produce no host action and no error.

## 6. Messaging protocol (host ⇄ sandbox)

The only host interaction is a narrow `postMessage` protocol. The host validates
`event.source === iframe.contentWindow` (and, where applicable, the expected
opaque origin) before acting; payloads are treated as untrusted.

Sandbox → host:

| Message | Meaning |
|---|---|
| `{type:"anki:ready"}` | Document parsed, API shim installed. |
| `{type:"anki:rendered", height}` | Template scripts finished; host may size/append. |
| `{type:"anki:resize", height}` | Content height changed. |
| `{type:"anki:pycmd", cmd}` | A `pycmd` call (already allowlist-filtered host-side too). |
| `{type:"anki:key", key, shiftKey, ctrlKey, altKey, metaKey, repeat}` | A reviewer key pressed while focus is in the frame (bubble phase). The shim skips editable targets, IME composition, and keys a template script already handled (`defaultPrevented`), then `preventDefault`s the frame default (Space scroll) unless Ctrl/Cmd/Alt is held. The host applies its Anki keymap. |
| `{type:"anki:error", message}` | A caught template-script error (logged, shown as a muted notice). |

Host → sandbox:

| Message | Meaning |
|---|---|
| `{type:"anki:init", payload}` | Media URL map + flags (e.g. night mode). |
| `{type:"anki:show-answer"}` | Render the back side (or front→back transition). |
| `{type:"anki:replay"}` | Replay the media names queued in `window.__anjumanReplay` (injected by the server). On the answer side this is the question (front) sounds followed by the answer (back) sounds, unless the deck skips the question; the front replays its own sounds. Falls back to the side's own `[sound:]` controls. The shim ignores messages whose `source` is not `window.parent`, and is a no-op when the queue is empty. |

The host never forwards raw objects; only JSON-serialisable primitives cross.

## 7. Execution timeouts / runaway termination

- A per-card **watchdog** waits for `anki:ready` (e.g. ≤ 500 ms) and
  `anki:rendered` (e.g. ≤ 2 s total). If a deadline passes, the host **removes
  the iframe** and renders a “card script timed out” placeholder (and logs it).
- Timers created by script (`setInterval`) are bounded/cleared at teardown so a
  periodic callback cannot keep the frame alive.
- Hard-kill caveat: a **synchronous** infinite loop cannot be pre-empted from the
  same thread. Mitigations: card frames are served from a **distinct origin** so
  the platform can host them in a separate process, and the host discards the
  frame on timeout. A frame that never yields is replaced, not waited on.
- Network egress is impossible regardless (§3), so even a run-away script cannot
  exfiltrate.

## 8. What the security tests must prove (Phase 4/7)

For a set of hostile templates, assert:

1. `window.parent.document` / `window.top.*` access throws (opaque origin).
2. `localStorage`, `sessionStorage`, `indexedDB`, `document.cookie` are
   inaccessible/throw.
3. `fetch`, `XMLHttpRequest`, `WebSocket`, `sendBeacon`, and `<img src="https://evil">`
   are blocked (no request leaves the browser; assert zero network in the e2e
   harness).
4. `eval` / `new Function` / `setTimeout("…")` are blocked (no `unsafe-eval`).
5. `pycmd("some-addon-command")` is a no-op; allow-listed commands work.
6. `window.open`, top-level navigation, form submission, and downloads are
   blocked.
7. An infinite loop / endless `setInterval` is terminated within the timeout and
   the placeholder is shown.
8. Normal rendering (conditionals, cloze, media, CSS, the sample deck's timer
   script using `document` + `anki.qFade`) still works.

## 9. Non-goals

- Add-on/Python integration (out of scope by design).
- Trusting templates to be well-behaved — the boundary must hold even for
  actively malicious content.
