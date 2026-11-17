//! HTML-first live creation and credential management. The key is never put
//! in a URL, cookie, log, GET response or database plaintext.

use axum::{
    body::Bytes,
    extract::{
        Path, Query, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
};
use maud::{Markup, html};
use plamenu_db::{account, native_live};
use serde::Deserialize;

use super::{
    i18n::Locale,
    layout,
    session::{MaybeWebUser, WebUser, csrf_rejection},
    settings::{field, form_pairs, redirect_to},
};
use crate::{AppState, error::ApiError};

fn private(result: Result<Response, ApiError>) -> Response {
    let mut response = result.unwrap_or_else(IntoResponse::into_response);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Cookie"));
    response.headers_mut().insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response
}

fn rendition_mask(pairs: &[(String, String)]) -> Result<i32, ApiError> {
    let ceiling = field(pairs, "quality")
        .unwrap_or("0")
        .parse::<i32>()
        .unwrap_or(0);
    let mut mask = 0;
    for (_, value) in pairs.iter().filter(|(k, _)| k == "rendition") {
        let (flag, height) = match value.as_str() {
            "360" => (1, 360),
            "480" => (2, 480),
            "720" => (4, 720),
            _ => {
                return Err(ApiError::BadRequest(
                    crate::web::i18n::Locale::current().plain("web-error-unknown-rendition"),
                ));
            }
        };
        if ceiling != 0 && height >= ceiling {
            return Err(ApiError::Unprocessable(
                crate::web::i18n::Locale::current()
                    .plain("web-error-choose-additional-qualities-below-the-main-output"),
            ));
        }
        mask |= flag;
    }
    Ok(mask)
}

fn studio_fields(pairs: &[(String, String)]) -> Result<native_live::StudioOptions, ApiError> {
    Ok(native_live::StudioOptions {
        save_replay: field(pairs, "recording") != Some("off"),
        output_height: field(pairs, "quality")
            .unwrap_or("0")
            .parse()
            .ok()
            .filter(|height| matches!(height, 0 | 480 | 720 | 1080))
            .ok_or_else(|| {
                ApiError::Unprocessable(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-choose-a-listed-video-quality"),
                )
            })?,
        chat_enabled: field(pairs, "chat") != Some("off"),
        rendition_mask: rendition_mask(pairs)?,
        clips_enabled: field(pairs, "clips") == Some("on"),
    })
}

fn playback_fields(pairs: &[(String, String)]) -> Result<native_live::PlaybackOptions, ApiError> {
    let minutes = field(pairs, "dvr_minutes")
        .unwrap_or("10")
        .parse::<i32>()
        .map_err(|_| {
            ApiError::Unprocessable(
                crate::web::i18n::Locale::current().plain("web-error-choose-a-dvr-window"),
            )
        })?;
    let latency_mode = match field(pairs, "latency").unwrap_or("balanced") {
        "balanced" => 1,
        "resilient" => 2,
        "low" => 3,
        _ => {
            return Err(ApiError::Unprocessable(
                crate::web::i18n::Locale::current().plain("web-error-choose-a-latency-mode"),
            ));
        }
    };
    let options = native_live::PlaybackOptions {
        dvr_window_seconds: minutes.checked_mul(60).ok_or_else(|| {
            ApiError::Unprocessable(
                crate::web::i18n::Locale::current()
                    .plain("web-error-choose-a-supported-dvr-window"),
            )
        })?,
        latency_mode,
    };
    if !options.valid() {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current().plain("web-error-choose-a-supported-dvr-window"),
        ));
    }
    Ok(options)
}

fn playback_controls(locale: Locale, selected: native_live::PlaybackOptions) -> Markup {
    html! {
        label.settings-field {
            span.settings-field__label { (locale.text("videos-live-dvr-window")) }
            select name="dvr_minutes" required {
                @for (minutes, key) in [(0, "videos-live-dvr-off"), (5, "videos-live-dvr-5"),
                    (10, "videos-live-dvr-10"), (15, "videos-live-dvr-15"),
                    (30, "videos-live-dvr-30")] {
                    option value=(minutes) selected[selected.dvr_window_seconds == minutes * 60] {
                        (locale.text(key))
                    }
                }
            }
        }
        label.settings-field {
            span.settings-field__label { (locale.text("videos-live-latency")) }
            select name="latency" required {
                option value="low" selected[selected.latency_mode == 3] {
                    (locale.text("videos-live-latency-low"))
                }
                option value="balanced" selected[selected.latency_mode == 1] {
                    (locale.text("videos-live-latency-balanced"))
                }
                option value="resilient" selected[selected.latency_mode == 2] {
                    (locale.text("videos-live-latency-resilient"))
                }
            }
        }
        p.settings-field__hint {(locale.text("videos-live-playback-hint"))}
    }
}

fn quality_controls(locale: Locale, selected: native_live::StudioOptions) -> Markup {
    html! {
                                label.settings-field {
                                    span.settings-field__label { (locale.text("studio-quality")) }
                                    select name="quality" {
                                        option value="0" { (locale.text("studio-quality-auto")) }
                                        @for height in ["480","720","1080"] {
                                            option value=(height) selected[selected.output_height.to_string()==height] { (height) "p" }
                                        }
                                    }
                                }
                                fieldset.settings-form__group {legend {(locale.text("studio-renditions"))}
                                    @for height in ["360","480","720"] {label.settings-field__choice {
                                        input type="checkbox" name="rendition" value=(height) checked[native_live::rendition_heights(selected.rendition_mask).any(|h|h.to_string()==height)];
                                        (height) "p"
                                    }}
                                }
    }
}

fn playback_summary(locale: Locale, selected: native_live::PlaybackOptions) -> Markup {
    let rewind = match selected.dvr_window_seconds / 60 {
        5 => "videos-live-dvr-5",
        10 => "videos-live-dvr-10",
        15 => "videos-live-dvr-15",
        30 => "videos-live-dvr-30",
        _ => "videos-live-dvr-off",
    };
    let latency = match selected.latency_mode {
        3 => "videos-live-latency-low",
        2 => "videos-live-latency-resilient",
        _ => "videos-live-latency-balanced",
    };
    html! {span.video-form__summary-value {(locale.text(rewind)) " · " (locale.text(latency))}}
}

