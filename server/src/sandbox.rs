//! Secure template-JS runtime support — stage 12, Phase 4.
//!
//! Anki card templates may contain arbitrary JavaScript from a user-supplied
//! `.apkg`; that script is **untrusted**. The security boundary is a sandboxed
//! iframe (shell-side, Phase 8) plus a strict CSP and a minimal Anki-JS shim
//! (built here). This module owns:
//!
//! - the **CSP** string (no network, no `unsafe-eval`),
//! - the **`pycmd` allowlist** (add-on commands are no-ops),
//! - the **Anki JS API shim** source (`pycmd`, `anki.qFade`, bounded timers,
//!   error reporting, host handshake),
//! - a **self-contained card document builder** that puts the CSP first, injects
//!   the note-type styling and the shim, then the rendered card side.
//!
//! The exact contract is [`docs/support/template-js-sandbox.md`]; browser-run
//! security assertions live in the Phase 7 Playwright suite.

/// The `sandbox` attribute the shell must put on the card `<iframe>`. Note the
/// deliberate absence of `allow-same-origin` (and every other token).
#[must_use]
pub fn iframe_sandbox_attr() -> &'static str {
    "allow-scripts"
}

/// Commands accepted by `pycmd`. Anything else (including every add-on command)
/// is a **no-op** (add-on-less Anki parity).
pub const PYCMD_ALLOWLIST: &[&str] = &["ans"];

/// True if a `pycmd` command is allowed. `play:<name>` (media playback) is
/// allowed for any non-empty `<name>`; everything else must be in
/// [`PYCMD_ALLOWLIST`].
#[must_use]
pub fn is_pycmd_allowed(cmd: &str) -> bool {
    let cmd = cmd.trim();
    if cmd.is_empty() {
        return false;
    }
    if PYCMD_ALLOWLIST.contains(&cmd) {
        return true;
    }
    match cmd.strip_prefix("play:") {
        Some(name) => !name.is_empty(),
        None => false,
    }
}

/// Build the strict CSP for a card document. `media_origin` is the absolute
/// origin serving `GET /media/{id}` (e.g. `https://app.example`); when empty,
/// only `data:`/`blob:` images are allowed.
///
/// Invariants: `default-src 'none'`, `connect-src 'none'` (no network egress),
/// no `'unsafe-eval'`, no remote script/style hosts.
#[must_use]
pub fn csp(media_origin: &str) -> String {
    let media_prefix = if media_origin.is_empty() {
        String::new()
    } else {
        format!("{media_origin} ")
    };
    format!(
        "default-src 'none'; \
         script-src 'unsafe-inline'; \
         style-src 'unsafe-inline'; \
         img-src {media_prefix}data: blob:; \
         media-src {media_prefix}data: blob:; \
         font-src {media_prefix}; \
         connect-src 'none'; \
         frame-src 'none'; \
         child-src 'none'; \
         worker-src 'none'; \
         object-src 'none'; \
         base-uri 'none'; \
         form-action 'none'"
    )
}

