//! Private bookmark folders. The post action saves first and redirects to
//! the folder controls. JavaScript opens those controls beside the button.

use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use maud::{Markup, html};
use plamenu_db::bookmark::{self, folders};
use serde::Deserialize;

use super::actions::safe_return;
use super::i18n::Locale;
use super::session::{WebUser, csrf_rejection};
use super::{layout, pages, settings, view};
use crate::{actions, error::ApiError, state::AppState};

const MANAGE: &str = "/bookmarks/folders";

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/bookmarks", get(pages::bookmarks))
        .route(MANAGE, get(manage))
        .route("/web/bookmark-folders", post(create))
        .route("/web/bookmark-folders/{id}/rename", post(rename))
        .route("/web/bookmark-folders/{id}/delete", post(delete))
        .route(
            "/web/statuses/{id}/bookmark-folders",
            get(picker).post(save),
        )
        .route("/web/statuses/{id}/bookmark-folders/change", post(change))
        .layer(axum::middleware::map_response(|response: Response| async {
            (
                [
                    (header::CACHE_CONTROL, "private, no-store"),
                    (header::VARY, "Cookie"),
                ],
                response,
            )
        }))
}

fn picker_href(id: &str, back: &str) -> String {
    let query = serde_urlencoded::to_string([("return_to", back)]).unwrap_or_default();
    format!("/web/statuses/{id}/bookmark-folders?{query}")
}

pub(super) fn trigger(
    status: &view::Status<'_>,
    csrf: &str,
    back: &str,
    locale: Locale,
    selected: &str,
) -> Markup {
    let inactive = locale.text("status-action-bookmark");
    let active = locale.text("bookmark-folders-edit");
    let title = if status.bookmarked() {
        &active
    } else {
        &inactive
    };
    html! {
        div.bookmark-control data-bookmark-control {
            form.action-form method="post" action=(format!("/web/statuses/{}/bookmark", status.id())) {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="return_to" value=(picker_href(status.id(), back));
                button.action.is-active[status.bookmarked()] type="submit" data-bookmark-picker=(status.id()) data-folders=(selected)
                    data-active-title=(active) data-inactive-title=(inactive) aria-label=(title) title=(title) {
                    (view::icon("bookmark"))
                }
            }
            div.bookmark-pop hidden
                data-error=(locale.text("status-action-failed")) {}
        }
    }
}

pub(super) fn navigation(
    folders: &[folders::Folder],
    selected: Option<i64>,
    locale: Locale,
) -> Markup {
    html! {
        nav.bookmark-folders__nav aria-label=(locale.text("bookmark-folders-title")) {
            a href="/bookmarks" aria-current=[selected.is_none().then_some("page")] { (locale.text("bookmark-folders-all")) }
            @for folder in folders {
                a href=(format!("/bookmarks?folder={}", folder.id))
                    aria-current=[(selected == Some(folder.id)).then_some("page")] { (folder.name) }
            }
            a href=(MANAGE) { (locale.text("bookmark-folders-manage")) }
        }
    }
}

async fn require_enabled(state: &AppState, user: &WebUser) -> Result<(), ApiError> {
    if pages::settings_for(user, state)
        .await?
        .bookmark_folders_enabled
    {
        Ok(())
    } else {
        Err(ApiError::NotFound)
    }
}

fn name_input(label: &str, name: &str, value: &str, required: bool) -> Markup {
    html! {
        label.settings-field {
            span.settings-field__label { (label) }
            input type="text" name=(name) value=(value) maxlength=(folders::NAME_LIMIT) required[required];
        }
    }
}

fn valid_name(name: &str) -> bool {
    let folded = name.to_lowercase();
    !name.is_empty()
        && name.chars().count() <= folders::NAME_LIMIT
        && !name.chars().any(char::is_control)
        && !Locale::AVAILABLE.iter().any(|tag| {
            Locale::negotiate(Some(tag), None)
                .text("bookmark-folders-all")
                .to_lowercase()
                == folded
        })
}

fn duplicate(err: &plamenu_db::DbError) -> bool {
    matches!(err, plamenu_db::DbError::Sqlx(sqlx::Error::Database(e))
        if e.constraint() == Some("bookmark_folders_name"))
}

