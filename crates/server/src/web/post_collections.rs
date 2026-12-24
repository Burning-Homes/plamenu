//! HTML-first post curation. All writes share the API service and require CSRF.
use super::{
    i18n::Locale,
    layout, pages,
    session::{MaybeWebUser, WebUser, csrf_rejection},
    settings::{bad_form, checked, field, form_pairs, redirect_to},
    view,
};
use crate::{
    AppState, entities,
    error::ApiError,
    post_collections::{self as pc, Change, Collection, Edit},
};
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, Uri},
    response::{IntoResponse, Response},
};
use maud::{Html, html};
use plamenu_db::account::Account;
use serde::Deserialize;

#[derive(Deserialize, Default)]
pub struct Options {
    page: Option<usize>,
    refresh: Option<String>,
    post: Option<i64>,
    error: Option<String>,
}

fn label(c: &Collection, l: Locale) -> Html {
    html! {
        span.pc-meta {
            @if c.pinned {span { (l.text("pc-pinned")) } }
            @if !c.published {span { (l.text("pc-private")) }} @else if !c.pinned {span {(l.text("pc-public"))}}
            @if c.sensitive {span { (l.text("pc-sensitive")) }}
        }
    }
}

pub(super) fn entry(c: &Collection, l: Locale, curator: Option<&str>) -> Html {
    html! { a.pc-row href=(c.path()) {
        span.pc-symbol {(view::icon("post-collection"))}
        span.pc-copy {
            strong {(c.title)}
            @if let Some(handle) = curator { span.pc-curator { "@" (handle) } }
            @if !c.description.is_empty() {span {(c.description)}}
        }
        (label(c,l))
    }}
}

pub(super) async fn profile(
    state: &AppState,
    a: &Account,
    viewer: Option<i64>,
    l: Locale,
) -> Result<Html, ApiError> {
    if a.is_group() || a.locked || a.suspended() {
        return Ok(html! {});
    }
    let known:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM post_collections WHERE owner_id=$1 AND published)
        OR EXISTS(SELECT 1 FROM post_collection_sources WHERE account_id=$1 AND (index_uri IS NOT NULL OR pins_uri IS NOT NULL))")
        .bind(a.id).fetch_one(&state.pool).await?;
    if !known || pc::owner(state, a.id, viewer).await.is_err() {
        return Ok(html! {});
    }
    let rows = pc::list(state, a, viewer).await?;
    Ok(html! {
        section.pc-profile {
            a.pc-profile-link href=(format!("/post-collections/by/{}",a.id)) { (view::icon("post-collection")) (l.text("pc-title")) }
            @for c in rows.iter().filter(|c|c.pinned).take(6) {
                a.pc-pin href=(c.path()) {(c.title)}
            }
        }
    })
}

pub async fn by(
    State(state): State<AppState>,
    MaybeWebUser(session): MaybeWebUser,
    locale: Locale,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let viewer = session.as_ref().map(|u| u.current.account.id);
    let l = session.as_ref().map_or(locale, |u| u.locale);
    let Ok(a) = pc::owner(&state, id, viewer).await else {
        return Ok(pages::not_found(&state, session.as_ref(), l).await);
    };
    if viewer == Some(id) {
        return Ok(redirect_to("/post-collections"));
    }
    let failed = if let Some(v) = viewer {
        pc::discover(&state, &a, v).await.is_err()
    } else {
        false
    };
    let rows = pc::list(&state, &a, viewer).await?;
    let title = l.text("pc-title");
    let body = html! {section.column {
        a href=(pages::account_local_path(&a,&state.config.domain)) {"@" (entities::account_display_acct(&state.config.domain,&a))}
        h1 {(title)}
        @if failed {p.form-error role="alert"{(l.text("pc-refresh-error"))}}
        @if rows.is_empty(){p.empty {(l.text("pc-none"))}}
        @for c in &rows {(entry(c,l,None))}
    }};
    Ok(layout::shell_visitor_localized(
        &title,
        session.as_ref(),
        pages::anon_nav(&state).await,
        &body,
        l,
    )
    .into_response())
}

