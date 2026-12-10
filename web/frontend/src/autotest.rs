//! `?autotest=1`: the page drives itself through [`handle`], the same code a
//! press runs, and checks what it shows. It creates and deletes wallets, so
//! it runs only when the backend says it was started for testing
//! (`--autotest-report`, which `make web-autotest` uses with a throwaway data
//! directory). The report goes to `/api/autotest`.

use leptos::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::Element;

use crate::actions::{handle, load_theme, set_language, DOUBLE_CLICK_MS, LANG_KEY, THEME_KEY};
use crate::api::{fetch_json, fetch_text, post_text};
use crate::state::{app, Kind};
use crate::util::{self, all, by_id, s, sleep};
use crate::{fx, i18n};

/// Let the view catch up with the signals.
async fn settle() {
    let _ = sleep(40).await;
}

async fn go(action: &str, arg: &str) {
    handle(action, arg).await;
    settle().await;
}

fn text(id: &str) -> String {
    by_id(id).and_then(|e| e.text_content()).unwrap_or_default()
}

fn attr(id: &str, name: &str) -> String {
    by_id(id)
        .and_then(|e| e.get_attribute(name))
        .unwrap_or_default()
}

fn has_class(id: &str, class: &str) -> bool {
    by_id(id).is_some_and(|e| e.class_list().contains(class))
}

/// A result line shows success.
fn passed(id: &str) -> bool {
    has_class(id, "ok")
}

fn count(selector: &str) -> usize {
    all(selector).len()
}

/// The value of a form field.
fn val(id: &str) -> String {
    let Some(e) = by_id(id) else {
        return String::new();
    };
    if let Some(input) = e.dyn_ref::<web_sys::HtmlInputElement>() {
        return input.value();
    }
    if let Some(area) = e.dyn_ref::<web_sys::HtmlTextAreaElement>() {
        return area.value();
    }
    if let Some(select) = e.dyn_ref::<web_sys::HtmlSelectElement>() {
        return select.value();
    }
    String::new()
}

fn computed(e: &Element, property: &str) -> String {
    web_sys::window()
        .and_then(|w| w.get_computed_style(e).ok().flatten())
        .and_then(|style| style.get_property_value(property).ok())
        .unwrap_or_default()
}

struct Log {
    lines: Vec<String>,
    failed: usize,
}

impl Log {
    fn check(&mut self, name: &str, ok: bool, detail: impl Into<String>) {
        if !ok {
            self.failed += 1;
        }
        self.lines.push(format!(
            "{} {name}: {}",
            if ok { "PASS" } else { "FAIL" },
            detail.into()
        ));
    }
}

