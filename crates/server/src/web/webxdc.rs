//! Human-facing Webxdc session flows. Merely seeing an invitation never
//! downloads or starts code: resolving, joining and opening are explicit.

use axum::Json;
use axum::extract::{DefaultBodyLimit, Form, FromRequest, Multipart, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use maud::{Html, html};
use plamenu_db::account;
use plamenu_db::role::permission;
use plamenu_db::webxdc::{self, Guest, Membership, Session};
use serde::Deserialize;
use serde_json::{Value, json};

use super::i18n::Locale;
use super::layout;
use super::pages::anon_nav;
use super::session::{MaybeWebUser, WebUser};
use crate::error::ApiError;
use crate::{AppState, webxdc as protocol};

pub(crate) fn storage_size(bytes: i64) -> String {
    if bytes < 1024 {
        return Locale::current().plain_with(
            "size-bytes",
            &[("size", bytes.to_string())].into_iter().collect(),
        );
    }
    let (unit, name) = if bytes < 1024 * 1024 {
        (1024, "storage-unit-kib")
    } else {
        (1024 * 1024, "storage-unit-mib")
    };
    Locale::current().plain_with(
        "storage-size-decimal",
        &[
            ("whole", (bytes / unit).to_string()),
            ("fraction", format!("{:02}", (bytes % unit) * 100 / unit)),
            ("unit", Locale::current().text(name)),
        ]
        .into_iter()
        .collect(),
    )
}

const GUEST_COOKIE_MAX_AGE: i64 = 30 * 24 * 60 * 60;

#[derive(Debug)]
struct GuestContext {
    guest: Guest,
    csrf: String,
}

fn local_session(state: &AppState, session: &Session) -> bool {
    session.coordinator_uri == format!("https://{}/webxdc/{}", state.config.domain, session.id)
}

fn guest_cookie_name(session_id: i64) -> String {
    format!("__Host-plamenu_webxdc_guest_{session_id}")
}

fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|pair| pair.trim_start().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

fn guest_csrf(raw_token: &str) -> String {
    crate::auth::hash_secret(&format!("plamenu-webxdc-guest-csrf:{raw_token}"))
}

fn set_guest_cookie(session_id: i64, token: &str) -> String {
    format!(
        "{}={token}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={GUEST_COOKIE_MAX_AGE}",
        guest_cookie_name(session_id)
    )
}

fn clear_guest_cookie(session_id: i64) -> String {
    format!(
        "{}=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0",
        guest_cookie_name(session_id)
    )
}

async fn guest_context(
    state: &AppState,
    session_id: i64,
    headers: &HeaderMap,
) -> Result<Option<GuestContext>, ApiError> {
    let name = guest_cookie_name(session_id);
    let Some(raw_token) = cookie_value(headers, &name) else {
        return Ok(None);
    };
    let Some(guest) = webxdc::guest_by_token(
        &state.pool,
        session_id,
        &crate::auth::hash_secret(raw_token),
    )
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(GuestContext {
        guest,
        csrf: guest_csrf(raw_token),
    }))
}

fn local_url(state: &AppState, session: &Session) -> String {
    if session.coordinator_uri == format!("https://{}/webxdc/{}", state.config.domain, session.id) {
        format!("/webxdc/{}", session.id)
    } else {
        format!("/webxdc/session/{}", session.id)
    }
}

fn require_csrf(user: &WebUser, submitted: &str) -> Result<(), ApiError> {
    if user.csrf_ok(submitted) {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current().plain("web-error-invalid-csrf-token"),
        ))
    }
}

fn session_card(
    state: &AppState,
    user: &WebUser,
    session: &Session,
    membership: &Membership,
    meta: &webxdc::SessionListMeta,
) -> Html {
    let href = local_url(state, session);
    html! {
        article.webxdc-session-card {
            div.webxdc-session-card__icon {
                @if meta.has_icon {
                    img src={ "/webxdc/session/" (session.id) "/icon" }
                        alt="" width="56" height="56" loading="lazy";
                } @else {
                    span aria-hidden="true" { (super::view::icon("apps")) }
                }
            }
            div.webxdc-session-card__body {
                div.webxdc-session-card__head {
                    h2 { a href=(&href) { (&session.name) } }
                    span.webxdc-badge {
                        @if session.ended() { (user.locale.text("ui-webxdc-ended")) }
                        @else if membership.accepted { (user.locale.text("ui-webxdc-joined")) }
                        @else { (user.locale.text("ui-webxdc-waiting")) }
                    }
                }
                @if !session.summary.is_empty() {
                    p.webxdc-session-card__summary title=(&session.summary) { (&session.summary) }
                }
                div.webxdc-session-card__meta aria-label=(user.locale.text("ui-webxdc-session-information")) {
                    span {
                        (super::view::icon("calendar"))
                        (user.locale.text("ui-webxdc-created")) " " (user.clock.element_date(session.published_at))
                    }
                    span {
                        (super::view::icon("activity"))
                        (user.locale.text("ui-webxdc-activity")) " " (user.clock.element(meta.last_activity_at))
                    }
                    span {
                        (super::view::icon("group"))
                        (user.locale.plain_with("webxdc-participant-count", &[("count",meta.participants)].into_iter().collect()))
                    }
                }
            }
            div.webxdc-session-card__actions {
                @if membership.accepted && !session.ended() {
                    a.pill-button.webxdc-open href={ "/webxdc/session/" (session.id) "/play" } { (user.locale.text("ui-webxdc-open-app")) }
                }
                a.webxdc-session-details href=(href) {
                    (super::view::icon("settings")) " " (user.locale.text("ui-webxdc-session-details"))
                }
            }
        }
    }
}

#[derive(Deserialize, Default)]
pub struct IndexQuery {
    #[serde(default)]
    ended: bool,
}

pub async fn index(
    State(state): State<AppState>,
    user: WebUser,
    Query(query): Query<IndexQuery>,
) -> Result<Response, ApiError> {
    let sessions =
        webxdc::list_for_participant(&state.pool, user.current.account.id, query.ended).await?;
    let storage = webxdc::storage_usage(&state.pool, Some(user.current.account.id)).await?;
    let limits = webxdc::limits(&state.pool).await?;
    let body = html! {
        section.column.webxdc-page {
            header.webxdc-page__head {
                div {
                    h1 { (super::view::icon("apps")) @if query.ended { " " (user.locale.text("ui-webxdc-ended-app-sessions")) } @else { " " (user.locale.text("ui-webxdc-apps")) } }
                    p { @if query.ended { (user.locale.text("ui-webxdc-sessions-that-have-finished-app-data-is-kept-for-30")) } @else { (user.locale.text("ui-webxdc-apps-you-use-together")) } }
                }
            }
            nav.webxdc-actions aria-label=(user.locale.text("ui-webxdc-app-session-actions")) {
                @if user.can(permission::CREATE_WEBXDC) { a.pill-button href="/webxdc/new" { (user.locale.text("ui-webxdc-new-session")) } }
                a.pill-button href="/webxdc/library" { (user.locale.text("ui-webxdc-app-library")) }
                a.pill-button href="/webxdc/open" { (user.locale.text("ui-webxdc-open-invitation")) }
                @if query.ended {
                    a.pill-button href="/webxdc" { (user.locale.text("ui-webxdc-active-sessions")) }
                } @else {
                    a.pill-button href="/webxdc?ended=true" { (user.locale.text("ui-webxdc-ended-sessions")) }
                }
            }
            @if user.can(permission::CREATE_WEBXDC) || storage.sessions > 0 {
                details {
                    summary { (user.locale.text("ui-webxdc-your-app-storage")) " " (storage_size(storage.total_bytes())) " " (user.locale.text("ui-webxdc-of")) " " (limits.account_mb) " " (user.locale.text("web-unit-mib")) }
                    p { (user.locale.text("ui-webxdc-identical-apps-count-once-across-sessions-and-your-personal-library")) }
                }
            }
            @if sessions.is_empty() {
                div.webxdc-empty {
                    h2 { @if query.ended { (user.locale.text("ui-webxdc-no-ended-sessions")) } @else { (user.locale.text("ui-webxdc-no-app-sessions-yet")) } }
                    p { @if query.ended { (user.locale.text("ui-webxdc-closed-sessions-appear-here-during-their-30-day-deletion-grace")) } @else if user.can(permission::CREATE_WEBXDC) { (user.locale.text("ui-webxdc-create-one-from-a-xdc-package-or-open-a-session")) } @else { (user.locale.text("ui-webxdc-open-a-session-link-someone-shared-with-you")) } }
                }
            } @else {
                div.webxdc-grid {
                    @for (session, membership, meta) in &sessions {
                        (session_card(&state, &user, session, membership, meta))
                    }
                }
            }
        }
    };
    Ok(layout::shell(
        &user.locale.text("staff-webxdc-sessions"),
        Some(&user),
        &body,
    )
    .into_response())
}

fn require_create(user: &WebUser) -> Result<(), ApiError> {
    if user.can(permission::CREATE_WEBXDC) {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-your-role-cannot-create-webxdc-sessions"),
        ))
    }
}

#[derive(Deserialize, Default)]
pub struct NewQuery {
    version: Option<i64>,
}

fn session_app_choices(
    available: Vec<webxdc::LibraryApp>,
    preferred_version: Option<i64>,
) -> Vec<webxdc::LibraryApp> {
    let mut apps = Vec::with_capacity(available.len());
    let mut digests = std::collections::HashMap::<String, usize>::new();
    for app in available {
        if let Some(index) = digests.get(&app.digest_multibase).copied() {
            if preferred_version == Some(app.version_id) {
                apps[index] = app;
            }
        } else {
            digests.insert(app.digest_multibase.clone(), apps.len());
            apps.push(app);
        }
    }
    apps
}

