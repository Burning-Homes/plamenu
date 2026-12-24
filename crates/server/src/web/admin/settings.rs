//! Instance settings for the admin dashboard — branding, contact and custom
//! CSS (Mastodon's `admin/settings` pages backed by `Form::AdminSettings`).
//! The values feed the instance API entities, `GET /api/v1/instance/
//! extended_description` and `/custom.css`. All pages require
//! `MANAGE_SETTINGS`.
//!
//! The page is ~90 knobs, so it is split into collapsed `<details>` groups,
//! each its own form with its own Save button ([`Section`]). A submit carries
//! only its group's fields and the handler overlays them on the stored row,
//! so one group can never reset another. With JS on, a field whose governing
//! option is not selected is hidden (`data-show-when`); with JS off every
//! field stays visible and every group still saves.

use axum::extract::{Form, Multipart, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use maud::{Html, html};
use plamenu_db::instance_settings::{
    DomainBlocksDisclosure, GroupCreationPolicy, InstanceSettings, RegistrationsMode,
    SettingsUpdate,
};
use plamenu_db::role::permission;
use plamenu_db::site_upload::{self, NewVariant, SiteUpload};
use plamenu_db::{account, custom_emoji, instance_settings};
use serde::Deserialize;

use super::super::clock::ViewerClock;
use super::super::view::icon;
use super::{WebAdmin, admin_shell};
use crate::AppState;
use crate::media_processing::process_site_upload_blocking;
use crate::web::session::csrf_rejection;

/// Mastodon's `Form::AdminSettings::DESCRIPTION_LIMIT`.
const DESCRIPTION_LIMIT: usize = 200;

/// One collapsible group of settings. Each is a separate form naming itself
/// in a hidden `section` field; [`save`] applies only that group's fields on
/// top of the stored values. A form that names no section (an older client,
/// or a test) submits the whole set at once — [`Section::All`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    All,
    Branding,
    Landing,
    Registrations,
    Groups,
    Posting,
    CustomEmoji,
    Webxdc,
    Timelines,
    Discovery,
    Anonymous,
    Federation,
    Images,
    Video,
    Retention,
    Translation,
    Limits,
    Appearance,
}

impl Section {
    /// The form value / DOM id suffix; `All` has none (it is never rendered).
    fn key(self) -> &'static str {
        match self {
            Self::All => "",
            Self::Branding => "branding",
            Self::Landing => "landing",
            Self::Registrations => "registrations",
            Self::Groups => "groups",
            Self::Posting => "posting",
            Self::CustomEmoji => "custom-emoji",
            Self::Webxdc => "webxdc",
            Self::Timelines => "timelines",
            Self::Discovery => "discovery",
            Self::Anonymous => "anonymous",
            Self::Federation => "federation",
            Self::Images => "images",
            Self::Video => "video",
            Self::Retention => "retention",
            Self::Translation => "translation",
            Self::Limits => "limits",
            Self::Appearance => "appearance",
        }
    }

    /// `None` for a value no section claims — a hand-made or corrupted
    /// submit, refused rather than silently applied as "everything".
    fn parse(value: &str) -> Option<Self> {
        let section = match value.trim() {
            "" => Self::All,
            "branding" => Self::Branding,
            "landing" => Self::Landing,
            "registrations" => Self::Registrations,
            "groups" => Self::Groups,
            "posting" => Self::Posting,
            "custom-emoji" => Self::CustomEmoji,
            "webxdc" => Self::Webxdc,
            "timelines" => Self::Timelines,
            "discovery" => Self::Discovery,
            "anonymous" => Self::Anonymous,
            "federation" => Self::Federation,
            "images" => Self::Images,
            "video" => Self::Video,
            "retention" => Self::Retention,
            "translation" => Self::Translation,
            "limits" => Self::Limits,
            "appearance" => Self::Appearance,
            _ => return None,
        };
        Some(section)
    }

    /// Whether a submit of `self` carries `other`'s fields.
    fn covers(self, other: Self) -> bool {
        self == Self::All || self == other
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct IndexQuery {
    flash: Option<String>,
    /// Free text for flash codes that carry one (test-e-mail results).
    detail: Option<String>,
    /// Which section to render expanded — the one just saved, so the operator
    /// lands back where they were working.
    open: Option<String>,
}

/// `GET /admin/settings` — the instance settings page: one collapsed
/// disclosure per group.
pub async fn index(
    State(state): State<AppState>,
    admin: WebAdmin,
    Query(query): Query<IndexQuery>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_SETTINGS)?;

    let settings = instance_settings::get(&state.pool).await.map_err(api_err)?;
    let emoji_settings = custom_emoji::settings(&state.pool).await.map_err(api_err)?;
    let webxdc_limits = plamenu_db::webxdc::limits(&state.pool)
        .await
        .map_err(api_err)?;
    let uploads = site_upload::all(&state.pool).await.map_err(api_err)?;
    let open = query.open.as_deref();
    let clock = &admin.user.clock;
    let csrf = admin.user.csrf.as_str();
    let ctx = SectionCtx { csrf, open };
    let body = html! {
        (flash_banner(admin.user.locale, query.flash.as_deref(), query.detail.as_deref()))
        p.settings-field__hint.admin-sections__intro {
            (admin.user.locale.text("staff-each-group-opens-on-its-own-and-saves-on-its"))
        }
        div.admin-sections data-settings-deps {
            (ctx.form(Section::Branding, &admin.user.locale.text("staff-server-identity"),
                &admin.user.locale.text("staff-name-description-and-who-to-contact"),
                &admin.user.locale.text("staff-save-identity"), &branding_fields(admin.user.locale, &settings)))
            (ctx.panel("site-images", &admin.user.locale.text("staff-site-images"),
                &admin.user.locale.text("staff-thumbnail-mascot-favicon-and-app-icon"),
                &site_images_fields(admin.user.locale, &state.config.domain, &uploads, csrf)))
            (ctx.form(Section::Landing, &admin.user.locale.text("staff-landing-page"),
                &admin.user.locale.text("staff-what-a-signed-out-visitor-sees-at-the-server-root"),
                &admin.user.locale.text("staff-save-landing-page"), &landing_fields(admin.user.locale, &settings)))
            (ctx.form(Section::Registrations, &admin.user.locale.text("staff-registrations"),
                &admin.user.locale.text("staff-who-may-sign-up-and-the-age-gate"),
                &admin.user.locale.text("staff-save-registrations"), &registrations_fields(&settings, clock)))
            (ctx.form(Section::Groups, &admin.user.locale.text("staff-groups"),
                &admin.user.locale.text("staff-who-may-create-local-communities"),
                &admin.user.locale.text("staff-save-groups"), &groups_fields(admin.user.locale, &settings)))
            (ctx.form(Section::Posting, &admin.user.locale.text("staff-posting-limits"),
                &admin.user.locale.text("staff-character-attachment-and-poll-caps"),
                &admin.user.locale.text("staff-save-posting-limits"), &posting_fields(admin.user.locale, &settings)))
            (ctx.form(Section::Webxdc, &admin.user.locale.text("staff-webxdc-apps"),
                &admin.user.locale.text("staff-package-sizes-and-retained-session-storage"),
                &admin.user.locale.text("staff-save-webxdc-limits"), &webxdc_fields(admin.user.locale, webxdc_limits)))
            (ctx.form(Section::CustomEmoji, &admin.user.locale.text("staff-custom-emoji-title"),
                &admin.user.locale.text("staff-personal-collections-and-local-emoji-uploads"),
                &admin.user.locale.text("staff-save-custom-emoji-settings"), &custom_emoji_fields(admin.user.locale, emoji_settings)))
            (ctx.form(Section::Timelines, &admin.user.locale.text("staff-timelines"),
                &admin.user.locale.text("staff-how-the-built-in-web-client-composes-feeds"),
                &admin.user.locale.text("staff-save-timelines"), &timeline_fields(admin.user.locale, &settings)))
            (ctx.form(Section::Discovery, &admin.user.locale.text("staff-discovery"),
                &admin.user.locale.text("staff-which-public-directories-and-apis-this-server-publishes"),
                &admin.user.locale.text("staff-save-discovery"), &discovery_fields(admin.user.locale, &settings)))
            (ctx.form(Section::Anonymous, &admin.user.locale.text("staff-anonymous-access"),
                &admin.user.locale.text("staff-what-a-signed-out-visitor-may-browse"),
                &admin.user.locale.text("staff-save-anonymous-access"), &anonymous_access_fields(admin.user.locale, &settings)))
            (ctx.form(Section::Federation, &admin.user.locale.text("staff-federation"),
                &admin.user.locale.text("staff-signature-posture-toward-other-servers"),
                &admin.user.locale.text("staff-save-federation"), &federation_fields(admin.user.locale, &settings, &state.config)))
            (ctx.form(Section::Images, &admin.user.locale.text("staff-image-processing"),
                &admin.user.locale.text("staff-how-uploaded-and-cached-images-are-stored"),
                &admin.user.locale.text("staff-save-image-processing"), &image_fields(admin.user.locale, &settings)))
            (ctx.form(Section::Video, &admin.user.locale.text("staff-video-audio"),
                &admin.user.locale.text("staff-transcoding-parameters-and-upload-caps"),
                &admin.user.locale.text("staff-save-video-audio"), &video_fields(admin.user.locale, &settings)))
            (ctx.form(Section::Retention, &admin.user.locale.text("staff-content-retention"),
                &admin.user.locale.text("staff-how-long-cached-remote-content-and-sign-in-logs-are"),
                &admin.user.locale.text("staff-save-retention"), &retention_fields(admin.user.locale, &settings)))
            (ctx.form(Section::Translation, &admin.user.locale.text("staff-translation"),
                &admin.user.locale.text("staff-translation-cache-and-backend-throttles"),
                &admin.user.locale.text("staff-save-translation"),
                &translation_fields(admin.user.locale, &settings, state.config.translation.is_some())))
            (ctx.form(Section::Limits, &admin.user.locale.text("staff-rate-limits"),
                &admin.user.locale.text("staff-request-throttles-for-the-api-and-the-web-client"),
                &admin.user.locale.text("staff-save-rate-limits"), &rate_limit_fields(admin.user.locale, &settings)))
            (ctx.form(Section::Appearance, &admin.user.locale.text("staff-appearance"),
                &admin.user.locale.text("staff-custom-css-served-to-every-web-page"),
                &admin.user.locale.text("staff-save-appearance"), &appearance_fields(admin.user.locale, &settings)))
            (ctx.panel("email", &admin.user.locale.text("staff-e-mail"),
                &admin.user.locale.text("staff-check-the-configured-smtp-relay"),
                &email_fields(admin.user.locale, state.config.smtp.is_some(), csrf)))
            (ctx.panel("maintenance", &admin.user.locale.text("staff-maintenance"),
                &admin.user.locale.text("staff-one-shot-housekeeping-jobs"),
                &maintenance_fields(admin.user.locale, csrf)))
        }
    };
    Ok(admin_shell(
        &admin,
        "/admin/settings",
        &admin.user.locale.text("staff-settings"),
        &body,
    )
    .into_response())
}

/// The per-request bits every section needs: the CSRF token and which section
/// the redirect asked to be expanded.
struct SectionCtx<'a> {
    csrf: &'a str,
    open: Option<&'a str>,
}

impl SectionCtx<'_> {
    /// A collapsible group that is not a settings form (site images, the
    /// e-mail probe, maintenance jobs — each carries its own small forms).
    fn panel(&self, key: &str, title: &str, blurb: &str, body: &Html) -> Html {
        html! {
            details.admin-section id=(format!("sec-{key}")) open[self.open == Some(key)] {
                summary.admin-section__summary {
                    span.admin-section__heading {
                        span.admin-section__title { (title) }
                        span.admin-section__blurb { (blurb) }
                    }
                    span.admin-section__caret { (icon("chevron")) }
                }
                div.admin-section__body { (body) }
            }
        }
    }

    /// A collapsible group whose body is one settings form, saving only its
    /// own fields.
    fn form(
        &self,
        section: Section,
        title: &str,
        blurb: &str,
        save_label: &str,
        fields: &Html,
    ) -> Html {
        let body = html! {
            form.admin-form method="post" action="/web/admin/settings" {
                input type="hidden" name="csrf" value=(self.csrf);
                input type="hidden" name="section" value=(section.key());
                (fields)
                div.admin-actions { button type="submit" { (save_label) } }
            }
        };
        self.panel(section.key(), title, blurb, &body)
    }
}

