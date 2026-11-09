//! User and instance storage pages read the same incremental file inventory.
use super::{
    admin::{WebAdmin, admin_shell},
    compose_media::category_label,
    i18n::Locale,
    session::{WebUser, csrf_rejection},
    settings::settings_shell,
};
use crate::{AppState, error::ApiError};
use axum::{
    extract::{Form, Query, State},
    response::{IntoResponse, Redirect, Response},
};
use maud::{Markup, html};
use plamenu_db::role::permission;
use serde::Deserialize;

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Browse {
    owner: Option<i64>,
    category: String,
    sort: String,
    users_sort: String,
    page: u32,
    users_page: u32,
}

const ROWS: u16 = 25;

fn size(bytes: i64) -> String {
    for (unit, name) in [
        (1_i64 << 40, "storage-unit-tib"),
        (1 << 30, "storage-unit-gib"),
        (1 << 20, "storage-unit-mib"),
        (1 << 10, "storage-unit-kib"),
    ] {
        if bytes >= unit {
            return Locale::current().plain_with(
                "storage-size-decimal",
                &[
                    ("whole", (bytes / unit).to_string()),
                    ("fraction", ((bytes % unit) * 10 / unit).to_string()),
                    ("unit", Locale::current().text(name)),
                ]
                .into_iter()
                .collect(),
            );
        }
    }
    Locale::current().plain_with(
        "size-bytes",
        &[("size", bytes.to_string())].into_iter().collect(),
    )
}

impl Browse {
    fn url(&self, base: &str, changes: &[(&str, String)]) -> String {
        let mut params = vec![
            (
                "owner",
                self.owner.map(|id| id.to_string()).unwrap_or_default(),
            ),
            ("category", self.category.clone()),
            ("sort", self.sort.clone()),
            ("users_sort", self.users_sort.clone()),
            ("page", self.page.to_string()),
            ("users_page", self.users_page.to_string()),
        ];
        for (key, value) in changes {
            if let Some((_, prev)) = params.iter_mut().find(|(field, _)| field == key) {
                prev.clone_from(value);
            }
        }
        let mut url = url::form_urlencoded::Serializer::new(String::new());
        for (key, value) in params {
            if !value.is_empty() {
                url.append_pair(key, &value);
            }
        }
        format!("{base}?{}", url.finish())
    }
}

fn pagination(
    q: &Browse,
    base: &str,
    field: &str,
    page: u32,
    more: bool,
    locale: Locale,
) -> Markup {
    html! {
        @if page>0 || more {
            nav.upload-pages aria-label=(locale.text("upload-pages")){
                @if page>0 {a href=(q.url(base,&[(field,(page-1).to_string())])) {(locale.text("lightbox-previous"))}}
                @if more {a href=(q.url(base,&[(field,page.saturating_add(1).to_string())])) {(locale.text("lightbox-next"))}}
            }
        }
    }
}

