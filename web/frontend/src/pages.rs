//! The twelve pages. Every page stays mounted; only the current one shows,
//! so the 3D stage and the frames keep their state between visits.

use leptos::prelude::*;
use serde_json::Value;

use crate::actions::{connect_commands, demo_title, verdict, CONFIRM_MS};
use crate::i18n;
use crate::shell::{TransportControl, WalletPicker};
use crate::state::{app, t, tf, Caption, Kind, Res};
use crate::ui::{icon, on, Act, Badge, Card, CopyRow, Field, Look, PageHead, ResLine};
use crate::util::{self, s};

pub fn all() -> impl IntoView {
    view! {
        <Page id="overview"><Overview /></Page>
        <Page id="connect"><Connect /></Page>
        <Page id="wallets"><Wallets /></Page>
        <Page id="sign"><Sign /></Page>
        <Page id="envelope"><Envelope /></Page>
        <Page id="crack"><Crack /></Page>
        <Page id="usecase"><UseCase /></Page>
        <Page id="why"><Why /></Page>
        <Page id="arch"><Arch /></Page>
        <Page id="docs"><Docs /></Page>
        <Page id="inspector"><Inspector /></Page>
        <Page id="selftest"><SelfTest /></Page>
    }
}

#[component]
fn Page(id: &'static str, children: Children) -> impl IntoView {
    let a = app();
    view! {
        <div
            id=format!("page-{id}")
            class=move || if a.page.get() == id { "page active" } else { "page" }
            hidden=move || a.page.get() != id
        >
            {children()}
        </div>
    }
}

// --------------------------------------------------------------- overview --

#[component]
fn Overview() -> impl IntoView {
    let a = app();
    let stats = [(3, "ov.st1"), (15, "ov.st2"), (8, "ov.st3"), (10, "ov.st4")];
    view! {
        <section class="hero" data-enter="">
            <div class="hero-orb" aria-hidden="true"></div>
            <p class="eyebrow">{move || t("ov.eyebrow")}</p>
            <h1 class="hero-title">{move || t("ov.title")}</h1>
            <p class="lead">{move || t("ov.lead")}</p>
            <div class="hero-actions">
                <button type="button" class="btn btn-primary btn-lg" on:click=on("nav", "connect")>
                    {move || t("ov.cta1")}
                </button>
                <button type="button" class="btn btn-plain btn-lg" on:click=on("nav", "crack")>
                    {icon("crack")}
                    <span>{move || t("ov.cta2")}</span>
                </button>
            </div>
            <div class="hero-links">
                <button type="button" class="link" on:click=on("nav", "why")>{move || t("ov.cta4")} " →"</button>
                <button type="button" class="link" on:click=on("nav", "arch")>{move || t("ov.cta3")} " →"</button>
            </div>
        </section>

        <div class="stats" data-enter="">
            {stats
                .into_iter()
                .map(|(n, key)| {
                    view! {
                        <div class="stat" data-sheen="">
                            <b data-count=n>{n}</b>
                            <span>{move || t(key)}</span>
                        </div>
                    }
                })
                .collect_view()}
        </div>

        <div class="grid-2">
            <Card title="ov.live" class="live">
                <div class="seg-row"><TransportControl /></div>
                {move || match (a.status.get(), a.status_error.get()) {
                    (Some(st), _) => status_table(&st).into_any(),
                    (None, Some(e)) => view! { <p class="dim">{e}</p> }.into_any(),
                    _ => view! { <div class="skeleton"></div><div class="skeleton short"></div> }.into_any(),
                }}
            </Card>
            <Card title="ov.info">
                <div class="row-actions">
                    <Act action="info" label="ov.info.btn" look=Look::Primary />
                    <Act action="chain-note" label="ov.chain.btn" />
                </div>
                <pre id="info" class="code" class:empty=move || a.info.get().is_empty()>{move || a.info.get()}</pre>
                <pre id="chain-note" class="code" class:empty=move || a.chain.get().is_empty()>{move || a.chain.get()}</pre>
            </Card>
        </div>

        <Card class="note">
            <div class="note-row">
                <span class="note-icon">{icon("shield")}</span>
                <p>{move || t("ov.note")}</p>
            </div>
        </Card>

        <Card>
            <div class="card-head">
                <h2 class="card-title">{move || t("y.title")}</h2>
                <button type="button" class="btn btn-sm btn-plain" on:click=on("nav", "why")>{move || t("y.open")}</button>
            </div>
            <p class="dim">{move || t("y.teaser")}</p>
            <DocFrame id="why-frame-home" file="post-quantum.html" page="overview" title="y.title" teaser=true />
        </Card>
    }
}