// ---- Section bodies ------------------------------------------------------

fn branding_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    html! {
        label id="setting-site-title" {
            (locale.text("staff-server-name"))
            input type="text" name="site_title" value=(settings.site_title) required;
        }
        label id="setting-site-short-description" {
            (locale.text("staff-short-description"))
            textarea name="site_short_description" rows="2"
                maxlength=(DESCRIPTION_LIMIT) { (settings.site_short_description) }
            span.settings-field__hint {
                (locale.text("staff-one-sentence-shown-in-link-previews-and-the-instance-api")) " " (DESCRIPTION_LIMIT) " " (locale.text("staff-characters"))
            }
        }
        label id="setting-site-extended-description" {
            (locale.text("staff-extended-description"))
            textarea name="site_extended_description" rows="8" {
                (settings.site_extended_description)
            }
            span.settings-field__hint { (locale.text("staff-markdown-the-server-s-public-about-page")) }
        }
        label id="setting-site-contact-username" {
            (locale.text("staff-contact-username"))
            input type="text" name="site_contact_username"
                value=(settings.site_contact_username);
            span.settings-field__hint { (locale.text("staff-a-local-account-published-as-the-server-contact")) }
        }
        label id="setting-site-contact-email" {
            (locale.text("staff-contact-e-mail"))
            input type="email" name="site_contact_email"
                value=(settings.site_contact_email);
            span.settings-field__hint { (locale.text("staff-published-as-the-server-contact-not-used-to-send-mail")) }
        }
    }
}

fn landing_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    html! {
        label id="setting-landing-page" {
            span.admin-check {
                input type="checkbox" name="landing_page" value="1"
                    checked[settings.landing_page];
                " " (locale.text("staff-public-welcome-page-at-the-server-root"))
            }
            span.settings-field__hint {
                (locale.text("staff-off-signed-out-visitors-go-straight-to-the-sign-in"))
            }
        }
        label.admin-form__nested id="setting-landing-show-stats" data-show-when="landing_page" {
            span.admin-check {
                input type="checkbox" name="landing_show_stats" value="1"
                    checked[settings.landing_show_stats];
                " " (locale.text("staff-show-server-statistics-on-it"))
            }
            span.settings-field__hint {
                (locale.text("staff-local-and-known-network-user-post-counts-plus-connected-relays"))
            }
        }
    }
}

/// Who may sign up, plus the age gate — with the auto-close notice (O3) when
/// the maintenance worker reverted unattended open registration.
fn registrations_fields(settings: &InstanceSettings, clock: &ViewerClock) -> Html {
    let mode = settings.registrations_mode();
    html! {
        label id="setting-registrations-mode" {
            (clock.locale().text("staff-who-may-sign-up"))
            select name="registrations_mode" {
                option value="none" selected[mode == RegistrationsMode::None] {
                    (clock.locale().text("staff-nobody-the-operator-creates-accounts"))
                }
                option value="approved" selected[mode == RegistrationsMode::Approved] {
                    (clock.locale().text("staff-anyone-with-admin-approval"))
                }
                option value="open" selected[mode == RegistrationsMode::Open] {
                    (clock.locale().text("staff-anyone"))
                }
            }
            span.settings-field__hint {
                (clock.locale().text("staff-self-service-sign-up-also-needs-an-smtp-relay-smtp"))
            }
            @if let Some(closed_at) = settings.registrations_auto_closed_at {
                span.settings-field__hint {
                    (clock.locale().text("staff-switched-from-open-to-approval-mode-on")) " "
                    (clock.element(closed_at))
                    " " (clock.locale().text("staff-because-no-moderator-had-been-active-for-a-week-saving"))
                }
            }
        }
        label id="setting-min-age" data-show-when="registrations_mode!=none" {
            (clock.locale().text("staff-minimum-sign-up-age"))
            input type="number" name="min_age" min="0" max="120" step="1"
                value=(settings.min_age);
            span.settings-field__hint {
                (clock.locale().text("staff-0-turns-the-age-gate-off-a-positive-value-asks"))
            }
        }
    }
}

/// The group creation policy select.
fn groups_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    let policy = settings.group_creation_policy();
    html! {
        label id="setting-group-creation-policy" {
            (locale.text("staff-who-may-create-groups"))
            select name="group_creation_policy" {
                option value="everyone" selected[policy == GroupCreationPolicy::Everyone] {
                    (locale.text("staff-anyone-with-an-account"))
                }
                option value="approved" selected[policy == GroupCreationPolicy::Approved] {
                    (locale.text("staff-staff-plus-approved-accounts"))
                }
                option value="admins" selected[policy == GroupCreationPolicy::Admins] {
                    (locale.text("staff-staff-only"))
                }
            }
            span.settings-field__hint {
                (locale.text("staff-local-communities-other-servers-can-follow-until-the-per-account"))
            }
        }
    }
}

fn posting_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    html! {
        (limit_field("max_characters", &locale.text("staff-characters-per-post"), settings.max_characters,
            &locale.text("staff-counted-like-mastodon-a-url-weighs-23-a-mention-s")))
        (limit_field("max_characters_long_form", &locale.text("staff-characters-per-long-form-post"),
            settings.max_characters_long_form,
            &locale.text("staff-only-for-posts-published-as-articles-which-federate-their-full")))
        div.admin-form__grid {
            (limit_field("max_media_attachments", &locale.text("staff-attachments-per-post"),
                settings.max_media_attachments, ""))
            (limit_field("poll_max_options", &locale.text("staff-poll-choices"), settings.poll_max_options, ""))
        }
    }
}

fn webxdc_fields(locale: crate::web::i18n::Locale, limits: plamenu_db::webxdc::Limits) -> Html {
    html! {
        p.settings-field__hint { (locale.text("staff-sizes-are-in-mib-package-limits-apply-to-uploads-and")) }
        p { a href="/admin/webxdc" { (locale.text("staff-manage-sessions-and-storage")) } }
        div.admin-form__grid {
            label id="setting-webxdc-personal-apps" {
                (locale.text("staff-personal-apps-per-member"))
                input type="number" name="webxdc_personal_apps" min="0" max="10000"
                    step="1" value=(limits.personal_apps) required;
                span.settings-field__hint { (locale.text("staff-0-disables-saving-apps-to-personal-libraries-one-off-session")) }
            }
            @for (name, label, value, max) in [
                ("webxdc_bundle_mb", &locale.text("staff-package-upload"), limits.bundle_mb, 512),
                ("webxdc_expanded_mb", &locale.text("staff-expanded-package"), limits.expanded_mb, 1024),
                ("webxdc_file_mb", &locale.text("staff-individual-file-inside-a-package"), limits.file_mb, 512),
                ("webxdc_session_mb", &locale.text("staff-storage-per-session"), limits.session_mb, 65_536),
                ("webxdc_account_mb", &locale.text("staff-storage-per-local-account"), limits.account_mb, 1_048_576),
                ("webxdc_total_mb", &locale.text("staff-total-server-storage"), limits.total_mb, 1_048_576),
            ] {
                label id=(crate::web::search::anchor(name)) { (label) input type="number" name=(name) min="1" max=(max) step="1" value=(value) required; }
            }
        }
        p.settings-field__hint { (locale.text("staff-session-storage-counts-the-original-package-expanded-files-and-durable")) }
    }
}

fn custom_emoji_fields(
    locale: crate::web::i18n::Locale,
    settings: custom_emoji::CustomEmojiSettings,
) -> Html {
    html! {
        div.admin-form__grid {
            label id="setting-personal-emoji-limit" {
                (locale.text("staff-personal-emoji-per-member"))
                input type="number" name="personal_emoji_limit" min="0" step="1"
                    value=(settings.personal_limit) required;
                span.settings-field__hint {
                    (locale.text("staff-how-many-personal-custom-emoji-one-member-may-keep-0"))
                }
            }
            label id="setting-custom-emoji-max-file-size-kb" {
                (locale.text("staff-largest-custom-emoji-file-kib"))
                input type="number" name="custom_emoji_max_file_size_kb" min="1" max="16384"
                    step="1" value=(settings.max_file_size_kb) required;
                span.settings-field__hint {
                    (locale.text("staff-applies-to-png-gif-and-webp-files-added-by-upload"))
                }
            }
        }
        p.settings-field__hint {
            a href="/admin/custom-emojis" { (locale.text("staff-manage-custom-emoji-and-review-trends")) }
        }
    }
}

/// Feed presentation in the built-in web client. Nothing here reaches
/// `/api/v1/timelines/*` — a third-party client keeps every boost row and does
/// its own thing with them.
fn timeline_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    html! {
        label id="setting-boost-collapse" {
            span.admin-check {
                input type="checkbox" name="boost_collapse" value="1"
                    checked[settings.boost_collapse];
                " " (locale.text("staff-merge-repeated-boosts-into-one-post"))
            }
            span.settings-field__hint {
                (locale.text("staff-home-and-list-timelines-in-this-server-s-own-web"))
            }
        }
        label.admin-form__nested id="setting-boost-collapse-lookback" data-show-when="boost_collapse" {
            (locale.text("staff-look-back-this-many-posts"))
            input type="number" name="boost_collapse_lookback"
                value=(settings.boost_collapse_lookback) min="0" max="500" step="1" required;
            span.settings-field__hint {
                (locale.text("staff-0-the-default-merges-only-within-the-page-being-read"))
            }
        }
    }
}

fn discovery_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    html! {
        label id="setting-peers-api-enabled" {
            span.admin-check {
                input type="checkbox" name="peers_api_enabled" value="1"
                    checked[settings.peers_api_enabled];
                " " (locale.text("staff-publish-the-list-of-discovered-servers"))
            }
            span.settings-field__hint { (locale.text("staff-serves-api-v1-instance-peers-and-api-v1-peers-search")) }
        }
        label id="setting-activity-api-enabled" {
            span.admin-check {
                input type="checkbox" name="activity_api_enabled" value="1"
                    checked[settings.activity_api_enabled];
                " " (locale.text("staff-publish-aggregate-weekly-activity"))
            }
            span.settings-field__hint {
                (locale.text("staff-serves-api-v1-instance-activity-posts-sign-ins-and-sign"))
            }
        }
        label id="setting-profile-directory" {
            span.admin-check {
                input type="checkbox" name="profile_directory" value="1"
                    checked[settings.profile_directory];
                " " (locale.text("staff-profile-directory"))
            }
            span.settings-field__hint {
                (locale.text("staff-serves-api-v1-directory-profiles-that-opted-in-to-discovery"))
            }
        }
        label id="setting-trends-enabled" {
            span.admin-check {
                input type="checkbox" name="trends_enabled" value="1"
                    checked[settings.trends_enabled];
                " " (locale.text("staff-trends"))
            }
            span.settings-field__hint {
                (locale.text("staff-serves-api-v1-trends-tags-hashtags-gaining-traction"))
            }
        }
        label.admin-form__nested id="setting-trendable-by-default" data-show-when="trends_enabled" {
            span.admin-check {
                input type="checkbox" name="trendable_by_default" value="1"
                    checked[settings.trendable_by_default];
                " " (locale.text("staff-let-tags-trend-without-review"))
            }
            span.settings-field__hint {
                (locale.text("staff-otherwise-a-moderator-approves-each-hashtag-before-it-may-trend"))
            }
        }
        label id="setting-public-timeline-replies" {
            span.admin-check {
                input type="checkbox" name="public_timeline_replies" value="1"
                    checked[settings.public_timeline_replies];
                " " (locale.text("staff-show-replies-on-the-public-timelines"))
            }
            span.settings-field__hint {
                (locale.text("staff-off-like-mastodon-the-federated-and-local-timelines-carry-posts"))
            }
        }
        (disclosure_field(locale, "show_domain_blocks", &locale.text("staff-show-the-moderated-server-list"),
            settings.show_domain_blocks(),
            &locale.text("staff-who-may-read-the-limited-and-suspended-domains-on-api"), ""))
        (disclosure_field(locale, "show_domain_blocks_rationale", &locale.text("staff-show-why-they-were-moderated"),
            settings.show_domain_blocks_rationale(),
            &locale.text("staff-who-may-read-each-entry-s-public-comment"),
            "show_domain_blocks!=disabled"))
    }
}

