//! What every button does. Buttons and the self-test both go through
//! [`handle`], so the self-test checks the same code a press runs.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use crate::api::{fetch_json, rpc, tool};
use crate::state::{app, page_exists, tf, tu, wallet_name, Caption, Kind, Listing, Res, ARMINGS};
use crate::util::{self, s, sleep};
use crate::{fx, i18n, md};

/// How long a Delete button stays armed, in milliseconds.
pub const CONFIRM_MS: i32 = 4000;
/// A second press sooner than this after the first is taken for a double
/// click, not for a confirmation.
pub const DOUBLE_CLICK_MS: f64 = 500.0;

pub const LANG_KEY: &str = "pq-web.lang";
pub const THEME_KEY: &str = "pq-web.theme";
pub const LAYOUT_KEY: &str = "pq-web.layout";

// ------------------------------------------------------------ preferences --

pub fn set_theme(name: &str, remember: bool) {
    let name = if name == "light" { "light" } else { "dark" };
    app().theme.set(name);
    if remember {
        util::store(THEME_KEY, name);
    }
}

pub fn load_theme() {
    set_theme(&util::stored(THEME_KEY).unwrap_or_default(), false);
    let layout = util::stored(LAYOUT_KEY).unwrap_or_default();
    app()
        .layout
        .set(if layout == "top" { "top" } else { "side" });
}

/// The menu at the side or along the top (wide screens); remembered.
pub fn toggle_layout() {
    let a = app();
    let next = if a.layout.get_untracked() == "top" {
        "side"
    } else {
        "top"
    };
    a.layout.set(next);
    util::store(LAYOUT_KEY, next);
}

/// URL choice, then the saved preference, then the browser's languages.
pub fn initial_language() -> usize {
    let browser: Vec<String> = web_sys::window()
        .map(|w| w.navigator().languages())
        .map(|list| list.iter().filter_map(|v| v.as_string()).collect())
        .unwrap_or_default();
    i18n::detect(
        &[util::query_param("lang"), util::stored(LANG_KEY)],
        &browser,
    )
}

pub fn set_language(index: usize, remember: bool) {
    let index = index.min(i18n::LANGS.len() - 1);
    app().lang.set(index);
    if remember {
        util::store(LANG_KEY, i18n::LANGS[index].0);
    }
}

// ------------------------------------------------------------------ pages --

pub fn show_page(name: &str) {
    let Some((id, _, _)) = crate::state::PAGES.iter().find(|(p, _, _)| *p == name) else {
        return;
    };
    let a = app();
    a.sheet.set(None);
    let id: &'static str = id;
    let changed = a.page.get_untracked() != id;
    a.page.set(id);
    // The page shows on the next frame; animate it (and size the stage) then.
    spawn_local(async move {
        let _ = sleep(16).await;
        if id == "crack" {
            stage_init();
        }
        if changed {
            if let Some(w) = web_sys::window() {
                w.scroll_to_with_x_and_y(0.0, 0.0);
            }
            fx::page(id);
        }
    });
}

/// Start the 3D scene the first time its page is shown.
pub fn stage_init() {
    let mode = fx::stage("viz");
    if mode != "webgl" {
        app().viz_static.set(true);
        if app().reports.with_untracked(Vec::is_empty) {
            app().caption.set(Caption::Key("c.viz.static"));
        }
    }
}

// ----------------------------------------------------------------- status --

pub async fn load_status() {
    match fetch_json("/api/status", None).await {
        Ok(st) => {
            app().status.set(Some(st));
            app().status_error.set(None);
        }
        Err(e) => app().status_error.set(Some(e)),
    }
}

