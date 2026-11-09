//! Origin-hosted XXIV Chat. Single-use tickets separate browser authentication
//! from the WebSocket handshake. Rooms use the public Video UUID.
mod commands;
mod handoff;
mod oauth;
mod profile;
use super::session::MaybeWebUser;
use crate::{
    AppState,
    auth::{generate_secret, hash_secret},
    error::ApiError,
};
use axum::{
    Json, Router,
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use maud::{DOCTYPE, Markup, html};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use time::OffsetDateTime;
use tokio::sync::{Mutex, broadcast};

#[derive(Clone, sqlx::FromRow)]
struct Room {
    media_id: i64,
    channel_id: i64,
    owner_id: i64,
    uuid: String,
    live: bool,
}

async fn room(state: &AppState, uuid: &str) -> Result<Room, ApiError> {
    sqlx::query_as!(Room,r#"SELECT p.media_id AS "media_id!",p.channel_id AS "channel_id!",c.owner_account_id AS owner_id,p.uuid AS "uuid!",
        (m.live_state IS NOT NULL) AS "live!" FROM public_native_videos p LEFT JOIN native_live_broadcasts b USING(media_id)
        JOIN video_channels c ON c.account_id=p.channel_id JOIN media_attachments m ON m.id=p.media_id
        WHERE p.uuid=$1 AND coalesce(b.chat_enabled, EXISTS(SELECT 1 FROM video_chat_rooms WHERE media_id=p.media_id))"#,uuid).fetch_optional(&state.pool).await?.ok_or(ApiError::NotFound)
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Identity {
    subject_key: String,
    display_name: String,
    kind: String,
    role: String,
    actor_url: Option<String>,
    avatar_url: Option<String>,
    #[serde(flatten)]
    profile: Value,
}

impl Identity {
    fn new(kind: &str, id: &str, name: &str) -> Self {
        Self {
            subject_key: format!("{kind}:{id}"),
            display_name: name.to_owned(),
            kind: kind.to_owned(),
            role: if kind == "viewer" { "viewer" } else { "member" }.to_owned(),
            actor_url: None,
            avatar_url: None,
            profile: json!({}),
        }
    }
}
struct Ticket {
    locale: super::i18n::Locale,
    uuid: String,
    identity: Identity,
    issued: Instant,
}
#[derive(Clone)]
struct Event {
    media: Option<i64>,
    payload: Value,
}
struct Channel {
    events: broadcast::Sender<Event>,
    members: Mutex<HashMap<i64, (i64, Identity)>>,
    writes: Mutex<()>,
}
impl Channel {
    fn new() -> Self {
        Self {
            events: broadcast::channel(256).0,
            members: Mutex::default(),
            writes: Mutex::default(),
        }
    }
    fn emit(&self, media: Option<i64>, payload: Value) {
        let _ = self.events.send(Event { media, payload });
    }
    async fn users(&self, media: i64) -> Vec<Identity> {
        let mut unique = BTreeMap::new();
        for (_, user) in self
            .members
            .lock()
            .await
            .values()
            .filter(|(id, u)| *id == media && u.kind != "viewer")
        {
            unique.insert(user.subject_key.clone(), user.clone());
        }
        let mut users: Vec<_> = unique.into_values().collect();
        users.sort_by(|a, b| a.display_name.cmp(&b.display_name));
        users
    }
    async fn presence(&self, media: i64) {
        let users = self.users(media).await;
        self.emit(
            Some(media),
            json!({"type":"presence","users":users,"online":users.len()}),
        );
    }
}

#[derive(Default)]
pub struct Hub {
    logins: oauth::Logins,
    grants: Mutex<HashMap<String, handoff::Grant>>,
    tickets: Mutex<HashMap<String, Ticket>>,
    channels: Mutex<HashMap<i64, Weak<Channel>>>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/chat/{uuid}", get(page))
        .route("/chat/{uuid}/overlay", get(overlay))
        .route("/chat/api/rooms/{uuid}", get(info).put(configure))
        .route("/chat/api/session/{uuid}", get(current_session))
        .route("/chat/api/guest", post(guest))
        .route("/chat/api/tickets", post(ticket))
        .route("/chat/api/rooms/{uuid}/tickets", post(ticket))
        .route("/chat/api/rooms/{uuid}/logout", post(oauth::logout))
        .route("/chat/socket/{ticket}", get(socket))
        .route("/chat/api/handoff/issue", post(handoff::issue))
        .route("/chat/api/handoff/redeem", post(handoff::redeem))
        .route("/chat/api/logout", post(oauth::logout))
        .route("/chat/oauth/start", get(oauth::start))
        .route("/chat/oauth/callback", get(oauth::callback))
        .route("/assets/chat/{*path}", get(asset))
        .route("/assets/chat-profile/{key}", get(profile::serve_image))
}

fn document(uuid: &str, overlay: bool, locale: super::i18n::Locale) -> Markup {
    let mode = if overlay { "overlay" } else { "interactive" };
    html! { (DOCTYPE) html lang=(locale.tag()) dir=(locale.direction()) { head {
        (super::layout::browser_messages(locale))
        meta charset="utf-8"; meta name="viewport" content="width=device-width,initial-scale=1";
        title {(locale.text("chat-page-title"))}
        link rel="stylesheet" href="/assets/chat/palette.css";
        link rel="stylesheet" href="/assets/chat/images/style.css";
        link rel="stylesheet" href="/assets/chat/images/standalone.css";
        link rel="stylesheet" href="/custom.css";
    } body class=(format!("xxivchat-standalone--{mode}")) {
        main id="xxivchat-standalone" data-video-uuid=(uuid) data-mode=(mode) data-router-base="/chat" data-static-base="/assets/chat" {}
        script type="module" src="/assets/chat/standalone.js" {}
    }} }
}
async fn page(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
    MaybeWebUser(user): MaybeWebUser,
    request_locale: super::i18n::Locale,
) -> Result<Markup, ApiError> {
    room(&state, &uuid).await?;
    Ok(document(
        &uuid,
        false,
        user.as_ref().map_or(request_locale, |u| u.locale),
    ))
}
async fn overlay(
    State(state): State<AppState>,
    MaybeWebUser(user): MaybeWebUser,
    request_locale: super::i18n::Locale,
    Path(uuid): Path<String>,
) -> Result<Markup, ApiError> {
    room(&state, &uuid).await?;
    Ok(document(
        &uuid,
        true,
        user.as_ref().map_or(request_locale, |u| u.locale),
    ))
}
async fn info(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let room = room(&state, &uuid).await?;
    let url = format!("https://{}/chat/{uuid}", state.config.domain);
    Ok(Json(
        json!({"videoUuid":uuid,"channelId":room.channel_id.to_string(),"isLive":room.live,"enabled":true,
        "links":{"chat":url,"overlay":format!("{url}/overlay")},"fediverse":{"enabled":true,"loginUrl":format!("/chat/oauth/start?video={uuid}")}}),
    ))
}

fn same_origin(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        == Some(&format!("https://{}", state.config.domain))
    {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current().plain("web-error-invalid-chat-origin"),
        ))
    }
}
fn clean_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(32)
        .collect()
}
fn guest_mac(state: &AppState, value: &str) -> Result<Hmac<sha2::Sha256>, ApiError> {
    let secret = state
        .config
        .encryption_secret
        .as_ref()
        .ok_or(ApiError::ServiceUnavailable(
            crate::web::i18n::Locale::current().plain("web-error-guest-sign-in-unavailable"),
        ))?;
    let mut mac =
        Hmac::new_from_slice(secret.expose().as_bytes()).expect("HMAC accepts any key length");
    mac.update(b"plamenu-chat-guest-v1\0");
    mac.update(value.as_bytes());
    Ok(mac)
}
async fn guest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<impl IntoResponse, ApiError> {
    same_origin(&state, &headers)?;
    let name = clean_name(body["displayName"].as_str().unwrap_or(""));
    if name.chars().count() < 2 {
        return Err(ApiError::BadRequest(
            crate::web::i18n::Locale::current()
                .plain("web-error-enter-a-name-with-at-least-two-characters"),
        ));
    }
    let id = generate_secret();
    let value = format!(
        "{id}.{}",
        OffsetDateTime::now_utc().unix_timestamp() + 31_536_000
    );
    let token = format!(
        "{value}.{}",
        URL_SAFE_NO_PAD.encode(guest_mac(&state, &value)?.finalize().into_bytes())
    );
    Ok((
        StatusCode::CREATED,
        Json(json!({"token":token,"identity":Identity::new("guest",&id,&name)})),
    ))
}
fn guest_identity(state: &AppState, token: &str, name: &str) -> Option<Identity> {
    let (value, sig) = token.rsplit_once('.')?;
    let (id, expiry) = value.split_once('.')?;
    if expiry.parse::<i64>().ok()? <= OffsetDateTime::now_utc().unix_timestamp() {
        return None;
    }
    guest_mac(state, value)
        .ok()?
        .verify_slice(&URL_SAFE_NO_PAD.decode(sig).ok()?)
        .ok()?;
    let name = clean_name(name);
    (name.chars().count() >= 2).then(|| Identity::new("guest", id, &name))
}