/// What a signed-out visitor may browse. Profiles and individual public posts
/// stay visible regardless of these.
fn anonymous_access_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    html! {
        p.settings-field__hint {
            (locale.text("staff-profiles-and-individual-public-posts-are-always-visible-to-signed"))
        }
        label id="setting-timeline-preview-federated" {
            span.admin-check {
                input type="checkbox" name="timeline_preview_federated" value="1"
                    checked[settings.timeline_preview_federated];
                " " (locale.text("staff-federated-timeline"))
            }
        }
        label id="setting-timeline-preview-local" {
            span.admin-check {
                input type="checkbox" name="timeline_preview_local" value="1"
                    checked[settings.timeline_preview_local];
                " " (locale.text("staff-local-timeline"))
            }
        }
        label id="setting-timeline-preview-tag" {
            span.admin-check {
                input type="checkbox" name="timeline_preview_tag" value="1"
                    checked[settings.timeline_preview_tag];
                " " (locale.text("staff-hashtag-timelines"))
            }
        }
        label id="setting-public-search" {
            span.admin-check {
                input type="checkbox" name="public_search" value="1"
                    checked[settings.public_search];
                " " (locale.text("staff-search"))
            }
        }
        label id="setting-anon-trends" data-show-when="trends_enabled" {
            span.admin-check {
                input type="checkbox" name="anon_trends" value="1"
                    checked[settings.anon_trends];
                " " (locale.text("staff-trending-pages"))
            }
            span.settings-field__hint {
                (locale.text("staff-web-only-the-trends-api-is-public-whenever-trends-are"))
            }
        }
        label id="setting-anon-directory" data-show-when="profile_directory" {
            span.admin-check {
                input type="checkbox" name="anon_directory" value="1"
                    checked[settings.anon_directory];
                " " (locale.text("staff-people-directory"))
            }
            span.settings-field__hint {
                (locale.text("staff-web-only-the-directory-api-is-public-whenever-the-profile"))
            }
        }
        label.admin-form__nested id="setting-anon-directory-federated" data-show-when="anon_directory" {
            span.admin-check {
                input type="checkbox" name="anon_directory_federated" value="1"
                    checked[settings.anon_directory_federated];
                " " (locale.text("staff-including-remote-profiles"))
            }
            span.settings-field__hint {
                (locale.text("staff-off-signed-out-visitors-see-only-this-server-s-accounts"))
            }
        }
        label id="setting-anon-groups" {
            span.admin-check {
                input type="checkbox" name="anon_groups" value="1"
                    checked[settings.anon_groups];
                " " (locale.text("staff-groups-directory"))
            }
        }
    }
}

/// Federation posture overrides (O4). Every knob here also exists in
/// plamenu.toml as the bootstrap default; a value chosen here wins and takes
/// effect within the settings-cache TTL.
fn federation_fields(
    locale: crate::web::i18n::Locale,
    settings: &InstanceSettings,
    config: &crate::config::Config,
) -> Html {
    // The carve-out only bites under secure mode, which may be on either
    // because it was forced here or because the config file defaults it on.
    let when_secure = if config.authorized_fetch {
        "authorized_fetch=on|authorized_fetch="
    } else {
        "authorized_fetch=on"
    };
    html! {
        (override_toggle(locale, "authorized_fetch", &locale.text("staff-authorized-fetch-secure-mode"),
            settings.authorized_fetch, config.authorized_fetch,
            &locale.text("staff-require-an-http-signature-on-activitypub-fetches-of-actors-posts"), ""))
        (override_toggle(locale, "authorized_fetch_unsigned_profile",
            &locale.text("staff-serve-profiles-to-unsigned-fetchers"),
            settings.authorized_fetch_unsigned_profile,
            config.authorized_fetch_unsigned_profile,
            &locale.text("staff-answer-an-unsigned-actor-fetch-with-the-full-profile-instead"), when_secure))
        label id="setting-emit-integrity-proofs" {
            span.admin-check {
                input type="checkbox" name="emit_integrity_proofs" value="1"
                    checked[settings.emit_integrity_proofs];
                " " (locale.text("staff-sign-outgoing-activities-with-integrity-proofs-fep-8b32"))
            }
            span.settings-field__hint {
                (locale.text("staff-an-ed25519-proof-travels-with-the-activity-so-receivers-and"))
            }
        }
        label id="setting-emit-rfc9421" {
            span.admin-check {
                input type="checkbox" name="emit_rfc9421" value="1"
                    checked[settings.emit_rfc9421];
                " " (locale.text("staff-offer-rfc-9421-http-signatures-double-knock"))
            }
            span.settings-field__hint {
                (locale.text("staff-try-the-modern-dialect-on-deliveries-first-remembering-per-host"))
            }
        }
        (override_toggle(locale, "conversation_containers",
            &locale.text("staff-own-conversation-containers-fep-171b"),
            settings.conversation_containers, config.conversation_containers,
            &locale.text("staff-publish-a-container-collection-for-private-conversations-rooted-here-letting"), ""))
    }
}

/// `data-show-when` expressions for the image-quality knobs: each encoder's
/// parameters only appear while some rendition actually uses that encoder.
const WHEN_AVIF_FULL: &str = "media_full_processing=avif|media_remote_full_processing=avif";
const WHEN_AVIF_PREVIEW: &str = "media_preview_processing=avif|media_cached_image_processing=avif";
const WHEN_AVIF: &str = "media_full_processing=avif|media_remote_full_processing=avif\
                         |media_preview_processing=avif|media_cached_image_processing=avif";
const WHEN_JPEG: &str = "media_full_processing=jpeg|media_remote_full_processing=jpeg\
                         |media_preview_processing=jpeg";
const WHEN_JXL: &str = "media_full_processing=jxl|media_remote_full_processing=jxl";
const WHEN_REENCODE: &str =
    "media_full_processing!=passthrough|media_remote_full_processing!=passthrough";

/// How image uploads and incoming image caches are processed. Local
/// avatars/headers are always a Mastodon-compatible photo (never AVIF) and
/// are not configurable here.
#[allow(clippy::too_many_lines, reason = "one flat form section")]
fn image_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    let full = settings.media_full_processing.as_str();
    let remote_full = settings.media_remote_full_processing.as_str();
    let preview = settings.media_preview_processing.as_str();
    let cached = settings.media_cached_image_processing.as_str();
    html! {
        h4.admin-section__label { (locale.text("staff-renditions")) }
        label id="setting-media-full-processing" {
            (locale.text("staff-uploaded-image-originals"))
            (full_processing_select(locale, "media_full_processing", full, &locale.text("staff-keep-as-uploaded")))
            span.settings-field__hint {
                (locale.text("staff-keep-as-uploaded-preserves-format-and-quality-stripping-only-exif"))
            }
        }
        label id="setting-media-remote-full-processing" {
            (locale.text("staff-incoming-image-originals"))
            (full_processing_select(locale, "media_remote_full_processing", remote_full,
                &locale.text("staff-keep-as-they-arrived")))
            span.settings-field__hint {
                (locale.text("staff-the-same-choice-for-full-size-images-arriving-in-other"))
            }
        }
        label id="setting-media-preview-processing" {
            (locale.text("staff-preview-thumbnails"))
            select name="media_preview_processing" {
                option value="avif" selected[preview == "avif"] { (locale.text("staff-avif-smallest")) }
                option value="jpeg" selected[preview == "jpeg"] { (locale.text("staff-jpeg")) }
            }
            span.settings-field__hint {
                (locale.text("staff-the-downscaled-preview-shown-in-timelines-local-and-remote-alike"))
            }
        }
        label id="setting-media-cached-image-processing" {
            (locale.text("staff-incoming-emoji-avatar-link-card-images"))
            select name="media_cached_image_processing" {
                option value="avif" selected[cached == "avif"] { (locale.text("staff-re-encode-to-avif-smallest")) }
                option value="passthrough" selected[cached == "passthrough"] {
                    (locale.text("staff-keep-as-they-arrived"))
                }
            }
            span.settings-field__hint {
                (locale.text("staff-served-only-to-this-server-s-own-users-so-avif"))
            }
        }

        h4.admin-section__label { (locale.text("staff-encoder-settings")) }
        div.admin-form__grid {
            label id="setting-media-avif-quality" data-show-when=(WHEN_AVIF) {
                (locale.text("staff-avif-quality-1-100"))
                input type="number" name="media_avif_quality" min="1" max="100" step="1"
                    value=(settings.media_avif_quality);
            }
            label id="setting-media-avif-speed-full" data-show-when=(WHEN_AVIF_FULL) {
                (locale.text("staff-avif-speed-originals-1-10"))
                input type="number" name="media_avif_speed_full" min="1" max="10" step="1"
                    value=(settings.media_avif_speed_full);
                span.settings-field__hint {
                    (locale.text("staff-higher-is-faster-but-larger-originals-may-encode-while-a"))
                }
            }
            label id="setting-media-avif-speed-preview" data-show-when=(WHEN_AVIF_PREVIEW) {
                (locale.text("staff-avif-speed-previews-1-10"))
                input type="number" name="media_avif_speed_preview" min="1" max="10" step="1"
                    value=(settings.media_avif_speed_preview);
                span.settings-field__hint {
                    (locale.text("staff-off-the-hot-path-can-afford-a-denser-slower-setting"))
                }
            }
            label id="setting-media-jpeg-quality" data-show-when=(WHEN_JPEG) {
                (locale.text("staff-jpeg-quality-1-100"))
                input type="number" name="media_jpeg_quality" min="1" max="100" step="1"
                    value=(settings.media_jpeg_quality);
            }
            label id="setting-media-jxl-distance" data-show-when=(WHEN_JXL) {
                (locale.text("staff-jpeg-xl-distance-0-15"))
                input type="number" name="media_jxl_distance" min="0" max="15" step="0.1"
                    value=(settings.media_jxl_distance);
                span.settings-field__hint {
                    (locale.text("staff-1-0-is-visually-lossless-0-mathematically-lossless-needs-an"))
                }
            }
            label id="setting-media-jxl-effort" data-show-when=(WHEN_JXL) {
                (locale.text("staff-jpeg-xl-effort-1-9"))
                input type="number" name="media_jxl_effort" min="1" max="9" step="1"
                    value=(settings.media_jxl_effort);
                span.settings-field__hint { (locale.text("staff-higher-is-denser-but-slower")) }
            }
            label id="setting-media-max-edge" data-show-when=(WHEN_REENCODE) {
                (locale.text("staff-re-encoded-size-cap-px-longest-edge"))
                input type="number" name="media_max_edge" min="320" max="8192" step="1"
                    value=(settings.media_max_edge);
                span.settings-field__hint {
                    (locale.text("staff-keep-as-uploaded-images-are-never-resized"))
                }
            }
            label id="setting-media-max-image-mb" {
                (locale.text("staff-largest-image-upload-mib"))
                input type="number" name="media_max_image_mb" min="1" max="16" step="1"
                    value=(settings.media_max_image_mb);
            }
        }

        h4.admin-section__label { (locale.text("staff-animated-gifs")) }
        label id="setting-media-local-gif-handling" {
            (locale.text("staff-uploaded-gifs"))
            select name="media_local_gif_handling" {
                option value="gifv" selected[settings.media_local_gif_handling == "gifv"] {
                    (locale.text("staff-convert-to-looping-video-mastodon-style-gifv"))
                }
                option value="keep" selected[settings.media_local_gif_handling == "keep"] {
                    (locale.text("staff-keep-as-gif"))
                }
            }
            span.settings-field__hint {
                (locale.text("staff-the-looping-video-is-much-smaller-but-h-264-cannot"))
            }
        }
        label id="setting-media-remote-gif-handling" {
            (locale.text("staff-incoming-gifs"))
            select name="media_remote_gif_handling" {
                option value="keep" selected[settings.media_remote_gif_handling == "keep"] {
                    (locale.text("staff-keep-as-they-arrived"))
                }
                option value="gifv" selected[settings.media_remote_gif_handling == "gifv"] {
                    (locale.text("staff-convert-opaque-ones-to-looping-video"))
                }
                option value="webp" selected[settings.media_remote_gif_handling == "webp"] {
                    (locale.text("staff-re-encode-to-animated-webp-alpha-safe"))
                }
            }
            span.settings-field__hint {
                (locale.text("staff-keeping-the-origin-s-bytes-preserves-pixel-art-and-transparency"))
            }
        }
    }
}