fn schedule_form(user: &WebUser, id: i64, starts: &[time::OffsetDateTime]) -> Markup {
    let locale = user.locale;
    let additional = starts
        .iter()
        .skip(1)
        .map(|at| user.clock.input_value(*at))
        .collect::<Vec<_>>()
        .join("\n");
    html! {
        form.settings-form method="post" action=(format!("/web/videos/live/{id}/schedule")) data-live-schedules
            data-added=(locale.text("videos-live-schedule-added"))
            data-duplicate=(locale.text("videos-live-schedule-duplicate")) {
            input type="hidden" name="csrf" value=(user.csrf);
            label.settings-field {
                span.settings-field__label { (locale.text("videos-live-planned-start")) }
                input type="datetime-local" name="scheduled_at"
                    value=(starts.first().map(|at| user.clock.input_value(*at)).unwrap_or_default());
            }
            label.settings-field {
                span.settings-field__label { (locale.text("videos-live-additional-starts")) }
                textarea name="scheduled_starts" rows="4" { (additional) }
            }
            p.settings-field__hint { (locale.text("videos-live-additional-starts-hint")) }
            (schedule_picker(locale))
            p.settings-field__hint {
                (locale.text("videos-live-schedule-hint")) " " (user.clock.name())
            }
            button type="submit" { (locale.text("videos-live-save-schedule")) }
        }
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one HTML authoring template with independent native disclosure sections"
)]
pub(super) async fn creation_form(
    state: &AppState,
    user: &WebUser,
    pairs: &[(String, String)],
    error: Option<&str>,
) -> Result<Markup, ApiError> {
    let owned =
        plamenu_db::video_channel_access::available(&state.pool, user.current.account.id).await?;
    let ids = owned
        .iter()
        .map(|channel| channel.account_id)
        .collect::<Vec<_>>();
    let channels = account::find_by_ids(&state.pool, &ids).await?;
    let locale = user.locale;
    let value = |key| field(pairs, key).unwrap_or_default();
    let playback = playback_fields(pairs).unwrap_or(native_live::PlaybackOptions {
        dvr_window_seconds: 600,
        latency_mode: 1,
    });
    let editor = html! {
                form.settings-form.compose method="post" action="/web/videos/live" data-live-schedules
                    data-added=(locale.text("videos-live-schedule-added"))
                    data-duplicate=(locale.text("videos-live-schedule-duplicate")) {
                    input type="hidden" name="csrf" value=(user.csrf);
                    (super::videos::composer_intro(locale, "studio-live-intro", error))
                    fieldset.compose__type-fields {
                        legend.visually-hidden { (locale.text("studio-live-details")) }
                        (super::videos::composer_title(locale, value("title")))
                        div.compose__field {
                            label.compose__legend for="live-description" { (locale.text("videos-description")) }
                            textarea id="live-description" name="description" rows="5" maxlength="10000" { (value("description")) }
                        }
                        (super::videos::composer_channel(locale, &channels, value("channel"), false))
                        (super::videos::composer_visibility(locale, value("visibility")))
                        details.video-form__section open[error.is_some()] {
                            summary {(locale.text("compose-video-settings"))}
                            div.video-form__section-body {
                                label.settings-field {
                                    span.settings-field__label { (locale.text("studio-announcement")) }
                                    select name="announcement" {
                                        @for (mode,label) in [("now","studio-announce-now"),("start","studio-announce-start"),("never","studio-announce-never")] {
                                            option value=(mode) selected[value("announcement")==mode] {(locale.text(label))}
                                        }
                                    }
                                }
                                label.settings-field {
                                    span.settings-field__label { (locale.text("studio-recording")) }
                                    select name="recording" {
                                        option value="on" selected[value("recording")!="off"] { (locale.text("studio-record-on")) }
                                        option value="off" selected[value("recording")=="off"] { (locale.text("studio-record-off")) }
                                    }
                                }
                                label.settings-field {
                                    span.settings-field__label { (locale.text("studio-chat")) }
                                    select name="chat" {
                                        option value="on" selected[value("chat")!="off"] { (locale.text("studio-chat-on")) }
                                        option value="off" selected[value("chat")=="off"] { (locale.text("studio-chat-off")) }
                                    }
                                }
                                label.settings-field__choice {
                                    input type="checkbox" name="clips" value="on" checked[value("clips")=="on"];
                                    span.settings-field__label { (locale.text("studio-allow-clips")) }
                                }
                                (super::video_workspace::language_field("videos-language", value("language"), false, "live", locale))
                                (super::video_metadata::fields(value("category"), value("licence"), locale))
                                label.settings-field {
                                    span.settings-field__label { (locale.text("compose-content-warning")) }
                                    input name="spoiler_text" maxlength="500" value=(value("spoiler_text"));
                                }
                                label.settings-field__choice {
                                    input type="checkbox" name="sensitive" value="true" checked[value("sensitive")=="true"];
                                    span.settings-field__label { (locale.text("compose-sensitive")) }
                                }
                            }
                        }
                    }
                    details.video-form__section open[error.is_some()] {
                        summary {(locale.text("videos-live-playback-settings")) (playback_summary(locale,playback))}
                        div.video-form__section-body {
                            (quality_controls(locale, studio_fields(pairs).unwrap_or_default()))
                            (playback_controls(locale, playback))
                        }
                    }
                    details.video-form__section open[error.is_some() || !value("scheduled_at").is_empty() || value("permanent")=="yes"] {
                        summary {(locale.text("studio-live-schedule"))}
                        div.video-form__section-body {
                            p.settings-field__hint {(locale.text("studio-live-schedule-intro")) " " (user.clock.name())}
                            label.settings-field {
                                span.settings-field__label { (locale.text("videos-live-planned-start")) }
                                input type="datetime-local" name="scheduled_at" value=(value("scheduled_at"));
                            }
                            div.video-field__heading {
                                label.settings-field__choice {
                                    input type="checkbox" name="permanent" value="yes" checked[value("permanent")=="yes"];
                                    span.settings-field__label { (locale.text("studio-live-reusable")) }
                                }
                                (super::video_workspace::help(locale,"studio-live-reusable",&html! {p {(locale.text("videos-live-intro"))}}))
                            }
                            details.video-form__section open[!value("scheduled_starts").is_empty()] {
                                summary {(locale.text("videos-live-additional-starts"))}
                                div.video-form__section-body {
                                    (schedule_picker(locale))
                                    div.settings-field {
                                        div.video-field__heading {
                                            label.settings-field__label for="live-additional-starts" { (locale.text("videos-live-additional-starts")) }
                                            (super::video_workspace::help(locale,"videos-live-additional-starts",&html! {p {(locale.text("videos-live-additional-starts-hint"))}}))
                                        }
                                        textarea id="live-additional-starts" name="scheduled_starts" rows="3" { (value("scheduled_starts")) }
                                    }
                                }
                            }
                        }
                    }
                    div.compose__toolbar {
                        div.compose__actions {
                            a href="/videos" { (locale.text("studio-cancel")) }
                            button type="submit" { (locale.text("videos-live-create")) }
                        }
                    }
                }
    };
    let body = super::view::media_composer(locale, "live", &editor);
    Ok(layout::shell(
        &locale.text("videos-live-title"),
        Some(user),
        &body,
    ))
}

fn schedule_picker(locale: Locale) -> Markup {
    html! {
        div hidden data-live-schedule-picker {
            label.settings-field {
                span.settings-field__label { (locale.text("videos-live-pick-another-start")) }
                input type="datetime-local" data-live-schedule-date;
            }
            button type="button" data-live-schedule-add { (locale.text("videos-live-add-start")) }
            p role="status" aria-live="polite" data-live-schedule-status {}
        }
    }
}

