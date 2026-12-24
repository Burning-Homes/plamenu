//! HTTP server assembly for Plamenu.

pub mod actions;
pub mod actor_notifications;
pub mod actor_reconciliation;
pub mod admin_log;
pub mod altcha;
pub mod archive;
pub mod archive_worker;
pub mod audio;
pub mod auth;
mod avatar;
pub mod build_info;
pub mod bulk_import;
pub mod cache;
pub mod collections;
pub mod compose;
pub mod config;
pub mod containers;
pub mod conversations;
pub mod crypto;
pub mod crypto_gate;
pub mod delivery;
pub mod discovery;
pub mod emoji;
pub mod entities;
pub mod error;
pub mod events;
pub mod federation;
pub mod filters;
pub mod followers_sync;
pub mod groups;
pub mod hidden_gate;
pub mod identity;
pub mod import_worker;
pub mod ingest;
mod inline_media;
pub mod instance_actor;
pub mod instance_policy;
pub mod key_store;
pub mod languages;
pub mod link_preview;
pub mod link_verify;
pub mod live_ingest;
pub mod live_refresh;
mod live_replay;
pub mod local_identity;
pub mod mailer;
pub mod maintenance;
pub mod media_cleanup_worker;
pub mod media_gate;
pub mod media_limits;
pub mod media_processing;
pub mod media_transcode;
pub mod media_worker;
pub mod mentions;
pub mod migration;
pub mod moderation;
pub mod music_activity;
pub mod music_album_access;
pub mod music_artworks;
pub mod music_assets;
mod music_bytes;
pub mod music_clients;
pub mod music_collections;
pub mod music_downloads;
pub mod music_entities;
pub mod music_favourites;
pub mod music_feeds;
pub mod music_follows;
pub mod music_jobs;
pub mod music_library_federation;
pub mod music_listening;
pub mod music_local;
pub mod music_mine;
mod music_original;
pub mod music_outputs;
pub mod music_podcasts;
pub mod music_publications;
pub mod music_queues;
pub mod music_radios;
pub mod music_remote;
pub mod music_renditions;
pub mod music_saved;
pub mod music_shares;
pub mod music_stats;
pub mod music_track_details;
mod mutation;
pub mod native_live;
pub mod note;
pub mod notification_config;
pub mod notification_mail;
pub mod oauth_app;
pub mod owncast;
pub mod parent_fetch;
pub mod places;
pub mod poll_expiry;
pub mod polls;
mod post_collections;
pub mod private_forums;
pub mod profile;
pub mod quote_verify;
pub mod rate_limit;
pub mod registration;
pub mod relays;
pub mod remote;
pub mod remote_history;
pub mod reply_fetch;
mod routes;
pub mod storage_mirror;
#[doc(hidden)]
pub use routes::scheduled_statuses::create_scheduled_video;
pub mod scheduled_status_publish;
mod search;
pub mod self_destruct;
pub mod severance;
pub mod sign_in;
pub mod signed_fetch;
pub mod state;
pub mod statuses_cleanup;
pub mod storage;
pub mod streaming;
pub mod subsonic;
mod sync;
pub mod time_zones;
pub mod totp;
pub mod translation;
pub mod trends;
pub mod video;
pub mod video_analytics;
pub mod video_channel_backfill;
pub mod video_channels;
pub mod video_clip;
pub mod video_distribution;
pub mod video_edit;
pub mod video_history;
pub mod video_metadata;
pub mod video_mirrors;
pub mod video_offload;
pub mod video_playlists;
pub mod video_playlists_remote;
pub mod video_poster;
pub mod video_processor;
pub mod video_resources;
pub mod video_source_edit;
pub mod video_source_import;
pub mod video_source_sync;
pub(crate) mod video_views;
pub mod video_worker;
pub mod web;
pub mod web_push;
pub mod webhooks;
pub mod webmentions;
pub mod webxdc;
pub mod webxdc_realtime;
pub mod worker;
pub mod workers;

use axum::Router;

/// Per-request security choices shared between extractors / handlers and the
/// outer response-header middleware. The middleware reads them after rendering
/// to choose the matching HTML CSP.
#[derive(Default)]
struct RequestSecurityChoices {
    direct_remote_media: std::sync::atomic::AtomicBool,
    oauth_form_action: std::sync::OnceLock<String>,
}

#[derive(Clone, Default)]
pub(crate) struct RequestSecurityContext(std::sync::Arc<RequestSecurityChoices>);