/// The connect command uses the host this page was opened with, so it is
/// right from another machine too. Returns (add command, remove command,
/// note for a remote browser).
pub fn connect_commands(st: &Value) -> (String, String, Option<String>) {
    let port = s(&st["transports"]["http"]["target"])
        .trim_start_matches("http://")
        .split('/')
        .next()
        .and_then(|authority| authority.rsplit(':').next())
        .unwrap_or("8787")
        .to_string();
    let host = web_sys::window()
        .and_then(|w| w.location().hostname().ok())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "127.0.0.1".into());
    let name = st["claude_code"]["name"].as_str().unwrap_or("pqmcp-web");
    let local = matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]");
    (
        format!("claude mcp add --transport http {name} http://{host}:{port}/mcp"),
        format!("claude mcp remove {name}"),
        (!local).then_some(port),
    )
}

// ---------------------------------------------------------------- wallets --

/// Reload the wallet list and keep the selection when it still exists.
pub async fn refresh_wallets(select: Option<&str>) -> Result<usize, String> {
    let a = app();
    let listed = tool("wallet_list", json!({})).await?;
    let wallets = listed["wallets"].as_array().cloned().unwrap_or_default();
    let previous = select
        .map(str::to_string)
        .unwrap_or_else(|| a.wallet.get_untracked());
    // The list is drawn again, so no Delete button stays armed.
    a.armed.set(None);
    let keep = wallets.iter().any(|w| s(&w["address"]) == previous);
    let chosen = if keep {
        previous
    } else {
        wallets
            .first()
            .map(|w| s(&w["address"]).to_string())
            .unwrap_or_default()
    };
    let count = wallets.len();
    a.wallets.set(wallets);
    a.wallet.set(chosen);
    Ok(count)
}

fn need_wallet() -> Result<String, String> {
    let w = app().wallet.get_untracked();
    if w.is_empty() {
        Err(tu("w.need").into())
    } else {
        Ok(w)
    }
}

async fn wallet_create() -> Result<String, String> {
    let a = app();
    let label = a.new_label.get_untracked();
    let args = if label.trim().is_empty() {
        json!({})
    } else {
        json!({ "label": label })
    };
    let w = tool("wallet_create", args).await?;
    let address = s(&w["address"]).to_string();
    refresh_wallets(Some(&address)).await?;
    a.new_label.set(String::new());
    Ok(tf(
        "w.created",
        &[
            s(&w["label"]),
            &address,
            &(s(&w["public_key"]).len() / 2).to_string(),
        ],
    ))
}

fn show_mnemonic(words: &str) {
    let a = app();
    a.mnemonic.set(words.to_string());
    a.mnemonic_masked.set(true);
    a.mnemonic_shown.set(true);
    spawn_local(async {
        let _ = sleep(30).await;
        util::reveal("mnemonic-box");
    });
}

fn clear_mnemonic() {
    let a = app();
    a.mnemonic.set(String::new());
    a.mnemonic_masked.set(true);
    a.mnemonic_shown.set(false);
}

/// First press of Delete: nothing is deleted. The button asks for a second
/// press and goes back to normal after `CONFIRM_MS`.
fn arm_delete(address: &str) {
    let arming = ARMINGS.get().wrapping_add(1);
    ARMINGS.set(arming);
    let a = app();
    a.armed
        .set(Some((address.to_string(), arming, util::now_ms())));
    a.wallet_msg
        .set(Res::warn(tf("w.delete.arm", &[&wallet_name(address)])));
    spawn_local(async move {
        let _ = sleep(CONFIRM_MS).await;
        let a = app();
        let still_mine = a
            .armed
            .with_untracked(|x| x.as_ref().is_some_and(|(_, n, _)| *n == arming));
        if still_mine {
            a.armed.set(None);
            if a.wallet_msg.with_untracked(|m| m.kind == Kind::Warn) {
                a.wallet_msg.set(Res::default());
            }
        }
    });
}

/// Is this press the confirming one? It must come while the button is armed,
/// and not so fast that it is the second half of a double click.
fn delete_confirmed(address: &str) -> bool {
    app().armed.with_untracked(|x| {
        x.as_ref().is_some_and(|(armed, _, at)| {
            armed == address && util::now_ms() - at >= DOUBLE_CLICK_MS
        })
    })
}

