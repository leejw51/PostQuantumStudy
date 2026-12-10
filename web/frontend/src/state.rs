//! Everything the page shows lives here, as signals. The views read them;
//! the actions (and the self-test) write them.

use std::cell::{Cell, OnceCell};

use leptos::prelude::*;
use serde_json::Value;

use crate::i18n;

/// The pages, in menu order: (id, text key, group key).
pub const PAGES: [(&str, &str, &str); 12] = [
    ("overview", "nav.overview", "grp.start"),
    ("connect", "nav.connect", "grp.start"),
    ("wallets", "nav.wallets", "grp.wallet"),
    ("sign", "nav.sign", "grp.wallet"),
    ("envelope", "nav.envelope", "grp.wallet"),
    ("crack", "nav.crack", "grp.security"),
    ("usecase", "nav.usecase", "grp.security"),
    ("why", "nav.why", "grp.learn"),
    ("arch", "nav.arch", "grp.learn"),
    ("docs", "nav.docs", "grp.learn"),
    ("inspector", "nav.inspector", "grp.tools"),
    ("selftest", "nav.selftest", "grp.tools"),
];

pub fn page_exists(id: &str) -> bool {
    PAGES.iter().any(|(p, _, _)| *p == id)
}

/// How a result line looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    #[default]
    None,
    Ok,
    Bad,
    Warn,
}

/// A result line: what the last action did.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Res {
    pub kind: Kind,
    pub text: String,
    /// Why, in a word, for checks that must tell reasons apart
    /// (`valid`, `signature-invalid`, `address-mismatch`, `error`).
    pub state: &'static str,
}

impl Res {
    pub fn ok(text: impl Into<String>) -> Self {
        Res {
            kind: Kind::Ok,
            text: text.into(),
            state: "",
        }
    }
    pub fn bad(text: impl Into<String>) -> Self {
        Res {
            kind: Kind::Bad,
            text: text.into(),
            state: "",
        }
    }
    pub fn warn(text: impl Into<String>) -> Self {
        Res {
            kind: Kind::Warn,
            text: text.into(),
            state: "",
        }
    }
    pub fn from(outcome: Result<String, String>) -> Self {
        match outcome {
            Ok(text) => Res::ok(text),
            Err(e) => Res::bad(e),
        }
    }
}

