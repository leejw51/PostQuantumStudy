//! pq-web's browser UI: Leptos (Rust → WebAssembly), styled with Tailwind,
//! animated by `fx.js` (Motion and three.js). The backend at `/api` is the
//! MCP client; this page only asks it and shows what comes back.

mod actions;
mod api;
mod autotest;
mod fx;
mod i18n;
mod md;
mod pages;
mod shell;
mod state;
mod ui;
mod util;

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::prelude::*;

fn main() {
    console_error_panic_hook();
    state::init();
    let a = state::app();
    a.lang.set(actions::initial_language());
    actions::load_theme();
    if util::query_param("still").as_deref() == Some("1") {
        a.still.set(true);
        if let Some(root) = util::document().document_element() {
            let _ = root.class_list().add_1("still");
        }
    }
    if let Some(mount) = util::by_id("app") {
        let mount: web_sys::HtmlElement = mount.unchecked_into();
        // The view lives as long as the page.
        std::mem::forget(mount_to(mount, shell::App));
    }
    listen_keys();
    spawn_local(lift_splash());
    spawn_local(start());
}

/// fx.js fades the splash out; if that module never loads, the page must
/// not stay covered.
async fn lift_splash() {
    let _ = util::sleep(1500).await;
    if let Some(splash) = util::by_id("splash") {
        let _ = splash.class_list().add_1("gone");
    }
}

/// Escape closes a sheet.
fn listen_keys() {
    let on_key = Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(|e: web_sys::KeyboardEvent| {
        if e.key() == "Escape" {
            state::app().sheet.set(None);
        }
    });
    let _ = util::document()
        .add_event_listener_with_callback("keydown", on_key.as_ref().unchecked_ref());
    on_key.forget();
}

async fn start() {
    // fx.js loads as a module beside this; give it a moment.
    for _ in 0..40 {
        if fx::loaded() {
            break;
        }
        let _ = util::sleep(25).await;
    }
    let _ = util::sleep(16).await;
    fx::page(state::app().page.get_untracked());
    actions::load_status().await;
    let _ = actions::refresh_wallets(None).await;
    if util::query_param("autotest").as_deref() == Some("1") {
        autotest::run().await;
        return;
    }
    actions::follow_deep_links().await;
}

/// A panic shows on the page instead of leaving it half-drawn.
fn console_error_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let text = info.to_string();
        web_sys::console::error_1(&JsValue::from_str(&text));
        if let Some(body) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.body())
        {
            let banner = util::document().create_element("div").ok();
            if let Some(b) = banner {
                b.set_class_name("panic");
                b.set_text_content(Some(&format!("pq-web: {text}")));
                let _ = body.append_child(&b);
            }
        }
    }));
}