async fn delete_wallet(address: &str) {
    let a = app();
    a.armed.set(None);
    let outcome = tool("wallet_delete", json!({ "wallet": address })).await;
    let _ = refresh_wallets(None).await;
    clear_mnemonic();
    a.wallet_msg.set(match outcome {
        Ok(v) => Res::ok(tf("w.deleted", &[s(&v["address"])])),
        Err(e) => Res::bad(e),
    });
}

/// Another wallet of the selected wallet's mnemonic, by index; created on
/// the server if it does not exist yet. Returns (address, label).
async fn sibling_wallet(index: u64) -> Result<(String, String), String> {
    let selected = need_wallet()?;
    let find = |selected: &str| {
        app().wallets.with_untracked(|all| {
            let family = all
                .iter()
                .find(|w| s(&w["address"]) == selected)
                .map(|w| s(&w["family"]).to_string())?;
            all.iter()
                .find(|w| s(&w["family"]) == family && w["index"].as_u64() == Some(index))
                .map(|w| (s(&w["address"]).to_string(), s(&w["label"]).to_string()))
        })
    };
    if let Some(found) = find(&selected) {
        return Ok(found);
    }
    let made = tool("wallet_create", json!({ "from": selected, "index": index })).await?;
    refresh_wallets(Some(&selected)).await?;
    Ok((
        s(&made["address"]).to_string(),
        s(&made["label"]).to_string(),
    ))
}

// ------------------------------------------------------ sign and envelope --

async fn sign() -> Result<String, String> {
    let a = app();
    let message = a.message.get_untracked();
    let signed = tool(
        "sign_message",
        json!({ "wallet": need_wallet()?, "message": message }),
    )
    .await?;
    a.v_message.set(message);
    a.v_address.set(s(&signed["address"]).to_string());
    a.v_pubkey.set(s(&signed["public_key"]).to_string());
    a.v_signature.set(s(&signed["signature"]).to_string());
    // A new signature: the last verification result no longer applies.
    a.verify_msg.set(Res::default());
    a.sign_ms.set(signed["sign_ms"].as_f64());
    fx::scramble("v-signature");
    Ok(tf(
        "s.signed",
        &[
            &signed["signature_bytes"].to_string(),
            s(&signed["address"]),
        ],
    ))
}

/// Verify the fields of step 2. The result's `state` tells "the signature
/// is invalid" apart from "the check could not be made".
async fn verify() -> Res {
    let a = app();
    let outcome = tool(
        "verify_message",
        json!({
            "public_key": a.v_pubkey.get_untracked(),
            "message": a.v_message.get_untracked(),
            "signature": a.v_signature.get_untracked(),
            "address": a.v_address.get_untracked(),
        }),
    )
    .await;
    match outcome {
        Err(e) => Res {
            kind: Kind::Bad,
            text: e,
            state: "error",
        },
        Ok(v) => {
            let sig = v["signature_valid"] == true;
            let addr = v["address_matches"] != false;
            let text = tf(
                "s.result",
                &[
                    tu(if sig { "s.valid" } else { "s.invalid" }),
                    tu(if addr { "s.match" } else { "s.nomatch" }),
                    v["derived_address"].as_str().unwrap_or(tu("s.na")),
                ],
            );
            Res {
                kind: if v["valid"] == true {
                    Kind::Ok
                } else {
                    Kind::Bad
                },
                text,
                state: match (sig, addr) {
                    (false, _) => "signature-invalid",
                    (true, false) => "address-mismatch",
                    (true, true) => "valid",
                },
            }
        }
    }
}

fn flip_hex_digit(signal: RwSignal<String>, at: usize) {
    let mut chars: Vec<char> = signal.get_untracked().chars().collect();
    if let Some(c) = chars.get_mut(at) {
        *c = if *c == '0' { '1' } else { '0' };
    }
    signal.set(chars.into_iter().collect());
}