/// The minimal Anki JS API shim injected before any template script.
///
/// It exposes only `pycmd` (forwarded to the host, which enforces the allowlist)
/// and `anki.qFade`; it tracks `setInterval` for teardown, reports uncaught
/// errors to the host, and emits the `anki:ready` / `anki:rendered` handshake the
/// host watchdog uses. It deliberately adds **no** other capabilities.
#[must_use]
pub fn shim_js() -> &'static str {
    r#"(function () {
  "use strict";
  function send(type, extra) {
    var msg = { type: type };
    if (extra) {
      for (var k in extra) {
        if (Object.prototype.hasOwnProperty.call(extra, k)) { msg[k] = extra[k]; }
      }
    }
    try { parent.postMessage(msg, "*"); } catch (e) {}
  }
  // --- audio playback ---
  // Media is resolved internally from the injected name -> URL map, so
  // pycmd("play:<name>") and replay work with no host round-trip (and no
  // network beyond the signed media URLs already in the CSP).
  var currentAudio = null;
  var audioGen = 0;
  function stopAudio() {
    if (currentAudio) {
      try { currentAudio.pause(); currentAudio.currentTime = 0; } catch (e) {}
      currentAudio = null;
    }
  }
  function playName(name, done) {
    try {
      var url = (window.__anjumanMedia || {})[name];
      if (!url) { if (done) { done(); } return; }
      var audio = new Audio(url);
      currentAudio = audio;
      var finished = false;
      function finish() { if (!finished) { finished = true; if (done) { done(); } } }
      audio.addEventListener("ended", finish);
      audio.addEventListener("error", finish);
      var p = audio.play();
      if (p && p.catch) { p.catch(function () { finish(); }); }
    } catch (e) { if (done) { done(); } }
  }
  function playQueue(names) {
    stopAudio();
    var gen = ++audioGen; // supersedes any in-flight queue
    var i = 0;
    function next() {
      if (gen !== audioGen) { return; }
      if (i >= names.length) { return; }
      playName(names[i++], next);
    }
    next();
  }
  // Sound names on the current side, in document order (each replay control
  // carries data-pcmd="play:<name>").
  function sideSounds() {
    var out = [];
    try {
      var els = document.querySelectorAll("[data-pcmd]");
      for (var i = 0; i < els.length; i++) {
        var cmd = els[i].getAttribute("data-pcmd") || "";
        if (cmd.indexOf("play:") === 0) { out.push(cmd.slice(5)); }
      }
    } catch (e) {}
    return out;
  }
  function replaySide() { playQueue(window.__anjumanReplay || sideSounds()); }
  function autoplaySide() { playQueue(sideSounds()); }

  window.pycmd = function (cmd) {
    cmd = String(cmd);
    try {
      if (cmd.indexOf("play:") === 0) {
        var name = cmd.slice(5);
        if (name) { playQueue([name]); }
      }
    } catch (e) {}
    try { send("anki:pycmd", { cmd: cmd }); } catch (e) {}
  };

  // Host -> frame replay (the shell's "Replay audio" button / R shortcut).
  window.addEventListener("message", function (e) {
    try {
      if (e.source !== window.parent) { return; }
      var d = e.data;
      if (d && d.type === "anki:replay") { replaySide(); }
    } catch (err) {}
  });

  // Frame -> host reviewer keys. The host owns the Anki keymap; forwarding keeps
  // shortcuts working after focus moves into the card (clicking a link, the
  // inline replay button, or the card body). Typing (editable targets, IME
  // composition) and keys a template script already handled are left alone.
  function isEditableTarget(el) {
    try {
      if (!el) { return false; }
      var tag = (el.tagName || "").toUpperCase();
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") { return true; }
      return el.isContentEditable === true;
    } catch (e) { return false; }
  }
  document.addEventListener("keydown", function (e) {
    try {
      if (e.isComposing) { return; }
      if (isEditableTarget(e.target)) { return; }
      if (e.defaultPrevented) { return; }
      send("anki:key", {
        key: e.key,
        shiftKey: e.shiftKey,
        ctrlKey: e.ctrlKey,
        altKey: e.altKey,
        metaKey: e.metaKey,
        repeat: e.repeat
      });
      // Stop the frame's default (e.g. Space scrolling) for keys the host may
      // act on. Leave Ctrl/Cmd/Alt combos native (copy/paste, devtools).
      if (!(e.ctrlKey || e.metaKey || e.altKey)) { e.preventDefault(); }
    } catch (err) {}
  });

  window.anki = {
    qFade: function (el) {
      try {
        if (el && el.style) {
          el.style.transition = "opacity .3s";
          el.style.opacity = "1";
        }
      } catch (e) {}
    }
  };
  window.addEventListener("error", function (e) {
    send("anki:error", { message: String((e && (e.message || e.error)) || "error") });
  });
  var timers = [];
  var nativeSetInterval = window.setInterval;
  window.setInterval = function () {
    var id = nativeSetInterval.apply(window, arguments);
    timers.push(id);
    return id;
  };
  window.addEventListener("pagehide", function () {
    for (var i = 0; i < timers.length; i++) {
      try { clearInterval(timers[i]); } catch (e) {}
    }
    timers = [];
    try { stopAudio(); } catch (e) {}
  });
  document.addEventListener("DOMContentLoaded", function () {
    send("anki:ready");
    try { send("anki:resize", { height: document.documentElement.scrollHeight }); } catch (e) {}
    // Autoplay the side's own sounds unless the deck opted out. (Replay, via the
    // host, additionally includes the question sounds on the answer side.)
    try { if (window.__anjumanAutoPlay) { autoplaySide(); } } catch (e) {}
  });
  window.addEventListener("load", function () {
    // `anki:rendered` is a true "painted" signal: wait for images to decode and
    // fonts to settle, then for a paint (double rAF), before telling the host —
    // so the shell reveals a fully-formed card instead of flickering as media
    // decodes and text reflows on font swap. Every await swallows errors so a
    // broken image/font can never hang the handshake.
    var decodes = [];
    try {
      decodes = Array.prototype.slice.call(document.images || []).map(function (img) {
        return (img.decode ? img.decode() : Promise.resolve()).then(function () {}, function () {});
      });
    } catch (e) {}
    var fonts = (document.fonts && document.fonts.ready)
      ? document.fonts.ready.then(function () {}, function () {})
      : Promise.resolve();
    Promise.all(decodes.concat([fonts])).then(function () {
      requestAnimationFrame(function () {
        requestAnimationFrame(function () { send("anki:rendered"); });
      });
    });
  });
})();"#
}

