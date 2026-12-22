//! Admin account moderation views (Mastodon's `Admin::AccountFilter` +
//! `REST::Admin::AccountSerializer`). An [`AdminAccountView`] pairs the public
//! [`Account`] with the moderation overlay an admin sees: the local user's
//! email/confirmation/approval/disabled state and assigned role.

use sqlx::PgPool;
use time::OffsetDateTime;

use crate::DbError;
use crate::account::{self, Account};
use crate::role::Role;

/// An account as seen through the admin moderation lens. The overlay fields are
/// `None`/`false` for remote accounts (which have no local `users` row).
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "Mastodon's independent admin account flags are a compatibility surface"
)]
pub struct AdminAccountView {
    pub account: Account,
    /// A remotely-owned identity registered as an account on this instance.
    pub portable: bool,
    /// Whether a local `users` row backs this account.
    pub has_user: bool,
    pub email: Option<String>,
    pub confirmed_at: Option<OffsetDateTime>,
    pub approved: bool,
    pub disabled: bool,
    pub locale: Option<String>,
    /// The address observed on the original registration request. This is
    /// distinct from [`Self::ips`], which also contains later successful
    /// login addresses and may outlive the signup address's retention window.
    pub sign_up_ip: Option<String>,
    pub invite_request_text: Option<String>,
    /// The OAuth application that submitted the registration, when that app
    /// still exists.
    pub created_by_application_id: Option<i64>,
    pub sign_up_application: Option<String>,
    pub sign_up_invite: Option<AdminSignupInvite>,
    pub confirmation_sent_at: Option<OffsetDateTime>,
    pub time_zone: Option<String>,
    /// Proof that the configured minimum-age gate passed. The submitted birth
    /// date itself is deliberately never stored.
    pub age_verified_at: Option<OffsetDateTime>,
    pub ips: Vec<AdminAccountIp>,
    pub role: Option<Role>,
}

/// The invite attached to a registration, with enough attribution for the
/// account moderation page to link back to the inviter.
#[derive(Debug, Clone)]
pub struct AdminSignupInvite {
    pub code: String,
    pub inviter_account_id: Option<i64>,
    pub inviter_username: Option<String>,
}

/// A distinct IP address used by a local user, with its latest observed use.
/// This mirrors Mastodon's `user_ips` database view.
#[derive(Debug, Clone)]
pub struct AdminAccountIp {
    pub ip: String,
    pub used_at: OffsetDateTime,
}

/// Filters for [`list`] — Mastodon's `Admin::AccountFilter` keys, already
/// normalized (the v1/v2 controllers translate their param spellings into
/// these). `username`/`display_name`/`email` are `ILIKE` patterns supplied by
/// the caller (Mastodon matches case-insensitively).
#[derive(Debug, Default, Clone)]
pub struct AdminAccountFilter {
    /// `"local"` or `"remote"`; `None` for either.
    pub origin: Option<String>,
    /// `active`/`pending`/`disabled`/`silenced`/`suspended`/`sensitized`.
    pub status: Option<String>,
    pub by_domain: Option<String>,
    pub username: Option<String>,
    pub display_name: Option<String>,
    pub email: Option<String>,
    /// Plamenu's moderation search across registration and identity metadata.
    /// This is an `ILIKE` pattern supplied by the caller; Mastodon-compatible
    /// API handlers leave it unset.
    pub search: Option<String>,
    /// Restrict to accounts whose user holds one of these roles; empty = any.
    pub role_ids: Vec<i64>,
    pub ip: Option<String>,
    /// User id of the invite issuer, as in Mastodon's `Invite.user_id`.
    pub invited_by: Option<i64>,
    pub max_id: Option<i64>,
    pub since_id: Option<i64>,
    pub min_id: Option<i64>,
    pub limit: i64,
}

/// Lists accounts matching `filter`, newest id first (oldest first when
/// `min_id` is set, like Mastodon's keyset pagination). Overlay data is loaded
/// alongside so the serializer needs no further queries.
pub async fn list(
    pool: &PgPool,
    filter: &AdminAccountFilter,
) -> Result<Vec<AdminAccountView>, DbError> {
    let ids = ids(pool, filter).await?;

    by_ids(pool, &ids).await
}

/// Load private account overlays once and preserve the requested ID order.
pub async fn by_ids(pool: &PgPool, ids: &[i64]) -> Result<Vec<AdminAccountView>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut accounts: std::collections::HashMap<_, _> = account::find_by_ids(pool, ids)
        .await?
        .into_iter()
        .map(|account| (account.id, account))
        .collect();
    let mut overlays = overlay_for(pool, ids).await?;
    Ok(ids
        .iter()
        .filter_map(|id| {
            let account = accounts.remove(id)?;
            Some(overlays.remove(id).unwrap_or_default().into_view(account))
        })
        .collect())
}

