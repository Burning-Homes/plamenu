//! Raw first-party web-client settings (`/api/web/settings`).

use serde_json::Value;
use sqlx::PgPool;

use crate::{DbError, id};

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct WebSetting {
    pub id: i64,
    pub user_id: i64,
    pub data: Value,
}

/// How the signed-in web client opens ordinary links in content.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum LinkMode {
    #[default]
    Both,
    Direct,
    Resolve,
}

impl LinkMode {
    #[must_use]
    pub fn parse(value: &str) -> Self {
        match value {
            "direct" => Self::Direct,
            "resolve" => Self::Resolve,
            _ => Self::Both,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::Direct => "direct",
            Self::Resolve => "resolve",
        }
    }
}

/// Built-in client's preferences. Kept inside the raw web
/// settings document so third-party API preferences and first-party UI knobs
/// share Mastodon's one per-user settings row without adding account columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientPreferences {
    pub link_mode: LinkMode,
    pub live_updates: bool,
    pub sound: bool,
    pub volume: u8,
}

impl Default for ClientPreferences {
    fn default() -> Self {
        Self {
            link_mode: LinkMode::default(),
            // Live updates currently disrupt navigation context in the web client.
            live_updates: false,
            sound: true,
            volume: 20,
        }
    }
}

impl ClientPreferences {
    pub(crate) fn from_data(data: &Value) -> Self {
        let defaults = Self::default();
        let plamenu = data.get("plamenu").and_then(Value::as_object);
        Self {
            link_mode: plamenu
                .and_then(|settings| settings.get("link_mode"))
                .and_then(Value::as_str)
                .map_or_default(LinkMode::parse),
            live_updates: plamenu
                .and_then(|settings| settings.get("live_notifications"))
                .and_then(Value::as_bool)
                .unwrap_or(defaults.live_updates),
            sound: plamenu
                .and_then(|settings| settings.get("notification_sound"))
                .and_then(Value::as_bool)
                .unwrap_or(defaults.sound),
            volume: plamenu
                .and_then(|settings| settings.get("notification_volume"))
                .and_then(Value::as_u64)
                .and_then(|volume| u8::try_from(volume.min(100)).ok())
                .unwrap_or(defaults.volume),
        }
    }
}

/// Reads the built-in client's preferences, applying defaults
/// when the generic web settings row or its Plamenu namespace is absent.
pub async fn client_preferences(pool: &PgPool, user_id: i64) -> Result<ClientPreferences, DbError> {
    let data = sqlx::query_scalar::<_, Value>("SELECT data FROM web_settings WHERE user_id = $1")
        .bind(user_id)
        .fetch_optional(pool)
        .await?;
    Ok(data
        .as_ref()
        .map_or_else(ClientPreferences::default, ClientPreferences::from_data))
}

/// Updates only Plamenu's client preferences, preserving every raw
/// setting a Mastodon-compatible web client may have stored in the same row.
pub async fn update_client_preferences(
    pool: &PgPool,
    user_id: i64,
    preferences: ClientPreferences,
) -> Result<WebSetting, DbError> {
    let patch = serde_json::json!({
        "link_mode": preferences.link_mode.as_str(),
        "live_notifications": preferences.live_updates,
        "notification_sound": preferences.sound,
        "notification_volume": preferences.volume,
    });
    patch_client_preferences(pool, user_id, patch).await
}

/// Hiding the current batch is independent of acknowledging individual cards.
/// Store the publication identity as a string so JS clients preserve large IDs.
pub async fn set_hidden_announcements(
    pool: &PgPool,
    user_id: i64,
    latest: Option<i64>,
) -> Result<(), DbError> {
    let patch = serde_json::json!({"hidden_announcement_id": latest.map(|id| id.to_string())});
    patch_client_preferences(pool, user_id, patch).await?;
    Ok(())
}

async fn patch_client_preferences(
    pool: &PgPool,
    user_id: i64,
    patch: Value,
) -> Result<WebSetting, DbError> {
    let setting = sqlx::query_as::<_, WebSetting>(
        r"
        INSERT INTO web_settings (id, user_id, data)
        VALUES ($1, $2, jsonb_build_object('plamenu', $3::jsonb))
        ON CONFLICT (user_id) DO UPDATE
        SET data = jsonb_set(
                web_settings.data,
                '{plamenu}',
                COALESCE(web_settings.data->'plamenu', '{}'::jsonb)
                    || EXCLUDED.data->'plamenu',
                true
            ),
            updated_at = now()
        RETURNING id, user_id, data
        ",
    )
    .bind(id::next())
    .bind(user_id)
    .bind(patch)
    .fetch_one(pool)
    .await?;
    Ok(setting)
}

/// Creates or replaces the user's raw web settings JSON. Mastodon stores this
/// as one row per user in `web_settings`; the JS client sends the full state
/// blob each time, so replacement is intentional.
pub async fn upsert(pool: &PgPool, user_id: i64, data: &Value) -> Result<WebSetting, DbError> {
    let setting = sqlx::query_as!(
        WebSetting,
        r#"
        INSERT INTO web_settings (id, user_id, data)
        VALUES ($1, $2, $3)
        ON CONFLICT (user_id) DO UPDATE
        SET data = EXCLUDED.data,
            updated_at = now()
        RETURNING id, user_id, data
        "#,
        id::next(),
        user_id,
        data,
    )
    .fetch_one(pool)
    .await?;
    Ok(setting)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_notifications_require_an_explicit_preference() {
        for data in [serde_json::json!({}), serde_json::json!({"theme": "dark"})] {
            let prefs = ClientPreferences::from_data(&data);
            assert!(!prefs.live_updates);
            assert_eq!(prefs.link_mode, LinkMode::Both);
        }
        let enabled = ClientPreferences::from_data(&serde_json::json!({
            "plamenu": {"live_notifications": true}
        }));
        assert!(enabled.live_updates);
        assert!(enabled.sound);
        assert_eq!(enabled.volume, 20);
    }
}