async fn manage(State(state): State<AppState>, user: WebUser) -> Result<Markup, ApiError> {
    require_enabled(&state, &user).await?;
    manager(&state, &user, None).await
}

async fn manager(
    state: &AppState,
    user: &WebUser,
    error: Option<&str>,
) -> Result<Markup, ApiError> {
    let folders = folders::list(&state.pool, user.current.account.id, None).await?;
    let locale = user.locale;
    let title = locale.text("bookmark-folders-manage");
    let label = locale.text("bookmark-folders-name");
    let confirm = locale.text("bookmark-folders-delete-confirm");
    let body = html! {
        section.column.bookmark-folders {
            a href="/bookmarks" { (locale.text("bookmark-folders-all")) }
            h1 { (&title) }
            @if let Some(error) = error {
                p.settings__error role="alert" { (locale.text(error)) }
            }
            form.settings-form method="post" action="/web/bookmark-folders" {
                input type="hidden" name="csrf" value=(user.csrf);
                (name_input(&locale.text("bookmark-folders-new"), "name", "", true))
                div.settings-form__actions { button type="submit" { (locale.text("bookmark-folders-create")) } }
            }
            @for folder in folders {
                section.bookmark-folders__item {
                    h2 { a href=(format!("/bookmarks?folder={}", folder.id)) { (&folder.name) } }
                    @let rename = format!("rename-folder-{}", folder.id);
                    form.settings-form id=(&rename) method="post" action=(format!("/web/bookmark-folders/{}/rename", folder.id)) {
                        input type="hidden" name="csrf" value=(user.csrf);
                        (name_input(&label, "name", &folder.name, true))
                    }
                    div.bookmark-folders__actions {
                        button type="submit" form=(rename) { (locale.text("bookmark-folders-rename")) }
                        @let delete = format!("/web/bookmark-folders/{}/delete", folder.id);
                        form method="post" action=(view::CONFIRM_PATH) data-confirm=(&confirm) data-confirm-action=(&delete) {
                            input type="hidden" name="csrf" value=(user.csrf);
                            input type="hidden" name="return_to" value=(MANAGE);
                            (view::confirmation_fields(&delete, Some(&confirm)))
                            button.settings-button--danger type="submit" { (locale.text("bookmark-folders-delete")) }
                        }
                    }
                }
            }
        }
    };
    Ok(layout::shell(&title, Some(user), &body))
}

#[derive(Deserialize)]
struct NameForm {
    csrf: String,
    name: String,
}

async fn create(
    State(state): State<AppState>,
    user: WebUser,
    Form(form): Form<NameForm>,
) -> Result<Response, ApiError> {
    write_name(&state, &user, None, &form).await
}

async fn rename(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(form): Form<NameForm>,
) -> Result<Response, ApiError> {
    write_name(&state, &user, Some(id), &form).await
}

async fn write_name(
    state: &AppState,
    user: &WebUser,
    folder: Option<i64>,
    form: &NameForm,
) -> Result<Response, ApiError> {
    if !user.csrf_ok(&form.csrf) {
        return Ok(csrf_rejection());
    }
    require_enabled(state, user).await?;
    let owner = user.current.account.id;
    let name = form.name.trim();
    let error = if valid_name(name) {
        let result = match folder {
            Some(id) => folders::rename(&state.pool, owner, id, name).await,
            None => folders::create(&state.pool, owner, name)
                .await
                .map(|_| true),
        };
        match result {
            Ok(true) => return Ok(settings::redirect_to(MANAGE)),
            Ok(false) => return Err(ApiError::NotFound),
            Err(e) if duplicate(&e) => "bookmark-folders-duplicate",
            Err(e) => return Err(e.into()),
        }
    } else {
        "bookmark-folders-invalid"
    };
    Ok((
        StatusCode::UNPROCESSABLE_ENTITY,
        manager(state, user, Some(error)).await?,
    )
        .into_response())
}

#[derive(Deserialize)]
struct DeleteForm {
    csrf: String,
}

async fn delete(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Form(form): Form<DeleteForm>,
) -> Result<Response, ApiError> {
    if !user.csrf_ok(&form.csrf) {
        return Ok(csrf_rejection());
    }
    require_enabled(&state, &user).await?;
    if !folders::delete(&state.pool, user.current.account.id, id).await? {
        return Err(ApiError::NotFound);
    }
    Ok(settings::redirect_to(MANAGE))
}