pub async fn new_page(
    State(state): State<AppState>,
    user: WebUser,
    Query(query): Query<NewQuery>,
) -> Result<Response, ApiError> {
    require_create(&user)?;
    let limits = webxdc::limits(&state.pool).await?;
    let available = webxdc::library_for_account(&state.pool, user.current.account.id).await?;
    // Promotion can make the same immutable package visible through both a
    // personal and instance entry. It is one app for session creation; retain
    // the explicitly linked version when there is one, otherwise the first
    // library entry, so the picker never presents identical choices.
    let apps = session_app_choices(available, query.version);
    let mut form = CreateForm::default();
    if let Some(app) = query
        .version
        .and_then(|version| apps.iter().find(|app| app.version_id == version))
    {
        form.version_id = Some(app.version_id);
        app.name.clone_into(&mut form.name);
        app.summary.clone_into(&mut form.summary);
    }
    Ok(create_page(&user, &form, limits, &apps, None))
}

fn create_app_picker(
    l: Locale,
    form: &CreateForm,
    limits: webxdc::Limits,
    apps: &[webxdc::LibraryApp],
) -> Html {
    let selected_app = form
        .version_id
        .and_then(|version| apps.iter().find(|app| app.version_id == version));
    let library_choice_label = selected_app.map_or_else(
        || l.text("webxdc-create-choose-library"),
        |app| app.name.clone(),
    );
    let mut count_args = fluent_bundle::FluentArgs::new();
    count_args.set("count", i64::try_from(apps.len()).unwrap_or(i64::MAX));
    let library_default_meta = l.text_with("webxdc-create-app-count", &count_args);
    let library_choice_meta = if selected_app.is_some() {
        l.text("webxdc-create-selected-library")
    } else {
        library_default_meta.clone()
    };
    let mut limit_args = fluent_bundle::FluentArgs::new();
    limit_args.set(
        "limit",
        i64::try_from(limits.bundle_bytes() / (1024 * 1024)).unwrap_or(i64::MAX),
    );
    html! {
        fieldset.settings-form__group.webxdc-create__apps {
            legend { (l.text("webxdc-create-choose-app")) }
            p.webxdc-muted { (l.text("webxdc-create-choose-hint")) }
            @if !apps.is_empty() {
                details.webxdc-app-browser data-webxdc-app-browser {
                    summary.webxdc-app-browser__summary {
                        span.webxdc-app-choice__icon aria-hidden="true" { (super::view::icon("apps")) }
                        span.webxdc-app-choice__body {
                            strong data-webxdc-app-browser-label data-default=(l.text("webxdc-create-choose-library")) { (library_choice_label) }
                            span.webxdc-app-choice__summary data-webxdc-app-browser-meta data-default=(library_default_meta) data-selected=(l.text("webxdc-create-selected-library")) { (library_choice_meta) }
                        }
                        span.webxdc-app-choice__check aria-hidden="true" { (super::view::icon("check")) }
                    }
                    div.webxdc-app-browser__body {
                        label.settings-field.webxdc-create__search hidden data-webxdc-create-search-wrap {
                            span.settings-field__label { (l.text("webxdc-create-find-app")) }
                            input type="search" placeholder=(l.text("webxdc-create-search-placeholder")) autocomplete="off" data-webxdc-create-search;
                        }
                        div.webxdc-app-picker data-webxdc-app-picker {
                            @for app in apps {
                                label.webxdc-app-choice data-webxdc-app-choice data-app-name=(&app.name) data-app-summary=(&app.summary) data-app-search={ (&app.name) " " (&app.summary) " " (&app.version) } {
                                    input required type="radio" name="version_id" value=(app.version_id) checked[form.version_id == Some(app.version_id)];
                                    span.webxdc-app-choice__icon aria-hidden="true" {
                                        @if app.icon_path.is_some() {
                                            img src={ "/webxdc/library/version/" (app.version_id) "/icon" } alt="" loading="lazy" width="52" height="52";
                                        } @else {
                                            (super::view::icon("apps"))
                                        }
                                    }
                                    span.webxdc-app-choice__body {
                                        strong { (&app.name) }
                                        @if !app.summary.is_empty() {
                                            span.webxdc-app-choice__summary { (&app.summary) }
                                        }
                                        span.webxdc-app-choice__meta {
                                            @if !app.version.is_empty() { (&app.version) " · " }
                                            @if app.owner_account_id.is_some() { (l.text("webxdc-create-your-library")) } @else { (l.text("webxdc-create-instance-library")) }
                                        }
                                    }
                                    span.webxdc-app-choice__check aria-hidden="true" { (super::view::icon("check")) }
                                }
                            }
                        }
                        p.webxdc-create__no-results hidden data-webxdc-create-no-results { (l.text("webxdc-create-no-results")) }
                    }
                }
            }
            label.webxdc-app-choice.webxdc-app-choice--upload data-webxdc-upload-choice data-app-name="" data-app-summary="" {
                input required type="radio" name="version_id" value="" checked[form.version_id.is_none()];
                span.webxdc-app-choice__icon aria-hidden="true" { (super::view::icon("upload")) }
                span.webxdc-app-choice__body {
                    strong { (l.text("webxdc-create-upload-app")) }
                    span.webxdc-app-choice__summary { (l.text("webxdc-create-upload-hint")) }
                    span.webxdc-app-choice__meta { (l.text("webxdc-create-one-off")) }
                }
                span.webxdc-app-choice__check aria-hidden="true" { (super::view::icon("check")) }
            }
            div.webxdc-package-upload data-webxdc-package-upload {
                label.settings-field {
                    span.settings-field__label { (l.text("webxdc-create-file")) }
                    input type="file" name="bundle" data-max-bytes=(limits.bundle_bytes()) accept=".xdc,application/webxdc+zip,application/x-webxdc,application/zip";
                    span.settings-field__hint { (l.text_with("webxdc-create-file-hint", &limit_args)) }
                }
                @if !form.bundle_name.is_empty() {
                    p.settings-field__hint { (l.markup("webxdc-create-reselect", &[("file", html! {strong {(&form.bundle_name)}})])) }
                }
            }
            a.webxdc-create__library-link href="/webxdc/library" { (l.text("webxdc-create-browse-library")) }
        }
    }
}

fn create_page(
    user: &WebUser,
    form: &CreateForm,
    limits: webxdc::Limits,
    apps: &[webxdc::LibraryApp],
    error: Option<&str>,
) -> Response {
    let l = user.locale;
    let advanced_changed = form.membership_policy != "open"
        || form.send_update_interval != protocol::DEFAULT_SEND_UPDATE_INTERVAL
        || form.send_update_max_size != protocol::DEFAULT_SEND_UPDATE_MAX_SIZE;
    let name_from_app = if form.name_from_app { "1" } else { "0" };
    let summary_from_app = if form.summary_from_app { "1" } else { "0" };
    let app_picker = create_app_picker(l, form, limits, apps);
    let body = html! {
        section.column.settings.webxdc-create {
            a.webxdc-back href="/webxdc" { (l.text("webxdc-create-back")) }
            header.settings__head {
                h1 { (l.text("webxdc-create-heading")) }
                p { (l.text("webxdc-create-intro")) }
            }
            div.settings__body {
                @if let Some(error) = error {
                    p.settings__error role="alert" tabindex="-1" autofocus { (error) }
                }
                form.settings-form method="post" action="/web/webxdc" enctype="multipart/form-data" data-webxdc-create {
                    input type="hidden" name="csrf" value=(&user.csrf);
                    input type="hidden" name="enhanced" value="0" data-webxdc-create-enhanced;
                    input type="hidden" name="name_from_app" value=(name_from_app) data-webxdc-name-from-app;
                    input type="hidden" name="summary_from_app" value=(summary_from_app) data-webxdc-summary-from-app;
                    (app_picker)
                    fieldset.settings-form__group {
                        legend { (l.text("webxdc-create-details")) }
                        label.settings-field {
                            span.settings-field__label { (l.text("webxdc-create-name")) }
                            input name="name" maxlength="120" placeholder=(l.text("webxdc-create-name-placeholder")) value=(&form.name);
                            span.settings-field__hint { (l.text("webxdc-create-name-hint")) }
                        }
                        label.settings-field {
                            span.settings-field__label { (l.text("webxdc-create-description")) }
                            textarea name="summary" maxlength="2000" rows="3" placeholder=(l.text("webxdc-create-description-placeholder")) { (&form.summary) }
                            span.settings-field__hint { (l.text("webxdc-create-description-hint")) }
                        }
                    }
                    details.webxdc-advanced open[advanced_changed] {
                        summary { (l.text("webxdc-create-advanced")) }
                        div.settings-form__group {
                            label.settings-field {
                                span.settings-field__label { (l.text("webxdc-create-who-joins")) }
                                select name="membership_policy" {
                                    option value="open" selected[form.membership_policy == "open"] { (l.text("webxdc-create-join-open")) }
                                    option value="approval" selected[form.membership_policy == "approval"] { (l.text("webxdc-create-join-approval")) }
                                }
                                span.settings-field__hint { (l.text("webxdc-create-join-hint")) }
                            }
                            label.settings-field {
                                span.settings-field__label { (l.text("webxdc-create-interval")) }
                                input type="number" name="send_update_interval" value=(form.send_update_interval) min=(protocol::MIN_SEND_UPDATE_INTERVAL) max=(protocol::MAX_SEND_UPDATE_INTERVAL);
                                span.settings-field__hint { (l.text("webxdc-create-interval-hint")) }
                            }
                            label.settings-field {
                                span.settings-field__label { (l.text("webxdc-create-size")) }
                                input type="number" name="send_update_max_size" value=(form.send_update_max_size) min=(protocol::MIN_SEND_UPDATE_MAX_SIZE) max=(protocol::MAX_SEND_UPDATE_MAX_SIZE);
                                span.settings-field__hint { (l.text("webxdc-create-size-hint")) }
                            }
                        }
                    }
                    div.settings-form__actions {
                        a.settings-button--plain href="/webxdc" { (l.text("webxdc-create-cancel")) }
                        button type="submit" { (l.text("webxdc-create-submit")) }
                    }
                }
            }
        }
    };
    layout::shell(&l.text("webxdc-create-page-title"), Some(user), &body).into_response()
}

