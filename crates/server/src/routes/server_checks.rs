//! Read-only server diagnostics shared by the staff dashboard and API.
//! Cache probe results before localization, never the caller's permissions.
use axum::{Json, extract::State};
use plamenu_db::role::{Role, permission};
use serde::Serialize;
use sqlx::migrate::Migrate;

use crate::{AppState, auth::AdminUser, error::ApiError, web::i18n::Locale};

#[derive(Serialize)]
pub(crate) struct Check {
    key: &'static str,
    pub status: &'static str,
    pub ignored: bool,
    severity: &'static str,
    category: &'static str,
    pub checked_at: String,
    pub title: String,
    pub explanation: String,
    pub setup_url: Option<&'static str>,
}

#[derive(Clone, Copy)]
enum Probe {
    Schema,
    Workers,
    Queue,
    Rules,
    Storage,
}

impl Probe {
    fn key(self) -> &'static str {
        match self {
            Self::Schema => "database_schema",
            Self::Workers => "workers",
            Self::Queue => "delivery_queue",
            Self::Rules => "rules",
            Self::Storage => "media_storage",
        }
    }

    async fn healthy(self, state: &AppState) -> Result<bool, ApiError> {
        Ok(match self {
            Self::Schema => {
                let mut conn = state.pool.acquire().await?;
                let applied = conn
                    .list_applied_migrations(&plamenu_db::MIGRATOR.table_name)
                    .await
                    .map_err(|e| ApiError::Internal(Box::new(e)))?;
                applied
                    .iter()
                    .map(|m| (m.version, m.checksum.as_ref()))
                    .eq(plamenu_db::MIGRATOR
                        .iter()
                        .map(|m| (m.version, m.checksum.as_ref())))
            }
            Self::Workers => state.workers.restart_looping().is_empty(),
            Self::Rules => !plamenu_db::rule::list_ordered(&state.pool)
                .await?
                .is_empty(),
            Self::Queue => {
                !sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM delivery_schedule
                   WHERE eligible_at < now() - interval '5 minutes') AS "stalled!""#
                )
                .fetch_one(&state.pool)
                .await?
            }
            Self::Storage => tokio::fs::metadata(&state.config.media_dir)
                .await
                .is_ok_and(|dir| dir.is_dir() && !dir.permissions().readonly()),
        })
    }

    async fn check(self, state: &AppState, locale: Locale) -> Check {
        let key = self.key();
        let cache_key = format!("server_checks/{key}");
        let cached = state.metrics_cache.get(&cache_key);
        let (status, checked_at) = if let Some(cached) = cached {
            (
                if cached["ok"] == true {
                    "ok"
                } else {
                    "pending"
                },
                cached["at"].as_str().unwrap_or_default().to_owned(),
            )
        } else {
            let result =
                tokio::time::timeout(super::READINESS_DB_TIMEOUT, self.healthy(state)).await;
            let at = time::OffsetDateTime::now_utc()
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default();
            let status = match result {
                Ok(Ok(ok)) => {
                    if !matches!(self, Self::Workers) {
                        state
                            .metrics_cache
                            .put(cache_key, serde_json::json!({"ok":ok, "at":at}));
                    }
                    if ok { "ok" } else { "pending" }
                }
                _ => "error",
            };
            (status, at)
        };
        let (severity, setup_url) = match self {
            Self::Rules => ("suggestion", Some("/admin/rules")),
            Self::Queue => ("warning", Some("/admin/instances#delivery-health")),
            _ => ("critical", None),
        };
        let resource = format!("staff-check-{}", key.replace('_', "-"));
        let help = format!("{resource}-help");
        let ignored = state
            .config
            .ignored_server_checks
            .iter()
            .any(|name| name == key);
        Check {
            key,
            status,
            severity,
            setup_url,
            checked_at,
            ignored,
            category: match status {
                _ if ignored => "ignored",
                "ok" => "completed",
                "error" => "error",
                _ => severity,
            },
            title: locale.plain(&resource),
            explanation: locale.plain(match status {
                "ok" => "staff-check-ok",
                "error" => "staff-check-error",
                _ => &help,
            }),
        }
    }
}

pub(crate) async fn checks(state: &AppState, role: &Role, locale: Locale) -> Vec<Check> {
    let mut checks = Vec::new();
    if !role.can(permission::VIEW_DASHBOARD) {
        return checks;
    }
    for (probe, required) in [
        (Probe::Schema, permission::VIEW_DEVOPS),
        (Probe::Queue, permission::MANAGE_FEDERATION),
        (Probe::Storage, permission::VIEW_DEVOPS),
        (Probe::Rules, permission::MANAGE_RULES),
        (Probe::Workers, permission::VIEW_DEVOPS),
    ] {
        if role.can(required) {
            checks.push(probe.check(state, locale).await);
        }
    }
    checks
}

pub(crate) async fn index(
    State(state): State<AppState>,
    admin: AdminUser,
    locale: Locale,
) -> Result<Json<Vec<Check>>, ApiError> {
    admin.require(permission::VIEW_DASHBOARD, false)?;
    Ok(Json(checks(&state, &admin.role, locale).await))
}