pub async fn new_page(
    State(state): State<AppState>,
    user: WebUser,
    Query(selection): Query<super::actor_profiles::ChannelSelection>,
) -> Response {
    if let Err(error) = selection.validate(&state, &user).await {
        return error.into_response();
    }
    let pairs = selection
        .channel
        .map(|id| vec![("channel".to_owned(), id.to_string())])
        .unwrap_or_default();
    private(
        creation_form(&state, &user, &pairs, None)
            .await
            .map(IntoResponse::into_response),
    )
}

#[derive(Deserialize)]
pub struct RewindQuery {
    #[serde(default)]
    slice: i32,
}

/// Native controls and an ordinary GET form keep the DVR reachable with
/// scripts disabled; each selection gets a finite, seekable MP4 snapshot.
pub async fn rewind_page(
    State(state): State<AppState>,
    Path(media_id): Path<i64>,
    Query(query): Query<RewindQuery>,
    MaybeWebUser(session): MaybeWebUser,
    request_locale: Locale,
) -> Result<Response, ApiError> {
    if plamenu_db::media::public_access_blocked(&state.pool, media_id).await? {
        return Err(ApiError::NotFound);
    }
    let live = native_live::public_dvr(&state.pool, media_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let media = plamenu_db::media::find_by_ids(&state.pool, &[media_id])
        .await?
        .into_iter()
        .next()
        .ok_or(ApiError::NotFound)?;
    let status_id = media.status_id.ok_or(ApiError::NotFound)?;
    let locale = session.as_ref().map_or(request_locale, |user| user.locale);
    let elapsed = (time::OffsetDateTime::now_utc() - live.started_at)
        .whole_seconds()
        .max(0);
    let configured = live.window_seconds / crate::routes::live_dvr::CLIP_SECONDS;
    let available =
        (elapsed / i64::from(crate::routes::live_dvr::CLIP_SECONDS) + 1).min(i64::from(configured));
    if query.slice < 0 || i64::from(query.slice) >= available {
        return Err(ApiError::NotFound);
    }
    let bucket = crate::routes::live_dvr::current_bucket();
    let src = crate::routes::live_dvr::clip_url(media_id, bucket, query.slice);
    let body = html! {
        section.column {
            h1 { (locale.text("status-live-rewind")) }
            p { (locale.text("status-live-rewind-intro")) }
            p { a href=(format!("/web/statuses/{status_id}")) { (locale.text("status-live-return")) } }
            form.settings-form method="get" action=(format!("/videos/live/{media_id}/rewind")) {
                label.settings-field {
                    span.settings-field__label { (locale.text("status-live-rewind-position")) }
                    select name="slice" {
                        @for slice in 0..available {
                            @let start = slice * 5;
                            @let end = start + 5;
                            option value=(slice) selected[i64::from(query.slice) == slice] {
                                (start) "–" (end)
                            }
                        }
                    }
                }
                button type="submit" { (locale.text("status-live-rewind-load")) }
            }
            video.live-rewind-player src=(src) controls playsinline preload="metadata"
                aria-label=(locale.text("status-live-rewind-player")) {}
            p.settings-field__hint { (locale.text("status-live-rewind-hint")) }
        }
    };
    Ok(layout::shell(&locale.text("status-live-rewind"), session.as_ref(), &body).into_response())
}

fn encoder_settings(state: &AppState, user: &WebUser, id: i64, key: Option<&str>) -> Markup {
    let locale = user.locale;
    let bind = state.config.live_ingest_bind;
    let encoder_addr = |addr: std::net::SocketAddr| {
        if addr.ip().is_loopback() {
            addr.to_string()
        } else {
            format!("{}:{}", state.config.domain, addr.port())
        }
    };
    let addr = state
        .config
        .live_ingest_public_addr
        .clone()
        .unwrap_or_else(|| encoder_addr(bind));
    let server = format!("rtmp://{addr}/live");
    let secure_server = state
        .config
        .live_rtmps
        .as_ref()
        .map(|rtmps| format!("rtmps://{}/live", encoder_addr(rtmps.bind)));
    let https_ingest = format!("https://{}/live/ingest", state.config.domain);
    html! {
        details.video-form__section.video-form__panel {
            summary {(locale.text("studio-live-encoder"))}
            @if key.is_some() { p { (locale.text("videos-live-secret-once")) } }
            label.settings-field {
                span.settings-field__label { (locale.text("videos-live-server")) }
                input type="text" readonly value=(server);
            }
            @if bind.ip().is_loopback() && state.config.live_ingest_public_addr.is_none() {
                p.settings-field__hint { (locale.text("videos-live-local-encoder")) }
            }
            @if let Some(secure_server) = secure_server {
                label.settings-field {
                    span.settings-field__label { (locale.text("videos-live-secure-server")) }
                    input type="text" readonly value=(secure_server);
                }
                p.settings-field__hint { (locale.text("videos-live-rtmps-help")) }
            }
            @if let Some(key) = key {
                label.settings-field {
                    span.settings-field__label { (locale.text("videos-live-secret")) }
                    input type="text" readonly value=(key);
                }
            }
            label.settings-field {
                span.settings-field__label { (locale.text("videos-live-https-server")) }
                input type="text" readonly value=(https_ingest);
            }
            p.settings-field__hint { (locale.text("videos-live-https-help")) }
            p.settings-field__hint { (locale.text("videos-live-transport-warning")) }
            @if key.is_none() {
                p { (locale.text("videos-live-key-hidden")) }
                form.settings-form method="post" action=(format!("/web/videos/live/{id}/rotate-key")) {
                    input type="hidden" name="csrf" value=(user.csrf);
                    p.settings-field__hint id="live-rotate-warning" { (locale.text("videos-live-rotate-warning")) }
                    button type="submit" aria-describedby="live-rotate-warning" { (locale.text("videos-live-rotate")) }
                }
            }
        }
    }
}

pub async fn create(State(state): State<AppState>, user: WebUser, body: Bytes) -> Response {
    private(create_inner(&state, &user, &body).await)
}

async fn create_inner(
    state: &AppState,
    user: &WebUser,
    body: &Bytes,
) -> Result<Response, ApiError> {
    let pairs = form_pairs(body).map_err(ApiError::BadRequest)?;
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return Ok(csrf_rejection());
    }
    user.current.require_scope("write:media")?;
    user.current.require_scope("write:statuses")?;
    let result = async {
        let title = field(&pairs, "title").unwrap_or_default().trim();
        let description = field(&pairs, "description").unwrap_or_default().trim();
        let language = field(&pairs, "language").filter(|value| !value.is_empty());
        let visibility = field(&pairs, "visibility").unwrap_or("public");
        let permanent = field(&pairs, "permanent") == Some("yes");
        let playback = playback_fields(&pairs)?;
        let scheduled_starts = schedule_fields(state, user, &pairs).await?;
        if !(3..=120).contains(&title.chars().count()) {
            return Err(ApiError::Unprocessable(
                crate::web::i18n::Locale::current()
                    .plain("web-error-give-the-broadcast-a-title-of-3-120-characters"),
            ));
        }
        let channel_id = if field(&pairs, "channel") == Some("default") {
            crate::video::default_channel(state, &user.current.account)
                .await?
                .id
        } else {
            field(&pairs, "channel")
                .and_then(|value| value.parse::<i64>().ok())
                .ok_or(ApiError::Unprocessable(
                    crate::web::i18n::Locale::current().plain("web-error-choose-a-video-channel"),
                ))?
        };
        let created = crate::native_live::create_with_options(
            state,
            &user.current.account,
            channel_id,
            title,
            description,
            language,
            visibility,
            permanent,
            playback,
            &scheduled_starts,
            &crate::video_metadata::Input {
                category: field(&pairs, "category").map(serde_json::Value::from),
                licence: field(&pairs, "licence").map(serde_json::Value::from),
                spoiler_text: field(&pairs, "spoiler_text").map(str::to_owned),
                sensitive: Some(serde_json::Value::Bool(
                    field(&pairs, "sensitive") == Some("true"),
                )),
            },
            studio_fields(&pairs)?,
            field(&pairs, "announcement").unwrap_or("now"),
        )
        .await?;
        manage_inner(state, user, created.status.id, Some(&created.ingest_key)).await
    }
    .await;
    match result {
        Err(ApiError::Unprocessable(message)) => Ok((
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            creation_form(state, user, &pairs, Some(&message)).await?,
        )
            .into_response()),
        other => other,
    }
}

