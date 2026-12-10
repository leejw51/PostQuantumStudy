//! Browser UI for pq-web, in Rust (WebAssembly). Every click is handled
//! here and every request goes to the backend's `/api`, which is the MCP
//! client. The only JavaScript is the visual layer (`viz.js`: three.js and
//! Motion), which this code drives through `window.pqViz`.
#![forbid(unsafe_code)]

mod i18n;
mod md;

use std::cell::{Cell, RefCell};

use serde_json::{json, Value};
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::{spawn_local, JsFuture};
use web_sys::{
    Document, Element, HtmlInputElement, HtmlSelectElement, HtmlTextAreaElement, RequestInit,
    Response,
};

thread_local! {
    /// Index into `i18n::LANGS`.
    static LANG: Cell<usize> = const { Cell::new(0) };
    /// Reports of the last demo run, for replaying a step in the 3D view.
    static REPORTS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    /// The wallets last listed by the server.
    static WALLETS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    /// The wallet whose Delete button was pressed once and is waiting for the
    /// confirming press: (address, arming number, time armed in ms).
    static ARMED: RefCell<Option<(String, u32, f64)>> = const { RefCell::new(None) };
    /// Counts armings, so an old timeout does not disarm a newer one.
    static ARMINGS: Cell<u32> = const { Cell::new(0) };
}

/// How long a Delete button stays armed, in milliseconds.
const CONFIRM_MS: i32 = 4000;
/// A second press sooner than this after the first is taken for a double
/// click, not for a confirmation.
const DOUBLE_CLICK_MS: f64 = 500.0;

const LANG_KEY: &str = "pq-web.lang";
/// Look-and-feel choices kept in local storage: (name, storage key, values).
/// The first value is the default; the name is also the `data-` attribute
/// on `<html>` that the stylesheet reads.
const PREFS: [(&str, &str, [&str; 2]); 2] = [
    ("theme", "pq-web.theme", ["dark", "light"]),
    ("layout", "pq-web.layout", ["vertical", "horizontal"]),
];

fn pref(name: &str) -> String {
    document()
        .document_element()
        .and_then(|root| root.get_attribute(&format!("data-{name}")))
        .unwrap_or_default()
}

/// Apply a look-and-feel choice; `remember` saves it for the next visit.
fn set_pref(name: &str, value: &str, remember: bool) {
    let Some((_, key, values)) = PREFS.iter().find(|(n, _, _)| *n == name) else {
        return;
    };
    let value = if values.contains(&value) {
        value
    } else {
        values[0]
    };
    if let Some(root) = document().document_element() {
        let _ = root.set_attribute(&format!("data-{name}"), value);
    }
    if remember {
        if let Some(storage) = local_storage() {
            let _ = storage.set_item(key, value);
        }
    }
}

/// Saved choices, or the defaults.
fn load_prefs() {
    for (name, key, values) in PREFS {
        let saved = local_storage()
            .and_then(|st| st.get_item(key).ok()?)
            .unwrap_or_default();
        set_pref(
            name,
            if saved.is_empty() { values[0] } else { &saved },
            false,
        );
    }
}

fn toggle_pref(name: &str) {
    if let Some((_, _, values)) = PREFS.iter().find(|(n, _, _)| *n == name) {
        let next = if pref(name) == values[0] {
            values[1]
        } else {
            values[0]
        };
        set_pref(name, next, true);
    }
}

/// Interface text in the current language.
fn t(key: &str) -> &'static str {
    i18n::text(LANG.get(), key)
}

/// `t` with `{0}`, `{1}`, ... filled in.
fn tf(key: &str, args: &[&str]) -> String {
    fill(t(key), args)
}

