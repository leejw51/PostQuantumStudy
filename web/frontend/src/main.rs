//! Browser UI for pq-web, in Rust (WebAssembly). No JavaScript: every click
//! is handled here and every request goes to the backend's `/api`, which is
//! the MCP client.
#![forbid(unsafe_code)]

use serde_json::{json, Value};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    Document, Element, HtmlInputElement, HtmlSelectElement, HtmlTextAreaElement, RequestInit,
    Response,
};

// ------------------------------------------------------------ DOM helpers --

fn document() -> Document {
    web_sys::window()
        .and_then(|w| w.document())
        .expect("a browser document")
}

fn el(id: &str) -> Element {
    document()
        .get_element_by_id(id)
        .unwrap_or_else(|| panic!("missing element #{id}"))
}

/// Value of an input, textarea or select.
fn val(id: &str) -> String {
    let e = el(id);
    if let Some(i) = e.dyn_ref::<HtmlInputElement>() {
        i.value()
    } else if let Some(t) = e.dyn_ref::<HtmlTextAreaElement>() {
        t.value()
    } else if let Some(s) = e.dyn_ref::<HtmlSelectElement>() {
        s.value()
    } else {
        String::new()
    }
}

fn set_val(id: &str, value: &str) {
    let e = el(id);
    if let Some(i) = e.dyn_ref::<HtmlInputElement>() {
        i.set_value(value);
    } else if let Some(t) = e.dyn_ref::<HtmlTextAreaElement>() {
        t.set_value(value);
    } else if let Some(s) = e.dyn_ref::<HtmlSelectElement>() {
        s.set_value(value);
    }
}

fn set_text(id: &str, text: &str) {
    el(id).set_text_content(Some(text));
}

fn set_html(id: &str, html: &str) {
    el(id).set_inner_html(html);
}

/// Show a result line, green or red.
fn result(id: &str, ok: bool, text: &str) {
    let e = el(id);
    e.set_class_name(if ok { "res ok" } else { "res bad" });
    e.set_text_content(Some(&format!("{} {text}", if ok { "✓" } else { "✗" })));
}

/// Escape text for use inside HTML.
fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(&abbreviate(v)).unwrap_or_default()
}

/// Shorten long hex strings for display.
fn abbreviate(v: &Value) -> Value {
    match v {
        Value::String(s) if s.len() > 120 && s.chars().all(|c| c.is_ascii_hexdigit()) => {
            Value::String(format!(
                "{}…{} ({} bytes)",
                &s[..32],
                &s[s.len() - 8..],
                s.len() / 2
            ))
        }
        Value::Array(a) => Value::Array(a.iter().map(abbreviate).collect()),
        Value::Object(o) => {
            Value::Object(o.iter().map(|(k, v)| (k.clone(), abbreviate(v))).collect())
        }
        other => other.clone(),
    }
}

fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

// ------------------------------------------------------------ backend API --

async fn fetch_json(path: &str, body: Option<&Value>) -> Result<Value, String> {
    let js = |e: JsValue| format!("{e:?}");
    let init = RequestInit::new();
    if let Some(body) = body {
        init.set_method("POST");
        init.set_body(&JsValue::from_str(&body.to_string()));
        let headers = web_sys::Headers::new().map_err(js)?;
        headers
            .set("Content-Type", "application/json")
            .map_err(js)?;
        init.set_headers(&headers);
    }
    let window = web_sys::window().ok_or("no window")?;
    let response: Response = JsFuture::from(window.fetch_with_str_and_init(path, &init))
        .await
        .map_err(|_| "the backend is not reachable".to_string())?
        .dyn_into()
        .map_err(js)?;
    let text = JsFuture::from(response.text().map_err(js)?)
        .await
        .map_err(js)?
        .as_string()
        .unwrap_or_default();
    serde_json::from_str(&text).map_err(|_| format!("HTTP {}: {text}", response.status()))
}

fn transport() -> String {
    val("transport")
}

