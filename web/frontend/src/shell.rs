//! The frame around the pages: a sidebar and a toolbar on wide screens, a
//! large title and a tab bar on a phone, and the sheets that slide up.

use leptos::prelude::*;

use crate::actions::set_language;
use crate::i18n;
use crate::pages;
use crate::state::{app, t, PAGES};
use crate::ui::{icon, on, run};
use crate::util::s;

/// The phone's tab bar: (tab id, label key, icon, pages it stands for).
const TABS: [(&str, &str, &str, &[&str]); 5] = [
    (
        "overview",
        "nav.overview",
        "overview",
        &["overview", "connect"],
    ),
    (
        "wallets",
        "nav.wallets",
        "wallets",
        &["wallets", "sign", "envelope"],
    ),
    ("crack", "tab.attack", "crack", &["crack", "usecase"]),
    ("why", "tab.learn", "learn", &["why", "arch", "docs"]),
    ("more", "tab.more", "more", &["inspector", "selftest"]),
];

fn page_icon(id: &str) -> &str {
    id
}

#[component]
pub fn App() -> impl IntoView {
    let a = app();
    // The look lives on <html>, where the stylesheet and fx.js read it.
    Effect::new(move |_| {
        let theme = a.theme.get();
        if let Some(root) = crate::util::document().document_element() {
            let _ = root.set_attribute("data-theme", theme);
        }
        if let Some(meta) = crate::util::by_id("theme-color") {
            let _ = meta.set_attribute(
                "content",
                if theme == "light" {
                    "#F2F2F7"
                } else {
                    "#000000"
                },
            );
        }
    });
    Effect::new(move |_| {
        let lang = a.lang.get();
        if let Some(root) = crate::util::document().document_element() {
            let _ = root.set_attribute("lang", i18n::LANGS[lang].0);
        }
        crate::util::document().set_title(&format!("pq-mcp · {}", i18n::text(lang, "tagline")));
    });
    // The menu layout lives on <html> too.
    Effect::new(move |_| {
        let layout = a.layout.get();
        if let Some(root) = crate::util::document().document_element() {
            let _ = root.set_attribute("data-layout", layout);
        }
    });
    // A sheet open: the page behind does not scroll.
    Effect::new(move |_| {
        let open = a.sheet.get().is_some();
        if let Some(root) = crate::util::document().document_element() {
            let _ = root.class_list().toggle_with_force("sheet-open", open);
        }
    });

    view! {
        <div class="shell">
            <Sidebar />
            <div class="main-col">
                <Toolbar />
                <PhoneBar />
                <main id="main" class="content">
                    {pages::all()}
                </main>
            </div>
            <TabBar />
            <Sheets />
            <span id="busy" class="busy" role="status">{move || app().busy.get()}</span>
        </div>
    }
}