/// Returns matching account ids in the same keyset order as [`list`]. This is
/// also used by the web moderation confirmation step to snapshot an exact,
/// bounded set without loading sensitive registration overlays twice.
pub async fn ids(pool: &PgPool, filter: &AdminAccountFilter) -> Result<Vec<i64>, DbError> {
    let ascending = filter.min_id.is_some();
    sqlx::query_scalar::<_, i64>(
        r"
        SELECT a.id
        FROM accounts a
        LEFT JOIN users u ON u.account_id = a.id
        LEFT JOIN oauth_apps signup_app ON signup_app.id = u.created_by_application_id
        WHERE NOT a.is_internal
          AND ($1::text IS NULL
                OR ($1 = 'local'  AND (a.domain IS NULL OR a.portable))
                OR ($1 = 'remote' AND a.domain IS NOT NULL AND NOT a.portable))
          AND ($2::text IS NULL
                OR ($2 = 'active'     AND a.suspended_at IS NULL)
                OR ($2 = 'pending'    AND u.approved = false)
                OR ($2 = 'disabled'   AND u.disabled = true)
                OR ($2 = 'silenced'   AND a.silenced_at IS NOT NULL)
                OR ($2 = 'suspended'  AND a.suspended_at IS NOT NULL)
                OR ($2 = 'sensitized' AND a.sensitized_at IS NOT NULL))
          AND ($3::text IS NULL OR lower(a.domain) = lower($3))
          AND ($4::text IS NULL OR a.username ILIKE $4)
          AND ($5::text IS NULL OR a.display_name ILIKE $5)
          AND ($6::text IS NULL OR u.email ILIKE $6)
          AND (cardinality($7::bigint[]) = 0 OR u.role_id = ANY($7))
          AND ($8::bigint IS NULL OR a.id < $8)
          AND ($9::bigint IS NULL OR a.id > $9)
          AND ($10::bigint IS NULL OR a.id > $10)
          AND ($12::text IS NULL OR
               a.username ILIKE $12 OR
               a.display_name ILIKE $12 OR
               u.email ILIKE $12 OR
               u.invite_request_text ILIKE $12 OR
               u.sign_up_ip ILIKE $12 OR
               u.locale ILIKE $12 OR
               signup_app.name ILIKE $12)
          AND ($15::bigint IS NULL OR EXISTS (
               SELECT 1 FROM invites i WHERE i.id=u.invite_id AND i.user_id=$15))
          AND ($14::text IS NULL OR EXISTS (
               SELECT 1 FROM (
                    SELECT u.sign_up_ip AS ip
                    UNION ALL
                    SELECT la.ip FROM login_activities la WHERE la.user_id=u.id AND la.success
               ) known_ips WHERE CASE WHEN pg_input_is_valid(ip, 'inet')
                    THEN ip::inet <<= $14::text::inet ELSE false END))
        ORDER BY a.id * (CASE WHEN $11 THEN 1 ELSE -1 END)
        LIMIT $13
        ",
    )
    .bind(&filter.origin)
    .bind(&filter.status)
    .bind(&filter.by_domain)
    .bind(&filter.username)
    .bind(&filter.display_name)
    .bind(&filter.email)
    .bind(&filter.role_ids)
    .bind(filter.max_id)
    .bind(filter.since_id)
    .bind(filter.min_id)
    .bind(ascending)
    .bind(&filter.search)
    .bind(filter.limit)
    .bind(&filter.ip)
    .bind(filter.invited_by)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Count and newest id for a filter. Pagination cursors are honored, allowing
/// callers to impose a snapshot boundary while deliberately ignoring `limit`.
pub async fn stats(
    pool: &PgPool,
    filter: &AdminAccountFilter,
) -> Result<(i64, Option<i64>), DbError> {
    sqlx::query_as::<_, (i64, Option<i64>)>(
        r"
        SELECT COUNT(*)::bigint, MAX(a.id)
        FROM accounts a
        LEFT JOIN users u ON u.account_id = a.id
        LEFT JOIN oauth_apps signup_app ON signup_app.id = u.created_by_application_id
        WHERE NOT a.is_internal
          AND ($1::text IS NULL
                OR ($1 = 'local'  AND (a.domain IS NULL OR a.portable))
                OR ($1 = 'remote' AND a.domain IS NOT NULL AND NOT a.portable))
          AND ($2::text IS NULL
                OR ($2 = 'active'     AND a.suspended_at IS NULL)
                OR ($2 = 'pending'    AND u.approved = false)
                OR ($2 = 'disabled'   AND u.disabled = true)
                OR ($2 = 'silenced'   AND a.silenced_at IS NOT NULL)
                OR ($2 = 'suspended'  AND a.suspended_at IS NOT NULL)
                OR ($2 = 'sensitized' AND a.sensitized_at IS NOT NULL))
          AND ($3::text IS NULL OR lower(a.domain) = lower($3))
          AND ($4::text IS NULL OR a.username ILIKE $4)
          AND ($5::text IS NULL OR a.display_name ILIKE $5)
          AND ($6::text IS NULL OR u.email ILIKE $6)
          AND (cardinality($7::bigint[]) = 0 OR u.role_id = ANY($7))
          AND ($8::bigint IS NULL OR a.id < $8)
          AND ($9::bigint IS NULL OR a.id > $9)
          AND ($10::bigint IS NULL OR a.id > $10)
          AND ($11::text IS NULL OR
               a.username ILIKE $11 OR
               a.display_name ILIKE $11 OR
               u.email ILIKE $11 OR
               u.invite_request_text ILIKE $11 OR
               u.sign_up_ip ILIKE $11 OR
               u.locale ILIKE $11 OR
               signup_app.name ILIKE $11)
          AND ($13::bigint IS NULL OR EXISTS (
               SELECT 1 FROM invites i WHERE i.id=u.invite_id AND i.user_id=$13))
          AND ($12::text IS NULL OR EXISTS (
               SELECT 1 FROM (
                    SELECT u.sign_up_ip AS ip
                    UNION ALL
                    SELECT la.ip FROM login_activities la WHERE la.user_id=u.id AND la.success
               ) known_ips WHERE CASE WHEN pg_input_is_valid(ip, 'inet')
                    THEN ip::inet <<= $12::text::inet ELSE false END))
        ",
    )
    .bind(&filter.origin)
    .bind(&filter.status)
    .bind(&filter.by_domain)
    .bind(&filter.username)
    .bind(&filter.display_name)
    .bind(&filter.email)
    .bind(&filter.role_ids)
    .bind(filter.max_id)
    .bind(filter.since_id)
    .bind(filter.min_id)
    .bind(&filter.search)
    .bind(&filter.ip)
    .bind(filter.invited_by)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

/// Outcome counters for one materialized bulk-selection snapshot.
#[derive(Debug, Clone, Copy)]
pub struct BulkSelectionStats {
    pub total: i64,
    pub rejected: i64,
    pub skipped: i64,
    pub failed: i64,
    pub pending: i64,
}

/// Materializes an exact account-id selection for later confirmation and
/// chunked execution. Expired abandoned selections are opportunistically
/// removed; completed selections are removed after reporting.
pub async fn create_bulk_selection(
    pool: &PgPool,
    token: &str,
    moderator_account_id: i64,
    account_ids: &[i64],
) -> Result<i64, DbError> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "DELETE FROM admin_account_bulk_selections
         WHERE created_at < now() - interval '24 hours'",
    )
    .execute(&mut *tx)
    .await?;
    let result = sqlx::query(
        "INSERT INTO admin_account_bulk_selections
             (token, moderator_account_id, account_id)
         SELECT $1, $2, id
         FROM unnest($3::bigint[]) AS selected(id)
         ON CONFLICT DO NOTHING",
    )
    .bind(token)
    .bind(moderator_account_id)
    .bind(account_ids)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(i64::try_from(result.rows_affected()).unwrap_or(i64::MAX))
}

