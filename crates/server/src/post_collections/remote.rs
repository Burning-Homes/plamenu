//! Fetch only authoritative snapshots. Inbox payloads are hints, never
//! permission to expose embedded content or change another actor's lists.
use super::{Collection, MAX_LISTS, MAX_PINS, MAX_POSTS};
use crate::{
    AppState, entities,
    error::ApiError,
    instance_policy,
    remote::{host_of, refresh_remote_actor},
    routes::search,
};
use plamenu_ap::{
    activity::{attributed_to_id, id_of},
    actor::RemoteActor,
};
use plamenu_db::{
    DbError, PgPool,
    account::{self, Account},
    id, status,
};
use serde_json::Value;
use std::collections::HashSet;
use time::{Duration, OffsetDateTime};

fn valid(uri: &str) -> bool {
    uri.len() <= 1500 && uri.starts_with("https://") && host_of(uri).is_some() && !uri.contains('#')
}
fn same(uri: &str, base: &str) -> bool {
    valid(uri) && host_of(uri) == host_of(base)
}

pub(crate) async fn record_source(
    pool: &PgPool,
    a: &Account,
    actor: &RemoteActor,
) -> Result<(), DbError> {
    if a.is_local() {
        return Ok(());
    }
    let index = actor
        .post_collections
        .as_ref()
        .and_then(id_of)
        .filter(|v| same(v, &actor.id));
    let pins = actor
        .pinned_collections
        .as_ref()
        .and_then(id_of)
        .filter(|v| same(v, &actor.id));
    let policy = actor
        .interaction_policy
        .as_ref()
        .and_then(|p| p.get("canCollect"));
    if index.is_none() && pins.is_none() && policy.is_none() {
        sqlx::query("DELETE FROM post_collection_sources WHERE account_id=$1")
            .bind(a.id)
            .execute(pool)
            .await?;
        return Ok(());
    }
    let rule = policy.map_or("public", |p| {
        let approvals = &p["automaticApproval"];
        let ids = approvals
            .as_array()
            .map_or(std::slice::from_ref(approvals), Vec::as_slice);
        if ids.iter().filter_map(id_of).any(|v| {
            matches!(
                v,
                "https://www.w3.org/ns/activitystreams#Public" | "Public" | "as:Public"
            )
        }) {
            "public"
        } else if ids
            .iter()
            .filter_map(id_of)
            .any(|v| v == format!("{}/followers", actor.id))
        {
            "followers"
        } else {
            "self"
        }
    });
    sqlx::query("INSERT INTO post_collection_sources(account_id,index_uri,pins_uri,collect_policy) VALUES($1,$2,$3,$4) ON CONFLICT(account_id) DO UPDATE SET index_uri=$2,pins_uri=$3,collect_policy=$4")
        .bind(a.id).bind(index).bind(pins).bind(rule).execute(pool).await?;
    Ok(())
}

pub(crate) fn is_collection(doc: &Value) -> bool {
    let kind = &doc["type"];
    kind == "PostCollection"
        || kind
            .as_array()
            .is_some_and(|types| types.iter().any(|v| v == "PostCollection"))
}

async fn fetch(state: &AppState, uri: &str) -> Result<Value, ApiError> {
    if !valid(uri)
        || !instance_policy::can_federate_url(&state.pool, &state.config.domain, uri).await?
    {
        return Err(ApiError::NotFound);
    }
    match state.federation.fetch_object(uri).await {
        Ok(doc) => Ok(doc),
        Err(plamenu_federation::FederationError::Status(404 | 410 | 403)) => {
            Err(ApiError::NotFound)
        }
        Err(_) => Err(ApiError::BadGateway(
            "Collection temporarily unavailable".into(),
        )),
    }
}

async fn ordered(state: &AppState, root: &Value, limit: usize) -> Result<Vec<String>, ApiError> {
    let id = id_of(root).ok_or(ApiError::NotFound)?;
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    let mut page = root.clone();
    let mut visited = HashSet::new();
    for depth in 0..=10 {
        if let Some(items) = page["orderedItems"].as_array() {
            for uri in items.iter().filter_map(id_of).filter(|v| valid(v)) {
                if seen.insert(uri.to_owned()) {
                    ids.push(uri.to_owned());
                }
                if ids.len() == limit {
                    return Ok(ids);
                }
            }
        }
        let next = if depth == 0 {
            &page["first"]
        } else {
            &page["next"]
        };
        if next.is_null() {
            if !page["orderedItems"].is_array() && page["totalItems"] != 0 {
                return Err(ApiError::NotFound);
            }
            return Ok(ids);
        }
        let url = id_of(next)
            .filter(|u| same(u, id))
            .ok_or(ApiError::NotFound)?;
        if depth == 10 || !visited.insert(url.to_owned()) {
            return Err(ApiError::NotFound);
        }
        page = fetch(state, url).await?;
        if page["type"] != "OrderedCollectionPage" || id_of(&page["partOf"]) != Some(id) {
            return Err(ApiError::NotFound);
        }
    }
    Err(ApiError::NotFound)
}

