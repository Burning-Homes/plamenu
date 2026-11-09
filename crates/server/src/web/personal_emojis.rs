//! Personal custom emoji management for the built-in web client.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Form, Multipart, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use maud::{Markup, html};
use plamenu_db::custom_emoji::{self, ManagedCustomEmoji, PersonalCreateOutcome};
use plamenu_db::role::permission;
use plamenu_db::{account, poll, reaction, status};
use serde::Deserialize;
use serde_json::{Value, json};

use super::session::{WebUser, csrf_rejection};
use super::view;
use crate::AppState;
use crate::media_processing::validate_emoji_image;

#[derive(Debug, Default, Deserialize)]
pub struct IndexQuery {
    saved: Option<String>,
    error: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct BorrowQuery {
    error: Option<String>,
}

/// Authenticated catalog used by the built-in composer and reaction pickers.
/// The public Mastodon-compatible endpoint intentionally remains the
/// instance-wide catalog until an interoperable personal-emoji API exists.
pub async fn catalog(
    State(state): State<AppState>,
    user: WebUser,
) -> Result<Json<Value>, Response> {
    let listed = custom_emoji::listed_for_account(&state.pool, user.current.account.id)
        .await
        .map_err(api_err)?;
    let entities: Vec<Value> = listed
        .iter()
        .map(|(emoji, personal)| {
            let mut entity = crate::emoji::custom_emoji_json(&state.config.domain, emoji, false);
            entity["_personal"] = json!(personal);
            entity
        })
        .collect();
    Ok(Json(json!(entities)))
}

fn error_message(code: Option<&str>) -> Option<&'static str> {
    match code {
        Some("permission") => Some("emoji-error-your-role-does-not-allow-uploading"),
        Some("limit") => Some("emoji-error-personal-limit"),
        Some("shortcode") => Some("emoji-error-that-shortcode-is-already-used-by"),
        Some("origin") => Some("emoji-error-that-emoji-is-already-in-your"),
        Some("immutable") => Some("emoji-error-borrowed-emoji-cannot-be-renamed-or"),
        Some("missing") => Some("emoji-error-that-custom-emoji-no-longer-exists"),
        Some("invalid-shortcode") => Some("emoji-error-shortcode-format"),
        Some("borrow") => Some("emoji-error-the-custom-emoji-could-not-be"),
        _ => None,
    }
}

