//! The first-party admin dashboard — a server-rendered moderation UI over the
//! Admin data, the browser counterpart to the `/api/v1|v2/admin/*` REST
//! surface.
//!
//! Authentication reuses the ordinary cookie session ([`WebUser`]): the admin
//! is the operator sitting at their own browser, so gating is **role-based
//! only** — the `WebAdmin` extractor loads the signed-in user's moderation
//! role, and each page asserts the specific permission it needs. There is no
//! OAuth-scope check here (the web session carries `read write follow push`,
//! not `admin:*`); that mirrors Mastodon, where the admin web UI is gated by
//! `authorize_with_role` and doorkeeper scopes apply only to API apps.

mod accounts;
mod announcements;
mod appeals;
mod audit_log;
mod custom_emojis;
mod discovery;
mod federation_debug;
mod groups;
mod instances;
mod invites;
mod music_jobs;
mod policy;
mod relays;
mod remote_history;
mod reports;
mod roles;
mod rules;
mod settings;
mod tags;
mod terms;
mod trends;
mod username_blocks;
mod warning_presets;
mod webhooks;
mod webxdc;

use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequestParts, State};
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use maud::{Html, html};
use plamenu_db::role::{Role, permission};
use plamenu_db::{account, instance_settings, job, metrics, reachability, report, software_update};

use super::clock::ViewerClock;
use super::layout;
use super::session::WebUser;
use super::view::{self, icon};
use crate::AppState;

/// A signed-in browser session whose account carries a moderation role. A
/// session without a role is bounced with a 403 page; an anonymous visitor is
/// redirected to sign in (via [`WebUser`]'s own rejection).
pub struct WebAdmin {
    pub user: WebUser,
    pub role: Role,
}

impl WebAdmin {
    /// How this moderator reads a timestamp. The admin console has no settings
    /// context of its own to hang the zone on, so it reads the one the session
    /// extractor already resolved — every admin page renders in the
    /// moderator's zone without a query of its own.
    #[must_use]
    pub fn clock(&self) -> &ViewerClock {
        &self.user.clock
    }

    /// Asserts the signed-in moderator holds `permission`, rendering a 403 page
    /// otherwise. Page handlers call this with `?` before doing any work.
    // The `Err` is an axum `Response` (large by nature); the matching handlers
    // return `Result<Response, Response>` where both variants are that size, so
    // boxing here would only add noise.
    #[allow(clippy::result_large_err)]
    pub fn require(&self, permission: i64) -> Result<(), Response> {
        if self.role.can(permission) {
            Ok(())
        } else {
            Err(forbidden_page(&self.user).into_response())
        }
    }

    /// Asserts the moderator holds at least one of `permissions`.
    #[allow(clippy::result_large_err)]
    pub fn require_any(&self, permissions: &[i64]) -> Result<(), Response> {
        if permissions
            .iter()
            .any(|permission| self.role.can(*permission))
        {
            Ok(())
        } else {
            Err(forbidden_page(&self.user).into_response())
        }
    }
}

impl FromRequestParts<AppState> for WebAdmin {
    type Rejection = Response;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let user = WebUser::from_request_parts(parts, state)
            .await
            .map_err(IntoResponse::into_response)?;
        // Like the API's `AdminUser`: only a privileged role (anything beyond
        // the everyone baseline the default "User" role carries) opens the
        // dashboard.
        let role = user
            .role
            .clone()
            .filter(Role::privileged)
            .ok_or_else(|| forbidden_page(&user).into_response())?;
        Ok(Self { user, role })
    }
}

/// The dashboard's section tabs, each gated by the permission its pages need.
struct Section {
    href: &'static str,
    label: &'static str,
    permissions: &'static [i64],
}

