//! Bounded public display metadata for verified Fediverse chat accounts.
use super::{ApiError, AppState, Identity, oauth};
use reqwest::{Client, Url};
use serde_json::{Value, json};

fn image(origin: &Url, value: &str) -> Option<Url> {
    let url = origin.join(value).ok()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.as_str().len() <= 2048)
        .then_some(url)
}

fn name_emojis(origin: &Url, name: &str, profile: &Value) -> (Vec<String>, Vec<String>) {
    let mut codes = Vec::new();
    let mut urls = Vec::new();
    let mut add = |code: &str, url: &str, misskey: bool| {
        if codes.len() >= 8
            || code.is_empty()
            || code.len() > 64
            || !code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            || !name.contains(&format!(":{code}:"))
            || codes.iter().any(|existing| existing == code)
        {
            return;
        }
        if let Some(mut url) = image(origin, url) {
            if misskey {
                url.query_pairs_mut().append_pair("static", "1");
            }
            codes.push(code.to_owned());
            urls.push(url.to_string());
        }
    };
    match &profile["emojis"] {
        Value::Array(entries) => {
            for entry in entries {
                if let (Some(code), Some(url)) =
                    (entry["shortcode"].as_str(), entry["static_url"].as_str())
                {
                    add(code, url, false);
                }
            }
        }
        Value::Object(entries) => {
            for (code, url) in entries {
                if let Some(url) = url.as_str() {
                    add(code, url, true);
                }
            }
        }
        _ => {}
    }
    (codes, urls)
}

fn short(value: &Value) -> Option<String> {
    Some(
        value
            .as_str()?
            .chars()
            .filter(|ch| !ch.is_control())
            .take(120)
            .collect(),
    )
}

async fn software(client: &Client, origin: &Url) -> Option<(String, Option<String>)> {
    let index = oauth::read(client.get(origin.join("/.well-known/nodeinfo").ok()?))
        .await
        .ok()?;
    let target = index["links"].as_array()?.iter().find_map(|link| {
        if !matches!(
            link["rel"].as_str()?,
            "http://nodeinfo.diaspora.software/ns/schema/2.0"
                | "http://nodeinfo.diaspora.software/ns/schema/2.1"
        ) {
            return None;
        }
        origin.join(link["href"].as_str()?).ok().filter(|u| {
            u.origin() == origin.origin() && u.username().is_empty() && u.password().is_none()
        })
    })?;
    let info = oauth::read(client.get(target)).await.ok()?;
    Some((
        short(&info["software"]["name"])?,
        short(&info["software"]["version"]),
    ))
}
async fn icon(client: &Client, origin: &Url, misskey: bool) -> Option<String> {
    let value = if misskey {
        oauth::read(client.post(origin.join("/api/meta").ok()?).json(&json!({})))
            .await
            .ok()?
    } else {
        oauth::read(client.get(origin.join("/api/v2/instance").ok()?))
            .await
            .ok()?
    };
    let raw = value
        .get("icon")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().find_map(|v| v["src"].as_str()))
        .or(value["iconUrl"].as_str())
        .or(value["logoImageUrl"].as_str())
        .or(value["thumbnail"]["url"].as_str())?;
    image(origin, raw).map(|u| u.to_string())
}

pub(super) async fn remember(
    state: &AppState,
    client: &Client,
    origin: &Url,
    user: &Identity,
    account: &Value,
    misskey: bool,
) -> Result<(), ApiError> {
    let (codes, mut urls) = name_emojis(origin, &user.display_name, account);
    let (software, icon) = tokio::time::timeout(std::time::Duration::from_secs(4), async {
        tokio::join!(software(client, origin), icon(client, origin, misskey))
    })
    .await
    .unwrap_or_default();
    let (name, version) = software.map_or((None, None), |(name, version)| (Some(name), version));
    for url in &mut urls {
        if let Some(local) = image_link(state, origin, url).await? {
            *url = local;
        }
    }
    let icon = if let Some(url) = icon {
        image_link(state, origin, &url).await?
    } else {
        None
    };
    sqlx::query!("INSERT INTO live_chat_profiles(subject_key,origin,software,version,icon_url,emoji_codes,emoji_urls)
        VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(subject_key) DO UPDATE SET software=coalesce(excluded.software,live_chat_profiles.software),
        version=coalesce(excluded.version,live_chat_profiles.version),icon_url=coalesce(excluded.icon_url,live_chat_profiles.icon_url),
        emoji_codes=excluded.emoji_codes,emoji_urls=excluded.emoji_urls,refreshed_at=now()",
        user.subject_key,origin.origin().ascii_serialization(),name,version,icon,&codes,&urls).execute(&state.pool).await?;
    Ok(())
}

/// Register images from an authenticated profile. Browsers fetch them at the
/// room origin, including in third-party frames with private media settings.
pub(super) async fn image_link(
    state: &AppState,
    origin: &Url,
    value: &str,
) -> Result<Option<String>, ApiError> {
    let Some(url) = image(origin, value) else {
        return Ok(None);
    };
    let key = crate::auth::hash_secret(url.as_str());
    sqlx::query!(
        "INSERT INTO live_chat_images(image_key,remote_url) VALUES($1,$2)
        ON CONFLICT(image_key) DO UPDATE SET refreshed_at=now()",
        key,
        url.as_str()
    )
    .execute(&state.pool)
    .await?;
    Ok(Some(format!(
        "https://{}/assets/chat-profile/{key}",
        state.config.domain
    )))
}

pub(super) async fn serve_image(
    axum::extract::State(state): axum::extract::State<AppState>,
    axum::extract::Path(key): axum::extract::Path<String>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    use axum::http::header;
    use plamenu_db::instance_policy;
    const MAX_IMAGE_BYTES: usize = 512 * 1024;
    static FETCHES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
    if key.len() != 43 {
        return Err(ApiError::NotFound);
    }
    let source = sqlx::query_scalar!(
        "SELECT remote_url FROM live_chat_images WHERE image_key=$1",
        key
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::NotFound)?;
    let url = Url::parse(&source).map_err(|_| ApiError::NotFound)?;
    let host = url.host_str().ok_or(ApiError::NotFound)?;
    if !instance_policy::domain_allows_federation(&state.pool, host).await?
        || instance_policy::domain_rejects_media(&state.pool, host).await?
        || plamenu_federation::guard::check_url_syntax(&url, state.config.allow_private_fetch)
            .is_err()
    {
        return Err(ApiError::NotFound);
    }
    let _permit = FETCHES
        .try_acquire()
        .map_err(|_| ApiError::TooManyRequests)?;
    let mut response = oauth::client(state.config.allow_private_fetch)?
        .get(url)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| ApiError::NotFound)?;

    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ApiError::NotFound)? {
        if bytes.len() + chunk.len() > MAX_IMAGE_BYTES {
            return Err(ApiError::NotFound);
        }
        bytes.extend_from_slice(&chunk);
    }
    let mime = match image::guess_format(&bytes) {
        Ok(image::ImageFormat::Jpeg) => "image/jpeg",
        Ok(image::ImageFormat::Png) => "image/png",
        Ok(image::ImageFormat::WebP) => "image/webp",
        Ok(image::ImageFormat::Gif) => "image/gif",
        Ok(image::ImageFormat::Avif) => "image/avif",
        _ => return Err(ApiError::NotFound),
    };
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        bytes,
    ))
}