impl RequestSecurityContext {
    fn allow_direct_remote_media(&self) {
        self.0
            .direct_remote_media
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }

    fn direct_remote_media_allowed(&self) -> bool {
        self.0
            .direct_remote_media
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Allows a validated OAuth callback source on the authorization page's
    /// `form-action`. Chromium applies that directive to redirects after a
    /// form POST, so a self-only policy otherwise blocks the authorization
    /// server's redirect back to a web client.
    pub(crate) fn allow_oauth_form_action(&self, source: String) {
        let _ = self.0.oauth_form_action.set(source);
    }

    fn oauth_form_action(&self) -> Option<&str> {
        self.0.oauth_form_action.get().map(String::as_str)
    }
}
use axum::extract::Request;
pub use config::Config;
pub use state::AppState;
use tower_http::trace::TraceLayer;

pub use build_info::{BUILD_INFO, BuildInfo};
/// Publicly reported product version. Release builds expose only `SemVer`;
/// non-release builds also expose their channel, build, and source identity.
pub const VERSION: &str = build_info::PUBLIC_VERSION;
/// Authored `SemVer` used for release/update comparisons.
pub const PACKAGE_VERSION: &str = build_info::PACKAGE_VERSION;
/// Exact build identity for administrative and diagnostic output.
pub const FULL_VERSION: &str = build_info::FULL_VERSION;
pub const SOURCE_URL: &str = "https://codefloe.com/plamenu/plamenu";

/// The Mastodon API version targeted by Plamenu.
pub const MASTODON_COMPAT_VERSION: &str = "5.0.4";

/// The version string reported through the Mastodon-compatible API.
///
/// Clients gate features on the leading Mastodon version, so we advertise the
/// API level we target and identify ourselves in the compat suffix (the same
/// convention `GoToSocial` and Pleroma use).
#[must_use]
pub fn compat_version() -> String {
    format!("{MASTODON_COMPAT_VERSION} (compatible; Plamenu {VERSION})")
}

/// The tracing span for one HTTP request. Unlike tower-http's default span it
/// records only the URI *path*, never the query string: several endpoints carry
/// bearer-like secrets there — the streaming `access_token`, password-reset and
/// e-mail-confirmation tokens, and signup invite codes — and the default span
/// records the whole URI, leaking them verbatim under `RUST_LOG=debug`.
fn make_request_span(request: &Request) -> tracing::Span {
    tracing::debug_span!(
        "request",
        method = %request.method(),
        path = %request.uri().path(),
        version = ?request.version(),
    )
}

/// Response paths that carry credentials, authorization codes, reset or
/// confirmation tokens, or 2FA challenges, or that render a signed-in user's
/// private settings. Their responses must never be cached by a browser or a
/// shared proxy. Prefixes match on a path-segment boundary so `/login` does not
/// also match an unrelated `/loginfoo`.
fn is_credential_path(path: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "/chat",
        "/login",        // password + security-key sign-in
        "/signup",       // registration (may carry an invite token)
        "/logout",       // session termination
        "/auth",         // password reset + e-mail confirmation
        "/oauth",        // authorize consent, token, revoke
        "/api/v3/user",  // Lemmy-compatible login, tokens, and account settings
        "/settings",     // private settings pages (security, applications, …)
        "/web/settings", // their POST mutation actions
        "/rest",         // Subsonic query and form credentials
        "/music/clients",
        "/web/music/clients",
        "/api/v1/music/clients",
        "/music/share",              // anonymous music capabilities live in the query
        "/music/shares",             // owner sharing management
        "/web/music/share-links",    // one-time raw capability response
        "/web/music/shares",         // native revoke forms
        "/api/v1/music/share-links", // one-time raw capability response
        "/api/v1/music/shares",      // private sharing overview
    ];
    PREFIXES
        .iter()
        .any(|prefix| match path.strip_prefix(prefix) {
            Some(rest) => rest.is_empty() || rest.starts_with('/'),
            None => false,
        })
}

