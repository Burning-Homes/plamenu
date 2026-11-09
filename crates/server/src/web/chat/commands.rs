//! XXIV Chat wire commands. Plamenu admits a single database writer process.
//! Channel serialization also covers two tabs posting as the same identity.
use super::{Channel, Identity, Room, clean_name};
use crate::{AppState, error::ApiError};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

fn bad(message: &str) -> ApiError {
    ApiError::BadRequest(message.into())
}
fn denied() -> ApiError {
    ApiError::Forbidden(
        crate::web::i18n::Locale::current()
            .plain("web-error-this-action-requires-a-channel-moderator"),
    )
}

pub(super) async fn settings(state: &AppState, channel: i64) -> Result<Value, ApiError> {
    let mut settings = json!({"slowModeSeconds":0,"rateWindowSeconds":10,"guestRateLimit":3,"memberRateLimit":5,
        "accessMode":"all","linkMode":"accounts","timeoutPresets":[1,10,60,1440]});
    let stored=sqlx::query_scalar!(r#"SELECT jsonb_build_object('slowModeSeconds',slow_mode,'rateWindowSeconds',rate_window,
            'guestRateLimit',guest_rate,'memberRateLimit',member_rate,'accessMode',access_mode,'linkMode',link_mode,'timeoutPresets',timeouts) AS "settings!"
            FROM live_chat_settings WHERE channel_id=$1"#,channel)
        .fetch_optional(&state.pool).await?;
    if let Some(Value::Object(stored)) = stored {
        settings
            .as_object_mut()
            .expect("settings object")
            .extend(stored);
    }
    Ok(settings)
}
pub(super) async fn history(state: &AppState, media: i64) -> Result<Vec<Value>, ApiError> {
    Ok(sqlx::query_scalar!(r#"SELECT live_chat_message(recent::live_chat_messages) AS "message!" FROM (SELECT * FROM live_chat_messages
        WHERE media_id=$1 AND created_at>now()-interval '7 days' ORDER BY id DESC LIMIT 200) recent ORDER BY id"#,media)
        .fetch_all(&state.pool).await?)
}

