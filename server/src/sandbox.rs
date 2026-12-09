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
    try { send("anki:pycmd", { cmd: String(cmd) }); } catch (e) {}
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
}

/// Assemble a self-contained sandboxed card document for one rendered side.
///
/// The CSP `<meta>` is the **first** element in `<head>`; the note-type styling
/// and the shim are injected; the rendered side (already wrapped in `.card` by
/// the renderer) follows. Feed the result to an iframe with
/// [`iframe_sandbox_attr`] and no `allow-same-origin`.
#[must_use]
pub fn build_card_document(rendered_side: &str, styling: &str, opts: &SandboxOptions) -> String {
    let csp = csp(&opts.media_origin);
    let body_class = if opts.night_mode { "nightMode" } else { "card" };
    let shim = shim_js();
    format!(
        "<!doctype html>\n\
<html>\n\
<head>\n\
<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n\
<meta charset=\"utf-8\">\n\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
<style>\n{styling}\nhtml,body{{margin:0;padding:0;}}\nimg{{max-width:100%;}}\n</style>\n\
</head>\n\
<body class=\"{body_class}\">\n\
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
}
