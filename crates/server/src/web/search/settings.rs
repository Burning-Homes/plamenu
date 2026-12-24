//! Index only label and help message IDs. No form HTML, current values,
//! secrets or user-supplied metadata ever enter this process-wide cache.
use std::sync::OnceLock;

use super::{anchor, destinations::SECTIONS};
use crate::{
    search::{Hit, Key, Link, Point, Query, Scope},
    web::{admin, i18n::Locale, notification_delivery, session::WebUser, settings},
};

pub(super) struct Section {
    pub path: &'static str,
    pub title: &'static str,
    pub fields: &'static [(&'static str, &'static str, &'static str)],
}

// Keys remain stable across languages. Named administration sections have
// their own filter, while page-only destinations belong to their page.
fn area(path: &str) -> String {
    let id = path.strip_prefix("/settings/").unwrap_or(path);
    if id == "/?open=home-settings" {
        "home".to_owned()
    } else {
        id.trim_start_matches('/')
            .replace("?open=", "-")
            .replace('/', "-")
    }
}

struct Destination {
    area: String,
    page: &'static str,
    field: &'static str,
    href: String,
    label: String,
    hint: String,
    parent: String,
    title_index: String,
    all_index: String,
}

fn normalize(value: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    value
        .nfkc()
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn aliases(field: &str) -> &'static str {
    match field {
        "notification_volume" => "volume sound громкость звук уведомлений",
        "reading_autoplay_gifs" => "autoplay animated gifs autostart автозапуск гиф анимация",
        "reading_expand_spoilers" => "cw content warnings спойлеры",
        "indexable" => "post indexing full text search индексация поиск",
        "max_characters" => "character limit post length лимит символов длина поста",
        "time_zone" => "timezone часовой пояс",
        "two_factor" => "2fa otp totp mfa passkey security key двухфакторная аутентификация ключи",
        "reading_allow_direct_remote_media" => "external media privacy конфиденциальность медиа",
        "locale" => "interface language перевод интерфейса язык",
        "p2p_enabled" => "p2p peer to peer одноранговая сеть",
        "registrations_mode" => "registration sign up регистрация",
        "search_shortcut" => "hotkey keyboard shortcut горячая клавиша",
        "search_suggestions" => "autocomplete suggestions автодополнение подсказки",
        "search_history" => "recent searches delete clear недавние поиски очистить история поиска",
        "custom_css" => "theme styles оформление стили",
        _ => "",
    }
}

impl Destination {
    fn new(
        locale: Locale,
        section: &Section,
        field: &'static str,
        label: &str,
        hint: &str,
    ) -> Self {
        let label = locale.plain(label);
        let hint = if hint.is_empty() {
            String::new()
        } else {
            locale.plain(hint)
        };
        let parent = locale.plain(section.title);
        let path = section.path;
        let page = path.split('?').next().unwrap_or(path);
        let href = match (page, field) {
            (_, "") => path.into(),
            (_, "link_mode") => format!("{path}#content-links"),
            ("/music/history", "minimum_seconds") => format!("{path}#music-history-seconds"),
            ("/music/history", "minimum_percent") => format!("{path}#music-history-percent"),
            _ => format!("{path}#{}", anchor(field)),
        };
        let title_index = normalize(&label);
        let all_index = normalize(&format!(
            "{label} {field} {} {parent} {hint}",
            aliases(field)
        ));
        Self {
            area: area(path),
            page,
            field,
            href,
            label,
            hint,
            parent,
            title_index,
            all_index,
        }
    }

    fn score(&self, needle: &str, words: &[&str]) -> Option<i64> {
        if needle.is_empty() {
            return Some(0);
        }
        if self.title_index == needle {
            return Some(920);
        }
        if self.title_index.contains(needle) {
            return Some(800);
        }
        if words.iter().all(|word| {
            self.title_index
                .split_whitespace()
                .any(|w| w.starts_with(word))
        }) {
            return Some(740);
        }
        if words.iter().all(|word| {
            self.all_index
                .split_whitespace()
                .any(|w| w.starts_with(word))
        }) {
            let label_matches = words
                .iter()
                .filter(|word| self.title_index.contains(**word))
                .count();
            return Some(if label_matches > 0 { 650 } else { 310 });
        }
        None
    }

