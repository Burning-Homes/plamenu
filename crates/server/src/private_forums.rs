//! Members-only discussions. A private thread has no ordinary status, mention,
//! attachment, boost, preview, search index entry, streaming event or author
//! fan-out. The forum is the sole distributor. Its accepted follow edges are
//! checked at read time and again before a delivery (including retries).

use crate::{AppState, entities::account_uri, error::ApiError};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, Uri, header},
    response::{IntoResponse, Response},
};
use plamenu_ap::{
    activity::{attributed_to_id, id_of, one_or_many},
    text,
};
use plamenu_db::{
    DbError,
    account::{self, Account},
    group, id, job,
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub fn no_store() -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, no-store"),
    );
    headers
}

/// Register a known private actor. Visibility can never be downgraded by a refresh.
pub async fn register<'e, E: sqlx::PgExecutor<'e>>(
    db: E,
    group: i64,
    uri: &str,
) -> Result<(), DbError> {
    // Never index a third-party collection supplied by a remote actor.
    let followers = format!("{uri}/followers");
    sqlx::query("INSERT INTO private_forums(group_id,uri,followers_uri) VALUES($1,$2,$3) ON CONFLICT(group_id) DO NOTHING")
        .bind(group).bind(uri).bind(followers).execute(db).await?;
    Ok(())
}
pub async fn is_private<'e, E: sqlx::PgExecutor<'e>>(db: E, group: i64) -> Result<bool, DbError> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM private_forums WHERE group_id=$1)")
            .bind(group)
            .fetch_one(db)
            .await?,
    )
}

pub async fn member(state: &AppState, group_id: i64, viewer: i64) -> Result<bool, ApiError> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM follows f JOIN accounts a ON a.id=f.account_id
        JOIN accounts g ON g.id=f.target_account_id
        WHERE f.target_account_id=$1 AND f.account_id=$2 AND NOT f.pending AND a.deleted_at IS NULL
        AND a.suspended_at IS NULL AND g.deleted_at IS NULL AND g.suspended_at IS NULL)",
    )
    .bind(group_id)
    .bind(viewer)
    .fetch_one(&state.pool)
    .await?
        && crate::instance_policy::account_id_visible(&state.pool, group_id).await?
        && crate::instance_policy::account_id_visible(&state.pool, viewer).await?
        && !plamenu_db::block::exists(&state.pool, group_id, viewer).await?
        && group::affiliation_of(&state.pool, group_id, viewer).await?
            != Some(group::Affiliation::Outcast))
}

async fn server_member(pool: &PgPool, group: i64, host: &str) -> Result<bool, ApiError> {
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM follows f JOIN accounts a ON a.id=f.account_id
        WHERE f.target_account_id=$1 AND NOT f.pending AND a.domain=$2 AND a.deleted_at IS NULL AND a.suspended_at IS NULL)")
        .bind(group).bind(host).fetch_one(pool).await?)
}

fn addresses(obj: &Value) -> impl Iterator<Item = &str> {
    ["to", "cc", "audience", "bto", "bcc"]
        .into_iter()
        .flat_map(|k| one_or_many(obj.get(k)))
        .filter_map(id_of)
}

async fn addressed(pool: &PgPool, obj: &Value) -> Result<Option<i64>, ApiError> {
    let refs: Vec<_> = addresses(obj).take(1025).collect();
    if refs.is_empty() {
        return Ok(None);
    }
    if refs.len() > 1024 {
        return Err(ApiError::NotFound);
    }
    Ok(sqlx::query_scalar(
        "SELECT group_id FROM private_forums WHERE uri=ANY($1) OR followers_uri=ANY($1) LIMIT 1",
    )
    .bind(&refs)
    .fetch_optional(pool)
    .await?)
}

/// Applies also to dereferences, history imports, quotations and updates that
/// do not pass through the signed inbox dispatch.
pub async fn guard_general_ingest(state: &AppState, obj: &Value) -> Result<(), ApiError> {
    if addressed(&state.pool, obj).await?.is_some()
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM private_forum_posts WHERE uri=$1 OR uri=$2)",
        )
        .bind(id_of(obj))
        .bind(id_of(&obj["inReplyTo"]))
        .fetch_one(&state.pool)
        .await?
    {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

fn origin(uri: &str) -> Option<url::Origin> {
    let url = url::Url::parse(uri).ok()?;
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none())
        .then(|| url.origin())
}

