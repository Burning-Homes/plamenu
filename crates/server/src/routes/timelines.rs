//! `/api/v1/timelines/*`.

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, header};
use axum::response::IntoResponse;
use plamenu_db::status::{self, Status};
use plamenu_db::user::{self, TimelineOrder};
use serde::Deserialize;
use serde_json::Value;

use crate::auth::{CurrentUser, MaybeUser};
use crate::entities::render_statuses;
use crate::error::ApiError;
use crate::state::AppState;

const DEFAULT_LIMIT: i64 = 20;
const MAX_LIMIT: i64 = 40;

async fn render_live_rows(
    state: &AppState,
    statuses: &[Status],
    viewer_id: Option<i64>,
) -> Result<Vec<Value>, ApiError> {
    let mut entities =
        render_statuses(&state.pool, &state.config.domain, statuses, viewer_id).await?;
    if crate::live_refresh::refresh_rendered_statuses(state, &entities).await {
        entities = render_statuses(&state.pool, &state.config.domain, statuses, viewer_id).await?;
    }
    Ok(entities)
}

#[derive(Deserialize)]
pub struct TimelineParams {
    pub max_id: Option<i64>,
    pub limit: Option<i64>,
    min_id: Option<i64>,
    since_id: Option<i64>,
    only_media: Option<String>,
    remote: Option<String>,
    #[serde(default)]
    pub local: Option<String>,
}

fn limit_of(params: &TimelineParams) -> i64 {
    params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

/// The viewer's timeline-ordering preference; anonymous viewers read in the
/// default (publish-time) order.
pub(super) async fn order_for(
    state: &AppState,
    user_id: Option<i64>,
) -> Result<TimelineOrder, ApiError> {
    let Some(user_id) = user_id else {
        return Ok(TimelineOrder::default());
    };
    Ok(user::settings_by_user_id(&state.pool, user_id)
        .await?
        .map_or_default(|settings| settings.timeline_order))
}

impl TimelineParams {
    fn page(&self) -> status::FeedPage {
        use super::params::truthy;
        let local = truthy(self.local.as_deref());
        let remote = truthy(self.remote.as_deref());
        status::FeedPage {
            max_id: self.max_id,
            since_id: self.since_id,
            min_id: self.min_id,
            local: local && !remote,
            remote: remote && !local,
            only_media: truthy(self.only_media.as_deref()),
        }
    }

    fn filters(&self, tags: &plamenu_db::tag::TagFilters) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in [
            ("local", &self.local),
            ("remote", &self.remote),
            ("only_media", &self.only_media),
        ] {
            if let Some(v) = value {
                query.append_pair(key, v);
            }
        }
        for (key, terms) in [
            ("any[]", &tags.any),
            ("all[]", &tags.all),
            ("none[]", &tags.none),
        ] {
            for term in terms {
                query.append_pair(key, term);
            }
        }
        query.finish()
    }
}

fn tag_filters(raw: Option<&str>) -> plamenu_db::tag::TagFilters {
    let mut filters = plamenu_db::tag::TagFilters::default();
    for (k, v) in url::form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        let (tags, cap) = match k.as_ref() {
            // The path tag occupies the first of four alternatives.
            "any[]" | "any" => (&mut filters.any, 3),
            "all[]" | "all" => (&mut filters.all, 4),
            "none[]" | "none" => (&mut filters.none, 4),
            _ => continue,
        };
        let name = v.trim().trim_start_matches('#').to_lowercase();
        if !name.is_empty() && tags.len() < cap && !tags.contains(&name) {
            tags.push(name);
        }
    }
    filters
}

#[derive(Deserialize, Default)]
pub(crate) struct HomeQuery {
    pub max_id: Option<i64>,
    min_id: Option<i64>,
    since_id: Option<i64>,
    limit: Option<i64>,
    exclude_reblogs: Option<String>,
    exclude_replies: Option<String>,
    exclude_quotes: Option<String>,
    exclude_direct: Option<String>,
}

impl HomeQuery {
    pub(crate) fn options(&self, prefs: &user::UserSettings) -> status::HomeOptions {
        use super::params::truthy;
        status::HomeOptions {
            exclude_reblogs: truthy(self.exclude_reblogs.as_deref()),
            exclude_replies: truthy(self.exclude_replies.as_deref()),
            exclude_quotes: truthy(self.exclude_quotes.as_deref()),
            hide_own_posts: !prefs.display_own_posts,
            hide_own_boosts: !prefs.display_own_boosts,
            ..Default::default()
        }
    }

    pub(crate) fn filters(&self) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in [
            ("exclude_reblogs", &self.exclude_reblogs),
            ("exclude_replies", &self.exclude_replies),
            ("exclude_quotes", &self.exclude_quotes),
            ("exclude_direct", &self.exclude_direct),
        ] {
            if let Some(value) = value {
                query.append_pair(name, value);
            }
        }
        query.finish()
    }
}

