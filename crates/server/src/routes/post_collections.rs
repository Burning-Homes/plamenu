//! Client endpoints for ordered post collections. IDs are decimal strings.
use super::params::parse_body;
use crate::{
    AppState,
    auth::CurrentUser,
    entities,
    error::ApiError,
    post_collections::{self as pc, Change, Edit},
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::HeaderMap,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, Default)]
pub struct Read {
    pub page: Option<usize>,
    pub refresh: Option<String>,
}

pub async fn index(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    user.require_scope("read:collections")?;
    let viewer = Some(user.account.id);
    let actor = pc::owner(&state, id, viewer).await?;
    pc::discover(&state, &actor, user.account.id).await?;
    let lists = pc::list(&state, &actor, viewer).await?;
    Ok(Json(Value::Array(
        lists.iter().map(pc::Collection::summary).collect(),
    )))
}

pub async fn show(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    Query(q): Query<Read>,
) -> Result<Json<Value>, ApiError> {
    user.require_scope("read:collections")?;
    user.require_scope("read:statuses")?;
    let viewer = Some(user.account.id);
    let (c, _) = pc::find(&state, id, viewer).await?;
    let c = pc::refresh(
        &state,
        c,
        viewer,
        super::params::truthy(q.refresh.as_deref()),
    )
    .await?;
    let rows = pc::posts(&state, &c, viewer).await?;
    let offset = q
        .page
        .unwrap_or(1)
        .saturating_sub(1)
        .saturating_mul(pc::PAGE);
    let items = rows.get(offset..).unwrap_or_default();
    let mut result = c.summary();
    result["total_items"] = json!(rows.len());
    result["statuses"] = json!(
        entities::render_statuses(
            &state.pool,
            &state.config.domain,
            &items[..items.len().min(pc::PAGE)],
            viewer
        )
        .await?
    );
    Ok(Json(result))
}

async fn write(
    state: &AppState,
    user: &CurrentUser,
    key: Option<i64>,
    op: Change,
) -> Result<Json<Value>, ApiError> {
    user.require_scope("write:collections")?;
    let row = pc::change(state, &user.account, key, op).await?;
    Ok(Json(row.summary()))
}

pub async fn create(
    State(state): State<AppState>,
    user: CurrentUser,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    write(
        &state,
        &user,
        None,
        Change::Edit(parse_body(&headers, &body)?),
    )
    .await
}
pub async fn update(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    write(
        &state,
        &user,
        Some(id),
        Change::Edit(parse_body(&headers, &body)?),
    )
    .await
}
pub async fn delete(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    write(&state, &user, Some(id), Change::Delete).await
}
pub async fn add(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(id): Path<i64>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let fields: Edit = parse_body(&headers, &body)?;
    let sid = fields
        .status_id
        .and_then(|s| s.parse().ok())
        .ok_or(ApiError::NotFound)?;
    write(&state, &user, Some(id), Change::Add(sid)).await
}
pub async fn remove(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, sid)): Path<(i64, i64)>,
) -> Result<Json<Value>, ApiError> {
    user.require_scope("write:collections")?;
    let (c, _) = pc::find(&state, id, Some(user.account.id)).await?;
    if c.owner_id != user.account.id {
        pc::withdraw(&state, &user.account, id, sid).await?;
        return Ok(Json(json!({})));
    }
    write(&state, &user, Some(id), Change::Remove(sid)).await
}
#[derive(Deserialize)]
struct Move {
    direction: String,
}
pub async fn reorder(
    State(state): State<AppState>,
    user: CurrentUser,
    Path((id, sid)): Path<(i64, i64)>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let body: Move = parse_body(&headers, &body)?;
    let up = match body.direction.as_str() {
        "up" => true,
        "down" => false,
        _ => return Err(ApiError::BadRequest("Invalid direction".into())),
    };
    write(&state, &user, Some(id), Change::Move(sid, up)).await
}