    fn hit(&self, score: i64, index: usize, locale: Locale, section_order: bool) -> Hit {
        let category = if self.page.starts_with("/admin") {
            "staff-administration"
        } else {
            "search-my-settings"
        };
        let order = if section_order {
            format!("{} {}", self.parent, self.title_index)
        } else {
            self.title_index.clone()
        };
        let detail = if self.parent == self.label {
            locale.plain(category)
        } else {
            format!("{} › {}", locale.plain(category), self.parent)
        };
        Hit::link(
            Scope::Settings,
            Point::new(
                if section_order { 0 } else { score },
                order,
                i64::try_from(index).unwrap_or_default(),
                "setting",
            ),
            Link {
                url: self.href.clone(),
                title: self.label.clone(),
                description: self.hint.clone(),
                detail,
                ..Link::default()
            },
        )
    }
}

fn index(locale: Locale) -> &'static [Destination] {
    static EN: OnceLock<Vec<Destination>> = OnceLock::new();
    static RU: OnceLock<Vec<Destination>> = OnceLock::new();
    let store = if locale.tag() == "ru" { &RU } else { &EN };
    store.get_or_init(|| {
        let mut entries: Vec<_> = SECTIONS
            .iter()
            .flat_map(|s| {
                s.fields.iter().map(move |&(field, label, hint)| {
                    Destination::new(locale, s, field, label, hint)
                })
            })
            .collect();
        let delivery = Section {
            path: "/settings/notification-delivery",
            title: "notification-delivery-title",
            fields: &[],
        };
        let push = Section {
            path: "/settings/push",
            title: "settings-push-title",
            fields: &[],
        };
        for &kind in plamenu_db::notification_delivery::TYPES {
            entries.push(Destination::new(
                locale,
                &delivery,
                kind,
                notification_delivery::message_key(kind),
                "search-delivery-channels",
            ));
        }
        for &(kind, label, _) in settings::PUSH_ALERTS {
            entries.push(Destination::new(
                locale,
                &push,
                kind,
                label,
                "search-push-browser",
            ));
        }
        entries
    })
}

fn staff_page(path: &str) -> bool {
    matches!(
        path,
        "/admin/settings"
            | "/admin/discovery"
            | "/admin/remote-history"
            | "/admin/instance-policy"
            | "/admin/roles"
            | "/admin/username-blocks"
            | "/admin/relays"
            | "/admin/webhooks"
            | "/admin/rules"
            | "/admin/terms-of-service"
            | "/admin/warning-presets"
            | "/admin/custom-emojis"
            | "/admin/storage"
            | "/admin/webxdc"
    )
}

pub(super) fn staff_access(user: &WebUser) -> bool {
    admin::destinations(user).any(|(path, _)| staff_page(path))
}

type PageLabel = (&'static str, &'static str);
fn visible_pages(user: &WebUser, kind: Option<&str>) -> Vec<PageLabel> {
    let mut pages = Vec::new();
    if kind != Some("admin") {
        pages.extend(settings::destinations(user));
        pages.push(("/", "nav-home"));
        pages.push(("/search", "page-search"));
        pages.push(("/music/history", "music-history-title"));
        if user.current.has_scope("read:notifications") {
            pages.push((
                "/settings/notification-delivery",
                "notification-delivery-title",
            ));
        }
    }
    if kind != Some("mine") {
        pages.extend(admin::destinations(user).filter(|(path, _)| staff_page(path)));
    }
    pages
}

fn page_only(path: &str) -> bool {
    !matches!(
        path,
        "/" | "/search" | "/music/history" | "/settings/push" | "/settings/notification-delivery"
    )
}

pub(super) fn areas(user: &WebUser, kind: Option<&str>) -> Vec<(String, String)> {
    let mut choices = Vec::new();
    for (page, title) in visible_pages(user, kind) {
        let sections = SECTIONS
            .iter()
            .filter(|s| s.path.split('?').next() == Some(page));
        let category = if page.starts_with("/admin") {
            "staff-administration"
        } else {
            "search-my-settings"
        };
        for (key, label) in sections
            .map(|s| (area(s.path), s.title))
            .chain(page_only(page).then(|| (area(page), title)))
        {
            if !choices.iter().any(|(k, _)| *k == key) {
                choices.push((
                    key,
                    format!(
                        "{} › {}",
                        user.locale.plain(category),
                        user.locale.plain(label)
                    ),
                ));
            }
        }
    }
    choices.sort_by(|a, b| a.1.cmp(&b.1));
    choices
}

/// Saved metadata and the directory use the same scope and area predicates.
pub(super) fn can_replay(user: &WebUser, q: &Query) -> bool {
    if q.scope != Scope::Settings {
        return true;
    }
    if q.kind() == Some("admin") && !staff_access(user) {
        return false;
    }
    q.value(Key::Area)
        .is_none_or(|name| areas(user, q.kind()).iter().any(|(key, _)| key == name))
}

struct Clause {
    positive: String,
    negative: Vec<String>,
    phrases: Vec<String>,
}

