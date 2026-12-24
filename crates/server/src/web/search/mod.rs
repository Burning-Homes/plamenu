//! First-party Search page, including the localized settings directory.
mod basic;
mod destinations;
mod saved;
mod settings;
pub(super) use saved::manage;
mod suggest;
pub(super) use suggest::suggestions;

use settings::Section;

pub(super) fn anchor(name: &str) -> String {
    format!("setting-{}", name.replace(['_', ':', '.'], "-"))
}

mod cards;
mod context;
pub(super) use context::Context;
mod controls;
mod pickers;

use super::{
    i18n::Locale,
    layout, pages,
    session::{self, MaybeWebUser, WebUser},
    view,
};
use crate::{
    AppState,
    error::ApiError,
    search::{Key, Page, Plan, Problem, Query, Rule, Scope},
};
use axum::{
    body::Bytes,
    extract::{RawQuery, State},
    http::header,
    response::{IntoResponse, Redirect, Response},
};
use fluent_bundle::FluentArgs;
use maud::{Html, html};
use pickers::Pickers;

type Pairs = Vec<(String, String)>;

fn field<'a>(pairs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    super::settings::field(pairs, name)
}

fn private(response: Html) -> Response {
    (
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::VARY, "Cookie, Accept-Language"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        response,
    )
        .into_response()
}

fn problem(l: Locale, error: Problem) -> String {
    l.text(match error {
        Problem::TooLong => "search-problem-toolong",
        Problem::Invalid => "search-problem-invalid",
        Problem::Operator => "search-problem-operator",
        Problem::Grouping => "search-problem-grouping",
        Problem::Conflict => "search-problem-conflict",
        Problem::Date => "search-problem-date",
        Problem::Range => "search-problem-range",
        Problem::Sort => "search-problem-sort",
        Problem::Reference => "search-problem-reference",
    })
}

pub(super) async fn page(
    State(state): State<AppState>,
    MaybeWebUser(session): MaybeWebUser,
    locale: Locale,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    let pairs = serde_urlencoded::from_str(raw.as_deref().unwrap_or_default()).unwrap_or_default();
    Box::pin(show(&state, session, locale, pairs, false)).await
}

pub(super) async fn submit(
    State(state): State<AppState>,
    MaybeWebUser(session): MaybeWebUser,
    locale: Locale,
    raw: Bytes,
) -> Result<Response, ApiError> {
    let pairs = super::settings::form_pairs(&raw).map_err(ApiError::BadRequest)?;
    if session
        .as_ref()
        .is_some_and(|u| !u.csrf_ok(field(&pairs, "csrf").unwrap_or_default()))
    {
        return Ok(session::csrf_rejection());
    }
    Box::pin(show(&state, session, locale, pairs, true)).await
}