async fn member(state: &AppState, uri: &str) -> Result<Option<i64>, ApiError> {
    if let Some(s) = crate::ingest::resolve_status_ref(state, uri).await? {
        return Ok(Some(s.id));
    }
    // Pixelfed sometimes returns the human permalink of a remote status.
    if let Some(path) = uri.strip_prefix(&format!("https://{}/@", state.config.domain)) {
        if let Some((name, key)) = path.split_once('/')
            && let Ok(id) = key.parse::<i64>()
            && let Some(a) = account::find_public_local_by_username(&state.pool, name).await?
            && let Some(s) = status::find_local(&state.pool, a.id, id).await?
        {
            return Ok(Some(s.id));
        }
        return Ok(None);
    }
    if host_of(uri).is_none_or(|h| state.config.is_local_domain(h))
        || !instance_policy::can_federate_url(&state.pool, &state.config.domain, uri).await?
    {
        return Ok(None);
    }
    let Ok(object) = state.federation.fetch_object_following(uri).await else {
        return Ok(None);
    };
    if !crate::ingest::is_ingestible_note(&object) {
        return Ok(None);
    }
    let Some(canonical) = id_of(&object).filter(|u| same(u, uri)) else {
        return Ok(None);
    };
    let Some(by) = attributed_to_id(&object).filter(|u| same(u, canonical)) else {
        return Ok(None);
    };
    if let Some(s) = status::find_by_uri(&state.pool, canonical).await? {
        return Ok(Some(s.id));
    }
    let author = remote_owner(state, by).await?;
    let s = Box::pin(crate::ingest::ingest_remote_note_in_context_for_account(
        state,
        &author,
        &object,
        crate::ingest::RemoteIngestContext::ExplicitResolution,
        None,
    ))
    .await?;
    Ok(Some(s.id))
}

async fn remote_owner(state: &AppState, uri: &str) -> Result<Account, ApiError> {
    if !instance_policy::can_federate_url(&state.pool, &state.config.domain, uri).await?
        || host_of(uri).is_none_or(|host| state.config.is_local_domain(host))
    {
        return Err(ApiError::NotFound);
    }
    let owner = if let Some(known) = account::find_by_uri(&state.pool, uri).await? {
        known
    } else {
        let actor = search::fetch_actor_for_viewer(state, uri, None)
            .await
            .map_err(|_| ApiError::NotFound)?;
        if actor.id != uri {
            return Err(ApiError::NotFound);
        }
        refresh_remote_actor(state, &actor).await?
    };
    if owner.is_local() || owner.suspended() {
        return Err(ApiError::NotFound);
    }
    Ok(owner)
}

// Resolve under a single deadline outside the write transaction. Preserve
// unresolved references so a later refresh can fill gaps without reordering.
async fn resolve(state: &AppState, uris: &[String]) -> Vec<Option<i64>> {
    let mut resolved = Vec::new();
    let mut seen = HashSet::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(12);
    for uri in uris {
        let sid = tokio::time::timeout_at(deadline, Box::pin(member(state, uri)))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .filter(|id| seen.insert(*id));
        resolved.push(sid);
    }
    resolved
}

