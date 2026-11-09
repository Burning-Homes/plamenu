//! HTML-first native video publishing. Upload/review and publication are
//! separate submissions: a failed metadata validation never discards the file.
use super::{
    i18n::Locale,
    layout,
    session::{WebUser, csrf_rejection},
    settings::{field, form_pairs, redirect_to},
};
use crate::{AppState, actions::PostParams, error::ApiError};
use axum::{
    body::Bytes,
    extract::{Multipart, Path, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
};
use maud::{Markup, html};
use plamenu_db::{account, id, media, video_draft};
use tokio::io::AsyncWriteExt;

#[derive(Default)]
pub(super) struct Draft {
    pub channel: String,
    pub title: String,
    pub description: String,
    pub language: String,
    pub visibility: String,
    pub alt: String,
    pub transcript: String,
    pub visual_audio: String,
    pub poster_time: String,
    pub poster_alt: Option<String>,
    pub media_id: Option<i64>,
    pub scheduled_at: String,
    pub category: String,
    pub licence: String,
    pub spoiler_text: String,
    pub sensitive: bool,
}

async fn owned_preview(
    state: &AppState,
    owner: i64,
    id: Option<i64>,
) -> Result<Option<media::Media>, ApiError> {
    let Some(id) = id else { return Ok(None) };
    Ok(media::find_by_ids(&state.pool, &[id])
        .await?
        .into_iter()
        .find(|m| m.account_id == owner && m.status_id.is_none()))
}

fn poster_picker(draft: &Draft, locale: Locale) -> Markup {
    html! {
        div.settings-field {
            div.video-field__heading { label.settings-field__label for="video-poster-time" { (locale.text("videos-poster-time")) } (super::video_workspace::help(locale,"videos-poster-time",&html! {p id="video-poster-time-hint" {(locale.text("videos-poster-time-hint"))}})) }
            input type="number" id="video-poster-time" name="poster_time" min="0" max="86400" step="0.1" aria-describedby="video-poster-time-hint" value=(if draft.poster_time.is_empty() { "0" } else { &draft.poster_time }) data-poster-time;
        }

        div.video-poster-picker data-poster-picker data-poster-status-prefix=(locale.text("videos-poster-at")) hidden {
            video controls preload="metadata" muted playsinline aria-label=(locale.text("videos-poster-picker")) data-poster-source {}
            button type="button" data-poster-use-current { (locale.text("videos-poster-use-current")) }
            p role="status" aria-live="polite" data-poster-picker-status {}
        }
    }
}

fn review_poster(media_id: i64, time: &str, alt: Option<&str>, locale: Locale) -> Markup {
    let default_alt = locale.text("videos-poster-preview");
    html! {
        figure.video-publish__poster {
            img src=(format!("/videos/drafts/{media_id}/preview/poster")) alt=(alt.unwrap_or(&default_alt));
            figcaption {
                @if alt.is_some() { (locale.text("videos-custom-poster")) }
                @else { (locale.text("videos-poster-at")) " " (time) " s" }
                " · " a href="#video-poster-replace" { (locale.text("videos-replace-poster")) }
            }
        }
    }
}

pub(super) fn replace_poster_form(
    media_id: i64,
    csrf: &str,
    locale: Locale,
    published: bool,
) -> Markup {
    html! {
        section id="video-poster-replace" {
            h2 { (locale.text("videos-replace-poster")) }
            p.settings-field__hint {
                (locale.text(if published { "videos-replace-published-poster-hint" } else { "videos-replace-poster-hint" }))
            }
            form.settings-form data-video-poster-replace method="post"
                action=(if published { format!("/web/videos/{media_id}/poster") } else { format!("/web/videos/drafts/{media_id}/poster") }) enctype="multipart/form-data" {
                input type="hidden" name="csrf" value=(csrf);
                label.settings-field {
                    span.settings-field__label { (locale.text("videos-poster-alt")) }
                    textarea name="poster_alt" rows="3" maxlength="500" required {}
                }
                label.settings-field {
                    span.settings-field__label { (locale.text("videos-poster-file")) }
                    input type="file" name="poster_file" accept="image/png,image/jpeg,image/webp,image/avif,image/jxl,image/gif" required;
                }
                img.video-poster-replace__preview data-poster-replace-preview
                    alt=(locale.text("videos-new-poster-preview")) hidden;
                button type="submit" { (locale.text("videos-save-poster")) }
            }
        }
    }
}

pub(super) fn new_channel_form(
    csrf: &str,
    expand: bool,
    locale: Locale,
    name: &str,
    display_name: &str,
    return_to: &str,
) -> Markup {
    let standalone = return_to == "/videos/channels";
    let form = html! {
            form.settings-form method="post" action="/web/video-channels" {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="return_to" value=(return_to);
                label.settings-field {
                    span.settings-field__label { (locale.text("videos-channel-address")) }
                    input name="username" pattern="[a-zA-Z0-9_]+" maxlength="30" required value=(name);
                }
                label.settings-field {
                    span.settings-field__label { (locale.text("videos-channel-name")) }
                    input name="display_name" maxlength="120" required value=(display_name);
                }
                button type="submit" { (locale.text("videos-new-channel")) }
            }
    };
    if standalone {
        form
    } else {
        html! {details.video-workspace__create open[expand] {summary {(locale.text("videos-new-channel"))} (form)}}
    }
}

fn channel_page(user: &WebUser, name: &str, display_name: &str, error: Option<&str>) -> Response {
    let locale = user.locale;
    let body = html! {section.column.video-workspace {
        h1 {(locale.text("videos-new-channel"))}
        (super::video_workspace::navigation("/videos/channels",locale))
        @if let Some(error)=error {p.settings__error role="alert" {(error)}}
        (new_channel_form(&user.csrf,true,locale,name,display_name,"/videos/channels"))
    }};
    super::video_history::private(
        layout::shell(&locale.text("videos-new-channel"), Some(user), &body).into_response(),
    )
}
pub async fn new_channel(user: WebUser) -> Response {
    channel_page(&user, "", "", None)
}

pub(super) fn composer_intro(locale: Locale, hint: &str, error: Option<&str>) -> Markup {
    html! {
        @if let Some(message) = error { p.compose__error role="alert" { (message) } }
        div.compose__hint {
            (locale.text(hint)) " " (locale.text("studio-required"))
        }
    }
}

pub(super) fn composer_title(locale: Locale, title: &str) -> Markup {
    html! {
        label.settings-field.compose__field {
            span.settings-field__label.compose__legend { (locale.text("videos-name")) span.video-form__required aria-hidden="true" { " *" } }
            input type="text" name="title" aria-label=(locale.text("videos-name")) value=(title) minlength="3" maxlength="120" required;
        }
    }
}

pub(super) fn composer_channel(
    locale: Locale,
    channels: &[account::Account],
    selected: &str,
    locked: bool,
) -> Markup {
    html! {
        @if channels.is_empty() { input type="hidden" name="channel" value="default"; }
        @else {
            label.settings-field.compose__field {
                span.settings-field__label.compose__legend { (locale.text("videos-channel")) span.video-form__required aria-hidden="true" { " *" } }
                @if locked { input type="hidden" name="channel" value=(selected); }
                select name="channel" aria-label=(locale.text("videos-channel")) required disabled[locked] {
                    @for channel in channels {
                        option value=(channel.id) selected[selected == channel.id.to_string()] { (channel.display_name) }
                    }
                }
            }
        }
    }
}

pub(super) fn composer_visibility(locale: Locale, selected: &str) -> Markup {
    html! {
        label.settings-field.compose__field {
            span.settings-field__label.compose__legend { (locale.text("videos-visibility")) }
            select name="visibility" {
                option value="public" selected[selected != "unlisted"] { (locale.text("videos-public")) }
                option value="unlisted" selected[selected == "unlisted"] { (locale.text("videos-unlisted")) }
            }
        }
    }
}

#[allow(clippy::too_many_lines, reason = "one HTML authoring/review template")]
pub(super) async fn page(
    state: &AppState,
    user: &WebUser,
    draft: &Draft,
    error: Option<&str>,
) -> Result<Markup, ApiError> {
    let owned =
        plamenu_db::video_channel_access::available(&state.pool, user.current.account.id).await?;
    let ids = owned.iter().map(|c| c.account_id).collect::<Vec<_>>();
    let channels = account::find_by_ids(&state.pool, &ids).await?;
    let locale = user.locale;
    let preview = owned_preview(state, user.current.account.id, draft.media_id).await?;
    let edit = if let Some(id) = draft.media_id {
        crate::video_source_edit::prepared(state, id, user.current.account.id).await?
    } else {
        None
    };
    let edit_target = edit.as_ref().and_then(|e| e.target_media_id);
    // Derive privacy from stored ownership, never a client-submitted flag.
    let native = if let Some(media) = &preview {
        plamenu_db::video_draft::find_owned(&state.pool, media.id, user.current.account.id)
            .await?
            .is_some()
    } else {
        false
    };
    let caption_tracks = if let Some(media) = &preview {
        plamenu_db::video_captions::for_media(&state.pool, &[media.id])
            .await?
            .remove(&media.id)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let chapter_tracks = if let Some(media) = &preview {
        plamenu_db::video_chapters::for_media(&state.pool, &[media.id])
            .await?
            .remove(&media.id)
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let editor = html! {
                form.settings-form.compose[preview.is_none()] data-video-upload[preview.is_none()] data-video-schedule-form[preview.is_some() && edit.is_none()] method="post"
                    action=(if edit.is_some(){format!("/web/videos/drafts/{}/alternatives",draft.media_id.unwrap())}else{"/web/videos".into()})
                    enctype=(if edit.is_some(){"application/x-www-form-urlencoded"}else{"multipart/form-data"}) {
                    input type="hidden" name="csrf" value=(user.csrf);
                    @if preview.is_none() {
                        (composer_intro(locale, "videos-intro", error))
                    }
                    @if let Some(media) = &preview {
                        input type="hidden" name="media_id" value=(media.id);
                        @if let Some(file) = &media.file_name {
                            video.video-publish__preview controls preload="metadata" aria-label=(locale.text("videos-preview")) {
                                source src=(if native { format!("/videos/drafts/{}/preview/video", media.id) } else { format!("/media/{file}") }) type=(media.content_type);
                                @for (index, track) in caption_tracks.iter().enumerate() {
                                    @let src = if track.legacy {
                                        format!("/videos/drafts/{}/preview/captions.vtt", media.id)
                                    } else {
                                        format!("/videos/drafts/{}/captions/{}.vtt", media.id, track.language)
                                    };
                                    track kind="captions" src=(src) srclang=(track.language)
                                        label=(super::view::language_label(&track.language)) default[index == 0];
                                }
                            }
                        }
                        @if native {
                            (review_poster(media.id, &draft.poster_time, draft.poster_alt.as_deref(), locale))
                        }
                        @if !draft.alt.is_empty() { details { summary { (locale.text("videos-alt")) } p { (draft.alt) } } }
                        @if !draft.transcript.is_empty() { details { summary { (locale.text("videos-transcript")) } p { (draft.transcript) } } }
                    }
                    @if edit.is_none(){fieldset.settings-form__group[preview.is_some()].compose__type-fields[preview.is_none()] {
                        legend.visually-hidden[preview.is_none()] { (locale.text("videos-details")) }
                        (composer_title(locale, &draft.title))
                        div.settings-field {
                            div.video-field__heading { label.settings-field__label.compose__legend for="video-description" { (locale.text("videos-description")) } (super::video_workspace::help(locale,"videos-description",&html! {p {(locale.text("videos-tags-hint"))}})) }
                            textarea name="description" id="video-description" rows="5" maxlength="10000" { (draft.description) }
                        }
                        (composer_channel(locale, &channels, &draft.channel, native))
                        @if preview.is_none() && !channels.is_empty() {a.video-form__minor-action href="/videos/channels/new" {(locale.text("videos-new-channel"))}}
                        @if preview.is_some(){p{a href=(format!("/videos/{}/sharing",draft.media_id.unwrap())){(locale.text("video-sharing-title"))}}}
                        (composer_visibility(locale, &draft.visibility))
                        details.video-workspace__options.video-form__section data-video-options open[preview.is_some() || error.is_some()] {
                        summary {(locale.text("compose-video-settings"))}
                        div.video-form__section-body {
                        (super::video_metadata::fields(&draft.category, &draft.licence, locale))
                        label.settings-field {
                            span.settings-field__label { (locale.text("compose-content-warning")) }
                            input name="spoiler_text" value=(draft.spoiler_text) maxlength="500";
                        }
                        label.settings-field {
                            input type="hidden" name="sensitive" value="false";
                            span.settings-field__label {
                                input type="checkbox" name="sensitive" value="true" checked[draft.sensitive];
                                " " (locale.text("compose-sensitive"))
                            }
                        }
                        (super::video_workspace::language_field("videos-language", &draft.language, false, "metadata", locale))
                        @if preview.is_none() {(poster_picker(draft, locale))}
                        }
                        }
                    }}
                    // Native multipart metadata must precede file bytes so quota is reserved before streaming.
                    @if preview.is_none() {
                        fieldset.compose__type-fields {
                            legend.visually-hidden { (locale.text("videos-file")) }
                            div.compose__field {
                                label.compose__legend for="video-file" { (locale.text("videos-file")) span.video-form__required aria-hidden="true" { " *" } }
                                input.compose__file id="video-file" type="file" name="file" accept="video/*,audio/*" aria-label=(locale.text("videos-file")) aria-describedby="video-file-limit" required;
                                span.compose__hint id="video-file-limit" { (locale.text("studio-upload-limit")) " " (state.config.native_video.max_upload_mib) " MiB" }
                            }
                            details.video-form__section open[error.is_some()] {
                            summary { (locale.text("studio-accessibility")) }
                            div.video-form__section-body {
                            label.settings-field {
                                span.settings-field__label { (locale.text("videos-alt")) }
                                textarea name="alt" rows="3" maxlength="1500" { (draft.alt) }
                            }
                            label.settings-field {
                                span.settings-field__label { (locale.text("videos-captions")) }
                                input type="file" name="captions" accept=".vtt,text/vtt";
                            }
                            div.settings-field {
                                div.video-field__heading { label.settings-field__label for="video-transcript" { (locale.text("videos-transcript")) } (super::video_workspace::help(locale,"videos-transcript",&html! {p id="video-transcript-hint" {(locale.text("compose-transcript-description"))}})) }
                                textarea name="transcript" id="video-transcript" rows="5" maxlength="50000" aria-describedby="video-transcript-hint" { (draft.transcript) }
                            }

                            label.settings-field {
                                span.settings-field__label { (locale.text("compose-visual-audio")) }
                                select name="visual_audio" {
                                    option value="" selected[draft.visual_audio.is_empty()] { (locale.text("compose-visual-audio-none")) }
                                    option value="audio_description" selected[draft.visual_audio == "audio_description"] { (locale.text("compose-audio-described")) }
                                    option value="soundtrack" selected[draft.visual_audio == "soundtrack"] { (locale.text("compose-visuals-in-audio")) }
                                }
                            }
                        }
                            }
                        }
                    }
                    @if preview.is_some() && edit.is_some() {
                        p {(locale.text("video-edit-candidate-hint"))}
                        @if edit.as_ref().is_some_and(|e|e.operation=="trim"){p {(locale.text("video-edit-trim-hint"))}}
                        div.settings-field {label.settings-field__label for="video-edit-alt" {(locale.text("videos-alt"))}
                            textarea id="video-edit-alt" name="alt" rows="3" maxlength="1500" {(draft.alt)}
                        }
                        div.settings-field {label.settings-field__label for="video-edit-transcript" {(locale.text("videos-transcript"))}
                            textarea id="video-edit-transcript" name="transcript" rows="5" maxlength="50000" {(draft.transcript)}
                        }
                        div.settings-field {label.settings-field__label for="video-edit-visual-audio" {(locale.text("compose-visual-audio"))}
                            select id="video-edit-visual-audio" name="visual_audio" {
                                option value="" selected[draft.visual_audio.is_empty()] {(locale.text("compose-visual-audio-none"))}
                                option value="audio_description" selected[draft.visual_audio=="audio_description"] {(locale.text("compose-audio-described"))}
                                option value="soundtrack" selected[draft.visual_audio=="soundtrack"] {(locale.text("compose-visuals-in-audio"))}
                            }
                        }
                    } @else if preview.is_some() {
                        input type="hidden" name="alt" value=(draft.alt);
                        input type="hidden" name="transcript" value=(draft.transcript);
                        details.video-form__section.video-form__panel open[error.is_some() || !draft.scheduled_at.is_empty()] {
                            summary { (locale.text("videos-schedule-title")) }
                            div.video-form__section-body {
                            label.settings-field {
                                span.settings-field__label { (locale.text("videos-schedule-at")) }
                                input type="datetime-local" name="scheduled_at" value=(draft.scheduled_at)
                                    aria-describedby="videos-schedule-hint" data-video-schedule-at;
                            }
                            p.settings-field__hint id="videos-schedule-hint" {
                                (locale.text("videos-schedule-hint")) " " (user.clock.label()) "."
                            }
                            }
                        }
                    }
                    @if preview.is_none() {
                        div.video-upload__progress data-video-upload-progress
                            data-uploading=(locale.text("videos-uploading"))
                            data-saving=(locale.text("videos-upload-saving"))
                            data-failed=(locale.text("videos-upload-failed"))
                            data-mismatch=(locale.text("videos-draft-file-mismatch"))
                            data-resume-link=(locale.text("videos-draft-open-to-resume"))
                            hidden {
                            p role="status" aria-live="polite" data-video-upload-label { (locale.text("videos-uploading")) " 0%" }
                            progress max="100" value="0" aria-label=(locale.text("videos-upload-progress")) data-video-upload-meter;
                        }
                        p.settings__error role="alert" tabindex="-1" data-video-upload-error hidden {}
                    }
                    div.settings-form__actions[preview.is_some()].compose__toolbar[preview.is_none()] {
                        @if edit.is_some(){
                            button type="submit" {(locale.text("video-edit-save-alternatives"))}
                            @if let Some(target)=edit_target{a href=(format!("/videos/{target}/edit?candidate={}",draft.media_id.unwrap())) {(locale.text("video-edit-return"))}}
                        } @else if preview.is_some() {
                            button type="submit" name="op" value="publish" { (locale.text("videos-publish")) }
                            button type="submit" name="op" value="schedule" data-video-schedule-submit { (locale.text("videos-schedule-button")) }
                            a href="/videos/upload" { (locale.text("videos-start-over")) }
                        } @else {
                            div.compose__actions {
                                a href="/videos" { (locale.text("studio-cancel")) }
                                button type="submit" name="op" value="review" { (locale.text("videos-upload-review")) }
                            }
                        }
                    }
                }
                @if native {
                    @if let Some(media) = &preview {
                        details.video-form__section.video-form__panel open[error.is_some()] {
                            summary {(locale.text("videos-caption-manage"))}
                        section.video-captions id="caption-languages" {
                            h2.visually-hidden { (locale.text("videos-caption-manage")) }
                            p.settings-field__hint { (locale.text("videos-caption-manage-hint")) }
                            @if !caption_tracks.is_empty() {
                                ul {
                                    @for track in &caption_tracks {
                                        li {
                                            (super::view::language_label(&track.language)) " — "
                                            a href=(if track.legacy {
                                                format!("/videos/drafts/{}/preview/captions.vtt", media.id)
                                            } else {
                                                format!("/videos/drafts/{}/captions/{}.vtt", media.id, track.language)
                                            }) { (locale.text("videos-caption-open")) }
                                            form method="post" action=(format!("/web/videos/drafts/{}/captions/{}/remove", media.id, track.language)) {
                                                input type="hidden" name="csrf" value=(user.csrf);
                                                button.video-captions__remove type="submit"
                                                    aria-label=(format!("{} {}", locale.text("videos-caption-remove"), super::view::language_label(&track.language))) {
                                                    (locale.text("videos-caption-remove"))
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            form.settings-form data-caption-upload
                                data-caption-ready=(locale.text("videos-caption-ready"))
                                data-caption-invalid=(locale.text("videos-caption-invalid"))
                                data-caption-too-large=(locale.text("videos-caption-too-large"))
                                method="post" action=(format!("/web/videos/drafts/{}/captions", media.id)) enctype="multipart/form-data" {
                                input type="hidden" name="csrf" value=(user.csrf);
                                (super::video_workspace::language_field("videos-caption-language", "", true, "draft-captions", locale))
                                label.settings-field {
                                    span.settings-field__label { (locale.text("videos-captions")) }
                                    input type="file" name="caption" accept=".vtt,text/vtt" required;
                                }
                                p role="status" aria-live="polite" data-caption-status hidden {}
                                button type="submit" { (locale.text("videos-caption-save")) }
                            }
                        }
                        }
                        details.video-form__section.video-form__panel open[error.is_some()] {
                            summary {(locale.text("videos-chapters-title"))}
                            (super::video_chapters::editor(media.id, &chapter_tracks, &user.csrf, false, locale))
                        }
                        details.video-form__section.video-form__panel open[error.is_some()] {
                            summary {(locale.text("videos-replace-poster"))}
                            (replace_poster_form(media.id, &user.csrf, locale, false))
                        }
                    }
                }
    };
    let body = if preview.is_some() {
        html! {section.column.video-form {
            h1 { (locale.text("videos-review")) }
            @if let Some(message) = error { p.settings__error role="alert" { (message) } }
            (super::video_workspace::navigation("/videos", locale))
            (editor)
        }}
    } else {
        super::view::media_composer(locale, "video", &editor)
    };
    Ok(layout::shell(
        &locale.text("videos-title"),
        Some(user),
        &body,
    ))
}

pub async fn index(
    State(state): State<AppState>,
    user: WebUser,
    axum::extract::Query(selection): axum::extract::Query<super::actor_profiles::ChannelSelection>,
) -> Result<Response, ApiError> {
    selection.validate(&state, &user).await?;
    let draft = Draft {
        channel: selection
            .channel
            .map(|id| id.to_string())
            .unwrap_or_default(),
        ..Default::default()
    };
    Ok((
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::VARY, "Cookie"),
        ],
        page(&state, &user, &draft, None).await?,
    )
        .into_response())
}

/// Same-origin native controls work with cookies and without JavaScript. Every
/// response, including refusals and ranges, is private/non-cacheable. Resolve
/// only authentication here, not navigation badges/preferences for each seek.
pub async fn preview(
    State(state): State<AppState>,
    Path((id, kind)): Path<(i64, String)>,
    headers: HeaderMap,
) -> Response {
    let mut response = match preview_inner(&state, id, &kind, &headers).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Cookie"));
    response
}

pub async fn draft_caption(
    State(state): State<AppState>,
    Path((id, name)): Path<(i64, String)>,
    headers: HeaderMap,
) -> Response {
    let kind = format!("captions/{name}");
    let mut response = match preview_inner(&state, id, &kind, &headers).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
        .headers_mut()
        .insert(header::VARY, HeaderValue::from_static("Cookie"));
    response
}

async fn preview_inner(
    state: &AppState,
    id: i64,
    kind: &str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let caption_language = kind
        .strip_prefix("captions/")
        .and_then(|name| name.strip_suffix(".vtt"));
    if !matches!(kind, "video" | "poster" | "captions.vtt") && caption_language.is_none() {
        return Err(ApiError::NotFound);
    }
    let token = super::session::raw_session_token(headers).ok_or(ApiError::NotFound)?;
    let user = crate::auth::user_for_token(state, token)
        .await
        .map_err(|_| ApiError::NotFound)?;
    user.require_scope("read:media")
        .map_err(|_| ApiError::NotFound)?;
    let preview = plamenu_db::video_draft::preview(&state.pool, id, user.account.id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if kind == "captions.vtt" {
        return Ok((
            [(header::CONTENT_TYPE, "text/vtt; charset=utf-8")],
            preview.caption_vtt.ok_or(ApiError::NotFound)?,
        )
            .into_response());
    }
    if let Some(language) = caption_language {
        let body =
            plamenu_db::video_captions::draft_body(&state.pool, id, language, user.account.id)
                .await?
                .ok_or(ApiError::NotFound)?;
        return Ok(([(header::CONTENT_TYPE, "text/vtt; charset=utf-8")], body).into_response());
    }
    let file = if kind == "video" {
        &preview.file_name
    } else {
        &preview.small_file_name
    };
    crate::routes::media::stream_stored_file(
        state,
        file,
        crate::media_processing::content_type_for(file),
        "private, no-store",
        headers,
    )
    .await
}

pub async fn create_channel(State(state): State<AppState>, user: WebUser, body: Bytes) -> Response {
    let Ok(pairs) = form_pairs(&body) else {
        return ApiError::BadRequest(
            crate::web::i18n::Locale::current().plain("web-error-invalid-form"),
        )
        .into_response();
    };
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return csrf_rejection();
    }
    match crate::video::create_channel(
        &state,
        &user.current.account,
        field(&pairs, "username").unwrap_or_default(),
        field(&pairs, "display_name").unwrap_or_default(),
    )
    .await
    {
        Ok(channel) => redirect_to(&if field(&pairs, "return_to") == Some("/videos/channels") {
            format!("/videos/channels/{}", channel.id)
        } else if field(&pairs, "return_to") == Some("/videos/live/new") {
            "/videos/live/new".into()
        } else {
            "/videos/upload".into()
        }),
        Err(ApiError::Unprocessable(message))
            if field(&pairs, "return_to") == Some("/videos/live/new") =>
        {
            match super::live::creation_form(&state, &user, &pairs, Some(&message)).await {
                Ok(page) => (axum::http::StatusCode::UNPROCESSABLE_ENTITY, page).into_response(),
                Err(error) => error.into_response(),
            }
        }
        Err(ApiError::Unprocessable(message))
            if field(&pairs, "return_to") == Some("/videos/channels") =>
        {
            let mut response = channel_page(
                &user,
                field(&pairs, "username").unwrap_or_default(),
                field(&pairs, "display_name").unwrap_or_default(),
                Some(&message),
            );
            *response.status_mut() = axum::http::StatusCode::UNPROCESSABLE_ENTITY;
            response
        }
        Err(error) => refusal(&state, &user, &Draft::default(), error).await,
    }
}

async fn refusal(state: &AppState, user: &WebUser, draft: &Draft, error: ApiError) -> Response {
    let (status, message) = match error {
        ApiError::Unprocessable(message) => (axum::http::StatusCode::UNPROCESSABLE_ENTITY, message),
        ApiError::Forbidden(message) => (axum::http::StatusCode::FORBIDDEN, message),
        other => return other.into_response(),
    };
    match page(state, user, draft, Some(&message)).await {
        Ok(page) => (status, page).into_response(),
        Err(error) => error.into_response(),
    }
}

pub async fn submit(
    State(state): State<AppState>,
    user: WebUser,
    headers: HeaderMap,
    multipart: Multipart,
) -> Response {
    let mut draft = Draft::default();
    let mut reserved = None;
    let result = submit_inner(
        &state,
        &user,
        &headers,
        multipart,
        &mut draft,
        &mut reserved,
    )
    .await;
    if result.is_err()
        && let Some(id) = reserved
        && let Err(error) = video_draft::cancel(&state.pool, id, user.current.account.id).await
    {
        tracing::warn!(%error, media_id = id, "cannot cancel rejected video upload");
    }
    match result {
        Ok(response) => response,
        Err(error) => refusal(&state, &user, &draft, error).await,
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "bounded streaming multipart dispatch"
)]
async fn submit_inner(
    state: &AppState,
    user: &WebUser,
    headers: &HeaderMap,
    mut multipart: Multipart,
    draft: &mut Draft,
    reserved: &mut Option<i64>,
) -> Result<Response, ApiError> {
    user.current.require_scope("write:media")?;
    let mut csrf = String::new();
    let mut operation = String::new();
    let mut upload = None;
    let mut captions = None;
    let file_limit =
        usize::try_from(state.config.native_video.max_upload_bytes()).unwrap_or(usize::MAX);
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(_) => {
                return Err(ApiError::BadRequest(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-invalid-or-oversized-upload"),
                ));
            }
        };
        let name = field.name().unwrap_or_default().to_owned();
        if name == "file" {
            // The HTML form sends CSRF and publish metadata before the file.
            // Reserve both durable quota and free space before consuming bytes.
            if !user.csrf_ok(&csrf) {
                return Ok(csrf_rejection());
            }
            if reserved.is_some() || draft.media_id.is_some() {
                return Err(ApiError::BadRequest(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-choose-one-video-or-audio-file"),
                ));
            }
            let id = reserve_upload(state, user, headers, draft, None, None, None).await?;
            *reserved = Some(id);
            upload = spool_video(state, field, file_limit).await?;
            continue;
        }
        if reserved.is_some()
            && matches!(
                name.as_str(),
                "csrf"
                    | "channel"
                    | "title"
                    | "description"
                    | "language"
                    | "visibility"
                    | "poster_time"
                    | "media_id"
                    | "category"
                    | "licence"
                    | "spoiler_text"
                    | "sensitive"
            )
        {
            return Err(ApiError::BadRequest(
                crate::web::i18n::Locale::current()
                    .plain("web-error-video-details-must-precede-the-file"),
            ));
        }
        let limit = if name == "captions" {
            super::actions::MAX_CAPTION_BYTES
        } else if name == "transcript" {
            200_000
        } else {
            64 * 1024
        };
        let bytes = bounded_field(field, limit).await?;
        if name == "captions" && !bytes.is_empty() {
            captions = super::actions::parse_caption_vtt(&bytes)?;
            continue;
        }
        let Ok(value) = String::from_utf8(bytes) else {
            return Err(ApiError::BadRequest(
                crate::web::i18n::Locale::current().plain("web-error-invalid-text-encoding"),
            ));
        };
        match name.as_str() {
            "csrf" => csrf = value,
            "op" => operation = value,
            "channel" => draft.channel = value,
            "title" => draft.title = value,
            "description" => draft.description = value,
            "language" => draft.language = value,
            "visibility" => draft.visibility = value,
            "poster_time" => draft.poster_time = value,
            "scheduled_at" => draft.scheduled_at = value,
            "category" => draft.category = value,
            "licence" => draft.licence = value,
            "spoiler_text" => draft.spoiler_text = value,
            "sensitive" => draft.sensitive = crate::routes::params::truthy(Some(&value)),
            "alt" => draft.alt = value,
            "transcript" => draft.transcript = value,
            "visual_audio" => draft.visual_audio = value,
            "media_id" => draft.media_id = value.parse().ok(),
            _ => {}
        }
    }
    if !user.csrf_ok(&csrf) {
        return Ok(csrf_rejection());
    }
    if let Some(id) = *reserved {
        validate_alternatives(draft)?;
        let (file, length) = upload.ok_or_else(|| {
            ApiError::Unprocessable(
                crate::web::i18n::Locale::current()
                    .plain("web-error-choose-a-non-empty-video-or-audio-file"),
            )
        })?;
        finish_upload(
            state.clone(),
            id,
            user.current.account.id,
            file,
            length,
            draft.alt.clone(),
            draft.transcript.clone(),
            draft.visual_audio.clone(),
            captions,
        )
        .await?;
        return Ok(redirect_to(&format!("/videos/drafts/{id}")));
    }
    process(state, user, draft, &operation).await
}

#[allow(
    clippy::too_many_lines,
    reason = "one recoverable private draft reservation and rollback"
)]
pub(super) async fn reserve_upload(
    state: &AppState,
    user: &WebUser,
    headers: &HeaderMap,
    draft: &Draft,
    exact_bytes: Option<u64>,
    fingerprint: Option<&str>,
    captions: Option<&str>,
) -> Result<i64, ApiError> {
    validate_alternatives(draft)?;
    if !(3..=120).contains(&draft.title.trim().chars().count()) {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current()
                .plain("web-error-give-the-video-a-title-of-3-120-characters"),
        ));
    }
    if draft.description.chars().count() > 10_000
        || draft.language.chars().count() > 35
        || !matches!(draft.visibility.as_str(), "public" | "unlisted")
    {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current().plain("web-error-check-the-video-details"),
        ));
    }
    let poster_time_seconds = if draft.poster_time.is_empty() {
        0.0
    } else {
        draft.poster_time.parse::<f64>().map_err(|_| {
            ApiError::Unprocessable(
                crate::web::i18n::Locale::current()
                    .plain("web-error-choose-a-poster-time-from-0-to-86400-seconds"),
            )
        })?
    };
    if !poster_time_seconds.is_finite() || !(0.0..=86400.0).contains(&poster_time_seconds) {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current()
                .plain("web-error-choose-a-poster-time-from-0-to-86400-seconds"),
        ));
    }
    let max = state.config.native_video.max_upload_bytes();
    if exact_bytes.is_some_and(|bytes| bytes == 0 || bytes > max) {
        return Err(ApiError::PayloadTooLarge);
    }
    if fingerprint.is_some_and(|value| {
        value.len() != 64
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    }) {
        return Err(ApiError::BadRequest(
            crate::web::i18n::Locale::current().plain("web-error-invalid-video-fingerprint"),
        ));
    }
    // Content-Length includes multipart framing. A smaller advertised body
    // bounds the source; missing/chunked length reserves the full upload cap.
    let requested = exact_bytes.unwrap_or_else(|| {
        headers
            .get(header::CONTENT_LENGTH)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .map_or(max, |value| value.min(max))
    });
    let reserved_bytes = i64::try_from(requested.max(1)).unwrap_or(i64::MAX);
    let config = state.config.native_video;
    let id = id::next();
    let source_file = format!("{id}.orig");
    let available = crate::storage::available_bytes(&state.config.media_dir)
        .map_err(|error| ApiError::Internal(Box::new(error)))?;
    let limits = video_draft::AdmissionLimits {
        unfinished_per_account: i64::from(config.unfinished_drafts),
        retained_source_bytes_per_account: config.storage_limits().per_account,
        pending_source_bytes_global: i64::try_from(
            config.pending_gib * crate::config::NativeVideoConfig::GIB,
        )
        .unwrap_or(i64::MAX),
        storage: config.storage_limits(),
        disk_available_bytes: available,
        min_free_bytes: config.min_free_gib * crate::config::NativeVideoConfig::GIB,
        processing_reserved_bytes: state.video_resources.usage().1,
    };
    let channel_id = if draft.channel == "default" {
        crate::video::default_channel(state, &user.current.account)
            .await?
            .id
    } else {
        draft.channel.parse().map_err(|_| {
            ApiError::Unprocessable(
                crate::web::i18n::Locale::current().plain("web-error-choose-a-video-channel"),
            )
        })?
    };
    let new = video_draft::NewDraft {
        media_id: id,
        account_id: user.current.account.id,
        channel_id,
        title: draft.title.trim(),
        description: draft.description.trim(),
        language: (!draft.language.is_empty()).then_some(draft.language.as_str()),
        visibility: &draft.visibility,
        source_file: &source_file,
        source_fingerprint: fingerprint,
        poster_time_seconds,
        media_description: (!draft.alt.is_empty()).then_some(draft.alt.as_str()),
        media_transcript: (!draft.transcript.is_empty()).then_some(draft.transcript.as_str()),
        caption_vtt: captions,
        reserved_bytes,
    };
    match video_draft::reserve(&state.pool, &new, &limits).await? {
        video_draft::Admission::Accepted => {
            sqlx::query("UPDATE media_attachments SET audio_described=$2, visuals_conveyed_in_audio=$3 WHERE id=$1 AND status_id IS NULL")
                .bind(id).bind(draft.visual_audio == "audio_description").bind(draft.visual_audio == "soundtrack")
                .execute(&state.pool).await.map_err(plamenu_db::DbError::from)?;
            if let Err(error) = save_options(state, user.current.account.id, id, draft).await {
                video_draft::cancel(&state.pool, id, user.current.account.id).await?;
                return Err(error);
            }
            Ok(id)
        }
        video_draft::Admission::Forbidden => Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current().plain("web-error-this-is-not-your-video-channel"),
        )),
        video_draft::Admission::AccountFull => Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current().plain_with(
                "web-error-you-can-have-up-to-unfinished-video-drafts-publish",
                &[("value", (config.unfinished_drafts).to_string())]
                    .into_iter()
                    .collect(),
            ),
        )),
        video_draft::Admission::StorageFull => Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current()
                .plain("web-error-video-storage-is-full-or-temporarily-reserved-try-a"),
        )),
    }
}

