//! Short-lived browser-bound OAuth state. The provider token is used once to
//! verify the account. Only a chat session is issued to the browser.
use super::{
    ApiError, AppState, Identity, clean_name, generate_secret, hash_secret, room, same_origin,
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Redirect, Response},
};
use maud::html;
use plamenu_federation::guard::{SafeResolver, check_url_syntax};
use reqwest::{Client, RequestBuilder, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[derive(Clone)]
struct App {
    id: String,
    secret: String,
}
struct Flow {
    room: String,
    origin: Url,
    app: Option<App>,
    verifier: String,
    issued: Instant,
}
struct FrameSession {
    room: String,
    session_hash: String,
    started: Instant,
}

#[derive(Default)]
pub(super) struct Logins {
    frames: Mutex<HashMap<String, FrameSession>>,
    flows: Mutex<HashMap<String, Flow>>,
    apps: Mutex<HashMap<String, App>>,
}

fn invalid() -> ApiError {
    ApiError::BadRequest(
        crate::web::i18n::Locale::current()
            .plain("web-error-fediverse-sign-in-failed-check-your-instance-address-and"),
    )
}
fn remote_error() -> ApiError {
    ApiError::BadGateway("Your instance could not complete sign-in".into())
}
pub(super) fn client(private: bool) -> Result<Client, ApiError> {
    Client::builder()
        .dns_resolver(SafeResolver::shared(private))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|_| remote_error())
}
pub(super) async fn read(request: RequestBuilder) -> Result<Value, ApiError> {
    let response = request
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|_| remote_error())?;
    read_response(response).await
}

