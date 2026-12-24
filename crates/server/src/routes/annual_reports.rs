//! Mastodon schema 2 annual reports. Generation is explicit and scoped to the
//! signed-in account. Older reports remain readable outside the campaign.
use crate::{
    AppState,
    auth::{CurrentUser, generate_secret},
    entities::{account_json, render_statuses},
    error::ApiError,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use plamenu_db::{
    annual_report::{self as db, Report},
    status,
};
use serde_json::{Value, json};
use time::{Month, OffsetDateTime};

fn campaign_at(now: OffsetDateTime) -> Option<i32> {
    (now.month() == Month::December && now.day() >= 10).then_some(now.year())
}

pub(crate) fn campaign(state: &AppState) -> Option<i32> {
    if state.config.wrapstodon {
        campaign_at(OffsetDateTime::now_utc())
    } else {
        None
    }
}

pub(crate) fn share_url(state: &AppState, username: &str, report: &Report) -> String {
    format!(
        "https://{}/@{username}/wrapstodon/{}/{}",
        state.config.domain, report.year, report.share_key
    )
}

/// Recheck visibility at read time. A deleted top post must never be
/// resurrected by a snapshot, even as a soft-delete placeholder.
pub(crate) async fn highlights(
    state: &AppState,
    owner: i64,
    rows: &[Report],
) -> Result<Vec<Value>, ApiError> {
    let ids: Vec<_> = rows.iter().filter_map(|r| r.data.top_status).collect();
    let mut posts = status::find_by_ids(&state.pool, &ids).await?;
    let deleted = status::deleted_ids(&state.pool, &ids).await?;
    posts.retain(|p| {
        p.account_id == owner
            && !deleted.contains(&p.id)
            && matches!(p.visibility.as_str(), "public" | "unlisted")
    });
    render_statuses(&state.pool, &state.config.domain, &posts, Some(owner)).await
}

async fn response(
    state: &AppState,
    user: &CurrentUser,
    year: Option<i32>,
) -> Result<Json<Value>, ApiError> {
    user.require_scope("read:accounts")?;
    let owner = &user.account;
    let rows = db::reports(&state.pool, owner.id, year, year.is_none()).await?;
    if rows.is_empty() {
        if year.is_some() {
            return Err(ApiError::NotFound);
        }
        return Ok(Json(
            json!({"annual_reports":[],"accounts":[],"statuses":[]}),
        ));
    }
    let account = account_json(&state.pool, &state.config.domain, owner, Some(owner.id)).await?;
    let posts = highlights(state, owner.id, &rows).await?;
    let reports: Vec<_> = rows
        .iter()
        .map(|report| {
            let data = &report.data;
            let top = data
                .top_status
                .map(|id| id.to_string())
                .filter(|id| posts.iter().any(|post| post["id"] == *id));
            let tags: Vec<_> = data
                .hashtag
                .iter()
                .map(|name| json!({"name": name, "count": data.tag_count}))
                .collect();
            json!({
                "year": report.year,
                "account_id": owner.id.to_string(),
                "schema_version": 2,
                "share_url": share_url(state, &owner.username, report),
                "data": {
                    "archetype": data.archetype,
                    "top_hashtags": tags,
                    "time_series": [{
                        "month": 12,
                        "statuses": data.months.iter().sum::<i64>(),
                        "followers": data.followers,
                    }],
                    "top_statuses": {"by_reblogs": top, "by_favourites": null, "by_replies": null},
                }
            })
        })
        .collect();
    Ok(Json(
        json!({"annual_reports":reports,"accounts":[account],"statuses":posts}),
    ))
}

pub async fn index(
    State(state): State<AppState>,
    user: CurrentUser,
) -> Result<Json<Value>, ApiError> {
    response(&state, &user, None).await
}

pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(year): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    response(&state, &user, Some(year)).await
}

pub async fn read(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(year): Path<i32>,
) -> Result<Json<Value>, ApiError> {
    user.require_scope("write:accounts")?;
    if !db::mark_read(&state.pool, user.account.id, year).await? {
        return Err(ApiError::NotFound);
    }
    Ok(Json(json!({})))
}

fn headers(id: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(
        "mastodon-async-refresh",
        format!("id=\"{id}\", retry=2")
            .parse()
            .expect("base64url refresh id"),
    );
    h
}

pub async fn state(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(year): Path<i32>,
) -> Result<Response, ApiError> {
    user.require_scope("read:accounts")?;
    let owner = user.account.id;
    let status = match db::progress(&app.pool, owner, year).await? {
        Some((_, true)) => "available",
        Some((id, false)) => {
            return Ok((headers(&id), Json(json!({"state":"generating"}))).into_response());
        }
        None if campaign(&app) == Some(year) && db::eligible(&app.pool, owner, year).await? => {
            "eligible"
        }
        None => "ineligible",
    };
    Ok(Json(json!({"state":status})).into_response())
}

async fn finish(app: &AppState, owner: i64, year: i32, id: &str) -> Result<(), ApiError> {
    if let Err(err) = db::generate(&app.pool, owner, year, id, &generate_secret()).await {
        db::release(&app.pool, id).await?;
        return Err(err.into());
    }
    Ok(())
}

pub(crate) async fn start(
    app: &AppState,
    owner: i64,
    year: i32,
    background: bool,
) -> Result<Option<String>, ApiError> {
    if campaign(app) != Some(year) {
        return Ok(None);
    }
    if let Some((id, ready)) = db::progress(&app.pool, owner, year).await? {
        return Ok((!ready).then_some(id));
    }
    if !db::eligible(&app.pool, owner, year).await? {
        return Ok(None);
    }
    let id = format!("annual-{}", generate_secret());
    if !db::claim(&app.pool, owner, year, &id).await? {
        return Ok(db::progress(&app.pool, owner, year)
            .await?
            .and_then(|(key, ready)| (!ready).then_some(key)));
    }
    if background {
        let state = app.clone();
        let key = id.clone();
        tokio::spawn(async move {
            if let Err(err) = finish(&state, owner, year, &key).await {
                tracing::error!(?err, "annual report generation failed");
            }
        });
    } else {
        finish(app, owner, year, &id).await?;
    }
    Ok(Some(id))
}

pub async fn generate(
    State(app): State<AppState>,
    user: CurrentUser,
    Path(year): Path<i32>,
) -> Result<Response, ApiError> {
    user.require_scope("write:accounts")?;
    Ok(match start(&app, user.account.id, year, true).await? {
        Some(id) => (StatusCode::ACCEPTED, headers(&id)).into_response(),
        None => Json(json!({})).into_response(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;
    #[test]
    fn campaign_window_is_utc() {
        assert_eq!(campaign_at(datetime!(2026-12-09 23:59 UTC)), None);
        assert_eq!(campaign_at(datetime!(2026-12-10 00:00 UTC)), Some(2026));
        assert_eq!(campaign_at(datetime!(2026-12-31 23:59 UTC)), Some(2026));
        assert_eq!(campaign_at(datetime!(2027-01-01 00:00 UTC)), None);
    }
}