/// One MCP request over the selected transport. Returns the whole backend
/// reply: `{ ok, result | error, notifications, server_key, total_ms }`.
async fn rpc(method: &str, params: Value) -> Result<Value, String> {
    set_text("busy", &format!("{method} over {}…", transport()));
    let reply = fetch_json(
        "/api/rpc",
        Some(&json!({ "transport": transport(), "method": method, "params": params })),
    )
    .await;
    match &reply {
        Ok(r) => set_text(
            "busy",
            &format!(
                "{method} over {}: {:.0} ms",
                s(&r["transport"]),
                r["total_ms"].as_f64().unwrap_or(0.0)
            ),
        ),
        Err(e) => set_text("busy", e),
    }
    let reply = reply?;
    if reply["ok"] == true {
        Ok(reply)
    } else {
        Err(format!(
            "{} {}",
            reply["error"]["code"]
                .as_i64()
                .map(|c| format!("JSON-RPC error {c}:"))
                .unwrap_or_default(),
            s(&reply["error"]["message"])
        ))
    }
}

/// Call a tool; `Ok` is its structured content, `Err` its error text.
async fn tool(name: &str, arguments: Value) -> Result<Value, String> {
    let reply = rpc(
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )
    .await?;
    let result = &reply["result"];
    if result["isError"] == true {
        Err(s(&result["content"][0]["text"]).to_string())
    } else {
        Ok(result["structuredContent"].clone())
    }
}

// ------------------------------------------------------------------ pages --

fn show_page(name: &str) {
    let pages = document().query_selector_all(".page").expect("pages");
    for i in 0..pages.length() {
        if let Some(page) = pages.get(i).and_then(|n| n.dyn_into::<Element>().ok()) {
            let _ = page
                .class_list()
                .toggle_with_force("active", page.id() == format!("page-{name}"));
        }
    }
    let buttons = document().query_selector_all("nav button").expect("nav");
    for i in 0..buttons.length() {
        if let Some(b) = buttons.get(i).and_then(|n| n.dyn_into::<Element>().ok()) {
            let on = b.get_attribute("data-arg").as_deref() == Some(name);
            let _ = b.class_list().toggle_with_force("active", on);
        }
    }
}

fn update_protection() {
    let badge = el("protection");
    let (class, text) = match transport().as_str() {
        "pq" => (
            "badge ok",
            "post-quantum: X25519+ML-KEM-768, Ed25519+ML-DSA-65",
        ),
        "http" => ("badge warn", "plaintext HTTP on loopback"),
        _ => ("badge warn", "plaintext local pipe"),
    };
    badge.set_class_name(class);
    badge.set_text_content(Some(text));
}

async fn load_status() {
    match fetch_json("/api/status", None).await {
        Ok(st) => {
            let t = &st["transports"];
            let row = |name: &str| {
                format!(
                    "<tr><td><b>{name}</b></td><td class=mono>{}</td><td>{}</td></tr>",
                    esc(s(&t[name]["target"])),
                    if t[name]["post_quantum"] == true {
                        format!(
                            "<span class='badge ok'>post-quantum</span> <small class=dim>server key {}</small>",
                            esc(s(&t[name]["server_fingerprint"]))
                        )
                    } else {
                        "<span class='badge warn'>plaintext</span>".into()
                    }
                )
            };
            set_html(
                "status",
                &format!(
                    "<table><tr><th>Transport</th><th>Target</th><th>In transit</th></tr>{}{}{}</table>\
                     <p><small class=dim>Data directory: {}</small></p>",
                    row("pq"),
                    row("http"),
                    row("stdio"),
                    esc(s(&st["data_dir"]))
                ),
            );
            set_text("data-dir", &format!("in {}", s(&st["data_dir"])));
        }
        Err(e) => set_text("status", &e),
    }
}