fn local_identity(state: &AppState, user: &super::session::WebUser) -> Result<Identity, ApiError> {
    user.current.require_scope("write:statuses")?;
    let a = &user.current.account;
    let mut identity = Identity::new(
        "peertube",
        &a.id.to_string(),
        if a.display_name.is_empty() {
            &a.username
        } else {
            &a.display_name
        },
    );
    identity.actor_url = a
        .uri
        .clone()
        .or_else(|| Some(format!("https://{}/@{}", state.config.domain, a.username)));
    identity.avatar_url = a
        .avatar_file_name
        .as_ref()
        .map(|name| format!("/media/{name}"));
    Ok(identity)
}

async fn current_session(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
    MaybeWebUser(user): MaybeWebUser,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let room = room(&state, &uuid).await?;
    let mut identity = if let Some(user) = user {
        Some(local_identity(&state, &user)?)
    } else {
        oauth::identity(&state, &headers, None).await?
    };
    if let Some(identity) = &mut identity {
        commands::authorize(&state, &room, identity).await?;
    }
    Ok(Json(json!({"identity":identity})))
}

#[derive(Deserialize)]
struct RoomSetting {
    enabled: bool,
}

async fn configure(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
    user: super::session::WebUser,
    headers: HeaderMap,
    Json(setting): Json<RoomSetting>,
) -> Result<Json<Value>, ApiError> {
    same_origin(&state, &headers)?;
    user.current.require_scope("write:statuses")?;
    let mut tx = state.pool.begin().await?;
    let video=sqlx::query!(r#"SELECT media_id AS "media_id!",status_id AS "status_id!" FROM public_native_videos WHERE uuid=$1"#,uuid).fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?;
    if !plamenu_db::video_channel_access::lock_publication(
        &mut tx,
        video.media_id,
        user.current.account.id,
    )
    .await?
    {
        return Err(ApiError::NotFound);
    }
    let changed =
        crate::video_distribution::set_room(&mut tx, video.media_id, setting.enabled).await?;
    tx.commit().await?;
    if changed {
        crate::native_live::federate_state(&state, video.status_id).await?;
    }
    Ok(Json(json!({"enabled":setting.enabled})))
}

async fn ticket(
    State(state): State<AppState>,
    scope: Option<Path<String>>,
    MaybeWebUser(user): MaybeWebUser,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<impl IntoResponse, ApiError> {
    same_origin(&state, &headers)?;
    let uuid = body["videoUuid"].as_str().ok_or(ApiError::NotFound)?;
    if scope.as_ref().is_some_and(|Path(path)| path != uuid) {
        return Err(ApiError::NotFound);
    }
    let room = room(&state, uuid).await?;
    let mut response_headers = HeaderMap::new();
    let mut identity = if body["viewerOnly"] == true {
        Identity::new("viewer", &generate_secret(), "Viewer")
    } else if let Some(user) = user {
        local_identity(&state, &user)?
    } else if body["handoff"].is_object() && !body["frameSession"].is_string() {
        handoff::verify(&state, &room, &body["handoff"]).await?
    } else {
        let proof = oauth::frame_login(&state, uuid, body["frameSession"].as_str()).await;
        let cookie = scope
            .as_ref()
            .and_then(|_| oauth::room_login(&state, &headers, uuid));
        if let Some(identity) =
            oauth::identity(&state, &headers, proof.as_deref().or(cookie.as_deref())).await?
        {
            if scope.is_some()
                && let Some(hash) = proof.as_deref()
                && cookie.as_deref() != Some(hash)
            {
                oauth::remember_room(&state, &mut response_headers, uuid, hash);
            }
            identity
        } else if let Some(token) = body["guestToken"].as_str() {
            guest_identity(&state, token, body["guestName"].as_str().unwrap_or("")).ok_or(
                ApiError::Unauthorized(
                    crate::web::i18n::Locale::current().plain("web-error-guest-session-expired"),
                ),
            )?
        } else {
            Identity::new("viewer", &generate_secret(), "Viewer")
        }
    };
    commands::authorize(&state, &room, &mut identity).await?;
    let key = generate_secret();
    let mut tickets = state.chat.tickets.lock().await;
    tickets.retain(|_, v| v.issued.elapsed() < Duration::from_secs(30));
    if tickets.len() >= 4096 {
        return Err(ApiError::TooManyRequests);
    }
    tickets.insert(
        hash_secret(&key),
        Ticket {
            locale: super::i18n::Locale::current(),
            uuid: room.uuid,
            identity,
            issued: Instant::now(),
        },
    );
    Ok((
        StatusCode::CREATED,
        response_headers,
        Json(json!({"websocketPath":format!("/chat/socket/{key}")})),
    ))
}
async fn socket(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    same_origin(&state, &headers)?;
    let pass = state
        .chat
        .tickets
        .lock()
        .await
        .remove(&hash_secret(&key))
        .filter(|p| p.issued.elapsed() < Duration::from_secs(30))
        .ok_or(ApiError::Unauthorized(
            crate::web::i18n::Locale::current().plain("web-error-chat-ticket-expired"),
        ))?;
    let room = room(&state, &pass.uuid).await?;
    Ok(ws
        .max_message_size(16384)
        .max_frame_size(16384)
        .on_upgrade(move |socket| async move {
            pass.locale
                .scope(session(state, room, pass.identity, socket))
                .await;
        }))
}
async fn send(socket: &mut WebSocket, payload: &Value) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_secs(10),
            socket.send(Message::Text(payload.to_string().into()))
        )
        .await,
        Ok(Ok(()))
    )
}
#[expect(
    clippy::too_many_lines,
    reason = "Socket membership spans handshake, dispatch and disconnect"
)]
async fn session(state: AppState, room: Room, mut identity: Identity, mut socket: WebSocket) {
    let channel = {
        let mut channels = state.chat.channels.lock().await;
        channels.retain(|_, v| v.strong_count() > 0);
        let channel = channels
            .get(&room.channel_id)
            .and_then(Weak::upgrade)
            .unwrap_or_else(|| Arc::new(Channel::new()));
        channels.insert(room.channel_id, Arc::downgrade(&channel));
        channel
    };
    let mut events = channel.events.subscribe();
    let id = plamenu_db::id::next();
    if commands::authorize(&state, &room, &mut identity)
        .await
        .is_err()
    {
        return;
    }
    let Ok(mut history) = commands::history(&state, room.media_id).await else {
        return;
    };
    for item in &mut history {
        commands::localize_notice(item, super::i18n::Locale::current());
    }
    let Ok(settings) = commands::settings(&state, room.channel_id).await else {
        return;
    };
    let joined = {
        let mut members = channel.members.lock().await;
        let present = members
            .values()
            .any(|(media, u)| *media == room.media_id && u.subject_key == identity.subject_key);
        members.insert(id, (room.media_id, identity.clone()));
        identity.kind != "viewer" && !present
    };
    let users = channel.users(room.media_id).await;
    let ready = json!({"type":"ready","room":{"videoUuid":room.uuid,"channelId":room.channel_id.to_string()},
        "self":identity,"settings":settings,"history":history,"users":users,"online":users.len()});
    if send(&mut socket, &ready).await {
        channel.presence(room.media_id).await;
        if joined {
            let _ = commands::announce(
                &state,
                &room,
                &channel,
                commands::Notice::Joined {
                    name: identity.display_name.clone(),
                },
            )
            .await;
        }
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        let mut last_seen = Instant::now();
        loop {
            tokio::select! {
                ()=state.shutdown.cancelled()=>break,
                _=tick.tick()=>{
                    if last_seen.elapsed()>Duration::from_secs(65) || commands::authorize(&state,&room,&mut identity).await.is_err(){break;}
                    if socket.send(Message::Ping(axum::body::Bytes::new())).await.is_err(){break;}
                }
                event=events.recv()=> {
                    let Ok(mut event)=event else {break};
                    if event.media.is_none_or(|media|media==room.media_id) {
                        if matches!(event.payload["type"].as_str(),Some("settings"|"role"|"access_changed")) {
                            if commands::authorize(&state,&room,&mut identity).await.is_err(){break;}
                            if let Some((_,member))=channel.members.lock().await.get_mut(&id){*member=identity.clone();}
                            if !send(&mut socket,&json!({"type":"self","self":identity})).await {break;}
                        }
                        if event.payload["type"]=="system" {commands::localize_notice(&mut event.payload["message"], super::i18n::Locale::current());}
                    if !send(&mut socket,&event.payload).await {break;}
                    }
                }
                input=socket.recv()=>{
                    last_seen=Instant::now();
                    match input {
                        Some(Ok(Message::Text(text)))=>{
                            if let Ok(request)=serde_json::from_str::<Value>(&text) {
                                let reply=commands::handle(&state,&room,&channel,&mut identity,&request).await;
                                let reply=match reply {Ok(v)=>v,Err(error)=>Some(json!({"type":"error","message":error.to_string()}))};
                                if let Some(reply)=reply && !send(&mut socket,&reply).await {break;}
                            }
                        }
                        Some(Ok(Message::Pong(_)|Message::Ping(_)))=>{}
                        _=>break
                    }
                }
            }
        }
    }
    let left = {
        let mut members = channel.members.lock().await;
        members.remove(&id);
        identity.kind != "viewer"
            && !members
                .values()
                .any(|(m, u)| *m == room.media_id && u.subject_key == identity.subject_key)
    };
    if left {
        let _ = commands::announce(
            &state,
            &room,
            &channel,
            commands::Notice::Left {
                name: identity.display_name.clone(),
            },
        )
        .await;
    }
    channel.presence(room.media_id).await;
}

