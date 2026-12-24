//! Operator controls and diagnostics for bounded remote-history hydration.

use axum::Form;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use maud::html;
use plamenu_db::remote_history;
use plamenu_db::role::permission;
use serde::Deserialize;

use super::{WebAdmin, admin_shell};
use crate::AppState;
use crate::error::ApiError;
use crate::web::clock::zone_chip;
use crate::web::session::csrf_rejection;

#[derive(Deserialize, Default)]
pub struct PageQuery {
    flash: Option<String>,
}

#[allow(clippy::too_many_lines, reason = "single operator diagnostics page")]
pub async fn index(
    State(state): State<AppState>,
    admin: WebAdmin,
    Query(query): Query<PageQuery>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_FEDERATION)?;
    let settings = remote_history::settings(&state.pool)
        .await
        .map_err(api_err)?;
    let diagnostics = remote_history::diagnostics(&state.pool)
        .await
        .map_err(api_err)?;
    let metrics = crate::remote_history::metrics();
    let enabled_label = if settings.enabled {
        &admin.user.locale.text("staff-enabled")
    } else {
        &admin.user.locale.text("staff-disabled")
    };
    let body = html! {
        @if query.flash.as_deref() == Some("saved") {
            p.admin-flash role="status" { (admin.user.locale.text("staff-remote-history-settings-saved")) }
        }
        @if query.flash.as_deref() == Some("pruned") {
            p.admin-flash role="status" { (admin.user.locale.text("staff-one-bounded-remote-history-prune-batch-completed")) }
        }
        div.admin-history__intro {
            div {
                p.admin__lead {
                    (admin.user.locale.text("staff-demand-driven-hydration-fills-gaps-on-remote-profiles-without-turning"))
                }
                p.settings-field__hint {
                    (admin.user.locale.text("staff-each-job-fetches-one-outbox-envelope-and-one-page-of"))
                }
            }
            span.admin-badge class=(if settings.enabled { "is-pending" } else { "is-disabled" }) {
                (enabled_label)
            }
        }
        div.admin__stats aria-label=(admin.user.locale.text("staff-remote-history-overview")) {
            (stat(&admin.user.locale.text("staff-pending"), &diagnostics.pending_jobs.to_string()))
            (stat(&admin.user.locale.text("staff-in-progress"), &diagnostics.leased_jobs.to_string()))
            (stat(&admin.user.locale.text("staff-cached-posts"), &diagnostics.history_statuses.to_string()))
            (stat(&admin.user.locale.text("staff-stored-text"), &human_bytes(diagnostics.history_bytes)))
            (stat(&admin.user.locale.text("staff-average-job"), &admin.user.locale.plain_with("staff-milliseconds", &[("value",metrics.average_job_ms.to_string())].into_iter().collect())))
            (stat(&admin.user.locale.text("staff-intent-to-first-post"), &admin.user.locale.plain_with("staff-milliseconds", &[("value",metrics.average_intent_to_first_ms.to_string())].into_iter().collect())))
        }

        div.admin-history__controls {
            form.admin-history__card method="post" action="/web/admin/remote-history" {
                input type="hidden" name="csrf" value=(admin.user.csrf);
                h3 { (admin.user.locale.text("staff-hydration-policy")) }
                label.admin-check id="setting-enabled" {
                    input type="checkbox" name="enabled" value="1" checked[settings.enabled];
                    span { strong { (admin.user.locale.text("staff-enable-remote-history-hydration")) } }
                }
                p.settings-field__hint {
                    (admin.user.locale.text("staff-the-kill-switch-stops-new-claims-immediately-queued-jobs-remain"))
                }
                label id="setting-retention-days" {
                    (admin.user.locale.text("staff-cold-history-retention"))
                    span.admin-history__number {
                        input type="number" name="retention_days" min="1" max="3650"
                            value=(settings.retention_days) required;
                        span { (admin.user.locale.text("staff-unit-days")) }
                    }
                    span.settings-field__hint {
                        (admin.user.locale.text("staff-posts-involved-in-local-interactions-and-conversations-are-preserved"))
                    }
                }
                label.admin-check id="setting-bare-iri-enabled" {
                    input type="checkbox" name="bare_iri_enabled" value="1"
                        checked[settings.bare_iri_enabled];
                    span { strong { (admin.user.locale.text("staff-resolve-bare-item-iris")) } }
                }
                p.settings-field__hint {
                    (admin.user.locale.text("staff-compatibility-mode-adds-at-most-five-same-origin-item-requests"))
                }
                div.admin-actions { button type="submit" { (admin.user.locale.text("staff-save-settings")) } }
            }
            form.admin-history__card method="post" action="/web/admin/remote-history/prune" {
                input type="hidden" name="csrf" value=(admin.user.csrf);
                h3 { (admin.user.locale.text("staff-storage-maintenance")) }
                p {
                    (admin.user.locale.text("staff-remove-one-bounded-batch-of-stale-cold-posts-while-preserving"))
                }
                p.settings-field__hint {
                    (admin.user.locale.text("staff-at-most-200-rows-are-removed-associated-media-cleanup-is"))
                }
                div.admin-actions { button type="submit" { (admin.user.locale.text("staff-prune-one-batch")) } }
            }
        }

        section.admin-history__section {
            h3 { (admin.user.locale.text("staff-process-counters")) }
            dl.admin-history__metrics {
                div { dt { (admin.user.locale.text("staff-requested")) } dd { (metrics.requested) } }
                div { dt { (admin.user.locale.text("staff-enqueued")) } dd { (metrics.enqueued) } }
                div { dt { (admin.user.locale.text("staff-coalesced")) } dd { (metrics.coalesced) } }
                div { dt { (admin.user.locale.text("staff-completed")) } dd { (metrics.completed) } }
                div { dt { (admin.user.locale.text("staff-failed")) } dd { (metrics.failed) } }
                div { dt { (admin.user.locale.text("staff-pages")) } dd { (metrics.pages) } }
                div { dt { (admin.user.locale.text("staff-accepted-posts")) } dd { (metrics.accepted) } }
                div { dt { (admin.user.locale.text("staff-fetched-bytes")) } dd { (human_bytes(i64::try_from(metrics.bytes).unwrap_or(i64::MAX))) } }
                div { dt { (admin.user.locale.text("staff-iri-requests")) } dd { (metrics.iri_dereferences) } }
                div { dt { (admin.user.locale.text("staff-pruned")) } dd { (metrics.pruned) } }
            }
        }
        (zone_chip(admin.clock()))
        @if !diagnostics.top_origins.is_empty() {
            section.admin-history__section {
                h3 { (admin.user.locale.text("staff-queued-origins")) }
                div.table-scroll tabindex="0" {
                    table.admin-table {
                        thead { tr { th { (admin.user.locale.text("staff-origin")) } th { (admin.user.locale.text("staff-jobs")) } th { (admin.user.locale.text("staff-oldest")) } } }
                        tbody {
                            @for origin in &diagnostics.top_origins {
                                tr {
                                    td { code { (origin.origin) } }
                                    td.is-num { (origin.queued) }
                                    td.is-tight { (admin.clock().element_absolute(origin.oldest_job_at)) }
                                }
                            }
                        }
                    }
                }
            }
        }
        @if !diagnostics.top_storage_origins.is_empty() {
            section.admin-history__section {
                h3 { (admin.user.locale.text("staff-cold-storage-by-origin")) }
                div.table-scroll tabindex="0" {
                    table.admin-table {
                        thead { tr { th { (admin.user.locale.text("staff-origin")) } th { (admin.user.locale.text("staff-posts")) } th { (admin.user.locale.text("staff-text")) } } }
                        tbody {
                            @for origin in &diagnostics.top_storage_origins {
                                tr {
                                    td { code { (origin.origin) } }
                                    td.is-num { (origin.statuses) }
                                    td.is-num { (human_bytes(origin.bytes)) }
                                }
                            }
                        }
                    }
                }
            }
        }
        @if !diagnostics.failures.is_empty() {
            section.admin-history__section {
                h3 { (admin.user.locale.text("staff-persisted-actor-failures")) }
                ul.admin-history__reasons {
                @for failure in &diagnostics.failures {
                    li { code { (failure.class) } strong { (failure.actors) } }
                }
                }
            }
        }
        @if !metrics.reasons.is_empty() {
            section.admin-history__section {
                h3 { (admin.user.locale.text("staff-since-process-start-reasons")) }
                ul.admin-history__reasons {
                    @for (name, count) in &metrics.reasons {
                        li { code { (name) } strong { (count) } }
                    }
                }
            }
        }
    };
    Ok(admin_shell(
        &admin,
        "/admin/remote-history",
        &admin.user.locale.text("staff-remote-history"),
        &body,
    )
    .into_response())
}