/// The card dark style (night palette + body classes). Light rendering ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CardDarkStyle {
    /// Anki desktop + AnkiMobile: `nightMode night_mode`, canvas `#2c2c2c`.
    #[default]
    Anki,
    /// Anjuman: matches the app chrome's dark `--background`/`--foreground` so the
    /// card blends with the top/bottom bars. Same class set as [`Self::Anki`];
    /// only the palette differs (oklch tokens).
    Anjuman,
    /// AnkiDroid night: `night_mode nightMode`, canvas `#000`.
    AnkiDroid,
    /// AnkiDroid "Dark" theme: additionally `ankidroid_dark_mode`, canvas `#303030`.
    AnkiDroidDark,
}

impl CardDarkStyle {
    /// Normalize a query value: `"anjuman"` / `"ankidroid"` /
    /// `"ankidroid-dark"` select those styles; anything else (including missing)
    /// is [`CardDarkStyle::Anki`].
    #[must_use]
    pub fn from_query(value: Option<&str>) -> Self {
        match value {
            Some("anjuman") => Self::Anjuman,
            Some("ankidroid") => Self::AnkiDroid,
            Some("ankidroid-dark") => Self::AnkiDroidDark,
            _ => Self::Anki,
        }
    }

    /// The canonical style string, echoed on [`anjuman_contracts::study::CardFrame`].
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Anki => "anki",
            Self::Anjuman => "anjuman",
            Self::AnkiDroid => "ankidroid",
            Self::AnkiDroidDark => "ankidroid-dark",
        }
    }
}

/// Options for [`build_card_document`].
#[derive(Debug, Clone, Default)]
pub struct SandboxOptions {
    /// Absolute origin serving media (`""` = only `data:`/`blob:`).
    pub media_origin: String,
    /// Emit night-mode styling (`.nightMode`/`.night_mode` on `<body>`).
    pub night_mode: bool,
    /// The night-mode palette/className set to use when `night_mode` is true.
    pub card_dark_style: CardDarkStyle,
    /// `original_name -> absolute media URL`. Injected into the document so the
    /// shim can resolve `pycmd("play:<name>")` internally.
    pub media: std::collections::HashMap<String, String>,
    /// Autoplay the side's sounds on load. `false` when the deck's
    /// `dont_play_audio_automatically` option is set (Anki parity).
    pub autoplay_audio: bool,
    /// The 0-based ordinal of the card's template. Used to put Anki's
    /// `card card{N}` (1-based) classes on `<body>`.
    pub card_ord: i64,
    /// Sound names the replay action should play, in order. On the answer side
    /// this is the question (front) sounds followed by the answer (back) sounds
    /// (Anki's `replay_audio`), unless the deck sets
    /// `skip_question_when_replaying_answer`. Injected as `window.__anjumanReplay`.
    pub replay_sounds: Vec<String>,
}

/// Assemble a self-contained sandboxed card document for one rendered side.
///
/// The CSP `<meta>` is the **first** element in `<head>`; the note-type styling
/// and the shim are injected; the unwrapped rendered side is placed in
/// `<div id="qa">` (Anki's content root). Feed the result to an iframe with
/// [`iframe_sandbox_attr`] and no `allow-same-origin`.
///
/// Anki desktop/AnkiMobile night base (canvas `#2c2c2c`, fg `#fcfcfc`). Injected
/// **after** the note-type styling so `.card.nightMode` author overrides still
/// win; `:root` defines Anki's `--canvas`/`--fg` variables. Only LaTeX and
/// drawings are inverted — never arbitrary images.
const NIGHT_MODE_ANKI: &str = "\
:root { --canvas: #2c2c2c; --fg: #fcfcfc; }\n\
body.nightMode { background-color: var(--canvas); color: var(--fg); }\n\
.nightMode .latex { filter: invert(100%); }\n\
.nightMode img.drawing { filter: invert(1) hue-rotate(180deg); }\n";