fn status_table(st: &Value) -> impl IntoView {
    let tr = st["transports"].clone();
    let data_dir = s(&st["data_dir"]).to_string();
    view! {
        <div id="status" class="transport-list">
            {["pq", "http", "stdio"]
                .into_iter()
                .map(|name| {
                    let row = tr[name].clone();
                    let pq = row["post_quantum"] == true;
                    let target = s(&row["target"]).to_string();
                    let fingerprint = s(&row["server_fingerprint"]).to_string();
                    view! {
                        <div class=if pq { "transport-row pq" } else { "transport-row" }>
                            <span class="transport-icon">{icon(if pq { "lock" } else { "globe" })}</span>
                            <span class="transport-main">
                                <b>{name}</b>
                                <small class="mono">{target}</small>
                                {pq.then(|| view! { <small class="mono dim">{move || tf("serverkey", &[&fingerprint])}</small> })}
                            </span>
                            {if pq {
                                view! { <Badge kind=Kind::Ok text=Signal::derive(|| t("badge.pq").to_string()) /> }.into_any()
                            } else {
                                view! { <Badge kind=Kind::Warn text=Signal::derive(|| t("badge.plain").to_string()) /> }.into_any()
                            }}
                        </div>
                    }
                })
                .collect_view()}
            <p class="dim small">{move || tf("datadir", &[&data_dir])}</p>
        </div>
    }
}

/// An embedded explainer, loaded the first time its page is shown, in the
/// current language and theme.
#[component]
fn DocFrame(
    id: &'static str,
    file: &'static str,
    page: &'static str,
    title: &'static str,
    #[prop(default = false)] teaser: bool,
) -> impl IntoView {
    let a = app();
    let seen = RwSignal::new(false);
    Effect::new(move |_| {
        if a.page.get() == page {
            seen.set(true);
        }
    });
    let src = move || {
        seen.get().then(|| {
            format!(
                "{file}?embed=1&theme={}#{}",
                a.theme.get(),
                i18n::LANGS[a.lang.get()].0
            )
        })
    };
    view! {
        <iframe
            id=id
            class=if teaser { "doc-frame teaser" } else { "doc-frame" }
            data-fit=(!teaser).then_some("")
            title=move || t(title)
            src=src
        ></iframe>
    }
}

// ---------------------------------------------------------------- connect --

#[component]
fn Connect() -> impl IntoView {
    let a = app();
    let cmds = Memo::new(move |_| a.status.get().map(|st| connect_commands(&st)));
    let add = Signal::derive(move || {
        cmds.get().map(|c| c.0).unwrap_or_else(|| {
            "claude mcp add --transport http pqmcp-web http://127.0.0.1:8787/mcp".into()
        })
    });
    let remove = Signal::derive(move || {
        cmds.get()
            .map(|c| c.1)
            .unwrap_or_else(|| "claude mcp remove pqmcp-web".into())
    });
    let remote = move || cmds.get().and_then(|c| c.2);
    let fixed = |text: &'static str| Signal::derive(move || text.to_string());
    let said = |key: &'static str| Signal::derive(move || t(key).to_string());
    view! {
        <PageHead eyebrow="grp.start" title="k.title" lead="k.lead" />
        <Card class="note"><p>{move || t("k.note")}</p></Card>
        <ol class="steps-list">
            <li data-enter="">
                <Step n=1 title="k.s1" detail="k.s1.d">
                    <CopyRow id="connect-cmd" text=add />
                    {move || remote().map(|port| view! { <p id="connect-remote" class="hint warn">{tf("k.remote", &[&port])}</p> })}
                    <div class="or"><span>{move || t("k.or")}</span></div>
                    <h3 class="sub">{move || t("k.alt.title")}</h3>
                    <p class="dim">{move || t("k.alt.d")}</p>
                    <CopyRow id="connect-local" text=fixed("make install") />
                </Step>
            </li>
            <li data-enter="">
                <Step n=2 title="k.s2" detail="k.s2.d">
                    <CopyRow id="connect-run" text=fixed("claude") />
                    <CopyRow id="connect-check" text=fixed("/mcp") prompt=true />
                </Step>
            </li>
            <li data-enter="">
                <Step n=3 title="k.s3" detail="k.s3.d">
                    <CopyRow id="pr1" text=said("k.p1") prompt=true />
                    <CopyRow id="pr2" text=said("k.p2") prompt=true />
                    <CopyRow id="pr3" text=said("k.p3") prompt=true />
                    <CopyRow id="pr4" text=said("k.p4") prompt=true />
                    <CopyRow id="pr5" text=said("k.p5") prompt=true />
                    <CopyRow id="pr6" text=said("k.p6") prompt=true />
                    <CopyRow id="pr7" text=said("k.p7") prompt=true />
                </Step>
            </li>
            <li data-enter="">
                <Step n=4 title="k.s4" detail="k.s4.d">
                    <CopyRow id="connect-remove" text=remove />
                </Step>
            </li>
        </ol>
    }
}