/// Match whole parameter names, including inside a quoted operator or URL
/// fragment. Keep the decoded text local to this check, never a redirect.
fn sensitive_link(raw: &str) -> bool {
    if !raw.contains(['/', '=', '%', '@']) {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    let decoded = percent_encoding::percent_decode_str(&lower)
        .decode_utf8_lossy()
        .to_ascii_lowercase();
    decoded.split_whitespace().any(|word| {
        let path = word.split(['?', '#']).next().unwrap_or("");
        let webxdc = path
            .split_once("/webxdc/")
            .is_some_and(|(_, rest)| rest != "library" && !rest.starts_with("library/catalog/"));
        let private_path = [
            "/music/share",
            "/invite/",
            "/invites/",
            "/oauth/",
            "/password/",
            "/password-reset/",
            "/reset_password/",
            "/confirmation/",
        ]
        .iter()
        .any(|prefix| path.contains(prefix));
        let parameter = word.split(['?', '&', '#', ';']).any(|item| {
            item.split_once('=').is_some_and(|(key, _)| {
                matches!(
                    key.trim_start_matches('"'),
                    "auth"
                        | "code"
                        | "key"
                        | "sig"
                        | "password"
                        | "access_token"
                        | "token"
                        | "secret"
                        | "signature"
                        | "invite"
                        | "session"
                        | "authkey"
                ) || key.starts_with("x-amz-")
                    || key.ends_with("_token")
                    || key.ends_with("_secret")
            })
        });
        let credentials = word.split_once("://").is_some_and(|(_, rest)| {
            rest.split(['/', '?', '#'])
                .next()
                .is_some_and(|origin| origin.contains('@'))
        });
        webxdc || private_path || parameter || credentials
    })
}

fn protected(l: Locale, user: Option<&WebUser>, raw: &str, state: &AppState) -> Html {
    let url = url::Url::parse(raw).ok().filter(|u| {
        matches!(u.scheme(), "http" | "https") && u.username().is_empty() && u.password().is_none()
    });
    html! {
        p.find-message{(l.text("search-private-link"))}
        @if let (Some(url),Some(user))=(url,user){
            @if url.path().starts_with("/webxdc/") && url.host_str().is_some_and(|h|state.config.is_local_domain(h))
                && let Some(id)=url.path().strip_prefix("/webxdc/session/").and_then(|v|v.split('/').next()).and_then(|id|id.parse::<i64>().ok()){
                a.button href=(format!("/webxdc/session/{id}")) rel="noreferrer"{(l.text("search-invitation"))}
            }@else if url.path().starts_with("/webxdc/"){
                form method="post" action="/web/webxdc/open"{
                    (controls::csrf(Some(user)))
                    input type="hidden" name="url" value=(url.as_str());
                    button type="submit"{(l.text("search-invitation"))}
                }
            } @else if url.host_str().is_some_and(|h|state.config.is_local_domain(h)) && url.path()=="/music/share" {
                a.button href=(&url[url::Position::BeforePath..]) rel="noreferrer"{(l.text("search-open"))}
            }@else{
                a.button href=(url.as_str()) rel="noreferrer noopener" target="_blank"{(l.text("search-open"))}
            }
        }
    }
}

struct Prepared {
    q: Query,
    pickers: Pickers,
    saved: Option<saved::Saved>,
    error: Option<Problem>,
}

async fn prepare(
    state: &AppState,
    user: Option<&WebUser>,
    pairs: &Pairs,
    submitted: bool,
    sensitive: bool,
    note_input: bool,
) -> Result<Prepared, ApiError> {
    let viewer = user.map(|u| u.current.account.id);
    let raw = field(pairs, "q").unwrap_or_default().trim();
    let mut error = None;
    let saved = if !submitted && let Some(id) = field(pairs, "saved") {
        Some(saved::load(state, viewer.ok_or(ApiError::NotFound)?, id).await?)
    } else {
        None
    };
    let mut q = if let Some(entry) = &saved {
        let mut q = entry.query()?;
        if field(pairs, "home") == Some("1") && q.sort == "relevance" {
            if q.scope == Scope::Posts {
                q.sort = "received".into();
            } else if q.scope.sorts().contains(&"newest") {
                q.sort = "newest".into();
            }
        }
        q
    } else if sensitive {
        Query::default()
    } else {
        Query::parse(pairs).unwrap_or_else(|err| {
            error = Some(err);
            let mut restored = if note_input {
                Query::default()
            } else {
                let fields: Pairs = pairs.iter().filter(|(k, _)| k != "q").cloned().collect();
                Query::parse(&fields).unwrap_or_default()
            };
            if !note_input {
                restored.text = raw.chars().take(4096).collect();
            }
            restored
        })
    };
    if note_input && (!submitted || user.is_none()) {
        q = Query::default();
        error = Some(Problem::Invalid);
    }
    if user.is_none() && (!q.scope.anonymous() || !q.rules.is_empty() || q.sort != "relevance") {
        q = Query {
            text: raw.into(),
            ..Query::default()
        };
        error = Some(Problem::Invalid);
    }
    if q.scope == Scope::Settings
        && q.kind() == Some("admin")
        && !user.is_some_and(settings::staff_access)
    {
        // After role revocation a stored query must fail closed. Do not send
        // an unavailable target back as a filter, example or suggestion.
        q.rules.clear();
        error = Some(Problem::Reference);
    }
    let pickers = Pickers::load(state, user, &q).await?;
    if let Err(err) = pickers.resolve(&mut q, saved.is_some()) {
        q.rules.retain(|r| r.key != Key::Area);
        error = Some(err);
    }
    Ok(Prepared {
        q,
        pickers,
        saved,
        error,
    })
}

async fn contents(
    state: &AppState,
    user: Option<&WebUser>,
    l: Locale,
    q: &Query,
    page: &Page,
    back: &str,
) -> Result<(Html, bool), ApiError> {
    let viewer = user.map(|u| u.current.account.id);
    let plan = Plan {
        can_catalog: user.is_some_and(|u| u.can(plamenu_db::role::permission::CREATE_WEBXDC)),
        state,
        viewer,
        zone: user.map_or("UTC", |u| u.clock.name()),
        q,
        page,
    };
    let settings = user.map_or_else(Vec::new, |u| settings::lookup(u, q, state));
    let results = Box::pin(plan.execute(user.map(|u| &u.current.account), settings, false)).await?;
    let partial = results.partial;
    let has_results = results.items().next().is_some();
    let content = if has_results {
        Box::pin(cards::render(state, user, q, l, &results, back)).await?
    } else if partial {
        Html::default()
    } else {
        empty(q, l)
    };
    Ok((content, partial))
}

fn switch_message(q: &Query, next: Scope, l: Locale, pickers: &Pickers, back: &str) -> Html {
    html! {
        section.find-message{
            p{(l.text("search-switch"))}
            @let dest=q.switch(next);
            ul{
                @for r in &q.rules{
                    @if !dest.rules.contains(r){li{(controls::rule_label(l, q.scope, r, pickers))}}
                }
            }
            a.button href=(dest.path()) data-search-link{(l.text("search-switch-remove"))}
            " " a href=(back) data-search-link{(l.text("filters-cancel"))}
        }
    }
}

fn destination(q: &Query, pairs: &Pairs, signed: bool) -> String {
    let mut path = q.path();
    if let Some(next) = field(pairs, "requested").and_then(Scope::parse)
        && (signed || next.anonymous())
    {
        let switched = q.switch(next);
        if switched.rules.len() == q.rules.len() {
            path = switched.path();
        } else {
            path.push(if path.contains('?') { '&' } else { '?' });
            path.push_str("switch=");
            path.push_str(next.key());
        }
    }
    path
}

fn wider(q: &Query, l: Locale) -> Html {
    html! {
                details.find-tips{
                    summary{(l.text("search-wider"))}
                    p{(l.text("search-wider-hint"))}
                    @let query=serde_urlencoded::to_string([("q",q.text.as_str())]).unwrap_or_default();
                    a href=(format!("/discover?review=true&{query}")){(controls::title(l,Scope::People))}
                    " · " a href=(format!("/discover/communities?review=true&{query}")){(controls::title(l,Scope::Groups))}
                }
    }
}

fn invalid(error: Problem, q: &Query, l: Locale, notes: bool) -> Html {
    html! {
        p.settings__error role="alert"{(problem(l,error))}
        @if matches!(error, Problem::Operator) && !notes && !q.text.contains('"') {
            @let literal = Query { text:format!("\"{}\"",q.text), ..q.clone() };
            a.find-clear href=(literal.path()) data-search-link{(l.text("search-literal"))}
        }
    }
}

fn recent_text(q: &Query) -> bool {
    q.scope == Scope::All
        && q.rules.is_empty()
        && !q.text.is_empty()
        && q.text.chars().count() <= 100
        && q.text.chars().all(|c| c.is_alphanumeric() || c == ' ')
}

async fn show(
    state: &AppState,
    session: Option<WebUser>,
    locale: Locale,
    pairs: Pairs,
    submitted: bool,
) -> Result<Response, ApiError> {
    if let Some(redirect) = session::preview_redirect(&session, state.public_search().await) {
        return Ok(redirect);
    }
    let user = session.as_ref();
    let l = user.map_or(locale, |u| u.locale);
    let viewer = user.map(|u| u.current.account.id);
    let raw = field(&pairs, "q").unwrap_or_default().trim();
    let sensitive = pairs.iter().any(|(k, v)| k != "csrf" && sensitive_link(v));
    let note_input = pairs.iter().any(|(k, v)| {
        (k == "f.notes" && !v.is_empty())
            || (matches!(k.as_str(), "q" | "rule") && v.to_ascii_lowercase().contains("notes:"))
    });
    let opts = &state.config.web_search;
    if !opts.available(user.map(|u| u.current.account.username.as_str())) {
        let unsupported = note_input
            || raw.len() > 4096
            || pairs.iter().any(|(key, v)| match key.as_str() {
                "scope" => v != "all",
                "q" | "csrf" => false,
                _ => !v.is_empty(),
            });
        return Box::pin(basic::page(state, user, l, raw, sensitive, unsupported)).await;
    }
    let Prepared {
        q,
        pickers,
        saved,
        error,
    } = prepare(state, user, &pairs, submitted, sensitive, note_input).await?;
    if submitted && error.is_none() && !sensitive && !note_input {
        let path = destination(&q, &pairs, user.is_some());
        return Ok(Redirect::to(&path).into_response());
    }
    let back = q.path();
    let switch = field(&pairs, "switch")
        .and_then(Scope::parse)
        .filter(|scope| (user.is_some() || scope.anonymous()) && error.is_none());
    let cursor = field(&pairs, "cursor");
    let page = Page::new(&q, viewer, cursor);
    let error = error.or_else(|| page.as_ref().err().copied());
    let mut content = Html::default();

    let mut partial = false;
    if sensitive {
        content = protected(l, user, raw, state);
    } else if let Some(next) = switch.filter(|_| !note_input) {
        content = switch_message(&q, next, l, &pickers, &back);
    } else if let Some(e) = error {
        content = invalid(e, &q, l, note_input);
    } else if let Some(user) = user
        && q.url()
        && q.scope != Scope::Settings
        && q.rules.is_empty()
    {
        content = Box::pin(resolve(state, user, &q, l)).await?;
    } else if q.is_empty() && q.scope == Scope::All {
        let library = if let Some(user) = user {
            let removed = field(&pairs, "removed").and_then(|id| id.parse::<i64>().ok());
            saved::library(state, user, removed).await?
        } else {
            Html::default()
        };
        content = html! {(library)(controls::start(l, user))};
    } else if let Ok(page) = page {
        (content, partial) = Box::pin(contents(state, user, l, &q, &page, &back)).await?;
    }
    let valid = !sensitive && error.is_none() && switch.is_none();
    let allow_save = valid && user.is_some() && saved::saveable(&q);
    let refresh = opts.live_refresh
        && allow_save
        && cursor.is_none()
        && q.scope != Scope::Settings
        && !partial;
    let recent = valid && saved.is_none() && user.is_some() && recent_text(&q);
    let body = html! {
        section.column.find-page data-search-page data-no-suggestions[!opts.suggestions] data-refreshable=[refresh.then_some("yes")]
            data-incomplete[partial] data-recent=[recent.then_some(&q.text)]{
            (controls::bar(&q,l,user,&pickers,allow_save,saved.as_ref()))
            @if error.is_none() && let Some(entry)=&saved{(saved::heading(l,entry))}
            @if partial{p.find-message role="status"{(l.text("search-partial"))}}
            @if cursor.is_some(){a.find-clear href=(&back) data-search-link{(l.text("search-back"))}}
            (content)
            @if can_search_wider(&q) && user.is_some() && !sensitive && error.is_none(){
                (wider(&q,l))
            }
            @if !sensitive && !note_input{(controls::tips(&q,l,user,field(&pairs,"open")==Some("preferences"),opts.suggestions))}
        }
    };
    Ok(private(layout::shell_visitor_localized(
        &l.text("page-search"),
        user,
        pages::anon_nav(state).await,
        &body,
        l,
    )))
}

fn can_search_wider(q: &Query) -> bool {
    !q.text.is_empty()
        && q.text.len() <= 256
        && !q.text.contains([':', '/', '?', '=', '@'])
        && !q.text.chars().any(char::is_control)
        && !q.remote_lookup()
        && q.rules.is_empty()
        && matches!(q.scope, Scope::All | Scope::People | Scope::Groups)
}

fn empty(q: &Query, l: Locale) -> Html {
    let mut args = FluentArgs::new();
    args.set("query", q.text.as_str());
    html! {
        section.find-empty role="status"{
            (view::icon("search"))
            @if q.text.is_empty(){p.empty{(l.text("search-empty"))}}
            @else{p.empty{(l.text_with("page-search-empty",&args))}}
            @if !q.rules.is_empty() && !q.has(Key::Notes){
                p.muted{(l.text("search-try-fewer"))}
                a href=(Query{scope:q.scope,text:q.text.clone(),personal:q.personal,..Query::default()}.path())
                    data-search-link {(l.text("search-without-filters"))}
            }@else{
                p.muted{(l.text("search-try"))}
            }
            @if !q.has(Key::Notes) && !q.text.is_empty(){
                @if q.rules.is_empty() && q.scope==Scope::Posts && q.sort=="relevance"{
                    a href=(Query{sort:"received".into(),..q.clone()}.path()) data-search-link {(l.text("search-further"))}
                }
                @if q.scope!=Scope::All{
                    a href=(Query{text:q.text.clone(),personal:q.personal,..Query::default()}.path()) data-search-link {(l.text("search-everywhere"))}
                }
            }
        }
    }
}

async fn resolve(state: &AppState, user: &WebUser, q: &Query, l: Locale) -> Result<Html, ApiError> {
    let Ok(url) = url::Url::parse(&q.text) else {
        return Ok(empty(q, l));
    };
    let viewer = Some(user.current.account.id);
    let target = url.path();
    let local = url
        .host_str()
        .is_some_and(|h| state.config.is_local_domain(h));
    let known_link = local
        && (matches!(
            target,
            "/music" | "/webxdc" | "/webxdc/library" | "/videos" | "/music/podcasts"
        ) || [
            "/music/assets/",
            "/music/collections/",
            "/music/remote/",
            "/music/artists/",
            "/music/albums/",
            "/music/podcasts/",
            "/music/podcasts/episodes/",
            "/music/radios/",
            "/videos/playlists/",
            "/videos/channels/",
            "/videos/live/",
            "/webxdc/library/catalog/",
        ]
        .iter()
        .any(|prefix| {
            target
                .strip_prefix(prefix)
                .is_some_and(|id| id.parse::<i64>().is_ok_and(|v| v > 0))
        }));
    let music = target.starts_with("/music/")
        || ["/tracks/", "/albums/", "/artists/", "/radios/", "/streams/"]
            .iter()
            .any(|p| target.starts_with(p));
    let host = url.host_str().unwrap_or_default();
    let podcast = std::path::Path::new(target)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("rss") || ext.eq_ignore_ascii_case("xml"))
        || target.ends_with("/feed")
        || target.ends_with("/rss");
    let mut contents = Html::default();
    let mut found = known_link;
    if !known_link && !music && !podcast {
        let resolved = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            Box::pin(pages::search_by_url(state, url.as_str(), viewer, l)),
        )
        .await;
        if let Ok(Ok((accounts, posts, collection))) = resolved {
            found = !accounts.is_empty() || !posts.is_empty() || collection.is_some();
            let viewer = user.current.account.id.to_string();
            let ctx = view::Ctx {
                csrf: Some(&user.csrf),
                viewer_id: Some(&viewer),
                return_to: "/search",
                filter_context: Some(view::FilterContext::Search),
                prefs: pages::view_prefs(state, Some(user), &posts).await?,
                locale: l,
                clock: user.clock.clone(),
                admin: user.admin_capabilities(),
            };
            contents = html! {
                @if let Some(c)=collection{(c)}
                @for account in accounts{(view::account_card(&view::Account(&account)))}
                @if !posts.is_empty(){(view::feed(&posts,&ctx))}
            }
        }
    }
    let sharing = Query {
        scope: Scope::Posts,
        rules: vec![Rule {
            key: Key::Url,
            value: q.text.clone(),
            exclude: false,
        }],
        ..Query::default()
    };
    let params = serde_urlencoded::to_string([("url", url.as_str())]).unwrap_or_default();
    Ok(html! {
        @if known_link{
            p.find-message{(l.text("search-address-preview"))" " a href=(target){(l.text("search-open")) " " (target)}}
        }
        @else if !found && !music && !podcast{p.find-message role="status"{(l.text("search-remote-miss"))}}
        (contents)
        div.find-actions{
            a href=(sharing.path()) data-search-link {(l.text("search-shared"))}
            @if !local && matches!(target,"/"|""){
                @let by_origin=Query{scope:Scope::People,rules:vec![Rule{key:Key::Server,value:host.into(),exclude:false}],..Query::default()};
                a href=(by_origin.path()) data-search-link{(l.text("search-address-server"))}
            }
            @if !found && !local{
                @if !podcast{a href=(format!("/music/open?{params}")) {(l.text("search-music-handoff")) " · " (host)}}
                @if !music{a href=(format!("/music/podcasts?{params}#podcast-feed")) {(l.text("search-podcast-handoff")) " · " (host)}}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::sensitive_link;
    #[test]
    fn classify_capabilities_without_flagging_unrelated_words() {
        for raw in [
            "https://host/invite/123",
            "url:https://host/webxdc/session/3",
            "https://host/?%74oken=1",
            "https://host/#access_token=abc",
            "link https://user:pass@host/library",
            "url:https://host/?x=1&X-Amz-Signature=x",
        ] {
            assert!(sensitive_link(raw), "{raw}");
        }
        for raw in [
            "monkey=blue",
            "https://host/?zipcode=1020",
            "https://host/webxdc/library/catalog/10",
            "notes:blue",
        ] {
            assert!(!sensitive_link(raw), "{raw}");
        }
    }
}