async fn role(state: &AppState, room: &Room, key: &str) -> Result<&'static str, ApiError> {
    if let Some(id) = key.strip_prefix("peertube:").and_then(|id| id.parse().ok()) {
        let account = plamenu_db::account::find_by_id(&state.pool, id)
            .await?
            .ok_or(ApiError::NotFound)?;
        if account.suspended() {
            return Err(ApiError::Forbidden(
                crate::web::i18n::Locale::current().plain("web-error-account-unavailable"),
            ));
        }
        let role = plamenu_db::role::for_account(&state.pool, id).await?;
        if id == room.owner_id
            || role
                .as_ref()
                .is_some_and(|r| r.can(plamenu_db::role::permission::ADMINISTRATOR))
        {
            return Ok("admin");
        }
        if role
            .as_ref()
            .is_some_and(|r| r.can(plamenu_db::role::permission::MANAGE_REPORTS))
        {
            return Ok("moderator");
        }
    }
    let assigned = sqlx::query_scalar!(
        "SELECT moderator FROM live_chat_access WHERE channel_id=$1 AND subject_key=$2",
        room.channel_id,
        key
    )
    .fetch_optional(&state.pool)
    .await?;
    Ok(if assigned == Some(true) {
        "moderator"
    } else {
        "member"
    })
}
pub(super) async fn authorize(
    state: &AppState,
    room: &Room,
    user: &mut Identity,
) -> Result<(), ApiError> {
    let current = super::room(state, &room.uuid).await?;
    if user.kind == "fediverse" {
        let origin = user
            .actor_url
            .as_deref()
            .and_then(|url| url::Url::parse(url).ok())
            .ok_or(ApiError::Forbidden(
                crate::web::i18n::Locale::current().plain("web-error-account-unavailable"),
            ))?;
        if !plamenu_db::instance_policy::domain_allows_federation(
            &state.pool,
            origin.host_str().unwrap_or_default(),
        )
        .await?
        {
            return Err(ApiError::Forbidden(
                crate::web::i18n::Locale::current().plain("web-error-home-instance-unavailable"),
            ));
        }
    }
    if user.kind == "viewer" {
        return Ok(());
    }
    let banned = sqlx::query_scalar!(
        "SELECT banned AND (expires_at IS NULL OR expires_at>now()) FROM live_chat_access
        WHERE channel_id=$1 AND subject_key=$2",
        room.channel_id,
        user.subject_key
    )
    .fetch_optional(&state.pool)
    .await?
    .flatten();
    if banned == Some(true) {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-you-are-banned-or-timed-out-from-this-channel"),
        ));
    }
    let options = settings(state, room.channel_id).await?;
    if (options["accessMode"] == "peertube_only" && user.kind != "peertube")
        || (options["accessMode"] == "no_guests" && user.kind == "guest")
    {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current().plain("web-error-this-sign-in-method-is-disabled"),
        ));
    }
    user.role = role(state, &current, &user.subject_key).await?.into();
    Ok(())
}
pub(super) async fn handle(
    state: &AppState,
    room: &Room,
    channel: &Channel,
    user: &mut Identity,
    request: &Value,
) -> Result<Option<Value>, ApiError> {
    if request["type"] == "ping" {
        return Ok(Some(json!({"type":"pong"})));
    }
    let _guard = channel.writes.lock().await;
    authorize(state, room, user).await?;
    if user.kind == "viewer" {
        return Err(ApiError::Unauthorized(
            crate::web::i18n::Locale::current().plain("web-error-sign-in-to-chat"),
        ));
    }
    match request["type"].as_str() {
        Some("chat" | "edit_message") => message(state, room, channel, user, request).await?,
        Some("list_moderation") => return Ok(Some(moderation_list(state, room, user).await?)),
        Some("moderate") => return moderate(state, room, channel, user, request).await,
        _ => {
            return Err(bad(
                &crate::web::i18n::Locale::current().plain("web-error-unknown-chat-command")
            ));
        }
    }
    Ok(None)
}
async fn message(
    state: &AppState,
    room: &Room,
    channel: &Channel,
    user: &Identity,
    request: &Value,
) -> Result<(), ApiError> {
    let text = request["body"]
        .as_str()
        .ok_or(bad(
            &crate::web::i18n::Locale::current().plain("web-error-enter-a-message")
        ))?
        .replace("\r\n", "\n");
    let body = text.trim();
    if body.is_empty()
        || body.encode_utf16().count() > 1000
        || body.lines().count() > 6
        || body
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(bad(&crate::web::i18n::Locale::current()
            .plain("web-error-use-up-to-1-000-characters-and-six-lines")));
    }
    if request["type"] == "edit_message" {
        let id = message_id(request)?;
        let saved=sqlx::query_scalar!(r#"UPDATE live_chat_messages SET body=$4,edited_at=now()
            WHERE media_id=$1 AND id=$2 AND author_key=$3 AND created_at>now()-interval '7 days' RETURNING live_chat_message(live_chat_messages) AS "message!""#,room.media_id,id,user.subject_key,body)
            .fetch_optional(&state.pool).await?.ok_or(ApiError::Forbidden(crate::web::i18n::Locale::current().plain("web-error-only-the-author-can-edit-this-message")))?;
        channel.emit(
            Some(room.media_id),
            json!({"type":"message_edited","message":saved}),
        );
        return Ok(());
    }
    let settings = settings(state, room.channel_id).await?;
    if user.role == "member" {
        let window = settings["rateWindowSeconds"].as_f64().unwrap_or(10.0);
        let limit = settings[if user.kind == "guest" {
            "guestRateLimit"
        } else {
            "memberRateLimit"
        }]
        .as_i64()
        .unwrap_or(3);
        let slow = settings["slowModeSeconds"].as_f64().unwrap_or(0.0);
        let rate = sqlx::query!(
            "SELECT count(*) FILTER (WHERE created_at>now()-make_interval(secs=>$3)) AS sent,
            bool_or(created_at>now()-make_interval(secs=>$4)) AS wait FROM live_chat_messages
            WHERE media_id=$1 AND author_key=$2 AND created_at>now()-interval '5 minutes'",
            room.media_id,
            user.subject_key,
            window,
            slow
        )
        .fetch_one(&state.pool)
        .await?;
        if rate.sent.unwrap_or(0) >= limit || rate.wait == Some(true) {
            return Err(bad(&crate::web::i18n::Locale::current()
                .plain("web-error-please-wait-before-sending-another-message")));
        }
    }
    let id = plamenu_db::id::next();
    let mut tx = state.pool.begin().await?;
    let saved=sqlx::query_scalar!(r#"INSERT INTO live_chat_messages(id,media_id,channel_id,author_key,author_name,author_kind,author_role,actor_url,avatar_url,body)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING live_chat_message(live_chat_messages) AS "message!""#,
        id,room.media_id,room.channel_id,user.subject_key,user.display_name,user.kind,user.role,user.actor_url,user.avatar_url,body).fetch_one(&mut *tx).await?;
    sqlx::query!("DELETE FROM live_chat_messages WHERE id IN (SELECT id FROM live_chat_messages WHERE media_id=$1 ORDER BY id DESC OFFSET 200)
        OR created_at < now()-interval '7 days'",room.media_id).execute(&mut *tx).await?;
    tx.commit().await?;
    channel.emit(Some(room.media_id), json!({"type":"chat","message":saved}));
    Ok(())
}
/// Saved in the system row's body so history and live delivery can be rendered
/// for each reader. Old, plain-text system rows are kept verbatim.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) enum Notice {
    Joined {
        name: String,
    },
    Left {
        name: String,
    },
    Banned {
        actor: String,
        name: String,
    },
    TimedOut {
        actor: String,
        name: String,
        minutes: i64,
    },
    Deleted {
        actor: String,
        name: String,
    },
}