#[component]
fn Step(n: u32, title: &'static str, detail: &'static str, children: Children) -> impl IntoView {
    view! {
        <section class="card step-card" data-sheen="">
            <span class="step-n">{n}</span>
            <div class="step-body">
                <h2 class="card-title">{move || t(title)}</h2>
                <p class="dim">{move || t(detail)}</p>
                {children()}
            </div>
        </section>
    }
}

// ---------------------------------------------------------------- wallets --

#[component]
fn Wallets() -> impl IntoView {
    let a = app();
    let data_dir = move || {
        a.status
            .get()
            .map(|st| tf("w.in", &[s(&st["data_dir"])]))
            .unwrap_or_default()
    };
    view! {
        <PageHead eyebrow="grp.wallet" title="nav.wallets" />

        {move || {
            let address = a.wallet.get();
            let list = a.wallets.get();
            let w = list.iter().find(|w| s(&w["address"]) == address).cloned();
            w.map(|w| {
                let (head, tail) = util::address_parts(s(&w["address"]));
                let label = s(&w["label"]).to_string();
                let index = w["index"].as_u64().unwrap_or(0);
                view! {
                    <section class="wallet-card" data-enter="" data-sheen="">
                        <div class="wallet-glow" aria-hidden="true"></div>
                        <div class="wallet-top">
                            <span class="wallet-chip">"ML-DSA-87"</span>
                            <span class="wallet-index">{format!("#{index}")}</span>
                        </div>
                        <p class="wallet-label">{label}</p>
                        <p class="wallet-address mono">{head}<b>{tail}</b></p>
                        <div class="wallet-actions">
                            <button type="button" class="wa" on:click=on("nav", "sign")>{icon("sign")}<span>{move || t("nav.sign")}</span></button>
                            <button type="button" class="wa" on:click=on("nav", "envelope")>{icon("envelope")}<span>{move || t("nav.envelope")}</span></button>
                            <button type="button" class="wa" on:click=on("wallet-derive", &address)>{icon("wallets")}<span>{move || t("w.derive")}</span></button>
                            <button type="button" class="wa" on:click=on("wallet-export", &address)>{icon("lock")}<span>{move || t("w.export")}</span></button>
                        </div>
                    </section>
                }
            })
        }}

        <ResLine id="wallet-msg" res=a.wallet_msg />

        <Card>
            <div class="card-head">
                <h2 class="card-title">{move || t("w.list")} " " <small class="dim" id="data-dir">{data_dir}</small></h2>
                <Act action="wallet-refresh" label="w.refresh" small=true look=Look::Quiet />
            </div>
            <p class="dim small">{move || t("w.index.hint")}</p>
            <div id="wallets" class="wallet-list">
                {move || {
                    let list = a.wallets.get();
                    if list.is_empty() {
                        return view! { <p class="empty-state">{t("w.empty")}</p> }.into_any();
                    }
                    list.into_iter().map(wallet_row).collect_view().into_any()
                }}
            </div>
        </Card>

        <div class="grid-2">
            <Card title="w.create">
                <Field id="new-label" label="w.label" value=a.new_label placeholder="alice" />
                <Act action="wallet-create" label="w.create.btn" look=Look::Primary id="create-btn" />
            </Card>
            <Card title="w.import">
                <div class="field-wrap">
                    <label for="import-mnemonic" class="field-label">{move || t("w.import.words")}</label>
                    <textarea
                        id="import-mnemonic"
                        class=move || if a.import_masked.get() { "field mono masked" } else { "field mono" }
                        rows="2"
                        spellcheck="false"
                        autocomplete="off"
                        prop:value=move || a.import_mnemonic.get()
                        on:input=move |ev| a.import_mnemonic.set(event_target_value(&ev))
                    ></textarea>
                </div>
                <div class="row-actions">
                    <button
                        type="button"
                        id="import-toggle"
                        class="btn btn-sm btn-quiet"
                        aria-pressed=move || if a.import_masked.get() { "false" } else { "true" }
                        on:click=on("import-toggle", "")
                    >
                        {move || t(if a.import_masked.get() { "w.show" } else { "w.hide" })}
                    </button>
                    <Act action="mnemonic-random" label="w.random" small=true look=Look::Quiet />
                </div>
                <p class="dim small">{move || t("w.random.hint")}</p>
                <Field id="import-label" label="w.label" value=a.import_label />
                <Act action="wallet-import" label="w.import" />
                <ResLine id="import-msg" res=a.import_msg />
            </Card>
        </div>

        <Show when=move || a.mnemonic_shown.get()>
            <section id="mnemonic-box" class="card secret" data-enter="">
                <h2 class="card-title">{move || t("w.mnemonic")}</h2>
                <p class="hint warn">{move || t("w.mnemonic.warn")}</p>
                <textarea
                    id="mnemonic"
                    class=move || if a.mnemonic_masked.get() { "field mono masked" } else { "field mono" }
                    rows="3"
                    readonly
                    spellcheck="false"
                    prop:value=move || a.mnemonic.get()
                ></textarea>
                <div class="row-actions">
                    <button
                        type="button"
                        id="mnemonic-toggle"
                        class="btn btn-sm btn-plain"
                        aria-pressed=move || if a.mnemonic_masked.get() { "false" } else { "true" }
                        on:click=on("mnemonic-toggle", "")
                    >
                        {move || t(if a.mnemonic_masked.get() { "w.show" } else { "w.hide" })}
                    </button>
                    <button type="button" class="btn btn-sm btn-plain" on:click=on("mnemonic-copy", "")>
                        {move || app().copied.with(|c| match c {
                            Some((k, ok)) if k == "mnemonic" => t(if *ok { "copied" } else { "copy.fail" }),
                            _ => t("copy"),
                        })}
                    </button>
                    <button type="button" class="btn btn-sm btn-danger" on:click=on("mnemonic-clear", "")>{move || t("w.clear")}</button>
                </div>
            </section>
        </Show>
    }
}