struct CreateForm {
    csrf: String,
    name: String,
    summary: String,
    membership_policy: String,
    send_update_interval: i32,
    send_update_max_size: i32,
    bundle_name: String,
    bundle: axum::body::Bytes,
    version_id: Option<i64>,
    name_from_app: bool,
    summary_from_app: bool,
    enhanced: bool,
}

impl Default for CreateForm {
    fn default() -> Self {
        Self {
            csrf: String::new(),
            name: String::new(),
            summary: String::new(),
            membership_policy: "open".into(),
            send_update_interval: protocol::DEFAULT_SEND_UPDATE_INTERVAL,
            send_update_max_size: protocol::DEFAULT_SEND_UPDATE_MAX_SIZE,
            bundle_name: String::new(),
            bundle: axum::body::Bytes::new(),
            version_id: None,
            name_from_app: false,
            summary_from_app: false,
            enhanced: false,
        }
    }
}

pub async fn create(
    State(state): State<AppState>,
    user: WebUser,
    mut request: Request,
) -> Result<Response, ApiError> {
    require_create(&user)?;
    let limits = webxdc::limits(&state.pool).await?;
    let apps = webxdc::library_for_account(&state.pool, user.current.account.id).await?;
    DefaultBodyLimit::max(limits.bundle_bytes() + 1024 * 1024).apply(&mut request);
    let mut form = CreateForm::default();
    let result = match Multipart::from_request(request, &state).await {
        Ok(mut multipart) => {
            create_uploaded(&state, &user, &mut multipart, &mut form, limits).await
        }
        Err(_) => Err(ApiError::BadRequest(
            crate::web::i18n::Locale::current().plain("web-error-choose-a-xdc-package-to-upload"),
        )),
    };
    Ok(match result {
        Ok(response) => response,
        Err(error) => {
            let message = error.to_string();
            let response = error.into_response();
            if response.status().is_client_error() {
                let apps = session_app_choices(apps, form.version_id);
                (
                    response.status(),
                    create_page(&user, &form, limits, &apps, Some(&message)),
                )
                    .into_response()
            } else {
                response
            }
        }
    })
}

fn upload_too_large(limits: webxdc::Limits) -> ApiError {
    ApiError::PayloadTooLargeWithMessage(
        crate::web::i18n::Locale::current().plain_with(
            "web-error-the-webxdc-package-must-be-at-most-mib",
            &[("value", (limits.bundle_bytes() / (1024 * 1024)).to_string())]
                .into_iter()
                .collect(),
        ),
    )
}

fn multipart_error(
    error: &axum::extract::multipart::MultipartError,
    limits: webxdc::Limits,
) -> ApiError {
    if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        upload_too_large(limits)
    } else {
        ApiError::BadRequest(
            crate::web::i18n::Locale::current()
                .plain("web-error-the-package-upload-was-incomplete-or-malformed-please-try"),
        )
    }
}

async fn parse_create_fields(
    multipart: &mut Multipart,
    form: &mut CreateForm,
    limits: webxdc::Limits,
) -> Result<(), ApiError> {
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| multipart_error(&error, limits))?
    {
        let name = field.name().unwrap_or_default().to_owned();
        if name == "bundle" {
            if !form.bundle.is_empty() {
                return Err(ApiError::BadRequest(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-upload-one-webxdc-package-at-a-time"),
                ));
            }
            field
                .file_name()
                .unwrap_or("package.xdc")
                .clone_into(&mut form.bundle_name);
            form.bundle = field
                .bytes()
                .await
                .map_err(|error| multipart_error(&error, limits))?;
            continue;
        }
        let value = field
            .text()
            .await
            .map_err(|error| multipart_error(&error, limits))?;
        match name.as_str() {
            "csrf" => form.csrf = value,
            "name" => form.name = value,
            "summary" => form.summary = value,
            "name_from_app" => form.name_from_app = value == "1",
            "summary_from_app" => form.summary_from_app = value == "1",
            "enhanced" => form.enhanced = value == "1",
            "membership_policy" => form.membership_policy = value,
            "send_update_interval" => {
                form.send_update_interval = value.parse().map_err(|_| {
                    ApiError::Unprocessable(
                        crate::web::i18n::Locale::current()
                            .plain("web-error-invalid-update-interval"),
                    )
                })?;
            }
            "send_update_max_size" => {
                form.send_update_max_size = value.parse().map_err(|_| {
                    ApiError::Unprocessable(
                        crate::web::i18n::Locale::current().plain("web-error-invalid-update-size"),
                    )
                })?;
            }
            "version_id" => {
                form.version_id = if value.is_empty() {
                    None
                } else {
                    Some(value.parse().map_err(|_| {
                        ApiError::Unprocessable(
                            crate::web::i18n::Locale::current()
                                .plain("web-error-invalid-saved-app"),
                        )
                    })?)
                };
            }
            _ => {}
        }
    }
    Ok(())
}

async fn create_uploaded(
    state: &AppState,
    user: &WebUser,
    multipart: &mut Multipart,
    form: &mut CreateForm,
    limits: webxdc::Limits,
) -> Result<Response, ApiError> {
    parse_create_fields(multipart, form, limits).await?;
    require_csrf(user, &form.csrf)?;
    if form.version_id.is_some() && !form.bundle.is_empty() {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current()
                .plain("web-error-choose-either-a-saved-app-or-a-one-off"),
        ));
    }
    if form.version_id.is_none() && form.bundle.is_empty() {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current().plain("web-error-choose-a-non-empty-xdc-package"),
        ));
    }
    if form.bundle.len() > limits.bundle_bytes() {
        return Err(upload_too_large(limits));
    }
    if !(protocol::MIN_SEND_UPDATE_INTERVAL..=protocol::MAX_SEND_UPDATE_INTERVAL)
        .contains(&form.send_update_interval)
        || !(protocol::MIN_SEND_UPDATE_MAX_SIZE..=protocol::MAX_SEND_UPDATE_MAX_SIZE)
            .contains(&form.send_update_max_size)
    {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current().plain("web-error-invalid-durable-update-limits"),
        ));
    }
    let session = if let Some(version_id) = form.version_id {
        let adopt_name = form.name_from_app || form.name.trim().is_empty();
        let adopt_summary =
            form.summary_from_app || (!form.enhanced && form.summary.trim().is_empty());
        protocol::create_local_from_library(
            state,
            protocol::CreateLocalFromLibrary {
                creator: &user.current.account,
                name: (!adopt_name).then_some(form.name.as_str()),
                summary: (!adopt_summary).then_some(form.summary.as_str()),
                version_id,
                membership_policy: &form.membership_policy,
                send_update_interval: form.send_update_interval,
                send_update_max_size: form.send_update_max_size,
            },
        )
        .await?
    } else {
        let adopt_name = form.name_from_app || form.name.trim().is_empty();
        let adopt_summary =
            form.summary_from_app || (!form.enhanced && form.summary.trim().is_empty());
        protocol::create_local(
            state,
            protocol::CreateLocal {
                creator: &user.current.account,
                name: (!adopt_name).then_some(form.name.as_str()),
                summary: (!adopt_summary).then_some(form.summary.as_str()),
                bundle_name: &form.bundle_name,
                bundle_bytes: &form.bundle,
                membership_policy: &form.membership_policy,
                send_update_interval: form.send_update_interval,
                send_update_max_size: form.send_update_max_size,
            },
        )
        .await?
    };
    Ok(Redirect::to(&local_url(state, &session)).into_response())
}

#[derive(Deserialize, Default)]
pub struct LibraryQuery {
    flash: Option<String>,
}

#[derive(Default)]
struct LibraryUploadForm {
    csrf: String,
    summary: String,
    category: String,
    bundle_name: String,
    bundle: axum::body::Bytes,
}

fn library_card(user: &WebUser, app: &webxdc::LibraryApp) -> Html {
    let personal = app.owner_account_id.is_some();
    html! {
        article.webxdc-library-card id=(format!("app-{}",app.id)) {
            div.webxdc-library-card__icon {
                @if app.icon_path.is_some() {
                    img src={ "/webxdc/library/version/" (app.version_id) "/icon" }
                        alt="" loading="lazy" width="72" height="72";
                } @else {
                    span aria-hidden="true" { (super::view::icon("apps")) }
                }
            }
            div.webxdc-library-card__body {
                div.webxdc-library-card__head {
                    h2 { (&app.name) }
                    span.webxdc-badge { @if personal && app.promoted_instance_app_id.is_some() { (user.locale.text("upload-promoted")) } @else if personal { (user.locale.text("ui-webxdc-personal")) } @else { (user.locale.text("ui-webxdc-instance")) } }
                }
                @if !app.summary.is_empty() { p { (&app.summary) } }
                p.webxdc-card__meta {
                    @if !app.version.is_empty() { (user.locale.text("ui-webxdc-version")) " " (&app.version) " · " }
                    (storage_size(app.package_bytes))
                    @if let Some(category) = &app.category { " · " (category) }
                }
                @if app.update_available { p.webxdc-card__meta { (user.locale.text("ui-webxdc-a-newer-version-is-awaiting-instance-review")) } }
                div.webxdc-actions {
                    a.pill-button href={ "/webxdc/new?version=" (app.version_id) } { (user.locale.text("ui-webxdc-new-session")) }
                    @if let Some(source) = &app.source_code_url {
                        a href=(source) rel="noopener noreferrer" { (user.locale.text("ui-webxdc-source-code")) }
                    }
                }
                details.webxdc-library-details {
                    summary { (user.locale.text("ui-webxdc-package-details")) }
                    dl.webxdc-facts {
                        div { dt { (user.locale.text("ui-webxdc-file")) } dd { (&app.filename) } }
                        div { dt { (user.locale.text("ui-webxdc-digest")) } dd { code { (&app.digest_multibase) } } }
                    }
                    @if personal {
                        form.settings-form method="post" action={ "/web/webxdc/library/" (app.id) "/version" } enctype="multipart/form-data" {
                            input type="hidden" name="csrf" value=(&user.csrf);
                            label.settings-field {
                                span.settings-field__label { (user.locale.text("ui-webxdc-add-a-new-version")) }
                                input required type="file" name="bundle" accept=".xdc,application/webxdc+zip,application/x-webxdc,application/zip";
                            }
                            button type="submit" { (user.locale.text("ui-webxdc-add-version")) }
                        }
                        form method="post" action={ "/web/webxdc/library/" (app.id) "/delete" } {
                            input type="hidden" name="csrf" value=(&user.csrf);
                            button.settings-button--plain type="submit" { (user.locale.text("ui-webxdc-remove-from-my-library")) }
                        }
                    }
                }
            }
        }
    }
}