fn confined(value: &Value, forum: &str, reply_author: Option<&str>) -> bool {
    let followers = format!("{forum}/followers");
    let mut addressed = false;
    for key in ["to", "cc", "audience", "bto", "bcc"] {
        for entry in one_or_many(value.get(key)) {
            match id_of(entry) {
                Some(u) if u == forum || u == followers => addressed |= key == "to" || key == "cc",
                Some(u) if key == "cc" && Some(u) == reply_author => {}
                _ => return false,
            }
        }
    }
    addressed
}

fn activity_uri(state: &AppState, group: i64) -> String {
    format!(
        "https://{}/private-groups/{group}/activities/{}",
        state.config.domain,
        id::next()
    )
}

async fn publish(
    state: &AppState,
    tx: &mut PgConnection,
    forum: &Account,
    author: &Account,
    inner: &Value,
) -> Result<(), ApiError> {
    let uri = account_uri(&state.config.domain, forum);
    let followers = format!("{uri}/followers");
    if forum.is_local() {
        // A submitting member already has the object. Sending its own Create
        // back to its inbox fails on Lemmy. Other members still get the relay.
        let targets: Vec<(String, String)> = sqlx::query_as(
            "SELECT DISTINCT a.uri, a.inbox_url FROM follows f JOIN accounts a ON f.account_id=a.id
             WHERE f.target_account_id=$1 AND a.id<>$2 AND NOT f.pending
               AND a.domain IS NOT NULL AND a.uri IS NOT NULL AND a.inbox_url IS NOT NULL
               AND a.suspended_at IS NULL AND a.deleted_at IS NULL",
        )
        .bind(forum.id)
        .bind(author.id)
        .fetch_all(&mut *tx)
        .await?;
        let inboxes: Vec<String> = targets
            .into_iter()
            .filter_map(|(actor, inbox)| {
                (origin(&actor).is_some() && origin(&actor) == origin(&inbox)).then_some(inbox)
            })
            .collect();
        let wrapper = json!({"@context":"https://www.w3.org/ns/activitystreams","id":activity_uri(state,forum.id),
            "type":"Announce","actor":uri,"to":[uri,followers],"cc":[],"audience":uri,"object":inner});
        job::enqueue_many_tx(&mut *tx, forum.id, &inboxes, &wrapper).await?;
    } else {
        if origin(&uri).is_none() || origin(&uri) != origin(&forum.inbox_url) {
            return Err(ApiError::NotFound);
        }
        job::enqueue_tx(&mut *tx, author.id, &forum.inbox_url, inner).await?;
    }
    Ok(())
}

/// Do not let an old job send to a removed member or a replaced inbox.
pub async fn deliverable(state: &AppState, job: &job::DeliveryJob) -> Result<bool, DbError> {
    let Some(path) = id_of(&job.activity)
        .and_then(|u| u.strip_prefix(&format!("https://{}/private-groups/", state.config.domain)))
    else {
        return Ok(true);
    };
    let Some(group) = path.split('/').next().and_then(|v| v.parse::<i64>().ok()) else {
        return Ok(false);
    };
    let Some(sender) = job.account_id else {
        return Ok(false);
    };
    let inner = if job.activity["type"] == "Announce" {
        &job.activity["object"]
    } else {
        &job.activity
    };
    if matches!(inner["type"].as_str(), Some("Create" | "Update"))
        && inner["object"]["type"] != "Group"
    {
        let current = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM private_forum_posts p JOIN accounts a ON a.id=p.author_id
             WHERE p.group_id=$1 AND p.uri=$2 AND NOT p.removed AND a.deleted_at IS NULL
               AND a.suspended_at IS NULL AND p.object=$3)",
        )
        .bind(group)
        .bind(id_of(&inner["object"]))
        .bind(&inner["object"])
        .fetch_one(&state.pool)
        .await?;
        if !current {
            return Ok(false);
        }
    }
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM private_forums p JOIN accounts g ON g.id=p.group_id
      JOIN follows f ON f.target_account_id=g.id JOIN accounts a ON a.id=f.account_id
      WHERE p.group_id=$1 AND NOT f.pending AND g.deleted_at IS NULL AND g.suspended_at IS NULL
      AND a.deleted_at IS NULL AND a.suspended_at IS NULL
      AND ((g.domain IS NULL AND g.id=$2 AND a.inbox_url=$3 AND a.domain IS NOT NULL)
       OR (g.domain IS NOT NULL AND a.id=$2 AND g.inbox_url=$3)))",
    )
    .bind(group)
    .bind(sender)
    .bind(&job.inbox_url)
    .fetch_one(&state.pool)
    .await?)
}