fn stat(label: &str, value: &str) -> maud::Html {
    html! {
        div.admin-stat {
            span.admin-stat__value { (value) }
            span.admin-stat__label { (label) }
        }
    }
}

fn human_bytes(bytes: i64) -> String {
    let bytes = u64::try_from(bytes).unwrap_or(0);
    for (unit, size) in [
        ("GB", 1_073_741_824_u64),
        ("MB", 1_048_576_u64),
        ("KB", 1024_u64),
    ] {
        if bytes >= size {
            let whole = bytes / size;
            let decimal = (bytes % size).saturating_mul(10) / size;
            return format!("{whole}.{decimal} {unit}");
        }
    }
    format!("{bytes} B")
}

#[derive(Deserialize)]
pub struct SettingsForm {
    csrf: String,
    enabled: Option<String>,
    retention_days: i32,
    bare_iri_enabled: Option<String>,
}

pub async fn save(
    State(state): State<AppState>,
    admin: WebAdmin,
    Form(form): Form<SettingsForm>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_FEDERATION)?;
    if !admin.user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    remote_history::save_settings(
        &state.pool,
        form.enabled.is_some(),
        form.retention_days,
        form.bare_iri_enabled.is_some(),
    )
    .await
    .map_err(api_err)?;
    Ok((
        StatusCode::SEE_OTHER,
        [(header::LOCATION, "/admin/remote-history?flash=saved")],
    )
        .into_response())
}

fn api_err(error: plamenu_db::DbError) -> Response {
    ApiError::from(error).into_response()
}

#[derive(Deserialize)]
pub struct PruneForm {
    csrf: String,
}

pub async fn prune(
    State(state): State<AppState>,
    admin: WebAdmin,
    Form(form): Form<PruneForm>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_FEDERATION)?;
    if !admin.user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    let settings = remote_history::settings(&state.pool)
        .await
        .map_err(api_err)?;
    let pruned = remote_history::prune(&state.pool, settings.retention_days, 200)
        .await
        .map_err(api_err)?;
    crate::remote_history::record_pruned(pruned);
    Ok((
        StatusCode::SEE_OTHER,
        [(header::LOCATION, "/admin/remote-history?flash=pruned")],
    )
        .into_response())
}