async fn library_response(
    state: &AppState,
    user: &WebUser,
    form: &LibraryUploadForm,
    flash: Option<&str>,
    error: Option<&str>,
) -> Result<Response, ApiError> {
    let apps = webxdc::library_for_account(&state.pool, user.current.account.id).await?;
    let storage = webxdc::storage_usage(&state.pool, Some(user.current.account.id)).await?;
    let limits = webxdc::limits(&state.pool).await?;
    let sources = webxdc::catalog_sources(&state.pool).await?;
    let personal: Vec<_> = apps
        .iter()
        .filter(|app| app.owner_account_id.is_some())
        .collect();
    let instance: Vec<_> = apps
        .iter()
        .filter(|app| app.owner_account_id.is_none())
        .collect();
    let body = html! {
        section.column.webxdc-page {
            a.webxdc-back href="/webxdc" { (user.locale.text("ui-webxdc-app-sessions")) }
            header.webxdc-page__head {
                div { h1 { (user.locale.text("ui-webxdc-app-library")) } p { (user.locale.text("ui-webxdc-save-trusted-packages-once-and-start-new-sessions-without-uploading")) } }
                a.pill-button href="/webxdc/new" { (user.locale.text("ui-webxdc-new-session")) }
            }
            @if flash == Some("saved") { p.admin-flash role="status" { (user.locale.text("ui-webxdc-app-saved-to-your-library")) } }
            @if flash == Some("updated") { p.admin-flash role="status" { (user.locale.text("ui-webxdc-the-new-version-is-now-selected-for-future-sessions")) } }
            @if flash == Some("removed") { p.admin-flash role="status" { (user.locale.text("ui-webxdc-app-removed-from-your-library-existing-sessions-were-not-changed")) } }
            @if let Some(error) = error { p.settings__error role="alert" { (error) } }
            details.webxdc-details open[personal.is_empty()] {
                summary { (user.locale.text("ui-webxdc-save-a-personal-app")) }
                div.webxdc-details__body {
                    p.webxdc-muted { (user.locale.text("ui-webxdc-the-package-is-private-to-you-until-a-moderator-promotes")) }
                    form.settings-form method="post" action="/web/webxdc/library" enctype="multipart/form-data" {
                        input type="hidden" name="csrf" value=(&user.csrf);
                        label.settings-field {
                            span.settings-field__label { (user.locale.text("ui-webxdc-webxdc-package")) }
                            input required type="file" name="bundle" data-max-bytes=(limits.bundle_bytes()) accept=".xdc,application/webxdc+zip,application/x-webxdc,application/zip";
                            span.settings-field__hint { (user.locale.text("ui-webxdc-name-source-link-version-label-and-icon-are-read-from")) " " (limits.bundle_mb) " " (user.locale.text("ui-webxdc-mib")) }
                        }
                        label.settings-field {
                            span.settings-field__label { (user.locale.text("ui-webxdc-description")) }
                            textarea name="summary" maxlength="2000" rows="3" { (&form.summary) }
                        }
                        label.settings-field {
                            span.settings-field__label { (user.locale.text("ui-webxdc-category")) }
                            input name="category" maxlength="80" value=(&form.category) placeholder=(user.locale.text("ui-webxdc-game-tool-productivity"));
                        }
                        button type="submit" { (user.locale.text("ui-webxdc-save-app")) }
                    }
                }
            }
            p.webxdc-muted { (personal.len()) " " (user.locale.text("ui-webxdc-of")) " " (limits.personal_apps) " " (user.locale.text("ui-webxdc-personal-apps")) " " (storage_size(storage.total_bytes())) " " (user.locale.text("ui-webxdc-of")) " " (limits.account_mb) " " (user.locale.text("ui-webxdc-mib-account-storage")) }
            section {
                h2 { (user.locale.text("ui-webxdc-your-apps")) }
                @if personal.is_empty() { p.webxdc-muted { (user.locale.text("ui-webxdc-no-personal-apps-saved-yet")) } }
                div.webxdc-library-grid { @for app in personal { (library_card(user, app)) } }
            }
            section {
                h2 { (user.locale.text("ui-webxdc-from-this-instance")) }
                @if instance.is_empty() { p.webxdc-muted { (user.locale.text("ui-webxdc-no-instance-apps-are-available-yet")) } }
                div.webxdc-library-grid { @for app in instance { (library_card(user, app)) } }
            }
            @if !sources.is_empty() {
                section {
                    h2 { (user.locale.text("ui-webxdc-browse-external-catalogs")) }
                    p.webxdc-muted { (user.locale.text("ui-webxdc-catalog-details-come-from-external-sources-plamenu-downloads-and-validates")) }
                    div.webxdc-actions {
                        @for source in sources.iter().filter(|source| source.enabled) {
                            a.pill-button href={ "/webxdc/library/catalog/" (source.id) } { (&source.name) }
                        }
                    }
                }
            }
        }
    };
    Ok(layout::shell(
        &user.locale.text("staff-webxdc-app-library"),
        Some(user),
        &body,
    )
    .into_response())
}

pub async fn library(
    State(state): State<AppState>,
    user: WebUser,
    Query(query): Query<LibraryQuery>,
) -> Result<Response, ApiError> {
    library_response(
        &state,
        &user,
        &LibraryUploadForm::default(),
        query.flash.as_deref(),
        None,
    )
    .await
}

async fn parse_library_upload(
    multipart: &mut Multipart,
    form: &mut LibraryUploadForm,
    limits: webxdc::Limits,
) -> Result<(), ApiError> {
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|error| multipart_error(&error, limits))?
    {
        let name = field.name().unwrap_or_default().to_owned();
        if name == "bundle" {
            if !form.bundle.is_empty() {
                return Err(ApiError::BadRequest(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-upload-one-webxdc-package-at-a-time"),
                ));
            }
            field
                .file_name()
                .unwrap_or("application.xdc")
                .clone_into(&mut form.bundle_name);
            form.bundle = field
                .bytes()
                .await
                .map_err(|error| multipart_error(&error, limits))?;
            continue;
        }
        let value = field
            .text()
            .await
            .map_err(|error| multipart_error(&error, limits))?;
        match name.as_str() {
            "csrf" => form.csrf = value,
            "summary" => form.summary = value,
            "category" => form.category = value,
            _ => {}
        }
    }
    Ok(())
}

pub async fn save_library_app(
    State(state): State<AppState>,
    user: WebUser,
    mut request: Request,
) -> Result<Response, ApiError> {
    require_create(&user)?;
    let limits = webxdc::limits(&state.pool).await?;
    DefaultBodyLimit::max(limits.bundle_bytes() + 1024 * 1024).apply(&mut request);
    let mut form = LibraryUploadForm::default();
    let result = async {
        let mut multipart = Multipart::from_request(request, &state)
            .await
            .map_err(|error| {
                if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                    upload_too_large(limits)
                } else {
                    ApiError::BadRequest(
                        crate::web::i18n::Locale::current()
                            .plain("web-error-the-package-upload-was-malformed"),
                    )
                }
            })?;
        parse_library_upload(&mut multipart, &mut form, limits).await?;
        require_csrf(&user, &form.csrf)?;
        if form.bundle.is_empty() {
            return Err(ApiError::Unprocessable(
                crate::web::i18n::Locale::current()
                    .plain("web-error-choose-a-non-empty-xdc-package"),
            ));
        }
        protocol::save_personal_app(
            &state,
            protocol::LibraryUpload {
                actor: &user.current.account,
                bundle_name: &form.bundle_name,
                bundle_bytes: &form.bundle,
                summary: &form.summary,
                category: (!form.category.trim().is_empty()).then_some(form.category.as_str()),
            },
        )
        .await?;
        Ok::<_, ApiError>(Redirect::to("/webxdc/library?flash=saved").into_response())
    }
    .await;
    match result {
        Ok(response) => Ok(response),
        Err(error) => {
            let message = error.to_string();
            let status = error.into_response().status();
            let mut response = library_response(&state, &user, &form, None, Some(&message)).await?;
            *response.status_mut() = status;
            Ok(response)
        }
    }
}