/// Reload the wallet table and the wallet selector.
async fn refresh_wallets(select: Option<&str>) -> Result<usize, String> {
    let listed = tool("wallet_list", json!({})).await?;
    let wallets = listed["wallets"].as_array().cloned().unwrap_or_default();
    let previous = select.map(str::to_string).unwrap_or_else(|| val("wallet"));
    let mut rows =
        String::from("<table><tr><th>Label</th><th>Address</th><th>Created</th><th></th></tr>");
    let mut options = String::new();
    for w in &wallets {
        let (label, address) = (esc(s(&w["label"])), esc(s(&w["address"])));
        rows += &format!(
            "<tr><td>{label}</td><td class=mono>{address}</td><td>{}</td><td>\
             <button data-action='wallet-select' data-arg='{address}'>Use</button>\
             <button data-action='wallet-export' data-arg='{address}'>Export</button>\
             <button class=danger data-action='wallet-delete' data-arg='{address}'>Delete</button></td></tr>",
            esc(s(&w["created_at"]))
        );
        options += &format!("<option value='{address}'>{label} — {address}</option>");
    }
    rows += "</table>";
    if wallets.is_empty() {
        rows = "<p><small class=dim>No wallets yet. Create one above.</small></p>".into();
        options = "<option value=''>(none yet)</option>".into();
    }
    set_html("wallet-list", &rows);
    set_html("wallet", &options);
    if wallets.iter().any(|w| s(&w["address"]) == previous) {
        set_val("wallet", &previous);
    }
    Ok(wallets.len())
}

fn need_wallet() -> Result<String, String> {
    let w = val("wallet");
    if w.is_empty() {
        Err("create a wallet first (Wallets page)".into())
    } else {
        Ok(w)
    }
}

async fn wallet_create() -> Result<String, String> {
    let label = val("new-label");
    let args = if label.trim().is_empty() {
        json!({})
    } else {
        json!({ "label": label })
    };
    let w = tool("wallet_create", args).await?;
    let address = s(&w["address"]).to_string();
    refresh_wallets(Some(&address)).await?;
    set_val("new-label", "");
    Ok(format!(
        "Created {} ({}). Public key {} bytes. The mnemonic stayed on the server.",
        s(&w["label"]),
        address,
        s(&w["public_key"]).len() / 2
    ))
}

async fn sign() -> Result<String, String> {
    let message = val("message");
    let signed = tool(
        "sign_message",
        json!({ "wallet": need_wallet()?, "message": message }),
    )
    .await?;
    set_val("v-message", &message);
    set_val("v-address", s(&signed["address"]));
    set_val("v-pubkey", s(&signed["public_key"]));
    set_val("v-signature", s(&signed["signature"]));
    set_text("verify-msg", "");
    set_text(
        "sign-time",
        &format!(
            "signed in {:.1} ms on the server",
            signed["sign_ms"].as_f64().unwrap_or(0.0)
        ),
    );
    Ok(format!(
        "{}-byte ML-DSA-87 signature by {}",
        signed["signature_bytes"],
        s(&signed["address"])
    ))
}

/// Returns (valid, description).
async fn verify() -> Result<(bool, String), String> {
    let v = tool(
        "verify_message",
        json!({
            "public_key": val("v-pubkey"),
            "message": val("v-message"),
            "signature": val("v-signature"),
            "address": val("v-address"),
        }),
    )
    .await?;
    let sig = v["signature_valid"] == true;
    let addr = v["address_matches"] != false;
    let text = format!(
        "signature {} · address {} (public key hashes to {})",
        if sig { "VALID" } else { "INVALID" },
        if addr { "matches" } else { "does NOT match" },
        v["derived_address"].as_str().unwrap_or("n/a"),
    );
    Ok((v["valid"] == true, text))
}

fn flip_hex_digit(id: &str, at: usize) {
    let mut chars: Vec<char> = val(id).chars().collect();
    if let Some(c) = chars.get_mut(at) {
        *c = if *c == '0' { '1' } else { '0' };
    }
    set_val(id, &chars.into_iter().collect::<String>());
}