async fn seal() -> Result<String, String> {
    let a = app();
    let mut recipient = a.e_recipient.get_untracked();
    if recipient.trim().is_empty() {
        recipient = need_wallet()?;
        a.e_recipient.set(recipient.clone());
    }
    let sealed = tool(
        "envelope_seal",
        json!({ "recipient": recipient, "context": a.e_context.get_untracked(), "plaintext": a.e_secret.get_untracked() }),
    )
    .await?;
    a.e_envelope.set(s(&sealed["envelope"]).to_string());
    fx::scramble("e-envelope");
    Ok(tf(
        "e.sealed",
        &[
            &sealed["envelope_bytes"].to_string(),
            &sealed["overhead_bytes"].to_string(),
        ],
    ))
}

async fn use_second_wallet() -> Result<String, String> {
    let (address, label) = sibling_wallet(1).await?;
    app().e_recipient.set(address.clone());
    Ok(tf("e.second.done", &[&format!("{label} · {address}"), "1"]))
}

async fn open() -> Result<String, String> {
    let a = app();
    // Open with the recipient's key when the recipient is one of our wallets
    // (by address or label); otherwise with the selected wallet.
    let recipient = a.e_recipient.get_untracked();
    let recipient = recipient.trim().to_string();
    let ours = a.wallets.with_untracked(|all| {
        all.iter()
            .find(|w| {
                !recipient.is_empty()
                    && (s(&w["address"]) == recipient || s(&w["label"]) == recipient)
            })
            .map(|w| s(&w["address"]).to_string())
    });
    let wallet = match ours {
        Some(address) => address,
        None => need_wallet()?,
    };
    let opened = tool(
        "envelope_open",
        json!({ "wallet": wallet, "context": a.e_context.get_untracked(), "envelope": a.e_envelope.get_untracked() }),
    )
    .await?;
    Ok(tf("e.opened", &[s(&opened["plaintext"])]))
}

// ----------------------------------------------------------- attack demos --

pub fn verdict(report: &Value) -> (Kind, &'static str) {
    match (report["executed"] == true, report["defended"] == true) {
        (false, _) => (Kind::Warn, "c.explained"),
        (true, true) => (Kind::Ok, "c.defended"),
        (true, false) => (Kind::Bad, "c.notdefended"),
    }
}

pub fn demo_title(report: &Value) -> String {
    let translated = tu(&format!("d.{}", s(&report["id"])));
    if translated.is_empty() {
        s(&report["title"]).to_string()
    } else {
        translated.to_string()
    }
}

/// Keep each demo's last outcome for its tile: (id, executed, defended).
fn remember_results(reports: &[Value]) {
    app().demo_results.update(|known| {
        for r in reports {
            let id = s(&r["id"]).to_string();
            let entry = (id.clone(), r["executed"] == true, r["defended"] == true);
            match known.iter_mut().find(|(k, _, _)| *k == id) {
                Some(slot) => *slot = entry,
                None => known.push(entry),
            }
        }
    });
}

/// Play reports `from..` in the 3D view (or only step `only` of one),
/// highlighting the step being shown. Runs in the background.
pub fn play_reports(from: usize, only_step: Option<usize>) {
    spawn_local(async move {
        let a = app();
        let reports = a.reports.get_untracked();
        let last = if only_step.is_some() {
            from + 1
        } else {
            reports.len()
        };
        for (index, report) in reports.iter().enumerate().take(last).skip(from) {
            let all_steps = report["steps"].as_array().cloned().unwrap_or_default();
            let offset = only_step.unwrap_or(0);
            let steps: Vec<Value> = all_steps
                .iter()
                .skip(offset)
                .take(if only_step.is_some() { 1 } else { usize::MAX })
                .map(|st| json!({ "ok": st["ok"], "toClient": s(&st["observed"]).starts_with("client") }))
                .collect();
            let payload = json!({ "executed": report["executed"], "steps": steps });
            let title = demo_title(report);
            let verdict_key = verdict(report).1;
            let still_current = fx::play(&payload, move |i: i32| {
                let a = app();
                if i < 0 {
                    a.playing.set(None);
                    a.caption
                        .set(Caption::Text(format!("{title} · {}", tu(verdict_key))));
                } else {
                    let step = i as usize + offset;
                    a.playing.set(Some((index, step)));
                    let st = all_steps.get(step).cloned().unwrap_or(Value::Null);
                    a.caption.set(Caption::Text(format!(
                        "{title} · {} → {}",
                        s(&st["attempt"]),
                        s(&st["observed"])
                    )));
                }
            })
            .await;
            // A newer run took over: stop feeding the old one.
            if still_current == Some(false) {
                return;
            }
        }
    });
}