fn wallet_row(w: Value) -> impl IntoView {
    let a = app();
    let address = s(&w["address"]).to_string();
    let label = s(&w["label"]).to_string();
    let index = w["index"].as_u64().unwrap_or(0);
    let created = util::local_time(s(&w["created_at"]));
    let (head, tail) = util::address_parts(&address);
    let addr = address.clone();
    let selected = move || a.wallet.get() == addr;
    let armed = Memo::new({
        let addr = address.clone();
        move |_| {
            a.armed
                .with(|x| x.as_ref().is_some_and(|(armed, _, _)| *armed == addr))
        }
    });
    let initial = label
        .chars()
        .next()
        .unwrap_or('w')
        .to_uppercase()
        .to_string();
    let hue = address
        .bytes()
        .skip(2)
        .take(6)
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32))
        % 360;
    let _ = CONFIRM_MS;
    view! {
        <div class=move || if selected() { "wallet-row selected" } else { "wallet-row" } data-address=address.clone()>
            <button type="button" class="wallet-pick" on:click=on("wallet-select", &address)>
                <span class="avatar" style=format!("--h:{hue}")>{initial}</span>
                <span class="wallet-main">
                    <b>{label}</b>
                    <small class="mono">{head}<em>{tail}</em></small>
                    <small class="dim">{format!("#{index} · {created}")}</small>
                </span>
            </button>
            <div class="wallet-row-actions">
                <button type="button" class="btn btn-sm btn-quiet" title=move || t("w.export") on:click=on("wallet-export", &address)>{move || t("w.export")}</button>
                <button
                    type="button"
                    class=move || if armed.get() { "btn btn-sm btn-danger armed" } else { "btn btn-sm btn-quiet del" }
                    data-action="wallet-delete"
                    data-arg=address.clone()
                    on:click=on("wallet-delete", &address)
                >
                    {move || t(if armed.get() { "w.delete.confirm" } else { "w.delete" })}
                </button>
            </div>
        </div>
    }
}