pub async fn index(State(state): State<AppState>, user: WebUser) -> Result<Html, ApiError> {
    let l = user.locale;
    let a = &user.current.account;
    let rows = pc::list(&state, a, Some(a.id)).await?;
    let policy = pc::policy(&mut *state.pool.acquire().await?, a.id).await?;
    let title = l.text("pc-title");
    let body = html! {section.column {
        div.pc-bar { h1 {(title)} a.pill-button href="/post-collections/new" {(l.text("pc-new"))} }
        @if rows.is_empty(){p.empty {(l.text("pc-start"))}}
        @for c in &rows {(entry(c,l,None))}
        form.pc-search method="get" action="/search"{
            label.settings-field { span.settings-field__label {(l.text("pc-find"))}
                input type="url" name="q" required placeholder="https://…";
            }
            button type="submit"{(l.text("pc-open"))}
        }
        details.pc-policy {
            summary {(l.text("pc-policy"))}
            form.pc-search method="post" action="/web/post-collections/policy"{
                (csrf(&user))
                label.settings-field{
                    span.settings-field__hint {(l.text("pc-policy-help"))}
                    select name="policy" {
                        @for (value,key) in [("public","pc-everyone"),("followers","pc-followers"),("self","pc-private")]{
                            option value=(value) selected[policy==value]{(l.text(key))}
                        }
                    }
                }
                button type="submit"{(l.text("pc-save"))}
            }
        }
    }};
    Ok(layout::shell(&title, Some(&user), &body))
}

fn csrf(user: &WebUser) -> Html {
    html! {input type="hidden" name="csrf" value=(user.csrf);}
}

fn editor(user: &WebUser, c: Option<&Collection>, post: Option<i64>) -> Html {
    let l = user.locale;
    let action = c.map_or_else(
        || "/web/post-collections".to_owned(),
        |c| format!("/web/post-collections/{}", c.id),
    );
    let cancel = c.map_or_else(|| "/post-collections".to_owned(), Collection::path);
    let public = c.is_some_and(|v| v.published);
    html! {
        form.settings-form.pc-editor method="post" action=(action){
            (csrf(user))
            input type="hidden" name="action" value="edit";
            @if let Some(sid)=post {input type="hidden" name="status_id" value=(sid);}
            label.settings-field{
                span.settings-field__label {(l.text("pc-name"))}
                input name="title" type="text" maxlength="100" required value=(c.map_or("",|c|&c.title));
            }
            label.settings-field{
                span.settings-field__label {(l.text("pc-description"))}
                textarea name="description" rows="3" maxlength="1000"{(c.map_or("",|c|&c.description))}
            }
            label.settings-field{
                span.settings-field__label {(l.text("pc-visibility"))}
                select name="visibility"{
                    option value="private" selected[!public]{(l.text("pc-private"))}
                    @if !user.current.account.locked {option value="public" selected[public]{(l.text("pc-public"))}}
                }
                span.settings-field__hint {(l.text(if user.current.account.locked{"pc-locked"}else{"pc-visibility-help"}))}
            }
            @if !user.current.account.locked {
                label.pc-option {input type="checkbox" name="pinned" checked[c.is_some_and(|v|v.pinned)]; (l.text("pc-pin"))}
            }
            label.pc-option {input type="checkbox" name="sensitive" checked[c.is_some_and(|v|v.sensitive)]; (l.text("pc-mark"))}
            div.pc-buttons {
                button type="submit"{(l.text(if c.is_some(){"pc-save"}else{"pc-create"}))}
                a href=(cancel){(l.text("filters-cancel"))}
            }
        }
    }
}

pub async fn new(user: WebUser, Query(q): Query<Options>) -> Html {
    let l = user.locale;
    let title = l.text("pc-new");
    let body = html! {section.column {h1 {(title)} @if q.error.is_some(){p.form-error role="alert"{(l.text("pc-error"))}} (editor(&user,None,q.post))}};
    layout::shell(&title, Some(&user), &body)
}

pub async fn edit(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Query(q): Query<Options>,
) -> Result<Response, ApiError> {
    let l = user.locale;
    let key = user.current.account.id;
    let (c, _) = pc::find(&state, id, Some(key)).await?;
    if c.owner_id != key || !c.local {
        return Ok(pages::not_found(&state, Some(&user), l).await);
    }
    let title = l.text("pc-edit");
    let body = html! {section.column {
        h1 {(title)}
        @if q.error.is_some(){p.form-error role="alert"{(l.text("pc-error"))}}
        (editor(&user,Some(&c),None))
        details.pc-delete {summary {(l.text("pc-delete"))}
            form method="post" action=(format!("/web/post-collections/{id}")){
                (csrf(&user)) p {(l.text("pc-delete-help"))}
                button type="submit" name="action" value="delete"{(l.text("pc-delete"))}
            }
        }
    }};
    Ok(layout::shell(&title, Some(&user), &body).into_response())
}