/// Returns (all executed attacks refused, summary).
async fn crack(demo: &str) -> Result<(bool, String), String> {
    let a = app();
    a.crack_summary.set(Res {
        kind: Kind::None,
        text: tu("c.running").into(),
        state: "running",
    });
    let out = if a.crack_mode.get_untracked() == "live" {
        let out = fetch_json("/api/crack", Some(&json!({ "demo": demo }))).await?;
        if out["ok"] != true {
            return Err(s(&out["error"]).to_string());
        }
        out
    } else {
        tool("crack_run", json!({ "demo": demo })).await?
    };
    let reports = out["reports"].as_array().cloned().unwrap_or_default();
    let executed = reports.iter().filter(|r| r["executed"] == true).count();
    let defended = reports
        .iter()
        .filter(|r| r["executed"] == true && r["defended"] == true)
        .count();
    remember_results(&reports);
    a.reports.set(reports);
    fx::enter("#crack-reports");
    play_reports(0, None);
    Ok((
        executed == defended,
        tf("c.summary", &[&defended.to_string(), &executed.to_string()]),
    ))
}

/// The four ASA-2026-001 findings, tried against the running server.
async fn advisory() -> Result<(bool, String), String> {
    let a = app();
    a.crack_summary.set(Res {
        kind: Kind::None,
        text: tu("c.running").into(),
        state: "running",
    });
    let out = fetch_json("/api/advisory", Some(&json!({}))).await?;
    if out["ok"] != true {
        return Err(s(&out["error"]).to_string());
    }
    let reports = out["reports"].as_array().cloned().unwrap_or_default();
    let total = reports.len();
    let defended = reports.iter().filter(|r| r["defended"] == true).count();
    a.reports.set(reports);
    fx::enter("#crack-reports");
    play_reports(0, None);
    Ok((
        total > 0 && defended == total,
        tf(
            "c.asa.summary",
            &[&defended.to_string(), &total.to_string()],
        ),
    ))
}

// ------------------------------------------------------- docs and use case --

/// Show one of the project's documents, rendered from Markdown.
/// `which` is `security`, `spec`, `worklog`, optionally with `:N` to jump to
/// numbered section N.
async fn show_doc(which: &str) -> Result<(), String> {
    let (name, section) = which.split_once(':').unwrap_or((which, ""));
    let uri = match name {
        "security" => "pq://security/assumptions",
        "spec" => "pq://spec",
        "worklog" => "pq://worklog",
        other => return Err(format!("unknown document {other}")),
    };
    show_page("docs");
    let reply = rpc("resources/read", json!({ "uri": uri })).await?;
    let markdown = s(&reply["result"]["contents"][0]["text"]);
    let a = app();
    a.doc_html.set(md::render(markdown));
    a.doc_hint.set(Caption::Key("doc.english"));
    let _ = sleep(20).await;
    if let Some(target) = util::by_id(&format!("sec-{section}")) {
        target.scroll_into_view();
    }
    fx::enter("#doc-body");
    Ok(())
}