impl Clause {
    fn parse(terms: &[&str]) -> Self {
        let mut negative = Vec::new();
        let mut phrases = Vec::new();
        let mut words = Vec::new();
        for &token in terms {
            if let Some(exclude) = token.strip_prefix('-') {
                negative.push(normalize(exclude));
            } else {
                if token.starts_with('"') && token.ends_with('"') {
                    phrases.push(normalize(token));
                }
                words.push(token);
            }
        }
        Self {
            positive: normalize(&words.join(" ")),
            negative,
            phrases,
        }
    }
}

/// Check the same route permissions as the setting's own navigation, before
/// computing any scores. The target still performs its normal access check.
pub(super) fn lookup(user: &WebUser, q: &Query, state: &crate::AppState) -> Vec<Hit> {
    if !matches!(q.scope, Scope::All | Scope::Settings)
        || (q.scope == Scope::All
            && (!q.rules.is_empty() || q.text.starts_with(['@', '!', '#']) || q.text.contains('@')))
    {
        return Vec::new();
    }
    let start = std::time::Instant::now();
    let needle = normalize(&q.text);
    if (!q.text.is_empty() && needle.is_empty())
        || (q.scope == Scope::All && needle.chars().count() < 3)
    {
        return Vec::new();
    }
    let branches = crate::search::tokens(q.terms())
        .split(|word| word.eq_ignore_ascii_case("or"))
        .map(Clause::parse)
        .collect::<Vec<_>>();
    let tests = branches
        .iter()
        .map(|b| (b, b.positive.split_whitespace().collect::<Vec<_>>()))
        .collect::<Vec<_>>();
    let best = |entry: &Destination| {
        tests
            .iter()
            .filter_map(|(b, words)| {
                if (b.positive.is_empty() && b.negative.is_empty() && !q.text.is_empty())
                    || b.negative.iter().any(|n| entry.all_index.contains(n))
                    || b.phrases.iter().any(|p| !entry.all_index.contains(p))
                {
                    return None;
                }
                entry.score(&b.positive, words)
            })
            .max()
    };
    let mut results = Vec::new();
    let mail = crate::mailer::enabled(state);
    let pages = visible_pages(user, q.kind());
    let selected = q.value(Key::Area);
    let locale = user.locale;
    let entries = index(locale);
    for (i, entry) in entries.iter().enumerate() {
        if selected.is_some_and(|v| v != entry.area)
            || !pages.iter().any(|(url, _)| *url == entry.page)
            || (entry.field == "admin.report"
                && !user.can(plamenu_db::role::permission::MANAGE_REPORTS))
            || (entry.field == "admin.sign_up"
                && !user.can(plamenu_db::role::permission::MANAGE_USERS))
            || (entry.field == "sign_in_alert" && !mail)
            || (entry.field == "search_suggestions" && !state.config.web_search.suggestions)
        {
            continue;
        }
        if let Some(score) = best(entry) {
            results.push(entry.hit(score, i, locale, q.sort == "section"));
        }
    }
    for (i, (page, title)) in pages.into_iter().enumerate() {
        if !page_only(page) || selected.is_some_and(|v| v != area(page)) {
            continue;
        }
        let dest = Destination::new(
            locale,
            &Section {
                path: page,
                title,
                fields: &[],
            },
            "",
            title,
            "",
        );
        if let Some(score) = best(&dest) {
            results.push(dest.hit(score, entries.len() + i, locale, q.sort == "section"));
        }
    }
    tracing::debug!(target:"plamenu::search", elapsed_us=start.elapsed().as_micros(), "settings lookup");
    results
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_languages_have_matching_labels_and_help() {
        for tag in Locale::AVAILABLE {
            let l = Locale::negotiate(Some(tag), None);
            let mut seen = std::collections::HashSet::new();
            for section in SECTIONS {
                assert!(section.path.starts_with('/'));
                for &(field, label, hint) in section.fields {
                    for key in [section.title, label, hint] {
                        if !key.is_empty() {
                            assert_ne!(l.plain(key), key, "{tag} {key}");
                        }
                    }
                    let d = Destination::new(l, section, field, label, hint);
                    if !field.is_empty() {
                        assert!(seen.insert(d.href.clone()), "duplicate {}", d.href);
                    }
                }
            }
            assert!(seen.len() > 150);
            for &kind in plamenu_db::notification_delivery::TYPES {
                let key = notification_delivery::message_key(kind);
                assert_ne!(key, "page-notifications", "add a label for {kind}");
                assert_ne!(l.plain(key), key, "{tag} {kind}");
            }
        }
    }
}