/// The four-way original-rendition selector, shared by the local-upload and
/// incoming-attachment settings.
fn full_processing_select(
    locale: crate::web::i18n::Locale,
    name: &str,
    value: &str,
    keep_label: &str,
) -> Html {
    html! {
        select name=(name) {
            option value="passthrough" selected[value == "passthrough"] {
                (keep_label) " " (locale.text("staff-strip-metadata-only"))
            }
            option value="avif" selected[value == "avif"] { (locale.text("staff-re-encode-to-avif-smallest")) }
            option value="jpeg" selected[value == "jpeg"] { (locale.text("staff-re-encode-to-jpeg")) }
            option value="jxl" selected[value == "jxl"] { (locale.text("staff-re-encode-to-jpeg-xl-experimental")) }
        }
    }
}

/// Video/audio transcode parameters, upload caps and the heavy-work
/// concurrency knob. Remote video is remux-only by design and unaffected by
/// the encoder settings here.
fn video_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    const PRESETS: &[&str] = &[
        "ultrafast",
        "superfast",
        "veryfast",
        "faster",
        "fast",
        "medium",
        "slow",
    ];
    html! {
        p.settings-field__hint {
            (locale.text("staff-applies-to-uploads-that-need-re-encoding-already-compatible-files"))
        }
        label id="setting-media-video-preset" {
            (locale.text("staff-x264-preset"))
            select name="media_video_preset" {
                @for preset in PRESETS {
                    option value=(preset) selected[settings.media_video_preset == *preset] {
                        (locale.text(&format!("staff-x264-{preset}")))
                    }
                }
            }
            span.settings-field__hint {
                (locale.text("staff-slower-presets-fit-more-quality-into-the-same-bitrate-at"))
            }
        }
        label id="setting-media-video-rate-mode" {
            (locale.text("staff-rate-control"))
            select name="media_video_rate_mode" {
                option value="abr" selected[settings.media_video_rate_mode == "abr"] {
                    (locale.text("staff-bitrate-budget-mastodon-compatible-sizes"))
                }
                option value="crf" selected[settings.media_video_rate_mode == "crf"] {
                    (locale.text("staff-constant-quality-crf"))
                }
            }
            span.settings-field__hint {
                (locale.text("staff-the-budget-caps-file-size-predictably-constant-quality-spends-bytes"))
            }
        }
        div.admin-form__grid {
            label id="setting-media-video-crf" data-show-when="media_video_rate_mode=crf" {
                (locale.text("staff-crf-0-51-lower-is-better"))
                input type="number" name="media_video_crf" min="0" max="51" step="1"
                    value=(settings.media_video_crf);
            }
            label id="setting-media-audio-bitrate-kbps" {
                (locale.text("staff-audio-bitrate-kbps"))
                input type="number" name="media_audio_bitrate_kbps" min="32" max="320" step="1"
                    value=(settings.media_audio_bitrate_kbps);
                span.settings-field__hint { (locale.text("staff-aac-for-transcoded-sound-tracks")) }
            }
            label id="setting-media-max-av-mb" {
                (locale.text("staff-largest-video-audio-upload-mib"))
                input type="number" name="media_max_av_mb" min="1" max="99" step="1"
                    value=(settings.media_max_av_mb);
                span.settings-field__hint {
                    (locale.text("staff-also-the-size-the-bitrate-budget-squeezes-long-videos-into"))
                }
            }
            label id="setting-media-gifv-max-seconds" {
                (locale.text("staff-soundless-video-treated-as-a-gif-up-to-s"))
                input type="number" name="media_gifv_max_seconds" min="1" max="3600" step="1"
                    value=(settings.media_gifv_max_seconds);
                span.settings-field__hint {
                    (locale.text("staff-shorter-soundless-videos-autoplay-and-loop-mastodon-s-gifv-longer"))
                }
            }
            label id="setting-media-processing-concurrency" {
                (locale.text("staff-concurrent-heavy-media-jobs"))
                input type="number" name="media_processing_concurrency" min="0" max="64" step="1"
                    value=(settings.media_processing_concurrency);
                span.settings-field__hint {
                    (locale.text("staff-how-many-re-encodes-ffmpeg-or-image-run-at-once"))
                }
            }
        }
    }
}

fn retention_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    html! {
        p.settings-field__hint {
            (locale.text("staff-only-cached-copies-of-other-servers-content-are-evicted-posts"))
        }
        h4.admin-section__label { (locale.text("staff-remote-video")) }
        label id="setting-remote-video-max-mb" {
            (locale.text("staff-cache-budget-per-video-mib"))
            input type="number" name="remote_video_max_mb" min="0" step="1"
                value=(settings.remote_video_max_mb);
            span.settings-field__hint {
                (locale.text("staff-long-form-remote-video-peertube-is-downloaded-on-its-first"))
            }
        }
        div.admin-form__grid data-show-when="remote_video_max_mb!=0" {
            label id="setting-remote-video-max-height" {
                (locale.text("staff-preferred-resolution-cap-px-tall"))
                input type="number" name="remote_video_max_height" min="0" step="1"
                    value=(settings.remote_video_max_height);
                span.settings-field__hint {
                    (locale.text("staff-the-tallest-rendition-at-or-under-this-height-is-cached"))
                }
            }
            label id="setting-media-video-retention-days" {
                (locale.text("staff-retention-days"))
                input type="number" name="media_video_retention_days" min="0" step="1"
                    value=[settings.media_video_retention_days]
                    placeholder=(locale.text("staff-same-as-images"));
                span.settings-field__hint {
                    (locale.text("staff-videos-are-big-and-cheap-to-refetch-so-they-can"))
                }
            }
            label id="setting-media-video-cache-max-gb" {
                (locale.text("staff-cache-size-cap-gib"))
                input type="number" name="media_video_cache_max_gb" min="0" step="1"
                    value=(settings.media_video_cache_max_gb);
                span.settings-field__hint {
                    (locale.text("staff-least-recently-watched-evicted-first-0-no-cap"))
                }
            }
        }
        h4.admin-section__label { (locale.text("staff-remote-images")) }
        div.admin-form__grid {
            label id="setting-media-cache-retention-days" {
                (locale.text("staff-attachment-retention-days"))
                input type="number" name="media_cache_retention_days" min="0" step="1"
                    value=(settings.media_cache_retention_days);
                span.settings-field__hint { (locale.text("staff-0-disables-eviction")) }
            }
            label id="setting-media-profile-retention-days" {
                (locale.text("staff-avatar-header-retention-days"))
                input type="number" name="media_profile_retention_days" min="0" step="1"
                    value=(settings.media_profile_retention_days);
                span.settings-field__hint { (locale.text("staff-0-keeps-them-forever")) }
            }
            label id="setting-media-card-retention-days" {
                (locale.text("staff-link-card-image-retention-days"))
                input type="number" name="media_card_retention_days" min="0" step="1"
                    value=(settings.media_card_retention_days);
                span.settings-field__hint { (locale.text("staff-0-keeps-them-forever")) }
            }
            label id="setting-media-emoji-retention-days" {
                (locale.text("staff-custom-emoji-retention-days"))
                input type="number" name="media_emoji_retention_days" min="0" step="1"
                    value=(settings.media_emoji_retention_days);
                span.settings-field__hint { (locale.text("staff-0-keeps-them-forever")) }
            }
            label id="setting-media-cache-max-gb" {
                (locale.text("staff-image-cache-size-cap-gib"))
                input type="number" name="media_cache_max_gb" min="0" step="1"
                    value=(settings.media_cache_max_gb);
                span.settings-field__hint { (locale.text("staff-oldest-evicted-first-0-no-cap")) }
            }
        }
        h4.admin-section__label { (locale.text("staff-sign-in-log")) }
        label id="setting-ip-retention-days" {
            (locale.text("staff-ip-sign-in-log-retention-days"))
            input type="number" name="ip_retention_days" min="1" step="1"
                value=(settings.ip_retention_days);
            span.settings-field__hint {
                (locale.text("staff-stored-ip-addresses-and-sign-in-log-entries-older-than"))
            }
        }
    }
}

/// The status-translation cache and backend-protection knobs. Rendered
/// whether or not a backend is configured — the backend itself lives in the
/// config file.
fn translation_fields(
    locale: crate::web::i18n::Locale,
    settings: &InstanceSettings,
    configured: bool,
) -> Html {
    html! {
        @if !configured {
            p.settings-field__hint {
                (locale.text("staff-no-translation-section-in-plamenu-toml-so-translation-is-off"))
            }
        }
        div.admin-form__grid {
            label id="setting-translation-cache-retention-days" {
                (locale.text("staff-cached-translation-retention-days"))
                input type="number" name="translation_cache_retention_days" min="0" step="1"
                    value=(settings.translation_cache_retention_days);
                span.settings-field__hint {
                    (locale.text("staff-unused-translations-are-pruned-after-this-editing-or-deleting-a"))
                }
            }
            label id="setting-translation-cache-max-rows" {
                (locale.text("staff-cached-translation-row-cap"))
                input type="number" name="translation_cache_max_rows" min="0" step="1"
                    value=(settings.translation_cache_max_rows);
                span.settings-field__hint {
                    (locale.text("staff-least-recently-used-evicted-beyond-it-0-no-cap"))
                }
            }
            label id="setting-translation-backend-concurrency" {
                (locale.text("staff-backend-concurrency"))
                input type="number" name="translation_backend_concurrency" min="1" step="1"
                    value=(settings.translation_backend_concurrency);
                span.settings-field__hint {
                    (locale.text("staff-match-a-self-hosted-backend-s-parallel-slots-2-for"))
                }
            }
            label id="setting-translation-user-rate-limit-per-hour" {
                (locale.text("staff-per-user-translations-per-hour"))
                input type="number" name="translation_user_rate_limit_per_hour" min="0" step="1"
                    value=(settings.translation_user_rate_limit_per_hour);
                span.settings-field__hint {
                    (locale.text("staff-only-translations-that-reach-the-backend-count-cache-hits-are"))
                }
            }
        }
        label id="setting-translation-refresh-on-provider-change" {
            span.admin-check {
                input type="checkbox" name="translation_refresh_on_provider_change" value="1"
                    checked[settings.translation_refresh_on_provider_change];
                " " (locale.text("staff-re-translate-cached-posts-when-the-backend-changes"))
            }
            span.settings-field__hint {
                (locale.text("staff-off-translations-cached-under-a-previous-backend-are-served-with"))
            }
        }
    }
}

