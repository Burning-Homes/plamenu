//! The picker and its submit handler resolve the same authorized library item.
//! Publications keep independent keys and accessibility metadata.
use super::i18n::Locale;
use super::session::{WebUser, csrf_rejection};
use crate::{AppState, error::ApiError};
use axum::{
    Json,
    extract::{Form, Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use maud::{Markup, html};
use plamenu_db::{id, media};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;

pub(super) const PAGE: u16 = 24;
const PICKER_CATEGORIES: &[&str] = &[
    "Images",
    "GIFs",
    "Videos",
    "Live video",
    "Audio",
    "Music",
    "Custom emoji",
    "Profile images",
    "Artwork",
    "Webxdc",
    "Gateway",
    "Files",
];

pub(super) fn category_label(locale: Locale, category: &str) -> String {
    let key = match category {
        "Images" => "upload-type-images",
        "GIFs" => "upload-type-gifs",
        "Videos" => "upload-type-videos",
        "Live video" => "upload-type-live-video",
        "Audio" => "upload-type-audio",
        "Music" => "upload-type-music",
        "Custom emoji" => "upload-type-custom-emoji",
        "Profile images" => "upload-type-profile-images",
        "Artwork" => "upload-type-artwork",
        "Webxdc" => "upload-type-webxdc",
        "Gateway" => "upload-type-gateway",
        "Files" => "upload-type-files",
        "Downloads" => "upload-type-downloads",
        "Exports" => "upload-type-exports",
        "Captions" => "upload-type-captions",
        "Site images" => "upload-type-site-images",
        "Remote cache" => "upload-type-remote-cache",
        "Video mirrors" => "upload-type-video-mirrors",
        _ => return category.to_owned(),
    };
    locale.text(key)
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Filters {
    pub(super) q: String,
    pub(super) category: String,
    pub(super) scope: String,
    pub(super) sort: String,
    pub(super) offset: u32,
}

#[derive(sqlx::FromRow)]
pub(super) struct Item {
    pub asset: String,
    pub uploader_id: Option<i64>,
    pub shared: bool,
    pub title: String,
    pub category: String,
    kind: String,
    content_type: String,
    main_file: Option<String>,
    small_file: Option<String>,
    attributes: Value,
}

async fn lookup(state: &AppState, account: i64, asset: &str) -> Result<Item, ApiError> {
    sqlx::query_as(
        "SELECT * FROM upload_library WHERE asset=$1 AND (uploader_id=$2 OR shared OR (category='Webxdc' AND EXISTS(SELECT 1 FROM webxdc_apps a JOIN webxdc_app_versions v ON v.app_id=a.id WHERE a.owner_account_id=$2 AND asset='xdc:'||v.digest_multibase)))
        ORDER BY shared DESC,sort_id DESC LIMIT 1",
    )
    .bind(asset)
    .bind(account)
    .fetch_optional(&state.pool)
    .await?
    .ok_or(ApiError::NotFound)
}

pub(super) fn file_url(asset: &str, preview: bool) -> String {
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("asset", asset)
        .append_pair("preview", if preview { "true" } else { "false" })
        .finish();
    format!("/uploads/file?{query}")
}

pub async fn choices(state: &AppState, owner: i64) -> Result<Vec<Value>, ApiError> {
    search(state, owner, &Filters::default()).await
}

pub(super) async fn search(
    state: &AppState,
    owner: i64,
    filters: &Filters,
) -> Result<Vec<Value>, ApiError> {
    #[derive(sqlx::FromRow)]
    struct Match {
        asset: String,
        title: String,
        category: String,
        kind: String,
        description: Option<String>,
        preview: bool,
        shared: bool,
        favorite: bool,
    }
    let rows: Vec<Match> = sqlx::query_as(
        "WITH owned AS (
            SELECT src.*, (src.uploader_id=$1 OR (src.category='Webxdc' AND EXISTS(
                SELECT 1 FROM webxdc_apps a JOIN webxdc_app_versions v ON v.app_id=a.id
                WHERE a.owner_account_id=$1 AND src.asset='xdc:'||v.digest_multibase
            ))) AS mine
            FROM upload_library src
        ), available AS (
        SELECT DISTINCT ON(l.asset) l.asset,l.title,l.category,l.kind,l.description,
            l.small_file IS NOT NULL OR l.kind='image' OR l.content_type LIKE 'image/%' OR (l.category='Webxdc' AND EXISTS(
                SELECT 1 FROM webxdc_package_files f WHERE f.digest_multibase=substring(l.asset from 5)
                AND f.path IN ('icon.png','icon.jpg'))) AS preview,l.shared,l.sort_id,l.mine
        FROM owned l WHERE l.mine OR l.shared ORDER BY l.asset,l.shared DESC,l.sort_id DESC
    ) SELECT a.asset,a.title,a.category,a.kind,a.description,a.preview,a.shared,coalesce(m.favorite,false) AS favorite
        FROM available a LEFT JOIN upload_library_marks m ON m.account_id=$1 AND m.asset=a.asset
        WHERE ($2='' OR strpos(lower(a.title||' '||coalesce(a.description,'')),lower($2))>0)
        AND ($3='' OR a.category=$3) AND ($4<>'mine' OR a.mine)
        AND ($4<>'instance' OR a.shared) AND ($4<>'favorites' OR m.favorite)
        ORDER BY CASE WHEN $5='recent' THEN m.last_used END DESC NULLS LAST,
            CASE WHEN $5='name' THEN lower(a.title) END,a.sort_id DESC,a.asset
        LIMIT $6 OFFSET $7")
    .bind(owner)
    .bind(filters.q.trim())
    .bind(&filters.category)
    .bind(&filters.scope)
    .bind(if filters.sort.is_empty() { "recent" } else { &filters.sort })
    .bind(i64::from(PAGE) + 1)
    .bind(i64::from(filters.offset))
    .fetch_all(&state.pool)
    .await?;
    Ok(rows.into_iter().map(|item| {
        json!({
            "key": item.asset, "name": item.title, "category": item.category,
            "shared": item.shared, "favorite": item.favorite,
            "preview": item.preview.then(|| file_url(&item.asset, true)),
            "media": { "type": item.kind, "url": file_url(&item.asset, false), "description": item.description },
        })
    }).collect())
}

pub async fn results(
    State(state): State<AppState>,
    user: WebUser,
    Query(filters): Query<Filters>,
) -> Result<Markup, ApiError> {
    Ok(cards(
        &search(&state, user.current.account.id, &filters).await?,
        user.locale,
    ))
}

fn cards(items: &[Value], locale: Locale) -> Markup {
    html! {
        @for item in items.iter().take(usize::from(PAGE)) {
            @let key=item["key"].as_str().unwrap_or_default();
            @let name=item["name"].as_str().unwrap_or_default();
            div.upload-card data-asset=(key) {
                label {
                    input type="checkbox" name="reuse_media[]" value=(key) data-existing-media=(item["media"].to_string());
                    span.upload-card__preview {
                        @if let Some(src)=item["preview"].as_str(){img loading="lazy" src=(src) alt="";}
                        @else if matches!(item["media"]["type"].as_str(),Some("video"|"gifv")){
                            video preload="metadata" muted playsinline src=(item["media"]["url"].as_str().unwrap_or_default()) {}
                        }
                        @else {(super::view::icon(if item["media"]["type"]=="audio" {"music"}else{"apps"}))}
                    }
                    span.upload-card__name {(name)}
                }
                @if item["media"]["type"]=="audio"{
                    audio controls preload="none" aria-label=(name) src=(item["media"]["url"].as_str().unwrap_or_default()) {}
                }
                small {(category_label(locale,item["category"].as_str().unwrap_or("Files"))) @if item["shared"]==true {" · " (locale.text("upload-instance"))}}
                button.upload-star type="submit" name=(if item["favorite"]==true {"unfavorite_upload"} else {"favorite_upload"}) value=(key) formnovalidate data-upload-favorite=(key)
                    aria-label=(locale.text_with("upload-favorite",&[("name",name)].into_iter().collect())) aria-pressed=(item["favorite"]==true) {(super::view::icon("favourite"))}
            }
        }
        @if items.is_empty() {p {(locale.text("upload-none"))}}
        @if items.len()>usize::from(PAGE) {
            div.upload-pager {
                button.button.button--quiet type="submit" formnovalidate name="op" value="more_uploads" data-upload-more {(locale.text("upload-more"))}
            }
        }
    }
}

pub(super) fn picker(items: &[Value], filters: &Filters, open: bool, locale: Locale) -> Markup {
    html! {
        details.compose__existing data-upload-library data-offset=(filters.offset) open[open] {
            summary {(locale.text("compose-use-existing"))}
            div.upload-filters data-upload-controls {
                input type="hidden" name="library_offset" value=(filters.offset);
                input type="search" aria-label=(locale.text("upload-search")) placeholder=(locale.text("upload-search")) name="library_q" value=(&filters.q) data-upload-filter="q";
                select aria-label=(locale.text("upload-library")) name="library_scope" data-upload-filter="scope" {
                    option value="" {(locale.text("upload-all"))} option value="mine" selected[filters.scope=="mine"] {(locale.text("upload-mine"))}
                    option value="favorites" selected[filters.scope=="favorites"] {(locale.text("upload-favorites"))} option value="instance" selected[filters.scope=="instance"] {(locale.text("upload-instance"))}
                }
                select aria-label=(locale.text("upload-type")) name="library_category" data-upload-filter="category" {
                    option value="" {(locale.text("upload-all-types"))}
                    @for &category in PICKER_CATEGORIES{
                        option value=(category) selected[filters.category==category] {(category_label(locale,category))}
                    }
                }
                select aria-label=(locale.text("upload-sort")) name="library_sort" data-upload-filter="sort" {
                    option value="recent" {(locale.text("upload-recent"))} option value="new" selected[filters.sort=="new"] {(locale.text("upload-new"))} option value="name" selected[filters.sort=="name"] {(locale.text("upload-name"))}
                }
            }
            noscript {button name="op" value="search_uploads" type="submit" formnovalidate {(locale.text("upload-search"))}
                @if filters.offset>0 {button type="submit" formnovalidate name="op" value="previous_uploads" {(locale.text("lightbox-previous"))}}
            }
            div.upload-selection.compose__existing-list data-upload-selection {}
            div.compose__existing-list data-upload-results {(cards(items,locale))}
            p role="status" data-upload-status
                data-loading=(locale.plain("discovery-page-loading")) data-load-error=(locale.plain("upload-load-error"))
                data-saved=(locale.plain("upload-saved")) data-removed=(locale.plain("upload-removed"))
                data-favorite-error=(locale.plain("upload-favorite-error")) {}
        }
    }
}

#[derive(Deserialize)]
pub struct Mark {
    asset: String,
    csrf: String,
    favorite: bool,
}
pub async fn favorite(
    State(state): State<AppState>,
    user: WebUser,
    Form(form): Form<Mark>,
) -> Result<Response, ApiError> {
    if !user.csrf_ok(&form.csrf) {
        return Ok(csrf_rejection());
    }
    set_favorite(&state, user.current.account.id, &form.asset, form.favorite).await?;
    Ok(Json(json!({"favorite":form.favorite})).into_response())
}

pub(super) async fn set_favorite(
    state: &AppState,
    owner: i64,
    asset: &str,
    favorite: bool,
) -> Result<(), ApiError> {
    lookup(state, owner, asset).await?;
    sqlx::query(
        "INSERT INTO upload_library_marks(account_id,asset,favorite) VALUES($1,$2,$3)
        ON CONFLICT(account_id,asset) DO UPDATE SET favorite=excluded.favorite",
    )
    .bind(owner)
    .bind(asset)
    .bind(favorite)
    .execute(&state.pool)
    .await?;
    Ok(())
}

#[derive(Deserialize)]
pub struct FileQuery {
    asset: String,
    #[serde(default)]
    preview: bool,
}
pub async fn file(
    State(state): State<AppState>,
    user: WebUser,
    headers: HeaderMap,
    Query(query): Query<FileQuery>,
) -> Result<Response, ApiError> {
    let item = lookup(&state, user.current.account.id, &query.asset).await?;
    if !query.preview
        && !item.shared
        && item.category == "Music"
        && let Some(track) = item.asset.strip_prefix("track:")
    {
        return Ok(
            axum::response::Redirect::to(&format!("/music/assets/{track}/stream")).into_response(),
        );
    }
    let key = if query.preview {
        item.small_file.as_ref().or(item
            .main_file
            .as_ref()
            .filter(|_| item.kind == "image" || item.content_type.starts_with("image/")))
    } else {
        item.main_file.as_ref()
    };
    if let Some(key) = key {
        // Only serve recognized passive media inline. Private music and draft
        // keys never leave the server; the session check applies to each range.
        let mime = crate::media_processing::content_type_for(key);
        let mut res = crate::routes::media::stream_stored_file(
            &state,
            key,
            mime,
            "private, no-store",
            &headers,
        )
        .await?;
        res.headers_mut()
            .insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
        return Ok(res);
    }
    if let Some(digest) = item.asset.strip_prefix("xdc:") {
        if query.preview {
            let (mime,bytes):(String,Vec<u8>)=sqlx::query_as("SELECT CASE path WHEN 'icon.png' THEN 'image/png' ELSE 'image/jpeg' END,bytes FROM webxdc_package_files
                WHERE digest_multibase=$1 AND path IN ('icon.png','icon.jpg') ORDER BY path DESC LIMIT 1")
                .bind(digest).fetch_optional(&state.pool).await?.ok_or(ApiError::NotFound)?;
            return Ok((
                [
                    (header::CONTENT_TYPE, mime.as_str()),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                    (header::CACHE_CONTROL, "private, no-store"),
                ],
                bytes,
            )
                .into_response());
        }
        let bundle = package(&state, digest).await?;
        return Ok((
            [
                (header::CONTENT_TYPE, "application/webxdc+zip"),
                (header::CONTENT_DISPOSITION, "attachment; filename=app.xdc"),
                (header::CACHE_CONTROL, "private, no-store"),
            ],
            bundle,
        )
            .into_response());
    }
    Err(ApiError::NotFound)
}
async fn package(state: &AppState, digest: &str) -> Result<Vec<u8>, ApiError> {
    sqlx::query_scalar("SELECT bundle_bytes FROM webxdc_packages WHERE digest_multibase=$1")
        .bind(digest)
        .fetch_optional(&state.pool)
        .await?
        .ok_or(ApiError::NotFound)
}

async fn copy_file(state: &AppState, source: &str, target: &str) -> Result<(i64, bool), ApiError> {
    let io = |e| ApiError::Internal(Box::new(e));
    if let Some(bytes) = state.media.link_file(source, target).await.map_err(io)? {
        return Ok((i64::try_from(bytes).unwrap_or(i64::MAX), true));
    }
    let mut opened = state.media.open(source).await.map_err(io)?;
    let temporary = tempfile::NamedTempFile::new().map_err(io)?;
    let mut output = tokio::fs::File::from_std(temporary.reopen().map_err(io)?);
    let copied = tokio::io::copy(&mut opened.reader, &mut output)
        .await
        .map_err(io)?;
    output.flush().await.map_err(io)?;
    state
        .media
        .put_file(target, temporary.path())
        .await
        .map_err(io)?;
    Ok((i64::try_from(copied).unwrap_or(i64::MAX), false))
}

struct Copies {
    main: String,
    small: Option<String>,
    bytes: i64,
    small_bytes: Option<i64>,
    main_link: bool,
    small_link: bool,
}
impl Copies {
    async fn discard(&self, state: &AppState) {
        let _ = state.media.delete(&self.main).await;
        if let Some(small) = &self.small {
            let _ = state.media.delete(small).await;
        }
    }
}

impl Item {
    async fn record_links(
        &self,
        conn: &mut sqlx::PgConnection,
        copies: &Copies,
        uploader: Option<i64>,
    ) -> Result<(), sqlx::Error> {
        for (source, target, linked) in [
            (
                self.main_file.as_deref(),
                Some(copies.main.as_str()),
                copies.main_link,
            ),
            (
                self.small_file.as_deref(),
                copies.small.as_deref(),
                copies.small_link,
            ),
        ] {
            if let Some(target) = target {
                sqlx::query("INSERT INTO storage_links(alias,physical_key,asset,uploader_id,category)
                    VALUES($1,CASE WHEN $2 THEN coalesce((SELECT physical_key FROM storage_links WHERE alias=$3),$3) ELSE $1 END,
                    $4,$5,$6)").bind(target).bind(linked).bind(source).bind(&self.asset)
                    .bind(if linked { self.uploader_id } else { uploader }).bind(&self.category).execute(&mut *conn).await?;
            }
        }
        Ok(())
    }

    async fn copy(&self, state: &AppState, stem: &str) -> Result<Copies, ApiError> {
        let ext = |key: &str| {
            key.rsplit_once('.')
                .map_or("bin", |(_, ext)| ext)
                .to_owned()
        };
        let main = format!(
            "{stem}.{}",
            self.main_file
                .as_deref()
                .map_or_else(|| "xdc".to_owned(), ext)
        );
        let small = self
            .small_file
            .as_ref()
            .map(|key| format!("{stem}.small.{}", ext(key)));
        let mut copies = Copies {
            main,
            small,
            bytes: 0,
            small_bytes: None,
            main_link: false,
            small_link: false,
        };
        let result: Result<(), ApiError> = async {
            (copies.bytes, copies.main_link) = if let Some(key) = &self.main_file {
                copy_file(state, key, &copies.main).await?
            } else {
                let bytes = package(
                    state,
                    self.asset.strip_prefix("xdc:").ok_or(ApiError::NotFound)?,
                )
                .await?;
                let size = i64::try_from(bytes.len()).unwrap_or(i64::MAX);
                state
                    .media
                    .put(&copies.main, bytes)
                    .await
                    .map_err(|e| ApiError::Internal(Box::new(e)))?;
                (size, false)
            };
            if let Some((source, target)) = self.small_file.as_ref().zip(copies.small.as_ref()) {
                let (bytes, linked) = copy_file(state, source, target).await?;
                copies.small_bytes = Some(bytes);
                copies.small_link = linked;
            }
            Ok(())
        }
        .await;
        if let Err(e) = result {
            copies.discard(state).await;
            return Err(e);
        }
        Ok(copies)
    }
}

pub async fn reuse(state: &AppState, owner: i64, key: &str) -> Result<i64, ApiError> {
    let item = lookup(state, owner, key).await?;
    if !item.shared
        && item.category == "Music"
        && let Some(track) = key.strip_prefix("track:")
    {
        let track_id = track.parse().map_err(|_| ApiError::NotFound)?;
        crate::music_local::playback::prepare_publication(state, owner, track_id).await?;
    }
    let media_id = id::next();
    let mut tx = state.pool.begin().await?;
    let copied = item
        .copy(state, &crate::media_processing::storage_stem(media_id))
        .await?;
    let result = attach_copy(&mut tx, owner, &item, &copied, media_id).await;
    if let Err(error) = result {
        copied.discard(state).await;
        return Err(error);
    }
    tx.commit().await?;
    Ok(media_id)
}

async fn attach_copy(
    tx: &mut sqlx::PgConnection,
    owner: i64,
    item: &Item,
    copied: &Copies,
    media_id: i64,
) -> Result<i64, ApiError> {
    let key = &item.asset;
    let a = &item.attributes;
    let dimension = |key: &str| a[key].as_i64().and_then(|n| i32::try_from(n).ok());
    let mut input = media::NewLocalMedia::new(owner, media_id, &copied.main, &item.content_type);
    if item.content_type == "application/octet-stream" && item.kind == "image" {
        input.content_type = crate::media_processing::content_type_for(&copied.main);
    }
    input.kind = &item.kind;
    input.description = a["description"].as_str();
    input.width = dimension("width");
    input.height = dimension("height");
    input.duration = a["duration"].as_f64();
    input.bitrate = a["bitrate"].as_i64();
    input.frame_rate = a["frame_rate"].as_str();
    input.blurhash = a["blurhash"].as_str();
    input.focus = a["focus_x"].as_f64().zip(a["focus_y"].as_f64());
    if let (Some(file_name), Some(width), Some(height)) = (
        copied.small.as_deref(),
        dimension("small_width"),
        dimension("small_height"),
    ) {
        input.small = Some(media::SmallStyle {
            file_name,
            width,
            height,
        });
    }
    item.record_links(
        tx,
        copied,
        if item.shared {
            item.uploader_id
        } else {
            Some(owner)
        },
    )
    .await?;
    media::create_local(&mut *tx, input).await?;
    media::set_file_sizes(&mut *tx, media_id, copied.bytes, copied.small_bytes).await?;
    sqlx::query(
        "UPDATE media_attachments SET reused_from=$2,transcript=$3,caption_vtt=$4,decorative=$5,
            audio_described=$6,visuals_conveyed_in_audio=$7,small_file_name=$8 WHERE id=$1",
    )
    .bind(media_id)
    .bind(key)
    .bind(a["transcript"].as_str())
    .bind(a["caption_vtt"].as_str())
    .bind(a["decorative"] == true)
    .bind(a["audio_described"] == true)
    .bind(a["visuals_conveyed_in_audio"] == true)
    .bind(copied.small.as_deref())
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO upload_library_marks(account_id,asset,last_used) VALUES($1,$2,now())
            ON CONFLICT(account_id,asset) DO UPDATE SET last_used=excluded.last_used",
    )
    .bind(owner)
    .bind(key)
    .execute(&mut *tx)
    .await?;
    Ok(media_id)
}

/// Publish a snapshot. Replacing an avatar, revising a track or deleting the
/// original post cannot change what the moderator chose to share.
pub(super) async fn promote(state: &AppState, staff: i64, key: &str) -> Result<(), ApiError> {
    // Preserve native catalog behavior, including shortcode aliases and app
    // version history, regardless of which admin page initiated promotion.
    if let Some(id) = key
        .strip_prefix("emoji:")
        .and_then(|s| s.parse::<i64>().ok())
        && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM custom_emojis WHERE id=$1 AND domain IS NULL AND NOT disabled AND NOT retired)")
            .bind(id).fetch_one(&state.pool).await?
    {
        return promote_emoji(state, id).await;
    }
    if let Some(digest)=key.strip_prefix("xdc:") && let Some(app)=sqlx::query_scalar::<_,i64>(
        "SELECT a.id FROM webxdc_apps a JOIN webxdc_app_versions v ON v.app_id=a.id WHERE
        a.owner_account_id IS NOT NULL AND v.current AND v.digest_multibase=$1 ORDER BY a.id LIMIT 1"
    ).bind(digest).fetch_optional(&state.pool).await?{
        plamenu_db::webxdc::promote_personal_version(&state.pool,app,staff,Some(digest)).await?;
        return Ok(());
    }
    let mut tx = state.pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(21902,hashtext($1))")
        .bind(key)
        .execute(&mut *tx)
        .await?;
    let item: Item = sqlx::query_as(
        "SELECT * FROM upload_library WHERE asset=$1 ORDER BY shared DESC,sort_id DESC LIMIT 1",
    )
    .bind(key)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if item.shared {
        return Ok(());
    }
    let sponsored: bool = sqlx::query_scalar("SELECT storage_sponsor($1,$2)")
        .bind(key)
        .bind(staff)
        .fetch_one(&mut *tx)
        .await?;
    if !sponsored {
        return Err(ApiError::Conflict(
            crate::web::i18n::Locale::current()
                .plain("web-error-this-upload-changed-refresh-storage-and-try-again"),
        ));
    }
    if item.main_file.is_none()
        && let Some(digest) = key.strip_prefix("xdc:")
    {
        let app = id::next();
        sqlx::query(
            "INSERT INTO webxdc_apps(id,name,visibility,source_kind,created_by_account_id)
            VALUES($1,$2,'instance','promotion',$3)",
        )
        .bind(app)
        .bind(&item.title)
        .bind(staff)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO webxdc_app_versions(id,app_id,digest_multibase,filename,manifest_name,created_by_account_id)
            VALUES($1,$2,$3,'app.xdc',$4,$5)").bind(id::next()).bind(app).bind(digest).bind(&item.title).bind(staff).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(());
    }
    let sort = id::next();
    let title = if key.starts_with("media:") || key.starts_with("replay:") {
        item.attributes["description"]
            .as_str()
            .filter(|text| !text.is_empty())
            .unwrap_or(&item.content_type)
    } else {
        &item.title
    };
    let copied = item.copy(state, &format!("shared-{sort}")).await?;
    let result=async {
        item.record_links(&mut tx,&copied,item.uploader_id).await?;
        sqlx::query(
            "INSERT INTO instance_uploads(asset,uploader_id,title,category,kind,content_type,attributes,
                main_file,small_file,main_bytes,small_bytes,sort_id)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)"
        )
        .bind(key)
        .bind(item.uploader_id)
        .bind(title)
        .bind(&item.category)
        .bind(&item.kind)
        .bind(&item.content_type)
        .bind(&item.attributes)
        .bind(&copied.main)
        .bind(&copied.small)
        .bind(copied.bytes)
        .bind(copied.small_bytes)
        .bind(sort)
        .execute(&mut *tx).await
    }.await;
    if let Err(error) = result {
        copied.discard(state).await;
        return Err(error.into());
    }
    // If the connection drops during commit, leave the immutable files for
    // reconciliation. The transaction may already have published the snapshot.
    tx.commit().await?;
    Ok(())
}

async fn promote_emoji(state: &AppState, id: i64) -> Result<(), ApiError> {
    use plamenu_db::custom_emoji::{self, PromoteOutcome};
    let emoji = custom_emoji::find_managed_by_id(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if emoji.domain.is_some() || emoji.disabled || emoji.retired {
        return Err(ApiError::NotFound);
    }
    if emoji.owner_account_id.is_none() {
        return Ok(());
    }
    match custom_emoji::promote_personal(
        &state.pool,
        id,
        &emoji.shortcode,
        emoji.category.as_deref(),
    )
    .await?
    {
        PromoteOutcome::Promoted(_) | PromoteOutcome::AlreadyPromoted(_) => Ok(()),
        PromoteOutcome::ShortcodeTaken => Err(ApiError::Conflict(
            crate::web::i18n::Locale::current()
                .plain("web-error-that-shortcode-is-in-use-choose-a-new-shortcode"),
        )),
        PromoteOutcome::NotPersonal => Err(ApiError::NotFound),
    }
}