pub async fn add_library_version(
    State(state): State<AppState>,
    user: WebUser,
    Path(app_id): Path<i64>,
    mut request: Request,
) -> Result<Response, ApiError> {
    require_create(&user)?;
    let limits = webxdc::limits(&state.pool).await?;
    DefaultBodyLimit::max(limits.bundle_bytes() + 1024 * 1024).apply(&mut request);
    let mut form = LibraryUploadForm::default();
    let mut multipart = Multipart::from_request(request, &state)
        .await
        .map_err(|error| {
            if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
                upload_too_large(limits)
            } else {
                ApiError::BadRequest(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-the-package-upload-was-malformed"),
                )
            }
        })?;
    parse_library_upload(&mut multipart, &mut form, limits).await?;
    require_csrf(&user, &form.csrf)?;
    if form.bundle.is_empty() {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current().plain("web-error-choose-a-non-empty-xdc-package"),
        ));
    }
    protocol::add_personal_app_version(
        &state,
        app_id,
        protocol::LibraryUpload {
            actor: &user.current.account,
            bundle_name: &form.bundle_name,
            bundle_bytes: &form.bundle,
            summary: "",
            category: None,
        },
    )
    .await?;
    Ok(Redirect::to("/webxdc/library?flash=updated").into_response())
}