pub async fn index(
    State(state): State<AppState>,
    user: WebUser,
    Query(query): Query<IndexQuery>,
) -> Result<Markup, Response> {
    let emojis = custom_emoji::list_personal(&state.pool, user.current.account.id)
        .await
        .map_err(api_err)?;
    let promoted:Vec<(String,String)>=sqlx::query_as("SELECT e.shortcode,e.image_file_name FROM storage_promotions p
        JOIN custom_emojis e ON p.asset='emoji:'||e.id WHERE p.uploader_id=$1 AND e.image_file_name IS NOT NULL
        ORDER BY e.shortcode").bind(user.current.account.id).fetch_all(&state.pool).await.map_err(|e|api_err(e.into()))?;
    let emoji_settings = custom_emoji::settings(&state.pool).await.map_err(api_err)?;
    let limit = emoji_settings.personal_limit;
    let can_add = user.can(permission::UPLOAD_CUSTOM_EMOJIS);
    let body = html! {
        div.settings-stack {
            @if query.saved.is_some() {
                p.settings__saved role="status" { (user.locale.text("ui-personal-emojis-custom-emoji-saved")) }
            }
            @if let Some(message) = error_message(query.error.as_deref()) {
                p.settings__error role="alert" { (user.locale.text(message)) }
            }
            p.custom-emoji__lead {
                (user.locale.text("ui-personal-emojis-personal-emoji-appear-before-server-emoji-in-composers-and-reaction")) " "
                @if limit == 0 { (user.locale.text("ui-personal-emojis-this-server-has-no-personal-emoji-limit")) }
                @else { (emojis.len()) " " (user.locale.text("ui-personal-emojis-of")) " " (limit) " " (user.locale.text("ui-personal-emojis-slots-used")) }
            }
            @if can_add {
                form.settings-form method="post" action="/web/settings/custom-emojis" enctype="multipart/form-data" {
                    input type="hidden" name="csrf" value=(&user.csrf);
                    fieldset.settings-form__group {
                        legend { (user.locale.text("ui-personal-emojis-upload-a-custom-emoji")) }
                        label.settings-field {
                            span.settings-field__label { (user.locale.text("ui-personal-emojis-shortcode")) }
                            span.settings-field__hint { (user.locale.text("ui-personal-emojis-use-2-128-letters-numbers-or-underscores")) }
                            input type="text" name="shortcode" pattern="[A-Za-z0-9_]{2,128}" required;
                        }
                        label.settings-field {
                            span.settings-field__label { (user.locale.text("ui-personal-emojis-category")) }
                            span.settings-field__hint { (user.locale.text("ui-personal-emojis-optional-this-groups-the-emoji-in-your-picker")) }
                            input type="text" name="category" maxlength="100" placeholder=(user.locale.text("ui-personal-emojis-uncategorized"));
                        }
                        label.settings-field {
                            span.settings-field__label { (user.locale.text("ui-personal-emojis-image")) }
                            span.settings-field__hint {
                                (user.locale.text("ui-personal-emojis-png-gif-or-webp-up-to")) " " (emoji_settings.max_file_size_kb) " " (user.locale.text("ui-personal-emojis-kib"))
                            }
                            input type="file" name="image" accept="image/png,image/gif,image/webp" required;
                        }
                        div.settings-form__actions {
                            button type="submit" { (user.locale.text("ui-personal-emojis-upload")) }
                        }
                    }
                }
            } @else {
                p.settings__error { (user.locale.text("ui-personal-emojis-your-role-cannot-add-new-personal-emoji-you-can-still")) }
            }
            section.settings-stack__item.custom-emoji__collection {
                h3.settings-subhead { (user.locale.text("ui-personal-emojis-your-custom-emoji")) }
                @if emojis.is_empty() && promoted.is_empty() { p.empty { (user.locale.text("ui-personal-emojis-you-have-no-personal-custom-emoji")) } }
                @for emoji in &emojis { (personal_row(&state, &user, emoji)) }
                @for (shortcode,image) in &promoted{
                    article.admin-record.admin-emoji {div.admin-emoji__identity{
                        img.admin-emoji__preview src=(format!("/media/{image}")) alt="";
                        strong {":" (shortcode) ":"} span.admin-badge {(user.locale.text("upload-shared"))}
                    }}
                }
            }
        }
    };
    Ok(super::settings::settings_shell(
        &user,
        "/settings/custom-emojis",
        &user.locale.text("ui-personal-emojis-custom-emoji"),
        &body,
    ))
}

fn personal_row(state: &AppState, user: &WebUser, emoji: &ManagedCustomEmoji) -> Markup {
    let image = crate::emoji::client_image_url(&state.config.domain, &emoji.as_emoji(), false);
    let edit_form_id = format!("personal-emoji-edit-{}", emoji.id);
    html! {
        article.admin-record.admin-emoji {
            div.admin-record__head {
                div.admin-emoji__identity {
                    img.admin-emoji__preview src=(image) alt=(format!(":{}:", emoji.shortcode));
                    div {
                        strong { ":" (emoji.shortcode) ":" }
                        @if emoji.borrowed { span.admin-badge { (user.locale.text("ui-personal-emojis-borrowed")) } }
                        @if emoji.borrowed {
                            @if let Some(category) = &emoji.category {
                                span.admin-table__sub { (category) }
                            }
                        }
                    }
                }
            }
            @if emoji.borrowed {
                p.admin-record__stats { (user.locale.text("ui-personal-emojis-borrowed-emoji-keep-their-original-name-and-category")) }
            } @else {
                form.admin-emoji__moderation id=(&edit_form_id) method="post" action=(format!("/web/settings/custom-emojis/{}/update", emoji.id)) {
                    input type="hidden" name="csrf" value=(&user.csrf);
                    label.admin-emoji__field {
                        span { (user.locale.text("ui-personal-emojis-shortcode")) }
                        input type="text" name="shortcode" value=(&emoji.shortcode) pattern="[A-Za-z0-9_]{2,128}" required;
                    }
                    label.admin-emoji__field {
                        span { (user.locale.text("ui-personal-emojis-category")) }
                        input type="text" name="category" value=(emoji.category.as_deref().unwrap_or("")) maxlength="100" placeholder=(user.locale.text("ui-personal-emojis-uncategorized"));
                    }
                }
            }
            div.admin-actions.admin-emoji__actions {
                @if !emoji.borrowed {
                    button type="submit" form=(&edit_form_id) { (user.locale.text("ui-personal-emojis-save")) }
                }
                @let delete_action = format!("/web/settings/custom-emojis/{}/delete", emoji.id);
                @let delete_message = user.locale.text("confirm-personal-emojis");
                form.settings-inline-form method="post" action=(view::CONFIRM_PATH)
                    data-confirm=(delete_message) data-confirm-action=(&delete_action) {
                    input type="hidden" name="csrf" value=(&user.csrf);
                    input type="hidden" name="return_to" value="/settings/custom-emojis";
                    (view::confirmation_fields(&delete_action, Some(&delete_message)))
                    button.admin-danger type="submit" { (user.locale.text("ui-personal-emojis-delete")) }
                }
            }
        }
    }
}

pub async fn create(
    State(state): State<AppState>,
    user: WebUser,
    mut multipart: Multipart,
) -> Result<Response, Response> {
    require_add(&user)?;
    let mut csrf = String::new();
    let mut shortcode = String::new();
    let mut category = String::new();
    let mut image = Vec::new();
    while let Some(field) = multipart.next_field().await.map_err(|e| {
        bad_request(crate::web::i18n::Locale::current().plain_with(
            "web-error-the-upload-form-could-not-be-read-e",
            &[("e", (e).to_string())].into_iter().collect(),
        ))
    })? {
        match field.name().unwrap_or_default() {
            "csrf" => csrf = field.text().await.unwrap_or_default(),
            "shortcode" => shortcode = field.text().await.unwrap_or_default(),
            "category" => category = field.text().await.unwrap_or_default(),
            "image" => {
                image = field
                    .bytes()
                    .await
                    .map_err(|e| {
                        bad_request(crate::web::i18n::Locale::current().plain_with(
                            "web-error-the-image-upload-was-interrupted-e",
                            &[("e", (e).to_string())].into_iter().collect(),
                        ))
                    })?
                    .to_vec();
            }
            _ => {}
        }
    }
    if !user.csrf_ok(&csrf) {
        return Err(csrf_rejection());
    }
    let shortcode = shortcode.trim();
    if !plamenu_ap::emoji::is_valid_shortcode(shortcode, plamenu_ap::emoji::MAX_SHORTCODE_LEN) {
        return Ok(redirect("error=invalid-shortcode"));
    }
    if image.is_empty() {
        return Err(bad_request(
            user.locale
                .text("ui-personal-emojis-choose-an-image-to-upload"),
        ));
    }
    let max_bytes = custom_emoji::settings(&state.pool)
        .await
        .map_err(api_err)?
        .max_file_size_bytes();
    let (content_type, extension) = validate_emoji_image(&image, max_bytes).map_err(|e| {
        bad_request(crate::web::i18n::Locale::current().plain_with(
            "web-error-the-emoji-image-was-rejected-e",
            &[("e", (e).to_string())].into_iter().collect(),
        ))
    })?;
    let file_name = format!("{}.{}", plamenu_db::id::next(), extension);
    let size = i64::try_from(image.len()).unwrap_or(i64::MAX);
    state.media.put(&file_name, image).await.map_err(|e| {
        bad_request(crate::web::i18n::Locale::current().plain_with(
            "web-error-the-emoji-image-could-not-be-stored-e",
            &[("e", (e).to_string())].into_iter().collect(),
        ))
    })?;
    let category = clean_category(&category);
    let result = match custom_emoji::create_personal_upload(
        &state.pool,
        user.current.account.id,
        shortcode,
        &file_name,
        content_type,
        size,
        category.as_deref(),
    )
    .await
    {
        Ok(result) => result,
        Err(error) => {
            let _ = state.media.delete(&file_name).await;
            if matches!(error, plamenu_db::DbError::UploadLimit) {
                return Err(api_err(error));
            }
            return Err(bad_request(crate::web::i18n::Locale::current().plain_with(
                "web-error-the-personal-emoji-could-not-be-recorded-error",
                &[("error", (error).to_string())].into_iter().collect(),
            )));
        }
    };
    finish_create(&state, &file_name, result).await
}

#[derive(Deserialize)]
pub struct UpdateForm {
    csrf: String,
    shortcode: String,
    category: String,
}

pub async fn update(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(form): Form<UpdateForm>,
) -> Result<Response, Response> {
    if !user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    let shortcode = form.shortcode.trim();
    if !plamenu_ap::emoji::is_valid_shortcode(shortcode, plamenu_ap::emoji::MAX_SHORTCODE_LEN) {
        return Ok(redirect("error=invalid-shortcode"));
    }
    let Some(existing) = custom_emoji::find_managed_by_id(&state.pool, id)
        .await
        .map_err(api_err)?
        .filter(|e| e.owner_account_id == Some(user.current.account.id) && !e.retired)
    else {
        return Ok(redirect("error=missing"));
    };
    if existing.borrowed {
        return Ok(redirect("error=immutable"));
    }
    if custom_emoji::list_personal(&state.pool, user.current.account.id)
        .await
        .map_err(api_err)?
        .iter()
        .any(|e| e.id != id && e.shortcode == shortcode)
    {
        return Ok(redirect("error=shortcode"));
    }
    custom_emoji::update_personal(
        &state.pool,
        user.current.account.id,
        id,
        shortcode,
        clean_category(&form.category).as_deref(),
    )
    .await
    .map_err(api_err)?;
    Ok(redirect("saved=1"))
}

#[derive(Deserialize)]
pub struct CsrfForm {
    csrf: String,
}

#[derive(Deserialize)]
pub struct BorrowForm {
    csrf: String,
    #[serde(default)]
    return_to: Option<String>,
}

pub async fn delete(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, Response> {
    if !user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    let retired = custom_emoji::retire_personal(&state.pool, user.current.account.id, id)
        .await
        .map_err(api_err)?;
    Ok(redirect(if retired { "saved=1" } else { "error=missing" }))
}

pub async fn borrow(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(form): Form<BorrowForm>,
) -> Result<Response, Response> {
    let back = borrow_return(form.return_to.as_deref());
    let fail = |message: String| borrow_error(back.as_deref(), &message);
    let detail = |key, error: String| {
        fail(
            user.locale
                .plain_with(key, &[("detail", error)].into_iter().collect()),
        )
    };
    if !user.can(permission::UPLOAD_CUSTOM_EMOJIS) {
        return Err(fail(
            user.locale
                .plain("emoji-borrow-your-role-does-not-allow-uploading"),
        ));
    }
    if !user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    let source = custom_emoji::find_managed_by_id(&state.pool, id)
        .await
        .map_err(|e| {
            detail(
                "emoji-borrow-the-source-emoji-could-not-be-checked-e",
                e.to_string(),
            )
        })?
        .filter(|e| !e.disabled && !e.retired)
        .ok_or_else(|| {
            fail(
                user.locale
                    .plain("emoji-borrow-that-source-emoji-is-no-longer"),
            )
        })?;
    let bytes = borrow_bytes(&state, &source, user.locale, back.as_deref()).await?;
    let max_bytes = custom_emoji::settings(&state.pool)
        .await
        .map_err(|e| {
            detail(
                "emoji-borrow-the-custom-emoji-file-limit-could-not-be-checked-e",
                e.to_string(),
            )
        })?
        .max_file_size_bytes();
    let (content_type, extension) = validate_emoji_image(&bytes, max_bytes).map_err(|e| {
        detail(
            "emoji-borrow-the-borrowed-emoji-image-was-rejected-e",
            e.to_string(),
        )
    })?;
    let file_name = format!("{}.{}", plamenu_db::id::next(), extension);
    let size = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
    state.media.put(&file_name, bytes).await.map_err(|e| {
        detail(
            "emoji-borrow-the-borrowed-emoji-image-could-not-be-stored-e",
            e.to_string(),
        )
    })?;
    let result = match custom_emoji::create_personal_borrow(
        &state.pool,
        user.current.account.id,
        &source,
        &file_name,
        content_type,
        size,
    )
    .await
    {
        Ok(result) => result,
        Err(error) => {
            let _ = state.media.delete(&file_name).await;
            if matches!(error, plamenu_db::DbError::UploadLimit) {
                return Err(api_err(error));
            }
            return Err(detail(
                "emoji-borrow-the-borrowed-emoji-could-not-be-recorded-error",
                error.to_string(),
            ));
        }
    };
    finish_create(&state, &file_name, result).await
}

async fn borrow_bytes(
    state: &AppState,
    source: &ManagedCustomEmoji,
    locale: crate::web::i18n::Locale,
    back: Option<&str>,
) -> Result<Vec<u8>, Response> {
    let fail = |message: String| borrow_error(back, &message);
    let detail = |key, error: String| {
        fail(locale.plain_with(key, &[("detail", error)].into_iter().collect()))
    };
    let bytes = if let Some(domain) = source.domain.as_deref() {
        // A remote row's local file is only a display-cache rendition and may
        // have been transcoded (for example, to AVIF). Borrow the canonical
        // asset advertised by its origin instead of copying that derivative.
        let url = source.image_remote_url.as_deref().ok_or_else(|| {
            fail(locale.plain("emoji-borrow-the-source-server-did-not-advertise"))
        })?;
        if plamenu_db::instance_policy::domain_rejects_media(&state.pool, domain)
            .await
            .map_err(|e| {
                detail(
                    "emoji-borrow-the-server-media-policy-could-not-be-checked-e",
                    e.to_string(),
                )
            })?
        {
            return Err(fail(locale.plain_with(
                "emoji-borrow-images-from-domain-are-blocked-by-this-server-s-media",
                &[("domain", domain.to_string())].into_iter().collect(),
            )));
        }
        state
            .federation
            .fetch_media(url)
            .await
            .map_err(|e| {
                detail(
                    "emoji-borrow-the-source-server-s-emoji-image-could-not-be-downloaded",
                    e.to_string(),
                )
            })?
            .bytes
    } else if let Some(file) = &source.image_file_name {
        state.media.get(file).await.map_err(|e| {
            detail(
                "emoji-borrow-the-source-emoji-image-could-not-be-read-e",
                e.to_string(),
            )
        })?
    } else {
        return Err(fail(
            locale.plain("emoji-borrow-the-source-emoji-has-no-usable"),
        ));
    };
    Ok(bytes)
}

pub async fn borrow_account(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Query(query): Query<BorrowQuery>,
) -> Result<Markup, Response> {
    require_add(&user)?;
    let source = account::find_by_id(&state.pool, id)
        .await
        .map_err(api_err)?
        .ok_or_else(|| {
            bad_request(
                crate::web::i18n::Locale::current()
                    .plain("web-error-that-account-no-longer-exists"),
            )
        })?;
    let text = crate::entities::account_emojifiable_text(&source);
    let codes = crate::emoji::shortcodes_of(&[&text]);
    let emojis = if let Some(domain) = source.domain.as_deref() {
        custom_emoji::lookup(&state.pool, &codes, Some(domain))
            .await
            .map_err(api_err)?
    } else {
        custom_emoji::lookup_local_for_account(&state.pool, source.id, &codes)
            .await
            .map_err(api_err)?
    };
    borrow_page(
        &state,
        &user,
        &user
            .locale
            .text("ui-personal-emojis-emoji-used-on-this-profile"),
        &format!("/settings/custom-emojis/borrow/account/{id}"),
        query.error.as_deref(),
        emojis,
    )
    .await
}

pub async fn borrow_status(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Query(query): Query<BorrowQuery>,
) -> Result<Markup, Response> {
    require_add(&user)?;
    let mut item = status::find_by_id(&state.pool, id)
        .await
        .map_err(api_err)?
        .ok_or_else(|| {
            bad_request(
                crate::web::i18n::Locale::current().plain("web-error-that-post-no-longer-exists"),
            )
        })?;
    if let Some(target) = item.reblog_of_id {
        item = status::find_by_id(&state.pool, target)
            .await
            .map_err(api_err)?
            .ok_or_else(|| {
                bad_request(
                    crate::web::i18n::Locale::current()
                        .plain("web-error-the-boosted-post-no-longer-exists"),
                )
            })?;
    }
    let author = account::find_by_id(&state.pool, item.account_id)
        .await
        .map_err(api_err)?
        .ok_or_else(|| {
            bad_request(
                crate::web::i18n::Locale::current()
                    .plain("web-error-the-post-s-author-no-longer-exists"),
            )
        })?;
    let found_poll = poll::find_by_status(&state.pool, item.id)
        .await
        .map_err(api_err)?;
    let mut text = vec![item.content.as_str(), item.spoiler_text.as_str()];
    if let Some(found_poll) = &found_poll {
        text.extend(found_poll.options.iter().map(String::as_str));
    }
    let codes = crate::emoji::shortcodes_of(&text);
    let mut emojis = if let Some(domain) = author.domain.as_deref() {
        custom_emoji::lookup(&state.pool, &codes, Some(domain))
            .await
            .map_err(api_err)?
    } else {
        custom_emoji::lookup_local_for_account(&state.pool, author.id, &codes)
            .await
            .map_err(api_err)?
    };
    let groups = reaction::for_statuses(&state.pool, &[item.id])
        .await
        .map_err(api_err)?
        .remove(&item.id)
        .unwrap_or_default();
    let urls: Vec<String> = groups
        .iter()
        .filter_map(|r| r.custom_emoji_url.clone())
        .collect();
    let reaction_ids: Vec<i64> = groups.iter().filter_map(|r| r.custom_emoji_id).collect();
    for managed in custom_emoji::find_managed_by_ids(&state.pool, &reaction_ids)
        .await
        .map_err(api_err)?
    {
        let emoji = managed.as_emoji();
        if !emojis.iter().any(|existing| existing.id == emoji.id) {
            emojis.push(emoji);
        }
    }
    for emoji in custom_emoji::find_by_remote_image_urls(&state.pool, &urls)
        .await
        .map_err(api_err)?
    {
        if !emojis.iter().any(|e| e.id == emoji.id) {
            emojis.push(emoji);
        }
    }
    borrow_page(
        &state,
        &user,
        &user
            .locale
            .text("ui-personal-emojis-emoji-used-in-this-post"),
        &format!("/settings/custom-emojis/borrow/status/{id}"),
        query.error.as_deref(),
        emojis,
    )
    .await
}

async fn borrow_page(
    state: &AppState,
    user: &WebUser,
    title: &str,
    current: &str,
    error: Option<&str>,
    emojis: Vec<plamenu_db::custom_emoji::CustomEmoji>,
) -> Result<Markup, Response> {
    let ids: Vec<i64> = emojis.iter().map(|e| e.id).collect();
    let mut positions = HashMap::new();
    for (position, id) in ids.iter().enumerate() {
        positions.entry(*id).or_insert(position);
    }
    let mut managed = custom_emoji::find_managed_by_ids(&state.pool, &ids)
        .await
        .map_err(api_err)?;
    managed.retain(|emoji| !emoji.disabled && !emoji.retired);
    managed.sort_by_key(|emoji| positions.get(&emoji.id).copied().unwrap_or(usize::MAX));
    let mut origins = HashSet::new();
    managed.retain(|emoji| origins.insert(emoji.origin_id));
    let body = html! {
        div.settings-stack {
            (super::settings::error_flash(error))
            p.custom-emoji__lead { (user.locale.text("ui-personal-emojis-borrow-custom-emoji-to-add-immutable-copies-to-your-collection")) }
            @if managed.is_empty() { p.empty { (user.locale.text("ui-personal-emojis-no-custom-emoji-are-available-from-this-source")) } }
            @if !managed.is_empty() {
                section.settings-stack__item.custom-emoji__candidates {
                    @for emoji in &managed {
                        article.admin-record.admin-emoji {
                        div.admin-record__head {
                            div.admin-emoji__identity {
                                img.admin-emoji__preview src=(crate::emoji::client_image_url(&state.config.domain, &emoji.as_emoji(), false)) alt=(format!(":{}:", emoji.shortcode));
                                div {
                                    strong { ":" (&emoji.shortcode) ":" }
                                    @if let Some(category) = &emoji.category {
                                        span.admin-table__sub { (category) }
                                    }
                                }
                            }
                            form.settings-inline-form method="post" action=(format!("/web/settings/custom-emojis/{}/borrow", emoji.id)) {
                                input type="hidden" name="csrf" value=(&user.csrf);
                                input type="hidden" name="return_to" value=(current);
                                button type="submit" { (user.locale.text("ui-personal-emojis-borrow")) }
                            }
                        }
                    }
                }
            }
        }
        }
    };
    Ok(super::settings::settings_shell(
        user,
        "/settings/custom-emojis",
        title,
        &body,
    ))
}

async fn finish_create(
    state: &AppState,
    file_name: &str,
    outcome: PersonalCreateOutcome,
) -> Result<Response, Response> {
    let destination = match outcome {
        PersonalCreateOutcome::Created(_) => "saved=1",
        PersonalCreateOutcome::LimitReached => "error=limit",
        PersonalCreateOutcome::ShortcodeTaken => "error=shortcode",
        PersonalCreateOutcome::OriginAlreadyOwned => "error=origin",
    };
    if !matches!(outcome, PersonalCreateOutcome::Created(_))
        && let Err(error) = state.media.delete(file_name).await
    {
        tracing::warn!(%error, %file_name, "failed to clean rejected personal emoji upload");
    }
    Ok(redirect(destination))
}

fn clean_category(raw: &str) -> Option<String> {
    let value = raw.trim();
    (!value.is_empty()).then(|| value.chars().take(100).collect())
}

fn require_add(user: &WebUser) -> Result<(), Response> {
    if user.can(permission::UPLOAD_CUSTOM_EMOJIS) {
        Ok(())
    } else {
        Err((
            StatusCode::FORBIDDEN,
            user.locale.text(
                "ui-personal-emojis-your-role-does-not-allow-uploading-or-borrowing-custom-emoji",
            ),
        )
            .into_response())
    }
}

fn redirect(query: &str) -> Response {
    (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, format!("/settings/custom-emojis?{query}"))],
    )
        .into_response()
}

/// Only the two pages that render borrow failures are valid return targets.
/// This keeps the form from becoming an open redirect or injecting a flash on
/// an unrelated local page when a client tampers with the hidden field.
fn borrow_return(path: Option<&str>) -> Option<String> {
    let path = path?;
    let id = path
        .strip_prefix("/settings/custom-emojis/borrow/account/")
        .or_else(|| path.strip_prefix("/settings/custom-emojis/borrow/status/"))?;
    id.parse::<i64>().ok().map(|_| path.to_owned())
}

fn borrow_error(return_to: Option<&str>, message: &str) -> Response {
    let Some(base) = return_to else {
        return redirect("error=borrow");
    };
    let query = serde_urlencoded::to_string([("error", message)]).unwrap_or_default();
    (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, format!("{base}?{query}"))],
    )
        .into_response()
}

fn bad_request(message: String) -> Response {
    (StatusCode::BAD_REQUEST, message).into_response()
}
fn api_err(error: plamenu_db::DbError) -> Response {
    crate::error::ApiError::from(error).into_response()
}