/// The menu at the side (iPad and desktop).
#[component]
fn Sidebar() -> impl IntoView {
    let a = app();
    let mut groups: Vec<(&'static str, Vec<(&'static str, &'static str)>)> = Vec::new();
    for (id, key, group) in PAGES {
        match groups.last_mut() {
            Some((g, items)) if *g == group => items.push((id, key)),
            _ => groups.push((group, vec![(id, key)])),
        }
    }
    view! {
        <aside class="sidebar" aria-label=move || t("nav.aria")>
            <div class="brand" data-press="soft" on:click=on("nav", "overview")>
                <span class="brand-mark">{icon("shield")}</span>
                <span class="brand-text">
                    <b>"pq-mcp"</b>
                    <small>{move || t("tagline")}</small>
                </span>
            </div>
            <nav class="side-nav" data-indicator="">
                <span class="fx-pill" aria-hidden="true"></span>
                {groups
                    .into_iter()
                    .map(|(group, items)| {
                        view! {
                            <p class="side-group">{move || t(group)}</p>
                            {items
                                .into_iter()
                                .map(|(id, key)| {
                                    view! {
                                        <button
                                            type="button"
                                            class="side-item"
                                            data-nav=id
                                            aria-current=move || (a.page.get() == id).then_some("page")
                                            on:click=on("nav", id)
                                        >
                                            {icon(page_icon(id))}
                                            <span>{move || t(key)}</span>
                                        </button>
                                    }
                                })
                                .collect_view()}
                        }
                    })
                    .collect_view()}
            </nav>
            <p class="side-foot">{move || t("rail.foot")}</p>
        </aside>
    }
}

/// The transport as a segmented control.
#[component]
pub fn TransportControl() -> impl IntoView {
    let a = app();
    view! {
        <div class="segmented" role="radiogroup" aria-label=move || t("hdr.transport") data-indicator="">
            <span class="fx-pill" aria-hidden="true"></span>
            {["pq", "http", "stdio"]
                .into_iter()
                .map(|id| {
                    view! {
                        <button
                            type="button"
                            role="radio"
                            class="seg"
                            data-transport=id
                            aria-checked=move || if a.transport.get() == id { "true" } else { "false" }
                            title=move || t(&format!("opt.{id}"))
                            on:click=move |_| a.transport.set(id)
                        >
                            {if id == "pq" { Some(icon("lock")) } else { None }}
                            {id}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

/// How the selected transport protects traffic.
#[component]
pub fn ProtectionBadge(#[prop(optional)] id: Option<&'static str>) -> impl IntoView {
    let a = app();
    view! {
        <span
            id=id
            class=move || if a.transport.get() == "pq" { "protect protect-pq" } else { "protect protect-plain" }
        >
            <span class="protect-dot" aria-hidden="true"></span>
            {move || t(&format!("badge.{}", a.transport.get()))}
        </span>
    }
}

/// The wallet in use, as a menu.
#[component]
pub fn WalletPicker(id: &'static str) -> impl IntoView {
    let a = app();
    view! {
        <select
            id=id
            class="picker"
            aria-label=move || t("hdr.wallet")
            prop:value=move || a.wallet.get()
            on:change=move |ev| a.wallet.set(event_target_value(&ev))
        >
            {move || {
                let list = a.wallets.get();
                if list.is_empty() {
                    view! { <option value="">{t("none")}</option> }.into_any()
                } else {
                    list.iter()
                        .map(|w| {
                            let address = s(&w["address"]).to_string();
                            let label = s(&w["label"]).to_string();
                            let short = format!("{}…{}", &address[..address.len().min(6)], &address[address.len().saturating_sub(4)..]);
                            let selected = a.wallet.get_untracked() == address;
                            view! {
                                <option value=address.clone() selected=selected>
                                    {format!("{label} · {short}")}
                                </option>
                            }
                        })
                        .collect_view()
                        .into_any()
                }
            }}
        </select>
    }
}

#[component]
pub fn LanguagePicker(id: &'static str) -> impl IntoView {
    let a = app();
    view! {
        <select
            id=id
            class="picker"
            aria-label=move || t("hdr.language")
            on:change=move |ev| {
                if let Some(i) = i18n::LANGS.iter().position(|(code, _)| *code == event_target_value(&ev)) {
                    set_language(i, true);
                }
            }
        >
            {i18n::LANGS
                .iter()
                .enumerate()
                .map(|(i, (code, name))| {
                    view! { <option value=*code selected=move || a.lang.get() == i>{*name}</option> }
                })
                .collect_view()}
        </select>
    }
}

#[component]
pub fn ThemeButton() -> impl IntoView {
    let a = app();
    view! {
        <button
            type="button"
            id="theme-btn"
            class="icon-btn"
            data-action="theme"
            aria-label=move || t("hdr.theme")
            title=move || t("hdr.theme")
            on:click=on("theme", "")
        >
            {move || if a.theme.get() == "dark" { icon("moon").into_any() } else { icon("sun").into_any() }}
        </button>
    }
}

/// The toolbar above the pages on wide screens.
#[component]
fn Toolbar() -> impl IntoView {
    view! {
        <header class="toolbar">
            <div class="toolbar-row">
                <div class="brand top-only" data-press="soft" on:click=on("nav", "overview")>
                    <span class="brand-mark sm">{icon("shield")}</span>
                    <b class="brand-name">"pq-mcp"</b>
                </div>
                <TransportControl />
                <ProtectionBadge id="protection" />
                <span class="grow"></span>
                <label class="tool-chip">
                    {icon("wallets")}
                    <WalletPicker id="wallet" />
                </label>
                <label class="tool-chip">
                    {icon("globe")}
                    <LanguagePicker id="lang" />
                </label>
                <LayoutButton />
                <ThemeButton />
            </div>
            <TopNav />
        </header>
    }
}

/// Switches the menu between the side (vertical) and the top (horizontal).
#[component]
fn LayoutButton() -> impl IntoView {
    let a = app();
    let label = move || {
        t(if a.layout.get() == "top" {
            "hdr.layout.top"
        } else {
            "hdr.layout.side"
        })
    };
    view! {
        <button
            type="button"
            id="layout-btn"
            class="icon-btn layout-btn"
            aria-label=label
            title=label
            aria-pressed=move || if a.layout.get() == "top" { "true" } else { "false" }
            on:click=move |_| crate::actions::toggle_layout()
        >
            <span class="layout-icons">
                <span class="li side">{icon("layout-side")}</span>
                <span class="li top">{icon("layout-top")}</span>
            </span>
        </button>
    }
}

/// The menu along the top (wide screens, when chosen): every page in one row.
#[component]
fn TopNav() -> impl IntoView {
    let a = app();
    let mut last_group = "";
    view! {
        <nav class="topnav" aria-label=move || t("nav.aria") data-indicator="">
            <span class="fx-pill" aria-hidden="true"></span>
            {PAGES
                .into_iter()
                .map(|(id, key, group)| {
                    let divider = !last_group.is_empty() && last_group != group;
                    last_group = group;
                    view! {
                        {divider.then(|| view! { <i class="topnav-sep" aria-hidden="true"></i> })}
                        <button
                            type="button"
                            class="top-item"
                            data-top=id
                            aria-current=move || (a.page.get() == id).then_some("page")
                            on:click=on("nav", id)
                        >
                            {icon(page_icon(id))}
                            <span>{move || t(key)}</span>
                        </button>
                    }
                })
                .collect_view()}
        </nav>
    }
}

/// The phone's top bar: the brand, how the link is protected, settings.
#[component]
fn PhoneBar() -> impl IntoView {
    view! {
        <header class="phonebar">
            <span class="brand-mark sm">{icon("shield")}</span>
            <ProtectionBadge />
            <span class="grow"></span>
            <span class="phone-title" aria-hidden="true">{move || page_label(app().page.get())}</span>
            <button
                type="button"
                class="icon-btn"
                id="settings-btn"
                aria-label=move || t("sheet.settings")
                on:click=on("sheet", "settings")
            >
                {icon("settings")}
            </button>
        </header>
    }
}

/// The phone's tab bar.
#[component]
fn TabBar() -> impl IntoView {
    let a = app();
    view! {
        <nav class="tabbar" aria-label=move || t("nav.aria") data-indicator="">
            <span class="fx-pill" aria-hidden="true"></span>
            {TABS
                .into_iter()
                .map(|(tab, key, ic, members)| {
                    let current = move || members.contains(&a.page.get());
                    let press = move |_| {
                        if tab == "more" {
                            run("sheet", "pages".into());
                        } else {
                            run("nav", tab.into());
                        }
                    };
                    view! {
                        <button
                            type="button"
                            class="tab"
                            data-tab=tab
                            aria-current=move || current().then_some("page")
                            on:click=press
                        >
                            {icon(ic)}
                            <span>{move || t(key)}</span>
                        </button>
                    }
                })
                .collect_view()}
        </nav>
    }
}

/// Sheets that slide up from the bottom (phones; settings on any width).
#[component]
fn Sheets() -> impl IntoView {
    let a = app();
    let close = move |_| a.sheet.set(None);
    view! {
        <div class="scrim" data-open=move || a.sheet.get().is_some().then_some("1") on:click=close></div>
        <section
            class="sheet"
            id="sheet-settings"
            role="dialog"
            aria-modal="true"
            aria-label=move || t("sheet.settings")
            data-open=move || (a.sheet.get() == Some("settings")).then_some("1")
        >
            <div class="grabber" aria-hidden="true"></div>
            <div class="sheet-head">
                <h2>{move || t("sheet.settings")}</h2>
                <button type="button" class="btn btn-sm btn-quiet" on:click=close>{move || t("sheet.done")}</button>
            </div>
            <div class="sheet-group">
                <p class="side-group">{move || t("hdr.transport")}</p>
                <TransportControl />
                <ProtectionBadge />
            </div>
            <div class="sheet-group">
                <p class="side-group">{move || t("hdr.wallet")}</p>
                <WalletPicker id="wallet-m" />
            </div>
            <div class="sheet-group row2">
                <div>
                    <p class="side-group">{move || t("hdr.language")}</p>
                    <LanguagePicker id="lang-m" />
                </div>
                <div>
                    <p class="side-group">{move || t("hdr.theme")}</p>
                    <ThemeButton />
                </div>
            </div>
        </section>
        <section
            class="sheet"
            id="sheet-pages"
            role="dialog"
            aria-modal="true"
            aria-label=move || t("sheet.pages")
            data-open=move || (a.sheet.get() == Some("pages")).then_some("1")
        >
            <div class="grabber" aria-hidden="true"></div>
            <div class="sheet-head">
                <h2>{move || t("sheet.pages")}</h2>
                <button type="button" class="btn btn-sm btn-quiet" on:click=close>{move || t("sheet.done")}</button>
            </div>
            <div class="sheet-list">
                {PAGES
                    .into_iter()
                    .map(|(id, key, group)| {
                        view! {
                            <button
                                type="button"
                                class="sheet-row"
                                data-nav=id
                                aria-current=move || (a.page.get() == id).then_some("page")
                                on:click=on("nav", id)
                            >
                                <span class="sheet-icon">{icon(id)}</span>
                                <span class="sheet-text">
                                    <b>{move || t(key)}</b>
                                    <small>{move || t(group)}</small>
                                </span>
                                {icon("chevron")}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
        </section>
    }
}

/// The short name of a page, for the phone's collapsed title.
fn page_label(page: &str) -> String {
    crate::state::PAGES
        .iter()
        .find(|(id, _, _)| *id == page)
        .map(|(_, key, _)| t(key).to_string())
        .unwrap_or_default()
}