async fn schedule_fields(
    state: &AppState,
    user: &WebUser,
    pairs: &[(String, String)],
) -> Result<Vec<time::OffsetDateTime>, ApiError> {
    let first = field(pairs, "scheduled_at").unwrap_or_default().trim();
    let additional = field(pairs, "scheduled_starts").unwrap_or_default();
    let raw = std::iter::once(first)
        .chain(additional.lines().map(str::trim))
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    if raw.len() > 16 {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current()
                .plain("web-error-choose-no-more-than-16-planned-starts"),
        ));
    }
    let mut starts = Vec::with_capacity(raw.len());
    for value in raw {
        starts.push(
            super::scheduled::resolve_local_instant(
                state,
                user,
                value,
                &user.locale.text("live-planned-time-field"),
            )
            .await?,
        );
    }
    starts.sort_unstable();
    crate::native_live::validate_schedules(&starts)?;
    Ok(starts)
}

#[derive(Deserialize)]
pub struct PlaybackPing {
    token: String,
}

pub async fn playback_state(
    State(state): State<AppState>,
    Path(media): Path<i64>,
) -> Result<Response, ApiError> {
    if plamenu_db::media::public_access_blocked(&state.pool, media).await? {
        return Err(ApiError::NotFound);
    }
    let state = sqlx::query_scalar!(
        r#"SELECT coalesce(m.live_state,'video') AS "state!"
        FROM media_attachments m JOIN statuses s ON s.id=m.status_id
        WHERE m.id=$1 AND s.deleted_at IS NULL AND (s.visibility IN ('public','unlisted')
        OR EXISTS(SELECT 1 FROM public_native_videos p WHERE p.media_id=m.id))
        -- STUBFILTER: filter on the associated live status"#,
        media
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], axum::Json(state)).into_response())
}

pub async fn playback_ping(
    State(state): State<AppState>,
    Path(media): Path<i64>,
    headers: HeaderMap,
    axum::Json(ping): axum::Json<PlaybackPing>,
) -> Result<axum::Json<Option<i64>>, ApiError> {
    if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        != Some(&format!("https://{}", state.config.domain))
        || !crate::routes::native_live_hls::valid_uuid(&ping.token)
    {
        return Err(ApiError::BadRequest(
            crate::web::i18n::Locale::current().plain("web-error-invalid-playback-session"),
        ));
    }
    if let Some(value) = crate::video_views::local_playback(&state, media, &ping.token).await? {
        Ok(axum::Json(Some(value)))
    } else {
        Ok(axum::Json(
            crate::video_views::remote_playback(&state, media, &ping.token).await?,
        ))
    }
}

pub async fn manage(State(state): State<AppState>, Path(id): Path<i64>, user: WebUser) -> Response {
    private(manage_inner(&state, &user, id, None).await)
}

pub async fn update_playback(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    user: WebUser,
    body: Bytes,
) -> Response {
    private(update_playback_inner(&state, &user, id, &body).await)
}

pub async fn update_schedule(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    user: WebUser,
    body: Bytes,
) -> Response {
    private(update_schedule_inner(&state, &user, id, &body).await)
}

async fn update_schedule_inner(
    state: &AppState,
    user: &WebUser,
    id: i64,
    body: &Bytes,
) -> Result<Response, ApiError> {
    let pairs = form_pairs(body).map_err(ApiError::BadRequest)?;
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return Ok(csrf_rejection());
    }
    user.current.require_scope("write:statuses")?;
    let planned = schedule_fields(state, user, &pairs).await?;
    if !native_live::update_schedule(&state.pool, id, user.current.account.id, &planned).await? {
        return Err(ApiError::Conflict(
            crate::web::i18n::Locale::current()
                .plain("web-error-the-planned-start-can-only-change-while-the-broadcast"),
        ));
    }
    if let Err(error) = crate::native_live::federate_state(state, id).await {
        tracing::warn!(%error, status_id = id, "could not announce live schedule");
    }
    Ok(redirect_to(&format!("/videos/live/{id}")))
}

async fn update_playback_inner(
    state: &AppState,
    user: &WebUser,
    id: i64,
    body: &Bytes,
) -> Result<Response, ApiError> {
    let pairs = form_pairs(body).map_err(ApiError::BadRequest)?;
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return Ok(csrf_rejection());
    }
    user.current.require_scope("write:statuses")?;
    let playback = playback_fields(&pairs)?;
    let studio = field(&pairs, "quality")
        .map(|_| studio_fields(&pairs))
        .transpose()?;
    if !native_live::update_output(&state.pool, id, user.current.account.id, playback, studio)
        .await?
    {
        return Err(ApiError::Conflict(
            crate::web::i18n::Locale::current()
                .plain("web-error-playback-settings-can-only-change-while-the-broadcast-is"),
        ));
    }
    if let Err(error) = crate::native_live::federate_state(state, id).await {
        tracing::warn!(%error, status_id = id, "could not announce live playback settings");
    }
    Ok(redirect_to(&format!("/videos/live/{id}")))
}

