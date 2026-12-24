use super::{Html, Locale, Query, Scope, WebUser, html, pickers::Pickers, view};
use crate::search::{Bounds, Key, Rule};

pub(super) fn title(l: Locale, s: Scope) -> String {
    l.text(&format!("search-scope-{}", s.key()))
}
pub(super) fn icon(s: Scope) -> Html {
    view::icon(match s {
        Scope::All => "search",
        Scope::People => "profile",
        Scope::Posts => "post-collection",
        Scope::Groups => "group",
        Scope::Videos => "video",
        Scope::Tags => "hashtag",
        Scope::Audio => "music",
        Scope::Collections => "collections",
        Scope::Apps => "apps",
        Scope::Events => "calendar",
        Scope::Servers => "community",
        Scope::Settings => "settings",
    })
}
fn choice(l: Locale, v: &str) -> String {
    l.text(&format!("search-choice-{v}"))
}
fn key_label(l: Locale, k: Key) -> String {
    l.text(&format!("search-key-{}", k.name()))
}

fn tab(q: &Query, scope: Scope, l: Locale, menu: bool) -> Html {
    let dest = q.switch(scope);
    let mut url = dest.path();
    if q.rules.len() != dest.rules.len() {
        url = q.path();
        url.push(if url.contains('?') { '&' } else { '?' });
        url.push_str("switch=");
        url.push_str(scope.key());
    }
    html! {a href=(url) data-search-link data-search-scope=(scope.key()) aria-current=[(scope==q.scope).then_some("page")] {
        @if menu {(icon(scope))} (title(l,scope))
    }}
}