async fn seal() -> Result<String, String> {
    let mut recipient = val("e-recipient");
    if recipient.trim().is_empty() {
        recipient = need_wallet()?;
        set_val("e-recipient", &recipient);
    }
    let sealed = tool(
        "envelope_seal",
        json!({ "recipient": recipient, "context": val("e-context"), "plaintext": val("e-secret") }),
    )
    .await?;
    set_val("e-envelope", s(&sealed["envelope"]));
    Ok(format!(
        "Sealed: {} bytes ({} bytes overhead)",
        sealed["envelope_bytes"], sealed["overhead_bytes"]
    ))
}

async fn open() -> Result<String, String> {
    let opened = tool(
        "envelope_open",
        json!({ "wallet": need_wallet()?, "context": val("e-context"), "envelope": val("e-envelope") }),
    )
    .await?;
    Ok(format!("Opened: {}", s(&opened["plaintext"])))
}

fn render_reports(out: &Value) -> String {
    let mut html = String::new();
    for r in out["reports"].as_array().into_iter().flatten() {
        let executed = r["executed"] == true;
        let (class, verdict) = match (executed, r["defended"] == true) {
            (false, _) => ("warn", "EXPLAINED, NOT EXECUTED"),
            (true, true) => ("ok", "DEFENDED"),
            (true, false) => ("bad", "NOT DEFENDED"),
        };
        let assumptions: Vec<&str> = r["assumptions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        html += &format!(
            "<div class=report><h3>{} <span class='badge {class}'>{verdict}</span> <small class=dim>{} · {} · {} ms</small></h3>\
             <p><b>Attack.</b> {}</p><ul class=steps>",
            esc(s(&r["title"])),
            esc(&assumptions.join(", ")),
            esc(s(&r["target"])),
            r["elapsed_ms"],
            esc(s(&r["attack"]))
        );
        for step in r["steps"].as_array().into_iter().flatten() {
            let class = match (executed, step["ok"] == true) {
                (false, _) => "info",
                (true, true) => "ok",
                (true, false) => "bad",
            };
            html += &format!(
                "<li class={class}><b>{}</b><br>→ {}</li>",
                esc(s(&step["attempt"])),
                esc(s(&step["observed"]))
            );
        }
        html += &format!(
            "</ul><p class=lesson><b>Why.</b> {}</p></div>",
            esc(s(&r["lesson"]))
        );
    }
    html
}

/// Returns (all executed attacks refused, summary).
async fn crack(demo: &str) -> Result<(bool, String), String> {
    let live = val("crack-mode") == "live";
    set_text("crack-summary", "running…");
    let out = if live {
        let out = fetch_json("/api/crack", Some(&json!({ "demo": demo }))).await?;
        if out["ok"] != true {
            return Err(s(&out["error"]).to_string());
        }
        out
    } else {
        tool("crack_run", json!({ "demo": demo })).await?
    };
    set_html("crack-reports", &render_reports(&out));
    Ok((out["all_defended"] == true, s(&out["summary"]).to_string()))
}