async fn usecase() -> Result<(), String> {
    let a = app();
    a.uc_steps.set(Vec::new());
    let add = |ok: bool, text: String| app().uc_steps.update(|v| v.push((ok, text)));
    let statement = a.uc_statement.get_untracked();
    let wallet = need_wallet()?;

    let info = tool("pq_info", json!({})).await?;
    let pq = info["session"]["post_quantum"] == true;
    add(
        pq,
        tf(
            "u.s1",
            &[
                s(&info["session"]["transport"]),
                s(&info["session"]["protection"]),
            ],
        ) + if pq { "" } else { tu("u.s1.warn") },
    );
    let signed = tool(
        "sign_message",
        json!({ "wallet": wallet, "message": statement }),
    )
    .await?;
    add(true, tf("u.s2", &[&signed["signature_bytes"].to_string()]));
    let check = |message: String| json!({ "public_key": signed["public_key"], "message": message, "signature": signed["signature"], "address": signed["address"] });
    let good = tool("verify_message", check(statement.clone())).await?;
    add(
        good["valid"] == true,
        tf("u.s3", &[s(&signed["address"]), &good["valid"].to_string()]),
    );
    let forged = tool(
        "verify_message",
        check(statement.replace("10", "1000") + " "),
    )
    .await?;
    add(
        forged["valid"] == false,
        tf("u.s4", &[&forged["valid"].to_string()]),
    );
    let sealed = tool(
        "envelope_seal",
        json!({ "recipient": wallet, "context": "audit-log:2026", "plaintext": statement }),
    )
    .await?;
    let opened = tool(
        "envelope_open",
        json!({ "wallet": wallet, "context": "audit-log:2026", "envelope": sealed["envelope"] }),
    )
    .await?;
    add(
        opened["plaintext"] == statement.as_str(),
        tf("u.s5", &[&sealed["envelope_bytes"].to_string()]),
    );
    add(true, tu("u.s6").into());
    Ok(())
}

// -------------------------------------------------------------- inspector --

async fn list(method: &str) -> Result<(), String> {
    let reply = rpc(method, json!({})).await?;
    let result = &reply["result"];
    let kind = ["tools", "resources", "resourceTemplates", "prompts"]
        .into_iter()
        .find(|k| result.get(k).is_some())
        .unwrap_or("tools");
    app().listing.set(Some(Listing {
        kind,
        rows: result[kind].as_array().cloned().unwrap_or_default(),
        next: result["nextCursor"].as_str().map(str::to_string),
    }));
    app().listing_error.set(None);
    Ok(())
}

async fn raw() -> Result<(), String> {
    let a = app();
    let params: Value = serde_json::from_str(&a.raw_params.get_untracked())
        .map_err(|e| tf("i.badjson", &[&e.to_string()]))?;
    let reply = fetch_json(
        "/api/rpc",
        Some(&json!({ "transport": a.transport.get_untracked(), "method": a.raw_method.get_untracked(), "params": params })),
    )
    .await?;
    let shown = if reply["ok"] == true {
        &reply["result"]
    } else {
        &reply["error"]
    };
    a.raw_out.set(util::pretty(shown));
    let notes: Vec<String> = reply["notifications"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| n.to_string())
        .collect();
    a.raw_notes.set(if notes.is_empty() {
        tu("i.nonotes").to_string()
    } else {
        notes.join("\n")
    });
    Ok(())
}

/// Returns (passed, total).
async fn selftest() -> Result<(usize, usize), String> {
    let a = app();
    a.selftest_summary.set(Res {
        kind: Kind::None,
        text: tu("c.running").into(),
        state: "running",
    });
    let out = fetch_json(
        "/api/selftest",
        Some(&json!({ "transport": a.transport.get_untracked() })),
    )
    .await?;
    let checks = out["checks"]
        .as_array()
        .cloned()
        .ok_or_else(|| s(&out["error"]).to_string())?;
    let passed = checks.iter().filter(|c| c["pass"] == true).count();
    let total = checks.len();
    a.checks.set(checks);
    fx::enter("#selftest-list");
    Ok((passed, total))
}

/// Copy `text`; the copy button with this id says so for a moment.
async fn copy_with_feedback(text: &str, id: &str) {
    let copied = fx::copy(text).await;
    app().copied.set(Some((id.to_string(), copied)));
    let _ = sleep(1600).await;
    if app()
        .copied
        .with_untracked(|c| c.as_ref().is_some_and(|(k, _)| k == id))
    {
        app().copied.set(None);
    }
}