async fn asset(Path(path): Path<String>) -> Result<Response, ApiError> {
    let (mime, bytes): (&str, &[u8]) = match path.as_str() {
        "palette.css" => ("text/css", include_bytes!("assets/palette.css")),
        "signed-in.js" => (
            "text/javascript",
            include_bytes!("assets/chat/signed-in.js"),
        ),
        "client.js" => ("text/javascript", include_bytes!("assets/chat/client.js")),
        "images/camera.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/camera.svg"),
        ),
        "images/chat.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/chat.svg"),
        ),
        "images/chevron.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/chevron.svg"),
        ),
        "images/emoji-picker/ru.js" => (
            "text/javascript",
            include_bytes!("assets/chat/images/emoji-picker/ru.js"),
        ),
        "images/emoji-picker/data-ru.json" => (
            "application/json",
            include_bytes!("assets/chat/images/emoji-picker/data-ru.json"),
        ),
        "images/emoji-picker/data.json" => (
            "application/json",
            include_bytes!("assets/chat/images/emoji-picker/data.json"),
        ),
        "images/emoji-picker/database.js" => (
            "text/javascript",
            include_bytes!("assets/chat/images/emoji-picker/database.js"),
        ),
        "images/emoji-picker/picker.css" => (
            "text/css",
            include_bytes!("assets/chat/images/emoji-picker/picker.css"),
        ),
        "images/emoji-picker/picker.js" => (
            "text/javascript",
            include_bytes!("assets/chat/images/emoji-picker/picker.js"),
        ),
        "images/fediverse.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/fediverse.svg"),
        ),
        "images/logout.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/logout.svg"),
        ),
        "images/overlay.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/overlay.svg"),
        ),
        "images/peertube.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/peertube.svg"),
        ),
        "images/settings.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/settings.svg"),
        ),
        "images/shield.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/shield.svg"),
        ),
        "images/smile.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/smile.svg"),
        ),
        "images/standalone.css" => (
            "text/css",
            include_bytes!("assets/chat/images/standalone.css"),
        ),
        "images/style.css" => ("text/css", include_bytes!("assets/chat/images/style.css")),
        "images/users.svg" => (
            "image/svg+xml",
            include_bytes!("assets/chat/images/users.svg"),
        ),
        "standalone.js" => (
            "text/javascript",
            include_bytes!("assets/chat/standalone.js"),
        ),
        _ => return Err(ApiError::NotFound),
    };
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "public, max-age=0, must-revalidate"),
        ],
        bytes,
    )
        .into_response())
}

