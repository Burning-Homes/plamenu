//! Mirlo publishes an album as a single Audio without an audio attachment.
//! Its own release widget handles the track list, previews and play limits.
use super::{i18n::Locale, session::MaybeWebUser};
use crate::{AppState, error::ApiError};
use axum::{
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use maud::html;
use plamenu_db::{account, status};
use url::Url;

pub(super) struct Release {
    pub host: String,
    number: u32,
}

impl Release {
    // Pin the widget to the AP object's own actor and numeric release id.
    // Never use a third-party iframe URL or HTML supplied by a remote post.
    pub(super) fn parse(uri: &str, actor: &str, page: &str) -> Option<Self> {
        let object = Url::parse(uri).ok()?;
        let page = Url::parse(page).ok()?;
        let host = object.domain()?.to_owned();
        if object.scheme() != "https"
            || object.port().is_some()
            || object.origin() != page.origin()
            || [&object, &page].iter().any(|u| {
                !u.username().is_empty()
                    || u.password().is_some()
                    || u.query().is_some()
                    || u.fragment().is_some()
            })
        {
            return None;
        }
        let path = object.path_segments()?.collect::<Vec<_>>();
        let ["v1", "ap", "artists" | "profiles", artist, "releases", id] = path.as_slice() else {
            return None;
        };
        let number = id.parse::<u32>().ok()?;
        let parts = page.path_segments()?.collect::<Vec<_>>();
        if artist.is_empty()
            || number == 0
            || number.to_string() != *id
            || !matches!(parts.as_slice(), [slug, "release", title] if !slug.is_empty() && !title.is_empty())
            || uri.strip_suffix(&format!("/releases/{id}")) != Some(actor)
        {
            return None;
        }
        if !host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-'))
        {
            return None;
        }
        Some(Self { host, number })
    }

    fn widget(&self) -> String {
        format!("https://{}/widget/trackGroup/{}", self.host, self.number)
    }
}

/// Only this script-free document can frame a remote player. Keeping it
/// separate works for paginated timelines without adding origins to the
/// enclosing page's CSP or letting a remote server see the post URL.
#[derive(Clone)]
pub(crate) struct PlayerFrame(String);

impl PlayerFrame {
    pub(crate) fn policy(&self) -> axum::http::HeaderValue {
        axum::http::HeaderValue::from_str(&format!(
            "default-src 'none'; style-src 'self'; frame-src {}; frame-ancestors 'self'; base-uri 'none'; form-action 'none'",
            self.0
        )).expect("validated Mirlo widget URL")
    }
}

pub async fn frame(
    State(state): State<AppState>,
    MaybeWebUser(session): MaybeWebUser,
    locale: Locale,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let viewer = session.as_ref().map(|user| user.current.account.id);
    let post = status::find_by_id(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if post.object_type.as_deref() != Some("Audio")
        || post.reblog_of_id.is_some()
        || !matches!(post.visibility.as_str(), "public" | "unlisted")
        || status::is_deleted(&state.pool, id).await?
        || !crate::entities::can_view(&state.pool, &post, viewer).await?
    {
        return Err(ApiError::NotFound);
    }
    let author = account::find_by_id(&state.pool, post.account_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let release = Release::parse(
        post.uri.as_deref().ok_or(ApiError::NotFound)?,
        author.uri.as_deref().ok_or(ApiError::NotFound)?,
        post.url.as_deref().ok_or(ApiError::NotFound)?,
    )
    .ok_or(ApiError::NotFound)?;
    if author.domain.is_none()
        || state.config.is_local_domain(&release.host)
        || !crate::instance_policy::can_federate_domain(
            &state.pool,
            &state.config.domain,
            &release.host,
        )
        .await?
    {
        return Err(ApiError::NotFound);
    }
    let widget = release.widget();
    let title = locale.text("music-release-player");
    let body = html! {
        (maud::DOCTYPE)
        html lang=(locale.tag()) {
            head {
                meta charset="utf-8";
                title { (title) }
                link rel="stylesheet" href={ "/assets/app.css?v=" (*super::assets::ASSET_VERSION) };
            }
            body.mirlo-frame {
                iframe title=(title) src={ (widget) "?variant=card" } referrerpolicy="no-referrer"
                    sandbox="allow-scripts allow-same-origin" {}
            }
        }
    };
    let mut response = (
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        body,
    )
        .into_response();
    response.extensions_mut().insert(PlayerFrame(widget));
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::Release;

    #[test]
    fn mirlo_release_matches_legacy_and_numeric_actors_only_at_their_origin() {
        let page = "https://music.test/band/release/album";
        for actor in [
            "https://music.test/v1/ap/artists/band",
            "https://music.test/v1/ap/profiles/4",
        ] {
            let object = format!("{actor}/releases/19");
            let release = Release::parse(&object, actor, page).unwrap();
            assert_eq!(release.widget(), "https://music.test/widget/trackGroup/19");
            for other in [
                "https://elsewhere.test/band/release/album",
                "https://user@music.test/band/release/album",
                "https://music.test:9443/band/release/album",
            ] {
                assert!(Release::parse(&object, actor, other).is_none());
            }
            for suffix in ["0", "19/extra", "19?redirect=1", "19#other", "-1", "%2F"] {
                assert!(
                    Release::parse(&format!("{actor}/releases/{suffix}"), actor, page).is_none()
                );
            }
        }
    }
}