/// "Anjuman" night base: matches the app chrome's dark `--background` /
/// `--foreground` so the card blends with the top/bottom bars. Same class set as
/// Anki so author `.card.nightMode` / `var(--canvas)` overrides keep binding; only
/// the palette tokens differ (kept in `oklch` for a pixel-exact match with the
/// shell theme).
const NIGHT_MODE_ANJUMAN: &str = "\
:root { --canvas: oklch(0.145 0 0); --fg: oklch(0.985 0 0); }\n\
body.nightMode { background-color: var(--canvas); color: var(--fg); }\n\
.nightMode .latex { filter: invert(100%); }\n\
.nightMode img.drawing { filter: invert(1) hue-rotate(180deg); }\n";

/// AnkiDroid night base (black canvas, white foreground).
const NIGHT_MODE_ANKIDROID: &str = "\
body.night_mode { background-color: #000; color: #fff; }\n\
.nightMode .latex { filter: invert(100%); }\n\
.night_mode .replay-button svg { fill: #fff; }\n";

/// AnkiDroid "Dark" theme extra (canvas `#303030`).
const NIGHT_MODE_ANKIDROID_DARK_EXTRA: &str = "\
body.ankidroid_dark_mode { background-color: #303030; }\n";

/// Anki's reviewer `replay-button` rules, verbatim (`ts/reviewer/reviewer.scss`).
/// The theming hooks are the `replay-button` class and the element selectors
/// `svg circle` / `svg path` (no per-element classes). Injected **before** the
/// note-type styling so deck-authored `.replay-button …` rules win at equal
/// specificity — matching Anki, where `reviewer.css` precedes the card's inline
/// `<style>`. Desktop keeps the white disc / grey glyph in both themes;
/// AnkiDroid's night override lives in its style base.
const AUDIO_BASE: &str = "\
.replay-button { text-decoration: none; display: inline-flex; vertical-align: middle; margin: 3px; }\n\
.replay-button svg { width: 40px; height: 40px; }\n\
.replay-button svg circle { fill: #fff; stroke: #414141; }\n\
.replay-button svg path { fill: #414141; }\n";