fn calendar_settings(locale: Locale, calendar_url: &str) -> Markup {
    html! {
                    section.video-form__section-body aria-labelledby="live-calendar-heading" {
                    h3 id="live-calendar-heading" { (locale.text("videos-live-calendar-heading")) }
                    p { (locale.text("videos-live-calendar-hint")) }
                    label for="live-calendar-url" { (locale.text("videos-live-calendar-broadcast")) }
                    input id="live-calendar-url" type="url" readonly value=(calendar_url);
                    p { a href=(calendar_url) {
                        (locale.text("videos-live-calendar-broadcast"))
                    } }
                    p { a href=(format!("{calendar_url}?reminder=15")) {
                        (locale.text("videos-live-calendar-reminder"))
                    } }
                }
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "The studio template keeps the owner controls together"
)]
async fn manage_inner(
    state: &AppState,
    user: &WebUser,
    id: i64,
    key: Option<&str>,
) -> Result<Response, ApiError> {
    let broadcast = native_live::owned_by_status(&state.pool, id, user.current.account.id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let status = plamenu_db::status::find_by_id(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let studio = native_live::studio_options(&state.pool, broadcast.media_id).await?;
    let replay_ready = broadcast.state == "ended"
        && plamenu_db::media::find_by_ids(&state.pool, &[broadcast.media_id])
            .await?
            .first()
            .is_some_and(|media| media.file_name.is_some());
    let sessions = if broadcast.permanent {
        native_live::session_replays(&state.pool, broadcast.media_id).await?
    } else {
        Vec::new()
    };
    let locale = user.locale;
    let state_label = live_state_label(&broadcast.state);
    let calendar_url = format!(
        "https://{}/videos/live/{id}/calendar.ics",
        state.config.domain
    );
    let link = sqlx::query!(
        "SELECT w.timing,w.audience,w.announced FROM live_watch_links w WHERE w.media_id=$1",
        broadcast.media_id
    )
    .fetch_optional(&state.pool)
    .await?;
    let audience = link
        .as_ref()
        .map_or(status.visibility.as_str(), |link| link.audience.as_str());
    let announcement = link.as_ref().map_or("studio-post-published", |link| {
        if link.announced {
            "studio-post-published"
        } else if link.timing == "start" {
            "studio-post-pending"
        } else {
            "studio-announce-never"
        }
    });
    let public = plamenu_db::video::publications(&state.pool, &[id])
        .await?
        .pop()
        .ok_or(ApiError::NotFound)?;
    let source = plamenu_db::status::source_of(&state.pool, id)
        .await?
        .unwrap_or_default();
    let clips=sqlx::query!("SELECT id,file_name,created_at FROM live_clips WHERE media_id=$1 AND ready ORDER BY id DESC LIMIT 100",broadcast.media_id).fetch_all(&state.pool).await?;
    let quota_hit=sqlx::query_scalar::<_,bool>("SELECT recording_quota_hit FROM native_live_sessions WHERE media_id=$1 ORDER BY generation DESC LIMIT 1")
        .bind(broadcast.media_id).fetch_optional(&state.pool).await?.unwrap_or(false);
    let body = html! {
        section.column.video-form {
            header.video-workspace__header {
                h1 { (locale.text("videos-live-manage")) }
                @if quota_hit {p.settings__error role="alert" {(locale.text("upload-live-stopped")) " " a href="/settings/storage" {(locale.text("upload-view-storage"))}}}
                h2 data-studio-title { (status.title.as_deref().unwrap_or_default()) }
                p { @if announcement != "studio-announce-never" { (locale.text(if audience == "public" {"videos-public"} else {"videos-unlisted"})) " · " } (locale.text(if studio.save_replay {"studio-record-on"} else {"studio-record-off"})) }
                p { (locale.text(announcement)) }
                p role="status" data-studio-state { (locale.text(state_label)) }
            }
            nav.video-workspace__nav aria-label=(locale.text("videos-live-manage")) {
                @if key.is_some() { a href=(format!("/videos/live/{id}")) {(locale.text("videos-live-manage"))} }
                a href="/videos?view=live" {(locale.text("studio-live"))}
                a href=(format!("/watch/{}",public.uuid)) {(locale.text("studio-watch-page"))}
            }
            section.studio-health data-studio-health=(format!("/videos/live/{id}/health")) data-unavailable=(locale.text("studio-health-unavailable")) {
                h2 {(locale.text("studio-health"))}
                dl {
                    div {dt {(locale.text("studio-signal"))} dd data-metric="signal" {"—"} }
                    div {dt {(locale.text("studio-viewers"))} dd data-metric="viewers" {"—"} }
                    div {dt {(locale.text("studio-uptime"))} dd data-metric="uptime" {"—"} }
                    div {dt {(locale.text("studio-bitrate"))} dd data-metric="bitrate" {"—"} }
                }
            }
            details.video-form__section data-studio-monitor hidden[broadcast.state!="live"] {
                summary {(locale.text("studio-monitor"))}
                label.studio-preview-quality { (locale.text("studio-preview-quality")) }
                video controls muted playsinline preload="none" data-live="live" data-live-dvr="0"
                    data-hls=(format!("/media/hls/{}/master.m3u8",broadcast.media_id))
                    src=(format!("/media/live/{}/stream.mp4",broadcast.media_id))
                    data-src=(format!("/media/live/{}/stream.mp4",broadcast.media_id)) {}
            }
            details.video-form__section {summary {(locale.text("studio-live-details"))}
                form.settings-form data-studio-details method="post" action=(format!("/web/videos/live/{id}/details")) {
                    input type="hidden" name="csrf" value=(user.csrf);
                    label.settings-field {(locale.text("videos-name")) input name="title" required minlength="3" maxlength="120" value=(status.title.as_deref().unwrap_or_default());}
                    label.settings-field {(locale.text("videos-description")) textarea name="description" maxlength="10000" rows="3" {(source.text)}}
                    button type="submit" {(locale.text("studio-save-details"))}
                    p data-studio-feedback role="status" {}
                }
            }
            @if broadcast.state != "ended" {
                (browser_publisher(locale, user, id))
            }
            div data-studio-room hidden[!studio.chat_enabled] { (super::chat::panel(&format!("/chat/{}", public.uuid),locale)) }
            form method="post" action=(format!("/web/videos/live/{id}/chat")) data-studio-chat-toggle data-enable=(locale.text("studio-chat-enable")) data-disable=(locale.text("studio-chat-disable")) {
                input type="hidden" name="csrf" value=(user.csrf);
                input type="hidden" name="enabled" value=(if studio.chat_enabled {"off"} else {"on"});
                button type="submit" { (locale.text(if studio.chat_enabled {"studio-chat-disable"} else {"studio-chat-enable"})) }
            }
            @if studio.clips_enabled || !clips.is_empty() {
                details.video-form__section {summary {(locale.text("studio-clips"))}
                    ul {@for clip in clips {li {
                        a href=(format!("/media/{}",clip.file_name)) {(locale.text("studio-clip")) " " (user.clock.element_absolute(clip.created_at))}
                        form method="post" action=(format!("/web/videos/live/{id}/clips/{}/delete",clip.id)) {
                            input type="hidden" name="csrf" value=(user.csrf);
                            button type="submit" {(locale.text("studio-delete-clip"))}
                        }
                    }}}
                }
            }
            @if replay_ready {
                p { a href=(format!("/watch/{}", public.uuid)) { (locale.text("videos-live-watch-replay")) } }
            } @else if broadcast.state == "ended" && !broadcast.permanent && studio.save_replay {
                p { (locale.text("videos-live-replay-processing")) }
            }
            @if broadcast.permanent && !sessions.is_empty() {
                section aria-labelledby="live-session-replays" {
                    h3 id="live-session-replays" { (locale.text("videos-live-session-replays")) }
                    ol {
                        @for session in &sessions {
                            @if let Some(replay_status_id) = session.status_id {
                                li { a href=(session.watch_uuid.as_ref().map_or_else(||format!("/web/statuses/{replay_status_id}"),|uuid|format!("/watch/{uuid}"))) {
                                    (locale.text("videos-live-watch-replay")) " " (session.generation)
                                } }
                            } @else if session.ended_at.is_some() {
                                li { (locale.text("videos-live-replay-processing")) " " (session.generation) }
                            }
                        }
                    }
                }
            }
            @if broadcast.state == "interrupted" {
                p { (locale.text("videos-live-reconnect-help")) }
            }
            @if broadcast.state == "waiting" {
                details.video-form__section.video-form__panel {
                    summary {(locale.text("studio-live-schedule"))}
                    div.video-form__section-body {
                        (schedule_form(user, id, &broadcast.scheduled_starts))
                    }
                }
                details.video-form__section.video-form__panel {
                    summary {(locale.text("videos-live-calendar-heading"))}
                    (calendar_settings(locale,&calendar_url))
                }
                details.video-form__section.video-form__panel {
                    summary {(locale.text("videos-live-playback-settings")) (playback_summary(locale,native_live::PlaybackOptions {
                        dvr_window_seconds: broadcast.dvr_window_seconds, latency_mode: broadcast.latency_mode,
                    }))}
                    div.video-form__section-body {
                form.settings-form method="post" action=(format!("/web/videos/live/{id}/playback")) {
                    input type="hidden" name="csrf" value=(user.csrf);
                    fieldset.settings-form__group {
                        legend { (locale.text("videos-live-playback-settings")) }
                        (quality_controls(locale,studio))
                        label.settings-field {span.settings-field__label {(locale.text("studio-recording"))}
                            select name="recording" {
                                option value="on" selected[studio.save_replay] {(locale.text("studio-record-on"))}
                                option value="off" selected[!studio.save_replay] {(locale.text("studio-record-off"))}
                            }
                        }
                        label.settings-field__choice {input type="checkbox" name="clips" value="on" checked[studio.clips_enabled]; (locale.text("studio-allow-clips"))}
                        (playback_controls(locale, native_live::PlaybackOptions {
                            dvr_window_seconds: broadcast.dvr_window_seconds,
                            latency_mode: broadcast.latency_mode,
                        }))
                    }
                    button type="submit" { (locale.text("videos-live-save-playback")) }
                }
            }
                    }
                }
            script defer src="/assets/live-broadcast.js" {}
            (encoder_settings(state, user, id, key))
        }
    };
    let mut response =
        layout::shell(&locale.text("videos-live-manage"), Some(user), &body).into_response();
    response
        .extensions_mut()
        .insert(super::chat::ChatFrame("'self'".into()));
    Ok(response)
}

fn browser_publisher(locale: Locale, user: &WebUser, id: i64) -> Markup {
    html! {
        section.live-browser-publisher hidden data-live-browser
            data-status-id=(id) data-csrf=(user.csrf)
            data-unsupported=(locale.text("videos-live-browser-unsupported"))
            data-connection-error=(locale.text("videos-live-browser-connection-error"))
            data-start-error=(locale.text("videos-live-browser-start-error"))
            data-start-timeout=(locale.text("videos-live-browser-start-timeout"))
            data-permission-denied=(locale.text("videos-live-browser-permission-denied"))
            data-device-unavailable=(locale.text("videos-live-browser-device-unavailable"))
            data-audio-unavailable=(locale.text("videos-live-browser-audio-unavailable"))
            data-device-busy=(locale.text("videos-live-browser-device-busy"))
            data-interrupted=(locale.text("videos-live-browser-capture-interrupted"))
            data-requesting=(locale.text("videos-live-browser-requesting"))
            data-preview-ready=(locale.text("videos-live-preview-ready"))
            data-preview-cancelled=(locale.text("videos-live-preview-cancelled"))
            data-slow-connection=(locale.text("videos-live-browser-slow"))
            data-on-air=(locale.text("videos-live-browser-on-air"))
            data-switching=(locale.text("videos-live-browser-switching"))
            data-switch-failed=(locale.text("videos-live-browser-switch-failed"))
            data-preview-changed=(locale.text("videos-live-preview-changed"))
            data-starting=(locale.text("videos-live-browser-starting"))
            data-apply=(locale.text("videos-live-browser-apply"))
            data-stopped=(locale.text("videos-live-browser-stopped"))
            data-stopping=(locale.text("videos-live-browser-stopping"))
            data-camera-unknown=(locale.text("videos-live-browser-unknown-camera"))
            data-mic-unknown=(locale.text("videos-live-browser-unknown-mic")) {
            h2 { (locale.text("videos-live-browser-title")) }
            p { (locale.text("videos-live-browser-intro")) }
            fieldset.live-browser-publisher__sources data-live-sources {
                legend { (locale.text("videos-live-browser-sources")) }
                div {
                    @for (value, key) in [
                        ("screen", "videos-live-browser-screen"),
                        ("camera", "videos-live-browser-camera-device"),
                        ("mic", "videos-live-browser-mic-device"),
                    ] {
                        label {
                            input type="checkbox" value=(value) checked[value != "screen"];
                            (locale.text(key))
                        }
                    }
                }
            }
            p.settings-field__hint hidden data-live-empty { (locale.text("videos-live-browser-empty")) }
            div.live-browser-publisher__actions {
                button type="button" data-live-prepare { (locale.text("videos-live-browser-prepare")) }
                button type="button" data-live-stop hidden { (locale.text("videos-live-browser-stop")) }
            }
            p role="status" aria-live="polite" data-live-status {}
            div.live-browser-publisher__preview hidden data-live-stage {
                video autoplay muted playsinline hidden data-live-preview
                    aria-label=(locale.text("videos-live-browser-preview")) {}
            }
            div.live-browser-publisher__confirm {
                button type="button" data-live-start hidden {(locale.text("media-create-live"))}
                button type="button" data-live-update hidden {(locale.text("videos-live-browser-update"))}
                button type="button" data-live-cancel hidden {(locale.text("videos-live-cancel-preview"))}
            }
            details.video-form__section {
                summary {(locale.text("videos-live-browser-devices"))}
                (browser_capture_controls(locale))
            }
        }

    }
}

fn browser_capture_controls(locale: Locale) -> Markup {
    html! {
        fieldset.live-browser-publisher__devices hidden data-live-devices {
            legend.visually-hidden { (locale.text("videos-live-browser-devices")) }
            p.settings-field__hint {(locale.text("videos-live-browser-device-hint"))}
            label {
                span { (locale.text("videos-live-browser-camera-device")) }
                select data-live-camera-device {
                    option value="" { (locale.text("videos-live-browser-default-camera")) }
                }
            }
            label {
                span { (locale.text("videos-live-browser-mic-device")) }
                select data-live-mic-device {
                    option value="" { (locale.text("videos-live-browser-default-mic")) }
                }
            }
            label hidden data-live-overlay {
                span { (locale.text("videos-live-browser-position")) }
                select data-live-position {
                    @for corner in ["bottom-right", "bottom-left", "top-right", "top-left"] {
                        option value=(corner) { (locale.text(&format!("videos-live-browser-{corner}"))) }
                    }
                }
            }
            label hidden data-live-overlay {
                span { (locale.text("videos-live-browser-size")) }
                select data-live-size {
                    @for percent in [25, 35, 15] {
                        option value=(percent) { (percent) "%" }
                    }
                }
            }
            label.live-browser-publisher__screen-audio {
                input type="checkbox" checked data-live-screen-audio;
                (locale.text("videos-live-browser-screen-audio"))
            }

        }
    }
}

fn live_state_label(state: &str) -> &'static str {
    match state {
        "live" => "videos-live-state-live",
        "interrupted" => "videos-live-state-interrupted",
        "ended" => "videos-live-state-ended",
        _ => "videos-live-state-waiting",
    }
}

pub async fn rotate_key(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    user: WebUser,
    body: Bytes,
) -> Response {
    private(rotate_inner(&state, &user, id, &body).await)
}

#[derive(Deserialize)]
struct BrowserHello {
    csrf: String,
    mime: String,
}

/// The browser submits encoded camera/screen chunks over its same-origin
/// authenticated socket. The first message supplies CSRF and container type;
/// neither the session cookie nor the RTMP key is exposed to page JavaScript.
pub async fn browser_publish(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    user: WebUser,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    user.current.require_scope("write:media")?;
    if headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        != Some(format!("https://{}", state.config.domain).as_str())
    {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current().plain("web-error-cross-origin-broadcast-refused"),
        ));
    }
    let broadcast = native_live::owned_by_status(&state.pool, id, user.current.account.id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if broadcast.state == "ended" {
        return Err(ApiError::Gone);
    }
    Ok(upgrade
        .max_message_size(2 * 1024 * 1024)
        .max_frame_size(2 * 1024 * 1024)
        .on_upgrade(move |socket| browser_socket(state, id, user, socket))
        .into_response())
}