pub async fn delete_library_app(
    State(state): State<AppState>,
    user: WebUser,
    Path(app_id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ApiError> {
    require_csrf(&user, &form.csrf)?;
    if !webxdc::delete_personal_app(&state.pool, app_id, user.current.account.id).await? {
        return Err(ApiError::NotFound);
    }
    Ok(Redirect::to("/webxdc/library?flash=removed").into_response())
}

pub async fn library_icon(
    State(state): State<AppState>,
    user: WebUser,
    Path(version_id): Path<i64>,
) -> Result<Response, ApiError> {
    let asset = webxdc::library_icon_for_account(&state.pool, version_id, user.current.account.id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok((
        [
            (header::CONTENT_TYPE, asset.media_type),
            (header::CACHE_CONTROL, "private, max-age=86400".to_owned()),
        ],
        asset.bytes,
    )
        .into_response())
}

pub async fn session_icon(
    State(state): State<AppState>,
    user: WebUser,
    Path(session_id): Path<i64>,
) -> Result<Response, ApiError> {
    let asset = webxdc::session_icon_for_account(&state.pool, session_id, user.current.account.id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok((
        [
            (header::CONTENT_TYPE, asset.media_type),
            (header::CACHE_CONTROL, "private, max-age=86400".to_owned()),
        ],
        asset.bytes,
    )
        .into_response())
}

const CATALOG_ICON_MAX_BYTES: u64 = 512 * 1024;

#[derive(Deserialize)]
pub struct CatalogIconQuery {
    source_id: i64,
    external_app_id: String,
}

fn catalog_icon_media_type(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Png => Some("image/png"),
        image::ImageFormat::Jpeg => Some("image/jpeg"),
        image::ImageFormat::Gif => Some("image/gif"),
        image::ImageFormat::WebP => Some("image/webp"),
        _ => None,
    }
}

/// Same-origin, lazy catalog-icon delivery. External discovery metadata never
/// becomes a direct browser request: the guarded federation client applies
/// SSRF/redirect/timeout limits, validates a small raster image, then the
/// candidate row caches it until the next manual catalog refresh.
pub async fn catalog_icon(
    State(state): State<AppState>,
    _user: WebUser,
    Query(query): Query<CatalogIconQuery>,
) -> Result<Response, ApiError> {
    let icon =
        webxdc::catalog_candidate_icon(&state.pool, query.source_id, query.external_app_id.trim())
            .await?
            .ok_or(ApiError::NotFound)?;
    let icon_url = icon.icon_url.ok_or(ApiError::NotFound)?;
    let (media_type, bytes) =
        if let (Some(media_type), Some(bytes)) = (icon.icon_media_type, icon.icon_bytes) {
            (media_type, bytes)
        } else {
            let fetched = state
                .federation
                .fetch_media_limited(&icon_url, CATALOG_ICON_MAX_BYTES)
                .await
                .map_err(|error| ApiError::BadGateway(error.to_string()))?;
            let media_type = catalog_icon_media_type(&fetched.bytes)
                .ok_or_else(|| {
                    ApiError::Unprocessable(
                        crate::web::i18n::Locale::current()
                            .plain("web-error-the-catalog-icon-is-not-a-supported-raster-image"),
                    )
                })?
                .to_owned();
            if !webxdc::cache_catalog_candidate_icon(
                &state.pool,
                query.source_id,
                query.external_app_id.trim(),
                &icon_url,
                &media_type,
                &fetched.bytes,
            )
            .await?
            {
                return Err(ApiError::NotFound);
            }
            (media_type, fetched.bytes)
        };
    Ok((
        [
            (header::CONTENT_TYPE, media_type),
            (header::CACHE_CONTROL, "private, max-age=86400".to_owned()),
        ],
        bytes,
    )
        .into_response())
}

pub async fn external_catalog(
    State(state): State<AppState>,
    user: WebUser,
    Path(source_id): Path<i64>,
) -> Result<Response, ApiError> {
    require_create(&user)?;
    let source = webxdc::catalog_source(&state.pool, source_id)
        .await?
        .filter(|source| source.enabled)
        .ok_or(ApiError::NotFound)?;
    let candidates = webxdc::catalog_candidates(&state.pool, source_id).await?;
    let personal = webxdc::personal_library(&state.pool, user.current.account.id).await?;
    let body = html! {
        section.column.webxdc-page {
            a.webxdc-back href="/webxdc/library" { (user.locale.text("webxdc-back-to-library")) }
            header.webxdc-page__head {
                div { h1 { (&source.name) } p { (user.locale.text("ui-webxdc-external-catalog-package-details-are-verified-only-when-you-save")) } }
            }
            @if candidates.is_empty() {
                div.webxdc-empty { h2 { (user.locale.text("ui-webxdc-no-catalog-entries")) } p { (user.locale.text("ui-webxdc-a-moderator-has-not-refreshed-this-source-yet")) } }
            } @else {
                div.webxdc-library-grid {
                    @for candidate in &candidates {
                        @let saved = personal.iter().find(|app| app.catalog_source_id == Some(source_id)
                            && app.external_app_id.as_deref() == Some(candidate.external_app_id.as_str()));
                        article.webxdc-library-card id=(format!("app-{}",data_encoding::HEXLOWER.encode(candidate.external_app_id.as_bytes()))) {
                            div.webxdc-library-card__icon {
                                @if candidate.icon_url.is_some() {
                                    @let query = url::form_urlencoded::Serializer::new(String::new())
                                        .append_pair("source_id", &candidate.source_id.to_string())
                                        .append_pair("external_app_id", &candidate.external_app_id)
                                        .finish();
                                    img src={ "/webxdc/library/catalog-icon?" (query) }
                                        alt="" width="72" height="72" loading="lazy";
                                } @else {
                                    span aria-hidden="true" { (super::view::icon("apps")) }
                                }
                            }
                            div.webxdc-library-card__body {
                                div.webxdc-library-card__head { h2 { (&candidate.name) } @if saved.is_some() { span.webxdc-badge { (user.locale.text("ui-webxdc-saved")) } } }
                                @if !candidate.summary.is_empty() { p { (&candidate.summary) } }
                                p.webxdc-card__meta {
                                    @if !candidate.version.is_empty() { (&candidate.version) }
                                    @if let Some(size) = candidate.advertised_size { " " (user.locale.text("ui-webxdc-about")) " " (storage_size(size)) }
                                    @if let Some(category) = &candidate.category { " · " (category) }
                                }
                                @if let Some(source_url) = &candidate.source_code_url { a href=(source_url) rel="noopener noreferrer" { (user.locale.text("ui-webxdc-source-listed-by-catalog")) } }
                                form method="post" action={ "/web/webxdc/library/catalog/" (source_id) "/import" } {
                                    input type="hidden" name="csrf" value=(&user.csrf);
                                    input type="hidden" name="external_app_id" value=(&candidate.external_app_id);
                                    button type="submit" { @if saved.is_some() { (user.locale.text("ui-webxdc-revalidate-check-update")) } @else { (user.locale.text("ui-webxdc-validate-and-save")) } }
                                }
                            }
                        }
                    }
                }
            }
        }
    };
    Ok(layout::shell(&source.name, Some(&user), &body).into_response())
}

#[derive(Deserialize)]
pub struct CatalogImportForm {
    csrf: String,
    external_app_id: String,
}

pub async fn import_external_catalog_app(
    State(state): State<AppState>,
    user: WebUser,
    Path(source_id): Path<i64>,
    Form(form): Form<CatalogImportForm>,
) -> Result<Response, ApiError> {
    require_create(&user)?;
    require_csrf(&user, &form.csrf)?;
    protocol::import_personal_catalog_candidate(
        &state,
        &user.current.account,
        source_id,
        &form.external_app_id,
    )
    .await?;
    Ok(Redirect::to("/webxdc/library?flash=saved").into_response())
}

#[derive(Deserialize, Default)]
pub struct OpenQuery {
    url: Option<String>,
}

pub async fn open_page(user: WebUser, Query(query): Query<OpenQuery>) -> Response {
    let body = html! {
        section.column.settings {
            header.settings__head { h1 { (user.locale.text("ui-webxdc-open-an-app-invitation")) } }
            div.settings__body {
                p { (user.locale.text("ui-webxdc-paste-a-session-link-to-see-the-app-and-join")) }
                form.settings-form method="post" action="/web/webxdc/open" {
                    input type="hidden" name="csrf" value=(&user.csrf);
                    fieldset.settings-form__group {
                        label.settings-field {
                            span.settings-field__label { (user.locale.text("ui-webxdc-session-link")) }
                            input required type="url" name="url" value=(query.url.as_deref().unwrap_or_default()) placeholder="https://social.example/webxdc/…";
                        }
                    }
                    div.settings-form__actions {
                        a.settings-button--plain href="/webxdc" { (user.locale.text("ui-webxdc-cancel")) }
                        button type="submit" { (user.locale.text("ui-webxdc-continue")) }
                    }
                }
            }
        }
    };
    layout::shell(
        &user.locale.text("ui-webxdc-open-an-app-invitation"),
        Some(&user),
        &body,
    )
    .into_response()
}

#[derive(Deserialize)]
pub struct OpenForm {
    csrf: String,
    url: String,
}

pub async fn open(
    State(state): State<AppState>,
    user: WebUser,
    Form(form): Form<OpenForm>,
) -> Result<Response, ApiError> {
    require_csrf(&user, &form.csrf)?;
    let session = protocol::fetch_remote(&state, form.url.trim()).await?;
    Ok(Redirect::to(&local_url(&state, &session)).into_response())
}

pub async fn remote_landing(
    State(state): State<AppState>,
    MaybeWebUser(user): MaybeWebUser,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if let Some(tombstone) = webxdc::tombstone_by_id(&state.pool, id).await? {
        return deleted_landing(&state, user, &tombstone, &headers).await;
    }
    let session = webxdc::find(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    landing(&state, user, &session, &headers).await
}

pub async fn deleted_landing(
    state: &AppState,
    user: Option<WebUser>,
    tombstone: &webxdc::Tombstone,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let locale = user
        .as_ref()
        .map_or_else(|| Locale::from_headers(headers), |u| u.locale);
    let body = html! {
        section.column.webxdc-page {
            header.webxdc-page__head {
                div {
                    p.webxdc-eyebrow { (locale.text("ui-webxdc-webxdc-session")) }
                    h1 { (locale.text("ui-webxdc-session-deleted")) }
                    p { (locale.text("ui-webxdc-the-creator-deleted-this-session-for-everyone")) }
                }
                span.webxdc-badge.webxdc-badge--ended { (locale.text("ui-webxdc-gone")) }
            }
            section.webxdc-panel {
                h2 { (locale.text("ui-webxdc-application-data-removed")) }
                p { (locale.text("ui-webxdc-the-app-package-durable-update-history-memberships-and-guest-access")) }
                p.webxdc-muted { (locale.text("ui-webxdc-invitation-posts-are-separate-social-posts-and-may-still-contain")) }
                @if user.is_some() {
                    a.pill-button href="/webxdc" { (locale.text("ui-webxdc-back-to-apps")) }
                }
            }
        }
    };
    let mut response = layout::shell_visitor_localized(
        &locale.text("ui-webxdc-session-deleted"),
        user.as_ref(),
        anon_nav(state).await,
        &body,
        locale,
    )
    .into_response();
    *response.status_mut() = StatusCode::GONE;
    response.headers_mut().insert(
        "x-plamenu-webxdc-deleted-at",
        tombstone
            .deleted_at
            .unix_timestamp()
            .to_string()
            .parse()
            .expect("timestamp is a valid header value"),
    );
    Ok(response)
}

#[allow(clippy::too_many_lines)]
pub async fn landing(
    state: &AppState,
    user: Option<WebUser>,
    session: &Session,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let membership = match &user {
        Some(user) => webxdc::membership(&state.pool, session.id, user.current.account.id).await?,
        None => None,
    };
    let guest = if user.is_none() && local_session(state, session) {
        guest_context(state, session.id, headers).await?
    } else {
        None
    };
    let owner = user
        .as_ref()
        .is_some_and(|user| session.creator_account_id == Some(user.current.account.id));
    let participants = if owner {
        webxdc::participants(&state.pool, session.id).await?
    } else {
        Vec::new()
    };
    let guests = if owner {
        webxdc::guests(&state.pool, session.id).await?
    } else {
        Vec::new()
    };
    let pending = participants
        .iter()
        .filter(|(member, _)| !member.accepted)
        .count()
        + guests.iter().filter(|guest| !guest.accepted).count();
    let joined = membership.as_ref().is_some_and(|m| m.accepted);
    let locale = user
        .as_ref()
        .map_or_else(|| Locale::from_headers(headers), |u| u.locale);
    let body = html! {
        section.column.webxdc-page {
            a.webxdc-back href="/webxdc" { (locale.text("webxdc-back-to-apps")) }
            header.webxdc-page__head {
                div {
                    h1 { (&session.name) }
                    @if !session.summary.is_empty() { p { (&session.summary) } }
                }
                @if session.ended() { span.webxdc-badge.webxdc-badge--ended { (locale.text("ui-webxdc-ended")) } }
            }
            section.webxdc-panel.webxdc-launch {
                @if session.ended() {
                    p role="status" { (locale.text("ui-webxdc-this-session-has-ended")) }
                } @else if let (Some(user), Some(membership)) = (&user, &membership) {
                    @if membership.accepted {
                        div.webxdc-actions {
                            a.pill-button.webxdc-open href={ "/webxdc/session/" (session.id) "/play" } { (locale.text("ui-webxdc-open-app")) }
                            a.pill-button href={ "/compose?webxdc=" (session.id) } { (locale.text("ui-webxdc-invite-people")) }
                        }
                    } @else {
                        p role="status" { @if session.membership_policy == "approval" { (locale.text("ui-webxdc-waiting-for-the-creator-to-approve-your-request")) } @else { (locale.text("ui-webxdc-joining-the-session-on-its-host-server")) } }
                        a href=(local_url(state, session)) { (locale.text("ui-webxdc-check-status")) }
                        form method="post" action={ "/web/webxdc/" (session.id) "/leave" } {
                            input type="hidden" name="csrf" value=(&user.csrf);
                            button.settings-button--plain type="submit" { (locale.text("ui-webxdc-cancel-request")) }
                        }
                    }
                } @else if let Some(user) = &user {
                    p { @if session.membership_policy == "approval" { (locale.text("ui-webxdc-the-creator-approves-each-join-request")) } @else { (locale.text("ui-webxdc-anyone-with-the-link-can-join")) } }
                    form method="post" action={ "/web/webxdc/" (session.id) "/join" } {
                        input type="hidden" name="csrf" value=(&user.csrf);
                        button type="submit" { @if session.membership_policy == "approval" { (locale.text("ui-webxdc-request-to-join")) } @else { (locale.text("ui-webxdc-join-session")) } }
                    }
                } @else if let Some(guest) = &guest {
                    @if guest.guest.accepted {
                        p.webxdc-muted { (locale.text("ui-webxdc-joining-as")) " " strong { (&guest.guest.display_name) } }
                        a.pill-button.webxdc-open href={ "/webxdc/session/" (session.id) "/play" } { (locale.text("ui-webxdc-open-app")) }
                    } @else {
                        p role="status" { @if session.membership_policy == "approval" { (locale.text("ui-webxdc-waiting-for-the-creator-to-approve-your-request")) } @else { (locale.text("ui-webxdc-joining-the-session-on-its-host-server")) } }
                        a href=(local_url(state, session)) { (locale.text("ui-webxdc-check-status")) }
                        form method="post" action={ "/web/webxdc/" (session.id) "/guest/leave" } {
                            input type="hidden" name="csrf" value=(&guest.csrf);
                            button.settings-button--plain type="submit" { (locale.text("ui-webxdc-cancel-request")) }
                        }
                    }
                } @else if local_session(state, session) {
                    h2 { (locale.text("ui-webxdc-join-as-a-guest")) }
                    p.webxdc-muted { (locale.text("ui-webxdc-no-account-needed-your-guest-access-stays-in-this-browser")) }
                    form.settings-form method="post" action={ "/web/webxdc/" (session.id) "/guest" } {
                        label.settings-field {
                            span.settings-field__label { (locale.text("ui-webxdc-your-name")) }
                            input required name="display_name" maxlength="80" autocomplete="nickname" placeholder=(locale.text("ui-webxdc-guest"));
                        }
                        label.webxdc-consent {
                            input required type="checkbox" name="accept_risk" value="yes";
                            span { (locale.text("ui-webxdc-i-understand-the-app-can-see-what-i-share")) }
                        }
                        button type="submit" { (locale.text("ui-webxdc-join-as-guest")) }
                    }
                    a href={ "/login?redirect=" (local_url(state, session)) } { (locale.text("ui-webxdc-sign-in-with-an-account-instead")) }
                } @else {
                    p { (locale.text("ui-webxdc-sign-in-here-or-join-as-a-guest-on-the")) }
                    div.webxdc-actions {
                        a.pill-button href={ "/login?redirect=" (local_url(state, session)) } { (locale.text("ui-webxdc-sign-in")) }
                        a.pill-button href=(&session.coordinator_uri) rel="noopener" { (locale.text("ui-webxdc-join-on-host-server")) }
                    }
                }
            }
            @if !session.ended() {
                details.webxdc-details {
                    summary { (locale.text("ui-webxdc-share-link")) }
                    div.webxdc-details__body {
                        label.settings-field {
                            span.settings-field__label { (locale.text("ui-webxdc-session-link")) }
                            input.webxdc-share-link readonly value=(&session.coordinator_uri);
                        }
                        div.webxdc-actions {
                            button.pill-button.js-only type="button" data-copy-link=(&session.coordinator_uri) { (locale.text("ui-webxdc-copy-link")) }
                            @if joined { a href={ "/compose?webxdc=" (session.id) } { (locale.text("ui-webxdc-write-an-invitation-post")) } }
                        }
                    }
                }
            }
            @if owner {
                details.webxdc-details open[pending > 0] {
                    summary { (locale.text("ui-webxdc-participants")) @if pending > 0 { " · " (pending) " " (locale.text("webxdc-pending-participants")) } }
                    div.webxdc-details__body {
                        @if participants.len() <= 1 && guests.is_empty() { p.webxdc-muted { (locale.text("ui-webxdc-no-one-else-has-joined-yet")) } }
                        @for (member, account) in &participants {
                            @if account.id != session.creator_account_id.unwrap_or_default() {
                                div.webxdc-participant {
                                    div {
                                        strong { @if account.display_name.is_empty() { (&account.username) } @else { (&account.display_name) } }
                                        p.webxdc-muted { "@" (&account.username) @if let Some(domain) = &account.domain { "@" (domain) } }
                                    }
                                    div.webxdc-actions {
                                        @if !member.accepted {
                                            form.webxdc-inline-form method="post" action={ "/web/webxdc/" (session.id) "/approve/" (account.id) } {
                                                input type="hidden" name="csrf" value=(user.as_ref().unwrap().csrf.as_str());
                                                button type="submit" { (locale.text("ui-webxdc-approve")) }
                                            }
                                        }
                                        form.webxdc-inline-form method="post" action={ "/web/webxdc/" (session.id) "/remove/" (account.id) } {
                                            input type="hidden" name="csrf" value=(user.as_ref().unwrap().csrf.as_str());
                                            button.settings-button--plain type="submit" { (locale.text("ui-webxdc-remove")) }
                                        }
                                    }
                                }
                            }
                        }
                        @for member in &guests {
                            div.webxdc-participant {
                                div { strong { (&member.display_name) } p.webxdc-muted { (locale.text("ui-webxdc-guest")) } }
                                div.webxdc-actions {
                                    @if !member.accepted {
                                        form.webxdc-inline-form method="post" action={ "/web/webxdc/" (session.id) "/guest/" (member.id) "/approve" } {
                                            input type="hidden" name="csrf" value=(user.as_ref().unwrap().csrf.as_str());
                                            button type="submit" { (locale.text("ui-webxdc-approve")) }
                                        }
                                    }
                                    form.webxdc-inline-form method="post" action={ "/web/webxdc/" (session.id) "/guest/" (member.id) "/remove" } {
                                        input type="hidden" name="csrf" value=(user.as_ref().unwrap().csrf.as_str());
                                        button.settings-button--plain type="submit" { (locale.text("ui-webxdc-remove")) }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            details.webxdc-details {
                summary { (locale.text("ui-webxdc-about-this-session")) }
                div.webxdc-details__body {
                    dl.webxdc-facts {
                        div { dt { (locale.text("ui-webxdc-app-file")) } dd { (&session.bundle_name) } }
                        div { dt { (locale.text("ui-webxdc-host")) } dd { (&session.coordinator_uri) } }
                        div { dt { (locale.text("ui-webxdc-joining")) } dd { @if session.membership_policy == "approval" { (locale.text("ui-webxdc-creator-approval")) } @else { (locale.text("ui-webxdc-anyone-with-the-link")) } } }
                        div { dt { (locale.text("ui-webxdc-saved-updates")) } dd { (session.last_serial) } }
                    }
                    @if !owner && joined {
                        form method="post" action={ "/web/webxdc/" (session.id) "/leave" } {
                            input type="hidden" name="csrf" value=(user.as_ref().unwrap().csrf.as_str());
                            button.settings-button--plain type="submit" { (locale.text("ui-webxdc-leave-session")) }
                        }
                    }
                    @if let Some(guest) = &guest {
                        form method="post" action={ "/web/webxdc/" (session.id) "/guest/leave" } {
                            input type="hidden" name="csrf" value=(&guest.csrf);
                            button.settings-button--plain type="submit" { (locale.text("ui-webxdc-leave-and-forget-guest")) }
                        }
                    }
                }
            }
            (privacy_details(locale))
            @if owner {
                details.webxdc-details {
                    summary { (locale.text("ui-webxdc-manage-session")) }
                    div.webxdc-details__body {
                        @if !session.ended() {
                            p { (locale.text("ui-webxdc-closing-ends-the-session-for-everyone-app-data-is-deleted")) }
                            form method="post" action={ "/web/webxdc/" (session.id) "/close" } {
                                input type="hidden" name="csrf" value=(user.as_ref().unwrap().csrf.as_str());
                                button.settings-button--plain type="submit" { (locale.text("ui-webxdc-close-session")) }
                            }
                        }
                        div.webxdc-danger-zone {
                            h3 { (locale.text("ui-webxdc-delete-session")) }
                            p { (locale.text("ui-webxdc-permanently-removes-the-app-saved-updates-and-access-for-everyone")) }
                            form.settings-form method="post" action={ "/web/webxdc/" (session.id) "/delete" } {
                                input type="hidden" name="csrf" value=(user.as_ref().unwrap().csrf.as_str());
                                label.webxdc-consent {
                                    input required type="checkbox" name="confirm" value="delete";
                                    span { (locale.text("ui-webxdc-i-understand-this-cannot-be-undone")) }
                                }
                                button.settings-button--danger type="submit" { (locale.text("ui-webxdc-delete-for-everyone")) }
                            }
                        }
                    }
                }
            }
        }
    };
    Ok(layout::shell_visitor_localized(
        &session.name,
        user.as_ref(),
        anon_nav(state).await,
        &body,
        locale,
    )
    .into_response())
}

#[derive(Deserialize)]
pub struct CsrfForm {
    csrf: String,
}

async fn get_session(state: &AppState, id: i64) -> Result<Session, ApiError> {
    if webxdc::tombstone_by_id(&state.pool, id).await?.is_some() {
        return Err(ApiError::Gone);
    }
    webxdc::find(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)
}

#[derive(Deserialize)]
pub struct GuestJoinForm {
    display_name: String,
    accept_risk: Option<String>,
}

pub async fn guest_join(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<GuestJoinForm>,
) -> Result<Response, ApiError> {
    if !crate::auth::same_origin_request(&headers, &state.config.domain) {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current().plain("web-error-cross-site-guest-join-refused"),
        ));
    }
    if form.accept_risk.as_deref() != Some("yes") {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current()
                .plain("web-error-guest-privacy-and-persistence-disclosure-must-be-accepted"),
        ));
    }
    let display_name = form.display_name.trim();
    if display_name.is_empty() || display_name.chars().count() > 80 {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current()
                .plain("web-error-guest-display-name-must-be-between-1-and-80"),
        ));
    }
    let session = get_session(&state, id).await?;
    if !local_session(&state, &session) {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-guest-mode-is-available-only-on-the-session-coordinator"),
        ));
    }
    if session.ended() {
        return Err(ApiError::Gone);
    }
    let guest_id = plamenu_db::id::next();
    let raw_token = crate::auth::generate_secret();
    let participant_uri = format!("{}#guest-{guest_id}", session.coordinator_uri);
    let self_addr = crate::auth::generate_secret();
    webxdc::create_guest(
        &state.pool,
        guest_id,
        session.id,
        display_name,
        &crate::auth::hash_secret(&raw_token),
        &participant_uri,
        &self_addr,
        session.membership_policy == "open",
    )
    .await?;
    state.webxdc_realtime.refresh(session.id);
    let mut response = Redirect::to(&local_url(&state, &session)).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        set_guest_cookie(session.id, &raw_token)
            .parse()
            .expect("generated guest cookie is valid"),
    );
    Ok(response)
}

pub async fn guest_leave(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ApiError> {
    let context = guest_context(&state, id, &headers).await?.ok_or_else(|| {
        ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-no-guest-identity-for-this-session"),
        )
    })?;
    if context.csrf != form.csrf {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current().plain("web-error-invalid-csrf-token"),
        ));
    }
    webxdc::remove_guest(&state.pool, id, context.guest.id).await?;
    state.webxdc_realtime.invalidate(
        id,
        Some(crate::webxdc_realtime::Peer::Guest(context.guest.id)),
    );
    let session = get_session(&state, id).await?;
    let mut response = Redirect::to(&local_url(&state, &session)).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        clear_guest_cookie(id)
            .parse()
            .expect("generated guest cookie is valid"),
    );
    Ok(response)
}