pub async fn picker(
    State(state): State<AppState>,
    user: WebUser,
    Path(sid): Path<i64>,
    Query(q): Query<Options>,
) -> Result<Response, ApiError> {
    let l = user.locale;
    let a = &user.current.account;
    let Some(s) = plamenu_db::status::find_by_id(&state.pool, sid).await? else {
        return Ok(pages::not_found(&state, Some(&user), l).await);
    };
    if s.visibility != "public"
        || s.reblog_of_id.is_some()
        || !entities::can_view(&state.pool, &s, Some(a.id)).await?
    {
        return Ok(pages::not_found(&state, Some(&user), l).await);
    }
    let rows = pc::list(&state, a, Some(a.id)).await?;
    let selected:Vec<i64>=sqlx::query_scalar("SELECT i.collection_id FROM post_collection_items i JOIN post_collections c ON c.id=i.collection_id WHERE i.status_id=$1 AND c.owner_id=$2")
      .bind(sid).bind(a.id).fetch_all(&state.pool).await?;
    let title = l.text("pc-add-to");
    let body = html! {section.column{
        a href=(pages::status_local_path(&state,&s).await?) {(l.text("pc-back"))}
        h1 {(title)}
        @if q.error.is_some(){p.form-error role="alert"{(l.text("pc-error"))}}
        @for c in &rows {
            @let included=selected.contains(&c.id);
            form.pc-row data-pc-picker data-error=(l.text("pc-change-error")) method="post" action=(format!("/web/post-collections/{}",c.id)){
                (csrf(&user))
                input type="hidden" name="status_id" value=(sid);
                input type="hidden" name="picker" value="1";
                span.pc-copy {a href=(c.path()){(c.title)} (label(c,l))}
                button type="submit" name="action" value=(if included{"remove"}else{"add"})
                    data-add=(l.text("pc-add")) data-remove=(l.text("pc-remove")){
                    (l.text(if included{"pc-remove"}else{"pc-add"}))
                }
            }
        }
        div {a.pill-button href=(format!("/post-collections/new?post={sid}")){(l.text("pc-new-with"))}}
    }};
    Ok(layout::shell(&title, Some(&user), &body).into_response())
}

fn tools(
    c: &Collection,
    user: &WebUser,
    sid: i64,
    position: usize,
    count: usize,
    page: usize,
) -> Html {
    let l = user.locale;
    html! {
        form.pc-tools data-moved=(l.text("pc-moved")) data-removed=(l.text("pc-removed")) method="post" action=(format!("/web/post-collections/{}",c.id)){
            (csrf(user))
            input type="hidden" name="status_id" value=(sid);
            input type="hidden" name="page" value=(page);
            @if c.owner_id == user.current.account.id {
                span.pc-order {
                    button type="submit" name="action" value="up" disabled[position == 0]
                        title=(l.text("pc-up")) aria-label=(l.text("pc-up")) {
                        (view::icon("upvote")) span {(l.text("pc-up"))}
                    }
                    button type="submit" name="action" value="down" disabled[position + 1 == count]
                        title=(l.text("pc-down")) aria-label=(l.text("pc-down")) {
                        (view::icon("downvote")) span {(l.text("pc-down"))}
                    }
                }
                button.pc-remove type="submit" name="action" value="remove" {
                    (view::icon("minus-circle")) (l.text("pc-remove"))
                }
            } @else {
                button.pc-remove type="submit" name="action" value="withdraw" {
                    (view::icon("minus-circle")) (l.text("pc-withdraw"))
                }
            }
        }
    }
}

fn collection_header(c: &Collection, owner: &Account, domain: &str, l: Locale) -> Html {
    html! {
        header.pc-header {
            div.pc-title {h1 {(c.title)} (label(c, l))}
            @if !c.description.is_empty(){p {(c.description)}}
            div.pc-byline {
                div.pc-source {
                    a href=(pages::account_local_path(owner, domain)) {
                        "@" (entities::account_display_acct(domain, owner))
                    }
                    @if !c.local {
                        a.pc-original href=(c.uri) rel="noopener noreferrer" target="_blank" {
                            (l.text("status-open-original-page")) (view::icon("link"))
                        }
                    }
                }
                @if c.published {
                    button.pill-button.pc-copy-link type="button" data-copy-link=(c.uri) {
                        (view::icon("copy"))
                        span data-copy-label aria-live="polite" { (l.text("pc-link")) }
                    }
                }
            }
        }
    }
}