fn rate_limit_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    html! {
        label id="setting-rate-limiting-enabled" {
            span.admin-check {
                input type="checkbox" name="rate_limiting_enabled" value="1"
                    checked[settings.rate_limiting_enabled];
                " " (locale.text("staff-enable-rate-limiting"))
            }
            span.settings-field__hint {
                (locale.text("staff-the-counts-are-editable-the-windows-are-fixed-matching-mastodon"))
            }
        }
        div.admin-form__grid data-show-when="rate_limiting_enabled" {
            (limit_field("rate_limit_authenticated_api", &locale.text("staff-rate-api-requests-per-user"),
                settings.rate_limit_authenticated_api, &locale.text("staff-across-api-per-5-min")))
            (limit_field("rate_limit_per_token_api", &locale.text("staff-rate-api-requests-per-token"),
                settings.rate_limit_per_token_api, &locale.text("staff-across-api-per-5-min")))
            (limit_field("rate_limit_unauthenticated_api", &locale.text("staff-rate-api-requests-per-ip-signed-out"),
                settings.rate_limit_unauthenticated_api, &locale.text("staff-across-api-per-5-min")))
            (limit_field("rate_limit_paging", &locale.text("staff-paged-requests"),
                settings.rate_limit_paging, &locale.text("staff-per-user-or-ip-per-15-min")))
            (limit_field("rate_limit_api_media", &locale.text("staff-media-uploads-per-user"),
                settings.rate_limit_api_media, &locale.text("staff-per-30-min")))
            (limit_field("rate_limit_api_delete", &locale.text("staff-post-deletions-per-user"),
                settings.rate_limit_api_delete, &locale.text("staff-deletes-and-un-boosts-per-30-min")))
            (limit_field("rate_limit_api_sign_up", &locale.text("staff-rate-api-sign-ups-per-ip"),
                settings.rate_limit_api_sign_up, &locale.text("staff-per-30-min")))
            (limit_field("rate_limit_sign_up_web", &locale.text("staff-web-sign-up-attempts-per-ip"),
                settings.rate_limit_sign_up_web, &locale.text("staff-per-5-min")))
            (limit_field("rate_limit_app_registrations", &locale.text("staff-app-registrations-per-ip"),
                settings.rate_limit_app_registrations, &locale.text("staff-per-10-min")))
            (limit_field("rate_limit_login_attempts", &locale.text("staff-login-attempts"),
                settings.rate_limit_login_attempts,
                &locale.text("staff-per-ip-per-5-min-and-per-e-mail-address")))
            (limit_field("rate_limit_password_resets", &locale.text("staff-password-resets-per-e-mail"),
                settings.rate_limit_password_resets, &locale.text("staff-per-30-min")))
        }
    }
}

fn appearance_fields(locale: crate::web::i18n::Locale, settings: &InstanceSettings) -> Html {
    html! {
        label id="setting-custom-css" {
            (locale.text("staff-custom-css"))
            textarea name="custom_css" rows="10" spellcheck="false" {
                (settings.custom_css)
            }
            span.settings-field__hint {
                (locale.text("staff-served-at-custom-css-after-the-built-in-styles-so")) " "
                "client."
            }
        }
    }
}

fn email_fields(locale: crate::web::i18n::Locale, smtp_configured: bool, csrf: &str) -> Html {
    html! {
        @if smtp_configured {
            form.admin-form method="post" action="/web/admin/settings/test-email" {
                input type="hidden" name="csrf" value=(csrf);
                p.settings-field__hint {
                    (locale.text("staff-an-smtp-relay-is-configured-smtp-in-plamenu-toml-send"))
                }
                div.admin-actions { button type="submit" { (locale.text("staff-send-a-test-e-mail")) } }
            }
        } @else {
            p.settings-field__hint {
                (locale.text("staff-no-smtp-section-in-plamenu-toml-confirmation-and-password-reset"))
            }
        }
    }
}

fn maintenance_fields(locale: crate::web::i18n::Locale, csrf: &str) -> Html {
    html! {
        form.admin-form method="post" action="/web/admin/settings/backfill-sizes" {
            input type="hidden" name="csrf" value=(csrf);
            p.settings-field__hint {
                (locale.text("staff-one-shot-migration-aid-stat-every-stored-file-whose-byte"))
            }
            div.admin-actions { button type="submit" { (locale.text("staff-backfill-stored-file-sizes")) } }
        }
    }
}

fn site_images_fields(
    locale: crate::web::i18n::Locale,
    domain: &str,
    uploads: &[SiteUpload],
    csrf: &str,
) -> Html {
    html! {
        div.admin-list {
            @for (var, label, hint) in UPLOAD_SLOTS {
                (upload_slot(locale, domain, var, label, hint,
                    uploads.iter().find(|u| u.var == *var), csrf))
            }
        }
    }
}

// ---- Shared field renderers ---------------------------------------------

/// A three-way override select for a config-bridged boolean (O4): keep the
/// plamenu.toml bootstrap default (stored as NULL) or force the flag on/off,
/// applying live without a restart.
fn override_toggle(
    locale: crate::web::i18n::Locale,
    name: &str,
    label: &str,
    value: Option<bool>,
    config_default: bool,
    hint: &str,
    when: &str,
) -> Html {
    let default_word = locale.text(if config_default {
        "staff-enabled"
    } else {
        "staff-disabled"
    });
    // A toggle that only bites under another one is also indented under it.
    let nested = !when.is_empty();
    html! {
        label.admin-form__nested[nested] id=(crate::web::search::anchor(name)) data-show-when=[nested.then_some(when)] {
            (label)
            select name=(name) {
                option value="" selected[value.is_none()] {
                    (locale.text("staff-server-default-currently")) " " (default_word) ")"
                }
                option value="on" selected[value == Some(true)] { (locale.text("staff-enabled")) }
                option value="off" selected[value == Some(false)] { (locale.text("staff-disabled")) }
            }
            span.settings-field__hint { (hint) }
        }
    }
}

fn disclosure_field(
    locale: crate::web::i18n::Locale,
    name: &str,
    label: &str,
    value: DomainBlocksDisclosure,
    hint: &str,
    when: &str,
) -> Html {
    html! {
        label id=(crate::web::search::anchor(name)) data-show-when=[(!when.is_empty()).then_some(when)] {
            (label)
            select name=(name) {
                option value="disabled" selected[value == DomainBlocksDisclosure::Disabled] {
                    (locale.text("staff-nobody"))
                }
                option value="users" selected[value == DomainBlocksDisclosure::Users] {
                    (locale.text("staff-signed-in-users"))
                }
                option value="all" selected[value == DomainBlocksDisclosure::All] { (locale.text("staff-everyone")) }
            }
            span.settings-field__hint { (hint) }
        }
    }
}

fn limit_field(name: &str, label: &str, value: i32, hint: &str) -> Html {
    html! {
        label id=(crate::web::search::anchor(name)) {
            (label)
            input type="number" name=(name) value=(value) min="1" step="1" required;
            @if !hint.is_empty() { span.settings-field__hint { (hint) } }
        }
    }
}

/// The four Mastodon `SiteUpload` slots, with the admin-facing wording.
const UPLOAD_SLOTS: &[(&str, &str, &str)] = &[
    (
        "thumbnail",
        "staff-image-server-thumbnail",
        "staff-image-shown-in-link-previews-and-the",
    ),
    (
        "mascot",
        "staff-image-mascot",
        "staff-image-shown-on-the-sign-in-page",
    ),
    (
        "favicon",
        "staff-image-favicon",
        "staff-image-served-at-favicon-ico-resized-to",
    ),
    (
        "app_icon",
        "staff-image-app-icon",
        "staff-image-served-through-the-instance-api-for",
    ),
];

fn upload_slot(
    locale: crate::web::i18n::Locale,
    domain: &str,
    var: &str,
    label: &str,
    hint: &str,
    upload: Option<&SiteUpload>,
    csrf: &str,
) -> Html {
    html! {
        article.admin-record id=(crate::web::search::anchor(var)) {
            div.admin-record__head {
                strong { (locale.text(label)) }
                span.admin-table__sub { (locale.text(hint)) }
            }
            @if let Some(upload) = upload {
                div.admin-upload__current {
                    img.admin-upload__preview
                        src=(format!("https://{domain}/media/{}", upload.file_name))
                        alt=(upload.description);
                    span.admin-table__sub {
                        (upload.width) "×" (upload.height) ", " (upload.content_type)
                    }
                }
                @if var == "thumbnail" {
                    form.admin-form method="post"
                        action="/web/admin/site-uploads/thumbnail/description" {
                        input type="hidden" name="csrf" value=(csrf);
                        label {
                            (locale.text("staff-description"))
                            input type="text" name="description" value=(upload.description)
                                maxlength=(DESCRIPTION_LIMIT);
                        }
                        button type="submit" { (locale.text("staff-save-description")) }
                    }
                }
                form method="post" action=(format!("/web/admin/site-uploads/{var}/delete")) {
                    input type="hidden" name="csrf" value=(csrf);
                    button.admin-danger type="submit" { (locale.text("staff-remove")) }
                }
            }
            form.admin-form method="post" enctype="multipart/form-data"
                action=(format!("/web/admin/site-uploads/{var}")) {
                input type="hidden" name="csrf" value=(csrf);
                label {
                    @if upload.is_some() { (locale.text("staff-replace-image")) } @else { (locale.text("staff-upload-image")) }
                    input type="file" name="image"
                        accept="image/png,image/jpeg,image/gif,image/webp" required;
                }
                button type="submit" { (locale.text("staff-upload")) }
            }
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SettingsForm {
    csrf: String,
    /// Which group this submit carries; absent = the whole set.
    #[serde(default)]
    section: Option<String>,
    #[serde(default)]
    site_title: String,
    #[serde(default)]
    site_short_description: String,
    #[serde(default)]
    site_extended_description: String,
    #[serde(default)]
    site_contact_username: String,
    #[serde(default)]
    site_contact_email: String,
    #[serde(default)]
    custom_css: String,
    #[serde(default)]
    registrations_mode: String,
    #[serde(default)]
    group_creation_policy: String,
    #[serde(default)]
    min_age: String,
    /// Checkbox: present when checked, absent when not.
    #[serde(default)]
    rate_limiting_enabled: Option<String>,
    #[serde(default)]
    rate_limit_authenticated_api: String,
    #[serde(default)]
    rate_limit_per_token_api: String,
    #[serde(default)]
    rate_limit_unauthenticated_api: String,
    #[serde(default)]
    rate_limit_api_media: String,
    #[serde(default)]
    rate_limit_api_delete: String,
    #[serde(default)]
    rate_limit_api_sign_up: String,
    #[serde(default)]
    rate_limit_app_registrations: String,
    #[serde(default)]
    rate_limit_paging: String,
    #[serde(default)]
    rate_limit_login_attempts: String,
    #[serde(default)]
    rate_limit_password_resets: String,
    #[serde(default)]
    rate_limit_sign_up_web: String,
    #[serde(default)]
    max_characters: String,
    #[serde(default)]
    max_characters_long_form: String,
    #[serde(default)]
    max_media_attachments: String,
    #[serde(default)]
    poll_max_options: String,
    #[serde(default)]
    personal_emoji_limit: String,
    #[serde(default)]
    webxdc_bundle_mb: String,
    #[serde(default)]
    webxdc_expanded_mb: String,
    #[serde(default)]
    webxdc_file_mb: String,
    #[serde(default)]
    webxdc_session_mb: String,
    #[serde(default)]
    webxdc_account_mb: String,
    #[serde(default)]
    webxdc_total_mb: String,
    #[serde(default)]
    webxdc_personal_apps: String,

    #[serde(default)]
    custom_emoji_max_file_size_kb: String,
    /// Checkboxes: present when checked, absent when not.
    #[serde(default)]
    activity_api_enabled: Option<String>,
    #[serde(default)]
    trends_enabled: Option<String>,
    #[serde(default)]
    trendable_by_default: Option<String>,
    #[serde(default)]
    peers_api_enabled: Option<String>,
    #[serde(default)]
    profile_directory: Option<String>,
    #[serde(default)]
    landing_page: Option<String>,
    #[serde(default)]
    landing_show_stats: Option<String>,
    #[serde(default)]
    show_domain_blocks: String,
    #[serde(default)]
    show_domain_blocks_rationale: String,
    #[serde(default)]
    media_cache_retention_days: String,
    #[serde(default)]
    media_full_processing: String,
    #[serde(default)]
    media_preview_processing: String,
    #[serde(default)]
    media_remote_full_processing: String,
    #[serde(default)]
    media_cached_image_processing: String,
    #[serde(default)]
    remote_video_max_mb: String,
    #[serde(default)]
    remote_video_max_height: String,
    #[serde(default)]
    media_local_gif_handling: String,
    #[serde(default)]
    media_remote_gif_handling: String,
    #[serde(default)]
    media_gifv_max_seconds: String,
    #[serde(default)]
    media_avif_quality: String,
    #[serde(default)]
    media_avif_speed_full: String,
    #[serde(default)]
    media_avif_speed_preview: String,
    #[serde(default)]
    media_jpeg_quality: String,
    #[serde(default)]
    media_max_edge: String,
    #[serde(default)]
    media_jxl_distance: String,
    #[serde(default)]
    media_jxl_effort: String,
    #[serde(default)]
    media_video_preset: String,
    #[serde(default)]
    media_video_rate_mode: String,
    #[serde(default)]
    media_video_crf: String,
    #[serde(default)]
    media_audio_bitrate_kbps: String,
    #[serde(default)]
    media_max_image_mb: String,
    #[serde(default)]
    media_max_av_mb: String,
    #[serde(default)]
    media_processing_concurrency: String,
    /// Empty = follow `media_cache_retention_days` (stored as NULL).
    #[serde(default)]
    media_video_retention_days: String,
    #[serde(default)]
    media_profile_retention_days: String,
    #[serde(default)]
    media_card_retention_days: String,
    #[serde(default)]
    media_emoji_retention_days: String,
    #[serde(default)]
    media_cache_max_gb: String,
    #[serde(default)]
    media_video_cache_max_gb: String,
    /// O4 overrides: empty = follow the config file (stored as NULL).
    #[serde(default)]
    authorized_fetch: String,
    #[serde(default)]
    authorized_fetch_unsigned_profile: String,
    /// Checkboxes: present when checked, absent when not.
    #[serde(default)]
    emit_integrity_proofs: Option<String>,
    #[serde(default)]
    emit_rfc9421: Option<String>,
    #[serde(default)]
    conversation_containers: String,
    #[serde(default)]
    ip_retention_days: String,
    #[serde(default)]
    timeline_preview_federated: Option<String>,
    #[serde(default)]
    timeline_preview_local: Option<String>,
    #[serde(default)]
    timeline_preview_tag: Option<String>,
    #[serde(default)]
    public_search: Option<String>,
    #[serde(default)]
    anon_trends: Option<String>,
    #[serde(default)]
    anon_directory: Option<String>,
    #[serde(default)]
    anon_directory_federated: Option<String>,
    #[serde(default)]
    anon_groups: Option<String>,
    #[serde(default)]
    public_timeline_replies: Option<String>,
    #[serde(default)]
    boost_collapse: Option<String>,
    #[serde(default)]
    boost_collapse_lookback: String,
    #[serde(default)]
    translation_cache_retention_days: String,
    #[serde(default)]
    translation_cache_max_rows: String,
    #[serde(default)]
    translation_backend_concurrency: String,
    #[serde(default)]
    translation_user_rate_limit_per_hour: String,
    #[serde(default)]
    translation_refresh_on_provider_change: Option<String>,
}

/// Canonicalises a full-rendition processing value (`media_full_processing` /
/// `media_remote_full_processing`), ignoring anything not in the allowed set
/// (defaults to `passthrough`).
fn canonical_full_processing(value: &str) -> &'static str {
    match value.trim() {
        "avif" => "avif",
        "jpeg" => "jpeg",
        "jxl" => "jxl",
        _ => "passthrough",
    }
}

/// Canonicalises the `media_cached_image_processing` value (defaults to
/// `avif`).
fn canonical_cached_image_processing(value: &str) -> &'static str {
    match value.trim() {
        "passthrough" => "passthrough",
        _ => "avif",
    }
}

/// Canonicalises the `media_preview_processing` value (defaults to `avif`).
fn canonical_preview_processing(value: &str) -> &'static str {
    match value.trim() {
        "jpeg" => "jpeg",
        _ => "avif",
    }
}

