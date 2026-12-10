//! The backend's `/api`: the backend is the MCP client, this page only asks it.

use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{RequestInit, Response};

use crate::state::{app, tf, tu};
use crate::util::s;

pub async fn fetch_json(path: &str, body: Option<&Value>) -> Result<Value, String> {
    crate::fx::net(1);
    let reply = fetch_json_inner(path, body).await;
    crate::fx::net(-1);
    reply
}

async fn fetch_json_inner(path: &str, body: Option<&Value>) -> Result<Value, String> {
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
        .map_err(|_| tu("unreachable").to_string())?
        .dyn_into()
        .map_err(js)?;
    let text = JsFuture::from(response.text().map_err(js)?)
        .await
        .map_err(js)?
        .as_string()
        .unwrap_or_default();
    serde_json::from_str(&text).map_err(|_| format!("HTTP {}: {text}", response.status()))
}

/// GET a file of this site as text.
pub async fn fetch_text(path: &str) -> Result<String, String> {
    crate::fx::net(1);
    let reply = fetch_text_inner(path).await;
    crate::fx::net(-1);
    reply
}

async fn fetch_text_inner(path: &str) -> Result<String, String> {
    let js = |e: JsValue| format!("{e:?}");
    let window = web_sys::window().ok_or("no window")?;
    let response: Response = JsFuture::from(window.fetch_with_str(path))
        .await
        .map_err(js)?
        .dyn_into()
        .map_err(js)?;
    Ok(JsFuture::from(response.text().map_err(js)?)
        .await
        .map_err(js)?
        .as_string()
        .unwrap_or_default())
}

/// POST plain text (the self-test's report).
pub async fn post_text(path: &str, body: &str) {
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_body(&JsValue::from_str(body));
    if let Some(window) = web_sys::window() {
        let _ = JsFuture::from(window.fetch_with_str_and_init(path, &init)).await;
    }
}

thread_local! {
    /// Set when a request could not be made or the server answered with a
    /// JSON-RPC error; read (and cleared) when an action finishes.
    pub static LAST_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// One MCP request over the selected transport. Returns the whole backend
/// reply: `{ ok, result | error, notifications, server_key, total_ms }`.
pub async fn rpc(method: &str, params: Value) -> Result<Value, String> {
    let a = app();
    let transport = a.transport.get_untracked();
    a.busy.set(tf("busy", &[method, transport]));
    let reply = fetch_json(
        "/api/rpc",
        Some(&json!({ "transport": transport, "method": method, "params": params })),
    )
    .await;
    match &reply {
        Ok(r) => a.busy.set(tf(
            "busy.done",
            &[
                method,
                s(&r["transport"]),
                &format!("{:.0}", r["total_ms"].as_f64().unwrap_or(0.0)),
            ],
        )),
        Err(e) => {
            a.busy.set(e.clone());
            LAST_FAILED.with(|f| f.set(true));
        }
    }
    let reply = reply?;
    if reply["ok"] == true {
        Ok(reply)
    } else {
        Err(format!(
            "{} {}",
            reply["error"]["code"]
                .as_i64()
                .map(|c| tf("rpc.error", &[&c.to_string()]))
                .unwrap_or_default(),
            s(&reply["error"]["message"])
        ))
    }
}

/// Call a tool; `Ok` is its structured content, `Err` its error text.
pub async fn tool(name: &str, arguments: Value) -> Result<Value, String> {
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