#[must_use]
pub fn build_card_document(rendered_side: &str, styling: &str, opts: &SandboxOptions) -> String {
    let csp = csp(&opts.media_origin);
    // `<body>` carries `card card{N}` plus night-mode classes on `<body>`; the
    // side lives in `<div id="qa">` (no `.card` wrapper). The night class set and
    // base palette depend on the requested dark style; the style is ignored in
    // light mode.
    let card_class = format!("card card{}", opts.card_ord + 1);
    let (body_class, night_base) = if !opts.night_mode {
        (card_class, String::new())
    } else {
        match opts.card_dark_style {
            CardDarkStyle::Anki => (
                format!("{card_class} nightMode night_mode"),
                NIGHT_MODE_ANKI.to_string(),
            ),
            CardDarkStyle::Anjuman => (
                format!("{card_class} nightMode night_mode"),
                NIGHT_MODE_ANJUMAN.to_string(),
            ),
            CardDarkStyle::AnkiDroid => (
                format!("{card_class} night_mode nightMode"),
                NIGHT_MODE_ANKIDROID.to_string(),
            ),
            CardDarkStyle::AnkiDroidDark => (
                format!("{card_class} night_mode nightMode ankidroid_dark_mode"),
                format!("{NIGHT_MODE_ANKIDROID}{NIGHT_MODE_ANKIDROID_DARK_EXTRA}"),
            ),
        }
    };
    let shim = shim_js();
    // The media map is data; escape `<` so a crafted name cannot break out of
    // the inline `<script>` (JSON escapes it as \u003c).
    let media_json = serde_json::to_string(&opts.media)
        .unwrap_or_else(|_| "{}".to_string())
        .replace('<', "\\u003c");
    let autoplay = if opts.autoplay_audio { "true" } else { "false" };
    // The replay queue is data; escape `<` so a crafted name cannot break out of
    // the inline `<script>`.
    let replay_json = serde_json::to_string(&opts.replay_sounds)
        .unwrap_or_else(|_| "[]".to_string())
        .replace('<', "\\u003c");
    format!(
        "<!doctype html>\n\
<html>\n\
<head>\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<style>\n{AUDIO_BASE}\n{styling}\n{night_base}\nhtml,body{{margin:0;padding:0;}}\nimg{{max-width:100%;}}\n</style>\n\
</head>\n\
<body class=\"{body_class}\">\n\
<script>window.__anjumanMedia = {media_json}; window.__anjumanAutoPlay = {autoplay}; window.__anjumanReplay = {replay_json};</script>\n\
<script>{shim}</script>\n\
<div id=\"qa\">{rendered_side}</div>\n\
</body>\n\
</html>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_attr_has_no_same_origin() {
        assert_eq!(iframe_sandbox_attr(), "allow-scripts");
        assert!(!iframe_sandbox_attr().contains("allow-same-origin"));
    }

    #[test]
    fn csp_forbids_network_and_eval() {
        let policy = csp("https://media.example");
        assert!(policy.contains("default-src 'none'"));
        assert!(policy.contains("connect-src 'none'"));
        assert!(policy.contains("script-src 'unsafe-inline'"));
        assert!(policy.contains("style-src 'unsafe-inline'"));
        assert!(policy.contains("img-src https://media.example data: blob:"));
        assert!(policy.contains("media-src https://media.example data: blob:"));
        assert!(policy.contains("frame-src 'none'"));
        assert!(policy.contains("object-src 'none'"));
        assert!(policy.contains("base-uri 'none'"));
        assert!(policy.contains("form-action 'none'"));
        // Must NOT relax the dangerous directives.
        assert!(!policy.contains("unsafe-eval"));
        assert!(!policy.contains("unsafe-hashes"));
        assert!(!policy.contains("script-src *"));
        assert!(!policy.contains("connect-src *"));
    }

    #[test]
    fn csp_without_media_origin_only_allows_data_and_blob() {
        let policy = csp("");
        assert!(policy.contains("img-src data: blob:"), "{policy}");
        assert!(!policy.contains("https://"));
    }

    #[test]
    fn pycmd_allowlist_is_addon_less() {
        assert!(is_pycmd_allowed("ans"));
        assert!(is_pycmd_allowed("play:audio.mp3"));
        assert!(!is_pycmd_allowed("play:"));
        // Add-on / unknown commands are no-ops.
        assert!(!is_pycmd_allowed("addon:something"));
        assert!(!is_pycmd_allowed("grade"));
        assert!(!is_pycmd_allowed(""));
    }

    #[test]
    fn shim_exposes_only_the_documented_api() {
        let shim = shim_js();
        assert!(shim.contains("window.pycmd"));
        assert!(shim.contains("anki"));
        assert!(shim.contains("qFade"));
        // No storage / network helpers are added by the shim.
        assert!(!shim.contains("localStorage"));
        assert!(!shim.contains("sessionStorage"));
        assert!(!shim.contains("fetch("));
        assert!(!shim.contains("XMLHttpRequest"));
        // Host handshake for the watchdog.
        assert!(shim.contains("anki:ready"));
        assert!(shim.contains("anki:rendered"));
    }

    /// `anki:rendered` is a true "painted" signal: the load handler waits for
    /// images to decode, fonts to settle, and two animation frames before
    /// signalling, so the shell reveals a fully-formed card with no flicker.
    #[test]
    fn shim_signals_rendered_after_decode_fonts_and_paint() {
        let shim = shim_js();
        // Decode every image (errors swallowed so a broken image can't hang it).
        assert!(shim.contains("document.images"), "{shim}");
        assert!(shim.contains(".decode()"), "{shim}");
        // Wait for fonts to settle.
        assert!(shim.contains("document.fonts.ready"), "{shim}");
        // Both are awaited together…
        assert!(shim.contains("Promise.all(decodes.concat([fonts]))"), "{shim}");
        // …then a paint (double rAF) before the signal.
        assert!(
            shim.matches("requestAnimationFrame").count() >= 2,
            "rendered must wait two animation frames: {shim}"
        );
        // The old immediate-on-load signal is gone.
        assert!(
            !shim.contains("addEventListener(\"load\", function () { send(\"anki:rendered\"); })"),
            "rendered must not fire directly on load: {shim}"
        );
    }

    #[test]
    fn document_puts_csp_first_and_injects_parts() {
        let doc = build_card_document(
            "hello <img src=\"/media/1\">",
            ".card { color: red; }",
            &SandboxOptions {
                media_origin: "https://media.example".to_string(),
                night_mode: true,
                card_dark_style: CardDarkStyle::Anki,
                media: Default::default(),
                autoplay_audio: false,
                card_ord: 1,
                replay_sounds: Default::default(),
            },
        );
        assert!(doc.starts_with("<!doctype html>"));
        let csp_pos = doc.find("Content-Security-Policy").expect("csp present");
        let script_pos = doc.find("<script>").expect("shim script present");
        assert!(csp_pos < script_pos, "CSP must precede any script");
        assert!(doc.contains(".card { color: red; }"));
        assert!(doc.contains(":root { --canvas: #2c2c2c; --fg: #fcfcfc; }"));
        assert!(doc.contains("<body class=\"card card2 nightMode night_mode\">"));
        assert!(doc.contains("<div id=\"qa\">hello <img src=\"/media/1\"></div>"));
        assert!(doc.contains("nightMode"));
        // The rendered side is embedded verbatim inside #qa.
        assert!(doc.contains("/media/1"));
        // The frame has no content `.card` wrapper (Anki puts it on <body>).
        assert!(!doc.contains("<div class=\"card "), "no inner .card wrapper: {doc}");
    }

    #[test]
    fn document_carries_template_scripts_after_shim() {
        let rendered = "<script>pycmd('ans')</script>";
        let doc = build_card_document(rendered, "", &SandboxOptions::default());
        let shim_pos = doc.find("window.pycmd").expect("shim");
        let tmpl_pos = doc.find("pycmd('ans')").expect("template script");
        assert!(shim_pos < tmpl_pos, "shim must be defined before template scripts");
    }

    #[test]
    fn document_injects_media_map_and_shim_plays_it() {
        let mut media = std::collections::HashMap::new();
        media.insert(
            "beep.mp3".to_string(),
            "https://m.example/media/7?exp=1&sig=ab".to_string(),
        );
        let doc = build_card_document(
            "x",
            "",
            &SandboxOptions {
                media_origin: "https://m.example".to_string(),
                night_mode: false,
                card_dark_style: CardDarkStyle::Anki,
                media,
                autoplay_audio: true,
                card_ord: 0,
                replay_sounds: Default::default(),
            },
        );
        // The map is injected before the shim, and the shim resolves play:.
        assert!(doc.contains("window.__anjumanMedia"));
        assert!(doc.contains("beep.mp3"));
        assert!(doc.contains("https://m.example/media/7"));
        assert!(doc.contains("new Audio(url)"));
        let map_pos = doc.find("__anjumanMedia").expect("map");
        let shim_pos = doc.find("window.pycmd").expect("shim");
        assert!(map_pos < shim_pos, "media map must precede the shim");
    }

    #[test]
    fn media_json_escapes_script_breakout() {
        let mut media = std::collections::HashMap::new();
        media.insert("bad</script>x".to_string(), "/media/1".to_string());
        let doc = build_card_document(
            "",
            "",
            &SandboxOptions {
                media_origin: String::new(),
                night_mode: false,
                card_dark_style: CardDarkStyle::Anki,
                media,
                autoplay_audio: false,
                card_ord: 0,
                replay_sounds: Default::default(),
            },
        );
        // The literal `</script>` from the key must not appear (escaped as \u003c).
        assert!(!doc.contains("bad</script>x"));
        assert!(doc.contains("\\u003c"));
    }

    #[test]
    fn night_mode_injects_base_only_when_night() {
        let night = build_card_document(
            "x",
            ".card { background:white; color:black; }",
            &SandboxOptions {
                media_origin: String::new(),
                night_mode: true,
                card_dark_style: CardDarkStyle::Anki,
                media: Default::default(),
                autoplay_audio: false,
                card_ord: 0,
                replay_sounds: Default::default(),
            },
        );
        assert!(night.contains("body.nightMode"), "night base present");
        assert!(night.contains("#2c2c2c"), "night canvas");
        assert!(night.contains("#fcfcfc"), "night foreground");
        assert!(night.contains(".latex"), "latex inversion");
        assert!(night.contains("img.drawing"), "drawing inversion");
        // Injected after the note-type styling so it can override it.
        let styling_pos = night.find(".card { background:white").expect("styling");
        let base_pos = night.find("body.nightMode").expect("base");
        assert!(styling_pos < base_pos, "night base must follow the styling");

        let light = build_card_document(
            "x",
            ".card { background:white; color:black; }",
            &SandboxOptions::default(),
        );
        assert!(!light.contains("body.nightMode"), "no night base in light doc");
        assert!(!light.contains("#2c2c2c"));
    }

    #[test]
    fn anki_dark_style_uses_exact_anki_tokens() {
        let doc = build_card_document(
            "x",
            "",
            &SandboxOptions {
                night_mode: true,
                card_dark_style: CardDarkStyle::Anki,
                ..SandboxOptions::default()
            },
        );
        assert!(doc.contains("<body class=\"card card1 nightMode night_mode\">"), "{doc}");
        assert!(doc.contains("--canvas: #2c2c2c"), "{doc}");
        assert!(doc.contains("--fg: #fcfcfc"), "{doc}");
    }

    #[test]
    fn ankidroid_dark_style_uses_black_canvas() {
        let doc = build_card_document(
            "x",
            "",
            &SandboxOptions {
                night_mode: true,
                card_dark_style: CardDarkStyle::AnkiDroid,
                ..SandboxOptions::default()
            },
        );
        assert!(doc.contains("<body class=\"card card1 night_mode nightMode\">"), "{doc}");
        assert!(doc.contains("body.night_mode { background-color: #000; color: #fff; }"), "{doc}");
        assert!(doc.contains(".night_mode .replay-button svg { fill: #fff; }"), "{doc}");
        assert!(!doc.contains("--canvas: #2c2c2c"), "no Anki canvas base: {doc}");
    }

    #[test]
    fn ankidroid_dark_variant_adds_class_and_303030() {
        let doc = build_card_document(
            "x",
            "",
            &SandboxOptions {
                night_mode: true,
                card_dark_style: CardDarkStyle::AnkiDroidDark,
                ..SandboxOptions::default()
            },
        );
        assert!(
            doc.contains("<body class=\"card card1 night_mode nightMode ankidroid_dark_mode\">"),
            "{doc}"
        );
        assert!(doc.contains("body.ankidroid_dark_mode { background-color: #303030; }"), "{doc}");
    }

    #[test]
    fn unknown_dark_style_defaults_to_anki() {
        assert_eq!(CardDarkStyle::from_query(None), CardDarkStyle::Anki);
        assert_eq!(CardDarkStyle::from_query(Some("bogus")), CardDarkStyle::Anki);
        assert_eq!(CardDarkStyle::from_query(Some("anjuman")), CardDarkStyle::Anjuman);
        assert_eq!(CardDarkStyle::from_query(Some("ankidroid")), CardDarkStyle::AnkiDroid);
        assert_eq!(
            CardDarkStyle::from_query(Some("ankidroid-dark")),
            CardDarkStyle::AnkiDroidDark
        );
    }

    #[test]
    fn anjuman_style_uses_app_background_canvas() {
        let doc = build_card_document(
            "x",
            "",
            &SandboxOptions {
                night_mode: true,
                card_dark_style: CardDarkStyle::Anjuman,
                ..SandboxOptions::default()
            },
        );
        // Same class set as Anki, so author `.card.nightMode` overrides bind…
        assert!(
            doc.contains("<body class=\"card card1 nightMode night_mode\">"),
            "{doc}"
        );
        // …but the palette is the app chrome's dark background/foreground.
        assert!(doc.contains("--canvas: oklch(0.145 0 0)"), "{doc}");
        assert!(doc.contains("--fg: oklch(0.985 0 0)"), "{doc}");
        assert!(doc.contains("background-color: var(--canvas)"), "{doc}");
        assert!(!doc.contains("ankidroid_dark_mode"), "{doc}");
        assert!(!doc.contains("body.night_mode {"), "{doc}");
        // Normalization round-trips Anjuman (not collapsed to anki).
        assert_eq!(CardDarkStyle::Anjuman.as_str(), "anjuman");
    }

    #[test]
    fn light_mode_ignores_the_dark_style() {
        let doc = build_card_document(
            "x",
            "",
            &SandboxOptions {
                night_mode: false,
                card_dark_style: CardDarkStyle::AnkiDroid,
                ..SandboxOptions::default()
            },
        );
        assert!(doc.contains("<body class=\"card card1\">"), "{doc}");
        assert!(!doc.contains("nightMode"), "{doc}");
        assert!(!doc.contains("#000"), "{doc}");
    }

    #[test]
    fn frame_body_carries_ordinal_and_qa_root() {
        let light = build_card_document("hello", "", &SandboxOptions::default());
        assert!(light.contains("<body class=\"card card1\">"), "{light}");
        assert!(light.contains("<div id=\"qa\">hello</div>"), "{light}");
        assert!(!light.contains("<div class=\"card "), "{light}");

        let night = build_card_document(
            "hello",
            "",
            &SandboxOptions {
                night_mode: true,
                card_ord: 1,
                ..SandboxOptions::default()
            },
        );
        assert!(
            night.contains("<body class=\"card card2 nightMode night_mode\">"),
            "{night}"
        );
        assert!(night.contains("<div id=\"qa\">hello</div>"), "{night}");
    }

    #[test]
    fn document_injects_replay_button_styles() {
        let light = build_card_document("x", "", &SandboxOptions::default());
        assert!(
            light.contains(".replay-button svg circle { fill: #fff; stroke: #414141; }"),
            "replay-button base present: {light}"
        );
        assert!(
            !light.contains("nightMode"),
            "light doc must not mention nightMode: {light}"
        );
        // Anki desktop keeps the same white disc / grey glyph in night mode.
        let night = build_card_document(
            "x",
            "",
            &SandboxOptions {
                night_mode: true,
                ..SandboxOptions::default()
            },
        );
        assert!(
            night.contains(".replay-button svg path { fill: #414141; }"),
            "base present in night doc: {night}"
        );
        assert!(
            !night.contains("replay-button-bg")
                && !night.contains("replay-button-fg")
                && !night.contains("replay-button-wave"),
            "no per-element replay classes: {night}"
        );
    }

    #[test]
    fn document_replay_base_uses_anki_selectors() {
        let doc = build_card_document("x", "", &SandboxOptions::default());
        assert!(
            doc.contains(".replay-button svg circle { fill: #fff; stroke: #414141; }"),
            "{doc}"
        );
        assert!(doc.contains(".replay-button svg path { fill: #414141; }"), "{doc}");
        assert!(doc.contains(".replay-button svg { width: 40px; height: 40px; }"), "{doc}");
        // The theming hooks are `svg circle` / `svg path`, not per-element classes.
        assert!(!doc.contains("replay-button-bg"), "{doc}");
    }

    #[test]
    fn author_audio_css_overrides_the_base() {
        // The audio base must precede the note-type styling (as in Anki, where
        // reviewer.css precedes the card's inline <style>), so an author
        // `.replay-button svg path {…}` rule wins at equal specificity.
        let doc = build_card_document(
            "x",
            ".replay-button svg path { fill: red; }",
            &SandboxOptions::default(),
        );
        let base_pos = doc.find(".replay-button svg path { fill: #414141; }").expect("base");
        let styling_pos = doc.find("fill: red;").expect("styling");
        assert!(base_pos < styling_pos, "base must precede author styling: {doc}");
    }

    #[test]
    fn autoplay_flag_follows_the_option() {
        // Anki plays audio automatically by default…
        let on = build_card_document(
            "x",
            "",
            &SandboxOptions {
                autoplay_audio: true,
                ..SandboxOptions::default()
            },
        );
        assert!(on.contains("window.__anjumanAutoPlay = true"), "autoplay on: {on}");

        // …unless the deck sets `dont_play_audio_automatically`.
        let off = build_card_document(
            "x",
            "",
            &SandboxOptions {
                autoplay_audio: false,
                ..SandboxOptions::default()
            },
        );
        assert!(off.contains("window.__anjumanAutoPlay = false"), "autoplay off: {off}");
    }

    #[test]
    fn shim_replays_side_sounds_from_a_host_message() {
        let shim = shim_js();
        // It replays the current side's resolved sounds, in document order…
        assert!(shim.contains("data-pcmd"), "reads replay controls");
        assert!(shim.contains("playQueue"), "has a playback queue");
        assert!(shim.contains("sideSounds"), "enumerates side sounds");
        // …when the host posts `{type:`anki:replay`}` (from the parent only).
        assert!(shim.contains("anki:replay"), "handles the replay message");
        assert!(shim.contains("e.source !== window.parent"), "only from the host");
        // Autoplay uses the side's own controls; replay prefers the host-provided
        // queue (question ++ answer on the back).
        assert!(shim.contains("autoplaySide"), "autoplay helper");
        assert!(shim.contains("__anjumanReplay"), "uses the injected replay queue");
        // And it still resolves pycmd("play:…") internally.
        assert!(shim.contains("play:"));
    }

    #[test]
    fn document_injects_replay_queue() {
        let doc = build_card_document(
            "x",
            "",
            &SandboxOptions {
                replay_sounds: vec!["front.mp3".to_string(), "back.mp3".to_string()],
                ..SandboxOptions::default()
            },
        );
        assert!(doc.contains("window.__anjumanReplay"), "replay queue injected: {doc}");
        assert!(doc.contains("\"front.mp3\""), "front sound listed: {doc}");
        assert!(doc.contains("\"back.mp3\""), "back sound listed: {doc}");
    }

    #[test]
    fn shim_forwards_reviewer_keys_to_the_host() {
        let shim = shim_js();
        // A bubble-phase keydown listener forwards keys over the bridge.
        assert!(shim.contains("document.addEventListener(\"keydown\""), "keydown listener");
        assert!(shim.contains("anki:key"), "posts anki:key");
        assert!(shim.contains("shiftKey") && shim.contains("repeat"), "carries modifiers");
        // It skips typing (editable targets + IME) and already-handled keys.
        assert!(shim.contains("isComposing"), "skips IME composition");
        assert!(
            shim.contains("INPUT") && shim.contains("TEXTAREA") && shim.contains("SELECT"),
            "skips editable form targets"
        );
        assert!(shim.contains("isContentEditable"), "skips contenteditable");
        assert!(shim.contains("defaultPrevented"), "honours template-handled keys");
        // And it stops the frame's default (e.g. Space scrolling).
        assert!(shim.contains("preventDefault"), "stops Space scroll");
    }
}