pub async fn parent_group(pool: &PgPool, parent: i64) -> Result<Option<i64>, ApiError> {
    Ok(
        sqlx::query_scalar("SELECT group_id FROM private_forum_posts WHERE id=$1 AND NOT removed")
            .bind(parent)
            .fetch_optional(pool)
            .await?,
    )
}

pub async fn post(
    state: &AppState,
    author: &Account,
    group: i64,
    title: Option<&str>,
    text: &str,
    parent: Option<i64>,
) -> Result<Value, ApiError> {
    if !author.is_local()
        || author.is_group()
        || !is_private(&state.pool, group).await?
        || !member(state, group, author.id).await?
    {
        return Err(ApiError::NotFound);
    }
    let forum = account::find_by_id(&state.pool, group)
        .await?
        .ok_or(ApiError::NotFound)?;
    if let Some(local) = group::find(&state.pool, group).await?
        && !crate::groups::may_submit(state, &local, author.id, parent.is_none()).await?
    {
        return Err(ApiError::Forbidden(
            "Only moderators can start threads here".into(),
        ));
    }
    let title = title.map(str::trim).filter(|s| !s.is_empty());
    let text = text.trim();
    if text.is_empty()
        || text.chars().count() > 5000
        || title.is_some_and(|s| s.chars().count() > 200)
        || title.is_some() != parent.is_none()
    {
        return Err(ApiError::Unprocessable(
            "Supply text and a title for a thread, or text alone for a reply".into(),
        ));
    }
    let actor = account_uri(&state.config.domain, author);
    let community = account_uri(&state.config.domain, &forum);
    let followers = format!("{community}/followers");
    let id = id::next();
    let uri = format!("https://{}/private-posts/{id}", state.config.domain);
    let published = OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .map_err(|e| ApiError::Internal(Box::new(e)))?;
    let mut obj = json!({"@context":"https://www.w3.org/ns/activitystreams","type":"Page","id":uri,
        "attributedTo":actor,"to":[community,followers],"cc":[],"audience":community,"published":published,
        "content":format!("<p>{}</p>",text::escape_html(text).replace('\n',"<br>")),"mediaType":"text/html",
        "source":{"content":text,"mediaType":"text/markdown"},"sensitive":false});
    let mut tx = state.pool.begin().await?;
    if let Some(parent) = parent {
        let reply: String = sqlx::query_scalar(
            "SELECT uri FROM private_forum_posts
             WHERE id=$1 AND group_id=$2 AND NOT removed FOR SHARE",
        )
        .bind(parent)
        .bind(group)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound)?;
        obj["type"] = json!("Note");
        obj["inReplyTo"] = json!(reply);
    } else {
        obj["name"] = json!(title);
    }
    let create = json!({"@context":"https://www.w3.org/ns/activitystreams","id":activity_uri(state,group),
        "actor":actor,"type":"Create","to":[community,followers],"cc":[],"audience":community,"object":obj,"published":published});
    sqlx::query("INSERT INTO private_forum_posts(id,group_id,author_id,uri,parent_id,object) VALUES($1,$2,$3,$4,$5,$6)")
        .bind(id).bind(group).bind(author.id).bind(&uri).bind(parent).bind(&obj).execute(&mut *tx).await?;
    publish(state, &mut tx, &forum, author, &create).await?;
    tx.commit().await?;
    show(state, id, author.id).await
}