async fn usecase() -> Result<(), String> {
    let list = el("usecase-steps");
    list.set_inner_html("");
    let add = |ok: bool, text: String| {
        let class = if ok { "ok" } else { "bad" };
        let _ = list.insert_adjacent_html(
            "beforeend",
            &format!("<li class={class}>{}</li>", esc(&text)),
        );
    };
    let statement = val("uc-statement");
    let wallet = need_wallet()?;

    let info = tool("pq_info", json!({})).await?;
    let pq = info["session"]["post_quantum"] == true;
    add(
        pq,
        format!(
            "1. Channel: {} — {}{}",
            s(&info["session"]["transport"]),
            s(&info["session"]["protection"]),
            if pq {
                ""
            } else {
                ". A recording of this session is readable once X25519 is broken: switch the transport to pq."
            }
        ),
    );
    let signed = tool(
        "sign_message",
        json!({ "wallet": wallet, "message": statement }),
    )
    .await?;
    add(
        true,
        format!(
            "2. The agent signs the statement with ML-DSA-87: {} bytes (ECDSA would be 64).",
            signed["signature_bytes"]
        ),
    );
    let check = |message: String| json!({ "public_key": signed["public_key"], "message": message, "signature": signed["signature"], "address": signed["address"] });
    let good = tool("verify_message", check(statement.clone())).await?;
    add(
        good["valid"] == true,
        format!(
            "3. An auditor verifies it against the agent's address {}: valid = {}",
            s(&signed["address"]),
            good["valid"]
        ),
    );
    let forged = tool(
        "verify_message",
        check(statement.replace("10", "1000") + " "),
    )
    .await?;
    add(
        forged["valid"] == false,
        format!(
            "4. Someone edits the statement afterwards: valid = {} (must be false)",
            forged["valid"]
        ),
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
        format!(
            "5. The record is stored encrypted to the agent with the hybrid envelope ({} bytes) and opens again.",
            sealed["envelope_bytes"]
        ),
    );
    add(
        true,
        "Not shown: the wallet key lives unencrypted on the server's disk, and the signature has no domain or time binding. See SECURITY.md.".into(),
    );
    Ok(())
}

async fn list(method: &str) -> Result<(), String> {
    let reply = rpc(method, json!({})).await?;
    let result = &reply["result"];
    let mut html = String::new();
    let key = ["tools", "resources", "resourceTemplates", "prompts"]
        .into_iter()
        .find(|k| result.get(k).is_some())
        .unwrap_or("tools");
    html += "<table>";
    for item in result[key].as_array().into_iter().flatten() {
        let name = item["name"].as_str().unwrap_or_default();
        let id = item["uri"]
            .as_str()
            .or(item["uriTemplate"].as_str())
            .unwrap_or(name);
        let action = match key {
            "tools" => format!(
                "<button data-action='pick-tool' data-arg='{}'>Fill</button>",
                esc(name)
            ),
            "resources" => format!(
                "<button data-action='pick-resource' data-arg='{}'>Read</button>",
                esc(id)
            ),
            "prompts" => format!(
                "<button data-action='pick-prompt' data-arg='{}'>Fill</button>",
                esc(name)
            ),
            _ => String::new(),
        };
        html += &format!(
            "<tr><td class=mono>{}</td><td>{}</td><td>{action}</td></tr>",
            esc(id),
            esc(item["description"]
                .as_str()
                .or(item["title"].as_str())
                .unwrap_or_default())
        );
    }
    html += "</table>";
    if let Some(next) = result["nextCursor"].as_str() {
        html += &format!("<p><small class=dim>nextCursor: {}</small></p>", esc(next));
    }
    set_html("listing", &html);
    Ok(())
}

async fn raw() -> Result<(), String> {
    let params: Value = serde_json::from_str(&val("raw-params"))
        .map_err(|e| format!("params are not JSON: {e}"))?;
    let reply = fetch_json(
        "/api/rpc",
        Some(&json!({ "transport": transport(), "method": val("raw-method"), "params": params })),
    )
    .await?;
    let shown = if reply["ok"] == true {
        &reply["result"]
    } else {
        &reply["error"]
    };
    set_text("raw-out", &pretty(shown));
    let notes: Vec<String> = reply["notifications"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|n| n.to_string())
        .collect();
    set_text(
        "raw-notes",
        &if notes.is_empty() {
            "(none)".to_string()
        } else {
            notes.join("\n")
        },
    );
    Ok(())
}

/// Returns (passed, total).
async fn selftest() -> Result<(usize, usize), String> {
    set_text("selftest-summary", "running…");
    let out = fetch_json("/api/selftest", Some(&json!({ "transport": transport() }))).await?;
    let checks = out["checks"]
        .as_array()
        .cloned()
        .ok_or_else(|| s(&out["error"]).to_string())?;
    let mut html = String::from("<table>");
    for c in &checks {
        let ok = c["pass"] == true;
        html += &format!(
            "<tr><td class={}><b>{}</b></td><td>{}<br><small class=dim>{}</small></td></tr>",
            if ok { "ok" } else { "bad" },
            if ok { "PASS" } else { "FAIL" },
            esc(s(&c["name"])),
            esc(s(&c["detail"]))
        );
    }
    set_html("selftest-list", &(html + "</table>"));
    let passed = checks.iter().filter(|c| c["pass"] == true).count();
    Ok((passed, checks.len()))
}

