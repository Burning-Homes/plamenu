use super::{Collection, PAGE, visible_ids};
use crate::{AppState, actions, entities, error::ApiError};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, Uri, header},
    response::{IntoResponse, Response},
};
use plamenu_db::{PgConnection, account::Account, id};
use serde_json::{Value, json};
use time::format_description::well_known::Rfc3339;

fn context() -> Value {
    json!([plamenu_ap::AS_CONTEXT,{"pixelfed":"http://pixelfed.org/ns#","PostCollection":"pixelfed:PostCollection","sensitive":"as:sensitive"}])
}

fn head(c: &Collection, actor: &str, count: usize) -> Value {
    json!({"@context":context(),"id":c.uri,"url":c.uri,"type":"PostCollection","attributedTo":actor,
      "name":c.title,"summary":maud::html!{p{(c.description)}}.into_string(),"sensitive":c.sensitive,
      "totalItems":count,"published":c.created_at.format(&Rfc3339).ok(),"updated":c.updated_at.format(&Rfc3339).ok()})
}

fn paged(mut root: Value, items: &[String], page: Option<usize>) -> Result<Value, ApiError> {
    let uri = root["id"].as_str().ok_or(ApiError::NotFound)?.to_owned();
    let last = items.len().div_ceil(PAGE).max(1);
    if let Some(n) = page {
        if n == 0 || n > last {
            return Err(ApiError::NotFound);
        }
        let mut doc = json!({"@context":plamenu_ap::AS_CONTEXT,"id":format!("{uri}?page={n}"),"type":"OrderedCollectionPage",
            "partOf":uri,"orderedItems":&items[(n-1)*PAGE..(n*PAGE).min(items.len())]});
        if n < last {
            doc["next"] = json!(format!("{uri}?page={}", n + 1));
        }
        if n > 1 {
            doc["prev"] = json!(format!("{uri}?page={}", n - 1));
        }
        return Ok(doc);
    }
    if last == 1 {
        root["orderedItems"] = json!(items);
    } else {
        root["first"] = json!(format!("{uri}?page=1"));
        root["last"] = json!(format!("{uri}?page={last}"));
    }
    Ok(root)
}

fn response(doc: Value) -> Response {
    (
        [
            (header::CONTENT_TYPE, plamenu_ap::ACTIVITY_JSON_UTF8),
            (header::VARY, "Accept, Signature"),
        ],
        Json(doc),
    )
        .into_response()
}

#[derive(serde::Deserialize)]
pub(crate) struct PageQuery {
    page: Option<usize>,
}

pub(crate) async fn index_ap(
    State(state): State<AppState>,
    Path(key): Path<String>,
    Query(q): Query<PageQuery>,
    uri: Uri,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    crate::routes::require_ap_accept(&headers)?;
    let actor = crate::routes::local_actor_account(&state, &key, &uri).await?;
    let owner = super::owner(&state, actor.id, None).await?;
    let pins = uri.path().ends_with("/pinned_collections");
    let rows = super::list(&state, &owner, None).await?;
    let items: Vec<_> = rows
        .into_iter()
        .filter(|c| c.local && (!pins || c.pinned))
        .map(|c| c.uri)
        .collect();
    let path = if pins {
        "pinned_collections"
    } else {
        "post_collections"
    };
    let index = format!(
        "{}/{path}",
        entities::account_uri(&state.config.domain, &owner)
    );
    Ok(response(paged(
        json!({"@context":plamenu_ap::AS_CONTEXT,"id":index,"type":"OrderedCollection","totalItems":items.len()}),
        &items,
        q.page,
    )?))
}

pub(crate) async fn document(
    state: &AppState,
    id: i64,
    page: Option<usize>,
) -> Result<Response, ApiError> {
    let (c, owner) = super::find(state, id, None).await?;
    if !c.local || !c.published {
        return Err(ApiError::NotFound);
    }
    let rows = super::posts(state, &c, None).await?;
    let items = super::post_uris(state, &rows).await?;
    Ok(response(paged(
        head(
            &c,
            &entities::account_uri(&state.config.domain, &owner),
            items.len(),
        ),
        &items,
        page,
    )?))
}

pub(super) fn activity(actor: &str, kind: &str, object: Value, target: Option<&str>) -> Value {
    let mut a = json!({"@context":context(),"id":format!("{actor}#post-collections/{}",id::next()),"type":kind,
        "actor":actor,"to":["https://www.w3.org/ns/activitystreams#Public"],"cc":[format!("{actor}/followers")]});
    a["object"] = object;
    if let Some(target) = target {
        a["target"] = json!(target);
    }
    a
}

pub(super) async fn send_changes(
    state: &AppState,
    conn: &mut PgConnection,
    owner: &Account,
    old: &Collection,
    c: &Collection,
    membership: Option<(&str, (String, Account))>,
) -> Result<(), ApiError> {
    let actor = entities::account_uri(&state.config.domain, owner);
    if c.published {
        let count = visible_ids(conn, c, None).await?.len();
        let mut snapshot = head(c, &actor, count);
        snapshot["first"] = json!(format!("{}?page=1", c.uri));
        let kind = if old.published { "Update" } else { "Create" };
        let event = activity(&actor, kind, snapshot, None);
        actions::fan_out_conn(state, conn, owner, &event, &[]).await?;
        if let Some((kind, (uri, author))) = membership {
            let extras = if author.is_local() {
                vec![]
            } else {
                vec![author.preferred_inbox().to_owned()]
            };
            let change = activity(&actor, kind, json!(uri), Some(&c.uri));
            actions::fan_out_conn(state, conn, owner, &change, &extras).await?;
        }
    } else if old.published {
        let event = activity(
            &actor,
            "Delete",
            json!({"type":"Tombstone","id":c.uri}),
            None,
        );
        actions::fan_out_conn(state, conn, owner, &event, &[]).await?;
    }
    if old.pinned != c.pinned {
        let target = format!("{actor}/pinned_collections");
        let change = activity(
            &actor,
            if c.pinned { "Add" } else { "Remove" },
            json!(c.uri),
            Some(&target),
        );
        actions::fan_out_conn(state, conn, owner, &change, &[]).await?;
    }
    Ok(())
}