#[derive(sqlx::FromRow)]
struct Post {
    id: i64,
    group_id: i64,
    author_id: i64,
    uri: String,
    parent_id: Option<i64>,
    object: Value,
}
impl Post {
    async fn render(&self, state: &AppState, viewer: i64) -> Result<Value, ApiError> {
        let author = account::find_by_id(&state.pool, self.author_id)
            .await?
            .ok_or(ApiError::NotFound)?;
        if author.suspended()
            || !crate::instance_policy::account_id_visible(&state.pool, self.author_id).await?
            || plamenu_db::block::exists(&state.pool, self.author_id, viewer).await?
            || plamenu_db::block::exists(&state.pool, viewer, self.author_id).await?
        {
            return Err(ApiError::NotFound);
        }
        let account =
            crate::entities::account_json(&state.pool, &state.config.domain, &author, Some(viewer))
                .await?;
        let content =
            text::sanitize_remote_html(self.object["content"].as_str().unwrap_or_default());
        Ok(
            json!({"id":self.id.to_string(),"uri":self.uri,"url":self.uri,"visibility":"private","group_post":true,
            "group_id":self.group_id.to_string(),"title":self.object["name"].as_str(),"account":account,
            "in_reply_to_id":self.parent_id.map(|i|i.to_string()),"content":content,"created_at":self.object["published"],
            "reblog":null,"sensitive":false,"spoiler_text":"","media_attachments":[],"mentions":[],"tags":[],"emojis":[],
            "reblogs_count":0,"favourites_count":0,"replies_count":0}),
        )
    }
}

pub async fn show(state: &AppState, id: i64, viewer: i64) -> Result<Value, ApiError> {
    let row: Post = sqlx::query_as("SELECT * FROM private_forum_posts WHERE id=$1 AND NOT removed")
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !member(state, row.group_id, viewer).await? {
        return Err(ApiError::NotFound);
    }
    row.render(state, viewer).await
}

pub async fn list(
    state: &AppState,
    group: i64,
    viewer: i64,
    before: Option<i64>,
) -> Result<Vec<Value>, ApiError> {
    if !member(state, group, viewer).await? {
        return Ok(Vec::new());
    }
    let rows: Vec<Post> = sqlx::query_as(
        "SELECT * FROM private_forum_posts
         WHERE group_id=$1 AND NOT removed AND id<$2 ORDER BY id DESC LIMIT 40",
    )
    .bind(group)
    .bind(before.unwrap_or(i64::MAX))
    .fetch_all(&state.pool)
    .await?;
    let mut entries = Vec::new();
    for row in rows {
        match row.render(state, viewer).await {
            Ok(value) => entries.push(value),
            Err(ApiError::NotFound) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(entries)
}

/// A private forum can attest to its own users. For a different origin verify
/// the object against the author, never trust inline third-party HTML.
async fn remote_author(state: &AppState, uri: &str) -> Result<Account, ApiError> {
    if let Some(a) = account::find_by_uri(&state.pool, uri).await? {
        return Ok(a);
    }
    if !crate::instance_policy::can_federate_url(&state.pool, &state.config.domain, uri).await? {
        return Err(ApiError::NotFound);
    }
    let actor = state
        .federation
        .fetch_actor(uri)
        .await
        .map_err(|_| ApiError::NotFound)?;
    if actor.id != uri {
        return Err(ApiError::NotFound);
    }
    Ok(crate::remote::refresh_remote_actor(state, &actor).await?)
}

/// Return true for any activity addressed to a known private discussion,
/// including denied requests. None may fall through to ordinary ingestion.
pub async fn incoming(state: &AppState, sender: &Account, raw: &Value) -> Result<bool, ApiError> {
    let kind = raw["type"].as_str().unwrap_or_default();
    if !matches!(
        kind,
        "Announce" | "Create" | "Update" | "Delete" | "Block" | "Remove"
    ) {
        return Ok(false);
    }
    let relayed = kind == "Announce";
    let inner = if relayed { &raw["object"] } else { raw };
    let obj = &inner["object"];
    let group = if sender.is_group() && is_private(&state.pool, sender.id).await? {
        if kind == "Update" && obj["type"] == "Group" {
            return Ok(false);
        }
        if kind == "Delete" && id_of(obj) == sender.uri.as_deref() {
            return Ok(false);
        }
        sender.id
    } else if matches!(kind, "Create" | "Update" | "Delete" | "Announce") {
        if let Some(group) = addressed(&state.pool, obj).await? {
            group
        } else if let Some(group) = addressed(&state.pool, inner).await? {
            group
        } else if inner["type"] == "Delete"
            && let Some(group) =
                sqlx::query_scalar("SELECT group_id FROM private_forum_posts WHERE uri=$1")
                    .bind(id_of(obj))
                    .fetch_optional(&state.pool)
                    .await?
        {
            group
        } else {
            return Ok(false);
        }
    } else {
        return Ok(false);
    };
    let forum = account::find_by_id(&state.pool, group)
        .await?
        .ok_or(ApiError::NotFound)?;
    let community = account_uri(&state.config.domain, &forum);
    if forum.suspended() || sender.suspended() {
        return Ok(true);
    }
    if forum.is_local() {
        if relayed || sender.is_group() || !member(state, group, sender.id).await? {
            return Ok(true);
        }
    } else {
        if sender.id != group {
            return Ok(true);
        }
        if matches!(inner["type"].as_str(), Some("Block" | "Remove")) {
            if let Some(target) = id_of(obj)
                && let Some(user) =
                    crate::local_identity::find_actor(&state.pool, &state.config.domain, target)
                        .await?
            {
                plamenu_db::follow::delete(&state.pool, user.id, group).await?;
            }
            return Ok(true);
        }
        if !relayed || !confined(raw, &community, None) {
            return Ok(true);
        }
        let has_reader = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM follows f JOIN accounts a ON a.id=f.account_id
             WHERE f.target_account_id=$1 AND NOT f.pending AND a.domain IS NULL
               AND a.deleted_at IS NULL AND a.suspended_at IS NULL)",
        )
        .bind(group)
        .fetch_one(&state.pool)
        .await?;
        if !has_reader {
            return Ok(true);
        }
    }
    if inner["type"] == "Delete" {
        let mut tx = state.pool.begin().await?;
        let result = sqlx::query(
            "UPDATE private_forum_posts SET removed=true,object='{}'
            WHERE group_id=$1 AND uri=$2 AND (author_id=$3 OR group_id=$3) AND NOT removed",
        )
        .bind(group)
        .bind(id_of(obj))
        .bind(sender.id)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() > 0 && forum.is_local() {
            announce_control(state, &mut tx, &forum, inner).await?;
        }
        tx.commit().await?;
        return Ok(true);
    }
    store_submission(state, &forum, sender, inner).await?;
    Ok(true)
}