fn is_music_share_path(path: &str) -> bool {
    [
        "/music/share",
        "/music/shares",
        "/web/music/share-links",
        "/web/music/shares",
        "/api/v1/music/share-links",
        "/api/v1/music/shares",
    ]
    .iter()
    .any(|prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// The full content-security policy, **enforced** on every HTML response
/// since the 2026-07-30/31 staging report-only pass. That window surfaced
/// exactly one violation class — the blurhash placeholder painted through
/// `canvas.toDataURL()`, which now encodes to a `blob:` URL instead — and a
/// scripted browser pass over home, public, profiles, attachments, video
/// playback, the composer, login, and the admin console came back clean.
///
/// Shape notes: `default-src 'none'` with every fetch directive named, so a
/// future feature that forgets to declare an origin surfaces as a console
/// error and a `/csp-report` entry, not a silently-permitted request. `blob:`
/// in `script-src`/`worker-src` is hls.js's demuxer worker, in `img-src` the
/// composer's local upload previews and blurhash placeholders, in
/// `media-src` MSE playback. `data:` is deliberately absent everywhere. The
/// single inline bootstrap is admitted by sha256 of
/// [`web::layout::BOOTSTRAP_SCRIPT`] — a hash, not a nonce, so both header
/// variants are per-process constants and public pages stay cacheable. The
/// direct-media variant admits remote HTTPS images and media; it is selected only
/// after the browser session resolves a user whose direct-media preference is
/// on. Anonymous and opted-out pages retain the same-origin policy.
/// The second `style-src` hash admits the exact stylesheet injected by the
/// pinned ALTCHA 3.2.3 widget. This keeps the signup widget functional without
/// opening every page to arbitrary inline styles; an ALTCHA upgrade must update
/// the hash as well. `style-src-attr 'unsafe-inline'` covers the three validated
/// computed `style=` attributes (role colour, role swatch, poll bar). CSP
/// violation reporting is optional:
/// its directive is emitted only when the default-off `csp_reporting` config
/// flag deliberately enables the matching route.
fn content_security_policy(
    allow_direct_media: bool,
    config: &Config,
    oauth_form_action: Option<&str>,
    embeddable: bool,
    chat_frame: Option<&str>,
) -> axum::http::HeaderValue {
    use sha2::Digest;
    let hash = data_encoding::BASE64.encode(&sha2::Sha256::digest(web::layout::BOOTSTRAP_SCRIPT));
    let media_sources = if allow_direct_media {
        "'self' blob: https:"
    } else {
        "'self' blob:"
    };
    let reporting = if config.csp_reporting {
        "; report-uri /csp-report"
    } else {
        ""
    };
    let form_action = oauth_form_action.map_or_else(
        || "'self'".to_owned(),
        |callback| format!("'self' {callback}"),
    );
    let webxdc_domain = config.webxdc_domain();
    let domain = &config.domain;
    let frame_source = chat_frame.map_or_else(String::new, |origin| format!(" {origin}"));
    let frame_ancestors = if embeddable { "*" } else { "'none'" };
    // Federated P2P HLS needs to signal to the publisher's signed WSS tracker.
    // Hash manifests and all media HTTP still use our same-origin proxy; do
    // not broaden connect-src to cross-origin HTTPS.
    axum::http::HeaderValue::from_str(&format!(
        "default-src 'none'; script-src 'self' blob: 'sha256-{hash}'; \
             style-src 'self' 'sha256-ZgqGuQlekW98cv0XQjYUGCLTvc3q5MkU+2SkqlFGoTM='; \
             style-src-attr 'unsafe-inline'; \
             img-src {media_sources}; media-src {media_sources}; connect-src 'self' wss:; \
             worker-src 'self' blob:; frame-src https://*.{webxdc_domain} https://{domain}/web/mirlo/{frame_source}; \
             manifest-src 'self'; form-action {form_action}; \
             base-uri 'none'; frame-ancestors {frame_ancestors}; object-src 'none'{reporting}"
    ))
    .expect("a base64 hash is always a valid header value")
}

// Only explicit HTML browser requests to first-party sign-in forms receive
// an HTML throttle explanation. API clients retain their existing JSON body.
fn browser_login_locale(request: &Request) -> Option<web::i18n::Locale> {
    use axum::http::{Method, header};

    if request.method() != Method::POST
        || !matches!(request.uri().path(), "/login" | "/login/challenge")
    {
        return None;
    }
    let accept = request.headers().get(header::ACCEPT)?.to_str().ok()?;
    let html = accept.split(',').any(|range| {
        let mut parts = range.split(';');
        if !parts
            .next()
            .unwrap_or_default()
            .trim()
            .eq_ignore_ascii_case("text/html")
        {
            return false;
        }
        parts.all(|parameter| {
            let (name, value) = parameter.trim().split_once('=').unwrap_or_default();
            !name.eq_ignore_ascii_case("q")
                || value
                    .parse::<f32>()
                    .is_ok_and(|quality| quality > 0.0 && quality <= 1.0)
        })
    });
    html.then(|| web::i18n::Locale::from_headers(request.headers()))
}

fn browser_login_throttle(
    mut response: axum::response::Response,
    locale: Option<web::i18n::Locale>,
) -> axum::response::Response {
    use axum::http::{HeaderValue, StatusCode, header};

    if response.status() == StatusCode::TOO_MANY_REQUESTS
        && let Some(locale) = locale
    {
        *response.body_mut() =
            axum::body::Body::from(web::session::login_rate_limit_page(locale).into_string());
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        headers.remove(header::CONTENT_LENGTH);
        headers.remove(header::CONTENT_ENCODING);
        headers.remove(header::ETAG);
        headers.append(
            header::VARY,
            HeaderValue::from_static("Accept, Accept-Language"),
        );
    }
    response
}

fn is_chat_document(path: &str) -> bool {
    path.strip_prefix("/chat/").is_some_and(|part| {
        crate::routes::native_live_hls::valid_uuid(part.strip_suffix("/overlay").unwrap_or(part))
    })
}

fn is_public_embed(path: &str) -> bool {
    path.strip_prefix("/web/statuses/")
        .and_then(|rest| rest.strip_suffix("/embed"))
        .is_some_and(|id| id.parse::<i64>().is_ok())
        || web::music_embeds::is_frame_path(path)
}

fn set_referrer_policy(headers: &mut axum::http::HeaderMap, private: bool) {
    use axum::http::{HeaderValue, header};
    // Keep paths and query strings — password-reset and confirmation links
    // carry their token there — out of cross-origin referrers. The untrusted
    // Webxdc origin and explicit sensitive-route responses have the stricter
    // contract that they send no referrer at all. Preserve only that exact
    // stronger policy, never an arbitrary handler-supplied weaker policy.
    let no_referrer = private
        || headers
            .get(header::REFERRER_POLICY)
            .is_some_and(|value| value == "no-referrer");
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static(if no_referrer {
            "no-referrer"
        } else {
            "strict-origin-when-cross-origin"
        }),
    );
}

/// Global response hardening. Denies framing of every HTML page except the
/// public, read-only status and music embeds; this blocks clickjacking of login, OAuth
/// consent, and settings actions, and marks credential-bearing responses
/// `no-store` so browsers and shared proxies never retain them. Wired in
/// application middleware so direct deployments are protected regardless of the
/// reverse proxy.
async fn security_headers(
    axum::extract::State(state): axum::extract::State<AppState>,
    mut request: Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{HeaderValue, header};

    let login_locale = browser_login_locale(&request);
    let has_session = web::session::raw_session_token(request.headers()).is_some();
    let sensitive = is_credential_path(request.uri().path());
    let music_share = is_music_share_path(request.uri().path());
    let chat_document = is_chat_document(request.uri().path());
    let embeddable = chat_document || is_public_embed(request.uri().path());
    let security = RequestSecurityContext::default();
    request.extensions_mut().insert(security.clone());
    let mut response = browser_login_throttle(next.run(request).await, login_locale);
    let embeddable_response = embeddable && response.status().is_success();
    let player_frame = response
        .extensions_mut()
        .remove::<web::mirlo::PlayerFrame>();
    let chat_frame = response.extensions_mut().remove::<web::chat::ChatFrame>();
    let headers = response.headers_mut();
    // Content-type sniffing is refused everywhere, not just on HTML. It
    // matters most on `/media/{file}`, which serves attacker-supplied bytes
    // under a server-chosen content type (and `application/octet-stream` for
    // anything unrecognised): without this a browser may sniff such a
    // response into HTML and run it on our own origin.
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let is_html = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|content_type| content_type.starts_with("text/html"));
    // Signed-in pages can embed private controls, including bookmark folder names.
    // Keep explicit route policies (e.g. public embeds or credential pages).
    if is_html && has_session {
        headers
            .entry(header::CACHE_CONTROL)
            .or_insert(HeaderValue::from_static("private, no-store"));
    }
    let webxdc_runtime = headers.remove("x-plamenu-webxdc-runtime").is_some();
    set_referrer_policy(headers, chat_document || music_share || webxdc_runtime);
    if is_html && webxdc_runtime {
        // Asset loaders (including Three.js ImageBitmapLoader) fetch local
        // blob/data URLs before decoding them. These schemes do not contact
        // the network; external destinations remain excluded from connect-src.
        let policy = HeaderValue::from_str(&format!(
            "default-src 'self' data: blob:; script-src 'self' 'unsafe-inline' \
             'unsafe-eval' blob:; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data: blob:; media-src 'self' data: blob:; \
             font-src 'self' data:; connect-src 'self' blob: data:; worker-src 'self' blob:; \
             child-src blob:; frame-ancestors https://{}; object-src 'none'; \
             base-uri 'self'; form-action 'none'",
            state.config.domain
        ))
        .expect("validated domains form valid CSP values");
        headers.insert(header::CONTENT_SECURITY_POLICY, policy);
    } else if is_html && let Some(player) = player_frame {
        headers.insert(header::CONTENT_SECURITY_POLICY, player.policy());
        headers.insert(
            header::X_FRAME_OPTIONS,
            HeaderValue::from_static("SAMEORIGIN"),
        );
    } else if is_html {
        if !embeddable_response {
            headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        }
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            content_security_policy(
                security.direct_remote_media_allowed(),
                &state.config,
                security.oauth_form_action(),
                embeddable_response,
                chat_frame.as_ref().map(|frame| frame.0.as_str()),
            ),
        );
    }
    if sensitive {
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(if music_share {
                "private, no-store"
            } else {
                "no-store"
            }),
        );
        if music_share {
            headers.insert(
                header::VARY,
                HeaderValue::from_static("Authorization, Cookie"),
            );
            headers.insert(
                "x-robots-tag",
                HeaderValue::from_static("noindex, noarchive"),
            );
        }
        headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    }
    response
}