#[derive(Clone)]
pub(crate) struct ChatFrame(pub String);

pub(super) fn panel(url: &str, locale: super::i18n::Locale) -> Markup {
    html! {
        details.stream-chat data-stream-chat {
            summary { (locale.text("studio-chat")) }
            a href=(url) target="_blank" rel="noopener noreferrer" { (locale.text("studio-open-chat")) }
            template { iframe title=(locale.text("studio-chat")) src=(url) referrerpolicy="no-referrer"
                sandbox="allow-scripts allow-same-origin allow-forms allow-popups allow-popups-to-escape-sandbox" {} }
        }
    }
}

#[cfg(test)]
mod localization_tests {
    use super::*;
    use crate::web::i18n::Locale;

    #[test]
    fn russian_chat_localizes_the_page_and_system_history_without_changing_member_text() {
        let ru = Locale::negotiate(None, Some("ru-RU"));
        let page = document("room", false, ru).into_string();
        assert!(page.contains(r#"lang="ru""#) && page.contains("Чат трансляции"));
        assert!(page.contains("/assets/interface/ru?"));
        let event = serde_json::to_string(&commands::Notice::Joined {
            name: "Alice".into(),
        })
        .unwrap();
        let mut system = json!({"messageType":"system", "body":event});
        let mut ordinary = json!({"messageType":"chat", "body":event});
        commands::localize_notice(&mut system, ru);
        commands::localize_notice(&mut ordinary, ru);
        assert_eq!(system["body"], "Вход в чат: Alice.");
        assert_eq!(ordinary["body"], event);
    }
}