const SECTIONS: &[Section] = &[
    Section {
        href: "/admin",
        label: "staff-nav-overview",
        permissions: &[],
    },
    Section {
        href: "/admin/storage",
        label: "staff-nav-storage",
        permissions: &[permission::VIEW_DEVOPS, permission::MANAGE_UPLOADS],
    },
    Section {
        href: "/admin/music/jobs",
        label: "staff-nav-music-jobs",
        permissions: &[permission::VIEW_DEVOPS],
    },
    Section {
        href: "/admin/accounts",
        label: "staff-nav-accounts",
        permissions: &[permission::MANAGE_USERS],
    },
    Section {
        href: "/admin/reports",
        label: "staff-nav-reports",
        permissions: &[permission::MANAGE_REPORTS],
    },
    Section {
        href: "/admin/appeals",
        label: "staff-nav-appeals",
        permissions: &[permission::MANAGE_APPEALS],
    },
    Section {
        href: "/admin/webxdc",
        label: "staff-nav-webxdc",
        permissions: &[permission::MANAGE_WEBXDC],
    },
    Section {
        href: "/admin/groups",
        label: "staff-nav-groups",
        permissions: &[permission::MANAGE_GROUPS],
    },
    Section {
        href: "/admin/instance-policy",
        label: "staff-nav-policy",
        permissions: &[permission::MANAGE_FEDERATION, permission::MANAGE_BLOCKS],
    },
    Section {
        href: "/admin/username-blocks",
        label: "staff-nav-usernames",
        permissions: &[permission::MANAGE_BLOCKS],
    },
    Section {
        href: "/admin/instances",
        label: "staff-nav-instances",
        permissions: &[permission::MANAGE_FEDERATION],
    },
    Section {
        href: "/admin/relays",
        label: "staff-nav-relays",
        permissions: &[permission::MANAGE_FEDERATION],
    },
    Section {
        href: "/admin/federation-debug",
        label: "staff-nav-debug",
        permissions: &[permission::MANAGE_FEDERATION],
    },
    Section {
        href: "/admin/discovery",
        label: "staff-nav-discover",
        permissions: &[permission::MANAGE_FEDERATION],
    },
    Section {
        href: "/admin/remote-history",
        label: "staff-nav-history",
        permissions: &[permission::MANAGE_FEDERATION],
    },
    Section {
        href: "/admin/trends",
        label: "staff-nav-trends",
        permissions: &[permission::MANAGE_TAXONOMIES],
    },
    Section {
        href: "/admin/tags",
        label: "staff-nav-hashtags",
        permissions: &[permission::MANAGE_TAXONOMIES],
    },
    Section {
        href: "/admin/invites",
        label: "staff-nav-invites",
        permissions: &[permission::MANAGE_INVITES],
    },
    Section {
        href: "/admin/rules",
        label: "staff-nav-rules",
        permissions: &[permission::MANAGE_RULES],
    },
    Section {
        href: "/admin/announcements",
        label: "staff-nav-announcements",
        permissions: &[permission::MANAGE_ANNOUNCEMENTS],
    },
    Section {
        href: "/admin/custom-emojis",
        label: "staff-nav-custom-emoji",
        permissions: &[permission::MANAGE_CUSTOM_EMOJIS],
    },
    Section {
        href: "/admin/webhooks",
        label: "staff-nav-webhooks",
        permissions: &[permission::MANAGE_WEBHOOKS],
    },
    Section {
        href: "/admin/roles",
        label: "staff-nav-roles",
        permissions: &[permission::MANAGE_ROLES],
    },
    Section {
        href: "/admin/warning-presets",
        label: "staff-nav-warnings",
        permissions: &[permission::MANAGE_SETTINGS],
    },
    Section {
        href: "/admin/terms-of-service",
        label: "staff-nav-terms",
        permissions: &[permission::MANAGE_SETTINGS],
    },
    Section {
        href: "/admin/settings",
        label: "staff-nav-settings",
        permissions: &[permission::MANAGE_SETTINGS],
    },
    Section {
        href: "/admin/audit-log",
        label: "staff-nav-audit-log",
        permissions: &[permission::VIEW_AUDIT_LOG],
    },
];

/// Serde deserializer for query params backed by an HTML `<select>` whose
/// "Any" option submits an empty string. Without it, axum's query deserializer
/// rejects `?account_id=` with "cannot parse integer from empty string" instead
/// of treating the empty value as "no filter". An empty or whitespace-only
/// value becomes `None`; anything else is parsed as `T`.
pub(super) fn empty_as_none<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    use serde::Deserialize;
    match Option::<String>::deserialize(deserializer)?
        .as_deref()
        .map(str::trim)
    {
        None | Some("") => Ok(None),
        Some(value) => value.parse().map(Some).map_err(serde::de::Error::custom),
    }
}

/// Use the same allowlist for navigation and settings search. A role that
/// can open one console page does not thereby gain access to other settings.
pub(super) fn destinations(
    user: &WebUser,
) -> impl Iterator<Item = (&'static str, &'static str)> + '_ {
    SECTIONS
        .iter()
        .filter(move |section| {
            user.role.as_ref().is_some_and(|role| {
                role.privileged()
                    && (section.permissions.is_empty()
                        || section.permissions.iter().any(|p| role.can(*p)))
            })
        })
        .map(|section| (section.href, section.label))
}

/// Wraps admin page `body` in the shared web chrome plus the dashboard's own
/// section nav (mirrors `settings::settings_shell`). Sections the moderator
/// cannot reach are hidden.
pub(super) fn admin_shell(admin: &WebAdmin, current: &str, title: &str, body: &Html) -> Html {
    let content = html! {
        section.column.admin {
            header.admin__head {
                h1 { (icon("shield")) " " (admin.user.locale.text("staff-administration")) }
            }
            @let sections: Vec<_> = destinations(&admin.user)
                .map(|(href,label)| (href, admin.user.locale.text(label))).collect();
            @let tabs: Vec<_> = sections.iter().map(|(href, label)| view::Tab::new(href, label, current == *href)).collect();
            (view::tab_strip(&admin.user.locale.text("staff-admin-sections"), &tabs))
            div.admin__body {
                h2.admin__title { (title) }
                (body)
            }
        }
    };
    layout::shell(title, Some(&admin.user), &content)
}

/// The standard admin flash banner shown after a redirect: `applied` renders
/// a "Done." confirmation, `error` renders the page's own `error` message.
/// Pages with extra flash codes keep a local wrapper that matches those codes
/// first and falls through to this helper.
fn flash_banner(locale: crate::web::i18n::Locale, flash: Option<&str>, error: &str) -> Html {
    html! {
        @match flash {
            Some("applied") => p.admin-flash role="status" { (locale.text("staff-done")) }
            Some("error") => p.admin-flash.is-error role="alert" { (error) }
            _ => {}
        }
    }
}

/// The 403 page shown when a signed-in user lacks the permission a section
/// needs (or holds no moderation role at all).
fn forbidden_page(user: &WebUser) -> impl IntoResponse {
    let content = html! {
        section.column.admin {
            div.admin__body {
                h1.admin__title { (user.locale.text("staff-access-denied")) }
                p { (user.locale.text("staff-your-account-does-not-have-permission-to-view-this-page")) }
                p { a href="/" { (user.locale.text("staff-return-home")) } }
            }
        }
    };
    (
        axum::http::StatusCode::FORBIDDEN,
        layout::shell(
            &user.locale.text("staff-access-denied"),
            Some(user),
            &content,
        ),
    )
}