pub async fn run() {
    let allowed = matches!(fetch_json("/api/status", None).await, Ok(st) if st["autotest"] == true);
    if !allowed {
        show("AUTOTEST REFUSED: this server was not started for testing (use make web-autotest)");
        return;
    }
    // The motion layer is a module and may still be loading.
    for _ in 0..30 {
        if fx::loaded() {
            break;
        }
        let _ = sleep(100).await;
    }
    let mut log = Log {
        lines: Vec::new(),
        failed: 0,
    };
    let a = app();

    // ----------------------------------------------------------- language --
    let html_lang = || {
        util::document()
            .document_element()
            .and_then(|e| e.get_attribute("lang"))
            .unwrap_or_default()
    };
    let known = |code: &str| i18n::LANGS.iter().any(|(id, _)| *id == code);
    let asked = util::query_param("lang").filter(|code| known(code));
    let detected = html_lang();
    log.check(
        "language at start",
        known(&detected)
            && val("lang") == detected
            && asked.as_deref().is_none_or(|code| code == detected),
        format!(
            "<html lang={detected:?}>, selector {:?} (?lang={:?})",
            val("lang"),
            util::query_param("lang")
        ),
    );
    for (index, (code, _)) in i18n::LANGS.iter().enumerate() {
        set_language(index, true);
        settle().await;
        let nav = all(".side-item[data-nav=wallets] span")
            .first()
            .and_then(|e| e.text_content())
            .unwrap_or_default();
        let tab = all(".tab[data-tab=wallets] span")
            .first()
            .and_then(|e| e.text_content())
            .unwrap_or_default();
        let saved = util::stored(LANG_KEY).unwrap_or_default();
        log.check(
            &format!("language {code}"),
            nav == i18n::text(index, "nav.wallets")
                && tab == i18n::text(index, "nav.wallets")
                && html_lang() == *code
                && saved == *code
                && val("lang") == *code
                && text("protection") == i18n::text(index, "badge.pq"),
            format!(
                "menu shows {nav:?}, tab {tab:?}, <html lang={}>, saved {saved:?}",
                html_lang()
            ),
        );
    }
    let labelled = ".btn-label, .side-item span, .tab span, .card-title, .large-title, .eyebrow, .side-group, .stat span, .stage-tag";
    let empty: Vec<String> = all(labelled)
        .into_iter()
        .filter(|e| e.text_content().unwrap_or_default().trim().is_empty())
        .map(|e| e.outer_html().chars().take(80).collect())
        .collect();
    log.check(
        "every label has text",
        empty.is_empty(),
        format!(
            "{} empty {}",
            empty.len(),
            empty.first().cloned().unwrap_or_default()
        ),
    );

    // ----------------------------------------------------- phone chrome --
    go("sheet", "pages").await;
    let pages_open = by_id("sheet-pages").is_some_and(|e| e.has_attribute("data-open"));
    go("nav", "inspector").await;
    let closed_by_nav = by_id("sheet-pages").is_some_and(|e| !e.has_attribute("data-open"));
    let more_current = attr_of(".tab[data-tab=more]", "aria-current") == "page";
    go("sheet", "settings").await;
    let settings_open = by_id("sheet-settings").is_some_and(|e| e.has_attribute("data-open"))
        && util::document()
            .document_element()
            .is_some_and(|e| e.class_list().contains("sheet-open"));
    go("sheet", "").await;
    log.check(
        "sheets: all pages, settings",
        pages_open && closed_by_nav && more_current && settings_open && a.sheet.get_untracked().is_none(),
        format!("pages sheet opened {pages_open}, closed by choosing a page {closed_by_nav}, More tab current {more_current}, settings {settings_open}"),
    );
    go("nav", "overview").await;

    // ----------------------------------------------- flows per transport --
    for transport in ["pq", "http", "stdio"] {
        // Korean for one transport, English for the rest.
        set_language(usize::from(transport == "http"), false);
        a.transport.set(transport);
        settle().await;
        let t = transport;
        go("info", "").await;
        let want = match t {
            "pq" => "pq-channel",
            "http" => "streamable-http",
            other => other,
        };
        log.check(
            &format!("{t}: pq_info"),
            text("info").contains(want),
            format!("mentions {want}"),
        );

        a.new_label.set(format!("autotest-{t}"));
        go("wallet-create", "").await;
        log.check(
            &format!("{t}: create wallet"),
            passed("wallet-msg"),
            text("wallet-msg"),
        );
        if !passed("wallet-msg") {
            // No wallet of our own: everything below would act on, and in
            // the end delete, whichever wallet happens to be selected.
            continue;
        }
        let address = a.wallet.get_untracked();
        log.check(
            &format!("{t}: the new wallet is selected everywhere"),
            val("wallet") == address
                && val("wallet-m") == address
                && count(&format!(".wallet-row.selected[data-address='{address}']")) == 1,
            address.clone(),
        );

        go("sign", "").await;
        // The signature resolves out of noise; afterwards the field must hold
        // exactly the signature the server returned.
        let _ = sleep(900).await;
        log.check(
            &format!("{t}: sign"),
            val("v-signature").len() == 9254 && val("v-signature") == a.v_signature.get_untracked(),
            text("sign-result"),
        );
        go("verify", "").await;
        log.check(
            &format!("{t}: verify"),
            passed("verify-result"),
            text("verify-result"),
        );
        // "Rejected" must mean the server said the signature is invalid, not
        // that the call failed or that an old result was still on screen.
        let state = || attr("verify-result", "data-state");
        let invalid_word = i18n::text(a.lang.get_untracked(), "s.invalid");
        let says_invalid =
            || state() == "signature-invalid" && text("verify-result").contains(invalid_word);
        go("tamper-message", "").await;
        log.check(
            &format!("{t}: tampered message rejected"),
            !passed("verify-result") && says_invalid(),
            format!("state {:?}: {}", state(), text("verify-result")),
        );
        go("sign", "").await;
        log.check(
            &format!("{t}: signing again clears the last verification"),
            has_class("verify-result", "empty") && state().is_empty(),
            format!(
                "class {:?}, state {:?}",
                attr("verify-result", "class"),
                state()
            ),
        );
        go("tamper-signature", "").await;
        log.check(
            &format!("{t}: tampered signature rejected"),
            !passed("verify-result") && says_invalid(),
            format!("state {:?}: {}", state(), text("verify-result")),
        );

        a.e_recipient.set(String::new());
        go("seal", "").await;
        go("open", "").await;
        log.check(
            &format!("{t}: envelope"),
            text("envelope-result").contains("my secret room key"),
            text("envelope-result"),
        );
        // One mnemonic, many wallets: the second wallet (index 1) opens with
        // its own key.
        go("seal-second", "").await;
        let second = a.e_recipient.get_untracked();
        let is_index = |address: &str, index: u64| {
            a.wallets.with_untracked(|all| {
                all.iter()
                    .any(|w| s(&w["address"]) == address && w["index"].as_u64() == Some(index))
            })
        };
        go("seal", "").await;
        go("open", "").await;
        log.check(
            &format!("{t}: envelope to the second wallet (index 1)"),
            is_index(&second, 1)
                && second != address
                && passed("envelope-result")
                && text("envelope-result").contains("my secret room key"),
            format!("recipient {second}; {}", text("envelope-result")),
        );
        // The first wallet's key must not open it, and for the right reason.
        a.e_recipient.set(String::new());
        go("open", "").await;
        log.check(
            &format!("{t}: the first wallet cannot open it"),
            !passed("envelope-result") && text("envelope-result").contains("authentication failed"),
            text("envelope-result"),
        );
        // "Next wallet" gives index 2 (0 and 1 exist).
        go("wallet-derive", &address).await;
        let third = a.wallet.get_untracked();
        log.check(
            &format!("{t}: next wallet of the same mnemonic"),
            passed("wallet-msg") && is_index(&third, 2),
            text("wallet-msg"),
        );
        // The Delete button: one press only arms it, a second one deletes.
        let listed = |address: &str| {
            a.wallets
                .with_untracked(|all| all.iter().any(|w| s(&w["address"]) == address))
        };
        let armed = || count("[data-action=wallet-delete].armed");
        go("wallet-delete", &second).await;
        let (after_one, armed_after_one) = (listed(&second), armed());
        // A second press at once is a double click: still nothing deleted.
        go("wallet-delete", &second).await;
        let after_double = listed(&second);
        let _ = sleep(DOUBLE_CLICK_MS as i32 + 100).await;
        go("wallet-delete", &second).await;
        log.check(
            &format!("{t}: delete needs a confirming second press"),
            after_one && armed_after_one == 1 && after_double && !listed(&second) && armed() == 0,
            format!(
                "after one press: listed {after_one}, {armed_after_one} armed; after a double click: listed {after_double}; after confirming: listed {}",
                listed(&second)
            ),
        );
        go("wallet-delete-now", &third).await;
        a.wallet.set(address.clone());
        settle().await;

        go("usecase", "").await;
        let bad = count("#usecase-steps > li.bad");
        log.check(
            &format!("{t}: use case scenario"),
            count("#usecase-steps > li") == 6 && bad == usize::from(t != "pq"),
            format!("{bad} flagged step(s); only a non-pq channel may be flagged"),
        );

        go("wallet-export", &address).await;
        let masked = || has_class("mnemonic", "masked");
        let shown = || by_id("mnemonic-box").is_some();
        log.check(
            &format!("{t}: export mnemonic"),
            val("mnemonic").split(' ').count() == 24 && masked() && shown(),
            format!("24 words, hidden behind Show: {}", masked()),
        );
        go("mnemonic-random", "").await;
        let drawn = val("import-mnemonic");
        go("mnemonic-random", "").await;
        let drawn_again = val("import-mnemonic");
        log.check(
            &format!("{t}: random mnemonic"),
            drawn.split(' ').count() == 24
                && drawn_again.split(' ').count() == 24
                && drawn != drawn_again
                && has_class("import-mnemonic", "masked")
                && passed("import-msg"),
            "24 words, new each time, hidden",
        );
        a.import_mnemonic.set(String::new());
        settle().await;
        let import_masked = || has_class("import-mnemonic", "masked");
        let hidden_at_first = import_masked();
        go("import-toggle", "").await;
        let shown_on_request = !import_masked();
        go("import-toggle", "").await;
        log.check(
            &format!("{t}: mnemonic to import is hidden until Show is pressed"),
            hidden_at_first && shown_on_request && import_masked(),
            format!("hidden {hidden_at_first}, shown on request {shown_on_request}"),
        );
        go("mnemonic-toggle", "").await;
        let revealed = !masked();
        go("mnemonic-clear", "").await;
        log.check(
            &format!("{t}: exported mnemonic can be shown and cleared"),
            revealed && a.mnemonic.get_untracked().is_empty() && !shown(),
            format!(
                "shown by the toggle: {revealed}; cleared: {}",
                a.mnemonic.get_untracked().is_empty()
            ),
        );
        go("wallet-delete-now", &address).await;
        log.check(
            &format!("{t}: delete wallet"),
            passed("wallet-msg") && a.wallet.get_untracked().is_empty() && val("wallet").is_empty(),
            text("wallet-msg"),
        );
    }
    set_language(0, false);
    a.transport.set("pq");
    settle().await;

    // --------------------------------------------------------- the demos --
    go("nav", "crack").await;
    let _ = sleep(60).await;
    let mode = fx::mode();
    log.check(
        "3D view",
        matches!(mode.as_str(), "webgl" | "static"),
        format!("mode {mode} (webgl = three.js scene, static = still image fallback)"),
    );
    log.check(
        "demo tiles start as not run (no result before a run)",
        count(".demo") == 8 && count(".demo.defended, .demo.broken, .demo.explained") == 0,
        format!("{} tiles", count(".demo")),
    );
    for crack_mode in ["live", "tool"] {
        a.crack_mode.set(crack_mode);
        go("crack", "all").await;
        log.check(
            &format!("break-it demos, all ({crack_mode})"),
            passed("crack-summary")
                && count("#crack-reports .report[data-verdict=ok]") == 7
                && count("#crack-reports .report[data-verdict=warn]") == 1
                && count("#crack-reports .report[data-verdict=bad]") == 0,
            text("crack-summary"),
        );
    }
    log.check(
        "demo tiles show the last real result",
        count(".demo.defended") == 7 && count(".demo.explained") == 1 && count(".demo.broken") == 0,
        format!(
            "{} defended, {} explained",
            count(".demo.defended"),
            count(".demo.explained")
        ),
    );
    let before = fx::steps_played();
    go("crack", "canonical").await;
    let steps = count("#crack-reports li.ok");
    log.check(
        "encoding edge cases (ABEL-001)",
        passed("crack-summary") && steps >= 8 && count("#crack-reports li.bad") == 0,
        format!("{steps} non-canonical encodings refused"),
    );
    go("crack", "oversize").await;
    let steps = count("#crack-reports li.ok");
    log.check(
        "oversized frames (ABEL-004)",
        passed("crack-summary") && steps >= 6 && count("#crack-reports li.bad") == 0,
        format!("{steps} steps, every oversized or undersized frame refused"),
    );
    go("advisory", "").await;
    let ids: Vec<&str> = ["canonical", "abel-002", "abel-003", "oversize"]
        .into_iter()
        .filter(|id| {
            a.reports.with_untracked(|r| {
                r.iter()
                    .any(|rep| s(&rep["id"]) == *id && rep["defended"] == true)
            })
        })
        .collect();
    log.check(
        "ASA-2026-001: all four findings tried against the live server",
        passed("crack-summary")
            && ids.len() == 4
            && count("#crack-reports .report[data-verdict=ok]") == 4
            && count("#crack-reports li.bad") == 0,
        format!("{}: {}", text("crack-summary"), ids.join(", ")),
    );
    // The scene drew steps (WebGL), the still image stood in (no WebGL), or
    // the motion layer never loaded: each named.
    if mode == "webgl" {
        for _ in 0..40 {
            if fx::steps_played() > before {
                break;
            }
            let _ = sleep(100).await;
        }
    }
    let drawn = fx::steps_played() - before;
    match mode.as_str() {
        "webgl" => log.check(
            "demo steps are animated in the WebGL scene",
            drawn > 0.0,
            format!("{drawn} steps drawn"),
        ),
        "static" => log.check(
            "demo steps are NOT animated: static fallback (no WebGL in this browser)",
            drawn == 0.0 && by_id("stage").is_some_and(|e| e.has_attribute("data-static")),
            format!("{drawn} steps drawn; the still image is shown instead"),
        ),
        other => log.check(
            "demo steps: the motion layer (fx.js) is loaded",
            false,
            format!("mode {other:?}"),
        ),
    }
    let caption = text("viz-caption");
    log.check(
        "the stage caption names what is shown",
        !caption.trim().is_empty(),
        caption,
    );

    // -------------------------------------------------------------- docs --
    go("doc", "security").await;
    let body = by_id("doc-body")
        .map(|e| e.inner_html())
        .unwrap_or_default();
    log.check(
        "docs: assumptions table",
        body.contains("<td>A10</td>")
            && body.contains("Canonical encoding")
            && !body.contains("| A1 "),
        format!("{} tables rendered", body.matches("<table>").count()),
    );
    go("doc", "spec:6").await;
    let body = by_id("doc-body")
        .map(|e| e.inner_html())
        .unwrap_or_default();
    log.check(
        "docs: handshake spec, test list, commit plan",
        ["sec-6", "sec-8", "sec-10", "sec-11"]
            .iter()
            .all(|id| by_id(id).is_some())
            && body.contains("ClientHello"),
        "sections 6, 8, 10 and 11 present",
    );
    go("doc", "worklog").await;
    log.check(
        "docs: worklog",
        by_id("doc-body").is_some_and(|e| e.inner_html().contains("ABEL-001")),
        "WORKLOG.md shown",
    );

    // Entry animations must leave everything fully visible.
    let _ = sleep(1800).await;
    let faded = all(".page.active [data-enter], .page.active .card, #crack-reports > .report")
        .into_iter()
        .filter(|e| computed(e, "opacity") != "1")
        .count();
    log.check(
        "content is fully visible after the entry animations",
        faded == 0,
        format!("{faded} element(s) left faded"),
    );

    // -------------------------------------------------------------- theme --
    go("theme", "").await;
    let saved = util::stored(THEME_KEY).unwrap_or_default();
    let on = a.theme.get_untracked();
    let root_theme = attr_of("html", "data-theme");
    let meta = attr("theme-color", "content");
    load_theme();
    let reloaded = a.theme.get_untracked();
    go("theme", "").await;
    log.check(
        "theme toggle",
        on == "light"
            && saved == "light"
            && reloaded == "light"
            && root_theme == "light"
            && meta == "#F2F2F7"
            && a.theme.get_untracked() == "dark",
        format!(
            "dark -> {on} (saved {saved:?}, <html> {root_theme}, bar colour {meta}) -> {}",
            a.theme.get_untracked()
        ),
    );
    util::unstore(THEME_KEY);
    let _ = sleep(400).await;
    let background = util::document()
        .body()
        .map(|b| computed(&b, "background-color"))
        .unwrap_or_default();
    log.check(
        "dark theme is back after the toggle",
        background == "rgb(0, 0, 0)",
        background,
    );

    // ------------------------------------------- connect, frames, inspector --
    go("nav", "connect").await;
    let command = text("connect-cmd");
    let empty_prompts = all("#page-connect .cmd code")
        .into_iter()
        .filter(|e| e.text_content().unwrap_or_default().trim().is_empty())
        .count();
    log.check(
        "connect: copy-and-paste command for Claude Code",
        command.starts_with("claude mcp add --transport http pqmcp-web http://")
            && command.ends_with("/mcp")
            && empty_prompts == 0,
        command.clone(),
    );
    go("copy", "connect-cmd").await;
    let label = all("[data-action=copy][data-arg='connect-cmd']")
        .first()
        .and_then(|b| b.text_content())
        .unwrap_or_default();
    log.check(
        "connect: copy button answers",
        text("connect-cmd") == command && label == i18n::text(0, "copy"),
        "label restored after copying",
    );
    go("nav", "arch").await;
    let src = attr("arch-frame", "src");
    let served = fetch_text("architecture.html").await.unwrap_or_default();
    log.check(
        "architecture document is served and framed",
        src == "architecture.html?embed=1&theme=dark#en"
            && served.contains("id=\"arch\"")
            && served.contains("id=\"seq\""),
        format!("{src}, {} bytes", served.len()),
    );
    go("nav", "overview").await;
    log.check(
        "quantum-safety explainer is on the first page",
        attr("why-frame-home", "src") == "post-quantum.html?embed=1&theme=dark#en",
        attr("why-frame-home", "src"),
    );
    go("nav", "why").await;
    let src = attr("why-frame", "src");
    let served = fetch_text("post-quantum.html").await.unwrap_or_default();
    log.check(
        "quantum-safety explainer is served and framed",
        src == "post-quantum.html?embed=1&theme=dark#en"
            && served.contains("id=\"lwe-eq\"")
            && served.contains("id=\"kem-eq\""),
        format!("{src}, {} bytes", served.len()),
    );
    go("nav", "inspector").await;
    go("list", "tools/list").await;
    log.check(
        "inspector: tools/list",
        count("#listing tr") == 15,
        format!("{} tools", count("#listing tr")),
    );
    go("pick-resource", "pq://info").await;
    log.check(
        "inspector: read resource",
        text("raw-out").contains("pq://info"),
        "pq://info",
    );
    a.raw_method.set("no/such".into());
    a.raw_params.set("{}".into());
    go("raw", "").await;
    log.check(
        "inspector: unknown method",
        text("raw-out").contains("-32601"),
        "-32601",
    );
    go("selftest", "").await;
    log.check(
        "self-test over pq",
        passed("selftest-summary") && a.selftest_summary.get_untracked().kind == Kind::Ok,
        text("selftest-summary"),
    );
    util::unstore(LANG_KEY);

    let total = log.lines.len();
    let verdict = if log.failed == 0 {
        "AUTOTEST PASS"
    } else {
        "AUTOTEST FAIL"
    };
    let report = format!(
        "{verdict} {}/{total}\n{}",
        total - log.failed,
        log.lines.join("\n")
    );
    show(&report);
    post_text("/api/autotest", &report).await;
    web_sys::console::log_1(&JsValue::from_str(&format!(
        "{verdict} {}/{total}",
        total - log.failed
    )));
}

fn attr_of(selector: &str, name: &str) -> String {
    all(selector)
        .first()
        .and_then(|e| e.get_attribute(name))
        .unwrap_or_default()
}

/// Put the report on the page, for a person watching.
fn show(report: &str) {
    let doc = util::document();
    let out = by_id("autotest").or_else(|| {
        let e = doc.create_element("pre").ok()?;
        e.set_id("autotest");
        doc.body()?.append_child(&e).ok()?;
        Some(e)
    });
    if let Some(out) = out {
        out.set_text_content(Some(report));
    }
}