async fn reply_parent(
    pool: &PgPool,
    group: i64,
    reference: &Value,
) -> Result<Option<(i64, String)>, ApiError> {
    Ok(sqlx::query_as(
        "SELECT p.id, a.uri FROM private_forum_posts p
         JOIN accounts a ON a.id=p.author_id
         WHERE p.group_id=$1 AND p.uri=$2 AND NOT p.removed AND a.uri IS NOT NULL",
    )
    .bind(group)
    .bind(id_of(reference))
    .fetch_optional(pool)
    .await?)
}

async fn store_submission(
    state: &AppState,
    forum: &Account,
    sender: &Account,
    inner: &Value,
) -> Result<(), ApiError> {
    let community = account_uri(&state.config.domain, forum);
    let group = forum.id;
    let obj = &inner["object"];
    let relayed = !forum.is_local();
    // A reply may also copy its parent's author. Resolve the parent inside
    // this forum before allowing that single additional cc recipient.
    let parent = if obj["inReplyTo"].is_null() {
        None
    } else {
        let Some(value) = reply_parent(&state.pool, group, &obj["inReplyTo"]).await? else {
            return Ok(());
        };
        Some(value)
    };
    let reply_author = parent.as_ref().map(|(_, uri)| uri.as_str());
    if !matches!(inner["type"].as_str(), Some("Create" | "Update"))
        || !matches!(obj["type"].as_str(), Some("Note" | "Page" | "Article"))
        || !confined(obj, &community, reply_author)
        || !confined(inner, &community, reply_author)
    {
        return Ok(());
    }
    let (Some(author), Some(uri)) = (id_of(&inner["actor"]), id_of(obj)) else {
        return Ok(());
    };
    if one_or_many(obj.get("attributedTo")).len() != 1
        || attributed_to_id(obj) != Some(author)
        || origin(author).is_none()
        || origin(author) != origin(uri)
        || origin(uri) == origin(&format!("https://{}", state.config.domain))
    {
        return Ok(());
    }
    let author = if relayed {
        if origin(author) != origin(&community) {
            if !crate::instance_policy::can_federate_url(&state.pool, &state.config.domain, uri)
                .await?
            {
                return Ok(());
            }
            let Ok(proof) = state.federation.fetch_object(uri).await else {
                return Ok(());
            };
            if !confined(&proof, &community, reply_author)
                || ["id", "content", "name", "attributedTo", "inReplyTo", "type"]
                    .iter()
                    .any(|key| proof[*key] != obj[*key])
            {
                return Ok(());
            }
        }
        remote_author(state, author).await?
    } else {
        if sender.uri.as_deref() != Some(author) {
            return Ok(());
        }
        sender.clone()
    };
    if author.suspended() || author.is_local() || author.is_group() {
        return Ok(());
    }
    if let Some(hosted) = group::find(&state.pool, group).await?
        && !crate::groups::may_submit(state, &hosted, author.id, parent.is_none()).await?
    {
        return Ok(());
    }
    let parent = parent.map(|(id, _)| id);
    let mut tx = state.pool.begin().await?;
    let changed = if inner["type"] == "Update" {
        sqlx::query("UPDATE private_forum_posts SET object=$1
            WHERE group_id=$2 AND uri=$3 AND author_id=$4 AND NOT removed AND parent_id IS NOT DISTINCT FROM $5",
        )
            .bind(obj).bind(group).bind(uri).bind(author.id).bind(parent).execute(&mut *tx).await?
    } else {
        sqlx::query(
            "INSERT INTO private_forum_posts(id,group_id,author_id,uri,parent_id,object)
             VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(uri) DO NOTHING",
        )
        .bind(id::next())
        .bind(group)
        .bind(author.id)
        .bind(uri)
        .bind(parent)
        .bind(obj)
        .execute(&mut *tx)
        .await?
    };
    if changed.rows_affected() > 0 && forum.is_local() {
        publish(state, &mut tx, forum, &author, inner).await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn signed_origin(
    state: &AppState,
    uri: &Uri,
    headers: &HeaderMap,
) -> Result<(String, String), ApiError> {
    if let Some(domain) =
        crate::signed_fetch::verified_internal_fetch_domain(state, uri, headers).await?
    {
        return Ok((domain.clone(), format!("https://{domain}/internal/fetch")));
    }
    let actor = crate::signed_fetch::verified_get_sender(state, uri, headers).await?;
    if actor.suspended() {
        return Err(ApiError::NotFound);
    }
    Ok((
        actor.domain.ok_or(ApiError::NotFound)?,
        actor.uri.ok_or(ApiError::NotFound)?,
    ))
}

/// Lemmy checks access at the server level. Both the requester and the
/// queried origin need an accepted member. Never return the follower list.
pub async fn check_follower(
    state: &AppState,
    group: i64,
    uri: &Uri,
    headers: &HeaderMap,
    actor: &str,
) -> Result<Response, ApiError> {
    let (host, _) = signed_origin(state, uri, headers).await?;
    let target = job::inbox_host(actor)
        .filter(|_| origin(actor).is_some())
        .ok_or(ApiError::NotFound)?;
    if !server_member(&state.pool, group, &host).await?
        || !server_member(&state.pool, group, &target).await?
    {
        return Err(ApiError::NotFound);
    }
    Ok(([(header::CACHE_CONTROL, "private, no-store")], "").into_response())
}

pub async fn document(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (host, requester) = signed_origin(&state, &uri, &headers).await?;
    let row: Post =
        sqlx::query_as("SELECT * FROM private_forum_posts WHERE id=$1 AND NOT removed AND uri=$2")
            .bind(id)
            .bind(format!(
                "https://{}/private-posts/{id}",
                state.config.domain
            ))
            .fetch_optional(&state.pool)
            .await?
            .ok_or(ApiError::NotFound)?;
    let forum = account::find_by_id(&state.pool, row.group_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if forum.suspended() || !member(&state, row.group_id, row.author_id).await? {
        return Err(ApiError::NotFound);
    }
    if forum.is_local() {
        if !server_member(&state.pool, forum.id, &host).await? {
            return Err(ApiError::NotFound);
        }
    } else if forum.domain.as_deref() != Some(&host) {
        // Only the forum host may vouch for other servers. Do not follow
        // redirects, consult a shared cache or ask an arbitrary actor URL.
        let community = forum.uri.as_deref().ok_or(ApiError::NotFound)?;
        let mut endpoint =
            url::Url::parse(&format!("{community}/followers")).map_err(|_| ApiError::NotFound)?;
        if origin(community).is_none()
            || endpoint.host_str() != forum.domain.as_deref()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || job::inbox_host(&requester).as_deref() != Some(&host)
        {
            return Err(ApiError::NotFound);
        }
        endpoint
            .query_pairs_mut()
            .append_pair("is_follower", &requester);
        if !state
            .federation
            .forum_membership(endpoint.as_str())
            .await
            .unwrap_or(false)
        {
            return Err(ApiError::NotFound);
        }
    }
    Ok((
        [
            (header::CONTENT_TYPE, plamenu_ap::ACTIVITY_JSON_UTF8),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::VARY, "Signature, Signature-Input"),
        ],
        Json(row.object),
    )
        .into_response())
}

pub async fn delete(state: &AppState, author: &Account, id: i64) -> Result<Value, ApiError> {
    let before = show(state, id, author.id).await?;
    let mut tx = state.pool.begin().await?;
    let (group, uri): (i64, String) = sqlx::query_as(
        "UPDATE private_forum_posts SET removed=true,object='{}'
            WHERE id=$1 AND author_id=$2 AND NOT removed RETURNING group_id,uri",
    )
    .bind(id)
    .bind(author.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let forum = account::find_by_id(&mut *tx, group)
        .await?
        .ok_or(ApiError::NotFound)?;
    let community = account_uri(&state.config.domain, &forum);
    let removal = json!({"@context":"https://www.w3.org/ns/activitystreams","type":"Delete","id":activity_uri(state,group),
        "actor":account_uri(&state.config.domain,author),"object":uri,"audience":community,"to":[community,format!("{community}/followers")],"cc":[]});
    publish(state, &mut tx, &forum, author, &removal).await?;
    tx.commit().await?;
    Ok(before)
}

/// Control messages (bans, moderator changes) use the same confined envelope
/// as submissions. Never address even the outer activity to Public.
pub async fn announce_control(
    state: &AppState,
    tx: &mut PgConnection,
    forum: &Account,
    inner: &Value,
) -> Result<(), ApiError> {
    let uri = account_uri(&state.config.domain, forum);
    let mut control = inner.clone();
    control["to"] = json!([uri, format!("{uri}/followers")]);
    control["cc"] = json!([]);
    control["audience"] = json!(uri);
    publish(state, tx, forum, forum, &control).await
}

pub async fn notify_revocation(
    state: &AppState,
    tx: &mut PgConnection,
    group: i64,
    target: i64,
) -> Result<(), ApiError> {
    // After revocation the old server is no longer eligible for forum fan-out.
    // Send a content-free Reject of the exact follow through its own queue.
    if is_private(&mut *tx, group).await?
        && let Some(edge) = plamenu_db::follow::find(&mut *tx, target, group).await?
        && let Some(uri) = edge.uri
        && let Some(follower) = account::find_by_id(&mut *tx, target).await?
        && !follower.is_local()
        && let Some(actor) = &follower.uri
        && let Some(forum) = account::find_by_id(&mut *tx, group).await?
    {
        let follow = plamenu_ap::activity::follow_as_received(
            &uri,
            actor,
            &state.config.domain,
            &forum.username,
        );
        let reject = plamenu_ap::activity::reject_follow(
            &state.config.domain,
            &forum.username,
            id::next(),
            follow,
        );
        job::enqueue_tx(&mut *tx, group, &follower.inbox_url, &reject).await?;
    }
    Ok(())
}

/// The group can retract only its own copy, never an object in another forum.
pub async fn remove(
    state: &AppState,
    forum: &Account,
    moderator: &Account,
    id: i64,
) -> Result<(), ApiError> {
    crate::groups::require_moderator(state, forum.id, moderator.id).await?;
    let mut tx = state.pool.begin().await?;
    let uri: String = sqlx::query_scalar(
        "UPDATE private_forum_posts SET removed=true,object='{}'
            WHERE id=$1 AND group_id=$2 AND NOT removed RETURNING uri",
    )
    .bind(id)
    .bind(forum.id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let removal = json!({"@context":"https://www.w3.org/ns/activitystreams","type":"Delete","id":activity_uri(state,forum.id),
        "actor":account_uri(&state.config.domain,moderator),"object":uri,"summary":"Removed by moderator"});
    announce_control(state, &mut tx, forum, &removal).await?;
    tx.commit().await?;
    Ok(())
}
