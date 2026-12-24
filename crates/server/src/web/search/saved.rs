//! A saved search stores only normalized input. IDs identify the reader's
//! own rows. Access and all references are re-evaluated on every replay.
use super::{
    ApiError, AppState, Bytes, Html, IntoResponse, Locale, Pairs, Pickers, Query, Redirect,
    Response, Scope, State, WebUser, controls, field, html, sensitive_link, session, view,
};

const VERSION: i16 = 1;
#[derive(sqlx::FromRow)]
pub(super) struct Saved {
    pub id: i64,
    pub name: String,
    query_version: i16,
    parameters: String,
    updated_at: time::OffsetDateTime,
}

impl Saved {
    fn path(&self) -> String {
        format!("/search?saved={}", self.id)
    }
    pub fn query(&self) -> Result<Query, ApiError> {
        // Read old versions through explicit migrations here when the grammar
        // changes. An unknown version must never become an empty search.
        let pairs: Pairs = match self.query_version {
            VERSION => {
                serde_urlencoded::from_str(&self.parameters).map_err(|_| ApiError::NotFound)?
            }
            _ => return Err(ApiError::NotFound),
        };
        let q = Query::parse(&pairs).map_err(|_| ApiError::NotFound)?;
        saveable(&q).then_some(q).ok_or(ApiError::NotFound)
    }
}

pub(super) fn saveable(q: &Query) -> bool {
    if q.has(super::Key::Notes) || q.url() || q.address() || (q.scope == Scope::All && q.is_empty())
    {
        return false;
    }
    q.params().iter().all(|(_, v)| !sensitive_link(v))
        && q.rules.iter().all(|r| {
            !matches!(r.key, super::Key::Url | super::Key::Contains)
                || !r.value.contains(['?', '#'])
        })
}

pub(super) async fn load(state: &AppState, owner: i64, id: &str) -> Result<Saved, ApiError> {
    let id = id.parse::<i64>().map_err(|_| ApiError::NotFound)?;
    sqlx::query_as(
        "SELECT id,name,query_version,parameters,updated_at FROM saved_searches WHERE account_id=$1 AND id=$2",
    )
    .bind(owner)
    .bind(id)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::NotFound)
}

/// A single POST updates the current query and its name, or inserts a copy.
/// No cursor, pending command or rendering state crosses the storage boundary.
pub(in crate::web) async fn manage(
    State(state): State<AppState>,
    user: WebUser,
    raw: Bytes,
) -> Result<Response, ApiError> {
    if !state
        .config
        .web_search
        .available(Some(&user.current.account.username))
    {
        return Err(ApiError::NotFound);
    }
    let pairs = super::super::settings::form_pairs(&raw).map_err(ApiError::BadRequest)?;
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return Ok(session::csrf_rejection());
    }
    let l = user.locale;
    let owner = user.current.account.id;
    let id = field(&pairs, "saved_id").and_then(|v| v.parse::<i64>().ok());
    let action = field(&pairs, "save_action").unwrap_or_default();
    if action == "delete" {
        let id = id.ok_or(ApiError::NotFound)?;
        let result = sqlx::query("DELETE FROM saved_searches WHERE id=$1 AND account_id=$2")
            .bind(id)
            .bind(owner)
            .execute(&state.pool)
            .await?;
        if result.rows_affected() != 1 {
            return Err(ApiError::NotFound);
        }
        return Ok(Redirect::to(&format!("/search?removed={id}")).into_response());
    }
    let name = field(&pairs, "search_label").unwrap_or_default().trim();
    if !matches!(action, "save" | "update" | "copy")
        || name.is_empty()
        || name.chars().count() > 80
        || name.contains(char::is_control)
        || sensitive_link(name)
        || pairs.iter().any(|(_, v)| sensitive_link(v))
    {
        return Err(ApiError::Unprocessable(l.plain("search-problem-invalid")));
    }
    let mut q = Query::parse(&pairs).map_err(|e| ApiError::Unprocessable(super::problem(l, e)))?;
    let pickers = Pickers::load(&state, Some(&user), &q).await?;
    pickers
        .resolve(&mut q, false)
        .map_err(|e| ApiError::Unprocessable(super::problem(l, e)))?;
    pickers
        .pin(&mut q)
        .map_err(|e| ApiError::Unprocessable(super::problem(l, e)))?;
    q.full = false;
    if !saveable(&q)
        || (q.scope == Scope::Settings
            && q.kind() == Some("admin")
            && !super::settings::staff_access(&user))
    {
        return Err(ApiError::Unprocessable(l.plain("search-problem-invalid")));
    }
    let params = serde_urlencoded::to_string(q.params())
        .map_err(|_| ApiError::BadRequest(l.plain("search-problem-invalid")))?;
    let result = if action == "update" {
        let id = id.ok_or(ApiError::NotFound)?;
        let changed=sqlx::query("UPDATE saved_searches SET name=$3,query_version=$4,parameters=$5,updated_at=now() WHERE id=$1 AND account_id=$2")
            .bind(id).bind(owner).bind(name).bind(VERSION).bind(params).execute(&state.pool).await?;
        if changed.rows_affected() != 1 {
            return Err(ApiError::NotFound);
        }
        id
    } else {
        let mut tx = state.pool.begin().await?;
        // Share the account purge lock. Recheck the owner after acquiring
        // it so an in-flight save cannot repopulate a deleted account.
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(owner)
            .execute(&mut *tx)
            .await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM saved_searches WHERE account_id=$1)
                FROM accounts WHERE id=$1 AND suspended_at IS NULL AND deleted_at IS NULL",
        )
        .bind(owner)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound)?;
        if count >= 100 {
            return Err(ApiError::Unprocessable(l.plain("search-saved-limit")));
        }
        let id = plamenu_db::id::next();
        sqlx::query("INSERT INTO saved_searches(id,account_id,name,query_version,parameters) VALUES($1,$2,$3,$4,$5)")
            .bind(id).bind(owner).bind(name).bind(VERSION).bind(params).execute(&mut *tx).await?;
        tx.commit().await?;
        id
    };
    Ok(Redirect::to(&format!("/search?saved={result}")).into_response())
}