pub async fn approve_guest(
    State(state): State<AppState>,
    user: WebUser,
    Path((id, guest_id)): Path<(i64, i64)>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ApiError> {
    require_csrf(&user, &form.csrf)?;
    let session = get_session(&state, id).await?;
    if session.creator_account_id != Some(user.current.account.id) {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-only-the-session-creator-can-approve-guests"),
        ));
    }
    webxdc::approve_guest(&state.pool, id, guest_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    state.webxdc_realtime.refresh(id);
    Ok(Redirect::to(&local_url(&state, &session)).into_response())
}

pub async fn remove_guest(
    State(state): State<AppState>,
    user: WebUser,
    Path((id, guest_id)): Path<(i64, i64)>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ApiError> {
    require_csrf(&user, &form.csrf)?;
    let session = get_session(&state, id).await?;
    if session.creator_account_id != Some(user.current.account.id) {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-only-the-session-creator-can-remove-guests"),
        ));
    }
    if !webxdc::remove_guest(&state.pool, id, guest_id).await? {
        return Err(ApiError::NotFound);
    }
    state
        .webxdc_realtime
        .invalidate(id, Some(crate::webxdc_realtime::Peer::Guest(guest_id)));
    Ok(Redirect::to(&local_url(&state, &session)).into_response())
}

pub async fn join(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ApiError> {
    require_csrf(&user, &form.csrf)?;
    let session = get_session(&state, id).await?;
    protocol::join(&state, &session, &user.current.account).await?;
    Ok(Redirect::to(&local_url(&state, &session)).into_response())
}

pub async fn leave(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ApiError> {
    require_csrf(&user, &form.csrf)?;
    let session = get_session(&state, id).await?;
    protocol::leave(&state, &session, &user.current.account).await?;
    Ok(Redirect::to("/webxdc").into_response())
}

pub async fn approve(
    State(state): State<AppState>,
    user: WebUser,
    Path((id, participant)): Path<(i64, i64)>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ApiError> {
    require_csrf(&user, &form.csrf)?;
    let session = get_session(&state, id).await?;
    if session.creator_account_id != Some(user.current.account.id) {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-only-the-session-creator-can-approve-members"),
        ));
    }
    protocol::approve(&state, &session, participant).await?;
    Ok(Redirect::to(&local_url(&state, &session)).into_response())
}

pub async fn remove(
    State(state): State<AppState>,
    user: WebUser,
    Path((id, participant)): Path<(i64, i64)>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ApiError> {
    require_csrf(&user, &form.csrf)?;
    let session = get_session(&state, id).await?;
    if session.creator_account_id != Some(user.current.account.id) {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-only-the-session-creator-can-remove-members"),
        ));
    }
    let participant = account::find_by_id(&state.pool, participant)
        .await?
        .ok_or(ApiError::NotFound)?;
    protocol::remove_participant(&state, &session, &participant).await?;
    Ok(Redirect::to(&local_url(&state, &session)).into_response())
}