/// The finalizer owns the temporary file and row fence even if the browser
/// disconnects during the short rename/commit window.
#[allow(clippy::too_many_arguments)]
async fn finish_upload(
    state: AppState,
    id: i64,
    owner: i64,
    upload: tempfile::NamedTempFile,
    bytes: i64,
    alt: String,
    transcript: String,
    visual_audio: String,
    captions: Option<String>,
) -> Result<(), ApiError> {
    tokio::spawn(async move {
        let mut tx = state
            .pool
            .begin()
            .await
            .map_err(plamenu_db::DbError::from)?;
        if !video_draft::lock_receiving(&mut tx, id, owner).await? {
            return Err(ApiError::Conflict(
                crate::web::i18n::Locale::current().plain("web-error-video-upload-was-cancelled-or-expired"),
            ));
        }
        state
            .media
            .put_file(&format!("{id}.orig"), upload.path())
            .await
            .map_err(|error| ApiError::Internal(Box::new(error)))?;
        sqlx::query!(
            "UPDATE media_attachments SET description = $3, transcript = $4,
            caption_vtt = $5 WHERE id = $1 AND account_id = $2 AND status_id IS NULL",
            id,
            owner,
            (!alt.is_empty()).then_some(alt.as_str()),
            (!transcript.is_empty()).then_some(transcript.as_str()),
            captions
        )
        .execute(&mut *tx)
        .await
        .map_err(plamenu_db::DbError::from)?;
        sqlx::query("UPDATE media_attachments SET audio_described=$2, visuals_conveyed_in_audio=$3 WHERE id=$1")
            .bind(id).bind(visual_audio == "audio_description").bind(visual_audio == "soundtrack")
            .execute(&mut *tx).await.map_err(plamenu_db::DbError::from)?;
        if !video_draft::finish_receiving(&mut tx, id, owner, bytes).await? {
            return Err(ApiError::Conflict(
                crate::web::i18n::Locale::current().plain("web-error-video-upload-was-cancelled-or-expired"),
            ));
        }
        tx.commit().await.map_err(plamenu_db::DbError::from)?;
        Ok(())
    })
    .await
    .map_err(|error| ApiError::Internal(Box::new(error)))?
}