pub(super) fn tool(q: &Query, l: Locale, current: Option<&Saved>) -> Html {
    let label = current.map_or_else(
        || {
            if q.text.is_empty() {
                controls::title(l, q.scope)
            } else {
                q.text.chars().take(80).collect()
            }
        },
        |s| s.name.clone(),
    );
    html! {
        details.find-save{
            summary.find-utility {
                (view::icon(if current.is_some(){"pin"}else{"favourite"}))
                (l.text(if current.is_some(){"search-saved-edit"}else{"search-save"}))
            }
            div.find-filters__panel {
                label.find-field{
                    span{(l.text("search-save-label"))}
                    input type="text" name="search_label" maxlength="80" value=(label) autocomplete="off";
                }
                small{(l.text("search-saved-note"))}
                div.find-actions{
                    @if let Some(entry)=current{
                        input type="hidden" name="saved_id" value=(entry.id);
                        button type="submit" formaction="/web/search/saved" name="save_action" value="update"{(l.text("search-saved-update"))}
                        button.button--quiet type="submit" formaction="/web/search/saved" name="save_action" value="copy"{(l.text("search-saved-copy"))}
                    }@else{
                        button type="submit" formaction="/web/search/saved" name="save_action" value="save"{(l.text("search-save-submit"))}
                    }
                }
            }
        }
    }
}

fn home_button(l: Locale, s: &Saved) -> Html {
    html! {
        button.find-utility type="button" hidden data-search-pin=(s.id) data-name=(&s.name)
            data-full=(l.text("search-saved-full")) data-failed=(l.text("search-saved-disabled")) data-added=(l.text("search-saved-added")){
            (view::icon("columns")) (l.text("search-saved-home"))
        }
    }
}

pub(super) fn heading(l: Locale, entry: &Saved) -> Html {
    html! {
        div.find-saved-head data-search-revision=(entry.updated_at.unix_timestamp_nanos()){
            h2{(view::icon("pin")) (&entry.name)}
            (home_button(l,entry))
            a.find-home-link href="/" hidden {(l.text("search-saved-go"))}
            small role="status"{}
        }
    }
}

pub(super) async fn library(
    state: &AppState,
    user: &WebUser,
    removed: Option<i64>,
) -> Result<Html, ApiError> {
    let rows:Vec<Saved>=sqlx::query_as("SELECT id,name,query_version,parameters,updated_at FROM saved_searches WHERE account_id=$1 ORDER BY updated_at DESC,id DESC LIMIT 100")
        .bind(user.current.account.id).fetch_all(&state.pool).await?;
    let l = user.locale;
    // A bookmarked or invented redirect must never unpin a live column.
    // The complete owner list includes unavailable versions as well.
    let gone = removed.filter(|id| *id > 0 && !rows.iter().any(|s| s.id == *id));
    Ok(html! {
        @if let Some(id)=gone {span hidden data-search-removed=(id) {}}
        @if !rows.is_empty(){
            section.find-saved{
                h2{(l.text("search-saved"))}
                div.find-list{
                    @for entry in &rows{
                        @let available=entry.query().ok().filter(|q|super::settings::can_replay(user,q));
                        div.find-saved-row{
                            @if let Some(q)=&available{
                                a href=(entry.path()) data-search-link{
                                    (controls::icon(q.scope))
                                    span{(&entry.name)}
                                }
                            }@else{span{(&entry.name)" · "(l.text("search-saved-unavailable"))}}
                            details{
                                summary{(l.text("search-more"))}
                                @if let Some(q)=&available{
                                    p.find-option{(l.text("search-saved-syntax"))}
                                    code{(q.advanced())}
                                    div.find-actions{
                                        a href=(entry.path()) data-search-link{(l.text("search-saved-edit"))}
                                        (home_button(l,entry))
                                        a.find-home-link href="/" hidden{(l.text("search-saved-go"))}
                                        small role="status"{}
                                    }
                                    small{(l.text("search-saved-home-hint"))}
                                }
                                form method="post" action="/web/search/saved"{
                                    (controls::csrf(Some(user)))
                                    input type="hidden" name="saved_id" value=(entry.id);
                                    button.button--quiet type="submit" name="save_action" value="delete"{(view::icon("delete"))(l.text("search-saved-remove"))}
                                }
                            }
                        }
                    }
                }
            }
        }
        section.find-history hidden data-forget=(l.text("search-history-forget")){
            h2{(l.text("search-history"))}
            div.find-history__list{}
            button.button--quiet type="button" hidden data-history-clear{(l.text("search-history-clear"))}
        }
    })
}