// --------------------------------------------------------------- dispatch --

/// Run a `Result<String, String>` action and show its outcome in `#target`.
macro_rules! report {
    ($target:expr, $action:expr) => {
        match $action.await {
            Ok(text) => result($target, true, &text),
            Err(e) => result($target, false, &e),
        }
    };
}

async fn handle(action: String, arg: String) {
    match action.as_str() {
        "nav" => {
            show_page(&arg);
            if arg == "wallets" {
                let _ = refresh_wallets(None).await;
            }
        }
        "info" => match tool("pq_info", json!({})).await {
            Ok(v) => set_text("info", &pretty(&v)),
            Err(e) => set_text("info", &e),
        },
        "chain-note" => match tool("chain_note", json!({})).await {
            Ok(v) => set_text("chain-note", s(&v["note"])),
            Err(e) => set_text("chain-note", &e),
        },
        "wallet-create" => report!("wallet-msg", wallet_create()),
        "wallet-refresh" => {
            if let Err(e) = refresh_wallets(None).await {
                result("wallet-msg", false, &e);
            }
        }
        "wallet-select" => {
            set_val("wallet", &arg);
            result("wallet-msg", true, &format!("Using {arg}"));
        }
        "wallet-export" => {
            match tool(
                "wallet_export_mnemonic",
                json!({ "wallet": arg, "confirm": true }),
            )
            .await
            {
                Ok(v) => set_val("mnemonic", s(&v["mnemonic"])),
                Err(e) => result("wallet-msg", false, &e),
            }
        }
        "wallet-delete" => {
            let outcome = tool("wallet_delete", json!({ "wallet": arg })).await;
            let _ = refresh_wallets(None).await;
            set_val("mnemonic", "");
            match outcome {
                Ok(v) => result("wallet-msg", true, &format!("Deleted {}", s(&v["address"]))),
                Err(e) => result("wallet-msg", false, &e),
            }
        }
        "wallet-import" => {
            let label = val("import-label");
            let mut args = json!({ "mnemonic": val("import-mnemonic") });
            if !label.trim().is_empty() {
                args["label"] = json!(label);
            }
            match tool("wallet_import", args).await {
                Ok(v) => {
                    set_val("import-mnemonic", "");
                    let _ = refresh_wallets(Some(s(&v["address"]))).await;
                    result(
                        "import-msg",
                        true,
                        &format!("Imported {}", s(&v["address"])),
                    );
                }
                Err(e) => result("import-msg", false, &e),
            }
        }
        "sign" => report!("sign-msg", sign()),
        "verify" => match verify().await {
            Ok((ok, text)) => result("verify-msg", ok, &text),
            Err(e) => result("verify-msg", false, &e),
        },
        "tamper-message" => {
            set_val("v-message", &format!("{}!", val("v-message")));
            if let Ok((ok, text)) = verify().await {
                result("verify-msg", ok, &text);
            }
        }
        "tamper-signature" => {
            flip_hex_digit("v-signature", 200);
            if let Ok((ok, text)) = verify().await {
                result("verify-msg", ok, &text);
            }
        }
        "seal" => report!("envelope-msg", seal()),
        "open" => report!("envelope-msg", open()),
        "crack" => match crack(&arg).await {
            Ok((ok, summary)) => result("crack-summary", ok, &summary),
            Err(e) => result("crack-summary", false, &e),
        },
        "security" => match rpc(
            "resources/read",
            json!({ "uri": "pq://security/assumptions" }),
        )
        .await
        {
            Ok(r) => set_text("security", s(&r["result"]["contents"][0]["text"])),
            Err(e) => set_text("security", &e),
        },
        "usecase" => {
            if let Err(e) = usecase().await {
                let _ = el("usecase-steps")
                    .insert_adjacent_html("beforeend", &format!("<li class=bad>{}</li>", esc(&e)));
            }
        }
        "list" => {
            if let Err(e) = list(&arg).await {
                set_text("listing", &e);
            }
        }
        "pick-tool" => {
            set_val("raw-method", "tools/call");
            set_val(
                "raw-params",
                &json!({ "name": arg, "arguments": {} }).to_string(),
            );
        }
        "pick-prompt" => {
            set_val("raw-method", "prompts/get");
            set_val(
                "raw-params",
                &json!({ "name": arg, "arguments": {} }).to_string(),
            );
        }
        "pick-resource" => {
            set_val("raw-method", "resources/read");
            set_val("raw-params", &json!({ "uri": arg }).to_string());
            if let Err(e) = raw().await {
                set_text("raw-out", &e);
            }
        }
        "raw" => {
            if let Err(e) = raw().await {
                set_text("raw-out", &e);
            }
        }
        "selftest" => match selftest().await {
            Ok((passed, total)) => result(
                "selftest-summary",
                passed == total,
                &format!("{passed} of {total} checks passed over {}", transport()),
            ),
            Err(e) => result("selftest-summary", false, &e),
        },
        _ => {}
    }
}