/// Age gate: a non-negative integer; 0 (or blank) leaves it off.
fn parse_min_age(value: &str) -> i32 {
    value.trim().parse::<i32>().unwrap_or(0).clamp(0, 120)
}

/// A bounded numeric knob: unparseable input falls back to `default` (the
/// stored value, so a field a submit did not carry keeps what it had),
/// out-of-range input is clamped.
fn parse_clamped(value: &str, min: i32, max: i32, default: i32) -> i32 {
    value
        .trim()
        .parse::<i32>()
        .unwrap_or(default)
        .clamp(min, max)
}

/// [`parse_clamped`] for the one fractional knob (JPEG XL distance).
fn parse_clamped_f32(value: &str, min: f32, max: f32, default: f32) -> f32 {
    value
        .trim()
        .parse::<f32>()
        .unwrap_or(default)
        .clamp(min, max)
}

/// A blank-able day count: blank → `None` (inherit), otherwise a
/// non-negative day count (invalid input also inherits).
fn parse_optional_days(value: &str) -> Option<i32> {
    value.trim().parse::<i32>().ok().filter(|days| *days >= 0)
}

fn canonical_local_gif(value: &str) -> &'static str {
    match value.trim() {
        "keep" => "keep",
        _ => "gifv",
    }
}

fn canonical_remote_gif(value: &str) -> &'static str {
    match value.trim() {
        "gifv" => "gifv",
        "webp" => "webp",
        _ => "keep",
    }
}

fn canonical_rate_mode(value: &str) -> &'static str {
    match value.trim() {
        "crf" => "crf",
        _ => "abr",
    }
}

fn canonical_video_preset(value: &str) -> &'static str {
    match value.trim() {
        "ultrafast" => "ultrafast",
        "superfast" => "superfast",
        "faster" => "faster",
        "fast" => "fast",
        "medium" => "medium",
        "slow" => "slow",
        _ => "veryfast",
    }
}

/// A throttle count from the form: a positive integer (upper-bounded only to
/// keep the value inside `i32`).
fn parse_limit(value: &str) -> Option<i32> {
    value.trim().parse().ok().filter(|count| *count >= 1)
}

/// The rate-limit counts, in form order; `None` when any fails to parse.
fn parse_rate_limits(form: &SettingsForm) -> Option<[i32; 11]> {
    parse_all(&[
        &form.rate_limit_authenticated_api,
        &form.rate_limit_per_token_api,
        &form.rate_limit_unauthenticated_api,
        &form.rate_limit_api_media,
        &form.rate_limit_api_delete,
        &form.rate_limit_api_sign_up,
        &form.rate_limit_app_registrations,
        &form.rate_limit_paging,
        &form.rate_limit_login_attempts,
        &form.rate_limit_password_resets,
        &form.rate_limit_sign_up_web,
    ])
}

/// The posting caps, in form order; `None` when any fails to parse.
fn parse_posting_limits(form: &SettingsForm) -> Option<[i32; 4]> {
    parse_all(&[
        &form.max_characters,
        &form.max_characters_long_form,
        &form.max_media_attachments,
        &form.poll_max_options,
    ])
}

/// [`parse_limit`] across a fixed-size slice of fields, all-or-nothing.
fn parse_all<const N: usize>(values: &[&String; N]) -> Option<[i32; N]> {
    let mut parsed = [0_i32; N];
    for (slot, value) in parsed.iter_mut().zip(values) {
        *slot = parse_limit(value)?;
    }
    Some(parsed)
}

/// A non-negative integer field where 0 is meaningful (the remote-video
/// budget/height knobs: 0 = off / no cap).
fn parse_non_negative(value: &str) -> Option<i32> {
    value.trim().parse::<i32>().ok().filter(|n| *n >= 0)
}

/// Parses a three-way override select (O4): empty = follow the config file
/// (stored as NULL), `on`/`off` = forced. Anything else counts as empty.
fn parse_override(value: &str) -> Option<bool> {
    match value.trim() {
        "on" => Some(true),
        "off" => Some(false),
        _ => None,
    }
}

/// A [`SettingsUpdate`] that re-saves the stored values verbatim — the base
/// every section overlay is applied to, so a section's form only has to carry
/// its own fields.
#[allow(clippy::too_many_lines, reason = "one flat field-for-field copy")]
fn base_update(s: &InstanceSettings) -> SettingsUpdate<'_> {
    SettingsUpdate {
        site_title: s.site_title.as_str(),
        site_short_description: s.site_short_description.as_str(),
        site_extended_description: s.site_extended_description.as_str(),
        site_contact_username: s.site_contact_username.as_str(),
        site_contact_email: s.site_contact_email.as_str(),
        custom_css: s.custom_css.as_str(),
        registrations_mode: s.registrations_mode(),
        rate_limiting_enabled: s.rate_limiting_enabled,
        rate_limit_authenticated_api: s.rate_limit_authenticated_api,
        rate_limit_per_token_api: s.rate_limit_per_token_api,
        rate_limit_unauthenticated_api: s.rate_limit_unauthenticated_api,
        rate_limit_api_media: s.rate_limit_api_media,
        rate_limit_api_delete: s.rate_limit_api_delete,
        rate_limit_api_sign_up: s.rate_limit_api_sign_up,
        rate_limit_app_registrations: s.rate_limit_app_registrations,
        rate_limit_paging: s.rate_limit_paging,
        rate_limit_login_attempts: s.rate_limit_login_attempts,
        rate_limit_password_resets: s.rate_limit_password_resets,
        rate_limit_sign_up_web: s.rate_limit_sign_up_web,
        max_characters: s.max_characters,
        max_characters_long_form: s.max_characters_long_form,
        max_media_attachments: s.max_media_attachments,
        poll_max_options: s.poll_max_options,
        activity_api_enabled: s.activity_api_enabled,
        peers_api_enabled: s.peers_api_enabled,
        profile_directory: s.profile_directory,
        trends_enabled: s.trends_enabled,
        trendable_by_default: s.trendable_by_default,
        landing_page: s.landing_page,
        landing_show_stats: s.landing_show_stats,
        show_domain_blocks: s.show_domain_blocks(),
        show_domain_blocks_rationale: s.show_domain_blocks_rationale(),
        min_age: s.min_age,
        media_cache_retention_days: s.media_cache_retention_days,
        media_full_processing: s.media_full_processing.as_str(),
        media_preview_processing: s.media_preview_processing.as_str(),
        media_remote_full_processing: s.media_remote_full_processing.as_str(),
        media_cached_image_processing: s.media_cached_image_processing.as_str(),
        remote_video_max_mb: s.remote_video_max_mb,
        remote_video_max_height: s.remote_video_max_height,
        media_local_gif_handling: s.media_local_gif_handling.as_str(),
        media_remote_gif_handling: s.media_remote_gif_handling.as_str(),
        media_gifv_max_seconds: s.media_gifv_max_seconds,
        media_avif_quality: s.media_avif_quality,
        media_avif_speed_full: s.media_avif_speed_full,
        media_avif_speed_preview: s.media_avif_speed_preview,
        media_jpeg_quality: s.media_jpeg_quality,
        media_max_edge: s.media_max_edge,
        media_jxl_distance: s.media_jxl_distance,
        media_jxl_effort: s.media_jxl_effort,
        media_video_preset: s.media_video_preset.as_str(),
        media_video_rate_mode: s.media_video_rate_mode.as_str(),
        media_video_crf: s.media_video_crf,
        media_audio_bitrate_kbps: s.media_audio_bitrate_kbps,
        media_max_image_mb: s.media_max_image_mb,
        media_max_av_mb: s.media_max_av_mb,
        media_processing_concurrency: s.media_processing_concurrency,
        media_video_retention_days: s.media_video_retention_days,
        media_profile_retention_days: s.media_profile_retention_days,
        media_card_retention_days: s.media_card_retention_days,
        media_emoji_retention_days: s.media_emoji_retention_days,
        media_cache_max_gb: s.media_cache_max_gb,
        media_video_cache_max_gb: s.media_video_cache_max_gb,
        group_creation_policy: s.group_creation_policy(),
        authorized_fetch: s.authorized_fetch,
        authorized_fetch_unsigned_profile: s.authorized_fetch_unsigned_profile,
        emit_integrity_proofs: s.emit_integrity_proofs,
        emit_rfc9421: s.emit_rfc9421,
        conversation_containers: s.conversation_containers,
        ip_retention_days: s.ip_retention_days,
        timeline_preview_federated: s.timeline_preview_federated,
        timeline_preview_local: s.timeline_preview_local,
        timeline_preview_tag: s.timeline_preview_tag,
        public_search: s.public_search,
        anon_trends: s.anon_trends,
        anon_directory: s.anon_directory,
        anon_directory_federated: s.anon_directory_federated,
        anon_groups: s.anon_groups,
        public_timeline_replies: s.public_timeline_replies,
        boost_collapse: s.boost_collapse,
        boost_collapse_lookback: s.boost_collapse_lookback,
        translation_cache_retention_days: s.translation_cache_retention_days,
        translation_cache_max_rows: s.translation_cache_max_rows,
        translation_backend_concurrency: s.translation_backend_concurrency,
        translation_user_rate_limit_per_hour: s.translation_user_rate_limit_per_hour,
        translation_refresh_on_provider_change: s.translation_refresh_on_provider_change,
    }
}