/// Fill `{0}`, `{1}`, ... in one pass over the template, so text inside an
/// argument (even `{1}`) is never taken for a placeholder.
fn fill(template: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let hole = after.find('}').and_then(|close| {
            let index: usize = after[..close].parse().ok()?;
            Some((*args.get(index)?, close))
        });
        match hole {
            Some((arg, close)) => {
                out.push_str(arg);
                rest = &after[close + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

// ------------------------------------------------------------ DOM helpers --

fn document() -> Document {
    web_sys::window()
        .and_then(|w| w.document())
        .expect("a browser document")
}

/// The element with this id. If the page has none, a detached element is
/// returned: writing to it does nothing, which is better than stopping the
/// whole page over one missing node.
fn el(id: &str) -> Element {
    let doc = document();
    doc.get_element_by_id(id)
        .or_else(|| doc.create_element("div").ok())
        .or_else(|| doc.document_element())
        .expect("a browser document has a root element")
}

/// Every element matching `selector`.
fn all(selector: &str) -> Vec<Element> {
    let Ok(nodes) = document().query_selector_all(selector) else {
        return Vec::new();
    };
    (0..nodes.length())
        .filter_map(|i| nodes.get(i)?.dyn_into::<Element>().ok())
        .collect()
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

/// Set the 3D scene's caption. `key` names a translated text, which is
/// then redone when the language changes; a demo result (`None`) is left
/// alone by a language change instead of being reset to the idle text.
fn set_caption(text: &str, key: Option<&str>) {
    let caption = el("viz-caption");
    match key {
        Some(key) => {
            let _ = caption.set_attribute("data-i18n", key);
        }
        None => {
            let _ = caption.remove_attribute("data-i18n");
        }
    }
    caption.set_text_content(Some(text));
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

use md::escape as esc;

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
        .map_err(|_| t("unreachable").to_string())?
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
async fn fetch_text(path: &str) -> Result<String, String> {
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

fn transport() -> String {
    val("transport")
}

/// One MCP request over the selected transport. Returns the whole backend
/// reply: `{ ok, result | error, notifications, server_key, total_ms }`.
async fn rpc(method: &str, params: Value) -> Result<Value, String> {
    set_text("busy", &tf("busy", &[method, &transport()]));
    let reply = fetch_json(
        "/api/rpc",
        Some(&json!({ "transport": transport(), "method": method, "params": params })),
    )
    .await;
    match &reply {
        Ok(r) => set_text(
            "busy",
            &tf(
                "busy.done",
                &[
                    method,
                    s(&r["transport"]),
                    &format!("{:.0}", r["total_ms"].as_f64().unwrap_or(0.0)),
                ],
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
                .map(|c| tf("rpc.error", &[&c.to_string()]))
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

// --------------------------------------------------------------- language --

fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// `?name=value` from the page URL.
fn query_param(name: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    search
        .trim_start_matches('?')
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_string())
}

/// URL choice, then the saved preference, then the browser's languages.
fn initial_language() -> usize {
    let saved = local_storage().and_then(|st| st.get_item(LANG_KEY).ok()?);
    let browser: Vec<String> = web_sys::window()
        .map(|w| w.navigator().languages())
        .map(|list| list.iter().filter_map(|v| v.as_string()).collect())
        .unwrap_or_default();
    i18n::detect(&[query_param("lang"), saved], &browser)
}

/// Fill every element that carries a text key.
fn apply_language() {
    let doc = document();
    let each = |selector: &str, f: &dyn Fn(&Element, &str)| {
        if let Ok(nodes) = doc.query_selector_all(selector) {
            for i in 0..nodes.length() {
                if let Some(e) = nodes.get(i).and_then(|n| n.dyn_into::<Element>().ok()) {
                    f(&e, "");
                }
            }
        }
    };
    each("[data-i18n]", &|e, _| {
        let key = e.get_attribute("data-i18n").unwrap_or_default();
        e.set_text_content(Some(t(&key)));
    });
    each("[data-i18n-title]", &|e, _| {
        let key = e.get_attribute("data-i18n-title").unwrap_or_default();
        let _ = e.set_attribute("title", t(&key));
        let _ = e.set_attribute("aria-label", t(&key));
    });
    each("[data-i18n-aria]", &|e, _| {
        let key = e.get_attribute("data-i18n-aria").unwrap_or_default();
        let _ = e.set_attribute("aria-label", t(&key));
    });
    each("[data-i18n-ph]", &|e, _| {
        let key = e.get_attribute("data-i18n-ph").unwrap_or_default();
        let _ = e.set_attribute("placeholder", t(&key));
    });
    if let Some(root) = doc.document_element() {
        let _ = root.set_attribute("lang", i18n::LANGS[LANG.get()].0);
    }
    doc.set_title(t("app.title"));
    set_val("lang", i18n::LANGS[LANG.get()].0);
    update_protection();
}

/// Switch language; `remember` saves the choice for the next visit.
fn set_language(index: usize, remember: bool) {
    LANG.set(index.min(i18n::LANGS.len() - 1));
    if remember {
        if let Some(storage) = local_storage() {
            let _ = storage.set_item(LANG_KEY, i18n::LANGS[LANG.get()].0);
        }
    }
    apply_language();
}

// ------------------------------------------------------------ visual layer --

/// `window.pqViz`, once `viz.js` has loaded. Absent when the module failed
/// to load: every caller treats that as "no animation".
fn viz() -> Option<JsValue> {
    let window = web_sys::window()?;
    let viz = js_sys::Reflect::get(&window, &"pqViz".into()).ok()?;
    viz.is_object().then_some(viz)
}

fn viz_call(name: &str, args: &[JsValue]) -> Option<JsValue> {
    let viz = viz()?;
    let f: js_sys::Function = js_sys::Reflect::get(&viz, &name.into())
        .ok()?
        .dyn_into()
        .ok()?;
    let args: js_sys::Array = args.iter().collect();
    f.apply(&viz, &args).ok()
}

/// "webgl", "static" (no WebGL) or "none" (module not loaded).
fn viz_mode() -> String {
    viz()
        .and_then(|v| js_sys::Reflect::get(&v, &"state".into()).ok())
        .and_then(|st| js_sys::Reflect::get(&st, &"mode".into()).ok())
        .and_then(|m| m.as_string())
        .unwrap_or_else(|| "none".into())
}

/// Steps the 3D scene has really drawn so far (none without WebGL).
fn viz_steps_played() -> f64 {
    viz()
        .and_then(|v| js_sys::Reflect::get(&v, &"state".into()).ok())
        .and_then(|st| js_sys::Reflect::get(&st, &"played".into()).ok())
        .and_then(|n| n.as_f64())
        .unwrap_or(0.0)
}

/// Start the 3D scene the first time its page is shown.
fn viz_init() {
    let mode = viz_call("init", &[el("viz").into()])
        .and_then(|m| m.as_string())
        .unwrap_or_else(|| "none".into());
    if mode != "webgl" {
        let _ = el("stage").class_list().add_1("static");
        if REPORTS.with_borrow(Vec::is_empty) {
            set_caption(t("c.viz.static"), Some("c.viz.static"));
        }
    }
}

/// Animate newly shown elements in.
fn animate_in(selector: &str) {
    if let Ok(nodes) = document().query_selector_all(selector) {
        viz_call("enter", &[nodes.into()]);
    }
}

fn sleep(ms: i32) -> JsFuture {
    JsFuture::from(js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    }))
}

fn verdict(report: &Value) -> (&'static str, &'static str) {
    match (report["executed"] == true, report["defended"] == true) {
        (false, _) => ("warn", t("c.explained")),
        (true, true) => ("ok", t("c.defended")),
        (true, false) => ("bad", t("c.notdefended")),
    }
}

fn demo_title(report: &Value) -> String {
    let translated = t(&format!("d.{}", s(&report["id"])));
    if translated.is_empty() {
        s(&report["title"]).to_string()
    } else {
        translated.to_string()
    }
}

/// Play reports `from..` in the 3D view (or only step `only` of one),
/// highlighting the step being shown. Runs in the background.
fn play_reports(from: usize, only_step: Option<usize>) {
    spawn_local(async move {
        let reports = REPORTS.with_borrow(Clone::clone);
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
            let payload = json!({ "executed": report["executed"], "steps": steps }).to_string();
            let Ok(payload) = js_sys::JSON::parse(&payload) else {
                return;
            };
            let title = demo_title(report);
            let (_, verdict_text) = verdict(report);
            let on_step = Closure::<dyn FnMut(i32)>::new(move |i: i32| {
                let mark = |on: Option<usize>| {
                    if let Ok(nodes) = document().query_selector_all("ul.steps li.playing") {
                        for n in 0..nodes.length() {
                            if let Some(e) = nodes.get(n).and_then(|n| n.dyn_into::<Element>().ok())
                            {
                                let _ = e.class_list().remove_1("playing");
                            }
                        }
                    }
                    if let Some(step) = on {
                        if let Some(e) =
                            document().get_element_by_id(&format!("step-{index}-{step}"))
                        {
                            let _ = e.class_list().add_1("playing");
                        }
                    }
                };
                if i < 0 {
                    mark(None);
                    set_caption(&format!("{title} · {verdict_text}"), None);
                } else {
                    let step = i as usize + offset;
                    mark(Some(step));
                    let st = all_steps.get(step).unwrap_or(&Value::Null);
                    set_caption(
                        &format!("{title} · {} → {}", s(&st["attempt"]), s(&st["observed"])),
                        None,
                    );
                }
            });
            // `play` resolves to whether this run was still the current one
            // when it ended. Without the visual layer there is nothing to wait
            // for and nothing that could have been superseded.
            let promise = viz_call("play", &[payload, on_step.as_ref().clone()]);
            let still_current = match promise.map(|p| p.dyn_into::<js_sys::Promise>()) {
                Some(Ok(promise)) => JsFuture::from(promise).await.ok().and_then(|v| v.as_bool()),
                _ => None,
            };
            drop(on_step);
            // A newer run took over: stop feeding the old one.
            if still_current == Some(false) {
                return;
            }
        }
    });
}

// ------------------------------------------------------------------ pages --

fn show_page(name: &str) {
    for page in all(".page") {
        let _ = page
            .class_list()
            .toggle_with_force("active", page.id() == format!("page-{name}"));
    }
    for b in all("nav button") {
        let on = b.get_attribute("data-arg").as_deref() == Some(name);
        let _ = b.class_list().toggle_with_force("active", on);
        // Tell assistive technology which menu item is the current page.
        if on {
            let _ = b.set_attribute("aria-current", "page");
        } else {
            let _ = b.remove_attribute("aria-current");
        }
    }
    if name == "crack" {
        viz_init();
    }
    load_frame(name);
    animate_in(&format!("#page-{name} > *"));
}

/// The documents shown in frames: (page, frame element, file).
const FRAMES: [(&str, &str, &str); 3] = [
    ("overview", "why-frame-home", "post-quantum.html"),
    ("arch", "arch-frame", "architecture.html"),
    ("why", "why-frame", "post-quantum.html"),
];

/// Point a page's frame at its document, in the current language and theme.
fn load_frame(page: &str) {
    let Some((_, frame, file)) = FRAMES.iter().find(|(p, _, _)| *p == page) else {
        return;
    };
    let src = format!(
        "{file}?embed=1&theme={}#{}",
        pref("theme"),
        i18n::LANGS[LANG.get()].0
    );
    let frame = el(frame);
    if frame.get_attribute("src").as_deref() != Some(&src) {
        let _ = frame.set_attribute("src", &src);
    }
}

/// Reload whichever document frame is on screen (language or theme changed).
fn reload_visible_frame() {
    for (page, _, _) in FRAMES {
        if el(&format!("page-{page}")).class_list().contains("active") {
            load_frame(page);
        }
    }
}

/// Put `text` on the clipboard; false when the browser would not.
async fn copy_text(text: &str) -> bool {
    match viz_call("copy", &[JsValue::from_str(text)]) {
        Some(value) => match value.dyn_into::<js_sys::Promise>() {
            Ok(promise) => {
                JsFuture::from(promise).await.ok().and_then(|v| v.as_bool()) == Some(true)
            }
            Err(_) => false,
        },
        None => false,
    }
}

/// Copy `text`; the button found by `selector` says so for a moment.
async fn copy_with_feedback(text: &str, selector: &str) {
    let copied = copy_text(text).await;
    if let Ok(Some(button)) = document().query_selector(selector) {
        button.set_text_content(Some(t(if copied { "copied" } else { "copy.fail" })));
        let _ = button.class_list().toggle_with_force("done", copied);
        let _ = sleep(1600).await;
        button.set_text_content(Some(t("copy")));
        let _ = button.class_list().remove_1("done");
    }
}

/// Copy the text of element `id`; the button that asked says so for a moment.
async fn copy(id: &str) {
    let text = el(id).text_content().unwrap_or_default();
    copy_with_feedback(&text, &format!("[data-action=copy][data-arg='{id}']")).await;
}

fn update_protection() {
    let badge = el("protection");
    let (class, key) = match transport().as_str() {
        "pq" => ("badge ok", "badge.pq"),
        "http" => ("badge warn", "badge.http"),
        _ => ("badge warn", "badge.stdio"),
    };
    badge.set_class_name(class);
    badge.set_text_content(Some(t(key)));
}

async fn load_status() {
    match fetch_json("/api/status", None).await {
        Ok(st) => {
            let tr = &st["transports"];
            let row = |name: &str| {
                format!(
                    "<tr><td><b>{name}</b></td><td class=mono>{}</td><td>{}</td></tr>",
                    esc(s(&tr[name]["target"])),
                    if tr[name]["post_quantum"] == true {
                        format!(
                            "<span class='badge ok'>{}</span><br><small class='dim mono'>{}</small>",
                            esc(t("badge.pq")),
                            esc(&tf("serverkey", &[s(&tr[name]["server_fingerprint"])]))
                        )
                    } else {
                        format!("<span class='badge warn'>{}</span>", esc(t("badge.plain")))
                    }
                )
            };
            set_html(
                "status",
                &format!(
                    "<div class=table-scroll><table><tr><th>{}</th><th>{}</th><th>{}</th></tr>{}{}{}</table></div>\
                     <p class=dim>{}</p>",
                    esc(t("th.transport")),
                    esc(t("th.target")),
                    esc(t("th.transit")),
                    row("pq"),
                    row("http"),
                    row("stdio"),
                    esc(&tf("datadir", &[s(&st["data_dir"])]))
                ),
            );
            set_text("data-dir", &tf("w.in", &[s(&st["data_dir"])]));
            // The connect command uses the host this page was opened with,
            // so it is right from another machine too.
            let port = s(&tr["http"]["target"])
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
            set_text(
                "connect-cmd",
                &format!("claude mcp add --transport http {name} http://{host}:{port}/mcp"),
            );
            set_text("connect-remove", &format!("claude mcp remove {name}"));
            // Opened from another machine: the MCP port must be reachable too.
            let local = matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "[::1]");
            let note = el("connect-remote");
            if local {
                let _ = note.set_attribute("hidden", "");
                note.set_text_content(None);
            } else {
                let _ = note.remove_attribute("hidden");
                note.set_text_content(Some(&tf("k.remote", &[&port])));
            }
        }
        Err(e) => set_text("status", &e),
    }
}

/// `2026-12-10 14:03` in the browser's time zone for an ISO timestamp; the
/// input itself when it is not a date.
fn local_time(iso: &str) -> String {
    let date = js_sys::Date::new(&JsValue::from_str(iso));
    if date.get_time().is_nan() {
        return iso.to_string();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        date.get_full_year(),
        date.get_month() + 1,
        date.get_date(),
        date.get_hours(),
        date.get_minutes()
    )
}

/// An address as two pieces, so the stylesheet can shorten the first and
/// always keep the last six characters: `0x12ab…` + `c0ffee`.
fn address_html(address: &str) -> String {
    let cut = address.char_indices().rev().nth(5).map_or(0, |(at, _)| at);
    format!(
        "<span class=mid><span class=h>{}</span><span class=t>{}</span></span>",
        esc(&address[..cut]),
        esc(&address[cut..])
    )
}

/// The label of a listed wallet, or the address when it has none.
fn wallet_name(address: &str) -> String {
    WALLETS.with_borrow(|all| {
        all.iter()
            .find(|w| s(&w["address"]) == address)
            .map(|w| s(&w["label"]).to_string())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| address.to_string())
    })
}

/// Reload the wallet table and the wallet selector.
async fn refresh_wallets(select: Option<&str>) -> Result<usize, String> {
    let listed = tool("wallet_list", json!({})).await?;
    let wallets = listed["wallets"].as_array().cloned().unwrap_or_default();
    let previous = select.map(str::to_string).unwrap_or_else(|| val("wallet"));
    // The table is drawn again, so no Delete button stays armed.
    ARMED.set(None);
    let mut rows = format!(
        "<div class='table-scroll wallets'><table><tr class=head><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr>",
        esc(t("w.th.label")),
        esc(t("w.th.index")),
        esc(t("w.th.address")),
        esc(t("w.th.created")),
        esc(t("w.th.actions"))
    );
    let mut options = String::new();
    for w in &wallets {
        let (label, address) = (esc(s(&w["label"])), esc(s(&w["address"])));
        let index = w["index"].as_u64().unwrap_or(0);
        let created = s(&w["created_at"]);
        rows += &format!(
            "<tr><td class=w-label title='{label}'>{label}</td>\
             <td class=w-idx><span class=idx>{index}</span></td>\
             <td class='w-addr mono' title='{address}'>{}</td>\
             <td class=w-date title='{}'>{}</td><td class=w-actions>\
             <button class='btn small' data-action='wallet-select' data-arg='{address}'>{}</button>\
             <button class='btn small' data-action='wallet-derive' data-arg='{address}'>{}</button>\
             <button class='btn small' data-action='wallet-export' data-arg='{address}'>{}</button>\
             <button class='btn small danger' data-action='wallet-delete' data-arg='{address}'>{}</button></td></tr>",
            address_html(s(&w["address"])),
            esc(created),
            esc(&local_time(created)),
            esc(t("w.use")),
            esc(t("w.derive")),
            esc(t("w.export")),
            esc(t("w.delete"))
        );
        options += &format!("<option value='{address}'>{label} · #{index} · {address}</option>");
    }
    rows += "</table></div>";
    if wallets.is_empty() {
        rows = format!("<p class=dim>{}</p>", esc(t("w.empty")));
        options = format!("<option value=''>{}</option>", esc(t("none")));
    }
    set_html("wallet-list", &rows);
    set_html("wallet", &options);
    if wallets.iter().any(|w| s(&w["address"]) == previous) {
        set_val("wallet", &previous);
    }
    let count = wallets.len();
    WALLETS.set(wallets);
    Ok(count)
}

/// Scroll just far enough to show `e` (not at all when it is on screen).
fn reveal(e: &Element) {
    let options = js_sys::Object::new();
    let _ = js_sys::Reflect::set(&options, &"block".into(), &"nearest".into());
    let scrolled = js_sys::Reflect::get(e, &"scrollIntoView".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
        .and_then(|f| f.call1(e, &options).ok());
    if scrolled.is_none() {
        e.scroll_into_view();
    }
}

/// Hide or show the words of the exported mnemonic. The value of the field
/// is the same either way; only what is drawn changes.
fn mask_mnemonic(masked: bool) {
    mask_field("mnemonic", "masked", "mnemonic-toggle", masked);
}

/// The same for the mnemonic being typed or pasted in for import: shown as
/// dots, like a password, until Show is pressed.
fn mask_import(masked: bool) {
    mask_field("import-mnemonic", "masked-input", "import-toggle", masked);
}

fn mask_field(field: &str, class: &str, toggle: &str, masked: bool) {
    let _ = el(field).class_list().toggle_with_force(class, masked);
    let key = if masked { "w.show" } else { "w.hide" };
    let toggle = el(toggle);
    let _ = toggle.set_attribute("data-i18n", key);
    let _ = toggle.set_attribute("aria-pressed", if masked { "false" } else { "true" });
    toggle.set_text_content(Some(t(key)));
}

/// Put an exported mnemonic on the page, hidden until Show is pressed.
fn show_mnemonic(words: &str) {
    set_val("mnemonic", words);
    mask_mnemonic(true);
    let holder = el("mnemonic-box");
    let _ = holder.remove_attribute("hidden");
    reveal(&holder);
}

/// Take the exported mnemonic off the page.
fn clear_mnemonic() {
    set_val("mnemonic", "");
    mask_mnemonic(true);
    let _ = el("mnemonic-box").set_attribute("hidden", "");
}

/// Mark the Delete button of `address` as waiting for its confirming press
/// (`None`: no button is waiting).
fn show_armed(address: Option<&str>) {
    for button in all("[data-action=wallet-delete]") {
        let on = address.is_some() && button.get_attribute("data-arg").as_deref() == address;
        let _ = button.class_list().toggle_with_force("armed", on);
        button.set_text_content(Some(t(if on { "w.delete.confirm" } else { "w.delete" })));
    }
}

/// First press of Delete: nothing is deleted. The button asks for a second
/// press and goes back to normal after `CONFIRM_MS`.
fn arm_delete(address: &str) {
    let arming = ARMINGS.get().wrapping_add(1);
    ARMINGS.set(arming);
    ARMED.set(Some((address.to_string(), arming, js_sys::Date::now())));
    show_armed(Some(address));
    let message = el("wallet-msg");
    message.set_class_name("res warn");
    message.set_text_content(Some(&tf("w.delete.arm", &[&wallet_name(address)])));
    spawn_local(async move {
        let _ = sleep(CONFIRM_MS).await;
        let still_mine = ARMED.with_borrow(|a| a.as_ref().is_some_and(|(_, n, _)| *n == arming));
        if still_mine {
            ARMED.set(None);
            show_armed(None);
            let message = el("wallet-msg");
            if message.class_name() == "res warn" {
                message.set_class_name("res");
                message.set_text_content(None);
            }
        }
    });
}

/// Is this press the confirming one? It must come while the button is armed,
/// and not so fast that it is the second half of a double click.
fn delete_confirmed(address: &str) -> bool {
    ARMED.with_borrow(|a| {
        a.as_ref().is_some_and(|(armed, _, at)| {
            armed == address && js_sys::Date::now() - at >= DOUBLE_CLICK_MS
        })
    })
}

async fn delete_wallet(address: &str) {
    ARMED.set(None);
    let outcome = tool("wallet_delete", json!({ "wallet": address })).await;
    let _ = refresh_wallets(None).await;
    clear_mnemonic();
    match outcome {
        Ok(v) => result("wallet-msg", true, &tf("w.deleted", &[s(&v["address"])])),
        Err(e) => result("wallet-msg", false, &e),
    }
}

fn need_wallet() -> Result<String, String> {
    let w = val("wallet");
    if w.is_empty() {
        Err(t("w.need").into())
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
    Ok(tf(
        "w.created",
        &[
            s(&w["label"]),
            &address,
            &(s(&w["public_key"]).len() / 2).to_string(),
        ],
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
    // A new signature: the last verification result no longer applies.
    let verified = el("verify-msg");
    verified.set_class_name("res");
    verified.set_text_content(None);
    let _ = verified.remove_attribute("data-state");
    set_text(
        "sign-time",
        &tf(
            "s.time",
            &[&format!("{:.1}", signed["sign_ms"].as_f64().unwrap_or(0.0))],
        ),
    );
    Ok(tf(
        "s.signed",
        &[
            &signed["signature_bytes"].to_string(),
            s(&signed["address"]),
        ],
    ))
}

/// What `verify_message` said: `valid` is the overall answer, `state` names
/// the reason (`valid`, `signature-invalid` or `address-mismatch`).
struct Verified {
    valid: bool,
    state: &'static str,
    text: String,
}

/// Show a verification outcome in `#verify-msg`. Its `data-state` tells
/// "the signature is invalid" apart from "the check could not be made".
fn show_verified(outcome: Result<Verified, String>) {
    let (state, ok, text) = match outcome {
        Ok(v) => (v.state, v.valid, v.text),
        Err(e) => ("error", false, e),
    };
    result("verify-msg", ok, &text);
    let _ = el("verify-msg").set_attribute("data-state", state);
}

async fn verify() -> Result<Verified, String> {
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
    let text = tf(
        "s.result",
        &[
            t(if sig { "s.valid" } else { "s.invalid" }),
            t(if addr { "s.match" } else { "s.nomatch" }),
            v["derived_address"].as_str().unwrap_or(t("s.na")),
        ],
    );
    Ok(Verified {
        valid: v["valid"] == true,
        state: match (sig, addr) {
            (false, _) => "signature-invalid",
            (true, false) => "address-mismatch",
            (true, true) => "valid",
        },
        text,
    })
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
    Ok(tf(
        "e.sealed",
        &[
            &sealed["envelope_bytes"].to_string(),
            &sealed["overhead_bytes"].to_string(),
        ],
    ))
}

/// Another wallet of the selected wallet's mnemonic, by index; created on
/// the server if it does not exist yet. Returns (address, label).
async fn sibling_wallet(index: u64) -> Result<(String, String), String> {
    let selected = need_wallet()?;
    let find = |selected: &str| {
        WALLETS.with_borrow(|all| {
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

/// Make the second wallet (index 1) the recipient of the envelope test.
async fn use_second_wallet() -> Result<String, String> {
    let (address, label) = sibling_wallet(1).await?;
    set_val("e-recipient", &address);
    Ok(tf("e.second.done", &[&format!("{label} · {address}"), "1"]))
}

async fn open() -> Result<String, String> {
    // Open with the recipient's key when the recipient is one of our wallets
    // (by address or label); otherwise with the selected wallet.
    let recipient = val("e-recipient");
    let recipient = recipient.trim();
    let ours = WALLETS.with_borrow(|all| {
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
        json!({ "wallet": wallet, "context": val("e-context"), "envelope": val("e-envelope") }),
    )
    .await?;
    Ok(tf("e.opened", &[s(&opened["plaintext"])]))
}

/// The status of a step as a glyph, with the same in words for screen
/// readers, so it is not carried by the colour of the bar alone.
fn step_mark(class: &str) -> String {
    let (glyph, words) = match class {
        "ok" => ("✓", t("t.pass")),
        "bad" => ("✗", t("t.fail")),
        _ => ("i", t("c.step.info")),
    };
    format!(
        "<span class=g aria-hidden=true>{glyph}</span><span class=vh>{}: </span>",
        esc(words)
    )
}

fn render_reports(reports: &[Value]) -> String {
    let mut html = String::new();
    for (index, r) in reports.iter().enumerate() {
        let executed = r["executed"] == true;
        let (class, verdict_text) = verdict(r);
        let assumptions: Vec<&str> = r["assumptions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        html += &format!(
            "<div class=report data-verdict={class}><h3>{} <span class='badge {class}'>{}</span> \
             <small class=dim>{} · {} · {} ms</small></h3><p><b>{}</b> {}</p><ul class=steps>",
            esc(&demo_title(r)),
            esc(verdict_text),
            esc(&assumptions.join(", ")),
            esc(s(&r["target"])),
            r["elapsed_ms"].as_u64().unwrap_or(0),
            esc(t("c.attack")),
            esc(s(&r["attack"]))
        );
        for (step_index, step) in r["steps"].as_array().into_iter().flatten().enumerate() {
            let class = match (executed, step["ok"] == true) {
                (false, _) => "info",
                (true, true) => "ok",
                (true, false) => "bad",
            };
            html += &format!(
                "<li class={class} id='step-{index}-{step_index}'><button class=step data-action='viz-step' data-arg='{index}:{step_index}'>\
                 {}<span class=sb><b>{}</b><span class=saw>→ {}</span></span></button></li>",
                step_mark(class),
                esc(s(&step["attempt"])),
                esc(s(&step["observed"]))
            );
        }
        html += &format!(
            "</ul><p class=lesson><b>{}</b> {}</p></div>",
            esc(t("c.why")),
            esc(s(&r["lesson"]))
        );
    }
    html
}

/// Returns (all executed attacks refused, summary).
async fn crack(demo: &str) -> Result<(bool, String), String> {
    let live = val("crack-mode") == "live";
    set_text("crack-summary", t("c.running"));
    let out = if live {
        let out = fetch_json("/api/crack", Some(&json!({ "demo": demo }))).await?;
        if out["ok"] != true {
            return Err(s(&out["error"]).to_string());
        }
        out
    } else {
        tool("crack_run", json!({ "demo": demo })).await?
    };
    let reports = out["reports"].as_array().cloned().unwrap_or_default();
    set_html("crack-reports", &render_reports(&reports));
    let executed = reports.iter().filter(|r| r["executed"] == true).count();
    let defended = reports
        .iter()
        .filter(|r| r["executed"] == true && r["defended"] == true)
        .count();
    REPORTS.set(reports);
    animate_in("#crack-reports > .report");
    play_reports(0, None);
    Ok((
        executed == defended,
        tf("c.summary", &[&defended.to_string(), &executed.to_string()]),
    ))
}

/// The four ASA-2026-001 findings, tried against the running server.
/// Returns (none reproduce, summary).
async fn advisory() -> Result<(bool, String), String> {
    set_text("crack-summary", t("c.running"));
    let out = fetch_json("/api/advisory", Some(&json!({}))).await?;
    if out["ok"] != true {
        return Err(s(&out["error"]).to_string());
    }
    let reports = out["reports"].as_array().cloned().unwrap_or_default();
    set_html("crack-reports", &render_reports(&reports));
    let total = reports.len();
    let defended = reports.iter().filter(|r| r["defended"] == true).count();
    REPORTS.set(reports);
    animate_in("#crack-reports > .report");
    play_reports(0, None);
    Ok((
        total > 0 && defended == total,
        tf(
            "c.asa.summary",
            &[&defended.to_string(), &total.to_string()],
        ),
    ))
}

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
    set_html("doc-body", &md::render(markdown));
    set_text("doc-hint", t("doc.english"));
    // Jump to the asked section; without one, stay at the top of the page.
    if let Some(target) = document().get_element_by_id(&format!("sec-{section}")) {
        target.scroll_into_view();
    }
    animate_in("#doc-body");
    Ok(())
}

async fn usecase() -> Result<(), String> {
    let list = el("usecase-steps");
    list.set_inner_html("");
    let add = |ok: bool, text: String| {
        let class = if ok { "ok" } else { "bad" };
        let _ = list.insert_adjacent_html(
            "beforeend",
            &format!(
                "<li class={class}>{}<span class=sb>{}</span></li>",
                step_mark(class),
                esc(&text)
            ),
        );
    };
    let statement = val("uc-statement");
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
        ) + if pq { "" } else { t("u.s1.warn") },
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
    add(true, t("u.s6").into());
    animate_in("#usecase-steps > li");
    Ok(())
}

async fn list(method: &str) -> Result<(), String> {
    let reply = rpc(method, json!({})).await?;
    let result = &reply["result"];
    let key = ["tools", "resources", "resourceTemplates", "prompts"]
        .into_iter()
        .find(|k| result.get(k).is_some())
        .unwrap_or("tools");
    let mut html = String::from("<div class=table-scroll><table>");
    for item in result[key].as_array().into_iter().flatten() {
        let name = item["name"].as_str().unwrap_or_default();
        let id = item["uri"]
            .as_str()
            .or(item["uriTemplate"].as_str())
            .unwrap_or(name);
        let button = |action: &str, arg: &str, label: &str| {
            format!(
                "<button class='btn small' data-action='{action}' data-arg='{}'>{}</button>",
                esc(arg),
                esc(label)
            )
        };
        let action = match key {
            "tools" => button("pick-tool", name, t("i.fill")),
            "resources" => button("pick-resource", id, t("i.read")),
            "prompts" => button("pick-prompt", name, t("i.fill")),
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
    html += "</table></div>";
    if let Some(next) = result["nextCursor"].as_str() {
        html += &format!("<p class=dim>nextCursor: {}</p>", esc(next));
    }
    set_html("listing", &html);
    Ok(())
}

async fn raw() -> Result<(), String> {
    let params: Value =
        serde_json::from_str(&val("raw-params")).map_err(|e| tf("i.badjson", &[&e.to_string()]))?;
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
            t("i.nonotes").to_string()
        } else {
            notes.join("\n")
        },
    );
    Ok(())
}

/// Returns (passed, total).
async fn selftest() -> Result<(usize, usize), String> {
    set_text("selftest-summary", t("c.running"));
    let out = fetch_json("/api/selftest", Some(&json!({ "transport": transport() }))).await?;
    let checks = out["checks"]
        .as_array()
        .cloned()
        .ok_or_else(|| s(&out["error"]).to_string())?;
    let mut html = String::from("<div class=table-scroll><table>");
    for c in &checks {
        let ok = c["pass"] == true;
        html += &format!(
            "<tr><td class={}><b>{}</b></td><td>{}<br><small class=dim>{}</small></td></tr>",
            if ok { "ok" } else { "bad" },
            esc(t(if ok { "t.pass" } else { "t.fail" })),
            esc(s(&c["name"])),
            esc(s(&c["detail"]))
        );
    }
    set_html("selftest-list", &(html + "</table></div>"));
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
            if arg == "wallets" || arg == "envelope" {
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
            result("wallet-msg", true, &tf("w.using", &[&arg]));
        }
        "wallet-export" => {
            match tool(
                "wallet_export_mnemonic",
                json!({ "wallet": arg, "confirm": true }),
            )
            .await
            {
                Ok(v) => {
                    result("wallet-msg", true, &tf("w.exported", &[&wallet_name(&arg)]));
                    show_mnemonic(s(&v["mnemonic"]));
                }
                Err(e) => result("wallet-msg", false, &e),
            }
        }
        "mnemonic-toggle" => mask_mnemonic(!el("mnemonic").class_list().contains("masked")),
        "mnemonic-random" => match fetch_json("/api/mnemonic", Some(&json!({}))).await {
            Ok(v) if v["ok"] == true => {
                set_val("import-mnemonic", s(&v["mnemonic"]));
                mask_import(true);
                result("import-msg", true, t("w.random.done"));
            }
            Ok(v) => result("import-msg", false, s(&v["error"])),
            Err(e) => result("import-msg", false, &e),
        },
        "import-toggle" => {
            mask_import(!el("import-mnemonic").class_list().contains("masked-input"))
        }
        "mnemonic-copy" => {
            copy_with_feedback(&val("mnemonic"), "[data-action=mnemonic-copy]").await;
        }
        "mnemonic-clear" => {
            clear_mnemonic();
            result("wallet-msg", true, t("w.cleared"));
        }
        // The Delete button: the first press only arms it, the second deletes.
        "wallet-delete" => {
            if delete_confirmed(&arg) {
                delete_wallet(&arg).await;
            } else {
                arm_delete(&arg);
            }
        }
        // Deletes at once. No button carries this action: it exists for the
        // page's self-check, which cleans up the wallets it made.
        "wallet-delete-now" => delete_wallet(&arg).await,
        "wallet-import" => {
            let label = val("import-label");
            let mut args = json!({ "mnemonic": val("import-mnemonic") });
            if !label.trim().is_empty() {
                args["label"] = json!(label);
            }
            match tool("wallet_import", args).await {
                Ok(v) => {
                    set_val("import-mnemonic", "");
                    mask_import(true);
                    let _ = refresh_wallets(Some(s(&v["address"]))).await;
                    result("import-msg", true, &tf("w.imported", &[s(&v["address"])]));
                }
                Err(e) => result("import-msg", false, &e),
            }
        }
        "sign" => report!("sign-msg", sign()),
        "verify" => show_verified(verify().await),
        "tamper-message" => {
            set_val("v-message", &format!("{}!", val("v-message")));
            show_verified(verify().await);
        }
        "tamper-signature" => {
            flip_hex_digit("v-signature", 200);
            show_verified(verify().await);
        }
        "seal" => report!("envelope-msg", seal()),
        "seal-second" => report!("envelope-msg", use_second_wallet()),
        "copy" => copy(&arg).await,
        "theme" | "layout" => {
            toggle_pref(&action);
            if action == "theme" {
                reload_visible_frame();
            }
        }
        "wallet-derive" => match tool("wallet_create", json!({ "from": arg })).await {
            Ok(w) => {
                let address = s(&w["address"]).to_string();
                let _ = refresh_wallets(Some(&address)).await;
                result(
                    "wallet-msg",
                    true,
                    &tf(
                        "w.derived",
                        &[s(&w["label"]), &address, &w["index"].to_string()],
                    ),
                );
            }
            Err(e) => result("wallet-msg", false, &e),
        },
        "open" => report!("envelope-msg", open()),
        "crack" | "advisory" => {
            // The demo buttons sit below the results: bring the picture, and
            // the results under it, back into view.
            reveal(&el("stage"));
            let outcome = if action == "crack" {
                crack(&arg).await
            } else {
                advisory().await
            };
            match outcome {
                Ok((ok, summary)) => result("crack-summary", ok, &summary),
                Err(e) => result("crack-summary", false, &e),
            }
        }
        "viz-step" => {
            if let Some((report, step)) = arg.split_once(':') {
                if let (Ok(report), Ok(step)) = (report.parse(), step.parse()) {
                    reveal(&el("stage"));
                    play_reports(report, Some(step));
                }
            }
        }
        "doc" => {
            if let Err(e) = show_doc(&arg).await {
                set_text("doc-body", &e);
            }
        }
        "usecase" => {
            if let Err(e) = usecase().await {
                let _ = el("usecase-steps").insert_adjacent_html(
                    "beforeend",
                    &format!(
                        "<li class=bad>{}<span class=sb>{}</span></li>",
                        step_mark("bad"),
                        esc(&e)
                    ),
                );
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
                &tf(
                    "t.summary",
                    &[&passed.to_string(), &total.to_string(), &transport()],
                ),
            ),
            Err(e) => result("selftest-summary", false, &e),
        },
        _ => {}
    }
}

/// `?autotest=1`: drive the UI through its own handlers and write the
/// outcome into `#autotest`, so a headless browser can check the page.
/// Checks read classes and values, not translated text, except where the
/// text itself is under test.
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
    let passed = |id: &str| el(id).class_name().contains("ok");
    let count = |selector: &str| {
        document()
            .query_selector_all(selector)
            .map_or(0, |n| n.length())
    };

    // Language: what was detected, then each language applied and saved.
    // The page must be in one of the three languages, the selector must
    // agree with <html lang>, and a valid ?lang= must have been obeyed.
    let detected = document()
        .document_element()
        .and_then(|e| e.get_attribute("lang"))
        .unwrap_or_default();
    let known = |code: &str| i18n::LANGS.iter().any(|(id, _)| *id == code);
    let asked = query_param("lang").filter(|code| known(code));
    check(
        "language at start",
        known(&detected)
            && val("lang") == detected
            && asked.as_deref().is_none_or(|code| code == detected),
        format!(
            "<html lang={detected:?}>, selector {:?} (?lang={:?}, browser={:?})",
            val("lang"),
            query_param("lang"),
            web_sys::window().and_then(|w| w.navigator().language())
        ),
    );
    for (index, (code, _)) in i18n::LANGS.iter().enumerate() {
        set_language(index, true);
        let nav = document()
            .query_selector("nav button[data-arg=wallets]")
            .ok()
            .flatten()
            .and_then(|e| e.text_content())
            .unwrap_or_default();
        let html_lang = document()
            .document_element()
            .and_then(|e| e.get_attribute("lang"))
            .unwrap_or_default();
        let saved = local_storage()
            .and_then(|st| st.get_item(LANG_KEY).ok()?)
            .unwrap_or_default();
        check(
            &format!("language {code}"),
            nav == i18n::text(index, "nav.wallets")
                && html_lang == *code
                && saved == *code
                && val("lang") == *code
                && text("protection") == i18n::text(index, "badge.pq"),
            format!("nav shows {nav:?}, <html lang={html_lang}>, saved {saved:?}"),
        );
    }
    let untranslated = count("[data-i18n]:empty");
    check(
        "every labelled element has text",
        untranslated == 0,
        format!("{untranslated} empty"),
    );
    // The flows below run in Korean for one transport and English for the rest.
    for transport_name in ["pq", "http", "stdio"] {
        set_language(usize::from(transport_name == "http"), false);
        let t = transport_name;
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
            passed("wallet-msg"),
            text("wallet-msg"),
        );
        if !passed("wallet-msg") {
            // No wallet of our own: everything below would act on, and in
            // the end delete, whichever wallet happens to be selected.
            continue;
        }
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
            passed("verify-msg"),
            text("verify-msg"),
        );
        // "Rejected" must mean the server said the signature is invalid, not
        // that the call failed or that an old result was still on screen.
        let state = || {
            el("verify-msg")
                .get_attribute("data-state")
                .unwrap_or_default()
        };
        let says_invalid =
            || state() == "signature-invalid" && text("verify-msg").contains(crate::t("s.invalid"));
        handle("tamper-message".into(), String::new()).await;
        check(
            &format!("{t}: tampered message rejected"),
            !passed("verify-msg") && says_invalid(),
            format!("state {:?}: {}", state(), text("verify-msg")),
        );
        handle("sign".into(), String::new()).await;
        check(
            &format!("{t}: signing again clears the last verification"),
            el("verify-msg").class_name() == "res"
                && state().is_empty()
                && text("verify-msg").is_empty(),
            format!(
                "class {:?}, state {:?}",
                el("verify-msg").class_name(),
                state()
            ),
        );
        handle("tamper-signature".into(), String::new()).await;
        check(
            &format!("{t}: tampered signature rejected"),
            !passed("verify-msg") && says_invalid(),
            format!("state {:?}: {}", state(), text("verify-msg")),
        );

        set_val("e-recipient", "");
        handle("seal".into(), String::new()).await;
        handle("open".into(), String::new()).await;
        check(
            &format!("{t}: envelope"),
            text("envelope-msg").contains("my secret room key"),
            text("envelope-msg"),
        );

        // One mnemonic, many wallets: the envelope test uses the second
        // wallet (index 1) and opens with that wallet's key.
        handle("seal-second".into(), String::new()).await;
        let second = val("e-recipient");
        let is_index_1 = WALLETS.with_borrow(|all| {
            all.iter()
                .any(|w| s(&w["address"]) == second && w["index"].as_u64() == Some(1))
        });
        handle("seal".into(), String::new()).await;
        handle("open".into(), String::new()).await;
        check(
            &format!("{t}: envelope to the second wallet (index 1)"),
            is_index_1
                && second != address
                && passed("envelope-msg")
                && text("envelope-msg").contains("my secret room key"),
            format!("recipient {second}; {}", text("envelope-msg")),
        );
        // The first wallet's key must not open it.
        set_val("e-recipient", "");
        handle("open".into(), String::new()).await;
        // It must be refused because the key is wrong (the server's
        // "envelope authentication failed"), not for any other reason.
        check(
            &format!("{t}: the first wallet cannot open it"),
            !passed("envelope-msg") && text("envelope-msg").contains("authentication failed"),
            text("envelope-msg"),
        );
        // "Next wallet" on the first wallet gives index 2 (0 and 1 exist).
        handle("wallet-derive".into(), address.clone()).await;
        let third = val("wallet");
        let has_index_2 = WALLETS.with_borrow(|all| {
            all.iter()
                .any(|w| s(&w["address"]) == third && w["index"].as_u64() == Some(2))
        });
        check(
            &format!("{t}: next wallet of the same mnemonic"),
            passed("wallet-msg") && has_index_2,
            text("wallet-msg"),
        );
        // The Delete button: one press only arms it, a second one deletes.
        let listed = |address: &str| {
            WALLETS.with_borrow(|all| all.iter().any(|w| s(&w["address"]) == address))
        };
        let armed = || count("[data-action=wallet-delete].armed");
        handle("wallet-delete".into(), second.clone()).await;
        let (after_one, armed_after_one) = (listed(&second), armed());
        // A second press at once is a double click: still nothing deleted.
        handle("wallet-delete".into(), second.clone()).await;
        let after_double = listed(&second);
        let _ = sleep(DOUBLE_CLICK_MS as i32 + 100).await;
        handle("wallet-delete".into(), second.clone()).await;
        check(
            &format!("{t}: delete needs a confirming second press"),
            after_one && armed_after_one == 1 && after_double && !listed(&second) && armed() == 0,
            format!(
                "after one press: listed {after_one}, {armed_after_one} armed; after a double click: listed {after_double}; after confirming: listed {}",
                listed(&second)
            ),
        );
        // Clean up without the confirmation, through the self-check's action.
        handle("wallet-delete-now".into(), third).await;
        set_val("wallet", &address);

        handle("usecase".into(), String::new()).await;
        let bad = count("#usecase-steps > li.bad");
        check(
            &format!("{t}: use case scenario"),
            count("#usecase-steps > li") == 6 && bad == u32::from(t != "pq"),
            format!("{bad} flagged step(s); only a non-pq channel may be flagged"),
        );

        handle("wallet-export".into(), address.clone()).await;
        let masked = || el("mnemonic").class_list().contains("masked");
        let shown = || !el("mnemonic-box").has_attribute("hidden");
        check(
            &format!("{t}: export mnemonic"),
            val("mnemonic").split(' ').count() == 24 && masked() && shown(),
            format!("24 words, hidden behind Show: {}", masked()),
        );
        // "Random mnemonic" fills the field with 24 new words, hidden, and a
        // second press gives different words.
        handle("mnemonic-random".into(), String::new()).await;
        let drawn = val("import-mnemonic");
        handle("mnemonic-random".into(), String::new()).await;
        let drawn_again = val("import-mnemonic");
        check(
            &format!("{t}: random mnemonic"),
            drawn.split(' ').count() == 24
                && drawn_again.split(' ').count() == 24
                && drawn != drawn_again
                && el("import-mnemonic").class_list().contains("masked-input")
                && passed("import-msg"),
            "24 words, new each time, hidden".into(),
        );
        set_val("import-mnemonic", "");
        // A mnemonic being brought in is hidden like a password too.
        let import_masked = || el("import-mnemonic").class_list().contains("masked-input");
        let hidden_at_first = import_masked();
        handle("import-toggle".into(), String::new()).await;
        let shown_on_request = !import_masked();
        handle("import-toggle".into(), String::new()).await;
        check(
            &format!("{t}: mnemonic to import is hidden until Show is pressed"),
            hidden_at_first && shown_on_request && import_masked(),
            format!("hidden {hidden_at_first}, shown on request {shown_on_request}"),
        );
        handle("mnemonic-toggle".into(), String::new()).await;
        let revealed = !masked();
        handle("mnemonic-clear".into(), String::new()).await;
        check(
            &format!("{t}: exported mnemonic can be shown and cleared"),
            revealed && val("mnemonic").is_empty() && masked() && !shown(),
            format!(
                "shown by the toggle: {revealed}; cleared: {}",
                val("mnemonic").is_empty()
            ),
        );
        handle("wallet-delete-now".into(), address).await;
        check(
            &format!("{t}: delete wallet"),
            passed("wallet-msg") && val("wallet").is_empty(),
            text("wallet-msg"),
        );
    }
    set_language(0, false);

    set_val("transport", "pq");
    handle("nav".into(), "crack".into()).await;
    check(
        "3D view",
        matches!(viz_mode().as_str(), "webgl" | "static"),
        format!(
            "mode {} (webgl = three.js scene, static = still image fallback)",
            viz_mode()
        ),
    );
    for mode in ["live", "tool"] {
        set_val("crack-mode", mode);
        handle("crack".into(), "all".into()).await;
        check(
            &format!("break-it demos, all ({mode})"),
            passed("crack-summary")
                && count("#crack-reports .report[data-verdict=ok]") == 7
                && count("#crack-reports .report[data-verdict=warn]") == 1
                && count("#crack-reports .report[data-verdict=bad]") == 0,
            text("crack-summary"),
        );
    }
    let before = viz_steps_played();
    handle("crack".into(), "canonical".into()).await;
    let steps = count("#crack-reports li.ok");
    check(
        "encoding edge cases (ABEL-001)",
        passed("crack-summary") && steps >= 8 && count("#crack-reports li.bad") == 0,
        format!("{steps} non-canonical encodings refused"),
    );
    handle("crack".into(), "oversize".into()).await;
    let steps = count("#crack-reports li.ok");
    check(
        "oversized frames (ABEL-004)",
        passed("crack-summary") && steps >= 6 && count("#crack-reports li.bad") == 0,
        format!("{steps} steps, every oversized or undersized frame refused"),
    );
    handle("advisory".into(), String::new()).await;
    let ids: Vec<String> = ["canonical", "abel-002", "abel-003", "oversize"]
        .iter()
        .filter(|id| {
            REPORTS.with_borrow(|r| {
                r.iter()
                    .any(|rep| s(&rep["id"]) == **id && rep["defended"] == true)
            })
        })
        .map(|id| id.to_string())
        .collect();
    check(
        "ASA-2026-001: all four findings tried against the live server",
        passed("crack-summary")
            && ids.len() == 4
            && count("#crack-reports .report[data-verdict=ok]") == 4
            && count("#crack-reports li.bad") == 0,
        format!("{}: {}", text("crack-summary"), ids.join(", ")),
    );
    // Three outcomes, each named: the scene drew steps (WebGL), the still
    // image stood in for it (no WebGL), or the visual layer never loaded.
    let mode = viz_mode();
    if mode == "webgl" {
        for _ in 0..40 {
            if viz_steps_played() > before {
                break;
            }
            let _ = sleep(100).await;
        }
    }
    let drawn = viz_steps_played() - before;
    match mode.as_str() {
        "webgl" => check(
            "demo steps are animated in the WebGL scene",
            drawn > 0.0,
            format!("{drawn} steps drawn"),
        ),
        "static" => check(
            "demo steps are NOT animated: static fallback (no WebGL in this browser)",
            drawn == 0.0 && el("stage").class_list().contains("static"),
            format!("{drawn} steps drawn; the still image is shown instead"),
        ),
        other => check(
            "demo steps: the visual layer (viz.js) is loaded",
            false,
            format!("mode {other:?}, nothing can be animated"),
        ),
    }

    handle("doc".into(), "security".into()).await;
    let body = el("doc-body").inner_html();
    check(
        "docs: assumptions table",
        body.contains("<td>A10</td>")
            && body.contains("Canonical encoding")
            && !body.contains("| A1 "),
        format!("{} tables rendered", body.matches("<table>").count()),
    );
    handle("doc".into(), "spec:6".into()).await;
    let body = el("doc-body").inner_html();
    check(
        "docs: handshake spec, test list, commit plan",
        ["sec-6", "sec-8", "sec-10", "sec-11"]
            .iter()
            .all(|id| document().get_element_by_id(id).is_some())
            && body.contains("ClientHello"),
        "sections 6, 8, 10 and 11 present".into(),
    );
    handle("doc".into(), "worklog".into()).await;
    check(
        "docs: worklog",
        el("doc-body").inner_html().contains("ABEL-001"),
        "WORKLOG.md shown".into(),
    );

    // Entry animations must leave everything fully visible.
    let _ = sleep(1600).await;
    let mut faded = 0;
    if let Ok(nodes) = document().query_selector_all(".page.active > *, #crack-reports > .report") {
        for i in 0..nodes.length() {
            let opacity = nodes
                .get(i)
                .and_then(|n| n.dyn_into::<Element>().ok())
                .and_then(|e| web_sys::window()?.get_computed_style(&e).ok()?)
                .and_then(|style| style.get_property_value("opacity").ok())
                .unwrap_or_default();
            if opacity != "1" {
                faded += 1;
            }
        }
    }
    check(
        "content is fully visible after the entry animations",
        faded == 0,
        format!("{faded} element(s) left faded"),
    );

    // Look-and-feel toggles: applied, saved, and restored.
    for (name, key, values) in PREFS {
        handle(name.to_string(), String::new()).await;
        let saved = local_storage()
            .and_then(|st| st.get_item(key).ok()?)
            .unwrap_or_default();
        let on = pref(name);
        load_prefs();
        let reloaded = pref(name);
        handle(name.to_string(), String::new()).await;
        check(
            &format!("{name} toggle"),
            on == values[1]
                && saved == values[1]
                && reloaded == values[1]
                && pref(name) == values[0],
            format!("{} -> {on} (saved {saved:?}) -> {}", values[0], pref(name)),
        );
        if let Some(storage) = local_storage() {
            let _ = storage.remove_item(key);
        }
    }
    let _ = sleep(900).await;
    let background = document()
        .body()
        .and_then(|body| web_sys::window()?.get_computed_style(&body).ok()?)
        .and_then(|style| style.get_property_value("background-color").ok())
        .unwrap_or_default();
    check(
        "dark theme is back after the toggles",
        background == "rgb(7, 9, 13)",
        background,
    );

    // Claude Code recipe and the architecture document.
    handle("nav".into(), "connect".into()).await;
    let command = text("connect-cmd");
    check(
        "connect: copy-and-paste command for Claude Code",
        command.starts_with("claude mcp add --transport http pqmcp-web http://")
            && command.ends_with("/mcp")
            && count("#page-connect .cmd.say code:empty") == 0,
        command.clone(),
    );
    handle("copy".into(), "connect-cmd".into()).await;
    check(
        "connect: copy button answers",
        text("connect-cmd") == command
            && document()
                .query_selector("[data-action=copy][data-arg='connect-cmd']")
                .ok()
                .flatten()
                .and_then(|b| b.text_content())
                .as_deref()
                == Some(t("copy")),
        "label restored after copying".into(),
    );
    handle("nav".into(), "arch".into()).await;
    let src = el("arch-frame").get_attribute("src").unwrap_or_default();
    let served = fetch_text("architecture.html").await.unwrap_or_default();
    check(
        "architecture document is served and framed",
        src == "architecture.html?embed=1&theme=dark#en"
            && served.contains("id=\"arch\"")
            && served.contains("id=\"seq\""),
        format!("{src}, {} bytes", served.len()),
    );

    handle("nav".into(), "overview".into()).await;
    check(
        "quantum-safety explainer is on the first page",
        el("why-frame-home").get_attribute("src").as_deref()
            == Some("post-quantum.html?embed=1&theme=dark#en"),
        el("why-frame-home")
            .get_attribute("src")
            .unwrap_or_default(),
    );
    handle("nav".into(), "why".into()).await;
    let src = el("why-frame").get_attribute("src").unwrap_or_default();
    let served = fetch_text("post-quantum.html").await.unwrap_or_default();
    check(
        "quantum-safety explainer is served and framed",
        src == "post-quantum.html?embed=1&theme=dark#en"
            && served.contains("id=\"lwe-eq\"")
            && served.contains("id=\"kem-eq\""),
        format!("{src}, {} bytes", served.len()),
    );

    handle("list".into(), "tools/list".into()).await;
    check(
        "inspector: tools/list",
        count("#listing tr") == 15,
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
        passed("selftest-summary"),
        text("selftest-summary"),
    );
    // Leave no saved language behind from the checks above.
    if let Some(storage) = local_storage() {
        let _ = storage.remove_item(LANG_KEY);
    }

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

/// Marks a button as working for as long as this value lives. Dropping it,
/// on any way out of the handler, makes the button usable again. The button
/// is not `disabled`, which would take the keyboard focus away from it:
/// presses are ignored while `aria-busy` is set.
struct Busy(Element);

impl Busy {
    fn mark(button: Element) -> Self {
        let _ = button.set_attribute("aria-busy", "true");
        let _ = button.set_attribute("aria-disabled", "true");
        Busy(button)
    }

    fn clear(button: &Element) {
        let _ = button.remove_attribute("aria-busy");
        let _ = button.remove_attribute("aria-disabled");
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        Busy::clear(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::fill;

    #[test]
    fn placeholders_are_filled_in_one_pass() {
        assert_eq!(fill("{0} over {1}", &["a", "b"]), "a over b");
        assert_eq!(fill("{1} then {0}", &["a", "b"]), "b then a");
        // Text of an argument is never read as a placeholder.
        assert_eq!(fill("{0} and {1}", &["{1}", "x"]), "{1} and x");
        assert_eq!(fill("{0}{0}", &["{0}"]), "{0}{0}");
        // Unknown or malformed holes are left as they are.
        assert_eq!(fill("{2} {x} { {0}", &["a"]), "{2} {x} { a");
        assert_eq!(fill("no holes", &["a"]), "no holes");
        assert_eq!(fill("한 {0} 글", &["가"]), "한 가 글");
    }
}

fn main() {
    // A panic in WebAssembly aborts without unwinding, so no destructor
    // runs: free every button that was waiting, and say what happened.
    std::panic::set_hook(Box::new(|info| {
        web_sys::console::error_1(&JsValue::from_str(&format!("pq-web: {info}")));
        for button in all("[aria-busy=true]") {
            Busy::clear(&button);
        }
    }));
    // `?still=1`: no motion, for screenshots.
    if query_param("still").as_deref() == Some("1") {
        if let Some(root) = document().document_element() {
            let _ = root.class_list().add_1("still");
        }
    }
    load_prefs();
    set_language(initial_language(), false);

    // One listener for every button: `data-action` names the handler.
    let on_click = Closure::<dyn FnMut(web_sys::Event)>::new(|event: web_sys::Event| {
        let Some(target) = event.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
            return;
        };
        let Ok(Some(button)) = target.closest("[data-action]") else {
            return;
        };
        // Still working on the last press of this button.
        if button.get_attribute("aria-busy").as_deref() == Some("true") {
            return;
        }
        let action = button.get_attribute("data-action").unwrap_or_default();
        let arg = button.get_attribute("data-arg").unwrap_or_default();
        spawn_local(async move {
            let _busy = Busy::mark(button);
            handle(action, arg).await;
        });
    });
    document()
        .add_event_listener_with_callback("click", on_click.as_ref().unchecked_ref())
        .expect("listen for clicks");
    on_click.forget();

    let on_transport = Closure::<dyn FnMut()>::new(update_protection);
    el("transport")
        .add_event_listener_with_callback("change", on_transport.as_ref().unchecked_ref())
        .expect("listen for transport changes");
    on_transport.forget();

    // Choosing a language applies it at once and remembers it.
    let on_language = Closure::<dyn FnMut()>::new(|| {
        let chosen = val("lang");
        if let Some(index) = i18n::LANGS.iter().position(|(code, _)| *code == chosen) {
            set_language(index, true);
            reload_visible_frame();
            spawn_local(async {
                load_status().await;
                let _ = refresh_wallets(None).await;
            });
        }
    });
    el("lang")
        .add_event_listener_with_callback("change", on_language.as_ref().unchecked_ref())
        .expect("listen for language changes");
    on_language.forget();

    spawn_local(async {
        load_status().await;
        let _ = refresh_wallets(None).await;
        animate_in("#page-overview > *");
        load_frame("overview");
        // Deep links: ?page=crack opens a page, &run=replay runs a demo there.
        if let Some(page) = query_param("page") {
            if document()
                .get_element_by_id(&format!("page-{page}"))
                .is_some()
            {
                handle("nav".into(), page).await;
            }
        }
        if let Some(demo) = query_param("run") {
            handle("nav".into(), "crack".into()).await;
            handle("crack".into(), demo).await;
        }
        if let Some(doc) = query_param("doc") {
            handle("doc".into(), doc).await;
        }
        // The self-test creates and deletes wallets. It runs only when the
        // backend says it was started for that (`--autotest-report`, which
        // `make web-autotest` does with a throwaway data directory).
        let allowed =
            matches!(fetch_json("/api/status", None).await, Ok(st) if st["autotest"] == true);
        if query_param("autotest").as_deref() == Some("1") && !allowed {
            let out = el("autotest");
            let _ = out.remove_attribute("hidden");
            out.set_text_content(Some(
                "AUTOTEST REFUSED: this server was not started for testing (use make web-autotest)",
            ));
        }
        if query_param("autotest").as_deref() == Some("1") && allowed {
            // The visual layer is a module and may still be loading.
            for _ in 0..30 {
                if viz().is_some() {
                    break;
                }
                let _ = sleep(100).await;
            }
            autotest().await;
        }
    });
}
