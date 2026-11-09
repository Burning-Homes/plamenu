//! The home server issues a one-use, room-specific identity grant. The host
//! redeems it directly over HTTPS. Local session credentials stay at home.
use super::{
    ApiError, AppState, Identity, Json, Room, Value, generate_secret, hash_secret, json,
    same_origin,
};
use crate::web::session::WebUser;
use axum::{extract::State, http::HeaderMap};
use std::time::{Duration, Instant};
use url::Url;

const STANDALONE_REDEEM_PATH: &str = "/chat/api/handoff/redeem";
const PLUGIN_REDEEM_PATH: &str = "/plugins/xxivchat/router/api/handoff/redeem";

/// Only dedicated issuer endpoints can vouch for a home account.
fn redemption_path(proof: &Value) -> Option<&'static str> {
    match proof.get("redeemPath") {
        Some(value) => match value.as_str()? {
            STANDALONE_REDEEM_PATH => Some(STANDALONE_REDEEM_PATH),
            PLUGIN_REDEEM_PATH => Some(PLUGIN_REDEEM_PATH),
            _ => None,
        },
        None if proof["software"] == "peertube" => Some(PLUGIN_REDEEM_PATH),
        None => Some(STANDALONE_REDEEM_PATH),
    }
}

pub(super) struct Grant {
    identity: Value,
    room: String,
    issued: Instant,
}
pub async fn issue(
    State(state): State<AppState>,
    user: WebUser,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    same_origin(&state, &headers)?;
    user.current.require_scope("write:statuses")?;
    let id = body["statusId"]
        .as_str()
        .and_then(|s| s.parse::<i64>().ok())
        .ok_or(ApiError::NotFound)?;
    let status = plamenu_db::status::find_by_id(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !crate::entities::can_view(&state.pool, &status, Some(user.current.account.id)).await? {
        return Err(ApiError::NotFound);
    }
    let href = sqlx::query_scalar!(
        "SELECT discussion_url FROM remote_video_presentation WHERE status_id=$1",
        id
    )
    .fetch_optional(&state.pool)
    .await?
    .flatten()
    .ok_or(ApiError::NotFound)?;
    if body["room"] != href {
        return Err(ApiError::NotFound);
    }
    let key = generate_secret();
    let mut grants = state.chat.grants.lock().await;
    grants.retain(|_, g| g.issued.elapsed() < Duration::from_secs(30));
    if grants.len() >= 4096 {
        return Err(ApiError::TooManyRequests);
    }
    let a = &user.current.account;
    let profile = format!("https://{}/@{}", state.config.domain, a.username);
    let identity = json!({
        "id": a.id.to_string(),
        "displayName": if a.display_name.is_empty() { &a.username } else { &a.display_name },
        "actorUrl": profile
    });
    grants.insert(
        hash_secret(&key),
        Grant {
            room: href,
            issued: Instant::now(),
            identity,
        },
    );
    Ok(Json(json!({
        "issuer": format!("https://{}", state.config.domain),
        "software": "plamenu",
        "redeemPath": STANDALONE_REDEEM_PATH,
        "token": key
    })))
}
pub async fn redeem(
    State(state): State<AppState>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let key = body["token"]
        .as_str()
        .filter(|s| s.len() == 43)
        .ok_or(ApiError::NotFound)?;
    let grant = state
        .chat
        .grants
        .lock()
        .await
        .remove(&hash_secret(key))
        .filter(|g| g.issued.elapsed() < Duration::from_secs(30) && body["room"] == g.room)
        .ok_or(ApiError::NotFound)?;
    Ok(Json(grant.identity))
}
pub(super) async fn verify(
    state: &AppState,
    room: &Room,
    proof: &Value,
) -> Result<Identity, ApiError> {
    let denied = || {
        ApiError::Unauthorized(
            crate::web::i18n::Locale::current().plain("web-error-chat-sign-in-expired"),
        )
    };
    let origin = Url::parse(proof["issuer"].as_str().ok_or_else(denied)?).map_err(|_| denied())?;
    if origin.scheme() != "https"
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !origin.username().is_empty()
        || origin.password().is_some()
    {
        return Err(denied());
    }
    plamenu_federation::guard::check_url_syntax(&origin, state.config.allow_private_fetch)
        .map_err(|_| denied())?;
    if !plamenu_db::instance_policy::domain_allows_federation(
        &state.pool,
        origin.host_str().ok_or_else(denied)?,
    )
    .await?
    {
        return Err(denied());
    }
    let path = redemption_path(proof).ok_or_else(denied)?;
    let token = proof["token"]
        .as_str()
        .filter(|v| v.len() == 43)
        .ok_or_else(denied)?;
    let response = super::oauth::client(state.config.allow_private_fetch)?
        .post(origin.join(path).map_err(|_| denied())?)
        .json(&json!({"token":token,"room":format!("https://{}/chat/{}",state.config.domain,room.uuid)}))
        .send().await.map_err(|_| ApiError::BadGateway("Home instance unavailable".into()))?;
    if matches!(response.status().as_u16(), 401 | 403 | 404) {
        return Err(denied());
    }
    let profile = super::oauth::read_response(response).await?;
    let id = profile["id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 64 && !s.contains(':'))
        .ok_or_else(denied)?;
    let actor =
        Url::parse(profile["actorUrl"].as_str().ok_or_else(denied)?).map_err(|_| denied())?;
    if actor.scheme() != "https"
        || actor.origin() != origin.origin()
        || !actor.username().is_empty()
        || actor.password().is_some()
    {
        return Err(denied());
    }
    let mut user = Identity::new(
        "fediverse",
        &format!("{}:{id}", origin.authority()),
        &super::clean_name(profile["displayName"].as_str().unwrap_or("Member")),
    );
    user.actor_url = Some(actor.to_string());
    let software = match proof["software"].as_str() {
        Some("peertube") => Some("PeerTube"),
        Some("plamenu") => Some("Plamenu"),
        _ => None,
    };
    let origin = origin.origin().ascii_serialization();
    user.profile = json!({"instance":{"url":origin,"name":software}});
    sqlx::query!(
        "INSERT INTO live_chat_profiles(subject_key,origin,software,emoji_codes,emoji_urls)
        VALUES($1,$2,$3,'{}','{}') ON CONFLICT(subject_key) DO UPDATE SET refreshed_at=now()",
        user.subject_key,
        origin,
        software
    )
    .execute(&state.pool)
    .await?;
    Ok(user)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xxiv_handoff_accepts_protocol_routes_and_legacy_issuers() {
        assert_eq!(
            redemption_path(&json!({"software":"independent","redeemPath":PLUGIN_REDEEM_PATH})),
            Some(PLUGIN_REDEEM_PATH)
        );
        assert_eq!(
            redemption_path(&json!({"software":"peertube"})),
            Some(PLUGIN_REDEEM_PATH)
        );
        assert_eq!(redemption_path(&json!({})), Some(STANDALONE_REDEEM_PATH));
        for path in [
            json!(null),
            json!("/uploads/profile.json"),
            json!("https://other.test/chat/api/handoff/redeem"),
        ] {
            assert_eq!(
                redemption_path(&json!({"software":"peertube","redeemPath":path})),
                None
            );
        }
    }
}
