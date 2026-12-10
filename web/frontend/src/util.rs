//! Small browser helpers with no state of their own.

use serde_json::Value;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{Document, Element};

pub fn document() -> Document {
    web_sys::window()
        .and_then(|w| w.document())
        .expect("a browser document")
}

/// The element with this id, if the page has one.
pub fn by_id(id: &str) -> Option<Element> {
    document().get_element_by_id(id)
}

/// Every element matching `selector`.
pub fn all(selector: &str) -> Vec<Element> {
    let Ok(nodes) = document().query_selector_all(selector) else {
        return Vec::new();
    };
    (0..nodes.length())
        .filter_map(|i| nodes.get(i)?.dyn_into::<Element>().ok())
        .collect()
}

pub fn local_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

pub fn stored(key: &str) -> Option<String> {
    local_storage()?.get_item(key).ok()?
}

pub fn store(key: &str, value: &str) {
    if let Some(storage) = local_storage() {
        let _ = storage.set_item(key, value);
    }
}

pub fn unstore(key: &str) {
    if let Some(storage) = local_storage() {
        let _ = storage.remove_item(key);
    }
}

/// `?name=value` from the page URL.
pub fn query_param(name: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    search
        .trim_start_matches('?')
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value.to_string())
}

pub fn sleep(ms: i32) -> JsFuture {
    JsFuture::from(js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    }))
}

pub fn now_ms() -> f64 {
    js_sys::Date::now()
}

/// Fill `{0}`, `{1}`, ... in one pass over the template, so text inside an
/// argument (even `{1}`) is never taken for a placeholder.
pub fn fill(template: &str, args: &[&str]) -> String {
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

pub fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

pub fn pretty(v: &Value) -> String {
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

/// `2026-12-10 14:03` in the browser's time zone for an ISO timestamp; the
/// input itself when it is not a date.
pub fn local_time(iso: &str) -> String {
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

/// An address split so the head can be shortened and the last six
/// characters always stay: (`0x12ab…`, `c0ffee`).
pub fn address_parts(address: &str) -> (String, String) {
    let cut = address.char_indices().rev().nth(5).map_or(0, |(at, _)| at);
    (address[..cut].to_string(), address[cut..].to_string())
}

/// Scroll just far enough to show the element (not at all when it is on screen).
pub fn reveal(id: &str) {
    if let Some(e) = by_id(id) {
        let options = web_sys::ScrollIntoViewOptions::new();
        options.set_block(web_sys::ScrollLogicalPosition::Nearest);
        e.scroll_into_view_with_scroll_into_view_options(&options);
    }
}

#[cfg(test)]
mod tests {
    use super::{address_parts, fill};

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

    #[test]
    fn an_address_keeps_its_last_six_characters() {
        assert_eq!(
            address_parts("0x12abc0ffee"),
            ("0x12ab".to_string(), "c0ffee".to_string())
        );
        assert_eq!(address_parts("abc"), (String::new(), "abc".to_string()));
    }
}
