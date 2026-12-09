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
  window.pycmd = function (cmd) {
    cmd = String(cmd);
    // Resolve media playback internally from the injected map, so
    // pycmd("play:<name>") works without a host round-trip.
    try {
      if (cmd.indexOf("play:") === 0) {
        var name = cmd.slice(5);
        var url = (window.__anjumanMedia || {})[name];
        if (url) {
          try {
            var audio = new Audio(url);
            var p = audio.play();
            if (p && p.catch) { p.catch(function () {}); }
          } catch (e) {}
        }
      }
    } catch (e) {}
    try { send("anki:pycmd", { cmd: cmd }); } catch (e) {}
  };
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
  });
  document.addEventListener("DOMContentLoaded", function () {
    send("anki:ready");
    try { send("anki:resize", { height: document.documentElement.scrollHeight }); } catch (e) {}
  });
  window.addEventListener("load", function () { send("anki:rendered"); });
})();"#
}

/// Options for [`build_card_document`].
#[derive(Debug, Clone, Default)]
pub struct SandboxOptions {
    /// Absolute origin serving media (`""` = only `data:`/`blob:`).
    pub media_origin: String,
    /// Emit Anki's night-mode class on `<body>` (`nightMode`), for note-type CSS
    /// that scopes overrides under `.nightMode`.
    pub night_mode: bool,
    /// `original_name -> absolute media URL`. Injected into the document so the
    /// shim can resolve `pycmd("play:<name>")` internally.
    pub media: std::collections::HashMap<String, String>,
}

/// Assemble a self-contained sandboxed card document for one rendered side.
///
/// The CSP `<meta>` is the **first** element in `<head>`; the note-type styling
/// and the shim are injected; the rendered side (already wrapped in `.card` by
/// the renderer) follows. Feed the result to an iframe with
/// [`iframe_sandbox_attr`] and no `allow-same-origin`.
/// Anki's default night-mode base, injected **after** the note-type styling when
/// `night_mode` is set. The `body.nightMode .card` selector (specificity 0,1,1)
/// beats an author's plain `.card { background:white; color:black }` (0,1,0), so
/// note types without their own `.nightMode` rules don't render white-on-light;
/// an author's higher-specificity `.nightMode …` override still wins. Only LaTeX
/// and drawings are inverted — never arbitrary images.
const NIGHT_MODE_BASE: &str = "\
body.nightMode { background-color: #1f1f1f; color: #e5e5e5; }\n\
body.nightMode .card { background-color: #1f1f1f; color: #e5e5e5; }\n\
.nightMode .latex { filter: invert(100%); }\n\
.nightMode img.drawing { filter: invert(1) hue-rotate(180deg); }\n";

#[must_use]
pub fn build_card_document(rendered_side: &str, styling: &str, opts: &SandboxOptions) -> String {
    let csp = csp(&opts.media_origin);
    let body_class = if opts.night_mode { "nightMode" } else { "card" };
    let night_base = if opts.night_mode { NIGHT_MODE_BASE } else { "" };
    let shim = shim_js();
    // The media map is data; escape `<` so a crafted name cannot break out of
    // the inline `<script>` (JSON escapes it as \u003c).
    let media_json = serde_json::to_string(&opts.media)
        .unwrap_or_else(|_| "{}".to_string())
        .replace('<', "\\u003c");
    format!(
        "<!doctype html>\n\
<html>\n\
<head>\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<style>\n{styling}\n{night_base}\nhtml,body{{margin:0;padding:0;}}\nimg{{max-width:100%;}}\n</style>\n\
</head>\n\
<body class=\"{body_class}\">\n\
<script>window.__anjumanMedia = {media_json};</script>\n\
<script>{shim}</script>\n\
{rendered_side}\n\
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

    #[test]
    fn document_puts_csp_first_and_injects_parts() {
        let doc = build_card_document(
            "<div class=\"card\">hello <img src=\"/media/1\"></div>",
            ".card { color: red; }",
            &SandboxOptions {
                media_origin: "https://media.example".to_string(),
                night_mode: true,
                media: Default::default(),
            },
        );
        assert!(doc.starts_with("<!doctype html>"));
        let csp_pos = doc.find("Content-Security-Policy").expect("csp present");
        let script_pos = doc.find("<script>").expect("shim script present");
        assert!(csp_pos < script_pos, "CSP must precede any script");
        assert!(doc.contains(".card { color: red; }"));
        assert!(doc.contains("<div class=\"card\">hello"));
        assert!(doc.contains("nightMode"));
        // The rendered side (including template scripts) is embedded verbatim.
        assert!(doc.contains("/media/1"));
    }

    #[test]
    fn document_carries_template_scripts_after_shim() {
        let rendered = "<div class=\"card\"><script>pycmd('ans')</script></div>";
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
            "<div class=\"card\">x</div>",
            "",
            &SandboxOptions {
                media_origin: "https://m.example".to_string(),
                night_mode: false,
                media,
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
            "<div class=\"card\"></div>",
            "",
            &SandboxOptions {
                media_origin: String::new(),
                night_mode: false,
                media,
            },
        );
        // The literal `</script>` from the key must not appear (escaped as \u003c).
        assert!(!doc.contains("bad</script>x"));
        assert!(doc.contains("\\u003c"));
    }

    #[test]
    fn night_mode_injects_base_only_when_night() {
        let night = build_card_document(
            "<div class=\"card\">x</div>",
            ".card { background:white; color:black; }",
            &SandboxOptions {
                media_origin: String::new(),
                night_mode: true,
                media: Default::default(),
            },
        );
        assert!(night.contains("body.nightMode"), "night base present");
        assert!(night.contains("#1f1f1f"), "night canvas");
        assert!(night.contains("#e5e5e5"), "night foreground");
        assert!(night.contains(".latex"), "latex inversion");
        assert!(night.contains("img.drawing"), "drawing inversion");
        // Injected after the note-type styling so it can override it.
        let styling_pos = night.find(".card { background:white").expect("styling");
        let base_pos = night.find("body.nightMode").expect("base");
        assert!(styling_pos < base_pos, "night base must follow the styling");

        let light = build_card_document(
            "<div class=\"card\">x</div>",
            ".card { background:white; color:black; }",
            &SandboxOptions::default(),
        );
        assert!(!light.contains("body.nightMode"), "no night base in light doc");
        assert!(!light.contains("#1f1f1f"));
    }
}
