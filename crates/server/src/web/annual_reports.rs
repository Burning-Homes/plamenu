//! The owner's report archive and a reduced, unlisted share card. Private
//! tags, post URLs and the monthly breakdown never enter the shared HTML.
use super::{
    i18n::Locale,
    layout, pages,
    session::{MaybeWebUser, WebUser, csrf_rejection},
    settings, view,
};
use crate::{AppState, error::ApiError, routes::annual_reports as api};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use maud::{Html, html};
use plamenu_db::{
    account,
    annual_report::{self as db, Report},
};

fn cover(report: &Report, username: &str, l: Locale) -> Html {
    let d = &report.data;
    let character = match d.archetype.as_str() {
        "booster" => "annual-booster",
        "replier" => "annual-replier",
        "pollster" => "annual-pollster",
        "oracle" => "annual-oracle",
        _ => "annual-lurker",
    };
    html! {
        header.year-cover {
            p { "@" (username) " · " (l.text("annual-title")) }
            h2 { (report.year) }
            strong { (l.text(character)) }
            dl {
                div { dt { (l.text("annual-posts")) } dd { (d.months.iter().sum::<i64>()) } }
                div { dt { (l.text("annual-followers")) } dd { (d.followers) } }
            }
        }
    }
}

fn chart(report: &Report, l: Locale) -> Html {
    let max = report.data.months.iter().copied().max().unwrap_or(0).max(1);
    html! {
        figure.year-chart {
            figcaption { (l.text("annual-chart")) }
            ol {
                @for (i, n) in report.data.months.iter().enumerate() {
                    li {
                        span { (n) }
                        svg viewBox="0 0 16 100" preserveAspectRatio="none" aria-hidden="true" {
                            @let height = (100 * n / max).max(i64::from(*n > 0));
                            rect x="0" y=(100 - height) width="16" height=(height) rx="2" {}
                        }
                        span { (l.text(&format!("month-abbr-{}",i + 1))) }
                    }
                }
            }
        }
    }
}

pub async fn page(State(state): State<AppState>, user: WebUser) -> Result<Response, ApiError> {
    let l = user.locale;
    let owner = &user.current.account;
    let rows = db::reports(&state.pool, owner.id, None, false).await?;
    let posts = api::highlights(&state, owner.id, &rows).await?;
    let viewer = owner.id.to_string();
    let ctx = view::Ctx {
        csrf: Some(&user.csrf),
        viewer_id: Some(&viewer),
        return_to: "/annual-reports",
        filter_context: Some(view::FilterContext::Account),
        prefs: pages::view_prefs(&state, Some(&user), &posts).await?,
        locale: l,
        clock: user.clock.clone(),
        admin: user.admin_capabilities(),
    };
    let mut offer = html! {};
    if let Some(year) = api::campaign(&state)
        && !rows.iter().any(|r| r.year == year)
    {
        let running = db::progress(&state.pool, owner.id, year).await?.is_some();
        let eligible = db::eligible(&state.pool, owner.id, year).await?;
        offer = html! { section.year-offer {
            h2 {(year)}
            @if running {
                a href="/annual-reports" {(l.text("annual-refresh"))}
            } @else if eligible {
                p {(l.text("annual-explain"))}
                form method="post" action=(format!("/web/annual-reports/{year}/generate")) {
                    input type="hidden" name="csrf" value=(&user.csrf);
                    button type="submit" {(l.text("annual-generate"))}
                }
            } @else {p {(l.text("annual-ineligible"))}}
        }};
    }
    let title = l.text("annual-title");
    let body = html! {section.column {
        h1 {(&title)}
        (offer)
        @if rows.is_empty() && api::campaign(&state).is_none() {p.empty {(l.text("annual-empty"))}}
        @for report in &rows {
            @let url = api::share_url(&state, &owner.username, report);
            article.year-report id=(format!("year-{}",report.year)) {
                (cover(report, &owner.username, l))
                (chart(report, l))
                @if let Some(tag) = &report.data.hashtag {
                    p.year-tag { (l.text("annual-tag")) " " strong { "#" (tag) } " × " (report.data.tag_count) }
                }
                @if let Some(id) = report.data.top_status.map(|id| id.to_string())
                    && let Some(post) = posts.iter().find(|p| p["id"] == id) {
                    h3 {(l.text("annual-top"))}
                    (view::status_preview(&view::Status(post), &ctx))
                }
                details.year-share {
                    summary {(l.text("annual-share"))}
                    p {(l.text("annual-privacy"))}
                    a href=(&url) { (l.text("annual-preview")) }
                    button type="button" data-copy-link=(&url) {(l.text("annual-copy"))}
                }
            }
        }
    }};
    let unread: Vec<_> = rows.iter().filter(|r| r.unread).map(|r| r.year).collect();
    db::viewed(&state.pool, owner.id, &unread).await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        layout::shell(&title, Some(&user), &body),
    )
        .into_response())
}

pub async fn generate(
    State(state): State<AppState>,
    user: WebUser,
    Path(year): Path<i32>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let pairs = settings::form_pairs(&body).map_err(ApiError::BadRequest)?;
    if !user.csrf_ok(settings::field(&pairs, "csrf").unwrap_or_default()) {
        return Ok(csrf_rejection());
    }
    api::start(&state, user.current.account.id, year, false).await?;
    Ok(settings::redirect_to("/annual-reports"))
}

pub async fn shared(
    State(state): State<AppState>,
    MaybeWebUser(session): MaybeWebUser,
    l: Locale,
    Path((handle, year, key)): Path<(String, i32, String)>,
) -> Result<Response, ApiError> {
    let name = handle.strip_prefix('@').ok_or(ApiError::NotFound)?;
    if session.is_none() && plamenu_db::discovery::allow_list_active(&state.pool).await? {
        return Err(ApiError::NotFound);
    }
    let owner = account::find_local_by_username(&state.pool, name)
        .await?
        .ok_or(ApiError::NotFound)?;
    if owner.suspended()
        || !crate::instance_policy::public_account_visible(
            &state.pool,
            &state.config.domain,
            &owner,
        )
        .await?
    {
        return Err(ApiError::NotFound);
    }
    let report = db::reports(&state.pool, owner.id, Some(year), false)
        .await?
        .pop()
        .filter(|r| r.share_key == key)
        .ok_or(ApiError::NotFound)?;
    let body = html! {
        section.column {
            h1 { (l.text("annual-title")) }
            (cover(&report, &owner.username, l))
        }
    };
    Ok((
        [
            (header::CACHE_CONTROL.as_str(), "private, no-store"),
            ("x-robots-tag", "noindex, nofollow"),
            ("referrer-policy", "no-referrer"),
        ],
        layout::shell_visitor_localized(
            &l.text("annual-title"),
            session.as_ref(),
            pages::anon_nav(&state).await,
            &body,
            l,
        ),
    )
        .into_response())
}