pub(super) fn validate_alternatives(draft: &Draft) -> Result<(), ApiError> {
    if draft.alt.chars().count() > 1_500
        || draft.transcript.chars().count() > 50_000
        || draft.transcript.contains('\0')
        || draft.alt.contains('\0')
        || !matches!(
            draft.visual_audio.as_str(),
            "" | "audio_description" | "soundtrack"
        )
    {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current().plain("web-error-invalid-video-alternatives"),
        ));
    }
    Ok(())
}

async fn process(
    state: &AppState,
    user: &WebUser,
    draft: &Draft,
    operation: &str,
) -> Result<Response, ApiError> {
    let channel_id: i64 = draft.channel.parse().map_err(|_| {
        ApiError::Unprocessable(
            crate::web::i18n::Locale::current().plain("web-error-choose-a-channel"),
        )
    })?;
    if plamenu_db::video_channel_access::role(&state.pool, channel_id, user.current.account.id)
        .await?
        .is_none()
    {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current().plain("web-error-this-is-not-your-channel"),
        ));
    }
    let id = draft.media_id.ok_or_else(|| {
        ApiError::Unprocessable(
            crate::web::i18n::Locale::current().plain("web-error-choose-a-video-or-audio-file"),
        )
    })?;
    if operation != "publish" && operation != "schedule" {
        return Ok(page(state, user, draft, None).await?.into_response());
    }
    user.current.require_scope("write:statuses")?;
    let metadata = save_options(state, user.current.account.id, id, draft).await?;
    if operation == "schedule" {
        let instant =
            super::scheduled::resolve_schedule_input(state, user, &draft.scheduled_at).await?;
        crate::routes::scheduled_statuses::create_scheduled_video(
            state,
            &user.current.account,
            instant,
            channel_id,
            id,
            &draft.title,
            &draft.description,
            &draft.visibility,
            (!draft.language.is_empty()).then_some(draft.language.as_str()),
            None,
        )
        .await?;
        return Ok(redirect_to("/settings/scheduled?saved=1"));
    }
    let (stored, _) = crate::actions::post_video(
        state,
        PostParams {
            username: &user.current.account.username,
            media_ids: &[id],
            spoiler_text: &metadata.spoiler_text,
            sensitive: metadata.sensitive,
            title: Some(&draft.title),
            text: &draft.description,
            language: (!draft.language.is_empty()).then_some(draft.language.as_str()),
            visibility: &draft.visibility,
            ..Default::default()
        },
        channel_id,
    )
    .await?;
    Ok(redirect_to(&format!("/web/statuses/{}", stored.id)))
}