/// Both the full page and inline edits use the same visible order, page
/// boundaries, controls and empty state.
async fn contents(
    state: &AppState,
    c: &Collection,
    user: Option<&WebUser>,
    l: Locale,
    requested_page: usize,
) -> Result<Html, ApiError> {
    let viewer = user.map(|u| u.current.account.id);
    let rows = pc::posts(state, c, viewer).await?;
    let total = rows.len();
    let last = total.div_ceil(pc::PAGE).max(1);
    let page = requested_page.clamp(1, last);
    let start = (page - 1) * pc::PAGE;
    let chunk = &rows[start..(start + pc::PAGE).min(total)];
    let mut items =
        entities::render_statuses(&state.pool, &state.config.domain, chunk, viewer).await?;
    if c.sensitive {
        for item in &mut items {
            item["sensitive"] = serde_json::json!(true);
        }
    }
    let viewer_string = viewer.map(|id| id.to_string());
    let path = c.path();
    let ctx = view::Ctx {
        csrf: user.map(|u| u.csrf.as_str()),
        viewer_id: viewer_string.as_deref(),
        return_to: &path,
        filter_context: Some(view::FilterContext::Account),
        prefs: pages::view_prefs(state, user, &items).await?,
        locale: l,
        clock: pages::clock_for(user, l),
        admin: user.map_or_default(WebUser::admin_capabilities),
    };
    let mine = viewer == Some(c.owner_id);
    Ok(html! {div.column.pc-contents data-page=(page) {
        @if mine && total==0 {p.settings-field__hint tabindex="-1" {(l.text("pc-how"))}}
        @if total==0 && !mine {p.empty tabindex="-1" {(l.text("pc-empty"))}}
        div.feed {
            @for (i, (item, row)) in items.iter().zip(chunk).enumerate() {
                @let status=view::Status(item);
                div.pc-item data-pc-id=(row.id) {
                    (view::status_card(&status,&ctx))
                    @if let Some(u) = user && (mine || viewer == Some(row.account_id)) {
                        (tools(c,u,row.id,start+i,total,page))
                    }
                }
            }
        }
        @if last>1 {nav.pc-bar {
            @if page>1 {a href=(format!("{path}?page={}",page-1)){(l.text("pc-prev"))}}
            @if page<last {a href=(format!("{path}?page={}",page+1)){(l.text("pc-next"))}}
        }}
    }})
}

pub async fn show(
    State(state): State<AppState>,
    MaybeWebUser(session): MaybeWebUser,
    locale: Locale,
    Path(id): Path<i64>,
    Query(q): Query<Options>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if crate::routes::ap_requested(&headers) {
        crate::signed_fetch::enforce(&state, &uri, &headers).await?;
        return pc::document(&state, id, q.page).await;
    }
    let user = session.as_ref();
    let l = user.map_or(locale, |u| u.locale);
    let viewer = user.map(|u| u.current.account.id);
    let Ok((c, owner)) = pc::find(&state, id, viewer).await else {
        return Ok(pages::not_found(&state, user, l).await);
    };
    let c = match pc::refresh(&state, c, viewer, viewer.is_some() && q.refresh.is_some()).await {
        Ok(c) => c,
        Err(ApiError::BadGateway(_)) => {
            return Ok(layout::shell_visitor_localized(
                &l.text("pc-title"),
                user,
                pages::anon_nav(&state).await,
                &html! {p.form-error role="alert"{(l.text("pc-refresh-error"))}},
                l,
            )
            .into_response());
        }
        Err(_) => return Ok(pages::not_found(&state, user, l).await),
    };
    let mine = viewer == Some(c.owner_id);
    let path = c.path();
    let items = contents(&state, &c, user, l, q.page.unwrap_or(1)).await?;
    let body = html! {section.column {
        div.pc-bar {
            a.pc-profile-link href=(if mine{"/post-collections".to_owned()}else{format!("/post-collections/by/{}",owner.id)}){(view::icon("post-collection")) (l.text("pc-title"))}
            @if mine {a.pill-button href=(format!("{path}/edit")){(l.text("pc-edit"))}}
            @else if !c.local && user.is_some(){a href=(format!("{path}?refresh=1")){(l.text("pc-refresh"))}}
        }
        (collection_header(&c, &owner, &state.config.domain, l))
        @if user.is_some(){(super::search::Context::Posts(c.id).link(l))}
        @if q.error.is_some(){p.form-error role="alert"{(l.text("pc-error"))}}
        div.pc-list data-error=(l.text("pc-change-error")) {
            span.visually-hidden role="status" {}
            (items)
        }
    }};
    Ok(
        layout::shell_visitor_localized(&c.title, user, pages::anon_nav(&state).await, &body, l)
            .into_response(),
    )
}