#[derive(Deserialize)]
struct PickerQuery {
    return_to: Option<String>,
    #[serde(default)]
    fragment: bool,
}

async fn picker(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    Query(query): Query<PickerQuery>,
) -> Result<Markup, ApiError> {
    require_enabled(&state, &user).await?;
    actions::bookmark_target(&state, &user.current.account, id).await?;
    let back = safe_return(query.return_to.as_deref(), "/bookmarks");
    let owner = user.current.account.id;
    let saved = !bookmark::bookmarked_of(&state.pool, owner, &[id])
        .await?
        .is_empty();
    let locale = user.locale;
    let title = locale.text("bookmark-folders-title");
    let panel = if saved {
        let choices = folders::list(&state.pool, owner, Some(id)).await?;
        panel(
            &format!("/web/statuses/{id}"),
            &user.csrf,
            &back,
            locale,
            &choices,
            query.fragment,
        )
    } else {
        // A directly opened or stale picker URL is read-only until submitted.
        html! {
            form method="post" action=(format!("/web/statuses/{id}/bookmark")) {
                (action_fields(&user.csrf, &picker_href(&id.to_string(), &back)))
                button type="submit" { (locale.text("status-action-bookmark")) }
            }
        }
    };
    Ok(if query.fragment {
        panel
    } else {
        layout::shell(
            &title,
            Some(&user),
            &html! { section.column { h1 { (&title) } (panel) } },
        )
    })
}

pub(super) async fn directory<'a>(
    state: &AppState,
    user: &'a WebUser,
) -> Result<&'a [folders::Folder], ApiError> {
    let list = user
        .bookmark_folders
        .get_or_try_init(|| folders::list(&state.pool, user.current.account.id, None))
        .await?;
    Ok(list)
}

pub(super) fn template(user: &WebUser) -> Markup {
    html! {
        @if let Some(folders) = user.bookmark_folders.get() {
            template data-bookmark-template {
                (panel("", &user.csrf, "", user.locale, folders, true))
            }
        }
    }
}

fn panel(
    base: &str,
    csrf: &str,
    back: &str,
    locale: Locale,
    choices: &[folders::Folder],
    fragment: bool,
) -> Markup {
    let change = format!("{base}/bookmark-folders/change");
    html! {
        section.bookmark-picker data-bookmark-panel aria-label=(locale.text("bookmark-folders-title")) {
            p.status__menu-label.bookmark-picker__all { (view::icon("check")) (locale.text("bookmark-folders-all")) }
            div data-bookmark-choices {
                @for folder in choices {
                    (folder_choice(&change, csrf, back, folder))
                }
            }
            form.bookmark-picker__new method="post" action=(&change) data-bookmark-new {
                (action_fields(csrf, back))
                input type="text" name="new_name" required maxlength=(folders::NAME_LIMIT)
                    aria-label=(locale.text("bookmark-folders-new")) placeholder=(locale.text("bookmark-folders-new"));
                button type="submit" title=(locale.text("bookmark-folders-create"))
                    aria-label=(locale.text("bookmark-folders-create")) { "+" }
            }
            div.bookmark-picker__footer {
                @if !fragment {
                    a.status__menu-item href=(back) { (locale.text("common-back")) }
                }
                form.status__menu-form method="post" action=(format!("{base}/unbookmark")) data-bookmark-remove {
                    (action_fields(csrf, back))
                    button.status__menu-item type="submit" { (locale.text("status-action-unbookmark")) }
                }
            }
        }
    }
}

fn action_fields(csrf: &str, back: &str) -> Markup {
    html! {
        input type="hidden" name="csrf" value=(csrf);
        input type="hidden" name="return_to" value=(back);
    }
}

fn folder_choice(action: &str, csrf: &str, back: &str, folder: &folders::Folder) -> Markup {
    html! {
        form.status__menu-form method="post" action=(action) data-bookmark-choice {
            (action_fields(csrf, back))
            input type="hidden" name="folder" value=(folder.id);
            input type="hidden" name="selected" value=(!folder.selected);
            button.status__menu-item type="submit" aria-pressed=(folder.selected) {
                (view::icon("check")) (folder.name)
            }
        }
    }
}

