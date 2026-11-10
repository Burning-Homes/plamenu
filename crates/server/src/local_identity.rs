//! Reverse resolution for both generations of local `ActivityPub` actor IDs.

use plamenu_db::account::{self, Account};
use plamenu_db::{DbError, PgPool};
use std::collections::HashMap;

async fn if_public<'e, E: plamenu_db::PgExecutor<'e>>(
    pool: E,
    actor: Option<Account>,
) -> Result<Option<Account>, DbError> {
    let Some(actor) = actor else {
        return Ok(None);
    };
    if !account::is_publicly_available(pool, actor.id).await? {
        return Ok(None);
    }
    Ok(Some(actor))
}

/// Resolves an exact, published local actor URI without ever treating its
/// mutable handle as identity. Pending login-backed actors deliberately resolve
/// as absent. The username parser is retained only for legacy actor IDs and
/// pre-backfill fixtures; numeric actors are loaded by immutable account id and
/// checked against their persisted URI.
pub async fn find_actor(
    pool: &PgPool,
    domain: &str,
    uri: &str,
) -> Result<Option<Account>, DbError> {
    let mut conn = pool.acquire().await?;
    find_actor_conn(&mut conn, domain, uri).await
}

pub async fn find_actor_conn(
    conn: &mut plamenu_db::PgConnection,
    domain: &str,
    uri: &str,
) -> Result<Option<Account>, DbError> {
    // Portable actors use a gateway path rather than `/users` or
    // `/ap/accounts`, but the exact persisted URI is still their immutable
    // identity and the account participates in this instance's namespace.
    if let Some(stored) = account::find_by_uri(&mut *conn, uri)
        .await?
        .filter(|actor| actor.has_local_account_on(domain))
    {
        return Box::pin(if_public(&mut *conn, Some(stored))).await;
    }
    if let Some(account_id) = plamenu_ap::urls::parse_local_numeric_actor_url(domain, uri) {
        let actor = account::find_by_id(&mut *conn, account_id)
            .await?
            .filter(Account::is_local)
            .filter(|account| account.uri.as_deref() == Some(uri));
        return Box::pin(if_public(&mut *conn, actor)).await;
    }
    let Some(username) = plamenu_ap::urls::parse_local_user_url(domain, uri) else {
        return Ok(None);
    };
    // Compatibility for pre-backfill test/upgrade rows only. Once `uri` has
    // been persisted it is the identity; a later handle rename must continue
    // resolving the old `/users/:name` URI by that exact stored value above.
    let actor = account::find_local_by_username(&mut *conn, username)
        .await?
        .filter(|account| account.uri.is_none());
    Box::pin(if_public(&mut *conn, actor)).await
}

/// Resolve exact local and gateway identities first. Only a local legacy row
/// without a persisted URI can match by handle. Check activation after choosing
/// the identity so an unpublished canonical actor still shadows a reused name.
pub async fn find_actor_ids(
    pool: &PgPool,
    domain: &str,
    uris: &[&str],
) -> Result<HashMap<String, i64>, DbError> {
    if uris.is_empty() {
        return Ok(HashMap::new());
    }
    let names: Vec<_> = uris
        .iter()
        .map(|uri| plamenu_ap::urls::parse_local_user_url(domain, uri).map(str::to_lowercase))
        .collect();
    let portable: Vec<_> = uris
        .iter()
        .map(|uri| Account::portable_uri_on(uri, domain))
        .collect();
    let uris: Vec<_> = uris.iter().map(|uri| (*uri).to_owned()).collect();
    let rows = sqlx::query!(
        r#"
        SELECT requested.uri AS "uri!", COALESCE(exact.id, legacy.id) AS "id!"
        FROM unnest($1::text[], $2::text[], $3::boolean[]) requested(uri, name, portable)
        LEFT JOIN accounts exact ON exact.uri=requested.uri AND (exact.domain IS NULL OR requested.portable)
        LEFT JOIN accounts legacy ON exact.id IS NULL AND legacy.domain IS NULL AND NOT legacy.is_internal
          AND legacy.uri IS NULL AND lower(legacy.username)=requested.name
        LEFT JOIN users u ON u.account_id=COALESCE(exact.id, legacy.id)
        WHERE COALESCE(exact.id, legacy.id) IS NOT NULL
          AND (u.id IS NULL OR (u.approved AND u.confirmed_at IS NOT NULL))
        "#,
        &uris,
        &names as &[Option<String>],
        &portable,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|row| (row.uri, row.id)).collect())
}

/// Hydrate profiles only for callers that need more than the local account ID.
pub async fn find_actors(
    pool: &PgPool,
    domain: &str,
    uris: &[&str],
) -> Result<HashMap<String, Account>, DbError> {
    let identities = find_actor_ids(pool, domain, uris).await?;
    let ids: Vec<_> = identities.values().copied().collect();
    let accounts: HashMap<_, _> = account::find_publicly_available_by_ids(pool, &ids)
        .await?
        .into_iter()
        .map(|actor| (actor.id, actor))
        .collect();
    Ok(identities
        .into_iter()
        .filter_map(|(uri, id)| accounts.get(&id).cloned().map(|actor| (uri, actor)))
        .collect())
}

#[must_use]
pub fn has_local_actor_shape(domain: &str, uri: &str) -> bool {
    plamenu_ap::urls::parse_local_user_url(domain, uri).is_some()
        || plamenu_ap::urls::parse_local_numeric_actor_url(domain, uri).is_some()
        || has_gateway_actor_shape(domain, uri)
}

fn has_gateway_actor_shape(domain: &str, uri: &str) -> bool {
    let prefix = format!("https://{domain}/.well-known/apgateway/");
    let Some((identity, actor_id)) = uri
        .strip_prefix(&prefix)
        .and_then(|path| path.split_once("/actors/"))
    else {
        return false;
    };
    identity.starts_with("did:key:")
        && !identity.contains('/')
        && !actor_id.is_empty()
        && !actor_id.contains(['/', '?', '#'])
}

#[cfg(test)]
mod tests {
    use super::has_local_actor_shape;

    #[test]
    fn gateway_actor_shape_does_not_match_owned_objects_or_collections() {
        let actor = "https://example.test/.well-known/apgateway/did:key:z6MkExample/actors/abc";
        assert!(has_local_actor_shape("example.test", actor));
        assert!(!has_local_actor_shape(
            "example.test",
            &format!("{actor}/objects/note")
        ));
        assert!(!has_local_actor_shape(
            "example.test",
            &format!("{actor}/inbox")
        ));
        assert!(!has_local_actor_shape("other.test", actor));
    }
}