/// `POST /web/admin/settings` — save one section (or, for a submit that names
/// none, the full set as before). Fields outside the submitted section keep
/// their stored values, so a stale or partial page can never reset them.
#[allow(clippy::too_many_lines, reason = "one linear form-to-update mapping")]
pub async fn save(
    State(state): State<AppState>,
    admin: WebAdmin,
    Form(form): Form<SettingsForm>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_SETTINGS)?;
    if !admin.user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    let Some(section) = Section::parse(form.section.as_deref().unwrap_or_default()) else {
        return Ok(redirect_settings("error"));
    };

    if section == Section::Webxdc {
        let limits = plamenu_db::webxdc::Limits {
            bundle_mb: form.webxdc_bundle_mb.parse().unwrap_or(0),
            expanded_mb: form.webxdc_expanded_mb.parse().unwrap_or(0),
            file_mb: form.webxdc_file_mb.parse().unwrap_or(0),
            session_mb: form.webxdc_session_mb.parse().unwrap_or(0),
            account_mb: form.webxdc_account_mb.parse().unwrap_or(0),
            total_mb: form.webxdc_total_mb.parse().unwrap_or(0),
            personal_apps: form.webxdc_personal_apps.parse().unwrap_or(0),
        };
        if !limits.valid() {
            return Ok(redirect_section("error", section));
        }
        plamenu_db::webxdc::set_limits(&state.pool, limits)
            .await
            .map_err(api_err)?;
        return Ok(redirect_section("applied", section));
    }

    if section == Section::CustomEmoji {
        let (Some(personal_limit), Some(max_file_size_kb)) = (
            parse_non_negative(&form.personal_emoji_limit),
            parse_non_negative(&form.custom_emoji_max_file_size_kb)
                .filter(|size| (1..=16_384).contains(size)),
        ) else {
            return Ok(redirect_section("error", section));
        };
        custom_emoji::set_settings(&state.pool, personal_limit, max_file_size_kb)
            .await
            .map_err(api_err)?;
        return Ok(redirect_section("applied", section));
    }

    let current = instance_settings::get(&state.pool).await.map_err(api_err)?;
    let mut update = base_update(&current);
    // Owned values the update borrows; declared here so they outlive it.
    let contact_username;

    if section.covers(Section::Branding) {
        let site_title = form.site_title.trim();
        let short_description = form.site_short_description.trim();
        contact_username = form
            .site_contact_username
            .trim()
            .trim_start_matches('@')
            .to_owned();
        if site_title.is_empty() || short_description.chars().count() > DESCRIPTION_LIMIT {
            return Ok(redirect_section("error", section));
        }
        // Mirror Mastodon's `existing_username` validation: a non-empty
        // contact must name a real local account.
        if !contact_username.is_empty()
            && account::find_local_by_username(&state.pool, &contact_username)
                .await
                .map_err(api_err)?
                .is_none()
        {
            return Ok(redirect_section("no_such_account", section));
        }
        update.site_title = site_title;
        update.site_short_description = short_description;
        update.site_extended_description = form.site_extended_description.trim();
        update.site_contact_username = &contact_username;
        update.site_contact_email = form.site_contact_email.trim();
    }

    if section.covers(Section::Landing) {
        update.landing_page = form.landing_page.is_some();
        update.landing_show_stats = form.landing_show_stats.is_some();
    }

    if section.covers(Section::Registrations) {
        update.registrations_mode = RegistrationsMode::parse(&form.registrations_mode);
        update.min_age = parse_min_age(&form.min_age);
    }

    if section.covers(Section::Groups) {
        update.group_creation_policy = GroupCreationPolicy::parse(&form.group_creation_policy);
    }

    if section.covers(Section::Posting) {
        let Some(
            [
                max_characters,
                max_characters_long_form,
                max_media_attachments,
                poll_max_options,
            ],
        ) = parse_posting_limits(&form)
        else {
            return Ok(redirect_section("error", section));
        };
        update.max_characters = max_characters;
        update.max_characters_long_form = max_characters_long_form;
        update.max_media_attachments = max_media_attachments;
        update.poll_max_options = poll_max_options;
    }

    if section.covers(Section::Timelines) {
        update.boost_collapse = form.boost_collapse.is_some();
        update.boost_collapse_lookback = parse_clamped(
            &form.boost_collapse_lookback,
            0,
            500,
            current.boost_collapse_lookback,
        );
    }

    if section.covers(Section::Discovery) {
        update.peers_api_enabled = form.peers_api_enabled.is_some();
        update.activity_api_enabled = form.activity_api_enabled.is_some();
        update.profile_directory = form.profile_directory.is_some();
        update.trends_enabled = form.trends_enabled.is_some();
        update.trendable_by_default = form.trendable_by_default.is_some();
        update.public_timeline_replies = form.public_timeline_replies.is_some();
        update.show_domain_blocks = DomainBlocksDisclosure::parse(&form.show_domain_blocks);
        update.show_domain_blocks_rationale =
            DomainBlocksDisclosure::parse(&form.show_domain_blocks_rationale);
    }

    if section.covers(Section::Anonymous) {
        update.timeline_preview_federated = form.timeline_preview_federated.is_some();
        update.timeline_preview_local = form.timeline_preview_local.is_some();
        update.timeline_preview_tag = form.timeline_preview_tag.is_some();
        update.public_search = form.public_search.is_some();
        update.anon_trends = form.anon_trends.is_some();
        update.anon_directory = form.anon_directory.is_some();
        update.anon_directory_federated = form.anon_directory_federated.is_some();
        update.anon_groups = form.anon_groups.is_some();
    }

    if section.covers(Section::Federation) {
        update.authorized_fetch = parse_override(&form.authorized_fetch);
        update.authorized_fetch_unsigned_profile =
            parse_override(&form.authorized_fetch_unsigned_profile);
        update.emit_integrity_proofs = form.emit_integrity_proofs.is_some();
        update.emit_rfc9421 = form.emit_rfc9421.is_some();
        update.conversation_containers = parse_override(&form.conversation_containers);
    }

    if section.covers(Section::Images) {
        update.media_full_processing = canonical_full_processing(&form.media_full_processing);
        update.media_remote_full_processing =
            canonical_full_processing(&form.media_remote_full_processing);
        update.media_preview_processing =
            canonical_preview_processing(&form.media_preview_processing);
        update.media_cached_image_processing =
            canonical_cached_image_processing(&form.media_cached_image_processing);
        update.media_local_gif_handling = canonical_local_gif(&form.media_local_gif_handling);
        update.media_remote_gif_handling = canonical_remote_gif(&form.media_remote_gif_handling);
        update.media_avif_quality =
            parse_clamped(&form.media_avif_quality, 1, 100, current.media_avif_quality);
        update.media_avif_speed_full = parse_clamped(
            &form.media_avif_speed_full,
            1,
            10,
            current.media_avif_speed_full,
        );
        update.media_avif_speed_preview = parse_clamped(
            &form.media_avif_speed_preview,
            1,
            10,
            current.media_avif_speed_preview,
        );
        update.media_jpeg_quality =
            parse_clamped(&form.media_jpeg_quality, 1, 100, current.media_jpeg_quality);
        update.media_max_edge =
            parse_clamped(&form.media_max_edge, 320, 8192, current.media_max_edge);
        update.media_jxl_distance = parse_clamped_f32(
            &form.media_jxl_distance,
            0.0,
            15.0,
            current.media_jxl_distance,
        );
        update.media_jxl_effort =
            parse_clamped(&form.media_jxl_effort, 1, 9, current.media_jxl_effort);
        update.media_max_image_mb =
            parse_clamped(&form.media_max_image_mb, 1, 16, current.media_max_image_mb);
    }

    if section.covers(Section::Video) {
        update.media_video_preset = canonical_video_preset(&form.media_video_preset);
        update.media_video_rate_mode = canonical_rate_mode(&form.media_video_rate_mode);
        update.media_video_crf =
            parse_clamped(&form.media_video_crf, 0, 51, current.media_video_crf);
        update.media_audio_bitrate_kbps = parse_clamped(
            &form.media_audio_bitrate_kbps,
            32,
            320,
            current.media_audio_bitrate_kbps,
        );
        update.media_gifv_max_seconds = parse_clamped(
            &form.media_gifv_max_seconds,
            1,
            3600,
            current.media_gifv_max_seconds,
        );
        update.media_max_av_mb =
            parse_clamped(&form.media_max_av_mb, 1, 99, current.media_max_av_mb);
        update.media_processing_concurrency = parse_clamped(
            &form.media_processing_concurrency,
            0,
            64,
            current.media_processing_concurrency,
        );
    }

    if section.covers(Section::Retention) {
        let (
            Some(media_cache_retention_days),
            Some(remote_video_max_mb),
            Some(remote_video_max_height),
        ) = (
            parse_non_negative(&form.media_cache_retention_days),
            parse_non_negative(&form.remote_video_max_mb),
            parse_non_negative(&form.remote_video_max_height),
        )
        else {
            return Ok(redirect_section("error", section));
        };
        // IP/sign-in-log retention must stay bounded: 0 would mean scrubbing
        // everything (not keeping forever), so a positive day count is
        // required.
        let Some(ip_retention_days) =
            parse_non_negative(&form.ip_retention_days).filter(|d| *d > 0)
        else {
            return Ok(redirect_section("error", section));
        };
        update.media_cache_retention_days = media_cache_retention_days;
        update.remote_video_max_mb = remote_video_max_mb;
        update.remote_video_max_height = remote_video_max_height;
        update.ip_retention_days = ip_retention_days;
        update.media_video_retention_days = parse_optional_days(&form.media_video_retention_days);
        update.media_profile_retention_days = parse_clamped(
            &form.media_profile_retention_days,
            0,
            i32::MAX,
            current.media_profile_retention_days,
        );
        update.media_card_retention_days = parse_clamped(
            &form.media_card_retention_days,
            0,
            i32::MAX,
            current.media_card_retention_days,
        );
        update.media_emoji_retention_days = parse_clamped(
            &form.media_emoji_retention_days,
            0,
            i32::MAX,
            current.media_emoji_retention_days,
        );
        update.media_cache_max_gb = parse_clamped(
            &form.media_cache_max_gb,
            0,
            i32::MAX,
            current.media_cache_max_gb,
        );
        update.media_video_cache_max_gb = parse_clamped(
            &form.media_video_cache_max_gb,
            0,
            i32::MAX,
            current.media_video_cache_max_gb,
        );
    }

    if section.covers(Section::Translation) {
        let (
            Some(translation_cache_retention_days),
            Some(translation_cache_max_rows),
            Some(translation_user_rate_limit_per_hour),
        ) = (
            parse_non_negative(&form.translation_cache_retention_days),
            parse_non_negative(&form.translation_cache_max_rows),
            parse_non_negative(&form.translation_user_rate_limit_per_hour),
        )
        else {
            return Ok(redirect_section("error", section));
        };
        // Zero concurrency would deadlock every translate request; require ≥ 1.
        let Some(translation_backend_concurrency) =
            parse_non_negative(&form.translation_backend_concurrency).filter(|c| *c > 0)
        else {
            return Ok(redirect_section("error", section));
        };
        update.translation_cache_retention_days = translation_cache_retention_days;
        update.translation_cache_max_rows = translation_cache_max_rows;
        update.translation_backend_concurrency = translation_backend_concurrency;
        update.translation_user_rate_limit_per_hour = translation_user_rate_limit_per_hour;
        update.translation_refresh_on_provider_change =
            form.translation_refresh_on_provider_change.is_some();
    }

    if section.covers(Section::Limits) {
        let Some(counts) = parse_rate_limits(&form) else {
            return Ok(redirect_section("error", section));
        };
        let [
            rate_limit_authenticated_api,
            rate_limit_per_token_api,
            rate_limit_unauthenticated_api,
            rate_limit_api_media,
            rate_limit_api_delete,
            rate_limit_api_sign_up,
            rate_limit_app_registrations,
            rate_limit_paging,
            rate_limit_login_attempts,
            rate_limit_password_resets,
            rate_limit_sign_up_web,
        ] = counts;
        update.rate_limiting_enabled = form.rate_limiting_enabled.is_some();
        update.rate_limit_authenticated_api = rate_limit_authenticated_api;
        update.rate_limit_per_token_api = rate_limit_per_token_api;
        update.rate_limit_unauthenticated_api = rate_limit_unauthenticated_api;
        update.rate_limit_api_media = rate_limit_api_media;
        update.rate_limit_api_delete = rate_limit_api_delete;
        update.rate_limit_api_sign_up = rate_limit_api_sign_up;
        update.rate_limit_app_registrations = rate_limit_app_registrations;
        update.rate_limit_paging = rate_limit_paging;
        update.rate_limit_login_attempts = rate_limit_login_attempts;
        update.rate_limit_password_resets = rate_limit_password_resets;
        update.rate_limit_sign_up_web = rate_limit_sign_up_web;
    }

    if section.covers(Section::Appearance) {
        update.custom_css = &form.custom_css;
    }

    instance_settings::save(&state.pool, update)
        .await
        .map_err(api_err)?;
    // The rate limiter reads settings through this cache; apply immediately.
    state.settings_cache.invalidate();
    Ok(redirect_section("applied", section))
}