/// `?autotest=1`: drive the UI through its own handlers and write the
/// outcome into `#autotest`, so a headless browser can check the page.
async fn autotest() {
    let mut log: Vec<String> = Vec::new();
    let mut failed = 0;
    let mut check = |name: &str, ok: bool, detail: String| {
        if !ok {
            failed += 1;
        }
        log.push(format!(
            "{} {name}: {detail}",
            if ok { "PASS" } else { "FAIL" }
        ));
    };
    let text = |id: &str| el(id).text_content().unwrap_or_default();

    for t in ["pq", "http", "stdio"] {
        set_val("transport", t);
        update_protection();
        handle("info".into(), String::new()).await;
        let want = match t {
            "pq" => "pq-channel",
            "http" => "streamable-http",
            other => other,
        };
        check(
            &format!("{t}: pq_info"),
            text("info").contains(want),
            format!("mentions {want}"),
        );

        set_val("new-label", &format!("autotest-{t}"));
        handle("wallet-create".into(), String::new()).await;
        check(
            &format!("{t}: create wallet"),
            text("wallet-msg").starts_with('✓'),
            text("wallet-msg"),
        );
        let address = val("wallet");

        handle("sign".into(), String::new()).await;
        check(
            &format!("{t}: sign"),
            val("v-signature").len() == 9254,
            text("sign-msg"),
        );
        handle("verify".into(), String::new()).await;
        check(
            &format!("{t}: verify"),
            text("verify-msg").starts_with('✓'),
            text("verify-msg"),
        );
        handle("tamper-message".into(), String::new()).await;
        check(
            &format!("{t}: tampered message rejected"),
            text("verify-msg").starts_with('✗'),
            text("verify-msg"),
        );
        handle("sign".into(), String::new()).await;
        handle("tamper-signature".into(), String::new()).await;
        check(
            &format!("{t}: tampered signature rejected"),
            text("verify-msg").starts_with('✗'),
            text("verify-msg"),
        );

        set_val("e-recipient", "");
        handle("seal".into(), String::new()).await;
        handle("open".into(), String::new()).await;
        check(
            &format!("{t}: envelope"),
            text("envelope-msg").contains("my secret room key"),
            text("envelope-msg"),
        );

        handle("usecase".into(), String::new()).await;
        let steps = el("usecase-steps").inner_html();
        let bad = steps.matches("class=\"bad\"").count();
        check(
            &format!("{t}: use case scenario"),
            steps.matches("<li").count() == 6 && bad == usize::from(t != "pq"),
            format!("{bad} flagged step(s); only a non-pq channel may be flagged"),
        );

        handle("wallet-export".into(), address.clone()).await;
        check(
            &format!("{t}: export mnemonic"),
            val("mnemonic").split(' ').count() == 24,
            "24 words".into(),
        );
        handle("wallet-delete".into(), address).await;
        check(
            &format!("{t}: delete wallet"),
            text("wallet-msg").contains("Deleted"),
            text("wallet-msg"),
        );
    }

    set_val("transport", "pq");
    for mode in ["live", "tool"] {
        set_val("crack-mode", mode);
        handle("crack".into(), "all".into()).await;
        let reports = el("crack-reports").inner_html();
        check(
            &format!("crack all ({mode})"),
            text("crack-summary").contains("5 of 5")
                && reports.matches(">DEFENDED<").count() == 5
                && reports.matches("NOT EXECUTED").count() == 1
                && !reports.contains("NOT DEFENDED"),
            text("crack-summary"),
        );
    }
    handle("security".into(), String::new()).await;
    check(
        "security resource",
        text("security").contains("Canonical encoding"),
        "SECURITY.md shown".into(),
    );
    handle("list".into(), "tools/list".into()).await;
    check(
        "inspector: tools/list",
        el("listing").inner_html().matches("<tr>").count() == 15,
        "15 tools".into(),
    );
    handle("pick-resource".into(), "pq://info".into()).await;
    check(
        "inspector: read resource",
        text("raw-out").contains("pq://info"),
        "pq://info".into(),
    );
    set_val("raw-method", "no/such");
    set_val("raw-params", "{}");
    handle("raw".into(), String::new()).await;
    check(
        "inspector: unknown method",
        text("raw-out").contains("-32601"),
        "-32601".into(),
    );
    handle("selftest".into(), String::new()).await;
    check(
        "self-test over pq",
        text("selftest-summary").starts_with('✓'),
        text("selftest-summary"),
    );

    let total = log.len();
    let verdict = if failed == 0 {
        "AUTOTEST PASS"
    } else {
        "AUTOTEST FAIL"
    };
    let report = format!("{verdict} {}/{total}\n{}", total - failed, log.join("\n"));
    let out = el("autotest");
    let _ = out.remove_attribute("hidden");
    out.set_text_content(Some(&report));
    // Hand the result to the backend (it accepts it only when started with
    // --autotest-report), so a headless run can be checked from outside.
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_body(&JsValue::from_str(&report));
    if let Some(window) = web_sys::window() {
        let _ = JsFuture::from(window.fetch_with_str_and_init("/api/autotest", &init)).await;
    }
    web_sys::console::log_1(&JsValue::from_str(&format!(
        "{verdict} {}/{total}",
        total - failed
    )));
}

