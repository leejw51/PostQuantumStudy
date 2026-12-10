//! The motion layer (`fx.js`: Motion, three.js and a particle canvas),
//! reached through `window.pqFx`. Every call is an enhancement: without the
//! module, or with reduced motion, the page works the same.

use serde_json::Value;
use wasm_bindgen::{prelude::*, JsCast};
use wasm_bindgen_futures::JsFuture;

fn fx() -> Option<JsValue> {
    let window = web_sys::window()?;
    let fx = js_sys::Reflect::get(&window, &"pqFx".into()).ok()?;
    fx.is_object().then_some(fx)
}

pub fn loaded() -> bool {
    fx().is_some()
}

fn call(name: &str, args: &[JsValue]) -> Option<JsValue> {
    let fx = fx()?;
    let f: js_sys::Function = js_sys::Reflect::get(&fx, &name.into())
        .ok()?
        .dyn_into()
        .ok()?;
    let args: js_sys::Array = args.iter().collect();
    f.apply(&fx, &args).ok()
}

fn state(field: &str) -> Option<JsValue> {
    let st = js_sys::Reflect::get(&fx()?, &"state".into()).ok()?;
    js_sys::Reflect::get(&st, &field.into()).ok()
}

/// "webgl", "static" (no WebGL) or "none" (module not loaded).
pub fn mode() -> String {
    state("mode")
        .and_then(|m| m.as_string())
        .unwrap_or_else(|| "none".into())
}

/// Steps the 3D scene has really drawn so far (none without WebGL).
pub fn steps_played() -> f64 {
    state("played").and_then(|n| n.as_f64()).unwrap_or(0.0)
}

/// Start the attack scene in the canvas with this id. Returns the mode.
pub fn stage(canvas_id: &str) -> String {
    call("stage", &[JsValue::from_str(canvas_id)])
        .and_then(|m| m.as_string())
        .unwrap_or_else(|| "none".into())
}

/// A page came on screen: its content rises in, the backdrop turns.
pub fn page(id: &str) {
    call("page", &[JsValue::from_str(id)]);
}

/// Animate the children of the elements matching `selector` in.
pub fn enter(selector: &str) {
    later("enter", vec![selector.to_string()]);
}

/// A burst of particles from the element with this id: `ok` or `bad`.
pub fn burst(id: &str, kind: &str) {
    later("burst", vec![id.to_string(), kind.to_string()]);
}

/// Text that resolves out of noise into `text` in the element with this id.
/// Runs on the next frame, once the view holds the new text: started
/// sooner, it would resolve to the old value.
pub fn scramble(id: &str) {
    later("scramble", vec![id.to_string()]);
}

/// Call `name` once the view has caught up with the signals just set: the
/// elements it animates are drawn (or shown) only then.
fn later(name: &'static str, args: Vec<String>) {
    wasm_bindgen_futures::spawn_local(async move {
        let _ = crate::util::sleep(30).await;
        let args: Vec<JsValue> = args.iter().map(|a| JsValue::from_str(a)).collect();
        call(name, &args);
    });
}

/// Put `text` on the clipboard; false when the browser would not.
pub async fn copy(text: &str) -> bool {
    match call("copy", &[JsValue::from_str(text)]).map(|v| v.dyn_into::<js_sys::Promise>()) {
        Some(Ok(promise)) => {
            JsFuture::from(promise).await.ok().and_then(|v| v.as_bool()) == Some(true)
        }
        _ => false,
    }
}

/// Play one demo report in the 3D scene. `on_step(i)` is called as step `i`
/// starts and with -1 at the end. Resolves to whether this run was still the
/// current one when it ended (`None` without the scene).
pub async fn play(payload: &Value, on_step: impl FnMut(i32) + 'static) -> Option<bool> {
    let payload = js_sys::JSON::parse(&payload.to_string()).ok()?;
    let on_step = Closure::<dyn FnMut(i32)>::new(on_step);
    let promise = call("play", &[payload, on_step.as_ref().clone()]);
    let out = match promise.map(|p| p.dyn_into::<js_sys::Promise>()) {
        Some(Ok(promise)) => JsFuture::from(promise).await.ok().and_then(|v| v.as_bool()),
        _ => None,
    };
    drop(on_step);
    out
}

/// Work the user is waiting for has started: the capsule shows `label`.
/// Returns an id for `work_end`.
pub fn work_begin(label: &str) -> f64 {
    call("workBegin", &[JsValue::from_str(label)])
        .and_then(|v| v.as_f64())
        .unwrap_or(-1.0)
}

/// That work is over; `summary` is what the capsule says afterwards.
pub fn work_end(id: f64, summary: &str, ok: bool, generic: bool) {
    call(
        "workEnd",
        &[
            JsValue::from_f64(id),
            JsValue::from_str(summary),
            JsValue::from_bool(ok),
            JsValue::from_bool(generic),
        ],
    );
}

/// A request to the backend started (+1) or finished (-1): drives the bar.
pub fn net(delta: i32) {
    call("net", &[JsValue::from_f64(delta as f64)]);
}