/// `POST /web/admin/site-uploads/{var}` — upload/replace a site image slot.
/// Processing mirrors Mastodon's `SiteUpload` styles: the original is stored
/// metadata-stripped alongside the slot's fill-cropped PNG renditions.
pub async fn upload_site_image(
    State(state): State<AppState>,
    admin: WebAdmin,
    Path(var): Path<String>,
    mut multipart: Multipart,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_SETTINGS)?;
    if !site_upload::VARS.contains(&var.as_str()) {
        return Err(crate::error::ApiError::NotFound.into_response());
    }

    let mut csrf = String::new();
    let mut image = Vec::new();
    while let Some(field) = multipart.next_field().await.map_err(|e| {
        bad_request(crate::web::i18n::Locale::current().plain_with(
            "web-error-invalid-multipart-body-e",
            &[("e", (e).to_string())].into_iter().collect(),
        ))
    })? {
        match field.name().unwrap_or_default() {
            "csrf" => csrf = field.text().await.unwrap_or_default(),
            "image" => {
                image = field
                    .bytes()
                    .await
                    .map_err(|e| {
                        bad_request(crate::web::i18n::Locale::current().plain_with(
                            "web-error-upload-failed-e",
                            &[("e", (e).to_string())].into_iter().collect(),
                        ))
                    })?
                    .to_vec();
            }
            _ => {}
        }
    }
    if !admin.user.csrf_ok(&csrf) {
        return Err(csrf_rejection());
    }
    let Ok(processed) = process_site_upload_blocking(var.clone(), image).await else {
        return Ok(redirect_uploads("upload_error"));
    };

    let file_name = format!(
        "{}.{}",
        plamenu_db::id::next(),
        processed.original.extension
    );
    state
        .media
        .put(&file_name, processed.original.bytes.clone())
        .await
        .map_err(|e| {
            bad_request(crate::web::i18n::Locale::current().plain_with(
                "web-error-upload-failed-e",
                &[("e", (e).to_string())].into_iter().collect(),
            ))
        })?;
    let mut variants = Vec::with_capacity(processed.styles.len());
    for style in &processed.styles {
        let variant_name = format!("{}.png", plamenu_db::id::next());
        state
            .media
            .put(&variant_name, style.bytes.clone())
            .await
            .map_err(|e| {
                bad_request(crate::web::i18n::Locale::current().plain_with(
                    "web-error-upload-failed-e",
                    &[("e", (e).to_string())].into_iter().collect(),
                ))
            })?;
        variants.push(NewVariant {
            style: style.style.clone(),
            file_name: variant_name,
            width: style.width.cast_signed(),
            height: style.height.cast_signed(),
        });
    }

    let replaced = site_upload::upsert(
        &state.pool,
        &var,
        &file_name,
        processed.original.content_type,
        i64::try_from(processed.original.bytes.len()).unwrap_or(i64::MAX),
        processed.original.width.cast_signed(),
        processed.original.height.cast_signed(),
        processed.blurhash.as_deref(),
        &variants,
    )
    .await
    .map_err(api_err)?;
    for old in replaced {
        let _ = state.media.delete(&old).await;
    }
    Ok(redirect_uploads("applied"))
}

#[derive(Debug, Deserialize)]
pub struct DescriptionForm {
    csrf: String,
    #[serde(default)]
    description: String,
}

/// `POST /web/admin/site-uploads/{var}/description` — the slot's alt text
/// (Mastodon's `thumbnail_description`).
pub async fn describe_site_image(
    State(state): State<AppState>,
    admin: WebAdmin,
    Path(var): Path<String>,
    Form(form): Form<DescriptionForm>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_SETTINGS)?;
    if !admin.user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    let description = form.description.trim();
    if description.chars().count() > DESCRIPTION_LIMIT {
        return Ok(redirect_uploads("error"));
    }
    let updated = site_upload::set_description(&state.pool, &var, description)
        .await
        .map_err(api_err)?;
    Ok(redirect_uploads(if updated { "applied" } else { "error" }))
}

#[derive(Debug, Deserialize)]
pub struct CsrfForm {
    csrf: String,
}

/// `POST /web/admin/settings/test-email` — one synchronous SMTP round trip to
/// the acting admin's own address (O4): the relay's verdict lands in the
/// flash banner instead of a background retry loop, so a misconfigured
/// `[smtp]` section is caught before a user's confirmation mail silently
/// stalls.
pub async fn send_test_email(
    State(state): State<AppState>,
    admin: WebAdmin,
    Form(form): Form<CsrfForm>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_SETTINGS)?;
    if !admin.user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    let Some(smtp) = state.config.smtp.as_ref() else {
        return Ok(redirect_open("no_smtp", "email"));
    };
    let Some(recipient) = admin.user.current.user.email.clone() else {
        return Ok(redirect_open("no_email", "email"));
    };
    match crate::mailer::send_test(smtp, &recipient).await {
        Ok(()) => Ok(redirect_settings_detail("test_email_sent", &recipient)),
        Err(error) => {
            tracing::warn!(%error, "admin test e-mail failed");
            Ok(redirect_settings_detail("test_email_failed", &error))
        }
    }
}

/// `POST /web/admin/settings/backfill-sizes` — the web face of `plamenu media
/// backfill-sizes` (O5). The sweep stats every stored file, so it runs in the
/// background; re-running is harmless (already-filled rows are skipped). A
/// process single-flight guard (finding #54) means repeated clicks can't launch
/// concurrent full-store scans — the second submit reports "already running".
pub async fn backfill_sizes(
    State(state): State<AppState>,
    admin: WebAdmin,
    Form(form): Form<CsrfForm>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_SETTINGS)?;
    if !admin.user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    let Some(guard) = crate::maintenance::try_begin_backfill() else {
        return Ok(redirect_open("backfill_running", "maintenance"));
    };
    tokio::spawn(async move {
        // The guard frees the single-flight slot when this task ends (finish,
        // error, or panic).
        let _guard = guard;
        match crate::maintenance::backfill_stored_sizes(&state).await {
            Ok((filled, skipped)) => {
                tracing::info!(filled, skipped, "stored-size backfill finished");
            }
            Err(error) => tracing::warn!(%error, "stored-size backfill failed"),
        }
    });
    Ok(redirect_open("backfill_started", "maintenance"))
}

/// `POST /web/admin/site-uploads/{var}/delete` — empty the slot and remove
/// the stored files.
pub async fn delete_site_image(
    State(state): State<AppState>,
    admin: WebAdmin,
    Path(var): Path<String>,
    Form(form): Form<CsrfForm>,
) -> Result<Response, Response> {
    admin.require(permission::MANAGE_SETTINGS)?;
    if !admin.user.csrf_ok(&form.csrf) {
        return Err(csrf_rejection());
    }
    let replaced = site_upload::delete(&state.pool, &var)
        .await
        .map_err(api_err)?;
    let removed = !replaced.is_empty();
    for old in replaced {
        let _ = state.media.delete(&old).await;
    }
    Ok(redirect_uploads(if removed { "applied" } else { "error" }))
}

fn bad_request(message: String) -> Response {
    (StatusCode::BAD_REQUEST, message).into_response()
}

/// Settings-specific flash codes, falling through to the shared banner.
/// `detail` carries the test-e-mail recipient or relay error.
fn flash_banner(
    locale: crate::web::i18n::Locale,
    flash: Option<&str>,
    detail: Option<&str>,
) -> Html {
    let detail = detail.unwrap_or_default();
    match flash {
        Some("applied") => {
            html! { p.admin-flash role="status" { (locale.text("staff-settings-saved")) } }
        }
        Some("no_such_account") => html! {
            p.admin-flash.is-error role="alert" {
                (locale.text("staff-the-contact-username-does-not-match-any-local-account"))
            }
        },
        Some("upload_error") => html! {
            p.admin-flash.is-error role="alert" { (locale.text("staff-that-image-could-not-be-processed")) }
        },
        Some("test_email_sent") => html! {
            p.admin-flash role="status" {
                (locale.text("staff-test-e-mail-accepted-by-the-relay-check-the-inbox")) " " (detail) "."
            }
        },
        Some("test_email_failed") => html! {
            p.admin-flash.is-error role="alert" {
                (locale.text("staff-the-test-e-mail-could-not-be-sent")) " " (detail)
            }
        },
        Some("no_email") => html! {
            p.admin-flash.is-error role="alert" {
                (locale.text("staff-your-account-has-no-e-mail-address-to-send-the"))
            }
        },
        Some("no_smtp") => html! {
            p.admin-flash.is-error role="alert" { (locale.text("staff-no-smtp-relay-is-configured")) }
        },
        Some("backfill_started") => html! {
            p.admin-flash role="status" {
                (locale.text("staff-stored-size-backfill-started-the-result-lands-in-the-server"))
            }
        },
        Some("backfill_running") => html! {
            p.admin-flash role="status" {
                (locale.text("staff-a-stored-size-backfill-is-already-running-its-result-lands"))
            }
        },
        _ => super::flash_banner(
            locale,
            flash,
            &locale.text("staff-the-settings-could-not-be-saved"),
        ),
    }
}

fn redirect_settings(flash: &str) -> Response {
    (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, format!("/admin/settings?flash={flash}"))],
    )
        .into_response()
}

/// [`redirect_settings`] that also re-expands a named group, so the operator
/// lands back on the section they submitted.
fn redirect_open(flash: &str, key: &str) -> Response {
    (
        StatusCode::SEE_OTHER,
        [(
            header::LOCATION,
            format!("/admin/settings?flash={flash}&open={key}"),
        )],
    )
        .into_response()
}

/// [`redirect_open`] for a settings section; [`Section::All`] (a submit that
/// named none) has no group to re-expand.
fn redirect_section(flash: &str, section: Section) -> Response {
    if section == Section::All {
        redirect_settings(flash)
    } else {
        redirect_open(flash, section.key())
    }
}

/// The site-image slots, which live in their own group.
fn redirect_uploads(flash: &str) -> Response {
    redirect_open(flash, "site-images")
}

/// Like [`redirect_settings`] with a free-text `detail` query value (the
/// test-e-mail recipient or relay error), URL-encoded and length-capped.
fn redirect_settings_detail(flash: &str, detail: &str) -> Response {
    let capped: String = detail.chars().take(300).collect();
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("flash", flash)
        .append_pair("detail", &capped)
        .append_pair("open", "email")
        .finish();
    (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, format!("/admin/settings?{query}"))],
    )
        .into_response()
}

fn api_err(err: plamenu_db::DbError) -> Response {
    crate::error::ApiError::from(err).into_response()
}