fn main() {
    // One listener for every button: `data-action` names the handler.
    let on_click = Closure::<dyn FnMut(web_sys::Event)>::new(|event: web_sys::Event| {
        let Some(target) = event.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
            return;
        };
        let Ok(Some(button)) = target.closest("[data-action]") else {
            return;
        };
        let action = button.get_attribute("data-action").unwrap_or_default();
        let arg = button.get_attribute("data-arg").unwrap_or_default();
        spawn_local(async move {
            let _ = button.set_attribute("disabled", "");
            handle(action, arg).await;
            let _ = button.remove_attribute("disabled");
        });
    });
    document()
        .add_event_listener_with_callback("click", on_click.as_ref().unchecked_ref())
        .expect("listen for clicks");
    on_click.forget();

    let on_change = Closure::<dyn FnMut()>::new(update_protection);
    el("transport")
        .add_event_listener_with_callback("change", on_change.as_ref().unchecked_ref())
        .expect("listen for transport changes");
    on_change.forget();

    update_protection();
    spawn_local(async {
        load_status().await;
        let _ = refresh_wallets(None).await;
        let search = web_sys::window()
            .and_then(|w| w.location().search().ok())
            .unwrap_or_default();
        if search.contains("autotest=1") {
            autotest().await;
        }
    });
}