async fn save_options(
    state: &AppState,
    owner: i64,
    id: i64,
    draft: &Draft,
) -> Result<plamenu_db::video_metadata::Metadata, ApiError> {
    crate::video_metadata::draft(
        state,
        owner,
        id,
        &crate::video_metadata::Input {
            category: Some(serde_json::Value::from(draft.category.as_str())),
            licence: Some(serde_json::Value::from(draft.licence.as_str())),
            spoiler_text: Some(draft.spoiler_text.clone()),
            sensitive: Some(serde_json::Value::from(draft.sensitive)),
        },
    )
    .await
}

/// Small metadata fields are bounded while reading, not after allocation.
pub(super) async fn bounded_field(
    mut field: axum::extract::multipart::Field<'_>,
    limit: usize,
) -> Result<Vec<u8>, ApiError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|_| ApiError::PayloadTooLarge)? {
        if chunk.len() > limit.saturating_sub(bytes.len()) {
            return Err(ApiError::PayloadTooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Only a multipart chunk is resident in memory. The private tempfile is
/// removed on validation failure, cancellation or successful processing.
async fn spool_video(
    state: &AppState,
    mut field: axum::extract::multipart::Field<'_>,
    limit: usize,
) -> Result<Option<(tempfile::NamedTempFile, i64)>, ApiError> {
    let root = state.config.media_dir.join("tmp");
    tokio::fs::create_dir_all(&root)
        .await
        .map_err(|e| ApiError::Internal(Box::new(e)))?;
    let spool = tempfile::Builder::new()
        .prefix("video-upload-")
        .tempfile_in(root)
        .map_err(|e| ApiError::Internal(Box::new(e)))?;
    let mut file = tokio::fs::File::from_std(
        spool
            .reopen()
            .map_err(|e| ApiError::Internal(Box::new(e)))?,
    );
    let mut length = 0usize;
    while let Some(chunk) = field.chunk().await.map_err(|_| ApiError::PayloadTooLarge)? {
        if chunk.len() > limit.saturating_sub(length) {
            return Err(ApiError::PayloadTooLarge);
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| ApiError::Internal(Box::new(e)))?;
        length += chunk.len();
    }
    file.flush()
        .await
        .map_err(|e| ApiError::Internal(Box::new(e)))?;
    Ok((length > 0).then_some((spool, i64::try_from(length).unwrap_or(i64::MAX))))
}