pub(super) async fn read_response(response: reqwest::Response) -> Result<Value, ApiError> {
    let mut response = response.error_for_status().map_err(|_| remote_error())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| remote_error())? {
        if bytes.len() + chunk.len() > 262_144 {
            return Err(remote_error());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| remote_error())
}
fn field<'a>(value: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 4096)
        .ok_or_else(remote_error)
}
fn endpoint(url: &Url, path: &str) -> Result<Url, ApiError> {
    url.join(path).map_err(|_| invalid())
}
fn callback_url(state: &AppState) -> String {
    format!("https://{}/chat/oauth/callback", state.config.domain)
}
#[derive(Deserialize)]
pub struct Start {
    instance: String,
    video: String,
}
pub async fn start(
    State(state): State<AppState>,
    Query(q): Query<Start>,
) -> Result<Response, ApiError> {
    room(&state, &q.video).await?;
    let origin = Url::parse(&q.instance).map_err(|_| invalid())?;
    if origin.scheme() != "https"
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.path() != "/"
        || origin.query().is_some()
        || origin.fragment().is_some()
    {
        return Err(invalid());
    }
    check_url_syntax(&origin, state.config.allow_private_fetch).map_err(|_| invalid())?;
    if !plamenu_db::instance_policy::domain_allows_federation(
        &state.pool,
        origin.host_str().ok_or_else(invalid)?,
    )
    .await?
    {
        return Err(invalid());
    }
    let client = client(state.config.allow_private_fetch)?;
    let state_key = sqlx::query_scalar!(r#"SELECT gen_random_uuid()::text AS "nonce!""#)
        .fetch_one(&state.pool)
        .await?;
    let verifier = generate_secret();
    let callback = callback_url(&state);
    let mut app = state
        .chat
        .logins
        .apps
        .lock()
        .await
        .get(origin.as_str())
        .cloned();
    let miauth = app.is_none()
        && read(client.post(endpoint(&origin, "api/meta")?).json(&json!({})))
            .await
            .is_ok_and(|meta| meta["version"].is_string() && meta["features"].is_object());
    let mut url;
    if miauth {
        url = endpoint(&origin, &format!("miauth/{state_key}"))?;
        url.query_pairs_mut().extend_pairs([
            ("name", "Plamenu Chat"),
            ("callback", &callback),
            ("permission", "read:account"),
        ]);
    } else {
        if app.is_none() {
            let result = read(client.post(endpoint(&origin, "api/v1/apps")?).form(&[
                ("client_name", "Plamenu Chat"),
                ("redirect_uris", &callback),
                ("scopes", "read:accounts"),
            ]))
            .await?;
            let registered = App {
                id: field(&result, "client_id")?.into(),
                secret: field(&result, "client_secret")?.into(),
            };
            let mut apps = state.chat.logins.apps.lock().await;
            if apps.len() < 512 {
                apps.insert(origin.to_string(), registered.clone());
            }
            app = Some(registered);
        }
        url = endpoint(&origin, "oauth/authorize")?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", &app.as_ref().expect("registered").id),
            ("scope", "read:accounts"),
            ("redirect_uri", &callback),
            ("state", &state_key),
            ("code_challenge", &hash_secret(&verifier)),
            ("code_challenge_method", "S256"),
        ]);
    }
    let mut flows = state.chat.logins.flows.lock().await;
    flows.retain(|_, v| v.issued.elapsed() < Duration::from_secs(600));
    if flows.len() >= 1024 {
        return Err(ApiError::TooManyRequests);
    }
    flows.insert(
        hash_secret(&state_key),
        Flow {
            room: q.video,
            origin,
            app,
            verifier,
            issued: Instant::now(),
        },
    );
    Ok(([(header::SET_COOKIE,format!("chat_flow={state_key}; Path=/chat/oauth; Secure; HttpOnly; SameSite=Lax; Max-Age=600"))],Redirect::to(url.as_str())).into_response())
}
#[derive(Deserialize)]
pub struct Callback {
    state: Option<String>,
    session: Option<String>,
    code: Option<String>,
}
pub async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<Callback>,
) -> Result<Response, ApiError> {
    let key = q.state.or(q.session).ok_or_else(invalid)?;
    if super::super::session::cookie_value(&headers, "chat_flow") != Some(key.as_str()) {
        return Err(invalid());
    }
    let flow = state
        .chat
        .logins
        .flows
        .lock()
        .await
        .remove(&hash_secret(&key))
        .filter(|flow| flow.issued.elapsed() < Duration::from_secs(600))
        .ok_or_else(invalid)?;
    let client = client(state.config.allow_private_fetch)?;
    let misskey = flow.app.is_none();
    let (profile, name, avatar, profile_url) = if let Some(app) = flow.app {
        let token = read(client.post(endpoint(&flow.origin, "oauth/token")?).form(&[
            ("grant_type", "authorization_code"),
            ("code", q.code.as_deref().ok_or_else(invalid)?),
            ("client_id", &app.id),
            ("client_secret", &app.secret),
            ("redirect_uri", &callback_url(&state)),
            ("code_verifier", &flow.verifier),
            ("scope", "read:accounts"),
        ]))
        .await?;
        let profile = read(
            client
                .get(endpoint(
                    &flow.origin,
                    "api/v1/accounts/verify_credentials",
                )?)
                .bearer_auth(field(&token, "access_token")?),
        )
        .await?;
        let name = profile["display_name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or(profile["acct"].as_str())
            .unwrap_or("Member")
            .to_owned();
        let avatar = profile["avatar"].as_str().map(str::to_owned);
        let url = field(&profile, "url")?.to_owned();
        (profile, name, avatar, url)
    } else {
        let result = read(
            client
                .post(endpoint(&flow.origin, &format!("api/miauth/{key}/check"))?)
                .json(&json!({})),
        )
        .await?;
        if result["ok"] != true || !result["token"].is_string() {
            return Err(invalid());
        }
        let profile = result["user"].clone();
        let username = field(&profile, "username")?;
        let mut url = flow.origin.clone();
        url.path_segments_mut()
            .map_err(|()| invalid())?
            .push(&format!("@{username}"));
        let name = profile["name"].as_str().unwrap_or(username).to_owned();
        let avatar = profile["avatarUrl"].as_str().map(str::to_owned);
        (profile, name, avatar, url.to_string())
    };
    let url = Url::parse(&profile_url).map_err(|_| invalid())?;
    if url.origin() != flow.origin.origin()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(invalid());
    }
    let mut user = Identity::new(
        "fediverse",
        &format!("{}:{}", flow.origin.authority(), field(&profile, "id")?),
        &clean_name(&name),
    );
    user.actor_url = Some(url.to_string());
    if let Some(url) = avatar {
        user.avatar_url = super::profile::image_link(&state, &flow.origin, &url).await?;
    }
    super::profile::remember(&state, &client, &flow.origin, &user, &profile, misskey).await?;
    let session = generate_secret();
    sqlx::query!("DELETE FROM live_chat_logins WHERE expires_at<=now()")
        .execute(&state.pool)
        .await?;
    sqlx::query!("INSERT INTO live_chat_logins(token_hash,subject_key,display_name,actor_url,avatar_url,expires_at) VALUES($1,$2,$3,$4,$5,now()+interval '30 days')",hash_secret(&session),user.subject_key,user.display_name,url.as_str(),user.avatar_url).execute(&state.pool).await?;
    let frame_key = issue_frame_session(&state, flow.room, &session).await;
    Ok(([(header::SET_COOKIE,format!("chat_session={session}; Path=/chat; Secure; HttpOnly; SameSite=Lax; Max-Age=2592000")),
        (header::CACHE_CONTROL,"private, no-store".into())],
        html!{p lang=(super::super::i18n::Locale::from_headers(&headers).tag()) {(super::super::i18n::Locale::from_headers(&headers).text_with("chat-signed-in-as", &[("name", user.display_name.as_str())].into_iter().collect()))} script data-frame-session=[frame_key] src="/assets/chat/signed-in.js" {}}).into_response())
}
async fn issue_frame_session(state: &AppState, room: String, session: &str) -> Option<String> {
    let frame_key = generate_secret();
    let mut frames = state.chat.logins.frames.lock().await;
    frames.retain(|_, active| active.started.elapsed() < Duration::from_secs(7200));
    if frames.len() < 4096 {
        frames.insert(
            hash_secret(&frame_key),
            FrameSession {
                room,
                session_hash: hash_secret(session),
                started: Instant::now(),
            },
        );
        Some(frame_key)
    } else {
        None
    }
}