pub async fn create(State(state): State<AppState>, user: WebUser, body: Bytes) -> Response {
    submit(&state, &user, None, &body).await
}
pub async fn mutate(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    body: Bytes,
) -> Response {
    submit(&state, &user, Some(id), &body).await
}

async fn submit(state: &AppState, user: &WebUser, id: Option<i64>, body: &Bytes) -> Response {
    let pairs = match form_pairs(body) {
        Ok(v) => v,
        Err(e) => return bad_form(e),
    };
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return csrf_rejection();
    }
    let action = field(&pairs, "action").unwrap_or_default();
    let sid = field(&pairs, "status_id").and_then(|s| s.parse::<i64>().ok());
    let account = &user.current.account;
    let page = field(&pairs, "page")
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|n| *n > 1);
    let inline = field(&pairs, "inline") == Some("1");
    let op = match (action, sid) {
        ("edit", _) => Change::Edit(Edit {
            title: field(&pairs, "title").map(str::to_owned),
            description: field(&pairs, "description").map(str::to_owned),
            visibility: field(&pairs, "visibility").map(str::to_owned),
            pinned: Some(checked(&pairs, "pinned").into()),
            sensitive: Some(checked(&pairs, "sensitive").into()),
            status_id: sid.map(|v| v.to_string()),
        }),
        ("delete", _) if id.is_some() => Change::Delete,
        ("add", Some(s)) if id.is_some() => Change::Add(s),
        ("remove", Some(s)) => Change::Remove(s),
        ("up" | "down", Some(s)) => Change::Move(s, action == "up"),
        ("withdraw", Some(s)) if id.is_some() => {
            let key = id.unwrap_or_default();
            return match pc::withdraw(state, account, key, s).await {
                Ok(()) if inline => inline_contents(state, user, key, page).await,
                Ok(()) => redirect_to(&format!("/post-collections/{key}")),
                Err(e) => e.into_response(),
            };
        }
        _ => return ApiError::NotFound.into_response(),
    };
    let picker = field(&pairs, "picker")
        .and(sid)
        .map(|sid| format!("/post-collections/add/{sid}"));
    let result = pc::change(state, account, id, op).await;
    match result {
        Ok(_) if action == "delete" => redirect_to("/post-collections"),
        Ok(_) if inline && picker.is_some() => axum::http::StatusCode::NO_CONTENT.into_response(),
        Ok(c) if inline => inline_contents(state, user, c.id, page).await,
        Ok(c) => {
            let path = page.map_or_else(|| c.path(), |n| format!("{}?page={n}", c.path()));
            redirect_to(picker.as_deref().unwrap_or(&path))
        }
        Err(ApiError::Unprocessable(_)) if !inline => {
            let path = picker.unwrap_or_else(|| {
                id.map_or_else(
                    || "/post-collections/new".into(),
                    |id| format!("/post-collections/{id}/edit"),
                )
            });
            redirect_to(&format!("{path}?error=1"))
        }
        Err(e) => e.into_response(),
    }
}

async fn inline_contents(
    state: &AppState,
    user: &WebUser,
    key: i64,
    page: Option<usize>,
) -> Response {
    let (c, _) = match pc::find(state, key, Some(user.current.account.id)).await {
        Ok(found) => found,
        Err(e) => return e.into_response(),
    };
    contents(state, &c, Some(user), user.locale, page.unwrap_or(1))
        .await
        .into_response()
}

pub async fn policy(
    State(state): State<AppState>,
    user: WebUser,
    body: Bytes,
) -> Result<Response, ApiError> {
    let pairs = match form_pairs(&body) {
        Ok(v) => v,
        Err(e) => return Ok(bad_form(e)),
    };
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return Ok(csrf_rejection());
    }
    pc::set_policy(
        &state,
        &user.current.account,
        field(&pairs, "policy").unwrap_or_default(),
    )
    .await?;
    Ok(redirect_to("/post-collections"))
}
