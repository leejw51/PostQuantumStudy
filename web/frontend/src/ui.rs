//! Building blocks shared by the pages: cards, buttons, fields, result
//! lines, copyable commands, icons.

use std::cell::RefCell;
use std::collections::HashSet;

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::actions::handle;
use crate::fx;
use crate::state::{app, t, tu, Kind, Res};

thread_local! {
    /// Actions running now; a second press of the same one waits its turn
    /// out instead of starting a parallel run.
    static RUNNING: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// Run an action once; ignored while the same action and argument run.
pub fn run(action: &'static str, arg: String) {
    let key = format!("{action}\u{1f}{arg}");
    let fresh = RUNNING.with(|r| r.borrow_mut().insert(key.clone()));
    if !fresh && !matches!(action, "nav" | "sheet" | "theme" | "wallet-delete") {
        return;
    }
    spawn_local(async move {
        perform(action, &arg).await;
        RUNNING.with(|r| r.borrow_mut().remove(&key));
    });
}

/// What the capsule says while `action` runs; None for instant actions.
fn work_label(action: &str, arg: &str) -> Option<&'static str> {
    let key = match action {
        "sign" | "verify" | "seal" | "open" | "crack" | "advisory" | "selftest" | "usecase"
        | "doc" | "wallet-create" | "wallet-import" | "wallet-derive" | "wallet-export"
        | "wallet-refresh" | "mnemonic-random" => action,
        "seal-second" => "seal",
        "tamper-message" | "tamper-signature" => "tamper",
        "info" | "chain-note" | "list" | "raw" => "call",
        // The first press only arms the button; the second deletes.
        "wallet-delete" if !arg.is_empty() => return None,
        _ => return None,
    };
    let text = tu(&format!("work.{key}"));
    (!text.is_empty()).then_some(text)
}

/// Run an action; work the user waits for shows progress while it runs.
pub async fn perform(action: &str, arg: &str) {
    let Some(label) = work_label(action, arg) else {
        handle(action, arg).await;
        return;
    };
    let before = app().busy.get_untracked();
    crate::api::LAST_FAILED.with(|f| f.set(false));
    let id = fx::work_begin(label);
    handle(action, arg).await;
    let after = app().busy.get_untracked();
    let failed = crate::api::LAST_FAILED.with(|f| f.replace(false));
    // Without a server reply to report, say "Done" and then step aside.
    let generic = after == before || after.is_empty();
    let summary = if generic {
        tu("work.done").to_string()
    } else {
        after
    };
    fx::work_end(id, &summary, !failed, generic);
}

/// A click handler for `run`.
pub fn on(action: &'static str, arg: &str) -> impl Fn(leptos::ev::MouseEvent) + 'static {
    let arg = arg.to_string();
    move |_| run(action, arg.clone())
}

/// Button looks.
#[derive(Clone, Copy, PartialEq)]
pub enum Look {
    Primary,
    Plain,
    Quiet,
    Danger,
}

fn look_class(look: Look, small: bool) -> &'static str {
    match (look, small) {
        (Look::Primary, false) => "btn btn-primary",
        (Look::Plain, false) => "btn btn-plain",
        (Look::Quiet, false) => "btn btn-quiet",
        (Look::Danger, false) => "btn btn-danger",
        (Look::Primary, true) => "btn btn-sm btn-primary",
        (Look::Plain, true) => "btn btn-sm btn-plain",
        (Look::Quiet, true) => "btn btn-sm btn-quiet",
        (Look::Danger, true) => "btn btn-sm btn-danger",
    }
}

/// A button that runs `action` with `arg` and shows a spinner while it runs.
#[component]
pub fn Act(
    action: &'static str,
    #[prop(into, default = String::new())] arg: String,
    label: &'static str,
    #[prop(default = Look::Plain)] look: Look,
    #[prop(default = false)] small: bool,
    #[prop(into, optional)] id: Option<String>,
) -> impl IntoView {
    let busy = RwSignal::new(false);
    let a2 = arg.clone();
    let click = move |_| {
        let arg = a2.clone();
        let key = format!("{action}\u{1f}{arg}");
        // Already running (a second press): the first run keeps its spinner.
        let fresh = RUNNING.with(|r| r.borrow_mut().insert(key.clone()));
        if !fresh {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            perform(action, &arg).await;
            RUNNING.with(|r| r.borrow_mut().remove(&key));
            busy.set(false);
        });
    };
    view! {
        <button
            type="button"
            id=id
            class=look_class(look, small)
            data-action=action
            data-arg=arg
            aria-busy=move || busy.get().then_some("true")
            on:click=click
        >
            <span class="spinner" aria-hidden="true"></span>
            <span class="btn-label">{move || { let text = t(label); if text.is_empty() { label } else { text } }}</span>
        </button>
    }
}