/// Text that is either a translation key (redone when the language
/// changes) or text from the server, which stays as it is.
#[derive(Clone, PartialEq, Debug)]
pub enum Caption {
    Key(&'static str),
    Text(String),
}

/// One row of the inspector's listing.
#[derive(Clone, PartialEq, Debug)]
pub struct Listing {
    pub kind: &'static str,
    pub rows: Vec<Value>,
    pub next: Option<String>,
}

#[derive(Clone, Copy)]
pub struct App {
    // look and place
    pub lang: RwSignal<usize>,
    pub theme: RwSignal<&'static str>,
    /// Wide screens: the menu at the side ("side") or along the top ("top").
    pub layout: RwSignal<&'static str>,
    pub page: RwSignal<&'static str>,
    pub sheet: RwSignal<Option<&'static str>>,
    pub still: RwSignal<bool>,
    // connection
    pub transport: RwSignal<&'static str>,
    pub busy: RwSignal<String>,
    pub status: RwSignal<Option<Value>>,
    pub status_error: RwSignal<Option<String>>,
    // wallets
    pub wallets: RwSignal<Vec<Value>>,
    pub wallet: RwSignal<String>,
    pub wallet_msg: RwSignal<Res>,
    pub new_label: RwSignal<String>,
    pub armed: RwSignal<Option<(String, u32, f64)>>,
    pub mnemonic: RwSignal<String>,
    pub mnemonic_masked: RwSignal<bool>,
    pub mnemonic_shown: RwSignal<bool>,
    pub import_mnemonic: RwSignal<String>,
    pub import_masked: RwSignal<bool>,
    pub import_label: RwSignal<String>,
    pub import_msg: RwSignal<Res>,
    // sign and verify
    pub message: RwSignal<String>,
    pub sign_msg: RwSignal<Res>,
    pub sign_ms: RwSignal<Option<f64>>,
    pub v_message: RwSignal<String>,
    pub v_address: RwSignal<String>,
    pub v_pubkey: RwSignal<String>,
    pub v_signature: RwSignal<String>,
    pub verify_msg: RwSignal<Res>,
    // envelope
    pub e_recipient: RwSignal<String>,
    pub e_context: RwSignal<String>,
    pub e_secret: RwSignal<String>,
    pub e_envelope: RwSignal<String>,
    pub envelope_msg: RwSignal<Res>,
    // overview
    pub info: RwSignal<String>,
    pub chain: RwSignal<String>,
    // attack demos
    pub crack_mode: RwSignal<&'static str>,
    pub reports: RwSignal<Vec<Value>>,
    pub crack_summary: RwSignal<Res>,
    pub caption: RwSignal<Caption>,
    pub playing: RwSignal<Option<(usize, usize)>>,
    pub viz_static: RwSignal<bool>,
    /// The last outcome of each demo by id: Some(defended), shown on its tile.
    pub demo_results: RwSignal<Vec<(String, bool, bool)>>,
    // use case
    pub uc_statement: RwSignal<String>,
    pub uc_steps: RwSignal<Vec<(bool, String)>>,
    // docs
    pub doc_html: RwSignal<String>,
    pub doc_hint: RwSignal<Caption>,
    // inspector
    pub listing: RwSignal<Option<Listing>>,
    pub listing_error: RwSignal<Option<String>>,
    pub raw_method: RwSignal<String>,
    pub raw_params: RwSignal<String>,
    pub raw_out: RwSignal<String>,
    pub raw_notes: RwSignal<String>,
    // self-test
    pub checks: RwSignal<Vec<Value>>,
    pub selftest_summary: RwSignal<Res>,
    // copy buttons: (id, copied) shown for a moment
    pub copied: RwSignal<Option<(String, bool)>>,
}

thread_local! {
    static APP: OnceCell<App> = const { OnceCell::new() };
    /// Counts armings of a Delete button, so an old timeout does not disarm a newer one.
    pub static ARMINGS: Cell<u32> = const { Cell::new(0) };
}

fn s(text: &str) -> RwSignal<String> {
    RwSignal::new(text.to_string())
}

impl App {
    fn new() -> Self {
        App {
            lang: RwSignal::new(0),
            theme: RwSignal::new("dark"),
            layout: RwSignal::new("side"),
            page: RwSignal::new("overview"),
            sheet: RwSignal::new(None),
            still: RwSignal::new(false),
            transport: RwSignal::new("pq"),
            busy: s(""),
            status: RwSignal::new(None),
            status_error: RwSignal::new(None),
            wallets: RwSignal::new(Vec::new()),
            wallet: s(""),
            wallet_msg: RwSignal::new(Res::default()),
            new_label: s(""),
            armed: RwSignal::new(None),
            mnemonic: s(""),
            mnemonic_masked: RwSignal::new(true),
            mnemonic_shown: RwSignal::new(false),
            import_mnemonic: s(""),
            import_masked: RwSignal::new(true),
            import_label: s(""),
            import_msg: RwSignal::new(Res::default()),
            message: s("Hello, post-quantum world!"),
            sign_msg: RwSignal::new(Res::default()),
            sign_ms: RwSignal::new(None),
            v_message: s(""),
            v_address: s(""),
            v_pubkey: s(""),
            v_signature: s(""),
            verify_msg: RwSignal::new(Res::default()),
            e_recipient: s(""),
            e_context: s("room-42:1"),
            e_secret: s("my secret room key"),
            e_envelope: s(""),
            envelope_msg: RwSignal::new(Res::default()),
            info: s(""),
            chain: s(""),
            crack_mode: RwSignal::new("live"),
            reports: RwSignal::new(Vec::new()),
            crack_summary: RwSignal::new(Res::default()),
            caption: RwSignal::new(Caption::Key("c.viz.idle")),
            playing: RwSignal::new(None),
            viz_static: RwSignal::new(false),
            demo_results: RwSignal::new(Vec::new()),
            uc_statement: s("agent-7 approved transfer #42 of 10 units to bob"),
            uc_steps: RwSignal::new(Vec::new()),
            doc_html: s(""),
            doc_hint: RwSignal::new(Caption::Key("doc.pick")),
            listing: RwSignal::new(None),
            listing_error: RwSignal::new(None),
            raw_method: s("tools/call"),
            raw_params: s(r#"{"name":"pq_info","arguments":{}}"#),
            raw_out: s(""),
            raw_notes: s(""),
            checks: RwSignal::new(Vec::new()),
            selftest_summary: RwSignal::new(Res::default()),
            copied: RwSignal::new(None),
        }
    }
}

/// Create the page's state; once, before anything is drawn.
pub fn init() {
    APP.with(|cell| {
        let _ = cell.set(App::new());
    });
}

/// The page's state.
pub fn app() -> App {
    APP.with(|cell| *cell.get().expect("state::init ran first"))
}

/// Interface text in the current language (reactive inside a view).
pub fn t(key: &str) -> &'static str {
    i18n::text(app().lang.get(), key)
}

/// The same, read once without subscribing (for actions and checks).
pub fn tu(key: &str) -> &'static str {
    i18n::text(app().lang.get_untracked(), key)
}

/// `tu` with `{0}`, `{1}`, ... filled in.
pub fn tf(key: &str, args: &[&str]) -> String {
    crate::util::fill(tu(key), args)
}

/// The label of a listed wallet, or the address when it has none.
pub fn wallet_name(address: &str) -> String {
    app().wallets.with_untracked(|all| {
        all.iter()
            .find(|w| crate::util::s(&w["address"]) == address)
            .map(|w| crate::util::s(&w["label"]).to_string())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| address.to_string())
    })
}