pub(super) fn localize_notice(message: &mut Value, locale: crate::web::i18n::Locale) {
    if message["messageType"] != "system" {
        return;
    }
    let Some(notice) = message["body"]
        .as_str()
        .and_then(|body| serde_json::from_str::<Notice>(body).ok())
    else {
        return;
    };
    let mut args = fluent_bundle::FluentArgs::new();
    let key = match notice {
        Notice::Joined { name } => {
            args.set("name", name);
            "chat-notice-joined"
        }
        Notice::Left { name } => {
            args.set("name", name);
            "chat-notice-left"
        }
        Notice::Banned { actor, name } => {
            args.set("actor", actor);
            args.set("name", name);
            "chat-notice-banned"
        }
        Notice::TimedOut {
            actor,
            name,
            minutes,
        } => {
            args.set("actor", actor);
            args.set("name", name);
            args.set("minutes", minutes);
            "chat-notice-timed-out"
        }
        Notice::Deleted { actor, name } => {
            args.set("actor", actor);
            args.set("name", name);
            "chat-notice-deleted"
        }
    };
    message["body"] = Value::String(locale.plain_with(key, &args));
}

pub(super) async fn announce(
    state: &AppState,
    room: &Room,
    channel: &Channel,
    notice: Notice,
) -> Result<(), ApiError> {
    let body = serde_json::to_string(&notice).expect("serialize system notice");
    let id = plamenu_db::id::next();
    let mut tx = state.pool.begin().await?;
    let message=sqlx::query_scalar!(r#"INSERT INTO live_chat_messages(id,media_id,channel_id,author_key,author_name,author_kind,author_role,body)
        VALUES($1,$2,$3,'system','System','system','system',$4) RETURNING live_chat_message(live_chat_messages) AS "message!""#,
        id,room.media_id,room.channel_id,body).fetch_one(&mut *tx).await?;
    sqlx::query!("DELETE FROM live_chat_messages WHERE id IN (SELECT id FROM live_chat_messages WHERE media_id=$1 ORDER BY id DESC OFFSET 200)
        OR created_at < now()-interval '7 days'",room.media_id).execute(&mut *tx).await?;
    tx.commit().await?;
    channel.emit(
        Some(room.media_id),
        json!({"type":"system","message":message}),
    );
    Ok(())
}

fn message_id(request: &Value) -> Result<i64, ApiError> {
    request["messageId"]
        .as_str()
        .and_then(|v| v.parse().ok())
        .or_else(|| request["messageId"].as_i64())
        .ok_or(bad(
            &crate::web::i18n::Locale::current().plain("web-error-invalid-message-id")
        ))
}
async fn moderation_list(
    state: &AppState,
    room: &Room,
    user: &Identity,
) -> Result<Value, ApiError> {
    if !matches!(user.role.as_str(), "admin" | "moderator") {
        return Err(denied());
    }
    let rows=sqlx::query!("SELECT subject_key,display_name,moderator,banned,expires_at FROM live_chat_access WHERE channel_id=$1
        AND (moderator OR (banned AND (expires_at IS NULL OR expires_at>now()))) ORDER BY display_name",room.channel_id).fetch_all(&state.pool).await?;
    let mut bans = Vec::new();
    let mut moderators = Vec::new();
    for row in rows {
        let entry = json!({"subjectKey":row.subject_key,"displayName":row.display_name,"expiresAt":row.expires_at.and_then(|at|at.format(&Rfc3339).ok())});
        if row.moderator {
            moderators.push(entry.clone());
        }
        if row.banned
            && row
                .expires_at
                .is_none_or(|at| at > OffsetDateTime::now_utc())
        {
            bans.push(entry);
        }
    }
    Ok(
        json!({"type":"moderation_state","bans":bans,"moderators":moderators,"settings":settings(state,room.channel_id).await?}),
    )
}
async fn moderate(
    state: &AppState,
    room: &Room,
    channel: &Channel,
    user: &Identity,
    r: &Value,
) -> Result<Option<Value>, ApiError> {
    let action = r["action"].as_str().unwrap_or("");
    if action == "delete" {
        delete_message(state, room, channel, user, r).await?;
        return Ok(None);
    }
    if user.role != "admin" && user.role != "moderator" {
        return Err(denied());
    }
    if matches!(action, "settings" | "access" | "links") {
        if user.role != "admin" {
            return Err(denied());
        }
        apply_settings(state, room, channel, r, action).await?;
    } else {
        let key = r["subjectKey"]
            .as_str()
            .filter(|k| (3..=300).contains(&k.len()) && !k.chars().any(char::is_control))
            .ok_or(bad(
                &crate::web::i18n::Locale::current().plain("web-error-invalid-identity")
            ))?;
        if key == user.subject_key {
            return Err(bad(
                &crate::web::i18n::Locale::current().plain("web-error-choose-another-chatter")
            ));
        }
        let target = role(state, &super::room(state, &room.uuid).await?, key).await?;
        if target == "admin" || (target == "moderator" && user.role != "admin") {
            return Err(denied());
        }
        let name = clean_name(r["displayName"].as_str().unwrap_or("User"));
        if matches!(action, "promote" | "demote") {
            if user.role != "admin" {
                return Err(denied());
            }
            sqlx::query!("INSERT INTO live_chat_access(channel_id,subject_key,display_name,moderator) VALUES($1,$2,$3,$4)
                ON CONFLICT(channel_id,subject_key) DO UPDATE SET moderator=excluded.moderator",room.channel_id,key,name,action=="promote").execute(&state.pool).await?;
            channel.emit(None,json!({"type":"role","subjectKey":key,"role":if action=="promote"{"moderator"}else{"member"}}));
        } else if matches!(action, "ban" | "timeout" | "unban") {
            let until = if action == "timeout" {
                Some(
                    OffsetDateTime::now_utc()
                        + time::Duration::minutes(
                            r["timeoutMinutes"]
                                .as_i64()
                                .filter(|v| (1..=43200).contains(v))
                                .ok_or(bad(&crate::web::i18n::Locale::current()
                                    .plain("web-error-invalid-timeout")))?,
                        ),
                )
            } else {
                None
            };
            let mut tx = state.pool.begin().await?;
            sqlx::query!("INSERT INTO live_chat_access(channel_id,subject_key,display_name,banned,expires_at) VALUES($1,$2,$3,$4,$5)
                ON CONFLICT(channel_id,subject_key) DO UPDATE SET banned=excluded.banned,expires_at=excluded.expires_at",room.channel_id,key,name,action!="unban",until).execute(&mut *tx).await?;
            let deleted = if action == "ban" {
                sqlx::query!("DELETE FROM live_chat_messages WHERE channel_id=$1 AND author_key=$2 RETURNING id,media_id",room.channel_id,key).fetch_all(&mut *tx).await?
            } else {
                Vec::new()
            };
            tx.commit().await?;
            for message in deleted {
                channel.emit(
                    Some(message.media_id),
                    json!({"type":"message_deleted","messageId":message.id.to_string()}),
                );
            }
            channel.emit(None, json!({"type":"access_changed"}));
            let notice = match action {
                "ban" => Some(Notice::Banned {
                    actor: user.display_name.clone(),
                    name,
                }),
                "timeout" => Some(Notice::TimedOut {
                    actor: user.display_name.clone(),
                    name,
                    minutes: r["timeoutMinutes"].as_i64().unwrap_or_default(),
                }),
                _ => None,
            };
            if let Some(notice) = notice {
                announce(state, room, channel, notice).await?;
            }
        } else {
            return Err(bad(
                &crate::web::i18n::Locale::current().plain("web-error-unknown-moderation-action")
            ));
        }
    }
    Ok(Some(moderation_list(state, room, user).await?))
}

async fn apply_settings(
    state: &AppState,
    room: &Room,
    channel: &Channel,
    r: &Value,
    action: &str,
) -> Result<(), ApiError> {
    let mut options = settings(state, room.channel_id).await?;
    match action {
        "settings" => {
            for (key, min, max) in [
                ("slowModeSeconds", 0, 300),
                ("rateWindowSeconds", 1, 300),
                ("guestRateLimit", 1, 100),
                ("memberRateLimit", 1, 100),
            ] {
                options[key] = json!(
                    r[key]
                        .as_i64()
                        .filter(|v| (min..=max).contains(v))
                        .ok_or(bad("Invalid rate setting"))?
                );
            }
            let presets = r["timeoutPresets"]
                .as_array()
                .filter(|v| (1..=6).contains(&v.len()))
                .ok_or(bad(&crate::web::i18n::Locale::current()
                    .plain("web-error-choose-one-to-six-timeouts")))?;
            if !presets
                .iter()
                .all(|v| v.as_i64().is_some_and(|n| (1..=43200).contains(&n)))
            {
                return Err(bad(
                    &crate::web::i18n::Locale::current().plain("web-error-invalid-timeout")
                ));
            }
            options["timeoutPresets"] = json!(presets);
        }
        "access"
            if matches!(
                r["accessMode"].as_str(),
                Some("all" | "no_guests" | "peertube_only")
            ) =>
        {
            options["accessMode"] = r["accessMode"].clone();
        }
        "links"
            if matches!(
                r["linkMode"].as_str(),
                Some("everyone" | "accounts" | "moderators" | "peertube")
            ) =>
        {
            options["linkMode"] = r["linkMode"].clone();
        }
        _ => {
            return Err(bad(
                &crate::web::i18n::Locale::current().plain("web-error-invalid-channel-settings")
            ));
        }
    }
    sqlx::query!("INSERT INTO live_chat_settings(channel_id,slow_mode,rate_window,guest_rate,member_rate,access_mode,link_mode,timeouts)
            SELECT $1,(j->>'slowModeSeconds')::integer,(j->>'rateWindowSeconds')::integer,(j->>'guestRateLimit')::integer,
            (j->>'memberRateLimit')::integer,j->>'accessMode',j->>'linkMode',ARRAY(SELECT jsonb_array_elements_text(j->'timeoutPresets')::integer)
            FROM (SELECT $2::jsonb AS j) data
            ON CONFLICT(channel_id) DO UPDATE SET slow_mode=excluded.slow_mode,rate_window=excluded.rate_window,
            guest_rate=excluded.guest_rate,member_rate=excluded.member_rate,access_mode=excluded.access_mode,link_mode=excluded.link_mode,timeouts=excluded.timeouts",
            room.channel_id,options).execute(&state.pool).await?;
    channel.emit(None, json!({"type":"settings","settings":options}));
    Ok(())
}

async fn delete_message(
    state: &AppState,
    room: &Room,
    channel: &Channel,
    user: &Identity,
    r: &Value,
) -> Result<(), ApiError> {
    let id = message_id(r)?;
    let message = sqlx::query!(
        "SELECT author_key,author_name FROM live_chat_messages WHERE media_id=$1 AND id=$2",
        room.media_id,
        id
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::NotFound)?;
    if user.subject_key != message.author_key
        && user.role != "admin"
        && (user.role != "moderator"
            || role(
                state,
                &super::room(state, &room.uuid).await?,
                &message.author_key,
            )
            .await?
                == "admin")
    {
        return Err(denied());
    }
    sqlx::query!(
        "DELETE FROM live_chat_messages WHERE media_id=$1 AND id=$2",
        room.media_id,
        id
    )
    .execute(&state.pool)
    .await?;
    channel.emit(
        Some(room.media_id),
        json!({"type":"message_deleted","messageId":id.to_string()}),
    );
    announce(
        state,
        room,
        channel,
        Notice::Deleted {
            actor: user.display_name.clone(),
            name: message.author_name,
        },
    )
    .await?;
    Ok(())
}