#[derive(Deserialize)]
struct ChangeForm {
    csrf: String,
    return_to: Option<String>,
    folder: Option<i64>,
    selected: Option<bool>,
    new_name: Option<String>,
}

async fn change(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<ChangeForm>,
) -> Result<Response, ApiError> {
    if !user.csrf_ok(&form.csrf) {
        return Ok(csrf_rejection());
    }
    require_enabled(&state, &user).await?;
    actions::bookmark_target(&state, &user.current.account, id).await?;
    let back = safe_return(form.return_to.as_deref(), "/bookmarks");
    let name = form.new_name.as_deref().map(str::trim);
    let edit = match (name, form.folder, form.selected) {
        (Some(n), None, None) if valid_name(n) => folders::Change::Create(n),
        (None, Some(folder), Some(selected)) => folders::Change::Membership { folder, selected },
        _ => {
            return Ok(picker_error(
                &user,
                id,
                &back,
                &headers,
                "bookmark-folders-invalid",
            ));
        }
    };
    let folder = match folders::change(&state.pool, user.current.account.id, id, edit).await {
        Ok(Some(folder)) => folder,
        Ok(None) => return Err(ApiError::NotFound),
        Err(e) if duplicate(&e) => {
            return Ok(picker_error(
                &user,
                id,
                &back,
                &headers,
                "bookmark-folders-duplicate",
            ));
        }
        Err(e) => return Err(e.into()),
    };
    if headers
        .get("x-requested-with")
        .is_some_and(|v| v == "fetch")
    {
        if let Some(name) = name {
            return Ok(folder_choice(
                &format!("/web/statuses/{id}/bookmark-folders/change"),
                &user.csrf,
                &back,
                &folders::Folder {
                    id: folder,
                    name: name.to_owned(),
                    selected: true,
                },
            )
            .into_response());
        }
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    Ok(settings::redirect_to(&picker_href(&id.to_string(), &back)))
}

// Keep accepting forms served before immediate folder selection was introduced.
async fn save(
    State(state): State<AppState>,
    user: WebUser,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, ApiError> {
    let field = |name| settings::field(&fields, name);
    if !user.csrf_ok(field("csrf").unwrap_or_default()) {
        return Ok(csrf_rejection());
    }
    require_enabled(&state, &user).await?;
    actions::bookmark_target(&state, &user.current.account, id).await?;
    let selected = fields
        .iter()
        .filter(|(key, _)| key == "folder")
        .map(|(_, value)| value.parse::<i64>().map_err(|_| ApiError::NotFound))
        .collect::<Result<Vec<_>, _>>()?;
    let name = field("new_name").map(str::trim).filter(|v| !v.is_empty());
    let back = safe_return(field("return_to"), "/bookmarks");
    let enhanced = headers
        .get("x-requested-with")
        .is_some_and(|v| v == "fetch");
    let error = if name.is_some_and(|n| !valid_name(n)) {
        "bookmark-folders-invalid"
    } else {
        match folders::save(&state.pool, user.current.account.id, id, selected, name).await {
            Ok(true) if enhanced => return Ok(StatusCode::NO_CONTENT.into_response()),
            Ok(true) => return Ok(settings::redirect_to(&back)),
            Ok(false) => return Err(ApiError::NotFound),
            Err(e) if duplicate(&e) => "bookmark-folders-duplicate",
            Err(e) => return Err(e.into()),
        }
    };
    Ok(picker_error(&user, id, &back, &headers, error))
}

fn picker_error(user: &WebUser, id: i64, back: &str, headers: &HeaderMap, error: &str) -> Response {
    let message = user.locale.text(error);
    if headers
        .get("x-requested-with")
        .is_some_and(|v| v == "fetch")
    {
        return (StatusCode::UNPROCESSABLE_ENTITY, message).into_response();
    }
    let title = user.locale.text("bookmark-folders-title");
    let body = html! { section.column {
        h1 { (&title) }
        p.settings__error role="alert" { (message) }
        a href=(picker_href(&id.to_string(), back)) { (user.locale.text("common-back")) }
    } };
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        layout::shell(&title, Some(user), &body),
    )
        .into_response()
}
