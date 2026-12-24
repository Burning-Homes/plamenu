//! Optional post-level place. Never resolve these remote identifiers on read.
use std::collections::HashMap;

use sqlx::PgExecutor;

use crate::DbError;

#[derive(Clone, Debug, Default, PartialEq, sqlx::FromRow)]
pub struct StatusPlace {
    pub status_id: i64,
    pub name: Option<String>,
    pub locality: Option<String>,
    pub region: Option<String>,
    pub country: Option<String>,
    pub street: Option<String>,
    pub postal_code: Option<String>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub radius_m: Option<f64>,
    pub place_uri: Option<String>,
    pub aliases: Vec<String>,
}

pub async fn for_statuses<'e>(
    executor: impl PgExecutor<'e>,
    ids: &[i64],
) -> Result<HashMap<i64, StatusPlace>, DbError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows =
        sqlx::query_as::<_, StatusPlace>("SELECT * FROM status_places WHERE status_id = ANY($1)")
            .bind(ids)
            .fetch_all(executor)
            .await?;
    Ok(rows.into_iter().map(|row| (row.status_id, row)).collect())
}

pub async fn find<'e>(
    executor: impl PgExecutor<'e>,
    id: i64,
) -> Result<Option<StatusPlace>, DbError> {
    Ok(
        sqlx::query_as("SELECT * FROM status_places WHERE status_id = $1")
            .bind(id)
            .fetch_optional(executor)
            .await?,
    )
}

pub async fn upsert<'e>(executor: impl PgExecutor<'e>, place: &StatusPlace) -> Result<(), DbError> {
    let sql = "INSERT INTO status_places
        (status_id,name,locality,region,country,street,postal_code,latitude,longitude,radius_m,place_uri,aliases)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
        ON CONFLICT (status_id) DO UPDATE SET
        name=EXCLUDED.name, locality=EXCLUDED.locality, region=EXCLUDED.region,
        country=EXCLUDED.country, street=EXCLUDED.street, postal_code=EXCLUDED.postal_code,
        latitude=EXCLUDED.latitude, longitude=EXCLUDED.longitude, radius_m=EXCLUDED.radius_m,
        place_uri=EXCLUDED.place_uri, aliases=EXCLUDED.aliases";
    sqlx::query(sql)
        .bind(place.status_id)
        .bind(&place.name)
        .bind(&place.locality)
        .bind(&place.region)
        .bind(&place.country)
        .bind(&place.street)
        .bind(&place.postal_code)
        .bind(place.latitude)
        .bind(place.longitude)
        .bind(place.radius_m)
        .bind(&place.place_uri)
        .bind(&place.aliases)
        .execute(executor)
        .await?;
    Ok(())
}

pub async fn remove<'e>(executor: impl PgExecutor<'e>, id: i64) -> Result<(), DbError> {
    sqlx::query("DELETE FROM status_places WHERE status_id = $1")
        .bind(id)
        .execute(executor)
        .await?;
    Ok(())
}

/// Guard a targeted repair against a concurrent edit, visibility change or deletion.
pub async fn lock_unchanged(
    conn: &mut crate::PgConnection,
    stored: &crate::status::Status,
) -> Result<bool, DbError> {
    let sql = "SELECT id FROM statuses WHERE id=$1 AND uri=$2 AND account_id=$3 AND updated_at=$4
         AND visibility='public' AND deleted_at IS NULL FOR UPDATE -- STUBFILTER: never repair a stub";
    Ok(sqlx::query_scalar::<_, i64>(sql)
        .bind(stored.id)
        .bind(&stored.uri)
        .bind(stored.account_id)
        .bind(stored.updated_at)
        .fetch_optional(conn)
        .await?
        .is_some())
}
