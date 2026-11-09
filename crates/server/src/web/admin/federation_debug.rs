//! O6: the federation debug page — the web face of `plamenu federation fetch`
//! (signed, permalink-following GET of a remote AP object, dumped as pretty
//! JSON) and `plamenu federation webfinger` (a database-free handle resolve
//! listing every advertised actor). Both probes are read-only GET forms (the
//! canonical-e-mail-test precedent), so a result is refreshable and its URL
//! shareable between moderators. The fetches ride the regular federation
//! client: signed as the instance actor, SSRF-guarded, bounded timeouts.

use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use maud::{Markup, html};
use plamenu_ap::acct::Acct;
use plamenu_db::role::permission;
use plamenu_federation::FederationError;
use serde::Deserialize;

use super::{WebAdmin, admin_shell};
use crate::AppState;

#[derive(Deserialize)]
pub struct DebugQuery {
    url: Option<String>,
    acct: Option<String>,
}

/// `GET /admin/federation-debug` — run whichever probe the query names.
pub async fn index(
    State(state): State<AppState>,
    admin: WebAdmin,
    Query(query): Query<DebugQuery>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_FEDERATION)?;

    let url = query
        .url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty());
    let acct = query
        .acct
        .as_deref()
        .map(str::trim)
        .map(|a| a.trim_start_matches('@'))
        .filter(|a| !a.is_empty());

    let fetch_result = match url {
        Some(url) => Some(fetch_section(admin.user.locale, &state, url).await),
        None => None,
    };
    let webfinger_result = match acct {
        Some(acct) => Some(webfinger_outcome(admin.user.locale, &state, acct).await),
        None => None,
    };

    let body = html! {
        p.admin__lead {
            (admin.user.locale.text("staff-read-only-probes-against-other-servers-as-this-server-sees")) " "
            code { (admin.user.locale.text("staff-plamenu-federation-fetch")) }
            " " (admin.user.locale.text("staff-and")) " "
            code { (admin.user.locale.text("staff-plamenu-federation-webfinger")) }
            (admin.user.locale.text("staff-requests-are-signed-as-the-instance-actor"))
        }
        section.admin-list {
            h3 { (admin.user.locale.text("staff-fetch-an-object")) }
            form.admin-filter method="get" action="/admin/federation-debug" {
                label {
                    (admin.user.locale.text("staff-object-or-permalink-url"))
                    input type="url" name="url" value=(url.unwrap_or_default())
                        placeholder="https://example.social/@someone/123";
                }
                button type="submit" { (admin.user.locale.text("staff-fetch")) }
            }
            p.settings-field__hint {
                (admin.user.locale.text("staff-a-signed-activitypub-get-that-follows-a-human-permalink-to"))
            }
            @if let Some(result) = fetch_result { (result) }
        }
        section.admin-list {
            h3 { (admin.user.locale.text("staff-resolve-a-handle")) }
            form.admin-filter method="get" action="/admin/federation-debug" {
                label {
                    (admin.user.locale.text("staff-handle"))
                    input type="text" name="acct" value=(acct.unwrap_or_default())
                        placeholder="someone@example.social";
                }
                button type="submit" { (admin.user.locale.text("staff-resolve")) }
            }
            p.settings-field__hint {
                (admin.user.locale.text("staff-webfinger-only-lists-every-actor-the-home-server-advertises-for"))
            }
            @if let Some(result) = webfinger_result { (result) }
        }
    };
    Ok(admin_shell(
        &admin,
        "/admin/federation-debug",
        &admin.user.locale.text("staff-federation-debug"),
        &body,
    )
    .into_response())
}

/// The signed-fetch probe outcome: pretty JSON or the client's error. A
/// budget-suppressed target is probed a second time past the budget — this
/// page exists to show the *underlying* failure, and the pre-flight refusal
/// alone says nothing about it. The probe records its outcome like any fetch,
/// so a success also clears the suppression.
async fn fetch_section(locale: crate::web::i18n::Locale, state: &AppState, url: &str) -> Markup {
    let suppression = match state.federation.fetch_object_following(url).await {
        Ok(object) => return fetched_json(locale, url, &object, None),
        Err(FederationError::FetchSuppressed(key)) => key,
        Err(error) => {
            return html! {
                p.admin-flash.is-error role="alert" {
                    (locale.text("staff-fetch-failed")) " " (error.to_string())
                }
            };
        }
    };
    match state
        .federation
        .fetch_object_following_ignoring_budget(url)
        .await
    {
        Ok(object) => fetched_json(locale, url, &object, Some(&suppression)),
        Err(error) => html! {
            p.admin-flash.is-error role="alert" {
                (locale.text("staff-fetch-suppressed-by-the-finite-failure-budget-for")) " "
                code { (suppression) }
                " " (locale.text("staff-probed-past-it-for-this-page-and-the-underlying-failure"))
            }
            p.admin-flash.is-error role="alert" {
                (error.to_string())
            }
        },
    }
}

fn fetched_json(
    locale: crate::web::i18n::Locale,
    url: &str,
    object: &serde_json::Value,
    cleared_suppression: Option<&str>,
) -> Markup {
    let pretty = serde_json::to_string_pretty(object).unwrap_or_else(|_| object.to_string());
    html! {
        @if let Some(key) = cleared_suppression {
            p.admin-flash role="status" {
                (locale.text("staff-the-finite-failure-budget-for")) " " code { (key) }
                " " (locale.text("staff-had-suppressed-this-fetch-but-probing-past-it-succeeded-the"))
            }
        }
        p.admin-flash role="status" { (locale.text("staff-fetched")) " " code { (url) } "." }
        pre.admin-debug__json { code { (pretty) } }
    }
}

/// The `WebFinger` probe outcome: the resolved pick plus every candidate.
async fn webfinger_outcome(
    locale: crate::web::i18n::Locale,
    state: &AppState,
    raw: &str,
) -> Markup {
    let parsed: Acct = match raw.parse() {
        Ok(parsed) => parsed,
        Err(error) => {
            return html! {
                p.admin-flash.is-error role="alert" {
                    code { (raw) } " " (locale.text("staff-is-not-a-valid-handle")) " " (error.to_string())
                }
            };
        }
    };
    match state.federation.resolve_acct(&parsed).await {
        Ok(resolved) => html! {
            p.admin-flash role="status" {
                code { (resolved.acct.to_string()) } " " (locale.text("staff-resolves-to")) " "
                code { (resolved.actor_uri) }
            }
            (crate::web::view::data_table(&html! {
                thead {
                    tr {
                        th scope="col" { (locale.text("staff-advertised-actor")) }
                        th scope="col" { (locale.text("staff-type")) }
                    }
                }
                tbody {
                    @for candidate in &resolved.candidates {
                        tr {
                            td { code { (candidate.actor_uri) } }
                            td.is-tight {
                                (candidate.advertised_type.as_deref().unwrap_or("(unspecified)"))
                            }
                        }
                    }
                }
            }))
            @if let Some(template) = &resolved.subscribe_template {
                p.settings-field__hint {
                    (locale.text("staff-remote-interaction-template")) " " code { (template) }
                }
            }
        },
        Err(error) => html! {
            p.admin-flash.is-error role="alert" {
                (locale.text("staff-resolve-failed")) " " (error.to_string())
            }
        },
    }
}