/// The next bounded set of unresolved ids in a materialized selection.
pub async fn bulk_selection_next(
    pool: &PgPool,
    token: &str,
    moderator_account_id: i64,
    limit: i64,
) -> Result<Vec<i64>, DbError> {
    sqlx::query_scalar::<_, i64>(
        "SELECT account_id
         FROM admin_account_bulk_selections
         WHERE token = $1 AND moderator_account_id = $2 AND outcome IS NULL
         ORDER BY account_id
         LIMIT $3",
    )
    .bind(token)
    .bind(moderator_account_id)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(Into::into)
}

/// Marks a target that was skipped or failed outside the atomic delete path.
pub async fn mark_bulk_selection(
    pool: &PgPool,
    token: &str,
    moderator_account_id: i64,
    account_id: i64,
    outcome: &str,
) -> Result<(), DbError> {
    sqlx::query(
        "UPDATE admin_account_bulk_selections
         SET outcome = $4
         WHERE token = $1 AND moderator_account_id = $2
           AND account_id = $3 AND outcome IS NULL
           AND $4 IN ('skipped', 'failed')",
    )
    .bind(token)
    .bind(moderator_account_id)
    .bind(account_id)
    .bind(outcome)
    .execute(pool)
    .await?;
    Ok(())
}

/// Aggregate progress for the confirmation, progress, and result UI.
pub async fn bulk_selection_stats(
    pool: &PgPool,
    token: &str,
    moderator_account_id: i64,
) -> Result<Option<BulkSelectionStats>, DbError> {
    let row = sqlx::query_as::<_, (i64, i64, i64, i64, i64)>(
        "SELECT COUNT(*)::bigint,
                COUNT(*) FILTER (WHERE outcome = 'rejected')::bigint,
                COUNT(*) FILTER (WHERE outcome = 'skipped')::bigint,
                COUNT(*) FILTER (WHERE outcome = 'failed')::bigint,
                COUNT(*) FILTER (WHERE outcome IS NULL)::bigint
         FROM admin_account_bulk_selections
         WHERE token = $1 AND moderator_account_id = $2",
    )
    .bind(token)
    .bind(moderator_account_id)
    .fetch_one(pool)
    .await?;
    if row.0 == 0 {
        return Ok(None);
    }
    Ok(Some(BulkSelectionStats {
        total: row.0,
        rejected: row.1,
        skipped: row.2,
        failed: row.3,
        pending: row.4,
    }))
}