pub(crate) async fn ingest(
    state: &AppState,
    doc: &Value,
    expected: Option<i64>,
    viewer: Option<i64>,
) -> Result<Collection, ApiError> {
    let uri = id_of(doc)
        .filter(|uri| valid(uri))
        .ok_or(ApiError::NotFound)?;
    let by = attributed_to_id(doc)
        .filter(|by| same(by, uri))
        .ok_or(ApiError::NotFound)?;
    // Pixelfed omits addressing on public collection documents. Respect
    // explicit audience restrictions when other implementations supply them.
    if !is_collection(doc)
        || (doc.get("to").is_some() || doc.get("cc").is_some())
            && plamenu_ap::activity::visibility_from_addressing(&doc["to"], &doc["cc"], "")
                != "public"
        || doc.get("visibility").is_some_and(|v| v != "public")
    {
        return Err(ApiError::NotFound);
    }
    let actor = remote_owner(state, by).await?;
    if expected.is_some_and(|id| actor.id != id) {
        return Err(ApiError::NotFound);
    }
    super::owner(state, actor.id, viewer).await?;
    let uris = ordered(state, doc, usize::try_from(MAX_POSTS).unwrap_or_default()).await?;
    let resolved = resolve(state, &uris).await;
    let title = doc["name"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(ApiError::NotFound)?
        .chars()
        .take(100)
        .collect::<String>();
    let description = crate::filters::plain_text(doc["summary"].as_str().unwrap_or(""))
        .chars()
        .take(1000)
        .collect::<String>();
    let mut tx = state.pool.begin().await?;
    sqlx::query("SELECT id FROM accounts WHERE id=$1 FOR UPDATE")
        .bind(actor.id)
        .execute(&mut *tx)
        .await?;
    let c=sqlx::query_as::<_,Collection>("INSERT INTO post_collections(id,owner_id,uri,title,description,local,published,sensitive,refreshed_at)
        SELECT $1,$2,$3,$4,$5,false,true,$6,now()
        WHERE (SELECT count(*) FROM post_collections WHERE owner_id=$2 AND uri<>$3)<$7
        ON CONFLICT(uri) DO UPDATE SET title=$4,description=$5,sensitive=$6,updated_at=now(),refreshed_at=now(),published=true
        WHERE post_collections.owner_id=$2 AND NOT post_collections.local RETURNING *")
        .bind(id::next()).bind(actor.id).bind(uri).bind(title).bind(description).bind(doc["sensitive"]==true).bind(MAX_LISTS)
        .fetch_optional(&mut *tx).await?.ok_or(ApiError::NotFound)?;
    sqlx::query("DELETE FROM post_collection_items WHERE collection_id=$1")
        .bind(c.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO post_collection_items(collection_id,uri,status_id,position) SELECT $1,u,s,n::int FROM unnest($2::text[],$3::bigint[]) WITH ORDINALITY AS r(u,s,n)")
        .bind(c.id).bind(&uris).bind(&resolved).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(c)
}

pub(crate) async fn refresh(
    state: &AppState,
    c: Collection,
    viewer: Option<i64>,
    force: bool,
) -> Result<Collection, ApiError> {
    if c.local
        || (!force
            && c.refreshed_at
                .is_some_and(|t| OffsetDateTime::now_utc() - t < Duration::minutes(15)))
    {
        return Ok(c);
    }
    // Guest page requests must never initiate outbound lookups.
    if viewer.is_none() {
        return Err(ApiError::NotFound);
    }
    match fetch(state, &c.uri).await {
        Ok(doc) if id_of(&doc) == Some(c.uri.as_str()) => {
            ingest(state, &doc, Some(c.owner_id), viewer).await
        }
        Ok(_) | Err(ApiError::NotFound) => {
            sqlx::query("DELETE FROM post_collections WHERE id=$1 AND NOT local")
                .bind(c.id)
                .execute(&state.pool)
                .await?;
            Err(ApiError::NotFound)
        }
        Err(e) => Err(e),
    }
}

pub(crate) async fn discover(state: &AppState, a: &Account, viewer: i64) -> Result<(), ApiError> {
    if a.is_local() {
        return Ok(());
    }
    let actor = entities::account_uri(&state.config.domain, a);
    let links: Option<(Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT index_uri,pins_uri FROM post_collection_sources WHERE account_id=$1",
    )
    .bind(a.id)
    .fetch_optional(&state.pool)
    .await?;
    // An account cached before this feature can still be opened by URL.
    let (index, pins) = if let Some(links) = links {
        links
    } else {
        let Ok(doc) = search::fetch_actor_for_viewer(state, &actor, Some(viewer)).await else {
            return Ok(());
        };
        if doc.id != actor {
            return Err(ApiError::NotFound);
        }
        record_source(&state.pool, a, &doc).await?;
        (
            doc.post_collections
                .as_ref()
                .and_then(id_of)
                .filter(|s| same(s, &actor))
                .map(str::to_owned),
            doc.pinned_collections
                .as_ref()
                .and_then(id_of)
                .filter(|s| same(s, &actor))
                .map(str::to_owned),
        )
    };
    let has_index = index.is_some();
    let mut urls = Vec::new();
    let mut pinned = Vec::new();
    for (link, limit, row) in [(pins, MAX_PINS, &mut pinned), (index, MAX_LISTS, &mut urls)] {
        if let Some(url) = link {
            let doc = fetch(state, &url).await?;
            if doc["type"] != "OrderedCollection" {
                return Err(ApiError::NotFound);
            }
            row.extend(
                ordered(state, &doc, usize::try_from(limit).unwrap_or_default())
                    .await?
                    .into_iter()
                    .filter(|u| same(u, &actor)),
            );
        }
    }
    // Once we have a complete public index, stop advertising any withdrawn
    // lists even if the application missed a Delete while offline.
    if has_index && urls.len() < usize::try_from(MAX_LISTS).unwrap_or_default() {
        sqlx::query(
            "DELETE FROM post_collections WHERE owner_id=$1 AND NOT local AND NOT (uri=ANY($2))",
        )
        .bind(a.id)
        .bind(&urls)
        .execute(&state.pool)
        .await?;
    }
    let known = super::list(state, a, Some(viewer)).await?;
    let mut seen = HashSet::new();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    for uri in pinned
        .iter()
        .chain(&urls)
        .filter(|v| seen.insert(*v))
        .filter(|u| !known.iter().any(|c| c.uri == u.as_str()))
        .take(20)
    {
        let load = async {
            if let Ok(doc) = fetch(state, uri).await
                && id_of(&doc) == Some(uri.as_str())
            {
                let _ = ingest(state, &doc, Some(a.id), Some(viewer)).await;
            }
        };
        if tokio::time::timeout_at(deadline, load).await.is_err() {
            break;
        }
    }
    sqlx::query("UPDATE post_collections SET pinned=uri=ANY($2) WHERE owner_id=$1 AND NOT local AND published")
        .bind(a.id).bind(&pinned).execute(&state.pool).await?;
    Ok(())
}

pub(crate) async fn incoming(
    state: &AppState,
    sender: &Account,
    raw: &Value,
) -> Result<bool, ApiError> {
    let kind = raw["type"].as_str().unwrap_or("");
    if sender.is_local() || !matches!(kind, "Create" | "Update" | "Delete" | "Add" | "Remove") {
        return Ok(false);
    }
    let Some(object) = id_of(&raw["object"]) else {
        return Ok(false);
    };
    let actor = entities::account_uri(&state.config.domain, sender);
    let target = id_of(&raw["target"]);
    if matches!(kind, "Add" | "Remove")
        && let Some(target) = target
    {
        if kind == "Remove"
            && target.starts_with(&format!(
                "https://{}/post-collections/",
                state.config.domain
            ))
        {
            // Use the same transaction and follower notification as a
            // local author's withdrawal. A replay finds no membership.
            let item = sqlx::query_as::<_, (i64, i64)>(
                "SELECT c.id,s.id FROM post_collections c
                 JOIN post_collection_items i ON i.collection_id=c.id
                 JOIN statuses s ON s.id=i.status_id -- STUBKEEP: a remote withdrawal also applies after deletion
                 WHERE c.uri=$1 AND c.local AND c.published AND s.account_id=$2
                   AND (s.uri=$3 OR s.url=$3)",
            )
            .bind(target)
            .bind(sender.id)
            .bind(object)
            .fetch_optional(&state.pool)
            .await?;
            if let Some((key, sid)) = item {
                match super::withdraw(state, sender, key, sid).await {
                    Ok(()) | Err(ApiError::NotFound) => {}
                    Err(err) => return Err(err),
                }
            }
            return Ok(true);
        }
        if !same(target, &actor) {
            return Ok(false);
        }
        let pins:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM post_collection_sources WHERE account_id=$1 AND pins_uri=$2)").bind(sender.id).bind(target).fetch_one(&state.pool).await?;
        if pins {
            sqlx::query("UPDATE post_collections SET pinned=$3 WHERE owner_id=$1 AND uri=$2 AND NOT local AND published")
                .bind(sender.id).bind(object).bind(kind=="Add").execute(&state.pool).await?;
            return Ok(true);
        }
        let changed=sqlx::query("UPDATE post_collections SET refreshed_at=NULL WHERE owner_id=$1 AND uri=$2 AND NOT local")
            .bind(sender.id).bind(target).execute(&state.pool).await?;
        return Ok(changed.rows_affected() > 0);
    }
    if !same(object, &actor) {
        return Ok(false);
    }
    if kind == "Delete" {
        let removed =
            sqlx::query("DELETE FROM post_collections WHERE owner_id=$1 AND uri=$2 AND NOT local")
                .bind(sender.id)
                .bind(object)
                .execute(&state.pool)
                .await?;
        return Ok(removed.rows_affected() > 0);
    }
    if !matches!(kind, "Create" | "Update") || !is_collection(&raw["object"]) {
        return Ok(false);
    }
    if attributed_to_id(&raw["object"]) != Some(actor.as_str()) {
        return Ok(true);
    }
    let changed = sqlx::query(
        "UPDATE post_collections SET refreshed_at=NULL WHERE owner_id=$1 AND uri=$2 AND NOT local",
    )
    .bind(sender.id)
    .bind(object)
    .execute(&state.pool)
    .await?;
    if changed.rows_affected() == 0
        && !plamenu_db::follow::local_follower_ids(&state.pool, sender.id)
            .await?
            .is_empty()
        && let Ok(doc) = fetch(state, object).await
        && id_of(&doc) == Some(object)
    {
        let _ = ingest(state, &doc, Some(sender.id), None).await;
    }
    Ok(true)
}