async fn balance(
    state: &AppState,
    owner: Option<i64>,
    q: &Browse,
    base: &str,
    locale: Locale,
) -> Result<Markup, ApiError> {
    let categories:Vec<(String,i64,i64)>=sqlx::query_as("SELECT category,coalesce(sum(bytes),0)::bigint,
        count(*) FILTER(WHERE bytes IS NULL) FROM storage_files WHERE $1::bigint IS NULL OR owner_id=$1 OR ($1=0 AND owner_id IS NULL)
        GROUP BY category ORDER BY sum(bytes) DESC NULLS LAST,category")
        .bind(owner).fetch_all(&state.pool).await?;
    let total = categories.iter().map(|(_, bytes, _)| bytes).sum::<i64>();
    let unknown = categories.iter().map(|(_, _, n)| n).sum::<i64>();
    let limit:Option<i64>=sqlx::query_scalar("SELECT r.upload_limit_bytes FROM users u JOIN user_roles r ON r.id=u.role_id WHERE u.account_id=$1")
        .bind(owner).fetch_optional(&state.pool).await?.flatten();
    Ok(html! {
        div.storage-summary {
            div {
                @if let Some(cap)=limit {
                    strong {(locale.text_with("upload-used-of", &[("used",size(total)),("limit",size(cap))].into_iter().collect()))}
                    p {(locale.text_with("upload-available",&[("free",size((cap-total).max(0)))].into_iter().collect()))}
                } @else {
                    strong {(locale.text_with("upload-used", &[("used",size(total))].into_iter().collect()))}
                    @if owner.is_some_and(|id|id!=0){p {(locale.text("upload-unlimited"))}}
                }
            }
            @if let Some(cap)=limit {progress value=(total.min(cap)) max=(cap.max(1)) aria-label=(locale.text("upload-usage")) {}}
            small {(locale.text("upload-reserved"))}
            @if unknown>0 {small {(locale.text_with("upload-unmeasured-count", &[("count",unknown)].into_iter().collect()))}}
        }
        @if !categories.is_empty(){
            ul.storage-breakdown {
                @for (category,bytes,_) in categories{
                    li {
                        a href=(q.url(base,&[("category",category.clone()),("page","0".into())])) {(category_label(locale,&category))}
                        span {(size(bytes))}
                        meter min="0" max=(total.max(1)) value=(bytes) aria-label=(category_label(locale,&category)) {}
                    }
                }
            }
        }
    })
}

#[derive(sqlx::FromRow)]
struct FileRow {
    asset: String,
    label: String,
    category: String,
    bytes: Option<i64>,
    owner: Option<String>,
    uploader: Option<String>,
    promoted: bool,
    reusable: bool,
    purpose: String,
}

async fn files(
    locale: crate::web::i18n::Locale,
    state: &AppState,
    owner: Option<i64>,
    q: &Browse,
    base: &str,
    personal: bool,
    csrf: Option<&str>,
) -> Result<Markup, ApiError> {
    let rows: Vec<FileRow> = sqlx::query_as("WITH page AS (SELECT f.* FROM storage_files f
        WHERE ($1::bigint IS NULL OR f.owner_id=$1 OR ($1=0 AND f.owner_id IS NULL) OR ($2 AND f.uploader_id=$1)) AND ($3='' OR f.category=$3)
        ORDER BY CASE WHEN $4='name' THEN lower(f.label) END,
            CASE WHEN $4='small' THEN f.bytes END ASC NULLS LAST, f.bytes DESC NULLS LAST,f.file_key
        LIMIT $5 OFFSET $6)
        SELECT f.asset,f.label,f.category,f.bytes,o.username AS owner,u.username AS uploader,p.asset IS NOT NULL AS promoted,
            (($7 OR $2) AND EXISTS(SELECT 1 FROM upload_library l WHERE l.asset=f.asset)) AS reusable,
            CASE WHEN f.file_key LIKE '%.small.%' OR f.file_key LIKE '%.poster.%' THEN 'upload-preview'
                 WHEN f.file_key LIKE '%.orig' THEN 'upload-original'
                 WHEN f.file_key LIKE '%.draft.hls%' OR f.file_key LIKE '%.draft.progressive%' THEN 'upload-rendition'
                 WHEN f.file_key LIKE '%.draft.storyboard.%' THEN 'upload-storyboard' ELSE '' END AS purpose
        FROM page f LEFT JOIN accounts o ON o.id=f.owner_id LEFT JOIN accounts u ON u.id=f.uploader_id
        LEFT JOIN storage_promotions p ON p.asset=f.asset
        ORDER BY CASE WHEN $4='name' THEN lower(f.label) END,
            CASE WHEN $4='small' THEN f.bytes END ASC NULLS LAST,f.bytes DESC NULLS LAST,f.file_key")
        .bind(owner).bind(personal).bind(&q.category).bind(&q.sort).bind(i64::from(ROWS)+1)
        .bind(i64::from(q.page)*i64::from(ROWS)).bind(csrf.is_some()).fetch_all(&state.pool).await?;
    Ok(html! {
        section.storage-section {
            h3 {(locale.text("upload-type-files"))}
            nav.upload-pages aria-label=(locale.text("upload-file-order")) {
                @for (sort,label) in [("large","upload-large"),("small","upload-small"),("name","upload-name")]{
                    a href=(q.url(base,&[("sort",sort.into()),("page","0".into())])) {(locale.text(label))}
                }
                @if !q.category.is_empty(){a href=(q.url(base,&[("category",String::new()),("page","0".into())])) {(locale.text("upload-clear"))}}
            }
            @if rows.is_empty(){p {(locale.text("upload-no-files"))}}
            @else {
                ul.storage-files {
                    @for file in rows.iter().take(usize::from(ROWS)) {
                        li {
                            div {strong {
                                @if personal && file.reusable {a href=(super::compose_media::file_url(&file.asset,false)) {(&file.label)}}
                                @else {(&file.label)}
                            } small {
                                (category_label(locale,&file.category)) " · " @if !file.purpose.is_empty(){(locale.text(&file.purpose)) " · "}
                                @if file.promoted {(locale.text("upload-shared")) @if let Some(uploader)=&file.uploader {" · " (locale.text_with("upload-credit",&[("user",uploader.as_str())].into_iter().collect()))}}
                                @else if let Some(owner)=&file.owner {"@" (owner)} @else {(locale.text("upload-instance"))}
                            }}
                            span {(file.bytes.map_or_else(||locale.text("upload-unmeasured"),size))}
                            @if let Some(token)=csrf.filter(|_|file.owner.is_some() && !file.promoted && file.reusable) {
                                details {summary {(locale.text("ui-upload-storage-promote"))}
                                    form method="post" action="/web/admin/storage/promote" {
                                        input type="hidden" name="csrf" value=(token);input type="hidden" name="asset" value=(&file.asset);
                                        p {(locale.text("ui-upload-storage-everyone-on-this-instance-will-be-able-to-reuse-this"))}
                                        button type="submit" {(locale.text("ui-upload-storage-add-to-instance-library"))}
                                    }
                                }
                            }
                        }
                    }
                }
            }
            (pagination(q,base,"page",q.page,rows.len()>usize::from(ROWS),locale))
        }
    })
}

pub async fn personal(
    State(state): State<AppState>,
    user: WebUser,
    Query(q): Query<Browse>,
) -> Result<Markup, ApiError> {
    let owner = Some(user.current.account.id);
    let base = "/settings/storage";
    let body = html! {
        (balance(&state,owner,&q,base,user.locale).await?)
        (files(user.locale, &state,owner,&q,base,true,None).await?)
    };
    Ok(settings_shell(
        &user,
        base,
        &user.locale.text("settings-section-storage"),
        &body,
    ))
}

async fn accounts(
    locale: crate::web::i18n::Locale,
    state: &AppState,
    q: &Browse,
) -> Result<Markup, ApiError> {
    let rows:Vec<(i64,String,i64)>=sqlx::query_as("SELECT a.id,a.username,coalesce(b.bytes,0)::bigint
        FROM users u JOIN accounts a ON a.id=u.account_id LEFT JOIN storage_balances b ON b.account_id=a.id
        ORDER BY CASE WHEN $1='name' THEN lower(a.username) END,coalesce(b.bytes,0) DESC,a.id LIMIT $2 OFFSET $3")
        .bind(&q.users_sort).bind(i64::from(ROWS)+1).bind(i64::from(q.users_page)*i64::from(ROWS)).fetch_all(&state.pool).await?;
    let base = "/admin/storage";
    Ok(html! {
        section.storage-section{
            h3 {(locale.text("ui-upload-storage-local-users"))}
            nav.upload-pages aria-label=(locale.text("ui-upload-storage-user-order")) {
                @for (sort,label) in [("large","upload-large"),("name","upload-name")]{
                    a href=(q.url(base,&[("users_sort",sort.into()),("users_page","0".into())])) {(locale.text(label))}
                }
            }
            ul.storage-users{
                @for (id,name,used) in rows.iter().take(usize::from(ROWS)){
                    li {a href=(q.url(base,&[("owner",id.to_string()),("page","0".into()),("category",String::new())])) {"@" (name)} span {(size(*used))}}
                }
            }
            (pagination(q,base,"users_page",q.users_page,rows.len()>usize::from(ROWS),locale))
        }
    })
}

pub async fn admin(
    State(state): State<AppState>,
    admin: WebAdmin,
    Query(q): Query<Browse>,
) -> Result<Response, Response> {
    admin.require_any(&[permission::VIEW_DEVOPS, permission::MANAGE_UPLOADS])?;
    let base = "/admin/storage";
    let user: Option<String> = sqlx::query_scalar(
        "SELECT a.username FROM users u JOIN accounts a ON a.id=u.account_id WHERE a.id=$1",
    )
    .bind(q.owner)
    .fetch_optional(&state.pool)
    .await
    .map_err(|e| ApiError::from(e).into_response())?;
    if q.owner.is_some_and(|id| id != 0) && user.is_none() {
        return Err(ApiError::NotFound.into_response());
    }
    let body = html! {
        @if q.owner.is_some(){
            a href=(base) {(admin.user.locale.text("ui-upload-storage-all-storage"))}
            h3 { @if let Some(name)=user {"@" (name)} @else {(admin.user.locale.text("ui-upload-storage-instance-owned-files"))} }
        } @else {
            a href="/admin/storage?owner=0" {(admin.user.locale.text("ui-upload-storage-instance-owned-files"))}
        }
        (balance(&state,q.owner,&q,base,admin.user.locale).await.map_err(IntoResponse::into_response)?)
        @if q.owner.is_none(){(accounts(admin.user.locale, &state,&q).await.map_err(IntoResponse::into_response)?)}
        (files(admin.user.locale, &state,q.owner,&q,base,false,admin.role.can(permission::MANAGE_UPLOADS).then_some(admin.user.csrf.as_str())).await.map_err(IntoResponse::into_response)?)
    };
    Ok(admin_shell(
        &admin,
        base,
        &admin.user.locale.text("settings-section-storage"),
        &body,
    )
    .into_response())
}

#[derive(Deserialize)]
pub struct Promotion {
    csrf: String,
    asset: String,
}
pub async fn promote(
    State(state): State<AppState>,
    admin: WebAdmin,
    Form(form): Form<Promotion>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_UPLOADS)?;
    if !admin.user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    super::compose_media::promote(&state, admin.user.current.account.id, &form.asset)
        .await
        .map_err(IntoResponse::into_response)?;
    Ok(Redirect::to("/admin/storage").into_response())
}

pub(super) async fn quota_response(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let html = request
        .headers()
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"));
    let response = next.run(request).await;
    let locale = Locale::current();
    if html
        && response
            .extensions()
            .get::<crate::error::UploadLimitResponse>()
            .is_some()
    {
        let title = locale.text("upload-quota");
        let body = html! {section.column.settings {h1 {(&title)} p {(locale.text("upload-quota-body"))}
        a href="/settings/storage" {(locale.text("upload-view-storage"))}}};
        return (
            response.status(),
            super::layout::shell_with_metadata(
                &title,
                None,
                &body,
                &super::layout::PageMeta::default(),
                locale,
            ),
        )
            .into_response();
    }
    response
}