/// `GET /admin` — the dashboard overview: at-a-glance figures plus, for
/// holders of `VIEW_DASHBOARD`, the trailing-30-day measures and sign-up
/// dimensions from the metrics queries (the web face of
/// `/api/v1/admin/{measures,dimensions}`). Section navigation lives in the
/// shared tab strip; the stat cards themselves link into the moderation queue
/// they summarise (local accounts, pending review, open reports).
#[allow(clippy::too_many_lines, reason = "one linear dashboard assembly")]
async fn overview(State(state): State<AppState>, admin: WebAdmin) -> Html {
    let accounts = account::count_local(&state.pool).await.unwrap_or(0);
    // The accounts list this card links into requires `manage_users`; gate both
    // the link and the pending-review count on it so no card leads to a 403.
    let can_manage_users = admin.role.can(permission::MANAGE_USERS);
    let pending = if can_manage_users {
        account::count_local_pending(&state.pool).await.unwrap_or(0)
    } else {
        0
    };
    // Only surface the moderation queue to those who can work it.
    let open_reports = if admin.role.can(permission::MANAGE_REPORTS) {
        report::count_unresolved(&state.pool).await.ok()
    } else {
        None
    };
    let checks = crate::routes::server_checks::checks(&state, &admin.role, admin.user.locale).await;
    let dashboard = if admin.role.can(permission::VIEW_DASHBOARD) {
        dashboard_metrics(admin.user.locale, &state).await
    } else {
        None
    };
    // The software-update banner mirrors Mastodon's, gated by `view_devops`.
    let updates = if admin.role.can(permission::VIEW_DEVOPS) {
        software_update::pending(&state.pool)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    // The delivery-queue + circuit-breaker roll-up (O1/O2), for whoever can
    // work the instances pages the card links into.
    let federation = if admin.role.can(permission::MANAGE_FEDERATION) {
        federation_summary(admin.user.locale, &state).await
    } else {
        None
    };
    // The auto-close-registrations notice (O3), for whoever can change the
    // mode back; saving the settings form clears the stamp.
    let auto_closed = if admin.role.can(permission::MANAGE_SETTINGS) {
        instance_settings::get(&state.pool)
            .await
            .ok()
            .and_then(|settings| settings.registrations_auto_closed_at)
    } else {
        None
    };
    // A7: the self-destruct wind-down report. The trigger is CLI-only by
    // design (Mastodon parity — no button anywhere); once armed, every staff
    // member sees how far along the notice fan-out is.
    let clock = &admin.user.clock;
    // Retention-sweep observability, for the ops audience.
    let retention = if admin.role.can(permission::VIEW_DEVOPS) {
        retention_summary(&state, clock).await
    } else {
        None
    };
    let self_destruct = match state.settings_cache.get(&state.pool).await {
        Ok(settings) if settings.is_self_destructing() => crate::self_destruct::progress(&state)
            .await
            .ok()
            .map(|progress| (settings.self_destruct_initiated_at, progress)),
        _ => None,
    };
    let body = html! {
        @if let Some((initiated_at, progress)) = self_destruct {
            div.admin-update.admin-update--urgent {
                span.admin-update__label {
                    (admin.user.locale.text("staff-this-server-is-winding-down-self-destruct-armed"))
                    @if let Some(at) = initiated_at {
                        " " (admin.user.locale.text("staff-on")) " " (clock.element(at))
                    }
                    "): "
                    (progress.pending_accounts) " " (admin.user.locale.text("staff-account-deletion-notice-s-and")) " "
                    (progress.pending_deliveries) " " (admin.user.locale.text("staff-delivery-ies-still-pending-when-both-reach-zero-the-remaining"))
                }
            }
        }
        (software_update_banner(admin.user.locale, &updates))
        @if let Some(closed_at) = auto_closed {
            div.admin-update {
                span.admin-update__label {
                    (admin.user.locale.text("staff-open-registration-was-switched-to-approval-mode-on")) " "
                    (clock.element(closed_at))
                    " " (admin.user.locale.text("staff-because-no-moderator-had-been-active-for-a-week"))
                }
                a.admin-update__link href="/admin/settings?open=registrations" {
                    (admin.user.locale.text("staff-registration-settings"))
                }
            }
        }
        p.admin__lead { (admin.user.locale.text("staff-moderation-and-server-administration-for-this-instance")) }
        div.admin__stats {
            @if can_manage_users {
                a.admin-stat.admin-stat--link href="/admin/accounts?origin=local" {
                    span.admin-stat__value { (accounts) }
                    span.admin-stat__label { (admin.user.locale.text("staff-local-accounts")) }
                }
            } @else {
                div.admin-stat {
                    span.admin-stat__value { (accounts) }
                    span.admin-stat__label { (admin.user.locale.text("staff-local-accounts")) }
                }
            }
            // Only when something is actually waiting — an empty queue (the
            // norm outside approval-required mode) shows no card.
            @if pending > 0 {
                a.admin-stat.admin-stat--link href="/admin/accounts?origin=local&status=pending" {
                    span.admin-stat__value { (pending) }
                    span.admin-stat__label { (admin.user.locale.text("staff-pending-review")) }
                }
            }
            @if let Some(open) = open_reports {
                a.admin-stat.admin-stat--link href="/admin/reports" {
                    span.admin-stat__value { (open) }
                    span.admin-stat__label { (admin.user.locale.text("staff-open-reports")) }
                }
            }
        }
        @if let Some(federation) = federation {
            (federation)
        }
        @if let Some(retention) = retention {
            (retention)
        }
        @if !checks.is_empty() {
            section id="server-health" {
                h2 { (admin.user.locale.text("staff-server-health")) }
                dl {
                    @for check in &checks {
                        dt { strong { (&check.title) } @if check.ignored { " " (admin.user.locale.text("staff-check-ignored")) } }
                        dd {
                            @if let Some(url) = check.setup_url {
                                a href=(url) { (&check.explanation) }
                            } @else {
                                (&check.explanation)
                            }
                            " " small { (admin.user.locale.text("staff-check-time")) " "
                                (clock.element_iso(&check.checked_at)) }
                        }
                    }
                }
            }
        }
        @if let Some(dashboard) = dashboard {
            (dashboard)
        }
    };
    admin_shell(
        &admin,
        "/admin",
        &admin.user.locale.text("staff-overview"),
        &body,
    )
}

/// The retention-sweep observability card: when each retention
/// sweep last completed and what it did — read from the durable
/// `retention_sweeps` table, so the answer survives log rotation — plus the
/// age of the oldest object each sweep is still retaining. Best-effort like
/// the other cards: a query failure drops the section, and a sweep that has
/// never completed is simply absent (itself a signal on a long-running
/// instance).
async fn retention_summary(state: &AppState, clock: &super::clock::ViewerClock) -> Option<Html> {
    let statuses = plamenu_db::retention_sweep::statuses(&state.pool)
        .await
        .ok()?;
    if statuses.is_empty() {
        return None;
    }
    let archive_oldest = plamenu_db::archive::oldest_age_seconds(&state.pool)
        .await
        .ok()
        .flatten();
    let import_oldest = plamenu_db::bulk_import::oldest_age_seconds(&state.pool)
        .await
        .ok()
        .flatten();
    let oldest_for = |name: &str| match name {
        "account archives" => archive_oldest,
        "bulk imports" => import_oldest,
        _ => None,
    };
    Some(html! {
        h3.admin-dashboard__heading { (clock.locale().text("staff-retention-sweeps")) }
        div.admin__stats {
            @for sweep in &statuses {
                div.admin-stat {
                    span.admin-stat__value { (sweep.last_swept) }
                    span.admin-stat__label {
                        (sweep.name) " " (clock.locale().text("staff-swept-last-ran")) " " (clock.element(sweep.last_success_at))
                    }
                    @if sweep.last_retained > 0 {
                        span.admin-stat__delta {
                            (sweep.last_retained) " " (clock.locale().text("staff-kept-to-retry-a-failed-file-delete"))
                        }
                    }
                    @if let Some(age) = oldest_for(&sweep.name) {
                        span.admin-stat__delta {
                            (clock.locale().text("staff-oldest-retained")) " "
                            // Clamped through u32 (~136 years in seconds), so
                            // the f64 conversion is lossless.
                            (human_secs(f64::from(
                                u32::try_from(age.max(0)).unwrap_or(u32::MAX)
                            )))
                        }
                    }
                }
            }
        }
    })
}

/// The at-a-glance federation-delivery card: outbound queue totals and the
/// circuit breaker's unreachable-host count (the web face of `plamenu
/// federation queue inspect` / `federation reachability`). The detail tables
/// live on the instances page the card links to. Best-effort like the
/// metrics: a query failure drops the section.
async fn federation_summary(locale: crate::web::i18n::Locale, state: &AppState) -> Option<Html> {
    let queued = job::pending_count(&state.pool).await.ok()?;
    let due = job::due_count(&state.pool).await.ok()?;
    let next = job::next_due_delay(&state.pool).await.ok()?;
    let unreachable = reachability::unreachable_hosts(&state.pool).await.ok()?;
    Some(html! {
        h3.admin-dashboard__heading { (locale.text("staff-federation-delivery")) }
        div.admin__stats {
            a.admin-stat.admin-stat--link href="/admin/instances#delivery-health" {
                span.admin-stat__value { (queued) }
                span.admin-stat__label { (locale.text("staff-queued-deliveries")) }
                @match next {
                    Some(delay) if delay.is_zero() => {
                        span.admin-stat__delta { (locale.text("staff-next-due-now")) }
                    }
                    Some(delay) => {
                        span.admin-stat__delta { (locale.text("staff-next-due-in")) " " (human_secs(delay.as_secs_f64())) }
                    }
                    None => {}
                }
            }
            div.admin-stat {
                span.admin-stat__value { (due) }
                span.admin-stat__label { (locale.text("staff-deliveries-due")) }
            }
            a.admin-stat.admin-stat--link href="/admin/instances#delivery-health" {
                span.admin-stat__value { (unreachable.len()) }
                span.admin-stat__label { (locale.text("staff-unreachable-hosts")) }
            }
        }
    })
}

/// A compact human duration for the delivery readouts (mirrors the debug
/// CLI's formatting).
pub(super) fn human_secs(secs: f64) -> String {
    let secs = secs.max(0.0);
    if secs < 60.0 {
        format!("{secs:.0}s")
    } else if secs < 3600.0 {
        format!("{:.0}m", secs / 60.0)
    } else {
        format!("{:.1}h", secs / 3600.0)
    }
}

/// The software-update notice: nothing when the install is current or
/// the check is disabled, else a banner naming the newest available version. An
/// `urgent` (security) release styles the banner as a warning, matching
/// Mastodon's dashboard update notice.
fn software_update_banner(
    locale: crate::web::i18n::Locale,
    updates: &[software_update::SoftwareUpdate],
) -> Html {
    let Some(newest) = updates.first() else {
        return html! {};
    };
    let urgent = updates.iter().any(|u| u.urgent);
    let class = if urgent {
        "admin-update admin-update--urgent"
    } else {
        "admin-update"
    };
    html! {
        div.(class) {
            span.admin-update__label {
                @if urgent { (locale.text("staff-security-update-available")) " " } @else { (locale.text("staff-update-available")) " " }
                (locale.text("staff-version")) " " (newest.version)
            }
            @if !newest.release_notes.is_empty() {
                a.admin-update__link href=(newest.release_notes) rel="noopener" { (locale.text("staff-release-notes")) }
            }
        }
    }
}

/// A measure tile: headline total for the window plus the change against the
/// previous window, in plain ink (a rise in "reports opened" is not "good").
fn measure_tile(
    locale: crate::web::i18n::Locale,
    label: &str,
    measure: &metrics::Measurement,
) -> Html {
    let delta = measure.previous_total.map(|previous| {
        let diff = measure.total - previous;
        match (diff, previous) {
            (0, _) => locale.text("staff-metrics-no-change"),
            (d, 0) => locale.plain_with(
                "staff-metrics-change",
                &[("delta", format!("{d:+}"))].into_iter().collect(),
            ),
            (d, p) => {
                #[allow(clippy::cast_precision_loss)]
                let pct = (d as f64 / p as f64) * 100.0;
                locale.plain_with(
                    "staff-metrics-change-percent",
                    &[("delta", format!("{d:+}")), ("pct", format!("{pct:+.0}"))]
                        .into_iter()
                        .collect(),
                )
            }
        }
    });
    html! {
        div.admin-stat {
            span.admin-stat__value { (measure.total) }
            span.admin-stat__label { (label) }
            @if let Some(delta) = delta {
                span.admin-stat__delta { (delta) }
            }
        }
    }
}

/// A dimension table: top rows for the window (sign-up sources, languages).
fn dimension_table(locale: crate::web::i18n::Locale, title: &str, rows: &[(String, i64)]) -> Html {
    html! {
        section.admin-dimension {
            h3 { (title) }
            @if rows.is_empty() {
                p.empty { (locale.text("staff-no-data-for-this-period")) }
            } @else {
                (crate::web::view::data_table(&html! {
                    tbody {
                        @for (name, value) in rows {
                            tr {
                                td { (name) }
                                td.admin-dimension__value { (value) }
                            }
                        }
                    }
                }))
            }
        }
    }
}

/// The trailing-30-day measure tiles and dimension tables. Metric queries are
/// best-effort: a failure drops the section rather than failing the page.
async fn dashboard_metrics(locale: crate::web::i18n::Locale, state: &AppState) -> Option<Html> {
    let end = time::OffsetDateTime::now_utc();
    let start = end - time::Duration::days(30);

    let new_users = metrics::new_users(&state.pool, start, end).await.ok()?;
    let active_users = metrics::active_users(&state.pool, start, end).await.ok()?;
    let interactions = metrics::interactions(&state.pool, start, end).await.ok()?;
    let opened = metrics::opened_reports(&state.pool, start, end)
        .await
        .ok()?;
    let resolved = metrics::resolved_reports(&state.pool, start, end)
        .await
        .ok()?;
    let sources = metrics::dim_sources(&state.pool, start, end, Some(8))
        .await
        .ok()?;
    let languages = metrics::dim_languages(&state.pool, start, end, Some(8))
        .await
        .ok()?;
    let (earliest, latest) = crate::routes::admin_metrics::snowflake_range(start, end);
    let servers = metrics::dim_servers(&state.pool, earliest, latest, Some(8))
        .await
        .ok()?;
    // Six monthly sign-up cohorts ending this month (the API's `retention`
    // endpoint with `frequency=month`).
    let retention = metrics::retention(
        &state.pool,
        (end - time::Duration::days(150)).date(),
        end.date(),
        "month",
    )
    .await
    .ok()?;
    let server = server_section(locale, state).await?;

    let source_rows: Vec<(String, i64)> = sources
        .iter()
        .map(|row| {
            let name = match row.key.as_deref() {
                Some(name) if !name.is_empty() => name.to_owned(),
                _ => locale.text("staff-website"),
            };
            (name, row.value)
        })
        .collect();
    let language_rows: Vec<(String, i64)> = languages
        .iter()
        .map(|row| {
            let code = row.key.as_deref().unwrap_or("und");
            (
                crate::languages::find(code).map_or_else(
                    || crate::entities::locale_name(code),
                    |lang| lang.display_name(locale),
                ),
                row.value,
            )
        })
        .collect();
    // A NULL domain is this server itself (local statuses).
    let server_rows: Vec<(String, i64)> = servers
        .iter()
        .map(|row| {
            let domain = row
                .key
                .clone()
                .unwrap_or_else(|| state.config.domain.clone());
            (domain, row.value)
        })
        .collect();
    Some(html! {
        h3.admin-dashboard__heading { (locale.text("staff-last-30-days")) }
        // Deliberately *not* the admin's zone (TZ §4.4): UTC days keep the
        // series identical for every moderator and match what
        // `/api/v1/admin/measures` reports. Saying so beats silently
        // disagreeing with the timestamps elsewhere on the page.
        p.admin__lead { (locale.text("staff-daily-figures-are-counted-in-utc-days")) }
        div.admin__stats {
            (measure_tile(locale, &locale.text("staff-new-users"), &new_users))
            (measure_tile(locale, &locale.text("staff-active-users"), &active_users))
            (measure_tile(locale, &locale.text("staff-interactions"), &interactions))
            (measure_tile(locale, &locale.text("staff-reports-opened"), &opened))
            (measure_tile(locale, &locale.text("staff-reports-resolved"), &resolved))
        }
        div.admin-dashboard__dimensions {
            (dimension_table(locale, &locale.text("staff-sign-up-sources"), &source_rows))
            (dimension_table(locale, &locale.text("staff-top-languages"), &language_rows))
            (dimension_table(locale, &locale.text("staff-most-active-servers"), &server_rows))
        }
        (retention_table(locale, &retention))
        (server)
    })
}

/// The storage and software-version cards (the API's `space_usage` and
/// `software_versions` dimensions).
fn dashboard_size(locale: crate::web::i18n::Locale, bytes: i64) -> String {
    let size = crate::entities::human_size(bytes);
    let Some((number, unit)) = size.split_once(' ') else {
        return size;
    };
    let key = match unit {
        "Bytes" => "staff-bytes",
        "KB" => "size-kilobytes",
        "MB" => "size-megabytes",
        "GB" => "staff-gigabytes",
        "TB" => "staff-terabytes",
        "PB" => "staff-petabytes",
        "EB" => "staff-exabytes",
        _ => return size,
    };
    locale.plain_with(key, &[("size", number)].into_iter().collect())
}

async fn server_section(locale: crate::web::i18n::Locale, state: &AppState) -> Option<Html> {
    let db_size = metrics::pg_database_size(&state.pool).await.ok()?;
    let media_bytes = metrics::media_storage_bytes(&state.pool).await.ok()?;
    let pg_version = metrics::pg_version(&state.pool).await.ok();
    let ffmpeg_version = crate::routes::admin_metrics::ffmpeg_version(state).await;
    let build = crate::BUILD_INFO;
    let versions: Vec<(&str, String)> = [
        ("Plamenu", Some(build.version.to_owned())),
        (
            "staff-build",
            Some(build.build_number.unwrap_or("local").to_owned()),
        ),
        ("staff-revision", Some(build.revision.to_owned())),
        ("staff-channel", Some(build.channel.as_str().to_owned())),
        ("staff-profile", Some(build.profile.to_owned())),
        ("staff-target", Some(build.target.to_owned())),
        ("staff-architecture", Some(build.architecture.to_owned())),
        (
            "staff-debug-assertions",
            Some(locale.text(if build.debug_assertions {
                "staff-enabled"
            } else {
                "staff-disabled"
            })),
        ),
        (
            "staff-dirty-source",
            Some(locale.text(if build.dirty { "staff-yes" } else { "staff-no" })),
        ),
        ("PostgreSQL", pg_version),
        ("FFmpeg", ffmpeg_version),
    ]
    .into_iter()
    .filter_map(|(name, version)| version.map(|v| (name, v)))
    .collect();
    // Build/version metadata reads as key–value text, not headline stat tiles:
    // a git revision, a target triple ("x86_64-unknown-linux-musl") or a bare
    // "yes"/"no" looks broken rendered as a big number.
    Some(html! {
        h3.admin-dashboard__heading { (locale.text("staff-server")) }
        dl.admin-meta {
            div.admin-meta__row {
                dt { (locale.text("staff-database-size")) }
                dd { (dashboard_size(locale, db_size)) }
            }
            div.admin-meta__row {
                dt { (locale.text("staff-media-storage")) }
                dd { (dashboard_size(locale, media_bytes)) }
            }
            @for (name, version) in &versions {
                div.admin-meta__row {
                    dt { (if name.starts_with("staff-") { locale.text(name) } else { (*name).to_owned() }) }
                    dd { (version) }
                }
            }
        }
    })
}

/// The monthly retention cohorts as a table: one row per sign-up month, one
/// column per month since sign-up, each cell the share of that cohort still
/// signing in (raw user count in the cell's tooltip).
fn retention_table(locale: crate::web::i18n::Locale, cells: &[metrics::RetentionCell]) -> Html {
    // Cells arrive ordered by cohort then period; group into rows.
    let mut cohorts: Vec<(time::Date, Vec<&metrics::RetentionCell>)> = Vec::new();
    for cell in cells {
        match cohorts.last_mut() {
            Some((period, bucket)) if *period == cell.cohort_period => bucket.push(cell),
            _ => cohorts.push((cell.cohort_period, vec![cell])),
        }
    }
    let max_periods = cohorts.iter().map(|(_, b)| b.len()).max().unwrap_or(0);
    html! {
        section.admin-dimension {
            h3 { (locale.text("staff-retention-by-sign-up-month")) }
            @if cohorts.is_empty() {
                p.empty { (locale.text("staff-no-data-for-this-period")) }
            } @else {
                // Seven nowrap columns can't fit a phone: the table scrolls
                // inside its own box instead of crushing the cohort labels.
                (crate::web::view::data_table(&html! {
                    thead {
                        tr {
                            th.is-tight scope="col" { (locale.text("staff-signed-up")) }
                            @for offset in 0..max_periods {
                                th.is-tight scope="col" { (locale.plain_with("staff-retention-month", &[("offset",offset.to_string())].into_iter().collect())) }
                            }
                        }
                    }
                    tbody {
                        @for (period, bucket) in &cohorts {
                            tr {
                                td.is-tight { (format!("{}-{:02}", period.year(), u8::from(period.month()))) }
                                @for cell in bucket {
                                    td.is-tight.admin-dimension__value
                                        title=(locale.plain_with("staff-cohort-users", &[("count",cell.value)].into_iter().collect())) {
                                        (format!("{:.0}%", cell.rate * 100.0))
                                    }
                                }
                                @for _ in bucket.len()..max_periods {
                                    td.is-tight {}
                                }
                            }
                        }
                    }
                }))
            }
        }
    }
}

/// The admin dashboard routes, merged into the web router. Page reads live
/// under `/admin/*`; state-changing posts under `/web/admin/*`, matching the
/// rest of the web UI's convention.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(moderation_router())
        .merge(server_ops_router())
}