/// The text of a copy target, by id.
fn copy_source(id: &str) -> String {
    util::by_id(id)
        .and_then(|e| e.text_content())
        .unwrap_or_default()
}

// --------------------------------------------------------------- dispatch --

/// One press: `action` names the handler, `arg` is its argument. Burst
/// feedback goes to the element with id `from`, when there is one.
pub async fn handle(action: &str, arg: &str) {
    let a = app();
    match action {
        "nav" => {
            show_page(arg);
            if arg == "wallets" || arg == "envelope" {
                let _ = refresh_wallets(None).await;
            }
        }
        "sheet" => a.sheet.set(if arg.is_empty() {
            None
        } else {
            Some(sheet_id(arg))
        }),
        "info" => match tool("pq_info", json!({})).await {
            Ok(v) => a.info.set(util::pretty(&v)),
            Err(e) => a.info.set(e),
        },
        "chain-note" => match tool("chain_note", json!({})).await {
            Ok(v) => a.chain.set(s(&v["note"]).to_string()),
            Err(e) => a.chain.set(e),
        },
        "wallet-create" => a.wallet_msg.set(Res::from(wallet_create().await)),
        "wallet-refresh" => {
            if let Err(e) = refresh_wallets(None).await {
                a.wallet_msg.set(Res::bad(e));
            }
        }
        "wallet-select" => {
            a.wallet.set(arg.to_string());
            a.wallet_msg.set(Res::ok(tf("w.using", &[arg])));
        }
        "wallet-export" => match tool(
            "wallet_export_mnemonic",
            json!({ "wallet": arg, "confirm": true }),
        )
        .await
        {
            Ok(v) => {
                a.wallet_msg
                    .set(Res::ok(tf("w.exported", &[&wallet_name(arg)])));
                show_mnemonic(s(&v["mnemonic"]));
            }
            Err(e) => a.wallet_msg.set(Res::bad(e)),
        },
        "mnemonic-toggle" => a.mnemonic_masked.update(|m| *m = !*m),
        "mnemonic-random" => match fetch_json("/api/mnemonic", Some(&json!({}))).await {
            Ok(v) if v["ok"] == true => {
                a.import_mnemonic.set(s(&v["mnemonic"]).to_string());
                a.import_masked.set(true);
                a.import_msg.set(Res::ok(tu("w.random.done")));
            }
            Ok(v) => a.import_msg.set(Res::bad(s(&v["error"]))),
            Err(e) => a.import_msg.set(Res::bad(e)),
        },
        "import-toggle" => a.import_masked.update(|m| *m = !*m),
        "mnemonic-copy" => copy_with_feedback(&a.mnemonic.get_untracked(), "mnemonic").await,
        "mnemonic-clear" => {
            clear_mnemonic();
            a.wallet_msg.set(Res::ok(tu("w.cleared")));
        }
        // The Delete button: the first press only arms it, the second deletes.
        "wallet-delete" => {
            if delete_confirmed(arg) {
                delete_wallet(arg).await;
            } else {
                arm_delete(arg);
            }
        }
        // Deletes at once. No button carries this action: it exists for the
        // page's self-check, which cleans up the wallets it made.
        "wallet-delete-now" => delete_wallet(arg).await,
        "wallet-import" => {
            let label = a.import_label.get_untracked();
            let mut args = json!({ "mnemonic": a.import_mnemonic.get_untracked() });
            if !label.trim().is_empty() {
                args["label"] = json!(label);
            }
            match tool("wallet_import", args).await {
                Ok(v) => {
                    a.import_mnemonic.set(String::new());
                    a.import_masked.set(true);
                    let _ = refresh_wallets(Some(s(&v["address"]))).await;
                    a.import_msg
                        .set(Res::ok(tf("w.imported", &[s(&v["address"])])));
                }
                Err(e) => a.import_msg.set(Res::bad(e)),
            }
        }
        "wallet-derive" => match tool("wallet_create", json!({ "from": arg })).await {
            Ok(w) => {
                let address = s(&w["address"]).to_string();
                let _ = refresh_wallets(Some(&address)).await;
                a.wallet_msg.set(Res::ok(tf(
                    "w.derived",
                    &[s(&w["label"]), &address, &w["index"].to_string()],
                )));
            }
            Err(e) => a.wallet_msg.set(Res::bad(e)),
        },
        "sign" => a.sign_msg.set(Res::from(sign().await)),
        "verify" => a.verify_msg.set(verify().await),
        "tamper-message" => {
            a.v_message.update(|m| m.push('!'));
            a.verify_msg.set(verify().await);
        }
        "tamper-signature" => {
            flip_hex_digit(a.v_signature, 200);
            a.verify_msg.set(verify().await);
        }
        "seal" => a.envelope_msg.set(Res::from(seal().await)),
        "seal-second" => a.envelope_msg.set(Res::from(use_second_wallet().await)),
        "open" => a.envelope_msg.set(Res::from(open().await)),
        "copy" => copy_with_feedback(&copy_source(arg), arg).await,
        "theme" => {
            let next = if a.theme.get_untracked() == "dark" {
                "light"
            } else {
                "dark"
            };
            set_theme(next, true);
        }
        "crack" | "advisory" => {
            util::reveal("stage");
            let outcome = if action == "crack" {
                crack(arg).await
            } else {
                advisory().await
            };
            a.crack_summary.set(match outcome {
                Ok((ok, summary)) => Res {
                    kind: if ok { Kind::Ok } else { Kind::Bad },
                    text: summary,
                    state: "",
                },
                Err(e) => Res::bad(e),
            });
        }
        "viz-step" => {
            if let Some((report, step)) = arg.split_once(':') {
                if let (Ok(report), Ok(step)) = (report.parse(), step.parse()) {
                    util::reveal("stage");
                    play_reports(report, Some(step));
                }
            }
        }
        "doc" => {
            if let Err(e) = show_doc(arg).await {
                a.doc_html.set(md::escape(&e));
            }
        }
        "usecase" => {
            if let Err(e) = usecase().await {
                a.uc_steps.update(|v| v.push((false, e)));
            }
            fx::enter("#usecase-steps");
        }
        "list" => {
            if let Err(e) = list(arg).await {
                a.listing_error.set(Some(e));
            }
        }
        "pick-tool" => {
            a.raw_method.set("tools/call".into());
            a.raw_params
                .set(json!({ "name": arg, "arguments": {} }).to_string());
        }
        "pick-prompt" => {
            a.raw_method.set("prompts/get".into());
            a.raw_params
                .set(json!({ "name": arg, "arguments": {} }).to_string());
        }
        "pick-resource" => {
            a.raw_method.set("resources/read".into());
            a.raw_params.set(json!({ "uri": arg }).to_string());
            if let Err(e) = raw().await {
                a.raw_out.set(e);
            }
        }
        "raw" => {
            if let Err(e) = raw().await {
                a.raw_out.set(e);
            }
        }
        "selftest" => a.selftest_summary.set(match selftest().await {
            Ok((passed, total)) => Res {
                kind: if passed == total { Kind::Ok } else { Kind::Bad },
                text: tf(
                    "t.summary",
                    &[
                        &passed.to_string(),
                        &total.to_string(),
                        a.transport.get_untracked(),
                    ],
                ),
                state: "",
            },
            Err(e) => Res::bad(e),
        }),
        _ => {}
    }
}

fn sheet_id(name: &str) -> &'static str {
    match name {
        "settings" => "settings",
        _ => "pages",
    }
}

/// Deep links: `?page=crack` opens a page, `&run=replay` runs a demo there,
/// `?doc=spec:6` opens a document.
pub async fn follow_deep_links() {
    if let Some(page) = util::query_param("page") {
        if page_exists(&page) {
            handle("nav", &page).await;
        }
    }
    if let Some(demo) = util::query_param("run") {
        handle("nav", "crack").await;
        handle("crack", &demo).await;
    }
    if let Some(doc) = util::query_param("doc") {
        handle("doc", &doc).await;
    }
}