/// Removes a completed or cancelled materialized selection.
pub async fn delete_bulk_selection(
    pool: &PgPool,
    token: &str,
    moderator_account_id: i64,
) -> Result<(), DbError> {
    sqlx::query(
        "DELETE FROM admin_account_bulk_selections
         WHERE token = $1 AND moderator_account_id = $2",
    )
    .bind(token)
    .bind(moderator_account_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// A single account's admin view, or `None` when the id is unknown.
pub async fn show(pool: &PgPool, account_id: i64) -> Result<Option<AdminAccountView>, DbError> {
    let Some(account) = account::find_by_id(pool, account_id).await? else {
        return Ok(None);
    };
    let overlay = overlay_for(pool, &[account_id])
        .await?
        .remove(&account_id)
        .unwrap_or_default();
    Ok(Some(overlay.into_view(account)))
}

/// The per-account overlay (user + role columns), before being paired with the
/// public account.
#[derive(Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "query overlay mirrors independent persisted account and user flags"
)]
struct Overlay {
    portable: bool,
    has_user: bool,
    email: Option<String>,
    confirmed_at: Option<OffsetDateTime>,
    approved: bool,
    disabled: bool,
    locale: Option<String>,
    sign_up_ip: Option<String>,
    invite_request_text: Option<String>,
    created_by_application_id: Option<i64>,
    sign_up_application: Option<String>,
    sign_up_invite: Option<AdminSignupInvite>,
    confirmation_sent_at: Option<OffsetDateTime>,
    time_zone: Option<String>,
    age_verified_at: Option<OffsetDateTime>,
    ips: Vec<AdminAccountIp>,
    role: Option<Role>,
}

impl Overlay {
    fn into_view(self, account: Account) -> AdminAccountView {
        AdminAccountView {
            account,
            portable: self.portable,
            has_user: self.has_user,
            email: self.email,
            confirmed_at: self.confirmed_at,
            approved: self.approved,
            disabled: self.disabled,
            locale: self.locale,
            sign_up_ip: self.sign_up_ip,
            invite_request_text: self.invite_request_text,
            created_by_application_id: self.created_by_application_id,
            sign_up_application: self.sign_up_application,
            sign_up_invite: self.sign_up_invite,
            confirmation_sent_at: self.confirmation_sent_at,
            time_zone: self.time_zone,
            age_verified_at: self.age_verified_at,
            ips: self.ips,
            role: self.role,
        }
    }
}