/// Moderation surfaces: accounts, reports and instance policy.
#[allow(clippy::too_many_lines)] // a flat route table, one line per endpoint
fn moderation_router() -> Router<AppState> {
    Router::new()
        .route("/admin", get(overview))
        .route("/admin/storage", get(super::upload_storage::admin))
        .route(
            "/web/admin/storage/promote",
            post(super::upload_storage::promote),
        )
        .route("/admin/music/jobs", get(music_jobs::index))
        .route("/web/admin/music/jobs/cancel", post(music_jobs::cancel))
        .route("/admin/accounts", get(accounts::index))
        .route("/admin/accounts/{id}", get(accounts::show))
        .route(
            "/web/admin/accounts/bulk/confirm",
            post(accounts::bulk_confirm),
        )
        .route(
            "/web/admin/accounts/bulk/reject",
            post(accounts::bulk_reject),
        )
        .route("/web/admin/accounts/{id}/action", post(accounts::action))
        .route("/web/admin/accounts/{id}/op", post(accounts::op))
        .route("/web/admin/accounts/{id}/user-op", post(accounts::user_op))
        .route("/web/admin/accounts/{id}/role", post(accounts::set_role))
        .route("/web/admin/accounts/{id}/note", post(accounts::add_note))
        .route(
            "/web/admin/accounts/{id}/note/{note_id}/delete",
            post(accounts::delete_note),
        )
        .route("/admin/webxdc", get(webxdc::index))
        .route("/admin/webxdc/apps", get(webxdc::apps))
        .route("/admin/webxdc/{id}", get(webxdc::show))
        .route("/web/admin/webxdc/apps", post(webxdc::create_app))
        .route(
            "/web/admin/webxdc/apps/version/{id}/icon",
            get(webxdc::app_icon),
        )
        .route(
            "/web/admin/webxdc/apps/{id}/version",
            post(webxdc::add_app_version),
        )
        .route("/web/admin/webxdc/apps/{id}/op", post(webxdc::app_op))
        .route(
            "/web/admin/webxdc/apps/{id}/promote",
            post(webxdc::promote_app),
        )
        .route(
            "/web/admin/webxdc/catalog-sources",
            post(webxdc::create_catalog_source),
        )
        .route(
            "/web/admin/webxdc/catalog-sources/{id}/refresh",
            post(webxdc::refresh_catalog_source),
        )
        .route(
            "/web/admin/webxdc/catalog-sources/{id}/delete",
            post(webxdc::delete_catalog_source),
        )
        .route(
            "/web/admin/webxdc/catalog-sources/{id}/import",
            post(webxdc::import_catalog_app),
        )
        .route("/web/admin/webxdc/{id}/op", post(webxdc::op))
        .route("/admin/groups", get(groups::index))
        .route("/admin/groups/{id}", get(groups::show))
        .route("/web/admin/groups/{id}/update", post(groups::update))
        .route("/web/admin/groups/{id}/transfer", post(groups::transfer))
        .route("/web/admin/groups/{id}/op", post(groups::op))
        .route("/admin/reports", get(reports::index))
        .route("/admin/reports/{id}", get(reports::show))
        .route("/web/admin/reports/{id}/update", post(reports::update))
        .route("/web/admin/reports/{id}/op", post(reports::op))
        .route("/web/admin/reports/{id}/note", post(reports::add_note))
        .route(
            "/web/admin/reports/{id}/note/{note_id}/delete",
            post(reports::delete_note),
        )
        .route("/admin/instance-policy", get(policy::index))
        .route(
            "/web/admin/instance-policy/domain-blocks",
            post(policy::create_domain_block),
        )
        .route(
            "/web/admin/instance-policy/domain-blocks/{id}/update",
            post(policy::update_domain_block),
        )
        .route(
            "/web/admin/instance-policy/domain-blocks/{id}/delete",
            post(policy::delete_domain_block),
        )
        .route(
            "/web/admin/instance-policy/domain-allows",
            post(policy::create_domain_allow),
        )
        .route(
            "/web/admin/instance-policy/domain-allows/{id}/delete",
            post(policy::delete_domain_allow),
        )
        .route(
            "/web/admin/instance-policy/email-domain-blocks",
            post(policy::create_email_block),
        )
        .route(
            "/web/admin/instance-policy/email-domain-blocks/{id}/delete",
            post(policy::delete_email_block),
        )
        .route(
            "/web/admin/instance-policy/ip-blocks",
            post(policy::create_ip_block),
        )
        .route(
            "/web/admin/instance-policy/ip-blocks/{id}/update",
            post(policy::update_ip_block),
        )
        .route(
            "/web/admin/instance-policy/ip-blocks/{id}/delete",
            post(policy::delete_ip_block),
        )
        .route(
            "/web/admin/instance-policy/canonical-email-blocks",
            post(policy::create_canonical_email_block),
        )
        .route(
            "/web/admin/instance-policy/canonical-email-blocks/{id}/delete",
            post(policy::delete_canonical_email_block),
        )
        .route("/admin/appeals", get(appeals::index))
        .route("/web/admin/appeals/{id}/approve", post(appeals::approve))
        .route("/web/admin/appeals/{id}/reject", post(appeals::reject))
        .route("/admin/audit-log", get(audit_log::index))
        .route("/admin/instances", get(instances::index))
        .route("/admin/instances/{domain}", get(instances::show))
        .route("/admin/username-blocks", get(username_blocks::index))
        .route("/web/admin/username-blocks", post(username_blocks::create))
        .route(
            "/web/admin/username-blocks/{id}/update",
            post(username_blocks::update),
        )
        .route(
            "/web/admin/username-blocks/{id}/delete",
            post(username_blocks::delete),
        )
        .route("/admin/warning-presets", get(warning_presets::index))
        .route("/web/admin/warning-presets", post(warning_presets::create))
        .route(
            "/web/admin/warning-presets/{id}/update",
            post(warning_presets::update),
        )
        .route(
            "/web/admin/warning-presets/{id}/delete",
            post(warning_presets::delete),
        )
        .route("/admin/relays", get(relays::index))
        .route("/admin/federation-debug", get(federation_debug::index))
        .route("/admin/discovery", get(discovery::index))
        .route("/admin/discovery/export", get(discovery::export))
        .route("/web/admin/discovery/bootstrap", post(discovery::bootstrap))
        .route("/web/admin/discovery/import", post(discovery::import))
        .route("/web/admin/discovery/settings", post(discovery::save))
        .route("/web/admin/discovery/sources", post(discovery::add))
        .route("/web/admin/discovery/sources/{id}", post(discovery::toggle))
        .route("/admin/remote-history", get(remote_history::index))
        .route("/web/admin/remote-history", post(remote_history::save))
        .route(
            "/web/admin/remote-history/prune",
            post(remote_history::prune),
        )
        .route("/web/admin/relays", post(relays::create))
        .route("/web/admin/relays/{id}/op", post(relays::op))
        .route("/web/admin/relays/{id}/delete", post(relays::delete))
}