fn tabs(q: &Query, l: Locale, signed: bool) -> Html {
    let scopes = Scope::ALL
        .into_iter()
        .filter(|s| signed || s.anonymous())
        .collect::<Vec<_>>();
    let mut direct = vec![Scope::All, Scope::People, Scope::Posts, Scope::Groups];
    if signed {
        direct.push(Scope::Videos);
    } else {
        direct.retain(|scope| *scope != Scope::Posts);
        direct.push(Scope::Tags);
    }
    if !direct.contains(&q.scope) {
        direct.pop();
        direct.push(q.scope);
    }
    html! {
        nav.find-tabs data-core-tabs[matches!(q.scope,Scope::All|Scope::People|Scope::Posts)] aria-label=(l.text("search-scope")) {
            @for &s in &direct {
                @if s==q.scope || s==Scope::All{(tab(q,s,l,false))}
                @else {span.find-tabs__extra {(tab(q,s,l,false))}}
            }
            details.find-menu data-search-menu {
                summary {(l.text("search-more"))(view::icon("chevron"))}
                div.find-menu__items{
                    @for &s in &scopes {
                        @if s!=q.scope && s!=Scope::All{
                            @if direct.contains(&s) {span.find-menu__narrow {(tab(q,s,l,true))}}
                            @else {(tab(q,s,l,true))}
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn csrf(user: Option<&WebUser>) -> Html {
    html! {@if let Some(u)=user {input type="hidden" name="csrf" value=(u.csrf);}}
}

pub(super) fn rule_label(l: Locale, scope: Scope, rule: &Rule, pickers: &Pickers) -> String {
    if rule.key == Key::Notes {
        return key_label(l, Key::Notes);
    }
    let value = if !rule.key.choices(scope).is_empty() {
        choice(l, &rule.value)
    } else if let Some((_, label)) = pickers
        .options(rule.key)
        .and_then(|items| items.iter().find(|(key, _)| key == &rule.value))
    {
        pickers.option_label(l, rule.key, &rule.value, label)
    } else {
        pickers.label(rule.key, &rule.value)
    };
    let value = if rule.key.numeric() {
        if let Some(n) = value.strip_prefix("..") {
            format!("≤ {n}")
        } else if let Some(n) = value.strip_suffix("..") {
            format!("≥ {n}")
        } else {
            value.replace("..", "–")
        }
    } else {
        value
    };
    let name = key_label(l, rule.key);
    let negative = if rule.exclude { "− " } else { "" };
    format!("{negative}{name} · {value}")
}

fn chips(l: Locale, q: &Query, pickers: &Pickers) -> Html {
    let mut clear = q.clone();
    clear.rules.clear();
    html! {
        @if !q.rules.is_empty(){
            div.find-chips{
                @for (n,rule) in q.rules.iter().enumerate(){
                    @let mut next=q.clone();
                    @let _=next.rules.remove(n);
                    @let label=rule_label(l,q.scope,rule,pickers);
                    a.find-chip href=(next.path()) data-search-link {
                        span.visually-hidden{(l.text("search-remove")) " "}
                        (label) span aria-hidden="true" {"×"}
                    }
                }
                a.find-clear href=(clear.path()) data-search-link {(l.text("search-clear"))}
            }
        }
    }
}

fn range(l: Locale, k: Key, label: &str, bounds: Option<Bounds>) -> Html {
    let raw = [bounds.and_then(|b| b.min), bounds.and_then(|b| b.max)];
    let duration = k == Key::Duration;
    let unit = if duration && raw.iter().flatten().all(|n| n % 60. == 0.) {
        "m"
    } else {
        "s"
    };
    let step = if duration { "any" } else { "1" };
    html! {
        fieldset.find-range {
            legend {(label)}
            div.find-range__inputs{
                @for (side, bound) in ["min","max"].into_iter().zip(raw) {
                    label.find-field {
                        small {(l.text(&format!("search-range-{side}")))}
                        input name=(format!("{side}.{}",k.name())) type="number" min="0" step=(step)
                            value=[bound.map(|v| (if unit=="m"{v/60.}else{v}).to_string())];
                    }
                }
                @if duration{
                    label.find-field{
                        small {(l.text("search-unit"))}
                        select name="unit.duration"{
                            @for u in ["s","m","h"]{
                                option value=(u) selected[u==unit] {(l.text(&format!("search-unit-{u}")))}
                            }
                        }
                    }
                }
            }
        }
    }
}

fn field(q: &Query, l: Locale, k: Key, staff: bool, pickers: &Pickers, exclude: bool) -> Html {
    let options = pickers.options(k);
    let mut values = q
        .rules
        .iter()
        .filter(|r| r.key == k && r.exclude == exclude)
        .map(|r| pickers.label(k, &r.value));
    let joined = if k.repeatable() && k.choices(q.scope).is_empty() {
        values.collect::<Vec<_>>().join(", ")
    } else {
        values.next().unwrap_or_default()
    };
    let value = joined.as_str();
    if options.is_some_and(<[_]>::is_empty) && value.is_empty() {
        return Html::default();
    }
    let choices = k.choices(q.scope);
    let sign = if exclude { "-" } else { "" };
    let name = format!("f.{sign}{}", k.name());
    let label = match (q.scope, k) {
        (Scope::Videos, Key::From) => l.text("search-published-by"),
        (Scope::Events, Key::From) => l.text("search-event-host"),
        (Scope::Groups, Key::Language) => l.text("search-group-language"),
        (Scope::Groups, Key::Tag) => l.text("search-group-tag"),
        (Scope::Servers, Key::Members) => l.text("search-known-people"),
        (Scope::Apps, Key::Size) => l.text("search-filter-bytes"),
        (Scope::Collections, Key::Size) => l.text("search-filter-size"),
        _ => key_label(l, k),
    };
    if k.numeric() {
        let bounds = Bounds::parse(value, k == Key::Duration);
        // Keep strict typed comparisons strict when resubmitting the form.
        if value.is_empty() || bounds.is_some_and(|v| !v.strict) {
            return range(l, k, &label, bounds);
        }
    }
    let placeholder = match k {
        Key::From | Key::Owner | Key::Channel | Key::Mentions => "@name@example.org",
        Key::Group => "!name@example.org",
        Key::Language => "en, ru",
        Key::Domain | Key::Server => "example.org",
        Key::Url => "https://…",
        Key::Captions => "en",
        Key::Tag | Key::Featured | Key::AnyTag => "#rust, #music",
        Key::Related => "#rust",
        Key::Duration => "5m..20m",
        Key::Year => "1990..1999",
        Key::Height => ">=1080",
        _ if k.numeric() => ">=10",
        _ => "",
    };
    if matches!(
        k,
        Key::From | Key::Owner | Key::Channel | Key::Group | Key::Mentions
    ) {
        let scope = match k {
            Key::Group => Scope::Groups,
            Key::Channel => Scope::Videos,
            _ => Scope::People,
        };
        return html! {
            div.find-actor{
                label.find-field{
                    span{@if exclude{span.visually-hidden{(l.text("search-filter-exclude"))" "}}(label)}
                    input type="text" name=(name) value=(value) placeholder=(placeholder) data-complete=(scope.key()) autocomplete="off" maxlength="512";
                }
                div.find-suggestions role="listbox" id=(format!("suggest-{sign}{}",k.name())) aria-label=(title(l,scope)) hidden {}
            }
        };
    }
    html! {
        label.find-field {
            span {@if exclude{span.visually-hidden{(l.text("search-filter-exclude"))" "}}(label)}
            @if !choices.is_empty() || options.is_some(){
                select name=(name){
                    option value="" selected[value.is_empty()] {(l.text("search-any"))}
                    @for &v in choices {
                        @if v!="admin" || staff {
                            option value=(v) selected[v==value] {(choice(l,v))}
                        }
                    }
                    @if let Some(items)=options{
                        @if !value.is_empty() && !items.iter().any(|(key,_)|key==value){
                            option value=(value) selected {(value)}
                        }
                        @for (key,label) in items{
                            option value=(key) selected[value==key]{(pickers.option_label(l,k,key,label))}
                        }
                    }
                }
            } @else {
                input type=(if k.is_date(){"date"}else{"text"}) name=(name) value=(value)
                    autocomplete="off" maxlength=(if k==Key::Url{4096}else{512}) placeholder=(placeholder);
                @if k.numeric(){small{(l.text(if k==Key::Duration{"search-time-hint"}else{"search-range-hint"}))}}
                @if k==Key::Related{small{(l.text("search-related-hint"))}}
                @if k==Key::Captions{small{(l.text("search-caption-hint"))}}
                @if k==Key::Notes{small{(l.text("search-notes-private"))}}
                @if k==Key::Tag && !exclude && q.scope==Scope::Posts{small{(l.text("search-filter-tags"))}}
                @if k==Key::Language||k==Key::AnyTag{small{(l.text("search-filter-list"))}}
            }
        }
    }
}

fn group(key: Key) -> &'static str {
    match key {
        Key::Since | Key::Until | Key::Within | Key::Active | Key::Watch | Key::Played => "date",
        Key::Owner
        | Key::Feed
        | Key::Group
        | Key::Relationship
        | Key::From
        | Key::Mentions
        | Key::Collection
        | Key::Folder
        | Key::Channel => "people",
        Key::Origin
        | Key::Server
        | Key::Visibility
        | Key::Sensitive
        | Key::Source
        | Key::Access
        | Key::Explicit => "visibility",
        Key::Field
        | Key::Bio
        | Key::Notes
        | Key::Tag
        | Key::AnyTag
        | Key::Featured
        | Key::Language
        | Key::Title
        | Key::Domain
        | Key::Url
        | Key::Length
        | Key::Words => "text",
        Key::Has
        | Key::Is
        | Key::Captions
        | Key::Height
        | Key::Category
        | Key::Licence
        | Key::Duration
        | Key::Known
        | Key::Quality
        | Key::Download
        | Key::Format => "media",
        Key::Replies | Key::Likes | Key::Boosts | Key::Members => "social",
        _ => "more",
    }
}

fn filters(q: &Query, l: Locale, user: &WebUser, pickers: &Pickers) -> Html {
    let staff = super::settings::staff_access(user);
    let fields = q.scope.fields();
    let count = match q.scope {
        Scope::People | Scope::Groups | Scope::Servers | Scope::Events => 3,
        _ => 4,
    };
    let (primary, secondary) = fields.split_at(fields.len().min(count));
    let exclude = fields
        .iter()
        .copied()
        .filter(|k| k.excludable())
        .collect::<Vec<_>>();
    let displayed = |r: &Rule| {
        if r.exclude {
            exclude.contains(&r.key)
        } else {
            fields.contains(&r.key)
        }
    };
    let groups = [
        "date",
        "text",
        "people",
        "media",
        "social",
        "visibility",
        "more",
    ]
    .map(|name| {
        let keys = secondary
            .iter()
            .copied()
            .filter(|&k| {
                group(k) == name
                    && (pickers.options(k).is_none_or(|items| !items.is_empty()) || q.has(k))
            })
            .collect::<Vec<_>>();
        (name, keys)
    });
    html! {
        details.find-filters{
            summary{
                (view::icon("filters")) (l.text("search-filters"))
                @if !q.rules.is_empty(){span.find-count {(q.rules.len())}}
            }
            div.find-filters__panel{
                div.find-fields{
                    @for &key in primary {(field(q,l,key,staff,pickers,false))}
                }
                @for (name,keys) in &groups{
                    @if !keys.is_empty(){
                        @let active=q.rules.iter().any(|r|!r.exclude && keys.contains(&r.key));
                        details.find-advanced open[active]{
                            summary{(l.text(&format!("search-filter-{name}")))}
                            div.find-fields{@for &key in keys{(field(q,l,key,staff,pickers,false))}}
                        }
                    }
                }
                @if !exclude.is_empty(){
                    details.find-advanced open[q.rules.iter().any(|r|r.exclude)]{
                        summary{(l.text("search-filter-exclude"))}
                        div.find-fields{@for &key in &exclude{(field(q,l,key,staff,pickers,true))}}
                    }
                }
                @for (n,r) in q.rules.iter().enumerate(){
                    @if !displayed(r) || (!r.key.choices(q.scope).is_empty() && q.rules[..n].iter().any(|x|x.key==r.key && x.exclude==r.exclude)){
                        input type="hidden" name="rule" value=(r.syntax());
                    }
                }
                @if q.scope==Scope::Posts{
                    label.find-option{input type="checkbox" name="view" value="full" checked[q.full];(l.text("search-full"))}
                }
                @if matches!(q.scope,Scope::All|Scope::People|Scope::Groups|Scope::Posts|Scope::Videos|Scope::Audio){
                    label.find-option {
                        input type="hidden" name="personal" value="0";
                        input type="checkbox" name="personal" value="1" checked[q.personal];
                        (l.text("search-personal"))
                    }
                }
                div.find-actions{
                    button type="submit"{(l.text("search-apply"))}
                    button.button--quiet type="button" data-search-cancel hidden{(l.text("filters-cancel"))}
                    noscript {a href=(if q.has(Key::Notes){"/search?scope=people".into()}else{q.path()}){(l.text("filters-cancel"))}}
                }
            }
        }
    }
}

fn settings_tabs(q: &Query, l: Locale) -> Html {
    html! {
        nav.find-chips aria-label=(l.text("search-scope-settings")){
            @for (kind, title) in [("mine", "search-my-settings"), ("admin", "staff-administration")] {
                @let selected = q.kind()==Some(kind);
                @let next=Query { rules: if selected { vec![] } else { vec![Rule {key:Key::Kind,value:kind.into(),exclude:false}] }, ..q.clone() };
                a.find-chip href=(next.path()) data-search-link data-search-setting-kind=(if selected{""}else{kind}) aria-current=[selected.then_some("true")]{
                    (l.text(title)) @if selected {span aria-hidden="true"{"×"}}
                }
            }
        }
    }
}

pub(super) fn bar(
    q: &Query,
    l: Locale,
    user: Option<&WebUser>,
    pickers: &Pickers,
    allow_save: bool,
    saved: Option<&super::saved::Saved>,
) -> Html {
    let placeholder = if user.is_none() && q.scope == Scope::All {
        l.text("page-search-placeholder")
    } else if q.scope == Scope::All {
        l.text("search-input")
    } else {
        title(l, q.scope)
    };
    let show_tabs = !q.is_empty() || q.scope != Scope::All;
    html! {
        header.find-header {
            h1.visually-hidden {(l.text("page-search"))}
            form.search.find-form method="post" action="/search" role="search" data-search-form {
                (csrf(user))
                input type="hidden" name="scope" value=(q.scope.key());
                div.find-bar{
                    label.visually-hidden for="search-q"{(l.text("page-search"))}
                    div.find-input {
                        (view::icon("search"))
                        input id="search-q" type="search" name="q" value=(q.text) maxlength="4096"
                            autocomplete="off" placeholder=(placeholder) autofocus[q.is_empty()];
                    }
                    button type="submit" {(l.text("page-search"))}
                    div.find-suggestions id="search-suggestions" role="listbox" aria-label=(l.text("search-suggestions-list")) hidden {}
                }
                p.find-lookup role="status" hidden{(l.text("search-checking-address"))}
                @if show_tabs && !q.has(Key::Notes){(tabs(q,l,user.is_some()))}
                @if let Some(user)=user {
                    @if q.has(Key::Notes){
                        div.find-chips{
                            span.find-chip{(l.text("search-notes-match"))}
                            a.find-clear href="/search?scope=people" data-search-link{(l.text("search-clear"))}
                        }
                    }@else if q.scope==Scope::Settings && !q.has(Key::Area) && super::settings::staff_access(user){
                        (settings_tabs(q,l))
                    }@else{(chips(l,q,pickers))}
                    div.find-tools{
                        (filters(q,l,user,pickers))
                        @if !show_tabs {small.find-hint{(l.text("search-local-hint"))}}
                        @if allow_save{(super::saved::tool(q,l,saved))}
                        @if q.scope.sorts().len()>1{
                            label.find-sort {
                                span.visually-hidden {(l.text("search-sort"))}
                                select name="sort" data-search-sort {
                                    @for &v in q.scope.sorts(){
                                        option value=(v) selected[q.sort==v]{(l.text(&format!("search-sort-{v}")))}
                                    }
                                }
                            }
                            button.button--quiet.find-sort-submit type="submit"{(l.text("search-apply"))}
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn start(l: Locale, user: Option<&WebUser>) -> Html {
    let staff = user.is_some_and(super::settings::staff_access);
    html! {
        section.find-start{
            h2 {(l.text("search-scope"))}
            div.find-grid{
                @for s in Scope::ALL.into_iter().skip(1).filter(|s|user.is_some()||s.anonymous()) {
                    @let hint=if s==Scope::Settings && staff{"staff"}else{s.key()};
                    a.find-scope href=(format!("/search?scope={}",s.key())) data-search-link data-search-scope=(s.key()){
                        span.find-glyph {(icon(s))}
                        span.find-scope__text{
                            strong {(title(l,s))}
                            small {(l.text(&format!("search-hint-{hint}")))}
                        }
                    }
                }
            }
        }
        @if user.is_some() {
            section.find-examples {
                h2 {(l.text("search-examples"))}
                @for (label,example) in [
                    ("mine","from:me has:image".to_owned()),
                    ("following","type:person in:following".to_owned()),
                    ("events","type:event when:upcoming sort:upcoming".to_owned()),
                    ("settings",format!("type:setting {}",l.plain("search-example-words"))),
                ] {
                    a href=(format!("/search?{}",serde_urlencoded::to_string([("q",&example)]).unwrap_or_default())) data-search-link{
                        (view::icon("search"))
                        span {(l.text(&format!("search-example-{label}")))}
                        code {(example)}
                    }
                }
            }
        }
    }
}

pub(super) fn tips(
    q: &Query,
    l: Locale,
    user: Option<&WebUser>,
    open: bool,
    suggestions: bool,
) -> Html {
    html! {
        @if user.is_some(){
            details.search-operators.find-tips open[open]{
                summary {(l.text(if q.is_empty(){"search-tips"}else{"search-edit"}))}
                @if !q.is_empty(){
                    form.search method="post" action="/search" data-search-form {
                        (csrf(user))
                        label {
                            span.visually-hidden {(l.text("search-edit"))}
                            input type="search" name="q" value=(q.advanced()) autocomplete="off" maxlength="4096";
                        }
                        input type="hidden" name="personal" value=(if q.personal{"1"}else{"0"});
                        @if q.full{input type="hidden" name="view" value="full";}
                        button type="submit" {(l.text("page-search"))}
                    }
                }
                div.find-preferences{
                    noscript{p{(l.text("search-device-only"))}}
                    label.find-option id=(super::anchor("search_shortcut")){
                        input type="checkbox" data-search-pref="shortcut" disabled;
                        (l.text("search-shortcut"))
                    }
                    @if suggestions{
                        label.find-option id=(super::anchor("search_suggestions")){
                            input type="checkbox" data-search-pref="suggest" disabled;
                            (l.text("search-suggestions"))
                        }
                    }
                    label.find-option id=(super::anchor("search_history")){
                        input type="checkbox" data-history-enable disabled;
                        (l.text("search-history-enable"))
                    }
                    small{(l.text("search-history-off"))}
                }
                p {(l.text("search-help"))}
                p {(l.text("search-help-address"))}
                p {(l.text("search-operators-help"))}
                p {(l.text("search-groups-help")) " " code {"(rust OR wasm) release -nightly"}}
                p { code {"from:me has:media"} " · " code {"in:library is:reply"} " · " code {"language:en -has:poll"} }
                p { code {"from:@name@example.org"} " · " code {"after:2025-01-01 before:2026-01-01"} }
                @if q.scope!=Scope::All{
                    dl.find-operators{
                        @for &key in q.scope.fields(){
                            dt{code{(key.name()) ":"}}
                            dd{(key_label(l,key)) " "
                                @for &value in key.choices(q.scope){
                                    @if value!="admin" || user.is_some_and(super::settings::staff_access) {code{(value)} " "}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