async fn browser_socket(state: AppState, status_id: i64, user: WebUser, mut socket: WebSocket) {
    let hello = tokio::time::timeout(std::time::Duration::from_secs(10), socket.recv()).await;
    let Some(Ok(Message::Text(text))) = hello.ok().flatten() else {
        return;
    };
    let Ok(hello) = serde_json::from_str::<BrowserHello>(&text) else {
        return;
    };
    if !user.csrf_ok(&hello.csrf) {
        return;
    }
    let format = if hello.mime.starts_with("video/webm") {
        crate::live_ingest::InputFormat::BrowserWebm
    } else if hello.mime.starts_with("video/mp4") {
        crate::live_ingest::InputFormat::BrowserMp4
    } else {
        let _ = socket
            .send(Message::Text(
                "{\"error\":\"Unsupported recording format\"}".into(),
            ))
            .await;
        return;
    };
    let Ok(Some(session)) =
        native_live::claim_owned(&state.pool, status_id, user.current.account.id).await
    else {
        let _ = socket
            .send(Message::Text(
                "{\"error\":\"Broadcast already in use or ended\"}".into(),
            ))
            .await;
        return;
    };
    let (finished, completion) = tokio::sync::oneshot::channel();
    let sender = match crate::live_ingest::start_piped(
        &state,
        session.clone(),
        format,
        Some(finished),
    )
    .await
    {
        Ok(sender) => sender,
        Err(error) => {
            tracing::warn!(%error, media = session.media_id, "cannot prepare browser live ingest");
            let _ = native_live::finish(
                &state.pool,
                &session,
                native_live::FinishReason::Interrupted,
            )
            .await;
            return;
        }
    };
    if let Err(error) = crate::native_live::federate_state(&state, session.status_id).await {
        tracing::warn!(%error, media = session.media_id, "could not announce browser live start");
    }
    if socket
        .send(Message::Text("{\"ready\":true}".into()))
        .await
        .is_err()
    {
        return;
    }
    while let Ok(Some(message)) =
        tokio::time::timeout(std::time::Duration::from_secs(15), socket.recv()).await
    {
        match message {
            Ok(Message::Binary(bytes)) if !bytes.is_empty() => {
                if sender.sender.send(bytes.to_vec()).await.is_err() {
                    break;
                }
            }
            Ok(Message::Text(text)) if text == "stop" => {
                sender.mark_stopped();
                drop(sender);
                if completion.await.is_ok() {
                    let _ = socket
                        .send(Message::Text("{\"stopped\":true}".into()))
                        .await;
                }
                break;
            }
            Ok(Message::Close(_)) | Err(_) => break,
            _ => {}
        }
    }
}