/// A card on the glass surface. Rises in when its page is shown.
#[component]
pub fn Card(
    #[prop(optional)] title: Option<&'static str>,
    #[prop(optional, into)] class: String,
    #[prop(optional)] id: Option<&'static str>,
    children: Children,
) -> impl IntoView {
    view! {
        <section id=id class=format!("card {class}") data-enter="" data-sheen="">
            {title.map(|key| view! { <h2 class="card-title">{move || t(key)}</h2> })}
            {children()}
        </section>
    }
}

/// The top of a page: small group name, large title, lead paragraph.
#[component]
pub fn PageHead(
    eyebrow: &'static str,
    title: &'static str,
    #[prop(optional)] lead: Option<&'static str>,
) -> impl IntoView {
    view! {
        <header class="page-head" data-enter="">
            <p class="eyebrow">{move || t(eyebrow)}</p>
            <h1 class="large-title">{move || t(title)}</h1>
            {lead.map(|key| view! { <p class="lead">{move || t(key)}</p> })}
        </header>
    }
}

/// A labelled text field bound to a signal.
#[component]
pub fn Field(
    id: &'static str,
    label: &'static str,
    value: RwSignal<String>,
    #[prop(default = 0)] rows: u32,
    #[prop(default = false)] mono: bool,
    #[prop(optional)] placeholder: Option<&'static str>,
) -> impl IntoView {
    let class = if mono { "field mono" } else { "field" };
    view! {
        <div class="field-wrap">
            <label for=id class="field-label">{move || t(label)}</label>
            {if rows > 0 {
                view! {
                    <textarea
                        id=id
                        class=class
                        rows=rows
                        spellcheck="false"
                        placeholder=placeholder
                        prop:value=move || value.get()
                        on:input=move |ev| value.set(event_target_value(&ev))
                    ></textarea>
                }
                    .into_any()
            } else {
                view! {
                    <input
                        id=id
                        class=class
                        spellcheck="false"
                        autocomplete="off"
                        placeholder=placeholder
                        prop:value=move || value.get()
                        on:input=move |ev| value.set(event_target_value(&ev))
                    />
                }
                    .into_any()
            }}
        </div>
    }
}

/// What the last action did. Throws sparks when a result arrives.
#[component]
pub fn ResLine(id: &'static str, res: RwSignal<Res>) -> impl IntoView {
    Effect::new(move |previous: Option<Res>| {
        let now = res.get();
        if previous.is_some() && previous.as_ref() != Some(&now) {
            match now.kind {
                Kind::Ok => fx::burst(id, "ok"),
                Kind::Bad => fx::burst(id, "bad"),
                _ => {}
            }
        }
        now
    });
    let class = move || {
        let r = res.get();
        match r.kind {
            Kind::None if r.text.is_empty() => "result empty",
            Kind::None => "result",
            Kind::Ok => "result ok",
            Kind::Bad => "result bad",
            Kind::Warn => "result warn",
        }
    };
    view! {
        <div id=id class=class role="status" aria-live="polite" data-state=move || res.get().state>
            <span class="result-icon" aria-hidden="true">
                {move || match res.get().kind {
                    Kind::Ok => "✓",
                    Kind::Bad => "✕",
                    Kind::Warn => "!",
                    Kind::None => "•",
                }}
            </span>
            <span class="result-text">{move || res.get().text}</span>
        </div>
    }
}

/// A command with a Copy button. The command text has id `id`.
#[component]
pub fn CopyRow(
    id: &'static str,
    #[prop(into)] text: Signal<String>,
    #[prop(default = false)] prompt: bool,
) -> impl IntoView {
    let label = move || {
        app().copied.with(|c| match c {
            Some((k, ok)) if k == id => t(if *ok { "copied" } else { "copy.fail" }),
            _ => t("copy"),
        })
    };
    let done = move || {
        app()
            .copied
            .with(|c| matches!(c, Some((k, true)) if k == id))
    };
    view! {
        <div class=if prompt { "cmd cmd-say" } else { "cmd" }>
            <code id=id>{move || text.get()}</code>
            <button
                type="button"
                class=move || if done() { "btn btn-sm btn-plain copy done" } else { "btn btn-sm btn-plain copy" }
                data-action="copy"
                data-arg=id
                on:click=on("copy", id)
            >
                {label}
            </button>
        </div>
    }
}