/// `GET /api/v1/timelines/home`.
pub async fn home(
    State(state): State<AppState>,
    current: CurrentUser,
    Query(params): Query<HomeQuery>,
) -> Result<impl IntoResponse, ApiError> {
    current.require_scope("read:statuses")?;
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let prefs = user::settings_by_user_id(&state.pool, current.user.id)
        .await?
        .unwrap_or_default();
    let options = status::HomeOptions {
        min_id: params.min_id,
        since_id: params.since_id,
        include_direct: matches!(
            params.exclude_direct.as_deref(),
            Some("0" | "false" | "off" | "FALSE")
        ),
        ..params.options(&prefs)
    };
    let statuses = status::home_page(
        &state.pool,
        current.account.id,
        prefs.timeline_order,
        params.max_id,
        limit,
        options,
    )
    .await?;
    let entities = render_live_rows(&state, &statuses, Some(current.account.id)).await?;
    let headers = page_links(
        &state.config.domain,
        "/api/v1/timelines/home",
        limit,
        &statuses,
        &params.filters(),
    );
    Ok((headers, Json(entities)))
}

/// Carry filters in both directions, replacing the previous cursor.
pub(super) fn page_links(
    domain: &str,
    path: &str,
    limit: i64,
    statuses: &[Status],
    filters: &str,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Some(first) = statuses.first() {
        let mut base = format!("https://{domain}{path}?limit={limit}");
        if !filters.is_empty() {
            base.push('&');
            base.push_str(filters);
        }
        let mut links = Vec::new();
        if statuses.len() == usize::try_from(limit).unwrap_or_default()
            && let Some(last) = statuses.last()
        {
            links.push(format!(r#"<{base}&max_id={}>; rel="next""#, last.id));
        }
        links.push(format!(r#"<{base}&min_id={}>; rel="prev""#, first.id));
        if let Ok(value) = links.join(", ").parse() {
            headers.insert(header::LINK, value);
        }
    }
    headers
}

/// `GET /api/v1/timelines/tag/{hashtag}` — public statuses carrying a tag.
pub async fn tag(
    State(state): State<AppState>,
    viewer: MaybeUser,
    axum::extract::Path(hashtag): axum::extract::Path<String>,
    axum::extract::RawQuery(raw): axum::extract::RawQuery,
    Query(params): Query<TimelineParams>,
) -> Result<impl IntoResponse, ApiError> {
    let viewer = viewer.require_preview(state.timeline_preview_tag().await)?;
    if let Some(viewer) = &viewer {
        viewer.require_scope("read:statuses")?;
    }
    let limit = limit_of(&params);
    let viewer_id = viewer.as_ref().map(|v| v.account.id);
    let order = order_for(&state, viewer.as_ref().map(|v| v.user.id)).await?;
    let tags = tag_filters(raw.as_deref());
    let statuses = plamenu_db::tag::timeline_page(
        &state.pool,
        &hashtag,
        viewer_id,
        order,
        &params.page(),
        &tags,
        limit,
    )
    .await?;
    let entities = render_live_rows(&state, &statuses, viewer_id).await?;
    let encoded: String = url::form_urlencoded::byte_serialize(hashtag.as_bytes()).collect();
    let path = format!("/api/v1/timelines/tag/{encoded}");
    let headers = page_links(
        &state.config.domain,
        &path,
        limit,
        &statuses,
        &params.filters(&tags),
    );
    Ok((headers, Json(entities)))
}

/// `GET /api/v1/timelines/public` (`?local=true` for the local timeline).
/// Anonymous reads require the matching per-type preview flag; otherwise 401.
pub async fn public(
    State(state): State<AppState>,
    viewer: MaybeUser,
    Query(params): Query<TimelineParams>,
) -> Result<impl IntoResponse, ApiError> {
    let limit = limit_of(&params);
    let page = params.page();
    let local_only = page.local;
    let preview = if local_only {
        state.timeline_preview_local().await
    } else {
        state.timeline_preview_federated().await
    };
    let viewer = viewer.require_preview(preview)?;
    if let Some(viewer) = &viewer {
        viewer.require_scope("read:statuses")?;
    }
    let viewer_id = viewer.as_ref().map(|v| v.account.id);
    let order = order_for(&state, viewer.as_ref().map(|v| v.user.id)).await?;
    let statuses = status::public_page(
        &state.pool,
        viewer_id,
        state.public_timeline_replies().await,
        order,
        &page,
        limit,
    )
    .await?;
    let entities = render_live_rows(&state, &statuses, viewer_id).await?;
    let headers = page_links(
        &state.config.domain,
        "/api/v1/timelines/public",
        limit,
        &statuses,
        &params.filters(&plamenu_db::tag::TagFilters::default()),
    );
    Ok((headers, Json(entities)))
}