/// Batch-loads the user/role overlay for a set of account ids.
async fn overlay_for(
    pool: &PgPool,
    account_ids: &[i64],
) -> Result<std::collections::HashMap<i64, Overlay>, DbError> {
    let mut ips = ips_for(pool, account_ids).await?;
    let rows = sqlx::query!(
        r#"
        SELECT a.id AS "account_id!",
               a.portable     AS "portable!",
               u.id            AS "user_id?",
               u.email         AS "email?",
               u.confirmed_at  AS "confirmed_at?",
               u.approved      AS "approved?",
               u.disabled      AS "disabled?",
               u.locale        AS "locale?",
               u.sign_up_ip AS "sign_up_ip?", u.invite_request_text AS "invite_request_text?",
               u.created_by_application_id AS "created_by_application_id?", signup_app.name AS "sign_up_application?", signup_invite.code AS "invite_code?",
               inviter_account.id AS "inviter_account_id?", inviter_account.username AS "inviter_username?",
               u.confirmation_sent_at AS "confirmation_sent_at?", u.time_zone AS "time_zone?", u.age_verified_at AS "age_verified_at?",
               r.id            AS "role_id?",
               r.name          AS "role_name?",
               r.color         AS "role_color?",
               r.position      AS "role_position?",
               r.permissions   AS "role_permissions?",
               r.highlighted   AS "role_highlighted?",
               r.created_at    AS "role_created_at?",
               r.updated_at    AS "role_updated_at?"
        FROM accounts a
        LEFT JOIN users u ON u.account_id = a.id
        LEFT JOIN user_roles r ON r.id = u.role_id
        LEFT JOIN oauth_apps signup_app ON signup_app.id = u.created_by_application_id
        LEFT JOIN invites signup_invite ON signup_invite.id = u.invite_id
        LEFT JOIN users inviter_user ON inviter_user.id = signup_invite.user_id
        LEFT JOIN accounts inviter_account ON inviter_account.id = inviter_user.account_id
        WHERE a.id = ANY($1)
        "#,
        account_ids,
    )
    .fetch_all(pool)
    .await?;

    let mut map = std::collections::HashMap::with_capacity(rows.len());
    for row in rows {
        let sign_up_invite = signup_invite(
            row.invite_code,
            row.inviter_account_id,
            row.inviter_username,
        );
        let role = match (
            row.role_id,
            row.role_name,
            row.role_color,
            row.role_position,
            row.role_permissions,
            row.role_highlighted,
            row.role_created_at,
            row.role_updated_at,
        ) {
            (
                Some(id),
                Some(name),
                Some(color),
                Some(position),
                Some(permissions),
                Some(highlighted),
                Some(created_at),
                Some(updated_at),
            ) => Some(Role {
                id,
                name,
                color,
                position,
                permissions,
                highlighted,
                created_at,
                updated_at,
            }),
            _ => None,
        };
        map.insert(
            row.account_id,
            Overlay {
                portable: row.portable,
                has_user: row.user_id.is_some(),
                email: row.email,
                confirmed_at: row.confirmed_at,
                approved: row.approved.unwrap_or(false),
                disabled: row.disabled.unwrap_or(false),
                locale: row.locale,
                sign_up_ip: row.sign_up_ip,
                invite_request_text: row.invite_request_text,
                created_by_application_id: row.created_by_application_id,
                sign_up_application: row.sign_up_application,
                sign_up_invite,
                confirmation_sent_at: row.confirmation_sent_at,
                time_zone: row.time_zone,
                age_verified_at: row.age_verified_at,
                ips: ips.remove(&row.account_id).unwrap_or_default(),
                role,
            },
        );
    }
    Ok(map)
}

fn signup_invite(
    code: Option<String>,
    inviter_account_id: Option<i64>,
    inviter_username: Option<String>,
) -> Option<AdminSignupInvite> {
    code.map(|code| AdminSignupInvite {
        code,
        inviter_account_id,
        inviter_username,
    })
}

async fn ips_for(
    pool: &PgPool,
    account_ids: &[i64],
) -> Result<std::collections::HashMap<i64, Vec<AdminAccountIp>>, DbError> {
    let rows = sqlx::query!(
        r#"
        WITH user_ips AS (
            SELECT u.account_id,
                   u.sign_up_ip AS ip,
                   u.created_at AS used_at
            FROM users u
            WHERE u.account_id = ANY($1)
              AND u.sign_up_ip IS NOT NULL
            UNION ALL
            SELECT u.account_id,
                   la.ip,
                   la.created_at AS used_at
            FROM users u
            JOIN login_activities la ON la.user_id = u.id
            WHERE u.account_id = ANY($1)
              AND la.success
              AND la.ip IS NOT NULL
        ),
        deduped AS (
            SELECT account_id, ip, max(used_at) AS used_at
            FROM user_ips
            GROUP BY account_id, ip
        )
        SELECT account_id AS "account_id!",
               ip AS "ip!",
               used_at AS "used_at!"
        FROM deduped
        ORDER BY account_id, used_at DESC
        "#,
        account_ids,
    )
    .fetch_all(pool)
    .await?;

    let mut map: std::collections::HashMap<i64, Vec<AdminAccountIp>> =
        std::collections::HashMap::new();
    for row in rows {
        map.entry(row.account_id).or_default().push(AdminAccountIp {
            ip: row.ip,
            used_at: row.used_at,
        });
    }
    Ok(map)
}