// ------------------------------------------------------------------- sign --

#[component]
fn Sign() -> impl IntoView {
    let a = app();
    view! {
        <PageHead eyebrow="grp.wallet" title="s.title" />
        <div class="grid-2 align-start">
            <Card title="s.step1">
                <div class="inline-picker">
                    <span class="field-label">{move || t("hdr.wallet")}</span>
                    <WalletPicker id="sign-wallet" />
                </div>
                <Field id="message" label="s.message" value=a.message rows=2 />
                <div class="row-actions">
                    <Act action="sign" label="s.sign.btn" look=Look::Primary id="sign-btn" />
                    <small id="sign-time" class="dim">
                        {move || a.sign_ms.get().map(|ms| tf("s.time", &[&format!("{ms:.1}")]))}
                    </small>
                </div>
                <ResLine id="sign-result" res=a.sign_msg />
            </Card>
            <Card title="s.step2">
                <p class="dim small">{move || t("s.hint")}</p>
                <Field id="v-message" label="s.message" value=a.v_message rows=2 />
                <Field id="v-address" label="s.address" value=a.v_address mono=true />
                <Field id="v-pubkey" label="s.pubkey" value=a.v_pubkey rows=3 mono=true />
                <Field id="v-signature" label="s.signature" value=a.v_signature rows=5 mono=true />
                <div class="row-actions wrap">
                    <Act action="verify" label="s.verify.btn" look=Look::Primary id="verify-btn" />
                    <Act action="tamper-message" label="s.tamper.msg" look=Look::Danger />
                    <Act action="tamper-signature" label="s.tamper.sig" look=Look::Danger />
                </div>
                <ResLine id="verify-result" res=a.verify_msg />
            </Card>
        </div>
    }
}

// --------------------------------------------------------------- envelope --

#[component]
fn Envelope() -> impl IntoView {
    let a = app();
    view! {
        <PageHead eyebrow="grp.wallet" title="e.title" lead="e.hint" />
        <div class="envelope-flow" data-enter="" aria-hidden="true">
            <span class="ef-node">"secp256k1"</span>
            <span class="ef-plus">"+"</span>
            <span class="ef-node">"ML-KEM-1024"</span>
            <span class="ef-line"></span>
            <span class="ef-node lock">{icon("lock")}</span>
        </div>
        <Card>
            <div class="inline-picker">
                <span class="field-label">{move || t("hdr.wallet")}</span>
                <WalletPicker id="env-wallet" />
            </div>
            <Field id="e-recipient" label="e.recipient" value=a.e_recipient mono=true />
            <div class="row-actions">
                <Act action="seal-second" label="e.second" small=true look=Look::Quiet />
            </div>
            <p class="dim small">{move || t("e.second.hint")}</p>
            <div class="grid-2 tight">
                <Field id="e-context" label="e.context" value=a.e_context />
                <Field id="e-secret" label="e.secret" value=a.e_secret />
            </div>
            <Act action="seal" label="e.seal" look=Look::Primary id="seal-btn" />
            <Field id="e-envelope" label="e.envelope" value=a.e_envelope rows=5 mono=true />
            <Act action="open" label="e.open" id="open-btn" />
            <ResLine id="envelope-result" res=a.envelope_msg />
        </Card>
    }
}

// ------------------------------------------------------------------ crack --

const DEMOS: [(&str, &str); 8] = [
    ("downgrade", "A8 · A1"),
    ("mitm", "A2 · A8"),
    ("replay", "A7"),
    ("tamper", "A4"),
    ("reorder", "A7"),
    ("canonical", "A8 · A10 · ABEL-001"),
    ("oversize", "ABEL-004"),
    ("classical", "A1 · A10"),
];