async fn rotate_inner(
    state: &AppState,
    user: &WebUser,
    id: i64,
    body: &Bytes,
) -> Result<Response, ApiError> {
    let pairs = form_pairs(body).map_err(ApiError::BadRequest)?;
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return Ok(csrf_rejection());
    }
    user.current.require_scope("write:media")?;
    let key = crate::native_live::rotate_ingest_key(state, id, user.current.account.id)
        .await?
        .ok_or(ApiError::NotFound)?;
    manage_inner(state, user, id, Some(&key)).await
}

pub async fn toggle_chat(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    user: WebUser,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    private(async {
        let pairs=form_pairs(&body).map_err(ApiError::BadRequest)?;
        if !user.csrf_ok(field(&pairs,"csrf").unwrap_or_default()){return Ok(csrf_rejection());}
        user.current.require_scope("write:statuses")?;
        let enabled=match field(&pairs,"enabled"){Some("on")=>true,Some("off")=>false,_=>return Err(ApiError::BadRequest(crate::web::i18n::Locale::current().plain("web-error-choose-a-chat-setting")))};
        let mut tx=state.pool.begin().await?;
        let media=sqlx::query_scalar!("SELECT media_id FROM native_live_broadcasts WHERE status_id=$1 AND owner_account_id=$2",id,user.current.account.id)
            .fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?;
        if !plamenu_db::video_channel_access::lock_publication(&mut tx,media,user.current.account.id).await?{return Err(ApiError::NotFound);}
        sqlx::query!("UPDATE native_live_broadcasts SET chat_enabled=$2 WHERE media_id=$1",media,enabled).execute(&mut *tx).await?;
        tx.commit().await?;
        crate::native_live::federate_state(&state,id).await?;
        if headers.get(header::ACCEPT).is_some_and(|v|v=="application/json"){return Ok(axum::Json(enabled).into_response());}
        Ok(redirect_to(&format!("/videos/live/{id}")))
    }.await)
}