pub(super) async fn frame_login(
    state: &AppState,
    room: &str,
    token: Option<&str>,
) -> Option<String> {
    let value = token.filter(|v| v.len() == 43)?;
    let frames = state.chat.logins.frames.lock().await;
    frames
        .get(&hash_secret(value))
        .filter(|f| f.room == room && f.started.elapsed() < Duration::from_secs(7200))
        .map(|f| f.session_hash.clone())
}

// The OAuth popup's first-party cookie cannot authenticate a third-party frame.
// Seal only the database login reference, bound to this room; the database still
// enforces the original 30-day expiry and revocation on every connection.
const ROOM_COOKIE: &str = "__Secure-chat_room";
fn room_box(state: &AppState) -> Option<crate::crypto::SecretBox> {
    state
        .config
        .encryption_secret
        .as_ref()
        .map(|key| crate::crypto::SecretBox::new(key.expose(), b"plamenu:chat-room-cookie:v1"))
}

pub(super) fn room_login(state: &AppState, headers: &HeaderMap, room: &str) -> Option<String> {
    let value = super::super::session::cookie_value(headers, ROOM_COOKIE)?;
    String::from_utf8(room_box(state)?.decrypt_with_aad(value, room.as_bytes())?).ok()
}

fn set_room_cookie(headers: &mut HeaderMap, room: &str, value: &str, max_age: u32) {
    // The path is room-specific so signing into a second stream does not replace the first.
    if room.is_empty() || !room.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-') {
        return;
    }
    let cookie = format!(
        "{ROOM_COOKIE}={value}; Path=/chat/api/rooms/{room}/; Secure; HttpOnly; SameSite=None; Partitioned; Max-Age={max_age}"
    );
    headers.append(
        header::SET_COOKIE,
        HeaderValue::from_str(&cookie).expect("ASCII room cookie"),
    );
}

pub(super) fn remember_room(state: &AppState, headers: &mut HeaderMap, room: &str, hash: &str) {
    if let Some(cipher) = room_box(state) {
        let value = cipher.encrypt_with_aad(hash.as_bytes(), room.as_bytes());
        set_room_cookie(headers, room, &value, 30 * 24 * 3600);
    }
}

pub(super) async fn identity(
    state: &AppState,
    headers: &HeaderMap,
    frame_hash: Option<&str>,
) -> Result<Option<Identity>, ApiError> {
    let cookie_hash = super::super::session::cookie_value(headers, "chat_session").map(hash_secret);
    let Some(hash) = frame_hash.or(cookie_hash.as_deref()) else {
        return Ok(None);
    };
    let data=sqlx::query!("SELECT l.subject_key,l.display_name,l.actor_url,l.avatar_url,live_chat_profile(p) AS profile FROM live_chat_logins l LEFT JOIN live_chat_profiles p USING(subject_key) WHERE token_hash=$1 AND expires_at>now()",hash).fetch_optional(&state.pool).await?;
    Ok(data.map(|v| Identity {
        subject_key: v.subject_key,
        display_name: v.display_name,
        kind: "fediverse".into(),
        role: "member".into(),
        actor_url: Some(v.actor_url),
        avatar_url: v.avatar_url,
        profile: v.profile.unwrap_or_else(|| json!({})),
    }))
}
pub async fn logout(
    State(state): State<AppState>,
    scope: Option<Path<String>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    same_origin(&state, &headers)?;
    if let Some(token) = headers
        .get("x-chat-frame-session")
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.len() == 43)
    {
        state
            .chat
            .logins
            .frames
            .lock()
            .await
            .remove(&hash_secret(token));
    }
    let mut response = axum::http::StatusCode::NO_CONTENT.into_response();
    let mut embedded = None;
    if let Some(Path(room)) = scope {
        embedded = room_login(&state, &headers, &room);
        set_room_cookie(response.headers_mut(), &room, "", 0);
    }
    let first_party =
        super::super::session::cookie_value(&headers, "chat_session").map(hash_secret);
    for hash in [embedded, first_party].into_iter().flatten() {
        sqlx::query!("DELETE FROM live_chat_logins WHERE token_hash=$1", hash)
            .execute(&state.pool)
            .await?;
    }
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_static(
            "chat_session=; Path=/chat; Secure; HttpOnly; SameSite=Lax; Max-Age=0",
        ),
    );
    Ok(response)
}