/// Server-ops surfaces: rules, announcements, emoji, webhooks and settings.
#[allow(clippy::too_many_lines, reason = "flat route registry")]
fn server_ops_router() -> Router<AppState> {
    Router::new()
        .route("/admin/trends", get(trends::index))
        .route("/web/admin/trends/{kind}/{id}/review", post(trends::review))
        .route("/admin/tags", get(tags::index))
        .route("/web/admin/tags/{id}/update", post(tags::update))
        .route("/admin/invites", get(invites::index))
        .route("/web/admin/invites/{id}/expire", post(invites::expire))
        .route("/admin/roles", get(roles::index))
        .route("/admin/roles/new", get(roles::new))
        .route("/admin/roles/{id}", get(roles::show))
        .route("/web/admin/roles", post(roles::create))
        .route("/web/admin/roles/{id}/update", post(roles::update))
        .route("/web/admin/roles/{id}/delete", post(roles::delete))
        .route("/admin/terms-of-service", get(terms::index))
        .route("/web/admin/terms-of-service", post(terms::save))
        .route("/admin/rules", get(rules::index))
        .route("/web/admin/rules", post(rules::create))
        .route("/web/admin/rules/{id}/update", post(rules::update))
        .route("/web/admin/rules/{id}/delete", post(rules::delete))
        .route("/admin/announcements", get(announcements::index))
        .route("/web/admin/announcements", post(announcements::create))
        .route(
            "/web/admin/announcements/{id}/update",
            post(announcements::update),
        )
        .route("/web/admin/announcements/{id}/op", post(announcements::op))
        .route(
            "/web/admin/announcements/{id}/delete",
            post(announcements::delete),
        )
        .route("/admin/custom-emojis", get(custom_emojis::index))
        .route(
            "/admin/custom-emojis/trending",
            get(custom_emojis::trending),
        )
        .route(
            "/admin/custom-emojis/users/{id}",
            get(custom_emojis::user_emojis),
        )
        .route(
            "/admin/custom-emojis/borrow/account/{id}",
            get(custom_emojis::borrow_account_index),
        )
        .route(
            "/admin/custom-emojis/borrow/status/{id}",
            get(custom_emojis::borrow_status_index),
        )
        .route(
            "/web/admin/custom-emojis",
            post(custom_emojis::create).layer(DefaultBodyLimit::max(
                crate::media_processing::HARD_MAX_EMOJI_BYTES + 64 * 1024,
            )),
        )
        .route(
            "/web/admin/custom-emojis/{id}/moderate",
            post(custom_emojis::moderate_personal),
        )
        .route(
            "/web/admin/custom-emojis/{id}/retire",
            post(custom_emojis::retire_personal),
        )
        .route(
            "/web/admin/custom-emojis/{id}/promote",
            post(custom_emojis::promote_personal),
        )
        .route(
            "/web/admin/custom-emojis/borrow",
            post(custom_emojis::borrow),
        )
        .route(
            "/web/admin/custom-emojis/{id}/update",
            post(custom_emojis::update),
        )
        .route(
            "/web/admin/custom-emojis/{id}/delete",
            post(custom_emojis::delete),
        )
        .route("/admin/webhooks", get(webhooks::index))
        .route("/web/admin/webhooks", post(webhooks::create))
        .route("/web/admin/webhooks/{id}/update", post(webhooks::update))
        .route("/web/admin/webhooks/{id}/op", post(webhooks::op))
        .route("/web/admin/webhooks/{id}/delete", post(webhooks::delete))
        .route("/admin/settings", get(settings::index))
        .route("/web/admin/settings", post(settings::save))
        .route(
            "/web/admin/settings/test-email",
            post(settings::send_test_email),
        )
        .route(
            "/web/admin/settings/backfill-sizes",
            post(settings::backfill_sizes),
        )
        .route(
            "/web/admin/site-uploads/{var}",
            post(settings::upload_site_image),
        )
        .route(
            "/web/admin/site-uploads/{var}/description",
            post(settings::describe_site_image),
        )
        .route(
            "/web/admin/site-uploads/{var}/delete",
            post(settings::delete_site_image),
        )
}