/// A status pill.
#[component]
pub fn Badge(kind: Kind, #[prop(into)] text: Signal<String>) -> impl IntoView {
    let class = match kind {
        Kind::Ok => "badge badge-ok",
        Kind::Bad => "badge badge-bad",
        Kind::Warn => "badge badge-warn",
        Kind::None => "badge",
    };
    view! { <span class=class>{move || text.get()}</span> }
}

/// Line icons, 16×16, stroked with the current colour.
pub fn icon(name: &str) -> impl IntoView {
    let path = match name {
        "overview" => "M2 7.2 8 2l6 5.2V14H2zM6.5 14v-4h3v4",
        "connect" => "M6 10l4-4M5 7 3.5 8.5a2.5 2.5 0 0 0 3.5 3.5L8.5 10.5M11 9l1.5-1.5A2.5 2.5 0 0 0 9 4L7.5 5.5",
        "wallets" => "M2.5 4.5h11v8.5h-11zM2.5 7h11M10.5 9.8h1",
        "sign" => "M2 12c2-4 3-6 4-6s0 5 1.5 5S9 8 10 8s1 3 4 3M2 14h12",
        "envelope" => "M2 3.5h12v9H2zM2 4l6 5 6-5",
        "crack" => "M8 1.5 13 4v4c0 3-2 5-5 6.5C5 13 3 11 3 8V4zM6 8l1.5 1.5L10.5 6",
        "usecase" => "M8 2l1.8 3.7 4.1.6-3 2.9.7 4.1L8 11.4l-3.6 1.9.7-4.1-3-2.9 4.1-.6z",
        "why" => "M8 9.3a1.3 1.3 0 1 0 0-2.6 1.3 1.3 0 0 0 0 2.6M2 8c0-1.5 2.7-2.6 6-2.6s6 1.1 6 2.6-2.7 2.6-6 2.6S2 9.5 2 8M5 3c1.3-.8 3.8 1 5.5 4s2 6.1.7 6.9-3.8-1-5.5-4S3.7 3.8 5 3",
        "arch" => "M2 2h4.5v4H2zM9.5 2H14v4H9.5zM5.75 10h4.5v4h-4.5zM4.25 6v2h7.5V6M8 8v2",
        "docs" => "M4 2h6l3 3v9H4zM10 2v3h3M6 8h5M6 10.5h5",
        "inspector" => "M7 11.5a4.5 4.5 0 1 0 0-9 4.5 4.5 0 0 0 0 9M10.5 10.5 14 14",
        "selftest" => "M3 8.5l3 3 7-7",
        "more" => "M3.5 8h.01M8 8h.01M12.5 8h.01",
        "learn" => "M1.5 6 8 3l6.5 3L8 9zM4 7.3V11c1.2 1 2.6 1.5 4 1.5s2.8-.5 4-1.5V7.3",
        "settings" => "M8 10a2 2 0 1 0 0-4 2 2 0 0 0 0 4M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4",
        "sun" => "M8 11a3 3 0 1 0 0-6 3 3 0 0 0 0 6M8 1v1.5M8 13.5V15M1 8h1.5M13.5 8H15M3 3l1 1M12 12l1 1M3 13l1-1M12 4l1-1",
        "moon" => "M13.5 9.5A5.5 5.5 0 0 1 6.5 2.5a5.5 5.5 0 1 0 7 7",
        "close" => "M4 4l8 8M12 4l-8 8",
        "chevron" => "M6 3.5 10.5 8 6 12.5",
        "shield" => "M8 1.5 13 4v4c0 3-2 5-5 6.5C5 13 3 11 3 8V4z",
        "bolt" => "M9 1.5 3.5 9H8l-1 5.5L12.5 7H8z",
        "lock" => "M4 7.5h8V14H4zM5.5 7.5V5a2.5 2.5 0 0 1 5 0v2.5",
        "layout-side" => "M2 2.5h12v11H2zM6 2.5v11M3.5 5h1M3.5 7h1M3.5 9h1",
        "layout-top" => "M2 2.5h12v11H2zM2 6h12M4 4.3h1.5M7.3 4.3h1.5M10.6 4.3h1.5",
        "globe" => "M8 14.5a6.5 6.5 0 1 0 0-13 6.5 6.5 0 0 0 0 13M1.5 8h13M8 1.5c1.8 1.8 2.6 4 2.6 6.5S9.8 12.7 8 14.5C6.2 12.7 5.4 10.5 5.4 8S6.2 3.3 8 1.5",
        "play" => "M5 3.5v9l7-4.5z",
        _ => "M3 8h10",
    };
    view! {
        <svg class="icon" viewBox="0 0 16 16" aria-hidden="true" fill="none" stroke="currentColor"
            stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">
            <path d=path></path>
        </svg>
    }
}