#[component]
fn Crack() -> impl IntoView {
    let a = app();
    let caption = move || match a.caption.get() {
        Caption::Key(k) => t(k).to_string(),
        Caption::Text(text) => text,
    };
    view! {
        <PageHead eyebrow="grp.security" title="c.title" lead="c.lead" />

        <section id="stage" class="stage" data-stage="" data-static=move || a.viz_static.get().then_some("1") data-enter="">
            <canvas id="viz" aria-hidden="true"></canvas>
            <div class="stage-still" aria-hidden="true">
                <span class="still-node client"></span>
                <span class="still-line"></span>
                <span class="still-node server"></span>
            </div>
            <span class="stage-tag l">{move || t("c.client")}</span>
            <span class="stage-tag r">{move || t("c.server")}</span>
            <span class="stage-tag m">{move || t("c.attacker")}</span>
            <div id="viz-caption" class="stage-caption" role="status">{caption}</div>
        </section>

        <div class="crack-bar" data-enter="">
            <div class="segmented small" role="radiogroup" aria-label=move || t("c.mode") data-indicator="">
                <span class="fx-pill" aria-hidden="true"></span>
                {[("live", "c.mode.live"), ("tool", "c.mode.tool")]
                    .into_iter()
                    .map(|(id, key)| view! {
                        <button
                            type="button"
                            role="radio"
                            class="seg"
                            id=format!("crack-mode-{id}")
                            aria-checked=move || if a.crack_mode.get() == id { "true" } else { "false" }
                            on:click=move |_| a.crack_mode.set(id)
                        >
                            {move || t(key)}
                        </button>
                    })
                    .collect_view()}
            </div>
            <Act action="crack" arg="all" label="c.all" look=Look::Primary id="crack-all" />
        </div>
        <ResLine id="crack-summary" res=a.crack_summary />

        <div class="demo-grid" data-enter="">
            {DEMOS
                .into_iter()
                .map(|(id, tag)| {
                    let result = move || a.demo_results.with(|r| r.iter().find(|(k, _, _)| k == id).map(|(_, e, d)| (*e, *d)));
                    let class = move || match result() {
                        None => "demo",
                        Some((false, _)) => "demo explained",
                        Some((true, true)) => "demo defended",
                        Some((true, false)) => "demo broken",
                    };
                    let state = move || match result() {
                        None => t("c.notrun"),
                        Some((false, _)) => t("c.explained"),
                        Some((true, true)) => t("c.defended"),
                        Some((true, false)) => t("c.notdefended"),
                    };
                    view! {
                        <button type="button" class=class data-demo=id data-sheen="" on:click=on("crack", id)>
                            <span class="demo-tag mono">{tag}</span>
                            <b>{move || t(&format!("d.{id}"))}</b>
                            <span class="demo-state"><i aria-hidden="true"></i>{state}</span>
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <p class="dim small">{move || t("c.note")}</p>

        <div id="crack-reports" class="reports">
            {move || a.reports.get().into_iter().enumerate().map(|(i, r)| report_card(i, r)).collect_view()}
        </div>

        <div class="grid-2">
            <Card title="c.asa.title">
                <p class="dim">{move || t("c.asa.lead")}</p>
                <Act action="advisory" label="c.asa.run" id="advisory-btn" />
            </Card>
            <Card title="c.table">
                <Act action="doc" arg="security" label="c.table.btn" />
            </Card>
        </div>
    }
}

fn report_card(index: usize, r: Value) -> impl IntoView {
    let a = app();
    let executed = r["executed"] == true;
    let (kind, verdict_key) = verdict(&r);
    let assumptions: Vec<String> = r["assumptions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect();
    let title = demo_title(&r);
    let meta = format!(
        "{} · {} · {} ms",
        assumptions.join(", "),
        s(&r["target"]),
        r["elapsed_ms"].as_u64().unwrap_or(0)
    );
    let attack = s(&r["attack"]).to_string();
    let lesson = s(&r["lesson"]).to_string();
    let data_verdict = match kind {
        Kind::Ok => "ok",
        Kind::Bad => "bad",
        _ => "warn",
    };
    let steps: Vec<Value> = r["steps"].as_array().cloned().unwrap_or_default();
    view! {
        <article class="report" data-verdict=data_verdict>
            <header class="report-head">
                <h3>{title}</h3>
                <Badge kind=kind text=Signal::derive(move || t(verdict_key).to_string()) />
            </header>
            <p class="dim small mono">{meta}</p>
            <p><b>{move || t("c.attack")}</b> " " {attack}</p>
            <ol class="report-steps">
                {steps
                    .into_iter()
                    .enumerate()
                    .map(|(j, st)| {
                        let class = match (executed, st["ok"] == true) {
                            (false, _) => "info",
                            (true, true) => "ok",
                            (true, false) => "bad",
                        };
                        let playing = move || a.playing.get() == Some((index, j));
                        let mark = match class {
                            "ok" => "✓",
                            "bad" => "✕",
                            _ => "i",
                        };
                        view! {
                            <li id=format!("step-{index}-{j}") class=move || if playing() { format!("{class} playing") } else { class.to_string() }>
                                <button type="button" class="step" on:click=on("viz-step", &format!("{index}:{j}"))>
                                    <span class="step-mark" aria-hidden="true">{mark}</span>
                                    <span class="step-text">
                                        <b>{s(&st["attempt"]).to_string()}</b>
                                        <span class="dim">"→ " {s(&st["observed"]).to_string()}</span>
                                    </span>
                                    <span class="sr-only">{move || t(match class { "ok" => "c.defended", "bad" => "c.notdefended", _ => "c.explained" })}</span>
                                </button>
                            </li>
                        }
                    })
                    .collect_view()}
            </ol>
            <p class="lesson"><b>{move || t("c.why")}</b> " " {lesson}</p>
        </article>
    }
}

// --------------------------------------------------------------- use case --

#[component]
fn UseCase() -> impl IntoView {
    let a = app();
    view! {
        <PageHead eyebrow="grp.security" title="u.title" />
        <Card>
            <p>{move || t("u.p1")}</p>
            <ol class="bullets">
                <li>{move || t("u.li1")}</li>
                <li>{move || t("u.li2")}</li>
            </ol>
            <p>{move || t("u.p2")}</p>
            <Field id="uc-statement" label="u.statement" value=a.uc_statement />
            <Act action="usecase" label="u.run" look=Look::Primary id="usecase-btn" />
            <ol id="usecase-steps" class="timeline">
                {move || {
                    a.uc_steps
                        .get()
                        .into_iter()
                        .map(|(ok, text)| view! {
                            <li class=if ok { "ok" } else { "bad" }>
                                <span class="tl-dot" aria-hidden="true">{if ok { "✓" } else { "✕" }}</span>
                                <span>{text}</span>
                            </li>
                        })
                        .collect_view()
                }}
            </ol>
        </Card>
    }
}

// ------------------------------------------------------------ why and arch --

#[component]
fn Why() -> impl IntoView {
    view! {
        <PageHead eyebrow="grp.learn" title="y.title" lead="y.lead" />
        <div class="frame-card" data-enter="">
            <DocFrame id="why-frame" file="post-quantum.html" page="why" title="y.title" />
        </div>
    }
}

#[component]
fn Arch() -> impl IntoView {
    view! {
        <PageHead eyebrow="grp.learn" title="a.title" lead="a.lead" />
        <div class="frame-card" data-enter="">
            <DocFrame id="arch-frame" file="architecture.html" page="arch" title="a.title" />
        </div>
    }
}

// ------------------------------------------------------------------- docs --

#[component]
fn Docs() -> impl IntoView {
    let a = app();
    let cards = [
        (
            "01 · SECURITY.md",
            "doc.c1",
            "doc.c1.d",
            "doc",
            "security",
            "doc.open",
        ),
        (
            "02 · crack_run",
            "doc.c2",
            "doc.c2.d",
            "nav",
            "crack",
            "doc.run",
        ),
        (
            "03 · SPEC.md §6, §8",
            "doc.c3",
            "doc.c3.d",
            "doc",
            "spec:6",
            "doc.open",
        ),
        (
            "04 · SPEC.md §10, §11",
            "doc.c4",
            "doc.c4.d",
            "doc",
            "spec:10",
            "doc.open",
        ),
        (
            "05 · WORKLOG.md",
            "doc.c5",
            "doc.c5.d",
            "doc",
            "worklog",
            "doc.open",
        ),
    ];
    let hint = move || match a.doc_hint.get() {
        Caption::Key(k) => t(k).to_string(),
        Caption::Text(text) => text,
    };
    view! {
        <PageHead eyebrow="grp.learn" title="doc.title" lead="doc.lead" />
        <div class="doc-grid" data-enter="">
            {cards
                .into_iter()
                .map(|(n, title, detail, action, arg, button)| view! {
                    <div class="doc-card" data-sheen="">
                        <span class="doc-n mono">{n}</span>
                        <b>{move || t(title)}</b>
                        <p>{move || t(detail)}</p>
                        <Act action=action arg=arg label=button small=true />
                    </div>
                })
                .collect_view()}
        </div>
        <p class="dim small" id="doc-hint">{hint}</p>
        <article id="doc-body" class="card prose" class:empty=move || a.doc_html.get().is_empty() inner_html=move || a.doc_html.get()></article>
    }
}

// -------------------------------------------------------------- inspector --

#[component]
fn Inspector() -> impl IntoView {
    let a = app();
    view! {
        <PageHead eyebrow="grp.tools" title="i.title" />
        <Card>
            <div class="row-actions wrap">
                <Act action="list" arg="tools/list" label="tools/list" small=true look=Look::Quiet />
                <Act action="list" arg="resources/list" label="resources/list" small=true look=Look::Quiet />
                <Act action="list" arg="resources/templates/list" label="resources/templates/list" small=true look=Look::Quiet />
                <Act action="list" arg="prompts/list" label="prompts/list" small=true look=Look::Quiet />
            </div>
            <div id="listing" class="listing">
                {move || a.listing_error.get().map(|e| view! { <p class="hint warn">{e}</p> })}
                {move || a.listing.get().map(|l| {
                    let kind = l.kind;
                    view! {
                        <div class="table-scroll">
                            <table>
                                <tbody>
                                    {l.rows.iter().map(|item| {
                                        let name = s(&item["name"]).to_string();
                                        let id = item["uri"].as_str().or(item["uriTemplate"].as_str()).unwrap_or(&name).to_string();
                                        let desc = item["description"].as_str().or(item["title"].as_str()).unwrap_or_default().to_string();
                                        let button = match kind {
                                            "tools" => Some(("pick-tool", name.clone(), "i.fill")),
                                            "resources" => Some(("pick-resource", id.clone(), "i.read")),
                                            "prompts" => Some(("pick-prompt", name.clone(), "i.fill")),
                                            _ => None,
                                        };
                                        view! {
                                            <tr>
                                                <td class="mono">{id}</td>
                                                <td>{desc}</td>
                                                <td>{button.map(|(action, arg, label)| view! {
                                                    <button type="button" class="btn btn-sm btn-quiet" on:click=on(action, &arg)>{move || t(label)}</button>
                                                })}</td>
                                            </tr>
                                        }
                                    }).collect_view()}
                                </tbody>
                            </table>
                        </div>
                        {l.next.map(|n| view! { <p class="dim small">"nextCursor: " {n}</p> })}
                    }
                })}
            </div>
        </Card>
        <Card title="i.raw">
            <div class="grid-2 tight">
                <Field id="raw-method" label="i.method" value=a.raw_method mono=true />
                <Field id="raw-params" label="i.params" value=a.raw_params rows=3 mono=true />
            </div>
            <Act action="raw" label="i.send" look=Look::Primary id="raw-btn" />
            <p class="field-label">{move || t("i.response")}</p>
            <pre id="raw-out" class="code">{move || a.raw_out.get()}</pre>
            <p class="field-label">{move || t("i.notes")}</p>
            <pre id="raw-notes" class="code">{move || a.raw_notes.get()}</pre>
        </Card>
    }
}

// --------------------------------------------------------------- selftest --

#[component]
fn SelfTest() -> impl IntoView {
    let a = app();
    view! {
        <PageHead eyebrow="grp.tools" title="t.title" />
        <Card>
            <p class="dim">{move || t("t.hint")}</p>
            <Act action="selftest" label="t.run" look=Look::Primary id="selftest-btn" />
            <ResLine id="selftest-summary" res=a.selftest_summary />
            <ul id="selftest-list" class="check-list">
                {move || a.checks.get().into_iter().map(|c| {
                    let pass = c["pass"] == true;
                    view! {
                        <li class=if pass { "ok" } else { "bad" }>
                            <span class="tl-dot" aria-hidden="true">{if pass { "✓" } else { "✕" }}</span>
                            <span class="check-text">
                                <b>{s(&c["name"]).to_string()}</b>
                                <span class="sr-only">{move || t(if pass { "t.pass" } else { "t.fail" })}</span>
                                <small class="dim">{s(&c["detail"]).to_string()}</small>
                            </span>
                        </li>
                    }
                }).collect_view()}
            </ul>
        </Card>
    }
}

#[allow(dead_code)]
fn res_text(r: &Res) -> &str {
    &r.text
}