/// Builds the complete application router.
pub fn build_router(state: AppState) -> Router {
    routes::router(state.clone())
        .layer(axum::middleware::from_fn_with_state(
            state,
            security_headers,
        ))
        .layer(TraceLayer::new_for_http().make_span_with(make_request_span))
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::sync::{Arc, Mutex};

    use tracing_subscriber::fmt::MakeWriter;

    /// A `MakeWriter` that appends every log line into a shared buffer the test
    /// can read back.
    #[derive(Clone, Default)]
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl SharedBuffer {
        fn contents(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    impl io::Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for SharedBuffer {
        type Writer = SharedBuffer;
        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    fn request_span_records_path_but_not_query_secrets() {
        let buffer = SharedBuffer::default();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(buffer.clone())
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .finish();

        tracing::subscriber::with_default(subscriber, || {
            let request = axum::http::Request::builder()
                .method("GET")
                .uri("/api/v1/streaming?access_token=SUPER_SECRET_TOKEN")
                .body(axum::body::Body::empty())
                .unwrap();
            let span = super::make_request_span(&request);
            let _entered = span.enter();
            tracing::debug!("handling request");
        });

        let logged = buffer.contents();
        assert!(
            logged.contains("path=/api/v1/streaming"),
            "span should record the request path, got: {logged}"
        );
        assert!(
            !logged.contains("SUPER_SECRET_TOKEN"),
            "span must not record query-string secrets, got: {logged}"
        );
        assert!(
            !logged.contains("access_token"),
            "span must not record the query string at all, got: {logged}"
        );
    }

    #[test]
    fn credential_paths_are_classified_no_store() {
        for path in [
            "/login",
            "/login/challenge",
            "/login/webauthn/options",
            "/signup",
            "/logout",
            "/auth/password/new",
            "/auth/password/edit",
            "/auth/confirmation",
            "/oauth/authorize",
            "/oauth/token",
            "/oauth/revoke",
            "/settings",
            "/settings/security",
            "/settings/applications/new",
            "/web/settings/webauthn",
        ] {
            assert!(
                super::is_credential_path(path),
                "{path} should be sensitive"
            );
        }
    }

    #[test]
    fn public_paths_are_not_classified_no_store() {
        for path in [
            "/",
            "/public",
            "/explore",
            "/loginfoo",       // not a `/login` sub-path
            "/settingsful",    // not a `/settings` sub-path
            "/assets/app.css", // cacheable static asset
            "/media/abc123.png",
            "/@alice",
            "/users/alice/outbox",
            "/health",
        ] {
            assert!(
                !super::is_credential_path(path),
                "{path} should not be sensitive"
            );
        }
    }
}