pub async fn close(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, ApiError> {
    require_csrf(&user, &form.csrf)?;
    let session = get_session(&state, id).await?;
    if session.creator_account_id != Some(user.current.account.id) {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-only-the-session-creator-can-close-it"),
        ));
    }
    protocol::close_local(&state, &session).await?;
    Ok(Redirect::to(&local_url(&state, &session)).into_response())
}

#[derive(Deserialize)]
pub struct DeleteForm {
    csrf: String,
    confirm: Option<String>,
}

pub async fn delete(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(form): Form<DeleteForm>,
) -> Result<Response, ApiError> {
    require_csrf(&user, &form.csrf)?;
    if form.confirm.as_deref() != Some("delete") {
        return Err(ApiError::Unprocessable(
            crate::web::i18n::Locale::current()
                .plain("web-error-deletion-must-be-explicitly-confirmed"),
        ));
    }
    let session = get_session(&state, id).await?;
    if session.creator_account_id != Some(user.current.account.id) {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-only-the-session-creator-can-delete-it"),
        ));
    }
    protocol::delete_local(&state, &session).await?;
    Ok(Redirect::to("/webxdc").into_response())
}

pub async fn play(
    State(state): State<AppState>,
    MaybeWebUser(user): MaybeWebUser,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let session = get_session(&state, id).await?;
    let (replay_boundary, self_addr, display_name, csrf) = if let Some(user) = &user {
        let membership = webxdc::membership(&state.pool, id, user.current.account.id)
            .await?
            .filter(|membership| membership.accepted)
            .ok_or_else(|| {
                ApiError::Forbidden(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-join-the-session-before-opening-its-app"),
                )
            })?;
        let display_name = if user.current.account.display_name.is_empty() {
            user.current.account.username.clone()
        } else {
            user.current.account.display_name.clone()
        };
        (
            membership.replay_boundary,
            membership.self_addr,
            display_name,
            user.csrf.clone(),
        )
    } else {
        let guest = guest_context(&state, id, &headers)
            .await?
            .filter(|context| context.guest.accepted)
            .ok_or_else(|| {
                ApiError::Forbidden(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-join-the-session-before-opening-its-app"),
                )
            })?;
        if !local_session(&state, &session) {
            return Err(ApiError::Forbidden(
                crate::web::i18n::Locale::current()
                    .plain("web-error-guest-mode-is-available-only-on-the-session-coordinator"),
            ));
        }
        (
            guest.guest.replay_boundary,
            guest.guest.self_addr,
            guest.guest.display_name,
            guest.csrf,
        )
    };
    if !webxdc::has_complete_prefix(&state.pool, id, replay_boundary).await? {
        return Err(ApiError::ServiceUnavailable(
            crate::web::i18n::Locale::current()
                .plain("web-error-session-history-is-still-synchronizing"),
        ));
    }
    if session.ended() {
        return Err(ApiError::Gone);
    }
    let addr: String = url::form_urlencoded::byte_serialize(self_addr.as_bytes()).collect();
    let self_name: String = url::form_urlencoded::byte_serialize(display_name.as_bytes()).collect();
    let runtime_origin = format!("https://{}", state.config.webxdc_session_domain(id));
    let src = format!("{runtime_origin}/index.html?self_addr={addr}&self_name={self_name}");
    let locale = user
        .as_ref()
        .map_or_else(|| Locale::from_headers(&headers), |u| u.locale);
    let body = html! {
        section.column.webxdc-player {
            header.webxdc-player__head {
                div { h1 { (&session.name) } }
                div.webxdc-actions {
                    button.pill-button type="button" data-webxdc-fullscreen hidden aria-pressed="false" { (locale.text("ui-webxdc-fullscreen")) }
                    a.pill-button href=(local_url(&state, &session)) { (locale.text("ui-webxdc-session-details")) }
                }
            }
            p.webxdc-fullscreen-error role="status" hidden { (locale.text("ui-webxdc-fullscreen-could-not-be-opened-try-again-or-use-your")) }
            p.webxdc-player__notice role="status" hidden {}
            iframe src=(src) title=(&session.name) sandbox="allow-scripts allow-same-origin allow-pointer-lock" referrerpolicy="no-referrer"
                data-webxdc-session=(id) data-webxdc-origin=(runtime_origin) data-webxdc-csrf=(csrf)
                class="webxdc-frame" {}
            (privacy_details(locale))
            script defer src="/assets/webxdc-host.js" {}
        }
    };
    Ok(layout::shell(&session.name, user.as_ref(), &body).into_response())
}

#[derive(Deserialize)]
pub struct UpdatesQuery {
    #[serde(default)]
    after: i64,
}

pub async fn updates(
    State(state): State<AppState>,
    MaybeWebUser(user): MaybeWebUser,
    Path(id): Path<i64>,
    Query(query): Query<UpdatesQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let session = get_session(&state, id).await?;
    let replay_boundary = if let Some(user) = &user {
        webxdc::membership(&state.pool, id, user.current.account.id)
            .await?
            .filter(|membership| membership.accepted)
            .ok_or_else(|| {
                ApiError::Forbidden(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-you-have-not-joined-this-webxdc-session"),
                )
            })?
            .replay_boundary
    } else {
        guest_context(&state, id, &headers)
            .await?
            .filter(|context| context.guest.accepted)
            .ok_or_else(|| {
                ApiError::Forbidden(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-you-have-not-joined-this-webxdc-session"),
                )
            })?
            .guest
            .replay_boundary
    };
    let updates = webxdc::updates_after(&state.pool, id, query.after.max(0)).await?;
    let synchronized = webxdc::has_complete_prefix(&state.pool, id, replay_boundary).await?;
    Ok(Json(json!({
        "updates": updates.into_iter().map(|update| json!({
            "serial": update.serial,
            "webxdcUpdate": update.webxdc_update,
        })).collect::<Vec<_>>(),
        "maxSerial": session.last_serial,
        "replayBoundary": replay_boundary,
        "synchronized": synchronized,
        "ended": session.ended(),
    }))
    .into_response())
}

pub async fn send_update(
    State(state): State<AppState>,
    MaybeWebUser(user): MaybeWebUser,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Json(update): Json<Value>,
) -> Result<Response, ApiError> {
    let csrf = headers
        .get("x-csrf-token")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let session = get_session(&state, id).await?;
    let serial = if let Some(user) = &user {
        require_csrf(user, csrf)?;
        protocol::submit_update(&state, &session, &user.current.account, update)
            .await?
            .map(|stored| stored.serial)
    } else {
        let guest = guest_context(&state, id, &headers)
            .await?
            .filter(|context| context.guest.accepted)
            .ok_or_else(|| {
                ApiError::Forbidden(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-you-have-not-joined-this-webxdc-session"),
                )
            })?;
        if guest.csrf != csrf {
            return Err(ApiError::Forbidden(
                crate::web::i18n::Locale::current().plain("web-error-invalid-csrf-token"),
            ));
        }
        Some(
            protocol::submit_guest_update(&state, &session, &guest.guest, update)
                .await?
                .serial,
        )
    };
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({
            "accepted": true,
            "serial": serial,
        })),
    )
        .into_response())
}

/// Same-origin, cookie-authenticated socket; app code only sees its `MessagePort`.
pub async fn realtime(
    State(state): State<AppState>,
    MaybeWebUser(user): MaybeWebUser,
    Path(id): Path<i64>,
    headers: HeaderMap,
    upgrade: axum::extract::ws::WebSocketUpgrade,
) -> Result<Response, ApiError> {
    if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        != Some(format!("https://{}", state.config.domain).as_str())
    {
        return Err(ApiError::Forbidden(
            crate::web::i18n::Locale::current()
                .plain("web-error-cross-origin-realtime-connection-refused"),
        ));
    }
    let session = get_session(&state, id).await?;
    if session.ended() {
        return Err(ApiError::Gone);
    }
    let peer = if let Some(user) = user {
        webxdc::membership(&state.pool, id, user.current.account.id)
            .await?
            .filter(|m| m.accepted)
            .ok_or_else(|| {
                ApiError::Forbidden(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-join-the-session-before-opening-its-channel"),
                )
            })?;
        crate::webxdc_realtime::Peer::Account(user.current.account.id)
    } else {
        let guest = guest_context(&state, id, &headers)
            .await?
            .filter(|g| g.guest.accepted && local_session(&state, &session))
            .ok_or_else(|| {
                ApiError::Forbidden(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-join-the-session-before-opening-its-channel"),
                )
            })?;
        crate::webxdc_realtime::Peer::Guest(guest.guest.id)
    };
    Ok(upgrade
        .max_message_size(crate::webxdc_realtime::MAX_BYTES)
        .max_frame_size(crate::webxdc_realtime::MAX_BYTES)
        .on_upgrade(move |socket| {
            crate::webxdc_realtime::socket(state, session.coordinator_uri, peer, socket)
        }))
}

fn privacy_details(locale: crate::web::i18n::Locale) -> Html {
    html! {
        details.webxdc-details {
            summary { (locale.text("ui-webxdc-app-privacy")) }
            div.webxdc-details__body {
                p { (locale.text("ui-webxdc-apps-can-see-your-name-and-what-you-share-inside")) }
                p { (locale.text("ui-webxdc-browser-isolation-cannot-block-every-external-connection-only-open-apps")) }
                p { (locale.text("ui-webxdc-guest-access-uses-a-browser-cookie-and-lasts-30-days")) }
            }
        }
    }
}