pub async fn watch(
    State(state): State<AppState>,
    Path(uuid): Path<String>,
    MaybeWebUser(user): MaybeWebUser,
    request_locale: Locale,
) -> Result<Response, ApiError> {
    let row = sqlx::query!(
        r#"SELECT p.status_id AS "status_id!",coalesce(NOT w.announced,false) AS "link_only!"
        FROM public_native_videos p LEFT JOIN live_watch_links w USING(media_id) WHERE p.uuid=$1"#,
        uuid
    )
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::NotFound)?;
    if !row.link_only {
        return Ok(redirect_to(&format!("/web/statuses/{}", row.status_id)));
    }
    let mut status = plamenu_db::status::find_by_id(&state.pool, row.status_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    status.visibility = "unlisted".into();
    let viewer = user.as_ref().map(|u| u.current.account.id);
    if !crate::entities::can_view(&state.pool, &status, viewer).await? {
        return Err(ApiError::NotFound);
    }
    let entity =
        crate::entities::render_status(&state.pool, &state.config.domain, &status, viewer).await?;
    let locale = user.as_ref().map_or(request_locale, |u| u.locale);
    let path = format!("/watch/{uuid}");
    let viewer = viewer.map(|id| id.to_string());
    let ctx = super::view::Ctx {
        csrf: user.as_ref().map(|u| u.csrf.as_str()),
        viewer_id: viewer.as_deref(),
        return_to: &path,
        filter_context: None,
        prefs: super::pages::view_prefs(&state, user.as_ref(), [&entity]).await?,
        locale,
        clock: super::pages::clock_for(user.as_ref(), locale),
        admin: super::session::AdminCapabilities::default(),
    };
    let video = super::view::Status(&entity);
    let title = status.title.as_deref().unwrap_or("Live");
    let channel = video
        .channel_attribution()
        .into_iter()
        .next()
        .unwrap_or_else(|| video.account());
    let body = html! {
        section.column.thread__focus {
            header.video-form__heading {
                h1 { (title) }
                @if let Some(link) = super::view::video_management_link(&video, &ctx) {
                    details.status__menu data-status-menu {
                        summary.action title=(locale.text("status-more-options")) { (super::view::icon("more")) }
                        div.status__menu-pop { (link) }
                    }
                }
            }
            p { a href=(channel.profile_path()) { (channel.name_markup()) } }
            @if !status.spoiler_text.is_empty() { p { (status.spoiler_text) } }
            (super::view::media_section(&video,&ctx,&[]))
            @if let Some(href) = video.media().iter().find_map(|m|m["discussion_url"].as_str()) {
                (super::chat::panel(href,locale))
            }
            @if !video.content_html().is_empty() {
                details {
                    summary { (locale.text("videos-description")) }
                    div.status__content dir="auto" { (video.content_markup(user.is_some())) }
                }
            }
        }
    };
    let mut response = layout::shell(title, user.as_ref(), &body).into_response();
    response
        .extensions_mut()
        .insert(super::chat::ChatFrame("'self'".into()));
    Ok(private(Ok(response)))
}

pub async fn health(State(state): State<AppState>, Path(id): Path<i64>, user: WebUser) -> Response {
    private(async {
        let broadcast=native_live::owned_by_status(&state.pool,id,user.current.account.id).await?.ok_or(ApiError::NotFound)?;
        let session=sqlx::query!("SELECT session_id,started_at FROM native_live_sessions WHERE media_id=$1 AND ended_at IS NULL",broadcast.media_id)
            .fetch_optional(&state.pool).await?;
        let audience=sqlx::query_scalar!("SELECT live_viewer_count($1)",broadcast.media_id)
            .fetch_one(&state.pool).await?.unwrap_or(0);
        let mut bitrate=None;
        let mut signal=None;
        let mut uptime=None;
        if let Some(session)=session{
            uptime=Some((time::OffsetDateTime::now_utc()-session.started_at).whole_seconds().max(0));
            if let Some(dir)=crate::routes::native_live_hls::playlist_directory(&state,broadcast.media_id,&session.session_id).await
                && let Some(name)=crate::storage_mirror::checkpoint_playlist_file(&dir)
                && let Ok(list)=tokio::fs::read_to_string(dir.join(name)).await {
                let mut duration=None;
                let mut last=None;
                for line in list.lines(){
                    if let Some(raw)=line.strip_prefix("#EXTINF:"){duration=raw.split(',').next().and_then(|n|n.parse::<f64>().ok());}
                    else if crate::routes::native_live_hls::valid_segment(line){last=duration.take().map(|d|(line,d));}
                }
                if let Some((name,seconds))=last && seconds.is_finite() && seconds>0.
                    && let Ok(meta)=tokio::fs::metadata(dir.join(name)).await{
                    bitrate=Some((f64::from(u32::try_from(meta.len()).unwrap_or(u32::MAX)) * 8.0 / seconds / 1000.0).round());
                    signal=meta.modified().ok().and_then(|t|t.elapsed().ok()).map(|age|age.as_secs());
                }
            }
        }
        let quality=if broadcast.state=="live" {Some(user.locale.text(match signal{
            Some(0..=15)=>"studio-signal-good",Some(_)=>"studio-signal-stalled",None=>"studio-signal-starting"}))} else {None};
        Ok(axum::Json(serde_json::json!({"live":broadcast.state=="live","state":user.locale.text(live_state_label(&broadcast.state)),"signal":quality,"uptime":uptime,"bitrate":bitrate,"viewers":audience})).into_response())
    }.await)
}

pub async fn update_details(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    user: WebUser,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    private(async {
        let pairs=form_pairs(&body).map_err(ApiError::BadRequest)?;
        if !user.csrf_ok(field(&pairs,"csrf").unwrap_or_default()){return Ok(csrf_rejection());}
        user.current.require_scope("write:statuses")?;
        native_live::owned_by_status(&state.pool,id,user.current.account.id).await?.ok_or(ApiError::NotFound)?;
        let title=field(&pairs,"title").unwrap_or_default().trim();
        let description=field(&pairs,"description").unwrap_or_default();
        if !(3..=120).contains(&title.chars().count()) || description.chars().count()>10000{return Err(ApiError::Unprocessable(crate::web::i18n::Locale::current().plain("web-error-check-the-stream-title-and-description")));}
        crate::actions::edit_status(&state,&user.current.account,id,crate::actions::EditParams{title:Some(title),text:Some(description),..Default::default()}).await?;
        if headers.get(header::ACCEPT).is_some_and(|v|v=="application/json"){
            return Ok(axum::Json(serde_json::json!({"title":title,"message":user.locale.text("studio-details-saved")})).into_response());
        }
        Ok(redirect_to(&format!("/videos/live/{id}")))
    }.await)
}
