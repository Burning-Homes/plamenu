//! Read-only typed views over the `entities` JSON values, and the `maud`
//! renderers that turn them into page markup.
//!
//! The JSON API and the web UI share one presentation source: the `entities`
//! module builds Mastodon `Status`/`Account` entities as `serde_json::Value`,
//! and these thin wrappers read the fields the HTML needs. Because the UI never
//! reconstructs entities of its own, it cannot drift from the API.
//!
//! Status `content` (and account `note`) arrive as server-sanitised HTML, so
//! they are emitted with `Html::from_already_escaped`; every other field is escaped by `maud`.

use std::collections::HashMap;

use fluent_bundle::FluentArgs;
use maud::{Html, html};
use plamenu_ap::emoji::replace_shortcodes;
use plamenu_ap::text::escape_html;
use plamenu_db::web_setting::LinkMode;
use serde_json::Value;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::languages::{self, Language};
use crate::web::clock::ViewerClock;
use crate::web::collapse;
use crate::web::i18n::Locale;
use crate::web::session::AdminCapabilities;
use crate::web::thread;

pub(crate) const CONFIRM_PATH: &str = "/web/confirm";

pub(crate) fn confirmation_fields(action: &str, message: Option<&str>) -> Html {
    html! {
        @if let Some(message) = message {
            input type="hidden" name="confirm_action" value=(action);
            input type="hidden" name="confirm_message" value=(message);
        }
    }
}

/// Swaps `:shortcode:` references for the entity's custom-emoji images —
/// what Mastodon's client-side `emojify` does, applied at render time.
/// `html` is already-sanitised markup: text between tags is rewritten,
/// anything inside a tag (attribute values, URLs) is left alone.
pub(super) fn emojify(html: &str, emojis: &[Value]) -> Html {
    if emojis.is_empty() {
        return Html::from_already_escaped(html.to_owned());
    }
    let urls: HashMap<&str, &str> = emojis
        .iter()
        .filter_map(|e| {
            Some((
                e.get("shortcode")?.as_str()?,
                e.get("url")?.as_str().filter(|url| !url.is_empty())?,
            ))
        })
        .collect();
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    loop {
        let (text, tag_onward) = match rest.find('<') {
            Some(open) => rest.split_at(open),
            None => (rest, ""),
        };
        out.push_str(&replace_shortcodes(text, |code| {
            urls.get(code).map(|url| emoji_img(code, url))
        }));
        if tag_onward.is_empty() {
            return Html::from_already_escaped(out);
        }
        let tag_end = tag_onward.find('>').map_or(tag_onward.len(), |i| i + 1);
        out.push_str(&tag_onward[..tag_end]);
        rest = &tag_onward[tag_end..];
    }
}

/// Anonymous visitors never get lookup links, even for known objects.
pub(super) fn link_mode(user: Option<&super::session::WebUser>) -> LinkMode {
    user.map_or(LinkMode::Direct, |user| user.link_mode)
}

struct LinkLookup {
    path: String,
    card: bool,
}

/// Keep mentions and hashtags in-app. For other HTTP(S) links, the viewer
/// chooses a direct link, a separate lookup action, or automatic resolution.
/// The lookup is a sibling after the closing tag, including for rich link text.
///
/// The same pass makes `<pre>` blocks and author-supplied `<table>` elements
/// focusable. They deliberately scroll horizontally rather than wrapping, so
/// keyboard users must be able to focus and scroll them too. Doing this at
/// render time also covers content stored before this enhancement existed.
fn rewrite_content_links(html: &str, mentions: &[Value], tags: &[Value], mode: LinkMode) -> String {
    if !html.contains("<a ")
        && !html.contains("<pre")
        && !html.contains("<table")
        && !html.contains("status__inline-image")
    {
        return html.to_owned();
    }
    let mut out = String::with_capacity(html.len() + 64);
    let unlinked = crate::inline_media::LINKED_IMAGE.replace_all(html, "$1");
    let mut rest = unlinked.as_ref();
    let mut lookup = None;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let tag_onward = &rest[open..];
        let tag_end = tag_onward.find('>').map_or(tag_onward.len(), |i| i + 1);
        let tag = &tag_onward[..tag_end];
        if tag.starts_with("<a ") && tag.ends_with('>') {
            let (anchor, action) = rewrite_anchor(tag, mentions, tags, mode);
            // A link post's full-width target and its lookup share one row.
            if action.as_ref().is_some_and(|action| action.card) {
                out.push_str(r#"<span class="status__link-row">"#);
            }
            out.push_str(&anchor);
            lookup = action;
        } else if tag == "</a>" {
            out.push_str(tag);
            if let Some(LinkLookup { path, card }) = lookup.take() {
                let label = Locale::current().text("link-lookup");
                out.push_str(
                    &html! {
                        a.link-lookup href=(path) title=(label) aria-label=(label) rel="nofollow" {
                            (icon("search"))
                        }
                    }
                    .into_string(),
                );
                if card {
                    out.push_str("</span>");
                }
            }
        } else if tag.starts_with("<img ")
            && tag.ends_with('>')
            && parse_attrs(&tag[5..tag.len() - 1])
                .iter()
                .any(|(name, value)| {
                    *name == "class"
                        && value
                            .split_ascii_whitespace()
                            .any(|class| class == "status__inline-image")
                })
        {
            out.push_str(&inline_image_with_alt_control(tag));
        } else if (tag == "<pre>"
            || tag.starts_with("<pre ")
            || tag == "<table>"
            || tag.starts_with("<table "))
            && !tag.contains(" tabindex=")
            && tag.ends_with('>')
        {
            out.push_str(&tag[..tag.len() - 1]);
            out.push_str(" tabindex=\"0\">");
        } else {
            out.push_str(tag);
        }
        rest = &tag_onward[tag_end..];
    }
    out.push_str(rest);
    out
}

/// Adds the same visible, focusable ALT affordance used by attachment tiles to
/// an Article image embedded in sanitised content. This is a render-time web
/// enhancement: the stored/API HTML remains the interoperable plain `<img>`.
fn inline_image_with_alt_control(tag: &str) -> String {
    let attrs = parse_attrs(&tag[5..tag.len() - 1]);
    let alt = attrs
        .iter()
        .find(|(name, _)| *name == "alt")
        .map_or_default(|(_, value)| *value);
    let Some(src) = attrs
        .iter()
        .find(|(name, _)| *name == "src")
        .map(|(_, value)| *value)
    else {
        return tag.to_owned();
    };
    let badge = if alt.is_empty() {
        String::new()
    } else {
        alt_badge(&plamenu_ap::text::decode_entities(alt)).into_string()
    };
    let label = if alt.is_empty() {
        "Image attachment"
    } else {
        alt
    };
    format!(
        r#"<span class="status__inline-media"><a class="media__link" href="{src}" target="_blank" rel="noopener noreferrer" aria-label="{label}">{tag}</a>{badge}</span>"#
    )
}

/// Only absolute HTTP(S) links qualify for lookup.
fn go_href(href: &str) -> Option<String> {
    (href.starts_with("https://") || href.starts_with("http://")).then(|| {
        let query = serde_urlencoded::to_string([("url", href)]).unwrap_or_default();
        format!("/web/go?{query}")
    })
}

/// Rewrites one sanitised `<a …>` opening tag per the [`rewrite_content_links`]
/// rules, preserving every other attribute in place.
fn rewrite_anchor(
    tag: &str,
    mentions: &[Value],
    tags: &[Value],
    mode: LinkMode,
) -> (String, Option<LinkLookup>) {
    let attrs = parse_attrs(&tag[2..tag.len() - 1]);
    let raw_href = attrs
        .iter()
        .find(|(name, _)| *name == "href")
        .map(|(_, value)| unescape_attr(value));
    let in_app = raw_href
        .as_deref()
        .and_then(|href| in_app_href(href, mentions, tags, &attrs));
    let mut lookup = if mode != LinkMode::Direct && in_app.is_none() {
        raw_href.as_deref().and_then(go_href)
    } else {
        None
    };
    let automatic = if mode == LinkMode::Resolve {
        lookup.take()
    } else {
        None
    };
    let mut out = String::with_capacity(tag.len() + 48);
    out.push_str("<a");
    for (name, value) in &attrs {
        // An in-app link must not open a new tab; external targets are
        // re-added uniformly below.
        if *name == "target" {
            continue;
        }
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        match (*name, &in_app, &automatic) {
            ("href", Some(path), _) | ("href", None, Some(path)) => {
                out.push_str(&escape_html(path));
            }
            _ => out.push_str(value),
        }
        out.push('"');
    }
    if in_app.is_none() {
        out.push_str(r#" target="_blank""#);
        if !attrs.iter().any(|(name, _)| *name == "rel") {
            out.push_str(r#" rel="nofollow noopener noreferrer""#);
        }
    }
    out.push('>');
    let lookup = lookup.map(|path| LinkLookup {
        path,
        card: attrs.contains(&("class", "status__external-link")),
    });
    (out, lookup)
}

/// Parses a sanitised tag's attribute list: `name="value"` pairs with
/// double-quoted values — the only shape ammonia and maud emit. Values are
/// returned raw (still entity-escaped). Bare (valueless) attributes are
/// dropped.
fn parse_attrs(mut rest: &str) -> Vec<(&str, &str)> {
    let mut attrs = Vec::new();
    loop {
        rest = rest.trim_start();
        let Some(eq) = rest.find('=') else { break };
        let name = rest[..eq]
            .trim_end()
            .rsplit(char::is_whitespace)
            .next()
            .unwrap_or_default();
        let Some(quoted) = rest[eq + 1..].strip_prefix('"') else {
            break;
        };
        let Some(end) = quoted.find('"') else { break };
        if !name.is_empty() {
            attrs.push((name, &quoted[..end]));
        }
        rest = &quoted[end + 1..];
    }
    attrs
}

/// Decodes the entities `maud`/`ammonia` escape in attribute values, so a
/// stored href can be compared against the entity's plain-text URLs.
/// (`&amp;` last, so double-encoded input stays encoded.)
fn unescape_attr(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
}

/// `https://host/@name` → `https://host/users/name`: the AP-id path layout
/// we, Pleroma and classic Mastodon share. Pleroma links mention anchors to
/// the AP id rather than the profile page, so a mention whose `url` is the
/// `/@name` page also matches an anchor pointing at the `/users/name` id.
fn users_url_alias(url: &str) -> Option<String> {
    let (base, name) = url.rsplit_once("/@")?;
    (base.starts_with("https://") && !name.is_empty() && !name.contains('/'))
        .then(|| format!("{base}/users/{name}"))
}

/// The in-app path for a content anchor, when it targets someone the status
/// `mentions` (the anchor carries the account's profile URL, or its AP id in
/// the shared `/users/` layout) or one of its `tags`. Compare tag names since
/// the anchor points at the origin server while the entity's tag URL is local.
fn in_app_href(
    href: &str,
    mentions: &[Value],
    tags: &[Value],
    attrs: &[(&str, &str)],
) -> Option<String> {
    fn field<'v>(v: &'v Value, key: &str) -> Option<&'v str> {
        v.get(key).and_then(Value::as_str)
    }
    if let Some(mention) = mentions.iter().find(|m| {
        field(m, "url")
            .is_some_and(|url| url == href || users_url_alias(url).as_deref() == Some(href))
    }) {
        return Some(format!("/@{}", field(mention, "acct")?));
    }
    if tags.is_empty() {
        return None;
    }
    let name = linked_hashtag(href, attrs)?.to_lowercase();
    tags.iter()
        .any(|t| field(t, "name") == Some(name.as_str()))
        .then(|| format!("/tags/{name}"))
}

/// Match the trailing path independently of query and fragment (e.g.
/// Pixelfed's `/discover/tags/Bird?src=hash`). Query keys alone are ambiguous,
/// so only interpret them on anchors explicitly marked as hashtags.
fn linked_hashtag(href: &str, attrs: &[(&str, &str)]) -> Option<String> {
    let url = url::Url::parse(href).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let mut segments = url.path().trim_end_matches('/').rsplit('/');
    let last = segments.next()?;
    let name = if matches!(segments.next(), Some("tags" | "tag")) {
        percent_encoding::percent_decode_str(last)
            .decode_utf8()
            .ok()?
    } else if attrs.iter().any(|(key, value)| {
        *key == "class"
            && value
                .split_ascii_whitespace()
                .any(|class| class == "hashtag")
    }) {
        url.query_pairs()
            .find_map(|(key, value)| match key.as_ref() {
                "tag" | "t" => Some(value),                   // Friendica and snac
                "q" if value.starts_with('#') => Some(value), // bridged hashtag searches
                _ => None,
            })?
    } else {
        return None;
    };
    crate::routes::tags::normalize_hashtag(&name)
}

/// [`emojify`] for a plain-text field (display name, CW text, poll option):
/// the text is HTML-escaped first, then the references are swapped.
fn emojify_text(text: &str, emojis: &[Value]) -> Html {
    emojify(&html! { (text) }.into_string(), emojis)
}

/// One inline emoji image, Mastodon's shape: the `:shortcode:` kept as
/// alt/title so copy-paste and hover still show the reference.
fn emoji_img(code: &str, url: &str) -> String {
    let name = format!(":{code}:");
    html! { img.emoji src=(url) alt=(name) title=(name) draggable="false" loading="lazy"; }
        .into_string()
}

/// A Mastodon `Account` entity (`entities::account_json`).
pub struct Account<'a>(pub &'a Value);

impl Account<'_> {
    #[must_use]
    pub fn has_emojis(&self) -> bool {
        !self.emojis().is_empty()
    }

    fn s(&self, key: &str) -> &str {
        self.0.get(key).and_then(Value::as_str).unwrap_or_default()
    }

    fn n(&self, key: &str) -> i64 {
        self.0.get(key).and_then(Value::as_i64).unwrap_or_default()
    }

    pub fn id(&self) -> &str {
        self.s("id")
    }

    pub fn acct(&self) -> &str {
        self.s("acct")
    }

    pub fn display_acct(&self) -> std::borrow::Cow<'_, str> {
        plamenu_ap::acct::display_acct(self.acct())
    }

    /// The display name, falling back to `@username` when unset.
    pub fn name(&self) -> &str {
        let display = self.s("display_name");
        if display.is_empty() {
            self.s("username")
        } else {
            display
        }
    }

    pub fn avatar(&self) -> &str {
        self.s("avatar")
    }

    /// The profile header image, absent when the account entity carries the
    /// generic missing-image placeholder.
    pub fn header(&self) -> Option<&str> {
        let header = self.s("header");
        (!header.is_empty() && !header.ends_with("/static/missing.png")).then_some(header)
    }

    pub fn avatar_description(&self) -> &str {
        self.s("avatar_description")
    }

    pub fn header_description(&self) -> &str {
        self.s("header_description")
    }

    /// The account's `ActivityPub` actor id (the entity's `uri`).
    pub fn uri(&self) -> &str {
        self.s("uri")
    }

    /// The account's `emojis` — the custom emoji its name/note/fields
    /// reference, resolved server-side by the entity builder.
    fn emojis(&self) -> &[Value] {
        self.0
            .get("emojis")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    /// The display name with custom emoji applied, ready to embed.
    pub fn name_markup(&self) -> Html {
        emojify_text(self.name(), self.emojis())
    }

    pub fn note_html(&self) -> &str {
        self.s("note")
    }

    /// Apply the same external link behavior to bios and group descriptions.
    pub fn note_markup(&self, mode: LinkMode) -> Html {
        emojify(
            &rewrite_content_links(self.note_html(), &[], &[], mode),
            self.emojis(),
        )
    }

    /// Whether the account requires manual approval of follow requests.
    pub fn locked(&self) -> bool {
        self.0
            .get("locked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// Whether the account is flagged as an automated (bot) account.
    pub fn bot(&self) -> bool {
        self.0.get("bot").and_then(Value::as_bool).unwrap_or(false)
    }

    /// Whether the account is a Group actor — a local community or a
    /// remote Lemmy/Mbin community or Mitra group.
    pub fn group(&self) -> bool {
        self.0
            .get("group")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// A native video channel is a Group in `ActivityPub`, not a community.
    pub fn video_channel(&self) -> bool {
        self.0
            .get("video_channel")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// The account's publicly visible roles as `(name, color)` pairs — the
    /// API's `roles` array (local accounts, highlighted roles only), the same
    /// data 3rd-party clients render as profile badges.
    pub fn roles(&self) -> Vec<(&str, &str)> {
        self.0
            .get("roles")
            .and_then(Value::as_array)
            .map_or_default(|roles| {
                roles
                    .iter()
                    .filter_map(|role| {
                        let name = role.get("name").and_then(Value::as_str)?;
                        let color = role.get("color").and_then(Value::as_str).unwrap_or("");
                        (!name.is_empty()).then_some((name, color))
                    })
                    .collect()
            })
    }

    /// The sigil that introduces this account's handle in the UI: `!` for a
    /// group (the Lemmy/Mbin community convention, e.g. `!memes@lemmy.world`),
    /// `@` for everyone else.
    pub fn handle_prefix(&self) -> &'static str {
        if self.group() && !self.video_channel() {
            "!"
        } else {
            "@"
        }
    }

    /// The profile metadata rows as ready-to-embed markup (escaped `name`,
    /// sanitised `value` HTML), custom emoji applied to both, plus whether the
    /// row's link is rel="me"-verified. Empty rows are dropped so the
    /// profile only shows filled-in fields.
    pub fn fields(&self, mode: LinkMode) -> Vec<(Html, Html, bool)> {
        self.0
            .get("fields")
            .and_then(Value::as_array)
            .map_or_default(|rows| {
                rows.iter()
                    .filter_map(|row| {
                        let get = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or_default();
                        let (name, value) = (get("name"), get("value"));
                        let verified = row.get("verified_at").and_then(Value::as_str).is_some();
                        let value = rewrite_content_links(value, &[], &[], mode);
                        (!name.is_empty() || !value.is_empty()).then(|| {
                            (
                                emojify_text(name, self.emojis()),
                                emojify(&value, self.emojis()),
                                verified,
                            )
                        })
                    })
                    .collect()
            })
    }

    pub fn followers_count(&self) -> i64 {
        self.n("followers_count")
    }

    pub fn following_count(&self) -> i64 {
        self.n("following_count")
    }

    pub fn statuses_count(&self) -> i64 {
        self.n("statuses_count")
    }

    /// In-app profile path (the handle is `username` locally, `username@domain`
    /// for remote accounts). A **remote** Group uses the disambiguating
    /// `/!acct` route, since a same-named person may share its handle; everyone
    /// else — including local groups, whose namespace is exclusive — uses
    /// `/@acct`.
    pub fn profile_path(&self) -> String {
        if self.group() && self.acct().contains('@') {
            format!("/!{}", self.acct())
        } else {
            format!("/@{}", self.acct())
        }
    }

    /// The account's canonical web URL — its profile page on its home server
    /// (the same page locally, the origin's profile for remote accounts).
    pub fn url(&self) -> &str {
        self.s("url")
    }

    /// When the account was created (RFC 3339), i.e. when it joined.
    pub fn created_at(&self) -> &str {
        self.s("created_at")
    }

    /// Whether the account lives on another server (its acct carries a domain).
    pub fn is_remote(&self) -> bool {
        self.acct().contains('@')
    }

    /// The account's home domain, for remote accounts only.
    pub fn remote_domain(&self) -> Option<&str> {
        self.acct().split_once('@').map(|(_, domain)| domain)
    }
}

/// A Mastodon `Status` entity (`entities::render_status`).
pub struct Status<'a>(pub &'a Value);

impl<'a> Status<'a> {
    fn s(&self, key: &str) -> &str {
        self.0.get(key).and_then(Value::as_str).unwrap_or_default()
    }

    fn n(&self, key: &str) -> i64 {
        self.0.get(key).and_then(Value::as_i64).unwrap_or_default()
    }

    fn b(&self, key: &str) -> bool {
        self.0.get(key).and_then(Value::as_bool).unwrap_or_default()
    }

    pub fn id(&self) -> &str {
        self.s("id")
    }

    pub fn account(&self) -> Account<'a> {
        Account(&self.0["account"])
    }

    pub fn content_html(&self) -> &str {
        self.s("content")
    }

    /// The status' `emojis` — the custom emoji its text (spoiler, body,
    /// poll options) references, resolved server-side by the entity builder.
    fn emojis(&self) -> &[Value] {
        self.0
            .get("emojis")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    /// Whether the member borrow page has a body/poll emoji or a resolvable
    /// custom-emoji reaction to offer. Reaction URLs are client-safe local or
    /// proxy URLs for both local and remote source emoji.
    fn has_borrowable_emojis(&self) -> bool {
        !self.emojis().is_empty()
            || self
                .0
                .get("emoji_reactions")
                .and_then(Value::as_array)
                .is_some_and(|groups| {
                    groups.iter().any(|group| {
                        group
                            .get("url")
                            .and_then(Value::as_str)
                            .is_some_and(|url| !url.is_empty())
                    })
                })
    }

    /// The status' `mentions` — the accounts its content references, resolved
    /// server-side by the entity builder.
    fn mentions(&self) -> &[Value] {
        self.0
            .get("mentions")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    /// The status' `tags` — the hashtags its content carries.
    fn tags(&self) -> &[Value] {
        self.0
            .get("tags")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    fn menu_tags(&self) -> impl Iterator<Item = String> + '_ {
        self.tags()
            .iter()
            .filter_map(|tag| crate::routes::tags::normalize_hashtag(tag.get("name")?.as_str()?))
            .map(|name| name.to_lowercase())
    }

    /// The `deleted: true` marker on the soft-deleted thread-stub placeholder
    /// (`entities::render_plain`) — the card branches to a tombstone on it.
    fn deleted(&self) -> bool {
        self.b("deleted")
    }

    /// The web-only `_boosters` hint set by `collapse::collapse`: the accounts
    /// whose boosts of this post were merged into one card, newest first.
    /// Empty on an uncollapsed card, which is every card the API ever sees.
    fn boosters(&self) -> &[Value] {
        self.0
            .get(collapse::BOOSTERS)
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    /// Whether a merged card is the boosted post itself rather than a boost of
    /// it — its booster line reads "also boosted by …".
    fn also_boosted(&self) -> bool {
        self.b(collapse::ALSO_BOOSTED)
    }

    /// The web-only `_tag_source` hint set by `pages::annotate_tag_sources`: the
    /// followed hashtag name(s) that pulled this post into the home feed, empty
    /// when the post is not a followed-tag injection.
    fn tag_source(&self) -> Vec<&str> {
        self.0
            .get("_tag_source")
            .and_then(Value::as_array)
            .map_or_default(|names| names.iter().filter_map(Value::as_str).collect())
    }

    /// The sanitised content HTML with the link pass and custom emoji applied.
    pub fn content_markup(&self, mode: LinkMode) -> Html {
        let content =
            rewrite_content_links(self.content_html(), self.mentions(), self.tags(), mode);
        emojify(&content, self.emojis())
    }

    fn content_with_players(&self, ctx: &Ctx) -> Html {
        let content = rewrite_content_links(
            self.content_html(),
            self.mentions(),
            self.tags(),
            ctx.link_mode(),
        );
        let content = crate::inline_media::render_players(&content, |player| {
            let end = player.find('>')?;
            let start = player.find(' ')?;
            let attrs = parse_attrs(&player[start..end]);
            let id = attrs.iter().find(|(name, _)| *name == "data-media-id")?.1;
            let media = self
                .media()
                .iter()
                .find(|item| item["id"].as_str() == Some(id))?;
            Some(
                media_markup(
                    std::slice::from_ref(media),
                    ctx,
                    self.rendered_language(),
                    Some(self.id()),
                    MediaLayout::Post,
                )
                .into_string(),
            )
        });
        emojify(&content, self.emojis())
    }

    // The post's real title (Lemmy/PeerTube/Article/Event `name`) and a link
    // post's target URL are folded into `content` by the entity serializer
    // (`entities::fold_typed_content`), so the card renders them from the
    // content markup rather than reading dedicated fields here.

    /// The source object's AS type when it wasn't a plain Note
    /// (`Article` | `Page` | `Video` | `Audio` | `Image` | `Event` |
    /// `Document`).
    pub fn object_type(&self) -> Option<&str> {
        self.0
            .get("object_type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    /// The typed event sidecar (`Event` objects).
    pub fn event(&self) -> Option<&Value> {
        self.0.get("event").filter(|event| event.is_object())
    }

    pub fn spoiler_text(&self) -> &str {
        self.s("spoiler_text")
    }

    /// The content warning with custom emoji applied, ready to embed.
    pub fn spoiler_markup(&self) -> Html {
        emojify_text(self.spoiler_text(), self.emojis())
    }

    /// Whether the post is flagged sensitive — media is then revealed only on
    /// demand (Mastodon's blur-then-click; here a `<details>` toggle).
    pub fn sensitive(&self) -> bool {
        self.b("sensitive")
    }

    pub fn created_at(&self) -> &str {
        self.s("created_at")
    }

    /// The last edit instant, when the post has been edited.
    pub fn edited_at(&self) -> Option<&str> {
        self.0
            .get("edited_at")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    pub fn visibility(&self) -> &str {
        self.s("visibility")
    }

    /// The post's declared language (BCP 47 code), when set.
    pub fn language(&self) -> Option<&str> {
        self.0
            .get("language")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    /// The language of the text currently rendered. A server-applied
    /// translation carries its target under `_translation.language`; the
    /// original status language remains the fallback.
    pub fn rendered_language(&self) -> Option<&str> {
        self.translation()
            .and_then(|translation| translation.get("language"))
            .and_then(Value::as_str)
            .filter(|language| !language.is_empty())
            .or_else(|| self.language())
    }

    /// The posting application's name — present only where the entity carries
    /// it (own posts, or authors who opted in to showing it).
    pub fn application_name(&self) -> Option<&str> {
        self.0
            .get("application")
            .and_then(|app| app.get("name"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    }

    pub fn in_reply_to_id(&self) -> Option<&str> {
        self.0.get("in_reply_to_id").and_then(Value::as_str)
    }

    /// The AP URI of a reply parent we never fetched (`in_reply_to_id` null but
    /// the object referenced a parent) — a Plamenu extension. `None` when the
    /// parent resolved locally or the post isn't a reply. Lets the thread and
    /// card views show an "unfetched parent" notice instead of orphaning it.
    pub fn in_reply_to_uri(&self) -> Option<&str> {
        self.0
            .get("in_reply_to_uri")
            .and_then(Value::as_str)
            .filter(|uri| !uri.is_empty())
    }

    /// The handle this status replies to, resolved without extra lookups:
    /// `in_reply_to_account_id` matched against the status' own `mentions`
    /// (replies conventionally mention their target), falling back to the
    /// author for self-threads. `None` when the parent author isn't in view.
    pub fn reply_to_acct(&self) -> Option<&str> {
        let target = self
            .0
            .get("in_reply_to_account_id")
            .and_then(Value::as_str)?;
        let account = self.0.get("account")?;
        if account.get("id").and_then(Value::as_str) == Some(target) {
            return account.get("acct").and_then(Value::as_str);
        }
        self.0
            .get("mentions")
            .and_then(Value::as_array)?
            .iter()
            .find(|m| m.get("id").and_then(Value::as_str) == Some(target))?
            .get("acct")
            .and_then(Value::as_str)
    }

    /// The one-line look at this reply's parent, when the parent is not itself
    /// on the page and the viewer may see it. `None` on the overwhelming
    /// majority of cards, which are not replies at all.
    pub fn reply_peek(&self) -> Option<&'a Value> {
        self.0
            .get(thread::REPLY_PEEK)
            .filter(|peek| peek.is_object())
    }

    /// The boosted status, when this entity is a boost wrapper.
    pub fn reblog(&self) -> Option<Status<'a>> {
        match self.0.get("reblog") {
            Some(inner) if !inner.is_null() => Some(Status(inner)),
            _ => None,
        }
    }

    pub fn media(&self) -> &'a [Value] {
        self.0
            .get("media_attachments")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    pub fn replies_count(&self) -> i64 {
        self.n("replies_count")
    }

    pub fn reblogs_count(&self) -> i64 {
        self.n("reblogs_count")
    }

    pub fn favourites_count(&self) -> i64 {
        self.n("favourites_count")
    }

    pub fn quotes_count(&self) -> i64 {
        self.n("quotes_count")
    }

    pub fn favourited(&self) -> bool {
        self.b("favourited")
    }

    /// Whether this status is a group post — where the favourite
    /// doubles as the upvote and the card wears the vote cluster.
    pub fn group_post(&self) -> bool {
        self.b("group_post")
    }

    pub fn downvotes_count(&self) -> i64 {
        self.n("downvotes_count")
    }

    pub fn downvoted(&self) -> bool {
        self.b("downvoted")
    }

    /// A group post's score: upvotes (favourites) minus downvotes.
    pub fn score(&self) -> i64 {
        self.favourites_count() - self.downvotes_count()
    }

    pub fn reblogged(&self) -> bool {
        self.b("reblogged")
    }

    pub fn bookmarked(&self) -> bool {
        self.b("bookmarked")
    }

    /// Whether the viewer muted this status' conversation.
    pub fn muted(&self) -> bool {
        self.b("muted")
    }

    /// Whether the owner pinned this status — `None` when the entity carries
    /// no `pinned` field (not the viewer's own post, or not pinnable).
    pub fn pinned(&self) -> Option<bool> {
        self.0.get("pinned").and_then(Value::as_bool)
    }

    /// The group-moderation context the web layer injected onto this entity
    /// (via [`inject_group_mod`]) for a moderator viewing the post in a local
    /// group they run — drives the overflow menu's Moderate section. `None` for
    /// everyone else. Web-only: never part of the API entity.
    pub fn group_mod(&self) -> Option<GroupMod> {
        let value = self.0.get("_group_mod")?;
        Some(GroupMod {
            group_id: value.get("group_id")?.as_i64()?,
            pinned: value
                .get("pinned")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            locked: value
                .get("locked")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    /// The community/communities this post was submitted to. The shared Status
    /// entity renderer carries these on every surface, including bare originals
    /// that have lost their Group Announce wrapper.
    pub fn group_attribution(&self) -> Vec<Account<'a>> {
        self.0
            .get("groups")
            .and_then(Value::as_array)
            .map_or(Vec::new(), |items| items.iter().map(Account).collect())
    }

    /// Verified publication channels, independently of the content author.
    pub fn channel_attribution(&self) -> Vec<Account<'a>> {
        self.0
            .get("video_channels")
            .and_then(Value::as_array)
            .map_or(Vec::new(), |items| items.iter().map(Account).collect())
    }

    /// The viewer's `filtered` results (`FilterResult` entities) — empty for
    /// anonymous viewers and unmatched statuses alike.
    fn filtered(&self) -> &'a [Value] {
        self.0
            .get("filtered")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    /// The status' human web URL: the local permalink page for local posts,
    /// the origin's published page for remote ones.
    pub fn url(&self) -> &str {
        self.s("url")
    }

    /// The status' `ActivityPub` object id (the entity's `uri`).
    pub fn uri(&self) -> &str {
        self.s("uri")
    }

    /// The Pleroma emoji-reaction groups (`pleroma.emoji_reactions`): one
    /// entry per emoji with its `name`, `count`, `me` flag and — for custom
    /// emoji — the image `url`.
    fn reactions(&self) -> &[Value] {
        self.0
            .get("pleroma")
            .and_then(|p| p.get("emoji_reactions"))
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    /// Whether the author lives on another server (the acct carries a domain).
    pub fn is_remote(&self) -> bool {
        self.account().acct().contains('@')
    }

    /// The author's domain, for remote statuses only.
    pub fn remote_domain(&self) -> Option<&str> {
        let (_, domain) = self
            .0
            .get("account")?
            .get("acct")?
            .as_str()?
            .split_once('@')?;
        Some(domain)
    }

    /// Boostable visibilities only; followers-only and direct cannot be
    /// reblogged (Mastodon hides the control).
    pub fn boostable(&self) -> bool {
        matches!(self.s("visibility"), "public" | "unlisted")
    }

    /// Whether the current signed-in viewer may start a quote under the
    /// target's advertised policy. Mastodon's composer accepts only automatic
    /// and manual states; denied/missing/unknown policies are not actionable.
    pub fn quotable(&self) -> bool {
        self.boostable()
            && matches!(
                self.0
                    .get("quote_approval")
                    .and_then(|approval| approval.get("current_user"))
                    .and_then(Value::as_str),
                Some("automatic" | "manual")
            )
    }

    /// The attached poll entity, if any.
    pub fn poll(&self) -> Option<&'a Value> {
        self.0.get("poll").filter(|v| !v.is_null())
    }

    /// The link preview card entity, if any.
    pub fn card(&self) -> Option<&'a Value> {
        self.0.get("card").filter(|v| !v.is_null())
    }

    /// The quoted status, when this status quotes another (FEP-044f).
    pub fn quote(&self) -> Option<Status<'a>> {
        let inner = self.0.get("quote")?.get("quoted_status")?;
        (!inner.is_null()).then_some(Status(inner))
    }

    /// The quote attachment's `state` (`accepted`, `pending`, `deleted`,
    /// `revoked`, `rejected`), when this status quotes another.
    pub fn quote_state(&self) -> Option<&str> {
        self.0.get("quote")?.get("state").and_then(Value::as_str)
    }

    /// The quoted status id of a shallow `accepted` quote — the nesting-capped
    /// shape where the target is referenced but not embedded.
    pub fn quoted_status_id(&self) -> Option<&str> {
        self.0
            .get("quote")?
            .get("quoted_status_id")
            .and_then(Value::as_str)
    }

    /// The post's quote policy (`quote_approval`) as the composer dropdown's
    /// glyph plus a one-line label, or `None` when the entity carries no
    /// policy. The glyphs match [`QUOTE_POLICIES`] so the chip reads the same
    /// as the "who can quote" selector; the manual-approval and disabled
    /// states both show the restricted glyph, distinguished by the label.
    pub fn quote_policy_meta(&self) -> Option<(&'static str, &'static str)> {
        let approval = self.0.get("quote_approval")?;
        let has = |key: &str, needle: &str| {
            approval
                .get(key)
                .and_then(Value::as_array)
                .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(needle)))
        };
        Some(if has("automatic", "public") {
            ("quote-any", "Anyone can quote")
        } else if has("automatic", "followers") {
            ("quote-followers", "Followers can quote")
        } else if has("manual", "public") || has("manual", "followers") {
            ("quote-none", "Quotes need approval")
        } else {
            ("quote-none", "Quotes disabled")
        })
    }

    /// The post's quote policy as the client string the interaction-policy
    /// endpoint accepts (`public` | `followers` | `nobody`) — the preset for
    /// the overflow menu's policy selector. A manual policy (unsettable from
    /// this UI) reads as `nobody`, the closest selectable value.
    pub fn quote_policy_value(&self) -> Option<&'static str> {
        let approval = self.0.get("quote_approval")?;
        let automatic = |needle: &str| {
            approval
                .get("automatic")
                .and_then(Value::as_array)
                .is_some_and(|list| list.iter().any(|v| v.as_str() == Some(needle)))
        };
        Some(if automatic("public") {
            "public"
        } else if automatic("followers") {
            "followers"
        } else {
            "nobody"
        })
    }

    /// In-app thread permalink, `/@acct/id`.
    pub fn permalink(&self) -> String {
        format!("/@{}/{}", self.account().acct(), self.id())
    }

    /// Thread permalink with a `#post-id` fragment so the browser scrolls to
    /// this post on load — a reply deep in a long thread lands in view instead
    /// of at the OP. The target `id` is on every `article.status`
    /// ([`status_article`]); the focus post always carries it, so this resolves
    /// even when descendants paginate. Pure-HTML anchor, no scripting. Kept
    /// separate from [`permalink`](Self::permalink) so canonical/OG URLs and
    /// `/history`, `/reblogs` … sub-paths stay fragment-free.
    pub fn permalink_anchored(&self) -> String {
        format!(
            "/@{}/{}#post-{}",
            self.account().acct(),
            self.id(),
            self.id()
        )
    }

    /// The applied translation's attribution: provider name plus the
    /// detected source language, when this entity renders translated.
    fn translation(&self) -> Option<&Value> {
        self.0.get("_translation").filter(|value| value.is_object())
    }
}

/// How media should be revealed in the timeline, mirroring the viewer's
/// `reading:expand:media` preference (Mastodon's "Media display").
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum MediaDisplay {
    /// Hide media only when the post is flagged sensitive (the default).
    #[default]
    Default,
    /// Always reveal media, even when flagged sensitive.
    ShowAll,
    /// Always gate media behind a toggle, sensitive or not.
    HideAll,
}

/// The viewer's reading preferences that affect how a status renders, threaded
/// alongside [`Ctx`]. Defaults match a logged-out viewer (and the server
/// defaults), so anonymous pages can use `ViewPrefs::default()`.
#[derive(Clone, Default)]
pub struct ViewPrefs {
    pub link_mode: LinkMode,
    pub expand_media: MediaDisplay,
    pub video_management:
        std::sync::Arc<HashMap<i64, plamenu_db::video_channel_access::ManagementTarget>>,
    pub bookmark_memberships: Option<std::sync::Arc<std::collections::HashMap<String, String>>>,
    /// Reveal content-warning text without the extra click.
    pub expand_spoilers: bool,
    pub hide_counts: bool,
    pub subscriptions: std::sync::Arc<plamenu_db::tag::Subscriptions>,
    /// Auto-play gifv loops in the feed; off renders a still poster instead.
    pub autoplay_gifs: bool,
    /// The language the per-post Translate control targets; `None` (anonymous
    /// viewers, or no backend configured) hides the control.
    pub translate_to: Option<String>,
    /// The backend's `source → [targets]` language map, for offering the
    /// control only on posts the backend can actually translate; `None`
    /// hides it (no backend, or its language list is unavailable).
    pub translate_languages:
        Option<std::sync::Arc<std::collections::BTreeMap<String, Vec<String>>>>,
}

/// Which filter `context` applies to the statuses on the page being rendered
/// — the web equivalent of Mastodon's client-side `contextType`. `None` on
/// [`Ctx`] skips filtering entirely, for deliberate single-post surfaces like
/// the composer's reply/quote preview.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FilterContext {
    Home,
    Notifications,
    Public,
    Thread,
    Account,
    /// Search results match filters' `public` context, but a `hide` match
    /// only collapses (Mastodon's `warnInsteadOfHide`): the viewer asked for
    /// these results, so nothing silently vanishes.
    Search,
}

impl FilterContext {
    /// The server-side context tag matched against each filter's `context`.
    fn server_side(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Notifications => "notifications",
            Self::Public | Self::Search => "public",
            Self::Thread => "thread",
            Self::Account => "account",
        }
    }

    /// Whether a `hide` match is downgraded to the warn bar here.
    fn warn_instead_of_hide(self) -> bool {
        matches!(self, Self::Search)
    }
}

/// What the viewer's filters say about presenting one status on this page
/// drop it, collapse it behind a named "Filtered" bar, and/or gate
/// its media — the web equivalent of Mastodon's `makeGetStatus` filter logic.
#[derive(Default)]
pub(super) struct FilterVerdict {
    /// A `hide` filter matched: drop the status without a trace.
    pub(super) hide: bool,
    /// Titles of matching warn filters (plus hide ones on surfaces that
    /// downgrade them): collapse the body behind the bar naming them.
    pub(super) warn: Vec<String>,
    /// Titles of matching blur filters: gate only the media.
    pub(super) blur: Vec<String>,
}

/// Applies the page's filter context to a status entity's `filtered` results.
/// A boost is judged by its target (which carries the match), and — like
/// Mastodon — the viewer's own posts are never filtered. `detail` marks the
/// thread page's focused post, where `hide` downgrades to the warn bar: the
/// viewer deliberately navigated here.
pub(super) fn filter_verdict(status: &Status, ctx: &Ctx, detail: bool) -> FilterVerdict {
    let mut verdict = FilterVerdict::default();
    let Some(context) = ctx.filter_context else {
        return verdict;
    };
    let proper = status.reblog().unwrap_or(Status(status.0));
    if ctx.viewer_id == Some(proper.account().id()) {
        return verdict;
    }
    let warn_instead_of_hide = detail || context.warn_instead_of_hide();
    let results = if proper.filtered().is_empty() {
        status.filtered()
    } else {
        proper.filtered()
    };
    for result in results {
        let Some(filter) = result.get("filter") else {
            continue;
        };
        let applies = filter
            .get("context")
            .and_then(Value::as_array)
            .is_some_and(|ctxs| {
                ctxs.iter()
                    .any(|c| c.as_str() == Some(context.server_side()))
            });
        if !applies {
            continue;
        }
        let title = filter
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        match filter.get("filter_action").and_then(Value::as_str) {
            Some("hide") if !warn_instead_of_hide => verdict.hide = true,
            Some("blur") => verdict.blur.push(title),
            _ => verdict.warn.push(title),
        }
    }
    verdict
}

/// The collapsed-post bar: "Filtered: {names}" with the whole bar as the
/// no-JS show-anyway toggle, wrapping the gated markup.
pub(super) fn filter_bar(titles: &[String], gated: &Html, locale: Locale) -> Html {
    let mut args = FluentArgs::new();
    args.set("filters", titles.join(", "));
    html! {
        details.status__filtered {
            summary {
                span.status__filtered-label { (locale.text_with("status-filtered", &args)) }
                span.status__filtered-show { (locale.text("status-filter-show")) }
            }
            (gated)
        }
    }
}

/// Group-moderation context for one status, injected onto the rendered entity
/// by the web layer (see [`inject_group_mod`]) when the viewer moderates the
/// local group the post lives in. Drives the overflow menu's Moderate section.
pub struct GroupMod {
    pub group_id: i64,
    pub pinned: bool,
    pub locked: bool,
}

/// The moderation-target status id a rendered entity actually shows: the
/// reblogged object for a boost (a group's announce, which the card unwraps),
/// else the entity itself. Used to key group-moderation state onto entities.
pub fn displayed_status_id(entity: &Value) -> Option<i64> {
    let shown = entity
        .get("reblog")
        .filter(|reblog| reblog.is_object())
        .unwrap_or(entity);
    shown.get("id").and_then(Value::as_str)?.parse().ok()
}

/// Attaches group-moderation context to a rendered status entity so the
/// overflow menu can offer Remove / Lock / Pin to a group moderator. For a
/// boost (a group's announce) the context rides the *reblogged* object, which
/// is what the card renders and the menu acts on — mirroring
/// [`displayed_status_id`].
pub fn inject_group_mod(entity: &mut Value, group_id: i64, pinned: bool, locked: bool) {
    let target = if entity.get("reblog").is_some_and(Value::is_object) {
        entity.get_mut("reblog").expect("reblog object present")
    } else {
        entity
    };
    if let Some(object) = target.as_object_mut() {
        object.insert(
            "_group_mod".to_owned(),
            serde_json::json!({ "group_id": group_id, "pinned": pinned, "locked": locked }),
        );
    }
}

/// The per-request rendering context threaded through the status renderers:
/// the CSRF token (present only for signed-in viewers, which turns the action
/// forms live), the viewer's own account id (to reveal owner-only controls),
/// the path to return to after a POST action, the page's filter context, and
/// the viewer's reading prefs.
pub struct Ctx<'a> {
    pub csrf: Option<&'a str>,
    pub viewer_id: Option<&'a str>,
    pub return_to: &'a str,
    pub filter_context: Option<FilterContext>,
    pub prefs: ViewPrefs,
    pub locale: Locale,
    /// How this viewer reads a timestamp. Built from the same locale as
    /// `locale` above, so the two can never disagree.
    pub clock: ViewerClock,
    /// Exact admin destinations this viewer may open. This is deliberately
    /// target-oriented rather than a coarse `is_staff` flag, so every
    /// rendered shortcut agrees with the destination page's own gate.
    pub admin: AdminCapabilities,
}

impl Ctx<'_> {
    fn link_mode(&self) -> LinkMode {
        if self.viewer_id.is_some() {
            self.prefs.link_mode
        } else {
            LinkMode::Direct
        }
    }

    fn owns(&self, status: &Status) -> bool {
        self.viewer_id.is_some() && self.viewer_id == Some(status.account().id())
    }
}

/// Renders a coarse relative age ("3m", "5h", "2d") from an RFC 3339 instant,
/// falling back to the raw date on a parse failure. JS may later refine this
/// in place; the static label keeps the timeline legible without scripting.
fn relative_time(iso: &str, locale: Locale) -> String {
    let Ok(then) = OffsetDateTime::parse(iso, &Rfc3339) else {
        return iso.to_owned();
    };
    let secs = (OffsetDateTime::now_utc() - then).whole_seconds().max(0);
    let (message, count) = match secs {
        s if s < 60 => ("time-ago-seconds", s),
        s if s < 3600 => ("time-ago-minutes", s / 60),
        s if s < 86_400 => ("time-ago-hours", s / 3600),
        s if s < 2_592_000 => ("time-ago-days", s / 86_400),
        s => ("time-ago-months", s / 2_592_000),
    };
    let mut args = FluentArgs::new();
    args.set("count", count);
    locale.text_with(message, &args)
}

/// The glyph name and human label for a status' visibility, from the same
/// inventory the composer's selector uses. Unknown values render nothing.
fn visibility_meta(visibility: &str) -> Option<(&'static str, &'static str)> {
    VISIBILITY_LEVELS
        .iter()
        .find(|(value, ..)| *value == visibility)
        .map(|&(_, label, glyph, _)| (glyph, label))
}

pub(super) fn visibility_label(visibility: &str, locale: Locale) -> Option<String> {
    let id = match visibility {
        "public" => "visibility-public",
        "unlisted" => "visibility-unlisted",
        "private" => "visibility-private",
        "direct" => "visibility-direct",
        "local" => "visibility-local",
        _ => return None,
    };
    Some(locale.text(id))
}

fn localized_arg(locale: Locale, id: &str, name: &'static str, value: &str) -> String {
    let mut args = FluentArgs::new();
    args.set(name, value);
    locale.text_with(id, &args)
}

/// The target-specific destinations available in a privileged-tools menu.
/// A local Group has its dedicated group console; remote Groups currently
/// remain account records because the server has no remote-group admin page.
struct AdminTargetLinks {
    target: Option<(String, String)>,
    server: Option<(String, String)>,
}

impl AdminTargetLinks {
    fn for_account(account: &Account, admin: AdminCapabilities, locale: Locale) -> Self {
        let handle = format!("{}{}", account.handle_prefix(), account.display_acct());
        let target = if account.group() && !account.video_channel() && !account.is_remote() {
            admin.manage_groups.then(|| {
                (
                    format!("/admin/groups/{}", account.id()),
                    localized_arg(locale, "moderation-open-group", "account", &handle),
                )
            })
        } else {
            admin.manage_users.then(|| {
                (
                    format!("/admin/accounts/{}", account.id()),
                    localized_arg(locale, "moderation-open-account", "account", &handle),
                )
            })
        };
        let server = account.remote_domain().and_then(|domain| {
            admin.manage_federation.then(|| {
                let encoded: String =
                    url::form_urlencoded::byte_serialize(domain.as_bytes()).collect();
                (
                    format!("/admin/instances/{encoded}"),
                    localized_arg(
                        locale,
                        "moderation-open-server",
                        "domain",
                        plamenu_ap::acct::display_domain(domain).as_ref(),
                    ),
                )
            })
        });
        Self { target, server }
    }

    fn is_empty(&self) -> bool {
        self.target.is_none() && self.server.is_none()
    }

    fn markup(&self) -> Html {
        html! {
            @if let Some((href, label)) = &self.target {
                a.status__menu-item href=(href) { (label) }
            }
            @if let Some((href, label)) = &self.server {
                a.status__menu-item href=(href) { (label) }
            }
        }
    }
}

/// A profile/group's shield menu. `manage_group_href` is affiliation-based
/// community authority rather than a server role, but belongs in the same
/// privileged-tools affordance so a group owner who is also staff never gets
/// two competing shield buttons.
pub fn account_privileged_menu(
    account: &Account,
    admin: AdminCapabilities,
    manage_group_href: Option<&str>,
    locale: Locale,
) -> Option<Html> {
    let links = AdminTargetLinks::for_account(account, admin, locale);
    let borrow_href =
        (admin.manage_custom_emojis && account.is_remote() && !account.emojis().is_empty())
            .then(|| format!("/admin/custom-emojis/borrow/account/{}", account.id()));
    if links.is_empty() && manage_group_href.is_none() && borrow_href.is_none() {
        return None;
    }
    let title = locale.text("moderation-tools");
    Some(html! {
        details.status__menu.privileged-menu data-status-menu data-privileged-menu {
            summary.action title=(title) aria-label=(title) {
                (icon("shield"))
            }
            div.status__menu-pop {
                @if let Some(href) = manage_group_href {
                    a.status__menu-item href=(href) { (locale.text("profile-manage-group")) }
                }
                (links.markup())
                @if let Some(href) = &borrow_href {
                    a.status__menu-item href=(href) {
                        (locale.text("moderation-borrow-emojis"))
                    }
                }
            }
        }
    })
}

/// An inline SVG icon (24×24, `currentColor`, feather-style). Unknown names
/// render nothing.
#[allow(clippy::too_many_lines)]
pub fn icon(name: &str) -> Html {
    let path = match name {
        "map-pin" => {
            r#"<path d="M20 10c0 6-8 12-8 12S4 16 4 10a8 8 0 1 1 16 0Z"/><circle cx="12" cy="10" r="3"/>"#
        }
        "filters" => {
            r#"<path d="M4 6h5m4 0h7M4 18h10m4 0h2M4 12h1m4 0h11"/><circle cx="11" cy="6" r="2"/><circle cx="7" cy="12" r="2"/><circle cx="16" cy="18" r="2"/>"#
        }
        "music" => {
            r#"<path d="M9 18V5l12-2v13"/><circle cx="6" cy="18" r="3"/><circle cx="18" cy="16" r="3"/>"#
        }
        "video" => r#"<rect x="3" y="5" width="18" height="14" rx="2"/><path d="m10 9 5 3-5 3z"/>"#,
        "reply" => r#"<path d="M9 17l-5-5 5-5"/><path d="M4 12h11a5 5 0 0 1 5 5v1"/>"#,
        "boost" => {
            r#"<path d="M17 2l4 4-4 4"/><path d="M3 11V9a4 4 0 0 1 4-4h14"/><path d="M7 22l-4-4 4-4"/><path d="M21 13v2a4 4 0 0 1-4 4H3"/>"#
        }
        "favourite" => {
            r#"<path d="M12 17.3l-6.2 3.7 1.6-7L2 9.2l7.1-.6L12 2l2.9 6.6 7.1.6-5.4 4.8 1.6 7z"/>"#
        }
        "bookmark" => r#"<path d="M19 21l-7-5-7 5V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2z"/>"#,
        "minus-circle" => r#"<circle cx="12" cy="12" r="9"/><path d="M8 12h8"/>"#,
        // Direction arrows for votes and reordering.
        "upvote" => r#"<path d="M12 19V5"/><path d="M5 12l7-7 7 7"/>"#,
        "downvote" => r#"<path d="M12 5v14"/><path d="M19 12l-7 7-7-7"/>"#,
        "account-collection" => {
            r#"<circle cx="8" cy="7" r="3"/><path d="M2 20v-2a5 5 0 0 1 5-5h2a5 5 0 0 1 5 5v2M16 6h6m-6 5h6m-4 5h4"/>"#
        }
        "collections" => r#"<path d="M12 3 2 8l10 5 10-5-10-5ZM2 12l10 5 10-5M2 16l10 5 10-5"/>"#,
        "community" => {
            r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3c-5 5-5 13 0 18 5-5 5-13 0-18Z"/>"#
        }
        "media" => r#"<circle cx="12" cy="12" r="9"/><path d="M10 8l6 4-6 4Z"/>"#,
        // Custom Feeds and other list views.
        "list" => {
            r#"<path d="M8 6h13"/><path d="M8 12h13"/><path d="M8 18h13"/><path d="M3 6h.01"/><path d="M3 12h.01"/><path d="M3 18h.01"/>"#
        }
        "post-collection" => {
            r#"<rect x="3" y="9" width="18" height="12" rx="2"/><path d="M5 6h14M8 3h8"/>"#
        }
        // Account collections (FEP-7aa9): a curated set, drawn as a star.
        "collection" => {
            r#"<path d="M12 2l2.9 6.3 6.9.8-5.1 4.7 1.4 6.8L12 18l-6 3.4 1.4-6.8L2.3 9.1l6.9-.8z"/>"#
        }
        // Mastodon's Material `format_quote` / `format_quote_off` glyphs. The
        // paths retain their native 960-unit coordinates. `format_quote` uses
        // only a 680×480 patch of that canvas, so give it a centred optical
        // scale to match the neighbouring Feather icons; `format_quote_off`'s
        // diagonal already occupies almost the full canvas.
        "quote" => {
            r#"<path fill="currentColor" stroke="none" transform="translate(-3.625 27) scale(.03125)" d="m228-240 92-160q-66 0-113-47t-47-113q0-66 47-113t113-47q66 0 113 47t47 113q0 23-5.5 42.5T458-480L320-240h-92Zm360 0 92-160q-66 0-113-47t-47-113q0-66 47-113t113-47q66 0 113 47t47 113q0 23-5.5 42.5T818-480L680-240h-92Z"/>"#
        }
        "quote-off" => {
            r#"<path fill="currentColor" stroke="none" transform="translate(0 24) scale(.025)" d="M791-56 425-422 320-240h-92l92-160q-66 0-113-47t-47-113q0-27 8.5-51t23.5-44L56-791l56-57 736 736-57 56Zm-55-281L520-553v-7q0-66 47-113t113-47q66 0 113 47t47 113q0 23-5.5 42.5T818-480l-82 143Z"/>"#
        }
        "delete" => {
            r#"<path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/><path d="M19 6l-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"/>"#
        }
        "refresh" => r#"<path d="M20 10a8 8 0 1 0 0 5M20 4v6h-6"/>"#,
        "columns" => {
            r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M10 4v16M16 4v16"/>"#
        }
        "home" => {
            r#"<path d="M3 11l9-8 9 8"/><path d="M5 10v10a1 1 0 0 0 1 1h4v-6h4v6h4a1 1 0 0 0 1-1V10"/>"#
        }
        "explore" => {
            r#"<circle cx="12" cy="12" r="10"/><path d="M16.2 7.8l-2.9 6.4-6.4 2.9 2.9-6.4z"/>"#
        }
        "activity" => r#"<path d="M22 12h-4l-3 9L9 3l-3 9H2"/>"#,
        // The Fediverse mark, drawn on the same grid as the navigation icons.
        "feeds" => {
            r#"<g stroke-width="1.55"><path d="M12 1.5v9M7.5 6h9M8.8 2.8l6.4 6.4m0-6.4-6.4 6.4M6 13v9m-4.5-4.5h9M2.8 14.3l6.4 6.4m0-6.4-6.4 6.4M18 13v9m-4.5-4.5h9M14.8 14.3l6.4 6.4m0-6.4-6.4 6.4"/></g>"#
        }
        "bell" => {
            r#"<path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9"/><path d="M13.7 21a2 2 0 0 1-3.4 0"/>"#
        }
        "search" => r#"<circle cx="11" cy="11" r="7"/><path d="M21 21l-4.3-4.3"/>"#,
        "compose" => {
            r#"<path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z"/>"#
        }
        "profile" => {
            r#"<circle cx="12" cy="8" r="4"/><path d="M4 21v-1a6 6 0 0 1 6-6h4a6 6 0 0 1 6 6v1"/>"#
        }
        "logout" => {
            r#"<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><path d="M16 17l5-5-5-5"/><path d="M21 12H9"/>"#
        }
        // The account-switcher affordance: two arrows swapping direction.
        "switch" => {
            r#"<path d="M7 4v13"/><path d="M4 7l3-3 3 3"/><path d="M17 20V7"/><path d="M20 17l-3 3-3-3"/>"#
        }
        "settings" => {
            r#"<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09a1.65 1.65 0 0 0-1.08-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09a1.65 1.65 0 0 0 1.51-1.08 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>"#
        }
        "shield" => r#"<path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10z"/>"#,
        // The locked-thread marker: a padlock.
        "lock" => {
            r#"<rect x="3" y="11" width="18" height="11" rx="2"/><path d="M7 11V7a5 5 0 0 1 10 0v4"/>"#
        }
        "menu" => r#"<path d="M3 6h18"/><path d="M3 12h18"/><path d="M3 18h18"/>"#,
        "download" => {
            r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="M7 10l5 5 5-5"/><path d="M12 15V3"/>"#
        }
        "upload" => {
            r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><path d="M17 8l-5-5-5 5"/><path d="M12 3v12"/>"#
        }
        "alert" => {
            r#"<path d="M10.3 3.9 1.8 18a2 2 0 0 0 1.7 3h17a2 2 0 0 0 1.7-3L13.7 3.9a2 2 0 0 0-3.4 0z"/><path d="M12 9v4"/><path d="M12 17h.01"/>"#
        }
        "poll" => {
            r#"<path d="M3 21h18"/><path d="M6 21V11"/><path d="M12 21V4"/><path d="M18 21v-6"/>"#
        }
        // Composer selector chrome: dropdown caret and selected check.
        "chevron" => r#"<path d="M6 9l6 6 6-6"/>"#,
        // The custom-emoji picker trigger.
        "emoji" => {
            r#"<circle cx="12" cy="12" r="10"/><path d="M8 14s1.5 2 4 2 4-2 4-2"/><path d="M9 9h.01"/><path d="M15 9h.01"/>"#
        }
        "check" => r#"<path d="M20 6L9 17l-5-5"/>"#,
        // The action bar's "…" overflow-menu trigger.
        "more" => {
            r#"<circle cx="5" cy="12" r="1.4"/><circle cx="12" cy="12" r="1.4"/><circle cx="19" cy="12" r="1.4"/>"#
        }
        // The pinned-post marker atop profiles: a thumbtack.
        "pin" => r#"<path d="M12 17v5"/><path d="M9 3h6l-1 6 3 3v2H7v-2l3-3z"/>"#,
        "copy" => {
            r#"<rect x="8" y="8" width="13" height="13" rx="2"/><path d="M15 5V4a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h1"/>"#
        }
        // A link post's external target: box with an out-arrow.
        "link" => {
            r#"<path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/><path d="M15 3h6v6"/><path d="M10 14L21 3"/>"#
        }
        // Event posts: the date box.
        "calendar" => {
            r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M16 2v4"/><path d="M8 2v4"/><path d="M3 10h18"/>"#
        }
        // The bot flag on automated accounts: a robot head.
        "bot" => {
            r#"<rect x="4" y="9" width="16" height="11" rx="2"/><path d="M12 5v4"/><circle cx="12" cy="4" r="1"/><path d="M9 13v2.5"/><path d="M15 13v2.5"/>"#
        }
        // Group actors: two heads, for the flag and the boost line.
        "group" => {
            r#"<circle cx="9" cy="8" r="3.5"/><path d="M2.5 20a6.5 6.5 0 0 1 13 0"/><circle cx="17.5" cy="9.5" r="2.5"/><path d="M14.5 15.5a5 5 0 0 1 7 4.5"/>"#
        }
        // Sandboxed Webxdc applications: a compact four-tile launcher.
        "apps" => {
            r#"<rect x="3" y="3" width="7" height="7" rx="1"/><rect x="14" y="3" width="7" height="7" rx="1"/><rect x="3" y="14" width="7" height="7" rx="1"/><rect x="14" y="14" width="7" height="7" rx="1"/>"#
        }
        // Quote-policy glyphs — a quotation-mark family, deliberately distinct
        // from the visibility set (no globe) so the two controls don't read
        // alike. "Anyone" is the canonical double quote mark; followers/nobody
        // hang a people / slash badge off the same quote-bubble base.
        "quote-any" => {
            r#"<path d="M5 4a2 2 0 0 0-2 2v5a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2v2a4 4 0 0 0 4-4V6a2 2 0 0 0-2-2z"/><path d="M16 4a2 2 0 0 0-2 2v5a2 2 0 0 0 2 2 1 1 0 0 1 1 1v1a2 2 0 0 1-2 2v2a4 4 0 0 0 4-4V6a2 2 0 0 0-2-2z"/>"#
        }
        "quote-followers" => {
            r#"<path d="M4 4a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2h1l2 3 2-3h1a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2z"/><circle cx="18" cy="8" r="3"/><path d="M13.5 20a4.5 4.5 0 0 1 9 0"/>"#
        }
        "quote-none" => {
            r#"<path d="M4 4a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2h1l2 3 2-3h1a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2z"/><circle cx="18" cy="15" r="4.5"/><path d="M15 12l6 6"/>"#
        }
        // Per-visibility glyphs for the composer's visibility selector.
        "vis-public" => {
            r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3a15 15 0 0 1 0 18 15 15 0 0 1 0-18z"/>"#
        }
        "vis-unlisted" => {
            r#"<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V7a4 4 0 0 1 7.5-2"/>"#
        }
        "vis-private" => {
            r#"<rect x="5" y="11" width="14" height="9" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/>"#
        }
        "vis-direct" => {
            r#"<rect x="3" y="5" width="18" height="14" rx="2"/><path d="M3 7l9 6 9-6"/>"#
        }
        "vis-local" => {
            r#"<path d="M4 9l8-5 8 5"/><path d="M6 9v11h12V9"/><path d="M10 20v-5h4v5"/>"#
        }
        // The full-account-archive request/download: a storage box.
        "archive" => {
            r#"<rect x="2" y="4" width="20" height="5" rx="1"/><path d="M4 9v9a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9"/><path d="M10 13h4"/>"#
        }
        // Keep the message inbox distinct from the direct audience envelope.
        "messages" => {
            r#"<path d="M3.8 17A9.5 9.5 0 1 1 7 20.2L2.5 21.5Z"/><path d="M8 12h.01M12 12h.01M16 12h.01" stroke-width="2.5"/>"#
        }
        // Composer text-format glyphs (P4): plain text is a serif "T",
        // markdown the classic "M↓" mark, HTML angle brackets with a slash.
        "fmt-plain" => r#"<path d="M5 5h14"/><path d="M12 5v14"/><path d="M9 19h6"/>"#,
        "fmt-markdown" => {
            r#"<path d="M3 18V6l4.5 5L12 6v12"/><path d="M18 6v9"/><path d="M15 12.5L18 16l3-3.5"/>"#
        }
        "fmt-html" => {
            r#"<path d="M8 6l-5.5 6L8 18"/><path d="M16 6l5.5 6L16 18"/><path d="M13.2 4l-2.4 16"/>"#
        }
        // A followed-hashtag marker: the classic number sign.
        "hashtag" => {
            r#"<path d="M4 9h16"/><path d="M4 15h16"/><path d="M10 3L8 21"/><path d="M16 3l-2 18"/>"#
        }
        _ => "",
    };
    Html::from_already_escaped(format!(
        r#"<svg class="icon" viewBox="0 0 24 24" aria-hidden="true">{path}</svg>"#,
    ))
}

/// A single status (or boost) as a timeline/thread card.
pub fn status_card(status: &Status, ctx: &Ctx) -> Html {
    status_article(status, ctx, false, true)
}

/// A read-only card: the same post representation as the feed (author, content,
/// content warning, media, poll) but without the interaction bar or reactions.
/// Used where a post is shown for reference rather than for interaction — the
/// admin trends review queue.
pub fn status_preview(status: &Status, ctx: &Ctx) -> Html {
    status_article(status, ctx, false, false)
}

/// A status as the focused post of its thread page: the same card plus
/// Mastodon's detail treatment — full timestamp, client application,
/// visibility / language / quote policy spelled out, and an engagement
/// summary (its counts become links once the lists exist).
pub fn status_detail(status: &Status, ctx: &Ctx) -> Html {
    status_article(status, ctx, true, true)
}

fn status_article(status: &Status, ctx: &Ctx, detail: bool, interactions: bool) -> Html {
    // A soft-deleted thread stub renders a dedicated muted tombstone — no
    // author block, no interaction bar, no media affordances — instead of
    // dressing the placeholder entity up as a real card. It keeps the article
    // id (anchor targets, tree indentation) and the author data attribute
    // (in-place moderation dimming), and skips the filter pass: the
    // placeholder content is server-authored, not the author's words.
    if status.deleted() {
        return html! {
            article.status.status--tombstone id=(format!("post-{}", status.id()))
                data-author-id=(status.account().id())
                data-author-domain=[status.account().remote_domain()] {
                p.status__tombstone {
                    (icon("deleted"))
                    span { (ctx.locale.text("status-tombstone")) }
                }
            }
        };
    }
    // A hide-filter match drops the card from the page entirely.
    let verdict = filter_verdict(status, ctx, detail);
    if verdict.hide {
        return html! {};
    }
    // The author/booster data attributes key the in-place moderation JS:
    // muting or blocking an account (or its server) from a status menu dims
    // every visible card it authored or boosted, with no page reload. On a
    // merged card the booster attributes go plural and carry no single
    // account, so muting one of several boosters dims that name instead of a
    // card whose post is legitimately in the feed.
    let boosters = status.boosters();
    if let Some(inner) = status.reblog() {
        html! {
            article.status id=(format!("post-{}", status.id())) data-kind="boost"
                data-author-id=(inner.account().id())
                data-author-domain=[inner.account().remote_domain()]
                data-booster-id=(if boosters.is_empty() {
                    status.account().id().to_owned()
                } else {
                    booster_ids(boosters)
                })
                data-booster-domain=[if boosters.is_empty() {
                    status.account().remote_domain().map(str::to_owned)
                } else {
                    booster_domains_attr(boosters)
                }] {
                // A Group's announce isn't a boost to the reader — it's the
                // post reaching the community's followers.
                @if status.account().video_channel() && inner.channel_attribution().iter().any(|channel| channel.id() == status.account().id()) {
                    p.status__boost {
                        (icon("video"))
                        (ctx.locale.text("status-published-on")) " "
                        a href=(status.account().profile_path()) { (status.account().name_markup()) }
                    }
                } @else if status.account().group() {
                    p.status__boost {
                        (icon("group"))
                        (ctx.locale.text("status-posted-in")) " "
                        a href=(status.account().profile_path()) { (status.account().name_markup()) }
                    }
                } @else if boosters.is_empty() {
                    p.status__boost {
                        (icon("boost"))
                        a href=(status.account().profile_path()) { (status.account().name_markup()) }
                        " " (ctx.locale.text("status-boosted"))
                    }
                } @else {
                    (booster_line(boosters, false, ctx.locale))
                }
                (group_attribution_banner(&inner, ctx.locale, Some(status.account().id())))
                (status_main(&inner, ctx, detail, &verdict, interactions))
            }
        }
    } else {
        html! {
            article.status id=(format!("post-{}", status.id()))
                data-author-id=(status.account().id())
                data-author-domain=[status.account().remote_domain()] {
                // The post itself won the card over the boosts of it that
                // shared this page, so the boosters ride along as a line
                // rather than as cards. No article-level booster attribute
                // here: this card belongs in the feed on its author's account.
                @if !boosters.is_empty() {
                    (booster_line(boosters, status.also_boosted(), ctx.locale))
                }
                (group_attribution_banner(status, ctx.locale, None))
                (tag_source_banner(status, ctx.locale))
                (status_main(status, ctx, detail, &verdict, interactions))
            }
        }
    }
}

/// A merged card's booster line: "Alice, Bob and 3 others boosted", or "also
/// boosted by …" when the card is the post itself. The whole sentence is
/// one translatable unit with the linked names interpolated, so a language
/// that puts the verb elsewhere can.
fn booster_line(boosters: &[Value], also: bool, locale: Locale) -> Html {
    let message = if also {
        "status-also-boosted-by"
    } else {
        "status-boosted-by-several"
    };
    html! {
        p.status__boost {
            (icon("boost"))
            // One span, so several names wrap as a sentence instead of each
            // becoming its own flex item on the line.
            span.status__boosters {
                (locale.markup(message, &[("names", booster_names(boosters, locale))]))
            }
        }
    }
}

/// The linked booster names, capped at [`collapse::split_boosters`]'s cut with
/// "and N others" standing in for the rest. Each name carries the moderation
/// data attributes so muting one booster dims that name alone.
fn booster_names(boosters: &[Value], locale: Locale) -> Html {
    let (named, others) = collapse::split_boosters(boosters);
    let rest = if others > 0 {
        let mut args = FluentArgs::new();
        args.set("count", i64::try_from(others).unwrap_or(i64::MAX));
        locale.text_with("status-boosters-and-others", &args)
    } else {
        String::new()
    };
    html! {
        @for (i, value) in named.iter().enumerate() {
            @let account = Account(value);
            @if i > 0 { ", " }
            a.status__booster href=(account.profile_path())
                data-booster-id=(account.id())
                data-booster-domain=[account.remote_domain()] {
                (account.name_markup())
            }
        }
        @if !rest.is_empty() { " " (rest) }
    }
}

/// A merged card's plural `data-booster-id`: the boosters' account ids,
/// space-separated (a whitespace-token attribute, matched with `~=`).
fn booster_ids(boosters: &[Value]) -> String {
    let mut out = String::new();
    for value in boosters {
        let account = Account(value);
        let id = account.id();
        if id.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(id);
    }
    out
}

/// [`booster_attr`] for the domains, which are absent on local accounts — so
/// an all-local booster list renders no attribute at all.
fn booster_domains_attr(boosters: &[Value]) -> Option<String> {
    let mut out = String::new();
    for value in boosters {
        let account = Account(value);
        let Some(domain) = account.remote_domain() else {
            continue;
        };
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(domain);
    }
    (!out.is_empty()).then_some(out)
}

/// Publication context from the shared status entity. A wrapper's own context
/// line is omitted here to avoid duplication; other channels/communities still
/// accompany the author's post, including through an ordinary person's boost.
pub(super) fn group_attribution_banner(
    status: &Status,
    locale: Locale,
    wrapper: Option<&str>,
) -> Html {
    let groups = status.group_attribution();
    let channels = status.channel_attribution();
    if groups.is_empty() && channels.is_empty() {
        return html! {};
    }
    html! {
        @for channel in channels.iter().filter(|channel| Some(channel.id()) != wrapper) {
            p.status__boost {
                (icon("video"))
                (locale.text("status-published-on")) " "
                a href=(channel.profile_path()) { (channel.name_markup()) }
            }
        }
        @for group in groups.iter().filter(|group| Some(group.id()) != wrapper) {
            p.status__boost {
                (icon("group"))
                (locale.text("status-posted-in")) " "
                a href=(group.profile_path()) { (group.name_markup()) }
            }
        }
    }
}

/// The "In your feed because you follow #tag" banner shown above a home-timeline
/// post that arrived via a followed hashtag. Each named tag links to its
/// local timeline so the reader can jump straight to it. Renders nothing unless
/// `pages::annotate_tag_sources` flagged the entity — so it is home-only and
/// never appears on a post the viewer would see anyway.
fn tag_source_banner(status: &Status, locale: Locale) -> Html {
    let names = status.tag_source();
    if names.is_empty() {
        return html! {};
    }
    html! {
        p.status__tag-source {
            (icon("hashtag"))
            span {
                (locale.text("status-followed-tag-source")) " "
                @for (i, name) in names.iter().enumerate() {
                    @if i > 0 { ", " }
                    a.status__tag-source-link href=(format!("/tags/{name}")) { "#" (name) }
                }
            }
        }
    }
}

fn status_main(
    status: &Status,
    ctx: &Ctx,
    detail: bool,
    verdict: &FilterVerdict,
    interactions: bool,
) -> Html {
    let account = status.account();
    let mut profile_args = FluentArgs::new();
    profile_args.set("account", account.display_acct());
    let profile_label = ctx.locale.text_with("status-view-profile", &profile_args);
    // A warn-filter match keeps the author line and action bar but collapses
    // everything the post says behind the "Filtered" bar, like Mastodon.
    let body = status_body(status, ctx, detail, verdict);
    let body = if verdict.warn.is_empty() {
        body
    } else {
        filter_bar(&verdict.warn, &body, ctx.locale)
    };
    html! {
        header.status__head {
            a.status__avatar href=(account.profile_path()) aria-label=(profile_label) {
                img src=(account.avatar()) alt="" data-avatar-id=(account.id()) width="48" height="48" loading="lazy";
            }
            div.status__author {
                a.status__name href=(account.profile_path()) { (account.name_markup()) }
                span.status__handle {
                    a.status__acct href=(account.profile_path()) { (account.handle_prefix()) (account.display_acct()) }
                    @if account.video_channel() {
                        span.status__flag title=(ctx.locale.text("profile-video-channel")) { (icon("video")) }
                    } @else if account.group() {
                        span.status__flag title=(ctx.locale.text("status-account-group")) { (icon("group")) }
                    }
                    @if account.bot() {
                        span.status__flag title=(ctx.locale.text("status-account-bot")) { (icon("bot")) }
                    }
                    @if account.locked() {
                        span.status__flag title=(ctx.locale.text("status-account-locked")) { (icon("vis-private")) }
                    }
                }
                @if matches!(status.visibility(), "private" | "direct" | "local") {
                    span.status__audience {
                        (visibility_label(status.visibility(), ctx.locale).unwrap_or_default())
                    }
                }
            }
            div.status__meta {
                // The compact metadata chips stay off the detail view, where
                // the meta row below the content covers them. The language
                // chip is detail-only: on a closed card it's noise.
                @if !detail {
                    @if let Some(edited) = status.edited_at() {
                        @let mut args = FluentArgs::new();
                        // A tooltip, so it carries the dual reading in full.
                        @let date = ctx.clock.tooltip_iso(edited);
                        @let () = args.set("date", date.as_str());
                        a.status__edited href=(format!("{}/history", status.permalink()))
                            title=(ctx.locale.text_with("status-edited-at", &args)) {
                            (ctx.locale.text("status-edited"))
                        }
                    }
                    @if let Some((glyph, _)) = visibility_meta(status.visibility()) {
                        span.status__vis
                            title=[visibility_label(status.visibility(), ctx.locale)] {
                            (icon(glyph))
                        }
                    }
                }
                // The tooltip belongs on the `<time>`, not the anchor: `app.js`
                // rewrites the element's body to a live relative label, and an
                // inner element with no `title` of its own would shadow the
                // anchor's on hover (G6).
                a.status__time href=(status.permalink_anchored()) {
                    (ctx.clock.element_relative_iso(
                        status.created_at(),
                        &relative_time(status.created_at(), ctx.locale),
                    ))
                }
            }
        }
        (body)
        @if detail {
            (detail_meta(status, ctx))
        }
        // A read-only preview (admin trends review) shows the post but not the
        // interaction bar or reactions.
        @if interactions {
            (action_row(status, ctx))
            (reactions_row(status, ctx))
        }
    }
}

/// Everything a warn filter collapses: the reply context and the post's
/// title, content, quote, poll, media, external link and preview card.
/// Keep automatic direction on text, so missing/wrong language metadata does
/// not prevent RTL rendering or reverse the card header and actions.
fn status_body(status: &Status, ctx: &Ctx, detail: bool, verdict: &FilterVerdict) -> Html {
    html! {
        // reply_context renders for a locally-resolved parent *and* for an
        // unfetched one (URI only); it returns nothing when the post isn't a
        // reply, so it needs no guard here.
        (reply_context(status, ctx.locale))
        @if status.spoiler_text().is_empty() {
            (event_box(status, ctx))
            // The title heading and external-link pill are folded into `content`
            // by the entity serializer (so stock Mastodon clients see them too),
            // so the card renders them straight out of the content markup.
            div.status__content dir="auto" lang=[status.rendered_language()] {
                (status.content_with_players(ctx))
            }
            (post_place(status, ctx.locale))
            (quote_section(status, ctx, detail))
            @if status.poll().is_some() {
                (poll_view(status, ctx))
            }
            (music_metadata(status, ctx))
            (media_section(status, ctx, &verdict.blur))
            (music_actions(status, ctx))
            (webxdc_invitation_card(ctx.locale, status.0.get("webxdc_invitation")))
            (preview_card(ctx.locale, status))
        } @else {
            // A content warning is a single gate over the whole post: its text,
            // poll and media all live inside one toggle, so a sensitive post
            // never shows a second, separate media spoiler.
            details.status__cw open[ctx.prefs.expand_spoilers] {
                summary dir="auto" lang=[status.rendered_language()] { (status.spoiler_markup()) }
                (event_box(status, ctx))
                // Title/link folded into `content` (see the non-CW branch).
                div.status__content dir="auto" lang=[status.rendered_language()] {
                    (status.content_with_players(ctx))
                }
                (post_place(status, ctx.locale))
                @if status.poll().is_some() {
                    (poll_view(status, ctx))
                }
                (music_metadata(status, ctx))
                (blur_gated_gallery(status, ctx, &verdict.blur))
                (music_actions(status, ctx))
                (webxdc_invitation_card(ctx.locale, status.0.get("webxdc_invitation")))
                (preview_card(ctx.locale, status))
            }
            (quote_section(status, ctx, detail))
        }
        (translation_note(status, ctx))
    }
}

/// The Translate control / translation attribution under a post's body.
/// A translated entity (the thread page's `?translate=1` render) shows its
/// attribution with a Show-original link. Any other eligible post gets the
/// Translate control: a POST form whose no-JS submit redirects to the
/// translated permalink, and whose JS enhancement (`bindTranslateForms`)
/// swaps the translation in place.
fn translation_note(status: &Status, ctx: &Ctx) -> Html {
    if let Some(translation) = status.translation() {
        let provider = translation
            .get("provider")
            .and_then(Value::as_str)
            .map_or_else(
                || ctx.locale.text("status-translation-service"),
                str::to_owned,
            );
        let source = translation
            .get("detected_source_language")
            .and_then(Value::as_str)
            .map(language_label);
        let mut args = FluentArgs::new();
        args.set("provider", provider.as_str());
        if let Some(language) = source.as_deref() {
            args.set("language", language);
        }
        return html! {
            p.status__translation {
                (ctx.locale.text_with(
                    if source.is_some() { "status-translated-from" } else { "status-translated" },
                    &args))
                " · "
                a href=(status.permalink_anchored()) { (ctx.locale.text("status-show-original")) }
            }
        };
    }
    let (Some(csrf), Some(target), Some(languages)) = (
        ctx.csrf,
        ctx.prefs.translate_to.as_deref(),
        ctx.prefs.translate_languages.as_ref(),
    ) else {
        return html! {};
    };
    // `content` is the folded form, so a title-only Page still counts as
    // having text. Only the target language matters: a post's declared
    // language can be wrong, including when it matches the viewer's.
    let eligible = matches!(status.visibility(), "public" | "unlisted")
        && !status.content_html().is_empty()
        && crate::translation::permitted_target(languages, target).is_some();
    if !eligible {
        return html! {};
    }
    html! {
        // A div, not a p: a <form> may not sit inside a paragraph, and the
        // browser parser would hoist it out — detaching it from the
        // container the JS enhancement anchors its state to.
        div.status__translation {
            form.translate-form method="post"
                action=(format!("/web/statuses/{}/translate", status.id()))
                data-translate
                data-i18n-translating=(ctx.locale.text("status-translating"))
                data-i18n-failed=(ctx.locale.text("status-translation-failed"))
                data-i18n-network-failed=(ctx.locale.text("status-translation-network-failed"))
                data-i18n-translated=(ctx.locale.text("status-translated-fallback"))
                data-i18n-show-original=(ctx.locale.text("status-show-original")) {
                input type="hidden" name="csrf" value=(csrf);
                button.status__translation-link type="submit" {
                    (ctx.locale.text("status-translate"))
                }
            }
        }
    }
}

/// The primary language subtag (`pt-BR` → `pt`), for deciding whether a post
/// is already in the viewer's target language.
fn primary_language(tag: &str) -> &str {
    tag.split(['-', '_']).next().unwrap_or(tag)
}

/// A language code's display label ("Deutsch (German)"), falling back to the
/// raw code outside the inventory.
pub fn language_label(code: &str) -> String {
    languages::find(code).map_or_else(
        || {
            languages::find(primary_language(code)).map_or_else(
                || code.to_owned(),
                |language| format!("{} ({code})", language.label()),
            )
        },
        Language::label,
    )
}

fn post_place(status: &Status, locale: Locale) -> Html {
    let place = &status.0["place"];
    let mut parts: Vec<&str> = Vec::new();
    for key in ["name", "locality", "region", "country"] {
        if let Some(value) = place[key].as_str().filter(|s| !s.is_empty())
            && !parts.iter().any(|s| s.eq_ignore_ascii_case(value))
        {
            parts.push(value);
        }
    }
    html! {
        @if !parts.is_empty() {
            p.status__place {
                (icon("map-pin"))
                span.visually-hidden { (locale.text("status-place")) " " }
                bdi dir="auto" { (parts.join(", ")) }
            }
        }
    }
}

/// The venue line of an event: the `Place` name followed by whatever of the
/// structured `PostalAddress` the origin sent, in reading order.
///
/// Assembled rather than rendered field-by-field because the components are
/// individually meaningless — a bare "Osrednjeslovenska" on its own line is
/// noise, while "Community Hall, Trg 1, Ljubljana, 1000, Slovenia" is an
/// address someone can act on. Any subset may be missing, so the join has to
/// tolerate holes rather than assume a fixed shape.
fn event_venue(event: &Value) -> Option<String> {
    let part = |key: &str| {
        event
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let parts: Vec<&str> = [
        "location",
        "location_street",
        "location_locality",
        "location_region",
        "location_postal_code",
        "location_country",
    ]
    .iter()
    .filter_map(|key| part(key))
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// The typed event facts (`Event` posts, E1 the rest): when, where, how to
/// attend, and whether it still happens. Dates render in the event's own
/// timezone only as text — the instants are shown as absolute UTC-offset times
/// like the rest of the UI.
///
/// Every fact is optional, and an absent one is simply not shown: a lean
/// dialect that sends `name` + `startTime` must render as a clean two-line box,
/// not as a grid of "unknown"s.
#[allow(
    clippy::too_many_lines,
    reason = "one linear list of independent optional facts; splitting scatters the box"
)]
fn event_box(status: &Status, ctx: &Ctx) -> Html {
    let (clock, locale) = (&ctx.clock, ctx.locale);
    let Some(event) = status.event() else {
        return html! {};
    };
    let field = |key: &str| {
        event
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let count = |key: &str| event.get(key).and_then(Value::as_i64);
    let cancelled = field("status") == Some("CANCELLED");
    let tentative = field("status") == Some("TENTATIVE");
    let online = event.get("is_online").and_then(Value::as_bool) == Some(true);
    let venue = event_venue(event);
    let capacity = count("max_attendees");
    let attending = count("participants_count");
    html! {
        div.status__event {
            (icon("calendar"))
            div.status__event-facts {
                @if let Some(start) = field("start_time") {
                    span {
                        (clock.element_absolute_iso(start))
                        @if let Some(end) = field("end_time") {
                            " – " (clock.element_absolute_iso(end))
                        }
                    }
                }
                // The event's own zone is the *venue's*, and the readings above
                // are the *viewer's* — so it gets its own labelled line. Left
                // as a bare parenthetical it reads as if it qualified the times
                // beside it, which is exactly backwards.
                @if let Some(venue_zone) = field("timezone") {
                    @let mut args = FluentArgs::new();
                    @let () = args.set("zone", venue_zone);
                    span.status__event-zone {
                        (locale.text_with("status-event-venue-zone", &args))
                    }
                }
                @if online {
                    span { (locale.text("status-event-online")) }
                }
                @if let Some(venue) = venue {
                    // The Place's own id is a real page on the origin (a venue
                    // several events share), so the address links out when we
                    // have one and stays plain text when we don't.
                    @if let Some(url) = field("location_url") {
                        span {
                            a href=(url) target="_blank" rel="noopener noreferrer" {
                                span lang=[status.rendered_language()] { (venue) }
                            }
                        }
                    } @else {
                        span lang=[status.rendered_language()] { (venue) }
                    }
                }
                // Attendance: whichever of the count/capacity pair the origin
                // sent. "12 attending", "12 of 40 attending", or "40 places" —
                // never a bare "of 40", which reads as a missing number.
                @if attending.is_some() || capacity.is_some() {
                    @let mut args = FluentArgs::new();
                    @let () = args.set("count", attending.unwrap_or_default());
                    @let () = args.set("capacity", capacity.unwrap_or_default());
                    span.status__event-attendance {
                        @match (attending, capacity) {
                            (Some(_), Some(_)) => {
                                (locale.text_with("status-event-attending-of", &args))
                            }
                            (Some(_), None) => {
                                (locale.text_with("status-event-attending", &args))
                            }
                            _ => (locale.text_with("status-event-capacity", &args)),
                        }
                    }
                }
                // A category is an open vocabulary from the origin (Mobilizon's
                // `MEETING`, `SPORTS`, …) — shown, never acted on.
                @if let Some(category) = field("category") {
                    span.status__event-category lang=[status.rendered_language()] { (category) }
                }
                @if cancelled {
                    span.status__event-cancelled { (locale.text("status-event-cancelled")) }
                } @else if tentative {
                    span { (locale.text("status-event-tentative")) }
                }
                (rsvp_cluster(status, event, ctx))
            }
        }
    }
}

/// The RSVP cluster (E2): what the viewer can do about attending.
///
/// Deliberately not an `action_form` toggle. An RSVP is a negotiation, so the
/// button has more than two states and most of them are *statements* rather than
/// controls:
///
/// * no viewer — nothing at all (a control that only leads to a login prompt is
///   noise on every event on the timeline);
/// * `external` — a link out to the origin's own ticketing, since there is no
///   activity we could send;
/// * `pending` — "awaiting approval" plus a way to withdraw. It may stay here
///   forever: a `restricted` event waits on a human, and a full one gets no reply
///   at all. So this reads as a state, never as a spinner;
/// * `accepted` — "going", with a cancel;
/// * `rejected` / `invite`-only / `full` / cancelled — a plain sentence and no
///   button, because each sends the viewer somewhere different and a single
///   greyed-out control would say none of it.
pub(crate) fn rsvp_cluster(status: &Status, event: &Value, ctx: &Ctx) -> Html {
    let Some(csrf) = ctx.csrf else {
        return html! {};
    };
    let text = |key: &str| {
        event
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let state = text("participation");
    let can = event.get("can_participate").and_then(Value::as_bool) == Some(true);
    let refusal = text("participation_refusal");
    let post = |verb: &str, label: &str| -> Html {
        let path = format!("/web/statuses/{}/{verb}", status.id());
        html! {
            form.action-form method="post" action=(path) {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="return_to" value=(ctx.return_to);
                button.action.action__btn type="submit" { (ctx.locale.text(label)) }
            }
        }
    };
    let base = format!("/web/statuses/{}", status.id());
    html! {
        div.status__event-rsvp data-rsvp=(base)
            data-rsvp-failed=(ctx.locale.text("status-event-rsvp-failed"))
            data-rsvp-network-failed=(ctx.locale.text("status-event-rsvp-network-failed")) {
            @match state {
                Some("accepted") => {
                    span.status__event-going role="status" { (ctx.locale.text("status-event-going")) }
                    (post("unparticipate", "status-event-cancel-rsvp"))
                }
                Some("pending") => {
                    span.status__event-pending role="status" { (ctx.locale.text("status-event-pending")) }
                    (post("unparticipate", "status-event-withdraw-rsvp"))
                }
                Some("rejected") => {
                    span.status__event-refused role="status" { (ctx.locale.text("status-event-refused")) }
                }
                // An invitation we haven't acted on: the button is the point.
                Some("invited") => {
                    span.status__event-invited role="status" { (ctx.locale.text("status-event-invited")) }
                    (post("participate", "status-event-rsvp"))
                }
                _ => {
                    @if refusal == Some("external") {
                        @if let Some(url) = text("external_participation_url") {
                            a.action.action__btn href=(url)
                                target="_blank" rel="noopener noreferrer" {
                                (ctx.locale.text("status-event-rsvp-external"))
                            }
                        }
                    } @else if let Some(reason) = refusal {
                        span.status__event-closed role="status" {
                            (ctx.locale.text(match reason {
                                "invite_only" => "status-event-invite-only",
                                "full" => "status-event-full",
                                "cancelled" => "status-event-cancelled",
                                _ => "status-event-closed",
                            }))
                        }
                    } @else if can {
                        (post("participate", "status-event-rsvp"))
                    }
                }
            }
        }
    }
}

/// The organizer's attendee panel for an event we host (E3).
///
/// Pending requests come first and carry the approve/reject buttons: they are the
/// only rows that need a decision, and burying them under a long "going" list is
/// how an approval queue silently stops being worked. A request's message to the
/// organizer is shown beside it — it is usually the whole basis for the decision.
pub fn event_attendees(
    status_id: i64,
    entries: &[(plamenu_db::status_participation::Participation, Value)],
    cancelled: bool,
    csrf: &str,
    locale: Locale,
) -> Html {
    use plamenu_db::status_participation::State;
    let mut ordered: Vec<&(plamenu_db::status_participation::Participation, Value)> =
        entries.iter().collect();
    ordered.sort_by_key(|(row, _)| match row.state {
        State::Pending => 0,
        State::Accepted => 1,
        State::Invited => 2,
        State::Rejected => 3,
    });
    let going = entries
        .iter()
        .filter(|(row, _)| row.state.is_attending())
        .count();
    let mut count_args = FluentArgs::new();
    count_args.set("count", going);
    html! {
        section.event-attendees {
            h2 { (locale.text("event-attendees-heading")) }
            // Cancelling lives with the attendee list, beside the people it
            // affects, rather than in the edit form full of address fields.
            @if !cancelled {
                form.action-form.event-attendees__cancel method="post"
                    action=(format!("/web/statuses/{status_id}/cancel-event")) {
                    input type="hidden" name="csrf" value=(csrf);
                    input type="hidden" name="return_to"
                        value=(format!("/web/statuses/{status_id}"));
                    button.action.action__btn.is-danger type="submit" {
                        (locale.text("event-cancel"))
                    }
                    span.compose__hint { (locale.text("event-cancel-hint")) }
                }
            } @else {
                p.status__event-cancelled { (locale.text("status-event-cancelled")) }
            }
            p.event-attendees__summary {
                (locale.text_with("status-event-attending", &count_args))
            }
            ul.event-attendees__list {
                @for (row, account) in ordered {
                    li.event-attendees__row {
                        // The canonical account row: it uses `profile_path()`, so a
                        // remote GROUP attendee links to `/!name@host` rather than
                        // `/@name@host`, and `name_markup()` renders custom emoji in
                        // a display name instead of leaving `:shortcode:` visible.
                        (account_card(&Account(account)))
                        span.event-attendees__state {
                            (locale.text(match row.state {
                                State::Pending => "event-attendee-pending",
                                State::Accepted => "event-attendee-going",
                                State::Rejected => "event-attendee-rejected",
                                State::Invited => "event-attendee-invited",
                            }))
                        }
                        @if let Some(message) = row.message.as_deref() {
                            p.event-attendees__message { (message) }
                        }
                        @if row.state == State::Pending {
                            span.event-attendees__actions {
                                (attendee_verdict_form(
                                    status_id, row.account_id, true, csrf, locale))
                                (attendee_verdict_form(
                                    status_id, row.account_id, false, csrf, locale))
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One approve/reject button in the attendee panel.
fn attendee_verdict_form(
    status_id: i64,
    account_id: i64,
    approve: bool,
    csrf: &str,
    locale: Locale,
) -> Html {
    let verb = if approve { "approve" } else { "reject" };
    let path = format!("/web/statuses/{status_id}/participants/{account_id}/{verb}");
    html! {
        form.action-form method="post" action=(path) {
            input type="hidden" name="csrf" value=(csrf);
            input type="hidden" name="return_to" value=(format!("/web/statuses/{status_id}"));
            button.action.action__btn type="submit" {
                (locale.text(if approve {
                    "event-attendee-approve"
                } else {
                    "event-attendee-reject"
                }))
            }
        }
    }
}

/// The "Replying to …" context line: names the reply target when it can be
/// read off the entity, and always links into the parent thread through the
/// `/web/statuses/{id}` resolver (the parent's handle isn't in this entity).
fn reply_context(status: &Status, locale: Locale) -> Html {
    if let Some(parent) = status.in_reply_to_id() {
        // The parent is not on this page, so the card carries a look at it
        // who *and* what, in the slot that otherwise says only who.
        if let Some(peek) = status.reply_peek() {
            return reply_peek(parent, peek, locale);
        }
        let account = status.reply_to_acct();
        let mut args = FluentArgs::new();
        if let Some(account) = account {
            args.set("account", plamenu_ap::acct::display_acct(account));
        }
        return html! {
            p.status__reply-to {
                (icon("reply"))
                a href=(format!("/web/statuses/{parent}")) {
                    (locale.text_with(
                        if account.is_some() { "status-replying-to" } else { "status-replying-earlier" },
                        &args))
                }
            }
        };
    }
    // Parent never fetched (e.g. its host black-holed our pull): we still know
    // its AP URI, so show the post as a reply and link out to the original
    // rather than rendering it as a standalone post.
    if let Some(uri) = status.in_reply_to_uri() {
        let mut args = FluentArgs::new();
        args.set("host", uri_host(uri));
        return html! {
            p.status__reply-to.status__reply-to--unfetched {
                (icon("reply"))
                a href=(uri) target="_blank" rel="noopener noreferrer"
                    title=(locale.text("status-parent-unavailable-title")) {
                    (locale.text_with("status-replying-host", &args))
                }
            }
        };
    }
    html! {}
}

/// The reply-context line for a parent that is off the page: the parent's
/// author and the first line of what they said, as one link into the thread.
/// Deliberately not a card — it is the same slot the "Replying to …"
/// line occupies, carrying more of the answer to "replying to *what*".
///
/// The excerpt is plain text extracted from the parent's already-sanitised
/// content, so it goes through the plain-text emoji renderer (which escapes it
/// before swapping known shortcodes for images).
fn reply_peek(parent: &str, peek: &Value, locale: Locale) -> Html {
    let field = |key: &str| peek.get(key).and_then(Value::as_str).unwrap_or_default();
    let acct = plamenu_ap::acct::display_acct(field("acct"));
    let emojis: &[Value] = peek
        .get("emojis")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let mut args = FluentArgs::new();
    // The handle, not the display name: the tooltip is the same sentence the
    // plain reply line shows, and that one names the account.
    args.set("account", format!("@{acct}"));
    html! {
        a.status__reply-peek href=(format!("/web/statuses/{parent}"))
            title=(locale.text_with("status-replying-to", &args)) {
            (icon("reply"))
            @if !field("avatar").is_empty() {
                img.status__reply-peek-avatar src=(field("avatar")) alt="" data-avatar-id=(field("account_id")) loading="lazy";
            }
            span.status__reply-peek-author { (emojify_text(field("name"), emojis)) }
            span.status__reply-peek-handle { "@" (acct) }
            span.status__reply-peek-text { (emojify_text(field("excerpt"), emojis)) }
        }
    }
}

/// The bare host of an absolute URI (`https://aussie.zone/comment/1` →
/// `aussie.zone`), for human-readable "on {host}" labels. Falls back to the
/// whole string if it isn't a scheme-prefixed URL.
fn uri_host(uri: &str) -> &str {
    uri.split_once("://")
        .map_or(uri, |(_, rest)| rest.split('/').next().unwrap_or(rest))
}

/// A post-shaped placeholder standing in for a reply's parent we could not
/// fetch. Rendered above the focus in the thread view (where there are no
/// ancestors to show) so the reader sees the post is a reply and can open the
/// original on its home server.
pub fn unfetched_parent_card(uri: &str, locale: Locale) -> Html {
    let mut args = FluentArgs::new();
    args.set("host", uri_host(uri));
    html! {
        article.status.status--placeholder.unfetched-parent {
            p.unfetched-parent__notice {
                (icon("reply"))
                span { (locale.text_with("status-parent-unavailable", &args)) }
            }
            a.unfetched-parent__link href=(uri) target="_blank" rel="noopener noreferrer" {
                (icon("link")) (locale.text("status-open-original-post"))
            }
        }
    }
}

/// The detail view's metadata row: full timestamp, edit time, compact
/// visibility / language / quote-policy chips (labels in their titles), and
/// the client application. The engagement counts live on the action bar and
/// their lists behind the overflow menu, so no stats line here.
fn detail_meta(status: &Status, ctx: &Ctx) -> Html {
    html! {
        div.status__detail-meta {
            span { (ctx.clock.element_absolute_iso(status.created_at())) }
            @if let Some(edited) = status.edited_at() {
                @let mut args = FluentArgs::new();
                @let date = ctx.clock.stamp_iso(edited);
                @let () = args.set("date", date.as_str());
                a.status__detail-edited href=(format!("{}/history", status.permalink())) {
                    (ctx.locale.text_with("status-edited-at", &args))
                }
            }
            @if let Some((glyph, _)) = visibility_meta(status.visibility()) {
                span.status__vis.status__detail-icon data-detail-icon=(glyph)
                    title=[visibility_label(status.visibility(), ctx.locale)] {
                    (icon(glyph))
                }
            }
            @if let Some(code) = status.language() {
                span.status__lang
                    title=(languages::find(code).map_or_else(|| code.to_owned(), Language::label)) {
                    (code)
                }
            }
            @if let Some((glyph, policy)) = status.quote_policy_meta() {
                span.status__vis.status__detail-icon data-detail-icon=(glyph)
                    title=(policy) { (icon(glyph)) }
            }
            // The source object's kind, when it wasn't a plain post:
            // an Article from a blog, a Video from PeerTube, an Event.
            @if let Some(kind) = status.object_type() {
                span { (kind) }
            }
            @if let Some(app) = status.application_name() {
                span { (app) }
            }
        }
    }
}

/// The quote attachment in all its states: an embedded card when the quoted
/// status is present, a link through the status resolver for the shallow
/// (nesting-capped) shape, and an explanatory placeholder for unavailable /
/// deleted / revoked states. Pending quotes use the same card as accepted ones.
fn quote_section(status: &Status, ctx: &Ctx, detail: bool) -> Html {
    let Some(state) = status.quote_state() else {
        return html! {};
    };
    if let Some(quoted) = status.quote() {
        // The quoted post is filtered on its own `filtered` results, like
        // Mastodon's QuotedStatus: hide swaps in a placeholder, warn
        // collapses the embedded card behind the bar.
        let verdict = filter_verdict(&quoted, ctx, detail);
        if verdict.hide {
            return html! {
                div.quote-card.quote-card--placeholder {
                    (ctx.locale.text("status-filtered-hidden"))
                }
            };
        }
        if !verdict.warn.is_empty() {
            return filter_bar(
                &verdict.warn,
                &quote_card(&quoted, ctx, &verdict.blur),
                ctx.locale,
            );
        }
        return quote_card(&quoted, ctx, &verdict.blur);
    }
    if state == "accepted"
        && let Some(id) = status.quoted_status_id()
    {
        return html! {
            div.quote-card.quote-card--placeholder {
                a href=(format!("/web/statuses/{id}")) {
                    (ctx.locale.text("status-view-quoted"))
                }
            }
        };
    }
    let message = match state {
        "pending" => "status-quote-pending",
        "deleted" => "status-quote-deleted",
        "revoked" | "rejected" => "status-quote-removed",
        _ => "status-quote-unavailable",
    };
    html! {
        div.quote-card.quote-card--placeholder { (ctx.locale.text(message)) }
    }
}

/// A compact card for a quoted status, embedded inside the quoting one. Its
/// media is part of the quotation's context, and follows the same sensitive /
/// filtered-media preferences as a top-level status.
fn quote_card(quoted: &Status, ctx: &Ctx, blur: &[String]) -> Html {
    cited_status_card_with(
        quoted,
        ctx.link_mode(),
        &html! {
            @if quoted.spoiler_text().is_empty() || ctx.prefs.expand_spoilers {
                (post_place(quoted, ctx.locale))
            }
            (media_section(quoted, ctx, blur))
        },
        Some(ctx),
    )
}

/// The compact embedded-status card itself — the quote attachment and the
/// announcement's cited statuses (`status_ids`) share this rendering.
pub(crate) fn cited_status_card(status: &Status, mode: LinkMode) -> Html {
    cited_status_card_with(status, mode, &html! {}, None)
}

/// Shared cited-status shell. Quote cards pass their media as the tail while
/// announcement citations retain their existing text-only compact form.
fn cited_status_card_with(status: &Status, mode: LinkMode, tail: &Html, ctx: Option<&Ctx>) -> Html {
    let account = status.account();
    html! {
        div.quote-card {
            a.quote-card__head href=(status.permalink_anchored()) {
                img.quote-card__avatar src=(account.avatar()) alt="" data-avatar-id=(account.id()) width="20" height="20" loading="lazy";
                span.quote-card__name { (account.name_markup()) }
                span.quote-card__acct { (account.handle_prefix()) (account.display_acct()) }
                @if let Some(ctx) = ctx && matches!(status.visibility(), "private" | "direct" | "local") {
                    span.status__audience { (visibility_label(status.visibility(), ctx.locale).unwrap_or_default()) }
                }
            }
            div.status__content dir="auto" lang=[status.rendered_language()] {
                @if let Some(ctx) = ctx { (status.content_with_players(ctx)) }
                @else { (status.content_markup(mode)) }
            }
            (tail)
        }
    }
}

/// The link preview card: the entity's `card` — built and API-shipped
/// since the link-preview milestone — as Mastodon's compact layout under the
/// content: thumbnail, provider, title, description, the whole card one
/// external link. The entity builder only attaches cards to statuses without
/// media or quotes, so no gating is needed here.
fn preview_card(locale: crate::web::i18n::Locale, status: &Status) -> Html {
    if let Some(card) = status.card() {
        if status
            .0
            .get("webxdc_invitation")
            .and_then(|v| v.get("url"))
            .and_then(Value::as_str)
            .is_some_and(|url| card.get("url").and_then(Value::as_str) == Some(url))
        {
            return html! {};
        }
        link_card(locale, card)
    } else {
        html! {}
    }
}

/// One `PreviewCard` entity as a link card — the status preview card and the
/// Explore News tab share this rendering.
pub fn link_card(locale: crate::web::i18n::Locale, card: &Value) -> Html {
    let field = |key: &str| card.get(key).and_then(Value::as_str).unwrap_or_default();
    let url = field("url");
    if url.is_empty() {
        return html! {};
    }
    let image = Some(field("image")).filter(|s| !s.is_empty());
    let title = Some(field("title"))
        .filter(|s| !s.is_empty())
        .unwrap_or(url);
    let host = url
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or_default();
    let provider = Some(field("provider_name"))
        .filter(|s| !s.is_empty())
        .unwrap_or(host);
    // Video and photo cards get Mastodon's large layout: the thumbnail full
    // width on top instead of a side strip.
    let large = image.is_some() && matches!(field("type"), "video" | "photo");
    html! {
        a.preview-card.preview-card--large[large] href=(url) target="_blank" rel="nofollow noopener noreferrer" {
            @if let Some(image) = image {
                img.preview-card__image src=(image) alt=(field("image_description")) loading="lazy";
            }
            span.preview-card__body {
                @if !provider.is_empty() {
                    span.preview-card__provider { (provider) }
                }
                span.preview-card__title { (title) }
                @if !field("description").is_empty() {
                    span.preview-card__desc { (field("description")) }
                }
                @if !field("author_name").is_empty() {
                    span.preview-card__author { (locale.text("ui-view-by")) " " (field("author_name")) }
                }
            }
        }
    }
}

/// An attachment's preview dimensions, preferring the `small` (thumbnail) style
/// and falling back to the `original` — used to size the `<img>`/`<video>` so
/// the layout doesn't shift when the media loads.
fn preview_dimensions(item: &Value) -> (Option<i64>, Option<i64>) {
    let meta = item.get("meta");
    let style = |key: &str| meta.and_then(|m| m.get(key));
    let dim = |key: &str| {
        style("small")
            .and_then(|s| s.get(key))
            .or_else(|| style("original").and_then(|s| s.get(key)))
            .and_then(Value::as_i64)
    };
    (dim("width"), dim("height"))
}

/// The media gallery, gated behind a standalone toggle when a blur filter
/// matched or when the viewer's reading preference (or the post's sensitive
/// flag) calls for it. Used only where there is no content warning — a CW
/// already covers the media itself.
pub(super) fn media_section(status: &Status, ctx: &Ctx, blur: &[String]) -> Html {
    if gallery_media(status).is_empty() {
        return html! {};
    }
    if !blur.is_empty() {
        return blur_gated_gallery(status, ctx, blur);
    }
    gate_sensitive_media(status, ctx, media_gallery(status, ctx))
}

pub(super) fn embedded_video(
    status: &Status,
    ctx: &Ctx,
    autoplay: bool,
    room: Option<&str>,
) -> Html {
    let player = media_markup(
        status.media(),
        ctx,
        status.rendered_language(),
        Some(status.id()),
        MediaLayout::Player,
    );
    let gallery = gate_sensitive_media(status, ctx, player);
    let warning = status.spoiler_text();
    let start = autoplay && !status.sensitive() && warning.is_empty();
    html! {
        div.video-embed data-embed-autoplay[start] {
            @if warning.is_empty() {
                (gallery)
            } @else {
                details { summary { (warning) } (gallery) }
            }
            @if let Some(room) = room {
                (super::chat::panel(room, ctx.locale))
                a.video-embed__open-chat href=(room) target="_blank" rel="noopener noreferrer" {
                    (ctx.locale.text("studio-open-chat"))
                }
            }
        }
    }
}

fn gate_sensitive_media(status: &Status, ctx: &Ctx, gallery: Html) -> Html {
    let gated = match ctx.prefs.expand_media {
        MediaDisplay::ShowAll => false,
        MediaDisplay::HideAll => true,
        MediaDisplay::Default => status.sensitive(),
    };
    if gated {
        html! {
            details.status__media-sensitive {
                summary { (ctx.locale.text("status-sensitive-content")) }
                (gallery)
            }
        }
    } else {
        gallery
    }
}

/// The media gallery behind a blur-filter gate ("Filtered: {names}"), the
/// no-JS equivalent of Mastodon blurring only the media. Falls through to the
/// bare gallery when no blur filter matched.
fn blur_gated_gallery(status: &Status, ctx: &Ctx, blur: &[String]) -> Html {
    if gallery_media(status).is_empty() {
        return html! {};
    }
    if blur.is_empty() {
        return media_gallery(status, ctx);
    }
    let mut args = FluentArgs::new();
    args.set("filters", blur.join(", "));
    html! {
        details.status__media-sensitive {
            summary { (ctx.locale.text_with("status-filtered", &args)) }
            (media_gallery(status, ctx))
        }
    }
}

fn media_gallery(status: &Status, ctx: &Ctx) -> Html {
    media_markup(
        &gallery_media(status),
        ctx,
        status.rendered_language(),
        Some(status.id()),
        MediaLayout::Post,
    )
}

/// Media placed in the Article body remains in the API attachment array for
/// compatibility, but the first-party renderer must not show a second copy in
/// its gallery. Other attachments stay in their ordinary gallery position.
fn gallery_media(status: &Status) -> Vec<Value> {
    let content = status.content_html();
    let inline_ids: std::collections::HashSet<_> = crate::inline_media::INLINE_IDS
        .captures_iter(content)
        .map(|capture| capture[1].to_owned())
        .collect();
    status
        .media()
        .iter()
        .filter(|item| {
            let Some(id) = item.get("id").and_then(Value::as_str) else {
                return true;
            };
            let inline = |id: &str| inline_ids.contains(id);
            !inline(id)
                && !item
                    .get("inline_alias_ids")
                    .and_then(Value::as_array)
                    .is_some_and(|ids| ids.iter().filter_map(Value::as_str).any(inline))
        })
        .cloned()
        .collect()
}

/// A media gallery that is not owned by a status card. `Owncast` uses this for
/// the account-level player of an already-running stream discovered by its
/// homepage; all player/HLS/live rendering stays identical to timeline media.
pub(crate) fn standalone_media(media: &[Value], ctx: &Ctx) -> Html {
    media_markup(media, ctx, None, None, MediaLayout::Post)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MediaLayout {
    Post,
    Player,
}

#[allow(clippy::too_many_lines)] // one exhaustive media-kind renderer keeps shared semantics aligned
fn media_markup(
    media: &[Value],
    ctx: &Ctx,
    language: Option<&str>,
    owner: Option<&str>,
    layout: MediaLayout,
) -> Html {
    let in_post = layout == MediaLayout::Post;
    if media.is_empty() {
        return html! {};
    }
    let count = media.len().min(4);
    html! {
        div.status__media data-count=(count) data-video-owner=[owner] {
            @for (index, item) in media.iter().enumerate() {
                @let url = item.get("url").and_then(Value::as_str).unwrap_or_default();
                // The preview/thumbnail keeps the timeline light; the full file
                // is only loaded when the viewer opens it. Falls back to the
                // full URL when no preview was generated.
                @let preview = item
                    .get("preview_url")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(url);
                @let decorative = item
                    .get("decorative")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                @let declared_alt = item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                // A deliberate decorative choice is different from an omitted
                // description, but both remain interoperable with clients that
                // only understand Mastodon's nullable `description` field.
                @let alt = if decorative { "" } else { declared_alt };
                @let caption_url = item
                    .get("caption_url")
                    .and_then(Value::as_str)
                    .filter(|url| !url.is_empty());
                @let caption_tracks = item.get("captions").and_then(Value::as_array);
                @let has_chapters = item.get("chapters").and_then(Value::as_array).is_some_and(|parts| !parts.is_empty());
                @let audio_described = item
                    .get("audio_described")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                @let visuals_conveyed_in_audio = item
                    .get("visuals_conveyed_in_audio")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                @let video_badges = [
                    caption_url.map(|_| MediaBadge::Captions),
                    audio_described.then_some(MediaBadge::AudioDescribed),
                    visuals_conveyed_in_audio.then_some(MediaBadge::VisualsInAudio),
                ];
                @let blurhash = item
                    .get("blurhash")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty());
                // Emit intrinsic dimensions so the browser reserves the box
                // before the image loads (avoids layout shift / CLS).
                @let (width, height) = preview_dimensions(item);
                @match item.get("type").and_then(Value::as_str) {
                    Some("image") => figure.media {
                        // The new-tab link is the no-JS behavior; JS upgrades
                        // the click into the in-page lightbox.
                        a.media__link href=(url) target="_blank" rel="noopener noreferrer" {
                            img src=(preview) alt=(alt) lang=[language]
                                loading="lazy" width=[width] height=[height]
                                data-blurhash=[blurhash];
                            (attachment_link_name(
                                ctx.locale, "status-open-image-attachment", index, count, alt))
                        }
                        (media_badges(alt, &[], ctx.locale))
                    },
                    // A gifv is a soundless clip standing in for a GIF. With
                    // the viewer's auto-play preference on it loops as a
                    // muted autoplay with no player chrome; off (the default)
                    // it renders as a still poster linking to the clip, which
                    // JS upgrades into the lightbox like an image.
                    Some("gifv") => figure.media {
                        @if ctx.prefs.autoplay_gifs {
                            video.media__gifv src=(url) poster=(preview) autoplay muted loop playsinline
                                width=[width] height=[height] lang=[language]
                                title=[Some(alt).filter(|a| !a.is_empty())] {}
                        } @else {
                            a.media__link data-gifv href=(url) target="_blank" rel="noopener noreferrer" {
                                img src=(preview) alt=(alt) lang=[language]
                                    loading="lazy" width=[width] height=[height]
                                    data-blurhash=[blurhash];
                                (attachment_link_name(
                                    ctx.locale, "status-open-gifv-attachment", index, count, alt))
                            }
                        }
                        (media_badges(alt, &[Some(MediaBadge::Gif)], ctx.locale))
                    },
                    Some("video") => {
                        // HLS-native video (PeerTube): `data-hls` is the caching
                        // proxy's master playlist; app.js takes over with hls.js
                        // (quality selector, separated-audio sound) or native
                        // HLS. The stable sparse MP4 remains the real baseline
                        // `src`, so playback also works when an extension or CSP
                        // blocks scripts while the HTML parser still treats
                        // <noscript> as inert. app.js removes this source as soon
                        // as it binds, retaining it only as the final fallback.
                        // Plain (non-HLS) video keeps its `src`: it has no
                        // `data-hls`, so app.js never binds it and `src` is its
                        // only playback path.
                        @let hls_master = item
                            .get("hls")
                            .and_then(|h| h.get("master"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty());
                        @let p2p = item.get("hls").and_then(|h| h.get("p2p"));
                        // A live broadcast is playable only while it is on air.
                        // Off air there is no `url` and no playlist, so the tile
                        // shows the poster and says which of the two it is —
                        // never a player that would fail on the first click.
                        @let live_state = item
                            .get("live")
                            .and_then(|l| l.get("state"))
                            .and_then(Value::as_str);
                        @match live_state {
                            Some("waiting" | "interrupted" | "ended") => (offline_live(
                                item, preview, alt, language, ctx, layout)),
                            _ => figure.media.media--video data-p2p=[p2p.map(|_| "true")]
                                data-chapters=[has_chapters.then_some("true")] {
                                @if let Some(master) = hls_master {
                                    @let original = item.get("progressive").and_then(|p| p.get("original_url")).and_then(Value::as_str);
                                    video src=[original.is_none().then_some(url)] poster=(preview) controls playsinline preload="none"
                                        data-hls=(master) data-src=(url)
                                        data-original=[original]
                                        data-vod-fallback=(ctx.locale.text("status-vod-fallback"))
                                        data-vod-basic=(ctx.locale.text("status-vod-basic"))
                                        data-p2p-uuid=[p2p.and_then(|p| p.get("video_uuid")).and_then(Value::as_str)]
                                        data-p2p-trackers=[p2p.and_then(|p| p.get("trackers")).map(Value::to_string)]
                                        data-p2p-sha256=[p2p.and_then(|p| p.get("sha256_url")).and_then(Value::as_str)]
                                        data-p2p-swarm=[p2p.and_then(|p| p.get("swarm_id")).and_then(Value::as_str)]
                                        data-live=[live_state]
                                        data-remote-live[live_state == Some("live") && item.get("remote_url").and_then(Value::as_str).is_some()]
                                        data-live-dvr=[item.get("live").and_then(|l| l.get("dvr_window_seconds")).and_then(Value::as_i64)]
                                        data-live-playback-error=[(live_state == Some("live")).then(|| ctx.locale.text("status-live-playback-error"))]
                                        data-live-basic=[(live_state == Some("live")).then(|| ctx.locale.text("status-live-basic-stream"))]
                                        data-live-refresh=[(live_state == Some("live")).then(|| ctx.locale.text("status-live-refresh"))]
                                        width=[width] height=[height]
                                        lang=[language]
                                        title=[Some(alt).filter(|a| !a.is_empty())] {
                                        @if let Some(original) = original {
                                            source src=(url) type="video/mp4";
                                            source src=(original) type="video/mp4";
                                        }
                                        @if let Some(tracks) = caption_tracks {
                                            @for (index, track) in tracks.iter().enumerate() {
                                                @if let (Some(url), Some(lang)) = (track.get("url").and_then(Value::as_str), track.get("language").and_then(Value::as_str)) {
                                                    track kind="captions" src=(url) srclang=(lang)
                                                        label=(lang) default[index == 0];
                                                }
                                            }
                                        } @else if let Some(captions) = caption_url {
                                            track kind="captions" src=(captions)
                                                srclang=(language.unwrap_or("und"))
                                                label=(ctx.locale.text("status-captions")) default;
                                        }
                                    }
                                    @if in_post && original.is_some() {
                                        p { a href=(url) { (ctx.locale.text("status-vod-basic")) " (MP4, "
                                            (item["progressive"]["height"].as_i64().unwrap_or(0)) "p)" } }
                                    }
                                } @else {
                                    video src=(url) poster=(preview) controls playsinline preload="none"
                                        width=[width] height=[height]
                                        lang=[language]
                                        title=[Some(alt).filter(|a| !a.is_empty())] {
                                        @if let Some(tracks) = caption_tracks {
                                            @for (index, track) in tracks.iter().enumerate() {
                                                @if let (Some(url), Some(lang)) = (track.get("url").and_then(Value::as_str), track.get("language").and_then(Value::as_str)) {
                                                    track kind="captions" src=(url) srclang=(lang)
                                                        label=(lang) default[index == 0];
                                                }
                                            }
                                        } @else if let Some(captions) = caption_url {
                                            track kind="captions" src=(captions)
                                                srclang=(language.unwrap_or("und"))
                                                label=(ctx.locale.text("status-captions")) default;
                                        }
                                    }
                                }
                                div.media__settings hidden data-video-settings-panel {
                                @if p2p.is_some() {
                                    div.media__p2p hidden
                                        data-p2p-csrf=[ctx.csrf]
                                        data-p2p-saved=(ctx.locale.text("video-p2p-saved"))
                                        data-p2p-locked=(ctx.locale.text("video-p2p-locked"))
                                        data-p2p-failed=(ctx.locale.text("video-p2p-failed")) {
                                        label {
                                            input type="checkbox" class="media__p2p-toggle" checked;
                                            (ctx.locale.text("status-p2p-enabled"))
                                        }
                                        small { (ctx.locale.text("status-p2p-explanation")) }
                                        span.media__p2p-status role="status" {}
                                    }
                                }
                                (video_distribution_controls(item,ctx.locale,true))
                                }
                                @if in_post { (media_chapters(item, url, ctx.locale)) }
                                @if live_state == Some("live") {
                                    button.media__go-live type="button" hidden
                                        aria-label=(ctx.locale.text("status-go-live")) {
                                        (ctx.locale.text("status-go-live"))
                                    }
                                    @if in_post && item.get("live").and_then(|l| l.get("dvr_window_seconds")).and_then(Value::as_i64).unwrap_or(0) > 0 {
                                        details.media__transcript {summary {(ctx.locale.text("videos-live-playback-settings"))}
                                        @if let Some(rewind) = item.get("live").and_then(|l| l.get("rewind_url")).and_then(Value::as_str) {
                                            a.media__live-playlist href=(rewind) {
                                                (ctx.locale.text("status-live-rewind"))
                                            }
                                        }
                                        @if let Some(master) = hls_master {
                                            a.media__live-playlist href=(master) {
                                                (ctx.locale.text("status-live-playlist"))
                                            }
                                        }
                                    }
                                    }
                                    div.media__badges {
                                        span.media__badge.media__badge--live { (ctx.locale.text("status-live-badge")) }
                                        @if !alt.is_empty() {
                                            (alt_badge(alt))
                                        }
                                        @if caption_url.is_some() {
                                            span.media__badge title=(ctx.locale.text("status-captions")) { "CC" }
                                        }
                                        @if audio_described {
                                            span.media__badge title=(ctx.locale.text("status-audio-described")) { "AD" }
                                        }
                                        @if visuals_conveyed_in_audio {
                                            span.media__badge title=(ctx.locale.text("status-visuals-in-audio")) {
                                                span aria-hidden="true" { "A/V" }
                                                span.visually-hidden { (ctx.locale.text("status-visuals-in-audio")) }
                                            }
                                        }
                                    }
                                } @else {
                                    (media_badges(alt, &video_badges, ctx.locale))
                                }
                                @if in_post {
                                    @if let Some(poster_alt) = item.get("poster_description").and_then(Value::as_str).filter(|text| !text.is_empty()) {
                                        details.media__transcript {
                                            summary { (ctx.locale.text("status-poster-description")) }
                                            p lang=[language] { (poster_alt) }
                                        }
                                    }
                                    (media_transcript(item, language, ctx.locale))
                                    (media_caption_transcripts(item, ctx.locale))
                                }
                                @if let (Some(path),Some(csrf))=(item["clip_path"].as_str(),ctx.csrf) {
                                    form data-player-clip method="post" action=(path) {
                                        input type="hidden" name="csrf" value=(csrf);
                                        button type="submit" {(ctx.locale.text("studio-create-clip"))}
                                    }
                                }
                                @let count = if live_state==Some("live") {&item["viewers"]} else {&item["plays"]};
                                @if (live_state.is_none() || live_state==Some("live")) && (count.is_number() || item["playback_path"].is_string()) {
                                    p.media__audience data-playback-path=[item["playback_path"].as_str()] {
                                        span data-audience-label {(ctx.locale.text(if live_state==Some("live") {"studio-watching"} else {"studio-plays"}))} " "
                                        span data-audience-count { (count.as_i64().map_or_else(||"—".to_owned(),|v|v.to_string())) }
                                    }
                                }
                                (media_seek_previews(item, in_post.then_some(url), ctx.locale))
                                @if in_post {
                                    label.media__basic-theater {
                                        input type="checkbox" data-basic-theater;
                                        (ctx.locale.text("video-player-theater"))
                                    }
                                    (media_history(item, url, ctx))
                                    (video_metadata_details(item, ctx.locale))
                                }
                            },
                        }
                    },
                    Some("audio") => figure.media.media--audio {
                        // Remote podcast audio can be large and enters a
                        // play-triggered sparse cache. Do not let metadata
                        // preloading contact its origin just because a timeline
                        // card scrolled into view.
                        audio src=(url) controls preload="none"
                            lang=[language]
                            title=[Some(alt).filter(|a| !a.is_empty())] {}
                        (media_badges(alt, &[], ctx.locale))
                        (media_transcript(item, language, ctx.locale))
                    },
                    _ => figure.media {
                        a href=(url) target="_blank" rel="noopener noreferrer" {
                            (ctx.locale.text("status-attachment"))
                        }
                    },
                }
            }
        }
    }
}

/// A linked attachment preview's action text. The image's own `alt` remains
/// the author/federated description; this suffix names what activating the
/// link does and distinguishes several attachments in the same post.
fn attachment_link_action(locale: Locale, message: &str, index: usize, count: usize) -> String {
    let mut args = FluentArgs::new();
    args.set("position", i64::try_from(index + 1).unwrap_or(i64::MAX));
    args.set("count", i64::try_from(count).unwrap_or(i64::MAX));
    locale.text_with(message, &args)
}

fn attachment_link_name(
    locale: Locale,
    message: &str,
    index: usize,
    count: usize,
    alt: &str,
) -> Html {
    let action = attachment_link_action(locale, message, index, count);
    html! {
        span.visually-hidden {
            @if !alt.is_empty() { " — " }
            (action)
        }
    }
}

/// A live broadcast that is not on air: the poster with a caption saying why
/// there is nothing to play.
///
/// Rendered instead of a `<video>` rather than alongside one, because a player
/// with no source is a promise the page cannot keep — the viewer clicks it and
/// nothing happens. A permanent live phrases its wait differently: it is
/// between broadcasts, not yet to have its first.
fn offline_live(
    item: &Value,
    preview: &str,
    alt: &str,
    language: Option<&str>,
    ctx: &Ctx,
    layout: MediaLayout,
) -> Html {
    let (width, height) = preview_dimensions(item);
    let live = item.get("live");
    let state = live
        .and_then(|l| l.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("waiting");
    let permanent = live
        .and_then(|l| l.get("permanent"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let scheduled_at = live
        .and_then(|l| l.get("scheduled_at"))
        .and_then(Value::as_str);
    let future_dates: Vec<&str> = live
        .and_then(|l| l.get("schedules"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|at| {
            OffsetDateTime::parse(at, &Rfc3339).is_ok_and(|date| date > OffsetDateTime::now_utc())
        })
        .collect();
    let calendar_url = live
        .and_then(|l| l.get("calendar_url"))
        .and_then(Value::as_str);
    let channel_calendar_url = live
        .and_then(|l| l.get("channel_calendar_url"))
        .and_then(Value::as_str);
    let caption = match state {
        "interrupted" => "status-live-interrupted",
        "ended" if permanent => "status-live-waiting-recurring",
        "ended" => "status-live-ended",
        _ if permanent => "status-live-waiting-recurring",
        _ => "status-live-waiting",
    };
    html! {
        figure.media.media--video.media--live-offline data-stream-state=[(state != "ended" || permanent).then(|| item["playback_path"].as_str()).flatten()] data-has-schedules=(layout == MediaLayout::Post && !future_dates.is_empty()) {
            @if !preview.is_empty() {
                img src=(preview) alt=(alt) lang=[language]
                    loading="lazy" width=[width] height=[height];
            }
            figcaption.media__live-state {
                (ctx.locale.text(caption))
                @if let Some(at) = scheduled_at {
                    br;
                    (ctx.locale.text("status-live-planned-start")) " " (ctx.clock.element_absolute_iso(at))
                }
            }
            @if layout == MediaLayout::Post && future_dates.len() > 1 {
                details.media__transcript {
                    summary { (ctx.locale.text("status-live-future-schedules")) }
                    ol {
                        @for date in &future_dates {
                            li { (ctx.clock.element_absolute_iso(date)) }
                        }
                    }
                }
            }
            @if layout == MediaLayout::Post && !future_dates.is_empty() {
                nav.media__live-calendars aria-label=(ctx.locale.text("status-live-calendar-navigation")) {
                    @if let Some(url) = calendar_url {
                        a href=(url) { (ctx.locale.text("status-live-calendar-add")) }
                        a href=(format!("{url}?reminder=15")) { (ctx.locale.text("status-live-calendar-reminder")) }
                    }
                    @if let Some(url) = channel_calendar_url {
                        a href=(url) { (ctx.locale.text("status-live-calendar-channel")) }
                    }
                    p { (ctx.locale.text("status-live-calendar-hint")) }
                }
            }
            (media_badges(alt, &[], ctx.locale))
        }
    }
}

#[derive(Clone, Copy)]
enum MediaBadge {
    Gif,
    Captions,
    AudioDescribed,
    VisualsInAudio,
}

/// The badge row overlaid on a media tile. Optional enum entries make the
/// caller's conditional state explicit without a cluster of boolean flags.
fn media_badges(alt: &str, badges: &[Option<MediaBadge>], locale: Locale) -> Html {
    if alt.is_empty() && badges.iter().all(Option::is_none) {
        return html! {};
    }
    html! {
        div.media__badges {
            @if !alt.is_empty() {
                (alt_badge(alt))
            }
            @for badge in badges.iter().flatten() {
                @match badge {
                    MediaBadge::Gif => span.media__badge { "GIF" },
                    MediaBadge::Captions => span.media__badge { "CC" },
                    MediaBadge::AudioDescribed => span.media__badge
                        title=(locale.text("status-audio-described")) { "AD" },
                    MediaBadge::VisualsInAudio => span.media__badge
                        title=(locale.text("status-visuals-in-audio")) {
                        span aria-hidden="true" { "A/V" }
                        span.visually-hidden { (locale.text("status-visuals-in-audio")) }
                    },
                }
            }
        }
    }
}

/// A native popover works without scripts and escapes gallery clipping.
fn alt_badge(alt: &str) -> Html {
    let panel = format!("media-alt-{}", plamenu_db::id::next());
    html! {
        span.media__alt {
            button.media__badge type="button" aria-label=(format!("ALT: {alt}"))
                popovertarget=(&panel) { "ALT" }
            span.media__alt-text id=(panel) popover role="note" { (alt) }
        }
    }
}

/// A visible, keyboard-native alternative for people who cannot use the
/// player. For video, authoring guidance requires this text to include the
/// important visual information as well as dialogue and meaningful sounds.
fn media_transcript(item: &Value, language: Option<&str>, locale: Locale) -> Html {
    let transcript = item
        .get("transcript")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty());
    let described = item["audio_described"].as_bool().unwrap_or(false);
    let conveyed = item["visuals_conveyed_in_audio"].as_bool().unwrap_or(false);
    html! {
        @if let Some(transcript) = transcript {
            details.media__transcript {
                summary { (locale.text("status-transcript")) }
                p lang=[language] { (transcript) }
            }
        }
        @if described || conveyed {
            details.media__transcript.media__alternatives {
                summary { (locale.text("status-visual-alternatives")) }
                p { (locale.text(if described { "compose-audio-described" } else { "compose-visuals-in-audio" })) }
                p { (locale.text("status-visual-alternatives-hint")) }
            }
        }
    }
}

/// Recognized Video metadata, with versioned links only when established.
fn video_metadata_details(item: &Value, locale: Locale) -> Html {
    let Some(metadata) = item.get("video_metadata") else {
        return html! {};
    };
    let category = metadata.get("category").filter(|value| !value.is_null());
    let licence = metadata.get("licence").filter(|value| !value.is_null());
    if category.is_none() && licence.is_none() {
        return html! {};
    }
    html! {
        details.media__transcript.media__metadata {
            summary { (locale.text("videos-details")) }
            dl {
                @if let Some(category) = category {
                    dt { (locale.text("videos-category")) }
                    dd { (locale.text(&format!("videos-category-{}", category["id"]))) }
                }
                @if let Some(licence) = licence {
                    dt { (locale.text("videos-licence")) }
                    dd {
                        @if let Some(url) = licence["url"].as_str() {
                            a href=(url) target="_blank" rel="noopener noreferrer" { (licence["name"].as_str().unwrap_or_default()) }
                        } @else {
                            @if licence["id"] == 9 { (locale.text("videos-all-rights-reserved")) }
                            @else { (licence["name"].as_str().unwrap_or_default()) }
                        }
                    }
                }
            }
        }
    }
}

fn media_caption_transcripts(item: &Value, locale: Locale) -> Html {
    let Some(tracks) = item
        .get("captions")
        .and_then(Value::as_array)
        .filter(|tracks| !tracks.is_empty())
    else {
        return html! {};
    };
    html! {
        details.media__transcript.media__caption-transcripts {
            summary { (locale.text("caption-transcript-read")) }
            ul {
                @for track in tracks {
                    @if let (Some(url), Some(language)) = (
                        track.get("transcript_url").and_then(Value::as_str),
                        track.get("language").and_then(Value::as_str),
                    ) {
                        li {
                            a href=(url) lang=(language) { (language) }
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn video_distribution_controls(item: &Value, locale: Locale, p2p_enabled: bool) -> Html {
    let distribution = &item["video_distribution"];
    html! {
        @if let Some(download)=distribution["download_url"].as_str(){p{a href=(download) download{(locale.text("video-sharing-download-link"))}}}
        @if let Some(embed)=distribution["embed_url"].as_str(){
            section.media__embed{
                    @let url = format!("{embed}?p2p={}", u8::from(p2p_enabled));
                    @let code=html! { iframe src=(url) title=(locale.text("status-embed-title")) width="300" height="360" loading="lazy" referrerpolicy="no-referrer" allow="fullscreen" allowfullscreen {} }.into_string();
                    div.settings-field data-video-embed-code data-copied=(locale.text("video-sharing-copied")) data-copy-failed=(locale.text("video-sharing-copy-failed")){
                        label.settings-field{span.settings-field__label{(locale.text("video-sharing-embed-code"))}textarea readonly rows="4" aria-label=(locale.text("video-sharing-embed-code")){(code)}}
                        button type="button" data-video-embed-copy hidden{(locale.text("video-sharing-copy"))}
                        p role="status" aria-live="polite" data-video-embed-result hidden{}
                    }
            }
        }
    }
}

pub(super) fn has_video_settings(status: &Status) -> bool {
    status.media().iter().any(|item| {
        item["type"] == "video"
            && (item["hls"]["p2p"].is_object()
                || item["video_distribution"]["download_url"].is_string()
                || item["video_distribution"]["embed_url"].is_string())
    })
}

pub(super) fn video_settings_link(status: &Status, locale: Locale) -> Html {
    html! {
        @if has_video_settings(status) {
            a.status__menu-item href=(format!("/web/statuses/{}/video-settings", status.id()))
                data-video-settings-open
                data-video-settings-status=(status.id())
                data-video-settings-title=(locale.text("video-settings-title"))
                data-video-settings-close=(locale.text("video-settings-close")) {
                (locale.text("video-settings-title"))
            }
        }
    }
}

/// Chapter links remain useful without scripts: the media-fragment fallback
/// opens the same playable MP4 at the requested time. JS upgrades them to
/// seek the embedded player in place, without replacing the native controls.
fn media_chapters(item: &Value, media_url: &str, locale: Locale) -> Html {
    let Some(chapters) = item
        .get("chapters")
        .and_then(Value::as_array)
        .filter(|chapters| !chapters.is_empty() && !media_url.is_empty())
    else {
        return html! {};
    };
    html! {
        details.media__chapters {
            summary { (locale.text("status-chapters")) }
            nav aria-label=(locale.text("status-chapters")) {
                ol {
                    @for chapter in chapters {
                        @if let (Some(start), Some(title)) = (
                            chapter.get("start_seconds").and_then(Value::as_i64),
                            chapter.get("title").and_then(Value::as_str),
                        ) {
                            li {
                                a href=(format!("{media_url}#t={start}")) data-chapter-seek=(start) {
                                    time { (chapter_time(start)) }
                                    span { (title) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn chapter_time(seconds: i64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds / 60) % 60;
    let seconds = seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn media_history(item: &Value, url: &str, ctx: &Ctx) -> Html {
    let (Some(history), Some(csrf), Some(id)) =
        (item.get("viewer_history"), ctx.csrf, item["id"].as_str())
    else {
        return html! {};
    };
    if url.is_empty() {
        return html! {};
    }
    let position = history["position_seconds"].as_i64().unwrap_or(0);
    let completed = history["completed"].as_bool().unwrap_or(false);
    let max = item["meta"]["original"]["duration"]
        .as_f64()
        .filter(|d| d.is_finite())
        .map_or_else(
            || "604800".into(),
            |d| d.ceil().clamp(0.0, 604_800.0).to_string(),
        );
    html! {
        details.media__transcript.media__history {
            summary {(ctx.locale.text("video-history-position"))}
            p {(ctx.locale.text("video-history-recording-hint"))}
            @if position>0 && !completed {
                a href=(format!("{url}#t={position}")) data-history-resume=(position) {(ctx.locale.text("video-history-resume")) " " (chapter_time(position))}
            }
            form.settings-form data-video-history method="post" action=(format!("/web/videos/{id}/position"))
                data-history-saved=(ctx.locale.text("video-history-saved")) data-history-failed=(ctx.locale.text("video-history-failed")) {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="content_revision" value=(history["content_revision"].as_i64().unwrap_or(0));
                label.settings-field {
                    span.settings-field__label {(ctx.locale.text("video-history-position-seconds"))}
                    input type="number" name="position_seconds" value=(position) min="0" max=(max) step="1" required;
                }
                button type="submit" {(ctx.locale.text("video-history-save-position"))}
                p role="status" data-history-status {}
            }
            p {a href="/videos/history" {(ctx.locale.text("video-history-title"))} " · " a href="/videos/settings" {(ctx.locale.text("video-viewer-settings"))}}
        }
    }
}

fn media_seek_previews(item: &Value, video_url: Option<&str>, locale: Locale) -> Html {
    // Playback chrome is independent of optional local thumbnail generation.
    // Remote media may only reveal its duration after the first Play.
    let duration = item["meta"]["original"]["duration"]
        .as_f64()
        .filter(|duration| duration.is_finite() && *duration > 0.0 && *duration <= 604_800.0);
    let mut config = serde_json::json!({"duration": duration,
            "labels": {
                "play": locale.text("video-player-play"), "pause": locale.text("video-player-pause"),
                "seek": locale.text("video-player-seek"), "mute": locale.text("video-player-mute"),
                "unmute": locale.text("video-player-unmute"), "volume": locale.text("video-player-volume"),
                "captions": locale.text("status-captions"), "off": locale.text("video-player-off"),
                "theater": locale.text("video-player-theater"),
                "fullscreen": locale.text("video-player-fullscreen"), "settings": locale.text("video-player-settings"),
                "speed": locale.text("video-player-speed"), "pip": locale.text("video-player-pip"),
                "live": locale.text("status-live-badge"),
            }
    });
    let controls = |config: &Value| Some(config.to_string());
    let fallback = || html! { span hidden data-vod-controls=[controls(&config)] {} };
    let Some(board) = item.get("storyboard") else {
        return fallback();
    };
    let Some(url) = board.get("url").and_then(Value::as_str) else {
        return fallback();
    };
    let columns = board["columns"].as_i64().unwrap_or(0);
    let rows = board["rows"].as_i64().unwrap_or(0);
    let count = board["tile_count"].as_i64().unwrap_or(0);
    let interval = board["interval_seconds"].as_i64().unwrap_or(0);
    if !(1..=10).contains(&columns)
        || !(1..=10).contains(&rows)
        || !(1..=100).contains(&count)
        || count > columns * rows
        || !(1..=604_800).contains(&interval)
    {
        return fallback();
    }
    config["url"] = url.into();
    config["columns"] = columns.into();
    config["rows"] = rows.into();
    config["count"] = count.into();
    config["interval"] = interval.into();
    let controls = controls(&config);
    let Some(video_url) = video_url else {
        return html! { span hidden data-vod-controls=[controls] {} };
    };
    html! {
        details.media__transcript.media__chapters.media__seek-previews data-vod-controls=[controls] {
            summary { (locale.text("videos-seek-previews")) }
            p { (locale.text("videos-seek-previews-hint")) }
            ol.media__seek-grid {
                @for tile in 0..count {
                    @let seconds=tile * interval;
                    li {
                        a href=(format!("{video_url}#t={seconds}")) data-chapter-seek=(seconds) {
                            span.media__seek-tile aria-hidden="true" {
                                img src=(url) alt="" loading="lazy" width=(columns * 160) height=(rows * 90)
                                    style=(format!("--sprite-x:{}px;--sprite-y:{}px;--sprite-width:{}px", -(tile % columns) * 160, -(tile / columns) * 90, columns * 160));
                            }
                            span { (chapter_time(seconds)) }
                        }
                    }
                }
            }
        }
    }
}

/// The poll: a results view once the viewer has voted (or it has closed), an
/// otherwise live vote form for signed-in viewers.
pub(crate) fn poll_view(status: &Status, ctx: &Ctx) -> Html {
    let Some(poll) = status.poll() else {
        return html! {};
    };
    let options = poll.get("options").and_then(Value::as_array);
    let Some(options) = options else {
        return html! {};
    };
    let multiple = poll
        .get("multiple")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let expired = poll
        .get("expired")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let voted = poll.get("voted").and_then(Value::as_bool).unwrap_or(false);
    let total = poll.get("votes_count").and_then(Value::as_i64).unwrap_or(0);
    let own: Vec<i64> = poll
        .get("own_votes")
        .and_then(Value::as_array)
        .map_or_default(|a| a.iter().filter_map(Value::as_i64).collect());
    // The form is live only for a signed-in viewer who hasn't voted on a
    // poll that is still open and isn't their own.
    let can_vote = ctx.csrf.is_some() && !voted && !expired && !ctx.owns(status);
    let mut vote_args = FluentArgs::new();
    vote_args.set("count", total);
    let footer = html! {
        p.poll__footer {
            (ctx.locale.text_with("status-poll-votes", &vote_args))
            @if expired { " · " (ctx.locale.text("status-poll-closed")) }
        }
    };

    let base = format!("/web/statuses/{}", status.id());
    html! {
        div.poll-region data-poll=(base)
            data-poll-failed=(ctx.locale.text("status-poll-vote-failed"))
            data-poll-network-failed=(ctx.locale.text("status-poll-vote-network-failed")) {
            @if can_vote {
                @let input = if multiple { "checkbox" } else { "radio" };
                form.poll method="post" action=(format!("/web/statuses/{}/vote", status.id())) {
                    input type="hidden" name="csrf" value=(ctx.csrf.unwrap_or_default());
                    input type="hidden" name="return_to" value=(ctx.return_to);
                    @for (index, option) in options.iter().enumerate() {
                        label.poll__choice {
                            input type=(input) name="choices[]" value=(index);
                            span dir="auto" lang=[status.rendered_language()] {
                                (emojify_text(option.get("title").and_then(Value::as_str).unwrap_or_default(), status.emojis()))
                            }
                        }
                    }
                    button.poll__vote type="submit" { (ctx.locale.text("status-poll-vote")) }
                }
            } @else {
                div.poll {
                    @for (index, option) in options.iter().enumerate() {
                        @let tally = option.get("votes_count").and_then(Value::as_i64).unwrap_or(0);
                        @let pct = if total > 0 { tally * 100 / total } else { 0 };
                        @let mine = own.contains(&i64::try_from(index).unwrap_or(-1));
                        div class=(if mine { "poll__result is-own" } else { "poll__result" }) {
                            div.poll__bar style=(format!("--pct:{pct}%")) {}
                            span.poll__title dir="auto" lang=[status.rendered_language()] {
                                (emojify_text(option.get("title").and_then(Value::as_str).unwrap_or_default(), status.emojis()))
                            }
                            span.poll__pct { (pct) "%" }
                        }
                    }
                }
            }
            (footer)
        }
    }
}

/// Keep the visible count in the accessible name. Parenthetical text
/// can be treated as supplementary and omitted from a voice command.
/// Keep the in-place update in syncActionName in step with this label.
fn action_label(locale: Locale, message: &str, count: Option<i64>) -> String {
    let label = locale.text(message);
    match count {
        Some(count) => format!("{label}, {count}"),
        None => label,
    }
}

/// The action bar: one row in Mastodon's order — reply / boost /
/// quote / favourite / react / bookmark / shield / "…" — every counter attached
/// to its icon, secondary verbs behind the trailing overflow menu. The shield
/// appears only when the viewer has a target-relevant privileged action. The
/// react link opens the full server-rendered picker without JavaScript; the
/// enhancement turns it into an on-card popup. Existing reaction chips render
/// below in `reactions_row`.
fn action_row(status: &Status, ctx: &Ctx) -> Html {
    let show_counts = !ctx.prefs.hide_counts;
    html! {
        footer.status__actions {
            a.action href=(status.permalink_anchored()) data-reply-to=(status.id())
                aria-label=(action_label(ctx.locale, "status-action-reply", show_counts.then(|| status.replies_count())))
                title=(ctx.locale.text("status-action-reply")) {
                (icon("reply")) @if show_counts { span.action__count { (status.replies_count()) } }
            }
            @match ctx.csrf {
                Some(token) => {
                    @if status.boostable() {
                        (action_form(status, "reblog", status.reblogged(),
                            "boost", show_counts.then(|| status.reblogs_count()), token, ctx.return_to, ctx.locale))
                    } @else {
                        span.action.is-disabled
                            title=(ctx.locale.text("status-action-cannot-boost")) {
                            (icon("boost"))
                        }
                    }
                    @if status.quotable() {
                        a.action.action--quote href=(format!("/compose?quote={}", status.id()))
                            aria-label=(action_label(ctx.locale, "status-action-quote", show_counts.then(|| status.quotes_count())))
                            title=(ctx.locale.text("status-action-quote")) {
                            (icon("quote")) @if show_counts { span.action__count { (status.quotes_count()) } }
                        }
                    } @else {
                        span.action.is-disabled
                            title=(ctx.locale.text("status-action-cannot-quote")) {
                            (icon("quote-off"))
                        }
                    }
                    @if status.group_post() {
                        (vote_cluster(status, token, ctx.return_to, ctx.locale, show_counts))
                    } @else {
                        (action_form(status, "favourite", status.favourited(),
                            "favourite", show_counts.then(|| status.favourites_count()), token, ctx.return_to,
                            ctx.locale))
                    }
                    (reaction_picker(&format!("/web/statuses/{}", status.id()), token,
                        ctx.return_to, ctx.locale))
                    @if let Some(memberships) = &ctx.prefs.bookmark_memberships {
                        (super::bookmark_folders::trigger(status, token, ctx.return_to, ctx.locale, memberships.get(status.id()).map_or("", String::as_str)))
                    } @else {
                        (action_form(status, "bookmark", status.bookmarked(),
                            "bookmark", None, token, ctx.return_to, ctx.locale))
                    }
                }
                None => {
                    // A logged-out visitor's clicks lead to the
                    // remote-interaction interstitial.
                    @let interact = super::interact::interact_href(status.uri());
                    a.action href=(interact)
                        aria-label=(action_label(ctx.locale, "status-action-boost-remote", show_counts.then(|| status.reblogs_count())))
                        title=(ctx.locale.text("status-action-boost-remote")) {
                        (icon("boost")) @if show_counts { span.action__count { (status.reblogs_count()) } }
                    }
                    a.action href=(interact)
                        aria-label=(action_label(ctx.locale, "status-action-quote-remote", show_counts.then(|| status.quotes_count())))
                        title=(ctx.locale.text("status-action-quote-remote")) {
                        (icon("quote")) @if show_counts { span.action__count { (status.quotes_count()) } }
                    }
                    @if status.group_post() {
                        a.action href=(interact)
                            aria-label=(action_label(ctx.locale, "status-action-vote-remote", Some(status.score())))
                            title=(ctx.locale.text("status-action-vote-remote")) {
                            (icon("upvote")) span.action__count { (status.score()) }
                        }
                    } @else {
                        a.action href=(interact)
                            aria-label=(action_label(ctx.locale, "status-action-favourite-remote", show_counts.then(|| status.favourites_count())))
                            title=(ctx.locale.text("status-action-favourite-remote")) {
                            (icon("favourite")) @if show_counts { span.action__count { (status.favourites_count()) } }
                        }
                    }
                }
            }
            @if let Some(menu) = status_privileged_menu(status, ctx) {
                (menu)
            }
            (overflow_menu(status, ctx))
        }
    }
}

/// A post's privileged-tools menu. Site-level shortcuts target the author of
/// the status actually rendered (boost wrappers are unwrapped before this
/// function is reached); local community moderation keeps targeting the post
/// itself. Existing Remove / Lock / Pin forms live here instead of the general
/// overflow menu so every privileged operation has one predictable home.
fn status_privileged_menu(status: &Status, ctx: &Ctx) -> Option<Html> {
    let links = AdminTargetLinks::for_account(&status.account(), ctx.admin, ctx.locale);
    let borrow_href = (ctx.admin.manage_custom_emojis
        && status.account().is_remote()
        && !status.emojis().is_empty())
    .then(|| format!("/admin/custom-emojis/borrow/status/{}", status.id()));
    let group_mod = status.group_mod().zip(ctx.csrf);
    if links.is_empty() && borrow_href.is_none() && group_mod.is_none() {
        return None;
    }
    let title = ctx.locale.text("moderation-tools");
    Some(html! {
        details.status__menu.privileged-menu data-status-menu data-privileged-menu {
            summary.action title=(title) aria-label=(title) {
                (icon("shield"))
            }
            div.status__menu-pop {
                (links.markup())
                @if let Some(href) = &borrow_href {
                    a.status__menu-item href=(href) {
                        (ctx.locale.text("moderation-borrow-emojis"))
                    }
                }
                @if let Some((group_mod, csrf)) = &group_mod {
                    (group_mod_items(
                        status, group_mod, csrf, ctx.return_to, ctx.locale))
                }
            }
        }
    })
}

pub(super) fn video_management_link(status: &Status, ctx: &Ctx) -> Option<Html> {
    use plamenu_db::video_channel_access::ManagementTarget;
    let target = ctx
        .prefs
        .video_management
        .get(&status.id().parse::<i64>().ok()?)?;
    let href = match target {
        ManagementTarget::Video { media_id } => format!("/videos/{media_id}/manage"),
        ManagementTarget::Live { status_id } => format!("/videos/live/{status_id}"),
    };
    Some(html! { a.status__menu-item href=(href) { (ctx.locale.text("studio-manage")) } })
}

/// One ordinary POST form per card, sharing the CSRF and return path across
/// buttons. Each action works without scripts, including in a narrow column.
fn subscription_menu(status: &Status, ctx: &Ctx, csrf: &str) -> Html {
    let (verb, label) = if status.muted() {
        ("unmute", "status-unmute-conversation")
    } else {
        ("mute", "status-mute-conversation")
    };
    html! {
        form.status__menu-form method="post" action=(format!("/web/statuses/{}/{verb}", status.id())) {
            input type="hidden" name="csrf" value=(csrf);
            input type="hidden" name="return_to" value=(ctx.return_to);
            button.status__menu-item type="submit" { (ctx.locale.text(label)) }
            @if let Ok(id) = status.account().id().parse::<i64>()
                && let Some(showing) = ctx.prefs.subscriptions.authors.get(&id) {
                @let (action, text) = if *showing { ("hide", "status-hide-author-boosts") } else { ("show", "status-show-author-boosts") };
                button.status__menu-item formaction=(format!("/web/accounts/{id}/boosts/{action}")) { (ctx.locale.text(text)) }
            }
            @for name in status.menu_tags() {
                @let (action, text) = if ctx.prefs.subscriptions.tags.contains(&name) { ("unfollow", "profile-unfollow") } else { ("follow", "profile-follow") };
                button.status__menu-item formaction=(format!("/web/tags/{name}/{action}")) { (ctx.locale.text(text)) " #" (name) }
            }
        }
    }
}

/// The "…" overflow menu: a `<details>` disclosure, so it opens without
/// JavaScript too — JS only adds outside-click/Escape closing and viewport
/// placement. The engagement-list links mean every menu has working
/// no-JS entries, so the old "hide an all-JS menu" case is gone; copy-link
/// stays the one scripted item.
#[allow(clippy::too_many_lines)] // one flat menu covering every per-post verb
fn overflow_menu(status: &Status, ctx: &Ctx) -> Html {
    let url = status.url();
    let remote = status.is_remote();
    let permalink = status.permalink();
    html! {
        details.status__menu data-status-menu {
            summary.action title=(ctx.locale.text("status-more-options")) { (icon("more")) }
            div.status__menu-pop {
                @if let Some(link) = video_management_link(status, ctx) { (link) }
                (video_settings_link(status, ctx.locale))
                @if ctx.csrf.is_some() && status.visibility()=="public" && status.reblog().is_none() {
                    a.status__menu-item href=(format!("/post-collections/add/{}",status.id())) {(ctx.locale.text("pc-add-to"))}
                }
                @if !url.is_empty() {
                    button.status__menu-item.status__menu-item--js type="button"
                        data-copy-link=(url) { (ctx.locale.text("status-copy-link")) }
                }
                @if remote && !url.is_empty() {
                    a.status__menu-item href=(url) target="_blank" rel="noopener noreferrer" {
                        (ctx.locale.text("status-open-original-page"))
                    }
                }
                // The three engagement lists share one horizontal menu row.
                div.status__menu-row {
                    a.status__menu-item href=(format!("{permalink}/reblogs")) {
                        (ctx.locale.text("status-boosts"))
                    }
                    a.status__menu-item href=(format!("{permalink}/quotes")) {
                        (ctx.locale.text("status-quotes"))
                    }
                    a.status__menu-item href=(format!("{permalink}/favourites")) {
                        (ctx.locale.text("status-favourites-short"))
                    }
                }
                @if let Some(csrf) = ctx.csrf {
                    (subscription_menu(status, ctx, csrf))
                    @if ctx.admin.personal_custom_emojis && status.has_borrowable_emojis() {
                        a.status__menu-item href=(format!("/settings/custom-emojis/borrow/status/{}", status.id())) {
                            (ctx.locale.text("custom-emojis-borrow-personal"))
                        }
                    }
                    @if ctx.owns(status) {
                        @match status.pinned() {
                            Some(true) => (menu_form(
                                &format!("/web/statuses/{}/unpin", status.id()),
                                &ctx.locale.text("status-unpin-profile"), false, None, csrf,
                                ctx.return_to)),
                            Some(false) => (menu_form(
                                &format!("/web/statuses/{}/pin", status.id()),
                                &ctx.locale.text("status-pin-profile"), false, None, csrf,
                                ctx.return_to)),
                            None => {}
                        }
                        @if let Some(policy) = status.quote_policy_value() {
                            @if status.boostable() {
                                (quote_policy_form(
                                    status, policy, csrf, ctx.return_to, ctx.locale))
                            }
                        }
                        a.status__menu-item
                            href=(format!("/web/statuses/{}/edit", status.id())) {
                            (ctx.locale.text("status-edit"))
                        }
                        @if status.object_type() != Some("Video") {
                            (menu_form(&format!("/web/statuses/{}/redraft", status.id()),
                                &ctx.locale.text("status-delete-redraft"), true,
                                Some(&ctx.locale.text("status-redraft-confirm")),
                                csrf, ctx.return_to))
                        }
                        (menu_form(&format!("/web/statuses/{}/delete", status.id()),
                            &ctx.locale.text("status-delete"), true,
                            Some(&ctx.locale.text("status-delete-confirm")), csrf, ctx.return_to))
                    } @else {
                        @let account = status.account();
                        (moderation_form(&ModForm {
                            kind: "mute",
                            action: format!("/web/accounts/{}/mute", account.id()),
                            undo_action: format!("/web/accounts/{}/unmute", account.id()),
                            label: localized_arg(ctx.locale, "status-mute-account",
                                "account", account.display_acct().as_ref()),
                            undo_label: localized_arg(ctx.locale, "status-unmute-account",
                                "account", account.display_acct().as_ref()),
                            account: Some(account.id()),
                            domain: None,
                            confirm: None,
                        }, csrf, ctx.return_to))
                        (moderation_form(&ModForm {
                            kind: "block",
                            action: format!("/web/accounts/{}/block", account.id()),
                            undo_action: format!("/web/accounts/{}/unblock", account.id()),
                            label: localized_arg(ctx.locale, "status-block-account",
                                "account", account.display_acct().as_ref()),
                            undo_label: localized_arg(ctx.locale, "status-unblock-account",
                                "account", account.display_acct().as_ref()),
                            account: Some(account.id()),
                            domain: None,
                            confirm: Some(localized_arg(ctx.locale,
                                "status-block-account-confirm", "account", account.display_acct().as_ref())),
                        }, csrf, ctx.return_to))
                        @let report_query = serde_urlencoded::to_string(
                            [("return_to", ctx.return_to)]).unwrap_or_default();
                        a.status__menu-item.is-danger
                            href=(format!("/web/statuses/{}/report?{report_query}", status.id())) {
                            (localized_arg(ctx.locale, "status-report-account",
                                "account", account.display_acct().as_ref()))
                        }
                        @if let Some(domain) = status.remote_domain() {
                            (moderation_form(&ModForm {
                                kind: "domain",
                                action: "/web/domains/block".into(),
                                undo_action: "/web/domains/unblock".into(),
                                label: localized_arg(ctx.locale, "status-block-domain",
                                    "domain", plamenu_ap::acct::display_domain(domain).as_ref()),
                                undo_label: localized_arg(ctx.locale, "status-unblock-domain",
                                    "domain", plamenu_ap::acct::display_domain(domain).as_ref()),
                                account: None,
                                domain: Some(domain),
                                confirm: Some(localized_arg(ctx.locale,
                                    "status-block-domain-confirm", "domain", plamenu_ap::acct::display_domain(domain).as_ref())),
                            }, csrf, ctx.return_to))
                        }
                    }
                }
            }
        }
    }
}

/// The overflow menu's Moderate section for a group moderator: remove the post
/// from the group, lock/unlock its thread, and (top-level posts only) pin or
/// unpin it — each a single contextual verb reflecting the current state. Flat
/// menu items in the same popup, so they open and submit like every other
/// entry, including on touch (no nested disclosure to fight the outside-tap
/// dismissal).
fn group_mod_items(
    status: &Status,
    group_mod: &GroupMod,
    csrf: &str,
    return_to: &str,
    locale: Locale,
) -> Html {
    let base = format!("/web/groups/{}/posts/{}", group_mod.group_id, status.id());
    let (lock_action, lock_label) = if group_mod.locked {
        (
            format!("{base}/lock?unlock=1"),
            locale.text("status-group-unlock"),
        )
    } else {
        (format!("{base}/lock"), locale.text("status-group-lock"))
    };
    let (pin_action, pin_label) = if group_mod.pinned {
        (
            format!("{base}/pin?unpin=1"),
            locale.text("status-group-unpin"),
        )
    } else {
        (format!("{base}/pin"), locale.text("status-group-pin"))
    };
    html! {
        p.status__menu-label {
            (icon("shield")) " " (locale.text("status-group-moderate"))
        }
        (menu_form(&format!("{base}/remove"), &locale.text("status-group-remove"), true,
            Some(&locale.text("status-group-remove-confirm")), csrf, return_to))
        (menu_form(&lock_action, &lock_label, false, None, csrf, return_to))
        // Only a top-level submission can be featured; comments have no pin.
        @if status.in_reply_to_id().is_none() {
            (menu_form(&pin_action, &pin_label, false, None, csrf, return_to))
        }
    }
}

/// One overflow-menu verb as a POST form. JavaScript uses the compact native
/// confirmation prompt; without it the first submit reaches the shared review
/// page and only the explicit second submit reaches `action_path`.
pub fn menu_form(
    action_path: &str,
    label: &str,
    danger: bool,
    confirm: Option<&str>,
    csrf: &str,
    return_to: &str,
) -> Html {
    let form_action = confirm.map_or(action_path, |_| CONFIRM_PATH);
    html! {
        form.status__menu-form method="post" action=(form_action) data-confirm=[confirm]
            data-confirm-action=[confirm.map(|_| action_path)] {
            input type="hidden" name="csrf" value=(csrf);
            input type="hidden" name="return_to" value=(return_to);
            (confirmation_fields(action_path, confirm))
            button.status__menu-item.is-danger[danger] type="submit" { (label) }
        }
    }
}

/// The owner's "who can quote" control (`PATCH interaction_policy` behind a
/// web form): a select preset to the post's current policy plus an apply
/// button, as one menu row.
fn quote_policy_form(
    status: &Status,
    current: &str,
    csrf: &str,
    return_to: &str,
    locale: Locale,
) -> Html {
    html! {
        form.status__menu-form.status__menu-policy method="post"
            action=(format!("/web/statuses/{}/quote_policy", status.id())) {
            input type="hidden" name="csrf" value=(csrf);
            input type="hidden" name="return_to" value=(return_to);
            label.status__menu-policy-label {
                span { (locale.text("compose-quote-policy")) }
                select name="policy" {
                    @for &(value, label_id, _, _) in &QUOTE_POLICIES {
                        option value=(value) selected[value == current] {
                            (locale.text(label_id))
                        }
                    }
                }
            }
            button.status__menu-policy-apply type="submit" {
                (locale.text("status-apply"))
            }
        }
    }
}

/// A status-menu moderation verb (account mute/block, user-level domain
/// block) the JS can flip in place. `data-mod` names the kind; the other
/// `data-mod-*` attributes carry the key matching the affected articles
/// (`account` → `data-author-id`/`data-booster-id`, `domain` → the domain
/// attributes) and the undo direction, so a successful background POST dims
/// the sanctioned account's cards and swaps the button to the inverse verb
/// without leaving the page. A no-JS submit still posts and redirects.
struct ModForm<'a> {
    kind: &'a str,
    action: String,
    undo_action: String,
    label: String,
    undo_label: String,
    account: Option<&'a str>,
    domain: Option<&'a str>,
    confirm: Option<String>,
}

fn moderation_form(form: &ModForm, csrf: &str, return_to: &str) -> Html {
    // Only the confirmed (destructive) direction gets danger styling; the
    // JS drops both together when it flips the form to the undo verb.
    let danger = form.confirm.is_some();
    let form_action = form
        .confirm
        .as_ref()
        .map_or(form.action.as_str(), |_| CONFIRM_PATH);
    html! {
        form.status__menu-form method="post" action=(form_action)
            data-confirm=[form.confirm.as_deref()]
            data-confirm-action=[form.confirm.as_ref().map(|_| form.action.as_str())]
            data-mod=(form.kind)
            data-mod-account=[form.account]
            data-mod-domain=[form.domain]
            data-mod-undo-action=(form.undo_action)
            data-mod-undo-label=(form.undo_label) {
            input type="hidden" name="csrf" value=(csrf);
            input type="hidden" name="return_to" value=(return_to);
            (confirmation_fields(&form.action, form.confirm.as_deref()))
            @if let Some(domain) = form.domain {
                input type="hidden" name="domain" value=(domain);
            }
            button.status__menu-item.is-danger[danger] type="submit" { (form.label) }
        }
    }
}

/// The group-post vote cluster: upvote toggle, score, downvote
/// toggle — Lemmy's ▲ n ▼ — built from the same flip-to-`un` forms as every
/// other action. The upvote rides the favourite store, so a starred group
/// post reads as upvoted everywhere and vice versa.
fn vote_cluster(
    status: &Status,
    csrf: &str,
    return_to: &str,
    locale: Locale,
    show_counts: bool,
) -> Html {
    html! {
        span.status__votes {
            (action_form(status, "upvote", status.favourited(),
                "upvote", None, csrf, return_to, locale))
            @if show_counts { span.status__score title=(locale.text("status-action-score")) { (status.score()) } }
            (action_form(status, "downvote", status.downvoted(),
                "downvote", None, csrf, return_to, locale))
        }
    }
}

/// One toggle action as a POST form. The path flips to the `un`-prefixed
/// endpoint when the action is already active, so a single button both sets
/// and clears the state with JS disabled.
#[allow(
    clippy::too_many_arguments,
    reason = "one flat status action form carrying its rendering context"
)]
fn action_form(
    status: &Status,
    action: &str,
    active: bool,
    icon_name: &str,
    count: Option<i64>,
    csrf: &str,
    return_to: &str,
    locale: Locale,
) -> Html {
    let verb = if active {
        format!("un{action}")
    } else {
        action.to_owned()
    };
    let path = format!("/web/statuses/{}/{verb}", status.id());
    let class = if active {
        "action action__btn is-active"
    } else {
        "action action__btn"
    };
    let action_message = |active| match (action, active) {
        ("reblog", false) => "status-action-boost",
        ("reblog", true) => "status-action-unboost",
        ("favourite", false) => "status-action-favourite",
        ("favourite", true) => "status-action-unfavourite",
        ("bookmark", false) => "status-action-bookmark",
        ("bookmark", true) => "status-action-unbookmark",
        ("upvote", false) => "status-action-upvote",
        ("upvote", true) => "status-action-unupvote",
        ("downvote", false) => "status-action-downvote",
        ("downvote", true) => "status-action-undownvote",
        _ => "status-more-options",
    };
    let message = action_message(active);
    html! {
        form.action-form method="post" action=(path) data-action=(action)
            data-error=(locale.text("status-action-failed")) {
            input type="hidden" name="csrf" value=(csrf);
            input type="hidden" name="return_to" value=(return_to);
            button type="submit" class=(class) aria-pressed=(active)
                aria-label=(action_label(locale, message, count))
                title=(locale.text(message))
                data-inactive-title=(locale.text(action_message(false)))
                data-active-title=(locale.text(action_message(true))) {
                (icon(icon_name))
                @if let Some(n) = count { span.action__count { (n) } }
            }
        }
    }
}

/// The Pleroma emoji-reaction chips under the action bar: one chip
/// per reacted emoji with its count, `me`-highlighted, toggling as a plain
/// POST form. The "add a reaction" picker lives in the action bar; an
/// unreacted post renders the container empty (`:empty` collapses it) so the
/// script has an anchor to swap when the first reaction arrives.
pub(crate) fn reactions_row(status: &Status, ctx: &Ctx) -> Html {
    let base = format!("/web/statuses/{}", status.id());
    reaction_chips_row(
        &base,
        status.reactions(),
        ctx.csrf,
        ctx.return_to,
        ctx.locale,
    )
}

/// The chips row shared by statuses and announcements, keyed by the web verb
/// base path (`/web/statuses/{id}` / `/web/announcements/{id}`): the script
/// toggles at `{base}/(un)react/{name}` and re-fetches `{base}/reactions` to
/// swap the row in place.
pub(crate) fn reaction_chips_row(
    base: &str,
    reactions: &[Value],
    csrf: Option<&str>,
    return_to: &str,
    locale: Locale,
) -> Html {
    html! {
        div.status__reactions data-reactions=(base) {
            @for reaction in reactions {
                (reaction_chip(base, reaction, csrf, return_to, locale))
            }
        }
    }
}

/// One reaction chip. Signed-in viewers get a toggle form (react/unreact by
/// whether they already reacted); anonymous viewers get an inert chip. A
/// remote custom emoji (qualified `shortcode@host` name) toggles too — the
/// server joins the existing reaction, Pleroma-style.
fn reaction_chip(
    base: &str,
    reaction: &Value,
    csrf: Option<&str>,
    return_to: &str,
    locale: Locale,
) -> Html {
    let field = |key: &str| reaction.get(key).and_then(Value::as_str).unwrap_or("");
    let name = field("name");
    let count = reaction.get("count").and_then(Value::as_i64).unwrap_or(0);
    let me = reaction.get("me").and_then(Value::as_bool).unwrap_or(false);
    let url = Some(field("url")).filter(|s| !s.is_empty());
    let face = html! {
        @match url {
            Some(url) => img.reaction__emoji src=(url) alt=(format!(":{name}:")) loading="lazy";,
            None => span.reaction__emoji { (name) },
        }
        span.reaction__count { (count) }
    };
    if let Some(csrf) = csrf {
        let verb = if me { "unreact" } else { "react" };
        html! {
            form.reaction-form method="post"
                action=(format!("{base}/{verb}/{name}")) {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="return_to" value=(return_to);
                button.reaction.is-active[me] type="submit" aria-pressed=(me)
                    data-reaction-name=(name)
                    title=(locale.text(if me {
                        "status-action-remove-reaction"
                    } else {
                        "status-action-react"
                    })) {
                    (face)
                }
            }
        }
    } else {
        html! {
            span.reaction.is-active[me] data-reaction-name=(name) title=(name) { (face) }
        }
    }
}

/// The action-bar link to the full emoji picker. Without JavaScript it opens a
/// categorized server-rendered page; the enhancement intercepts it and opens
/// the same catalog in the composer popup shell. Neither the full Unicode data
/// nor the instance custom-emoji listing is present in an ordinary timeline:
/// both are fetched only on the first popup open. The hidden template form
/// carries the CSRF/return fields for enhanced submissions.
pub(crate) fn reaction_picker(base: &str, csrf: &str, return_to: &str, locale: Locale) -> Html {
    let add_reaction = locale.text("status-action-add-reaction");
    let search_emoji = locale.text("status-search-emoji");
    let query = serde_urlencoded::to_string([("return_to", return_to)]).unwrap_or_default();
    let picker_href = format!("{base}/reaction?{query}");
    html! {
        div.reaction-picker data-reaction-picker data-react-base=(base)
            data-unicode-catalog=(if locale.tag()=="ru" {super::assets::EMOJI_CATALOG_RU_PATH} else {super::assets::EMOJI_CATALOG_PATH}) {
            a.action.action--react href=(picker_href) data-emoji-trigger
                aria-haspopup="true" aria-expanded="false" title=(add_reaction) {
                (icon("emoji"))
                span.visually-hidden { (locale.text("status-action-add-reaction")) }
            }
            div.compose__emoji-pop data-emoji-pop hidden {
                input.compose__emoji-search type="text" data-emoji-search
                    placeholder=(search_emoji) aria-label=(locale.text("status-search-emoji"))
                    autocomplete="off";
                div.compose__emoji-list data-emoji-list {}
            }
            form method="post" hidden data-react-form {
                input type="hidden" name="csrf" value=(csrf);
                input type="hidden" name="return_to" value=(return_to);
            }
        }
    }
}

/// The viewer's posting defaults, surfaced as the composer's initial state so
/// the profile preferences are actually honoured when writing a post.
pub struct ComposeDefaults<'a> {
    pub spoiler_field: bool,
    pub visibility: &'a str,
    pub sensitive: bool,
    pub language: &'a str,
    /// The languages offered by the composer's selector — the user's enabled
    /// set from `/settings/languages`, or the full inventory when unset.
    pub languages: &'a [&'static Language],
    /// `public` | `followers` | `nobody` — the user's default quote policy.
    pub quote_policy: &'a str,
    /// `text/plain` | `text/markdown` | `text/html` — the user's default
    /// composer format (P4).
    pub content_type: &'a str,
    /// The viewer's preference time zone — the zone the Schedule field's
    /// wall-clock value is interpreted in.
    pub time_zone: &'a str,
}

/// State carried back into the composer when it re-renders — the
/// delete-and-redraft flow (`text`/`spoiler_text`), and the server-side
/// preview, which echoes every field so nothing the user entered is lost and
/// shows the rendered post below. All-default = a fresh composer.
#[derive(Default)]
pub struct ComposePrefill<'a> {
    pub place: Option<&'a crate::places::PlaceInput>,
    pub music: Option<&'a plamenu_db::music::Metadata>,
    pub invitation: Option<Html>,
    pub kind: &'a str,
    pub title: &'a str,
    pub event: EventCompose<'a>,
    pub text: &'a str,
    pub spoiler_text: &'a str,
    /// Submitted poll option texts (empty = no poll being composed).
    pub poll_options: &'a [String],
    pub poll_expires_in: Option<i64>,
    pub poll_multiple: bool,
    /// The Schedule field's `datetime-local` value, echoed across a
    /// preview or a failed submit.
    pub scheduled_at: &'a str,
    /// Already-uploaded attachments, as `MediaAttachment` entities — rendered
    /// as removable "Keep" cards (the no-JS media survives a preview as ids).
    pub media: &'a [Value],
    pub available_media: Vec<Value>,
    pub(super) library_filters: super::compose_media::Filters,
    pub(super) library_open: bool,
    /// The rendered preview card (a `Preview` submit produced it); `None` on a
    /// fresh composer or a plain error re-render.
    pub preview: Option<Html>,
    /// An error to surface above the composer (validation failed on submit).
    pub error: Option<&'a str>,
}

/// Event inputs retained across type changes, previews and validation errors.
#[derive(Default)]
pub struct EventCompose<'a> {
    pub start: &'a str,
    pub end: &'a str,
    pub timezone: &'a str,
    pub join_mode: &'a str,
    pub external_url: &'a str,
    pub capacity: &'a str,
    pub status: &'a str,
    pub location: &'a str,
    pub street: &'a str,
    pub locality: &'a str,
    pub region: &'a str,
    pub country: &'a str,
    pub postal_code: &'a str,
    pub online: bool,
}

/// Turns the shared composer into a group submission: the target group,
/// plus the Title and Link fields a forum-style post carries. When present the
/// composer posts to the group (a hidden `group_id`), locks visibility to
/// public (groups only relay public posts) and drops the visibility selector.
pub struct GroupCompose<'a> {
    /// The group account id, submitted as the hidden `group_id`. The
    /// "Posting to …" note is rendered by the page around the form.
    pub id: &'a str,
    /// Prefilled Title / Link values (echoed back on a preview or error).
    pub title: &'a str,
    pub external_url: &'a str,
}

/// Locks the shared composer onto a direct thread: the visibility selector
/// is dropped and a hidden `visibility=direct` field posts instead (the
/// server clamps direct-parent replies regardless — this keeps the form
/// honest), and the composer leads with who will receive the reply plus the
/// private-mention caveats. Participants are ready-made handles ("@user",
/// "@user@host"): the parent's audience minus the viewer. The audience is
/// inherited server-side, so it is displayed rather than prefilled as
/// mention text — deleting a handle from the body would not remove anyone.
pub struct DirectCompose {
    pub participants: Vec<String>,
}

/// The instance posting limits the composer renders to (media slots, poll
/// rows, character counter) — the live `instance_settings` values, so every
/// slot the form shows is actually accepted by `post_status`.
#[derive(Clone, Copy)]
pub struct ComposeLimits {
    pub max_characters: i32,
    /// The cap that applies instead when the long-form kind is ticked.
    pub max_characters_long_form: i32,
    pub max_media_attachments: i32,
    pub poll_max_options: i32,
}

impl ComposeLimits {
    /// A crude browser-side stop for the no-JS form: the weighted count can
    /// only be checked server-side (URLs weigh a fixed 23), so the hard
    /// `maxlength` stays a loose 10× of the real limit — same spirit as the
    /// old hardcoded 500-limit/5000-maxlength pair.
    ///
    /// One textarea serves both kinds, so it has to admit the larger of the two:
    /// a `maxlength` sized for ordinary posts would silently truncate a long-form
    /// draft in the browser, before anything server-side could say so.
    fn textarea_maxlength(self) -> i64 {
        i64::from(self.max_characters)
            .saturating_mul(10)
            .max(i64::from(self.max_characters_long_form))
    }
}

/// The five post visibility levels: value, menu label, glyph name, and the
/// one-line description shown in the composer's visibility menu.
const VISIBILITY_LEVELS: [(&str, &str, &str, &str); 5] = [
    (
        "public",
        "visibility-public",
        "vis-public",
        "visibility-public-help",
    ),
    (
        "unlisted",
        "visibility-unlisted",
        "vis-unlisted",
        "visibility-unlisted-help",
    ),
    (
        "private",
        "visibility-private",
        "vis-private",
        "visibility-private-help",
    ),
    (
        "direct",
        "visibility-direct",
        "vis-direct",
        "visibility-direct-help",
    ),
    (
        "local",
        "visibility-local",
        "vis-local",
        "visibility-local-help",
    ),
];

/// The three post text formats (P4, Pleroma's `content_type`): value, menu
/// label, glyph, and description — what the composer's format menu offers,
/// mirroring the instance's advertised `post_formats`.
const POST_FORMATS: [(&str, &str, &str, &str); 3] = [
    (
        "text/plain",
        "format-plain",
        "fmt-plain",
        "format-plain-help",
    ),
    (
        "text/markdown",
        "format-markdown",
        "fmt-markdown",
        "format-markdown-help",
    ),
    ("text/html", "format-html", "fmt-html", "format-html-help"),
];

/// The three quote policies ("who can quote"): value, menu label, glyph, and
/// description. A non-distributable post ignores it server-side (downgraded to
/// nobody).
const QUOTE_POLICIES: [(&str, &str, &str, &str); 3] = [
    (
        "public",
        "quote-policy-anyone",
        "quote-any",
        "quote-policy-anyone-help",
    ),
    (
        "followers",
        "quote-policy-followers",
        "quote-followers",
        "quote-policy-followers-help",
    ),
    (
        "nobody",
        "quote-policy-only-me",
        "quote-none",
        "quote-policy-only-me-help",
    ),
];

/// An icon-triggered composer menu (visibility, quote policy). Three layers are
/// rendered: a native `<select>` (the submitted value and the no-JS fallback),
/// an icon-only trigger button, and a listbox popup whose options each carry an
/// icon, label and one-line description. CSS shows the native select without JS
/// and the trigger+popup under the `.js` root; `bindComposeMenus` wires the
/// popup to write the chosen value back into the select and refresh the trigger.
fn compose_menu(
    name: &str,
    label: &str,
    selected: &str,
    options: &[(&str, &str, &str, &str)],
    locale: Locale,
) -> Html {
    let list_id = format!("compose-{name}-options");
    let current_glyph = options
        .iter()
        .find(|(value, ..)| *value == selected)
        .or_else(|| options.first())
        .map_or("", |(_, _, glyph, _)| *glyph);
    html! {
        div.compose__menu data-compose-menu {
            label.compose__menu-native {
                span.visually-hidden { (label) }
                select name=(name) {
                    @for &(value, label_id, _, _) in options {
                        option value=(value) selected[value == selected] { (locale.text(label_id)) }
                    }
                }
            }
            button.compose__menu-trigger type="button" data-menu-trigger
                aria-haspopup="listbox" aria-expanded="false"
                aria-controls=(list_id) title=(label) {
                span.compose__menu-icon data-menu-icon { (icon(current_glyph)) }
                span.compose__menu-caret { (icon("chevron")) }
                span.visually-hidden { (label) }
            }
            div.compose__menu-pop id=(list_id) role="listbox" aria-label=(label)
                data-menu-pop hidden {
                @for &(value, label_id, glyph, desc_id) in options {
                    button.compose__menu-option type="button" role="option" tabindex="-1"
                        data-value=(value)
                        aria-selected=(if value == selected { "true" } else { "false" }) {
                        span.compose__menu-option-icon { (icon(glyph)) }
                        span.compose__menu-option-text {
                            span.compose__menu-option-label { (locale.text(label_id)) }
                            span.compose__menu-option-desc { (locale.text(desc_id)) }
                        }
                        span.compose__menu-option-check { (icon("check")) }
                    }
                }
            }
        }
    }
}

/// The `<option>`s for a language `<select>`: every offered language in
/// proper-name form, `selected` preset. A selected code missing from `options`
/// — a language the user disabled, or an unknown code stored through the API —
/// is prepended, so submitting the form untouched never changes the stored
/// value.
fn language_options(options: &[&'static Language], selected: &str) -> Html {
    let missing = !options.iter().any(|language| language.code == selected);
    html! {
        @if missing {
            @match languages::find(selected) {
                Some(language) => option value=(selected) selected { (language.label()) },
                None => option value=(selected) selected { (language_label(selected)) },
            }
        }
        @for language in options {
            option value=(language.code) selected[language.code == selected] {
                (language.label())
            }
        }
    }
}

/// A language picker: a labelled pill over a native `<select>`,
/// shared between the composer and the settings forms. Without JS the native
/// select is the control; under `.js` the pill opens a popup with a search
/// box over the option list, which `bindComposeCombo` builds from the
/// select. The native select stays the submitted value and the no-JS fallback.
pub fn language_combo(
    name: &str,
    label: &str,
    options: &[&'static Language],
    selected: &str,
    locale: Locale,
) -> Html {
    let list_id = format!("compose-{name}-options");
    let current_label = language_label(selected);
    html! {
        div.compose__combo data-compose-combo
            data-empty-label=(locale.text("compose-no-languages")) {
            label.compose__combo-native {
                span.visually-hidden { (label) }
                select name=(name) {
                    (language_options(options, selected))
                }
            }
            button.compose__combo-trigger type="button" data-combo-trigger
                aria-haspopup="listbox" aria-expanded="false"
                aria-controls=(list_id) title=(label) {
                span.compose__combo-label data-combo-label { (current_label) }
                span.compose__combo-caret { (icon("chevron")) }
            }
            div.compose__combo-pop data-combo-pop hidden {
                input.compose__combo-search type="text" data-combo-search
                    placeholder=(locale.text("compose-search-languages"))
                    aria-label=(locale.text("compose-search-languages"))
                    role="combobox" aria-autocomplete="list" aria-expanded="false"
                    aria-controls=(list_id)
                    autocomplete="off";
                ul.compose__combo-list id=(list_id) role="listbox"
                    aria-label=(label) data-combo-list {}
            }
        }
    }
}

/// [`language_combo`] with a leading choice that submits an empty value —
/// for preferences that fall back to another setting when unset (the
/// translate-to language follows the default posting language).
pub fn language_combo_optional(
    locale: crate::web::i18n::Locale,
    name: &str,
    label: &str,
    options: &[&'static Language],
    selected: Option<&str>,
    none_label: &str,
) -> Html {
    language_combo_optional_with_id(
        locale,
        name,
        label,
        options,
        selected,
        none_label,
        &format!("compose-{name}-options"),
        false,
    )
}

/// Scoped picker IDs allow separate video metadata and caption forms on one page.
#[expect(
    clippy::too_many_arguments,
    reason = "shared picker carries its locale, selection and accessibility IDs"
)]
pub(super) fn language_combo_optional_with_id(
    locale: crate::web::i18n::Locale,
    name: &str,
    label: &str,
    options: &[&'static Language],
    selected: Option<&str>,
    none_label: &str,
    list_id: &str,
    required: bool,
) -> Html {
    let current_label = match selected {
        Some(code) => language_label(code),
        None => none_label.to_owned(),
    };
    html! {
        div.compose__combo data-compose-combo data-required-label=[required.then_some(none_label)] {
            label.compose__combo-native {
                span.visually-hidden { (label) }
                select name=(name) required[required] {
                    option value="" selected[selected.is_none()] { (none_label) }
                    @match selected {
                        Some(code) => (language_options(options, code)),
                        None => @for language in options {
                            option value=(language.code) { (language.label()) }
                        },
                    }
                }
            }
            button.compose__combo-trigger type="button" data-combo-trigger
                aria-haspopup="listbox" aria-expanded="false"
                aria-controls=(list_id) title=(label) {
                span.compose__combo-label data-combo-label { (current_label) }
                span.compose__combo-caret { (icon("chevron")) }
            }
            @if required {
                span.settings-field__hint data-combo-validation role="alert" hidden {}
            }
            div.compose__combo-pop data-combo-pop hidden {
                input.compose__combo-search type="text" data-combo-search
                    placeholder=(locale.text("ui-view-search-languages")) aria-label=(locale.text("ui-view-search-languages"))
                    role="combobox" aria-autocomplete="list" aria-expanded="false"
                    aria-controls=(list_id)
                    autocomplete="off";
                ul.compose__combo-list id=(list_id) role="listbox"
                    aria-label=(label) data-combo-list {}
            }
        }
    }
}

/// The custom-emoji picker: a toolbar button opening a searchable,
/// category-grouped grid of the instance's picker emoji that inserts
/// `:shortcode:` at the caret. Inserting into a textarea is inherently a
/// JavaScript act, so there is no no-JS variant — the trigger shares the
/// `.compose__tool` class that only shows under the `.js` root, and without
/// JS shortcodes are simply typed by hand. `bindComposeEmoji` fills the popup
/// from `GET /api/v1/custom_emojis` on first open.
fn compose_emoji_picker(locale: Locale) -> Html {
    html! {
        div.compose__emoji data-compose-emoji {
            button.compose__tool type="button" data-emoji-trigger
                aria-haspopup="true" aria-expanded="false"
                title=(locale.text("compose-insert-emoji")) {
                (icon("emoji"))
                span.visually-hidden { (locale.text("compose-insert-emoji")) }
            }
            div.compose__emoji-pop data-emoji-pop hidden {
                input.compose__emoji-search type="text" data-emoji-search
                    placeholder=(locale.text("compose-search-emoji"))
                    aria-label=(locale.text("compose-search-emoji"))
                    autocomplete="off";
                div.compose__emoji-list data-emoji-list {}
            }
        }
    }
}

/// A toolbar icon button that toggles a collapsible composer section
/// (`section` names its `data-compose-section`). Hidden without JavaScript —
/// the section it controls stays visible in that case — so it only appears once
/// the toggle behaviour is wired up.
fn compose_toggle(section: &str, glyph: &str, label: &str) -> Html {
    html! {
        button.compose__tool type="button"
            data-compose-toggle=(section) title=(label) aria-expanded="false" {
            (icon(glyph))
            span.visually-hidden { (label) }
        }
    }
}

/// The full compose editor — the single composer used everywhere a post is
/// written (the `/compose` page and inline replies in a thread): content
/// warning, per-attachment media with alt text, a sensitive toggle, language,
/// visibility, quote/reply context and a poll builder.
///
/// Laid out in the familiar Mastodon shape: the post text on top, the
/// content-warning / media / poll groups around it, and a footer toolbar with
/// icon buttons, the visibility/quote/language selectors, a live character
/// counter and the publish button. Works without JavaScript — the groups are
/// then always visible; JS collapses them behind the toolbar's toggle buttons,
/// auto-grows the textarea and drives the weighted character counter.
/// One already-uploaded attachment as a removable card: a thumbnail, a "Keep"
/// checkbox carrying its `media_id`, and an editable alt-text field. Unchecking
/// Keep drops it on the next submit. Shared by the edit composer and the
/// new-post composer's preview, so an attachment survives a no-JS preview
/// as an id and can still be removed afterward.
fn inline_placement_control(name: &str, article: bool, locale: Locale) -> Html {
    html! {
        fieldset.compose__inline-placement data-compose-article-only
            hidden[!article] disabled[!article] {
            label.compose__inline {
                input type="hidden" name=(name) value="false";
                input type="checkbox" name=(name) value="true";
                span { (locale.text("compose-inline-image")) }
            }
            small { (locale.text("compose-inline-image-help")) }
        }
    }
}

fn attachment_keep_control(id: &str, fixed: bool, locale: Locale) -> Html {
    html! {
        @if fixed {
            input type="hidden" name="media_keep[]" value=(id);
            p.compose__media-note { (locale.text("videos-file-locked")) }
        } @else {
            label.compose__inline {
                input type="checkbox" name="media_keep[]" value=(id) checked;
                span { (locale.text("compose-keep")) }
            }
        }
    }
}

fn attachment_keep_row(item: &Value, locale: Locale, article: bool, fixed: bool) -> Html {
    let id = item.get("id").and_then(Value::as_str).unwrap_or_default();
    let url = item.get("url").and_then(Value::as_str).unwrap_or_default();
    let preview = item
        .get("preview_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let alt = item
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let transcript = item
        .get("transcript")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let decorative = item
        .get("decorative")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let audio_described = item
        .get("audio_described")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let visuals_conveyed_in_audio = item
        .get("visuals_conveyed_in_audio")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_captions = item
        .get("caption_url")
        .and_then(Value::as_str)
        .is_some_and(|url| !url.is_empty());
    let kind = item.get("type").and_then(Value::as_str).unwrap_or_default();
    html! {
        div.edit-media__row {
            @match preview {
                Some(preview) => {
                    img.edit-media__thumb src=(preview) alt="" loading="lazy";
                }
                None => a.edit-media__thumb.edit-media__thumb--file
                    aria-label=(locale.text("compose-open-attachment"))
                    href=(url) target="_blank" rel="noopener noreferrer" {
                    (icon("upload"))
                }
            }
            div.edit-media__fields {
                (attachment_keep_control(id, fixed, locale))
                label.compose__field {
                    span.visually-hidden { (locale.text("compose-alt-text")) }
                    input type="text" name=(format!("media_alt_{id}"))
                        value=(alt) maxlength="1500"
                        placeholder=(locale.text("compose-alt-description"));
                }
                @if matches!(kind, "image" | "gifv") {
                    label.compose__inline {
                        input type="hidden" name=(format!("media_decorative_{id}")) value="false";
                        input type="checkbox" name=(format!("media_decorative_{id}")) value="true"
                            checked[decorative];
                        span { (locale.text("compose-decorative")) }
                    }
                    @if alt.is_empty() && !decorative {
                        p.compose__media-note { (locale.text("compose-description-missing")) }
                    }
                    (inline_placement_control(&format!("media_inline_{id}"), article, locale))
                }
                @if matches!(kind, "audio" | "video") {
                    label.compose__field {
                        span { (locale.text("compose-transcript")) }
                        textarea name=(format!("media_transcript_{id}")) rows="3"
                            maxlength="50000"
                            placeholder=(locale.text("compose-transcript-description")) {
                            (transcript)
                        }
                    }
                }
                @if kind == "video" && has_captions {
                    p.compose__media-note { (locale.text("compose-captions-attached")) }
                }
                @if kind == "video" {
                    label.compose__field {
                        span { (locale.text("compose-visual-audio")) }
                        select name=(format!("media_visual_audio_{id}")) {
                            option value="" selected[!audio_described && !visuals_conveyed_in_audio] {
                                (locale.text("compose-visual-audio-none"))
                            }
                            option value="audio_description" selected[audio_described] {
                                (locale.text("compose-audio-described"))
                            }
                            option value="soundtrack" selected[visuals_conveyed_in_audio] {
                                (locale.text("compose-visuals-in-audio"))
                            }
                        }
                    }
                }
            }
        }
    }
}

fn event_compose_dates(
    event: &EventCompose,
    active: bool,
    default_zone: &str,
    locale: Locale,
) -> Html {
    let zone = if event.timezone.is_empty() {
        default_zone
    } else {
        event.timezone
    };
    html! {
        fieldset.compose__type-fields.compose__event-dates data-compose-event-fields hidden[!active] disabled[!active] {
            label.compose__field {
                span.compose__legend { (locale.text("compose-event-start")) }
                input type="datetime-local" name="event_start" value=(event.start) required;
            }
            label.compose__field {
                span.compose__legend { (locale.text("compose-event-end")) }
                input type="datetime-local" name="event_end" value=(event.end);
            }
            label.compose__field {
                span.compose__legend { (locale.text("compose-event-venue-zone")) }
                select name="event_timezone" data-compose-timezone {
                    @for (name, label) in super::clock::event_zone_options(event.start) {
                        option value=(name) selected[name == zone] { (label) }
                    }
                }
            }
        }
    }
}

fn event_compose_details(event: &EventCompose, active: bool, locale: Locale) -> Html {
    html! {
        fieldset.compose__type-fields.compose__event-body data-compose-event-fields hidden[!active] disabled[!active] {
            label.compose__inline {
                span { (locale.text("compose-event-join-mode")) }
                select name="event_join_mode" {
                    option value="free" selected[event.join_mode == "free" || event.join_mode.is_empty()] { (locale.text("compose-event-join-free")) }
                    option value="restricted" selected[event.join_mode == "restricted"] {
                        (locale.text("compose-event-join-restricted"))
                    }
                    option value="invite" selected[event.join_mode == "invite"] { (locale.text("compose-event-join-invite")) }
                    option value="external" selected[event.join_mode == "external"] { (locale.text("compose-event-join-external")) }
                }
            }
            fieldset.compose__type-fields data-compose-external-fields {
              label.compose__field {
                span.compose__legend {
                    (locale.text("compose-event-external-url"))
                }
                input type="url" name="event_external_url" value=(event.external_url) autocomplete="off";
              }
            }
            label.compose__field {
                span.compose__legend { (locale.text("compose-event-capacity")) }
                input type="number" name="event_capacity" value=(event.capacity) min="1" step="1";
                span.compose__hint { (locale.text("compose-event-capacity-hint")) }
            }
            label.compose__inline {
                input type="checkbox" name="event_online" value="true" checked[event.online];
                span { (locale.text("compose-event-online")) }
            }
            label.compose__field {
                span.compose__legend { (locale.text("compose-event-venue")) }
                input type="text" name="event_location" value=(event.location) autocomplete="off"
                    placeholder=(locale.text("compose-event-venue-placeholder"));
            }
            div.compose__event-address {
                label.compose__field {
                    span.compose__legend { (locale.text("compose-event-street")) }
                    input type="text" name="event_street" value=(event.street) autocomplete="off";
                }
                label.compose__field {
                    span.compose__legend { (locale.text("compose-event-locality")) }
                    input type="text" name="event_locality" value=(event.locality) autocomplete="off";
                }
                label.compose__field {
                    span.compose__legend { (locale.text("compose-event-region")) }
                    input type="text" name="event_region" value=(event.region) autocomplete="off";
                }
                label.compose__field {
                    span.compose__legend { (locale.text("compose-event-postal-code")) }
                    input type="text" name="event_postal_code" value=(event.postal_code) autocomplete="off";
                }
                label.compose__field {
                    span.compose__legend { (locale.text("compose-event-country")) }
                    input type="text" name="event_country" value=(event.country) autocomplete="off";
                }
            }
            label.compose__inline {
                span { (locale.text("compose-event-status")) }
                select name="event_status" {
                    option value="CONFIRMED" selected[event.status == "CONFIRMED" || event.status.is_empty()] {
                        (locale.text("compose-event-status-confirmed"))
                    }
                    option value="TENTATIVE" selected[event.status == "TENTATIVE"] {
                        (locale.text("compose-event-status-tentative"))
                    }
                }
            }
        }
    }
}

pub(super) const COMPOSE_KINDS: [(&str, &str, &str); 6] = [
    ("note", "compose-kind-note", "/compose"),
    ("article", "compose-kind-article", "/compose?kind=article"),
    ("event", "compose-event", "/compose?kind=event"),
    ("audio", "compose-kind-audio", "/compose?kind=audio"),
    ("video", "media-create-video", "/videos/upload"),
    ("live", "media-create-live", "/videos/live/new"),
];

fn compose_kind_picker(locale: Locale, active: &str, group: bool) -> Html {
    html! {
        label.compose__kind {
            span { (locale.text("compose-post-type")) }
            select name="post_kind" data-compose-kind {
                @for (kind, label, href) in COMPOSE_KINDS {
                    @if !group || matches!(kind, "note" | "article") {
                        option data-href=(href) value=(kind) selected[kind == active] { (locale.text(label)) }
                    }
                }
            }
        }
    }
}

pub(super) fn media_composer(locale: Locale, active: &str, editor: &Html) -> Html {
    html! {
        section.column {
            h1 { (locale.text("compose-new")) }
            div.compose-form.video-form {
                form.compose__type-row method="get" action="/compose/type" data-compose-navigation {
                    (compose_kind_picker(locale, active, false))
                    button type="submit" { (locale.text("compose-change-type")) }
                }
                (editor)
            }
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)] // one flat form covering every compose surface
pub fn full_compose_form(
    csrf: &str,
    reply: Option<&str>,
    quote: Option<&str>,
    group: Option<&GroupCompose>,
    direct: Option<&DirectCompose>,
    defaults: &ComposeDefaults,
    limits: ComposeLimits,
    prefill: &ComposePrefill,
    locale: Locale,
) -> Html {
    let kind = match (reply.is_some(), prefill.kind) {
        (false, "audio") => "audio",
        (false, "article") => "article",
        (false, "event") => "event",
        (false, "video") => "video",
        (false, "live") => "live",
        _ => "note",
    };
    let placeholder_id = if quote.is_some() {
        "compose-placeholder-quote"
    } else if reply.is_some() {
        "compose-placeholder-reply"
    } else if group.is_some() {
        "compose-placeholder-group"
    } else {
        "compose-placeholder-new"
    };
    let note_placeholder = locale.text(placeholder_id);
    let placeholder = match kind {
        "audio" => locale.text("compose-placeholder-audio"),
        "article" => locale.text("compose-placeholder-article"),
        "event" => locale.text("compose-placeholder-event"),
        _ => note_placeholder.clone(),
    };
    // Attachments already uploaded (a prior preview) take slots away from the
    // no-JS file-input list; the remainder can still be added.
    let attached = i32::try_from(prefill.media.len()).unwrap_or(i32::MAX);
    let media_slots = (limits.max_media_attachments - attached).max(0);
    let poll_expires = prefill.poll_expires_in.unwrap_or(86_400);
    let poll_option = |index: i32| -> &str {
        usize::try_from(index)
            .ok()
            .and_then(|i| prefill.poll_options.get(i))
            .map_or("", String::as_str)
    };
    let numbered = |id: &str, number: i32| {
        let mut args = FluentArgs::new();
        args.set("number", number);
        locale.text_with(id, &args)
    };
    let participants = direct.map(|direct| {
        let mut args = FluentArgs::new();
        args.set("participants", direct.participants.join(", "));
        locale.text_with("compose-private-participants", &args)
    });
    let schedule_help = {
        let mut args = FluentArgs::new();
        args.set(
            "zone",
            ViewerClock::of(Some(defaults.time_zone), locale).label(),
        );
        locale.text_with("compose-schedule-help", &args)
    };
    html! {
        form.compose-form data-compose
            data-i18n-media-add=(locale.text("compose-media-add"))
            data-i18n-audio-add=(locale.text("compose-audio-add"))
            data-i18n-audio-file=(locale.text("compose-audio-file-error"))
            data-i18n-audio-description=(locale.text("compose-audio-attachment-description"))
            data-i18n-media-drop-help=(locale.text("compose-media-drop-help"))
            data-i18n-media-details=(locale.text("compose-media-details"))
            data-i18n-alt-description=(locale.text("compose-alt-description"))
            data-i18n-alt-named=(locale.text("compose-alt-named-template"))
            data-i18n-decorative=(locale.text("compose-decorative"))
            data-i18n-transcript=(locale.text("compose-transcript"))
            data-i18n-transcript-description=(locale.text("compose-transcript-description"))
            data-i18n-captions=(locale.text("compose-captions"))
            data-i18n-visual-audio=(locale.text("compose-visual-audio"))
            data-i18n-visual-audio-none=(locale.text("compose-visual-audio-none"))
            data-i18n-audio-described=(locale.text("compose-audio-described"))
            data-i18n-visuals-in-audio=(locale.text("compose-visuals-in-audio"))
            data-i18n-remove-named=(locale.text("compose-remove-named-template"))
            data-i18n-insert-inline=(locale.text("compose-insert-inline"))
            data-i18n-inline-inserted=(locale.text("compose-inline-inserted"))
            data-i18n-add-option=(locale.text("compose-add-option"))
            data-i18n-remove-option=(locale.text("compose-remove-option"))
            data-i18n-poll-choice=(locale.text("compose-poll-choice-template"))
            data-i18n-poll-option=(locale.text("compose-poll-option-template"))
            data-i18n-preview-failed=(locale.text("compose-preview-failed"))
            method="post" action="/web/compose"
            enctype="multipart/form-data" {
            input type="hidden" name="csrf" value=(csrf);
            @if let Some(id) = reply { input type="hidden" name="in_reply_to_id" value=(id); }
            @if let Some(id) = quote { input type="hidden" name="quoted_status_id" value=(id); }
            // A group submission carries the target group and posts public (a
            // group only relays public posts); the visibility selector is
            // dropped from the toolbar below.
            @if let Some(group) = group {
                input type="hidden" name="group_id" value=(group.id);
                input type="hidden" name="visibility" value="public";
            }
            // A direct-thread reply is likewise locked (hidden field, not a
            // disabled select — a disabled control submits nothing).
            @if group.is_none() && direct.is_some() {
                input type="hidden" name="visibility" value="direct";
            }

            @if reply.is_none() {
                div.compose__type-row {
                    (compose_kind_picker(locale, kind, group.is_some()))
                    noscript {
                        button type="submit" name="op" value="change_kind" formnovalidate {
                            (locale.text("compose-change-type"))
                        }
                    }
                }
            } @else {
                input type="hidden" name="post_kind" value="note";
            }

            div.compose__workflow data-compose-workflow hidden[!matches!(kind,"video"|"live")] {
                p data-compose-workflow-hint data-video=(locale.text("compose-video-workflow")) data-live=(locale.text("compose-live-workflow")) {(locale.text(if kind=="live" {"compose-live-workflow"} else {"compose-video-workflow"}))}
                a.button data-compose-workflow-link href=(if kind=="live" {"/videos/live/new"} else {"/videos/upload"}) {(locale.text("compose-continue"))}
                p.compose__hint {(locale.text("compose-attachment-hint"))}
            }
            @if let Some(invitation) = &prefill.invitation { (invitation) }
            div.compose.compose--full.compose--direct[direct.is_some()] data-compose-editor hidden[matches!(kind,"video"|"live")] {
                // A submit that failed validation re-renders the whole composer with
                // this banner rather than the old bare error page.
                @if let Some(error) = prefill.error {
                    p.compose__error role="alert" tabindex="-1" autofocus { (error) }
                }

                // Who a private mention reaches, up front — the "who's included"
                // line Mastodon's own issue tracker keeps asking for — plus the
                // battle-tested caveats.
                @if let Some(direct) = direct {
                    aside.compose__direct data-compose-direct {
                        p.compose__direct-title {
                            (icon("vis-direct")) " " (locale.text("compose-private-title"))
                        }
                        p.compose__direct-participants {
                            @if direct.participants.is_empty() {
                                (locale.text("compose-private-only-you"))
                            } @else {
                                (participants.as_deref().unwrap_or_default())
                            }
                        }
                        p.compose__direct-hint { (locale.text("compose-private-hint")) }
                    }
                }

                fieldset.compose__type-fields data-compose-title-fields
                    hidden[kind == "note" && group.is_none()]
                    disabled[kind == "note" && group.is_none()] {
                    label.compose__field {
                        span.compose__legend data-compose-title-label
                            data-note=(locale.text("compose-title"))
                            data-audio=(locale.text("compose-audio-title"))
                            data-article=(locale.text("compose-long-form-title"))
                            data-event=(locale.text("compose-event-title")) {
                            (locale.text(match kind {"audio" => "compose-audio-title", "event" => "compose-event-title", _ => "compose-title"}))
                        }
                        input type="text" name="title" value=(group.map_or(prefill.title, |g| g.title))
                            maxlength="200" autocomplete="off" data-compose-title
                            required[kind != "note"];
                    }
                }
                @if let Some(group) = group {
                    div.compose__group-fields data-compose-group {
                        label.compose__field {
                            span.compose__legend { (locale.text("compose-link")) }
                            input type="url" name="external_url" value=(group.external_url)
                                autocomplete="off" data-compose-link
                                placeholder=(locale.text("compose-link-placeholder"));
                        }
                    }
                }
                @if reply.is_none() {
                    (event_compose_dates(&prefill.event, kind == "event", defaults.time_zone, locale))
                }

                // Content warning — above the text, like Mastodon. Collapsed behind
                // the toolbar's CW toggle with JS; always shown without it.
                div.compose__section data-compose-section="cw" data-default-open[defaults.spoiler_field] {
                    label.compose__field {
                        span.compose__legend { (locale.text("compose-content-warning")) }
                        input type="text" name="spoiler_text" data-compose-spoiler
                            value=(prefill.spoiler_text)
                            placeholder=(locale.text("compose-content-warning-placeholder"));
                    }
                }

                // The post body. No `required`: the backend accepts media-only
                // posts (empty text + attachments), so the form must too.
                label.compose__field.compose__text {
                    span.compose__legend.visually-hidden[kind == "note"] data-compose-body-label
                        data-note=(locale.text("compose-post-text"))
                        data-audio=(locale.text("compose-audio-description"))
                        data-article=(locale.text("compose-article-body"))
                        data-event=(locale.text("compose-event-description")) {
                        (locale.text(match kind { "audio" => "compose-audio-description", "article" => "compose-article-body", "event" => "compose-event-description", _ => "compose-post-text" }))
                    }
                    textarea name="status" rows=(if kind == "article" { 12 } else { 5 }) data-autogrow
                        maxlength=(limits.textarea_maxlength())
                        data-max-chars=(limits.max_characters)
                        data-max-chars-long-form=(limits.max_characters_long_form)
                        data-placeholder-note=(note_placeholder)
                        data-placeholder-audio=(locale.text("compose-placeholder-audio"))
                        data-placeholder-article=(locale.text("compose-placeholder-article"))
                        data-placeholder-event=(locale.text("compose-placeholder-event"))
                        placeholder=(placeholder) { (prefill.text) }
                }

                // Attachments uploaded on a prior preview: always-visible
                // removable cards, not a collapsible section — you can drop any
                // before posting. The no-JS path carries media across a preview as
                // these ids; JS keeps its own file list and never reaches here.
                @if !prefill.media.is_empty() {
                    div.compose__edit-media {
                        span.compose__legend { (locale.text("compose-attachments")) }
                        @for item in prefill.media {
                            (attachment_keep_row(item, locale, kind == "article", false))
                        }
                    }
                }

                div.compose__section.is-open data-compose-section="media"
                    data-media-max=(media_slots) {
                    span.compose__legend { (locale.text("compose-media")) }
                    div.compose__media-body {
                        // The static slots are the no-JS fallback: one file input
                        // per remaining attachment, each with its own alt text. The
                        // alt input precedes its file input so the handler can pair
                        // them (`media_alt[]` applies to the `media[]` part that
                        // follows it); empty slots are skipped on submit. Under the
                        // `.js` root the media manager removes this block and drives a
                        // dynamic list instead, preserving the same submit
                        // order so the backend parsing is unchanged.
                        @if media_slots > 0 {
                            div.compose__media-static data-media-static {
                                @for index in 0..(if kind=="audio" {(1-attached).max(0)} else {media_slots}) {
                                    div.compose__media-slot {
                                        label.compose__field {
                                            span.visually-hidden {
                                                (numbered("compose-alt-file", index + 1))
                                            }
                                            input type="text" name="media_alt[]" maxlength="1500"
                                                placeholder=(numbered("compose-alt-file", index + 1));
                                        }
                                        label.compose__inline {
                                            input type="hidden" name="media_decorative[]" value="false";
                                            input type="checkbox" name="media_decorative[]" value="true";
                                            span { (locale.text("compose-decorative-image")) }
                                        }
                                        label.compose__field {
                                            span { (locale.text("compose-transcript")) }
                                            textarea name="media_transcript[]" rows="3" maxlength="50000"
                                                placeholder=(locale.text("compose-transcript-description")) {}
                                        }
                                        label.compose__field {
                                            span { (locale.text("compose-captions")) }
                                            input type="file" name="media_captions[]" accept=".vtt,text/vtt";
                                        }
                                        label.compose__field {
                                            span { (locale.text("compose-visual-audio")) }
                                            select name="media_visual_audio[]" {
                                                option value="" {
                                                    (locale.text("compose-visual-audio-none"))
                                                }
                                                option value="audio_description" {
                                                    (locale.text("compose-audio-described"))
                                                }
                                                option value="soundtrack" {
                                                    (locale.text("compose-visuals-in-audio"))
                                                }
                                            }
                                        }
                                        (inline_placement_control("media_inline[]", kind == "article", locale))
                                        label.compose__field {
                                            span.visually-hidden {
                                                (numbered("compose-file", index + 1))
                                            }
                                            input type="file" name="media[]"
                                                accept=(if kind=="audio" {"audio/*"} else {"image/*,video/*,audio/*"});
                                        }
                                    }
                                }
                            }
                        }
                        (super::compose_media::picker(&prefill.available_media,&prefill.library_filters,prefill.library_open,locale))
                        label.compose__inline data-compose-sensitive {
                            input type="hidden" name="sensitive" value="false";
                            input type="checkbox" name="sensitive" value="true"
                                checked[defaults.sensitive];
                            span { (locale.text("compose-sensitive")) }
                        }
                    }
                }

                fieldset.compose__type-fields data-compose-audio-only hidden[kind != "audio"] disabled[kind != "audio"] {
                    legend.visually-hidden {(locale.text("music-metadata"))}
                    details.compose__music-details {
                        summary {(locale.text("music-metadata-more"))}
                        (music_fields(&prefill.music.cloned().unwrap_or_default(), locale))
                    }
                }

                fieldset.compose__section.compose__type-fields data-compose-section="poll"
                    data-compose-note-only hidden[kind != "note"] disabled[kind != "note"]
                    data-poll-max=(limits.poll_max_options) {
                    span.compose__legend { (locale.text("compose-poll")) }
                    div.compose__poll-body {
                        // No-JS fallback: a static option row per allowed choice,
                        // empties dropped on submit. Under `.js` the poll builder
                        // removes this block and drives a dynamic add/remove list
                        // that grows up to `data-poll-max`.
                        div.compose__poll-static data-poll-static {
                            @for index in 0..limits.poll_max_options {
                                label.compose__field {
                                    span.visually-hidden {
                                        (numbered("compose-poll-option", index + 1))
                                    }
                                    input type="text" name="poll_options[]" maxlength="50"
                                        value=(poll_option(index))
                                        placeholder=(numbered("compose-poll-choice", index + 1));
                                }
                            }
                        }
                        div.compose__poll-controls {
                            label.compose__inline {
                                span { (locale.text("compose-poll-duration")) }
                                select name="poll_expires_in" {
                                    option value="3600" selected[poll_expires == 3600] {
                                        (locale.text("compose-poll-hour-one"))
                                    }
                                    option value="21600" selected[poll_expires == 21_600] {
                                        (locale.text("compose-poll-hour-six"))
                                    }
                                    option value="86400" selected[poll_expires == 86_400] {
                                        (locale.text("compose-poll-day-one"))
                                    }
                                    option value="259200" selected[poll_expires == 259_200] {
                                        (locale.text("compose-poll-day-three"))
                                    }
                                    option value="604800" selected[poll_expires == 604_800] {
                                        (locale.text("compose-poll-week-one"))
                                    }
                                }
                            }
                            label.compose__inline {
                                input type="checkbox" name="poll_multiple" value="true"
                                    checked[prefill.poll_multiple];
                                span { (locale.text("compose-poll-multiple")) }
                            }
                        }
                    }
                }

                @if reply.is_none() {
                    (event_compose_details(&prefill.event, kind == "event", locale))
                    @if direct.is_none() {
                        (advanced_options(prefill.place, Some(kind), group.is_some(), locale))
                    }
                }

                // Schedule for later: a filled time queues the draft instead
                // of publishing. Group posts can't be scheduled (membership is
                // checked at publish time), so the group composer drops the field.
                @if group.is_none() {
                    fieldset.compose__section.compose__type-fields data-compose-section="schedule"
                        data-compose-schedulable hidden[matches!(kind,"event"|"audio")] disabled[matches!(kind,"event"|"audio")] {
                        span.compose__legend { (locale.text("compose-schedule")) }
                        div.compose__schedule-body {
                            label.compose__inline {
                                span { (locale.text("compose-publish-at")) }
                                input type="datetime-local" name="scheduled_at"
                                    value=(prefill.scheduled_at);
                            }
                            span.compose__hint {
                                (schedule_help) " "
                                a href="/settings/scheduled" {
                                    (locale.text("compose-scheduled-posts"))
                                }
                            }
                        }
                    }
                }

                @if reply.is_some() && group.is_none() && direct.is_none() {
                    p.compose__hint data-audience-warning=(defaults.visibility) role="status" {
                        (locale.text("compose-reply-audience"))
                    }
                }
                div.compose__toolbar {
                    div.compose__tools {
                        span data-compose-note-only hidden[kind != "note"] {
                            (compose_toggle("poll", "poll", &locale.text("compose-poll")))
                        }
                        @if group.is_none() {
                            span data-compose-schedulable hidden[matches!(kind,"event"|"audio")] {
                                (compose_toggle("schedule", "calendar", &locale.text("compose-schedule-later")))
                            }
                        }
                        (compose_toggle("cw", "alert", &locale.text("compose-content-warning")))
                        (compose_emoji_picker(locale))
                        // Groups only relay public posts and a direct-thread reply
                        // stays direct, so both lock the visibility selector away
                        // (a hidden field is emitted at the top instead).
                        @if group.is_none() && direct.is_none() {
                            (compose_menu("visibility", &locale.text("compose-visibility"),
                                defaults.visibility, &VISIBILITY_LEVELS, locale))
                        }
                        (compose_menu("quote_policy", &locale.text("compose-quote-policy"),
                            defaults.quote_policy, &QUOTE_POLICIES, locale))
                        (compose_menu("content_type", &locale.text("compose-text-format"),
                            defaults.content_type, &POST_FORMATS, locale))
                        (language_combo("language", &locale.text("compose-post-language"),
                            defaults.languages, defaults.language, locale))
                    }
                    div.compose__actions {
                        span.compose__count data-compose-count aria-hidden="true" {}
                        // Preview is first, so an accidental Enter previews (safe)
                        // rather than posts; both carry an explicit `op`.
                        button.compose__preview-btn type="submit" name="op" value="preview"
                            formnovalidate data-compose-preview-btn {
                                (locale.text("compose-preview"))
                            }
                        button.compose__publish type="submit" name="op" value="post" {
                            @if group.is_some() { (locale.text("compose-post-to-group")) }
                            @else if reply.is_some() { (locale.text("compose-reply")) }
                            @else { (locale.text("compose-publish")) }
                        }
                    }
                }
            }
        }
        // The rendered post, shown below the composer after a preview. Always
        // present so the JS enhancement has a stable target to fill in place.
        section.compose__preview data-compose-preview {
            @if let Some(preview) = &prefill.preview {
                h2.compose__preview-heading { (locale.text("compose-preview")) }
                (preview)
            }
        }
    }
}

fn music_fields(metadata: &plamenu_db::music::Metadata, locale: Locale) -> Html {
    html! {
        @for (name, key, value) in [
            ("music_artist", "music-artist", metadata.artist.as_str()),
            ("music_album", "music-album", metadata.album.as_str()),
        ] {
            label.compose__field { span.compose__legend {(locale.text(key))}
                input type="text" name=(name) value=(value) maxlength="200";
            }
        }
        (music_extra_fields(metadata, locale))
    }
}

fn music_extra_fields(metadata: &plamenu_db::music::Metadata, locale: Locale) -> Html {
    html! {
        label.compose__field { span.compose__legend {(locale.text("music-genre"))}
            input type="text" name="music_genre" value=(metadata.genre) maxlength="200";
        }
        @for (name, key, value) in [
            ("music_release_year", "music-year", metadata.release_year),
            ("music_track_number", "music-track-number", metadata.track_number),
            ("music_disc_number", "music-disc-number", metadata.disc_number),
        ] {
            label.compose__field {span.compose__legend {(locale.text(key))}
                input type="number" name=(name) value=(value.map_or_default(|n|n.to_string())) min="1" max="9999";
            }
        }
        label.compose__field {span.compose__legend {(locale.text("music-mbid"))}
            input type="text" name="music_musicbrainz_id" value=(metadata.musicbrainz_id.as_deref().unwrap_or_default()) maxlength="36";
        }
    }
}

/// The composer in edit mode: the same shell as [`full_compose_form`]
/// prefilled from the post's raw source, submitting to
/// `POST /web/statuses/{id}/edit`. What an edit cannot change stays out of the
/// form: visibility is a static chip (Mastodon locks it after posting) and no
/// new media or polls can be added — attachments are kept/removed via
/// checkboxes, each with an editable alt text.
pub struct EditComposePrefill<'a> {
    pub place: &'a crate::places::PlaceInput,
    pub music: Option<&'a plamenu_db::music::Metadata>,
    pub title: Option<&'a str>,
    pub text: &'a str,
    pub spoiler_text: &'a str,
    pub sensitive: bool,
    pub content_type: &'a str,
    pub language: &'a str,
    pub quote_policy: &'a str,
    pub media: &'a [Value],
    pub preview: Option<Html>,
    pub error: Option<&'a str>,
}

/// A new post has type-specific compatibility guidance. On edit only
/// the location can change, so keep that form's disclosure focused on it.
fn advanced_options(
    input: Option<&crate::places::PlaceInput>,
    kind: Option<&str>,
    group: bool,
    locale: Locale,
) -> Html {
    let event = kind == Some("event");
    let country = input.map_or("", |v| v.country_code.as_str());
    let town = input
        .and_then(|v| v.locality.as_deref())
        .unwrap_or_default();
    let label = [town, country]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    html! {
        details.compose__advanced {
            summary {
                (locale.text("compose-advanced"))
                span.compose__place-summary data-place-summary hidden[event || label.is_empty()] {
                    (icon("map-pin")) bdi dir="auto" { (label) }
                }
            }
            fieldset.compose__type-fields.compose__place data-compose-place hidden[event] disabled[event] {
                legend.compose__legend { (locale.text("compose-place")) }
                div.compose__place-fields {
                    label.compose__field {
                        span.compose__legend { (locale.text("compose-place-country")) }
                        select name="place_country" autocomplete="off" {
                            option value="" { (locale.text("compose-place-none")) }
                            @for code in crate::places::COUNTRIES.split_ascii_whitespace() {
                                option value=(code) selected[code.eq_ignore_ascii_case(country)] { (code) }
                            }
                        }
                    }
                    label.compose__field {
                        span.compose__legend { (locale.text("compose-place-town")) }
                        input type="text" name="place_locality" dir="auto" value=(town) maxlength="128" autocomplete="off";
                    }
                }
                p.compose__hint { (locale.text("compose-place-help")) }
                @if kind.is_none() && !label.is_empty() {
                    label.compose__inline {
                        input type="checkbox" name="remove_place" value="1";
                        span { (locale.text("compose-place-remove")) }
                    }
                }
            }
            @if let Some(kind) = kind {
                div.compose__compatibility {
                    span.compose__legend { (locale.text("compose-compatibility")) }
                    @for (value, message) in [
                        ("note", if group { "compose-compatibility-group" } else { "compose-compatibility-note" }),
                        ("audio", "compose-compatibility-audio"),
                        ("article", "compose-compatibility-article"),
                        ("event", "compose-compatibility-event"),
                    ] {
                        ul data-compose-compatibility=(value) hidden[kind != value] {
                            @for line in locale.text(message).lines().filter(|line| !line.trim().is_empty()) {
                                li { (line) }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn edit_title_field(title: &str, video: bool, locale: Locale) -> Html {
    html! {
        label.compose__field {
            span.compose__legend { (locale.text(if video { "videos-name" } else { "compose-title" })) }
            @if video {
                input type="text" name="title" value=(title) minlength="3" maxlength="120" required;
            } @else {
                input type="text" name="title" value=(title) required;
            }
        }
    }
}

fn video_edit_links(media_id: &str, locale: Locale) -> Html {
    html! {
        p {
            a href=(format!("/videos/{media_id}/metadata")) { (locale.text("videos-metadata-manage")) }
            " · " a href=(format!("/videos/{media_id}/sharing")){(locale.text("video-sharing-title"))}
            " · " a href=(format!("/videos/{media_id}/metadata#video-poster-replace")) { (locale.text("videos-replace-poster")) }
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one flat edit form mirroring the full composer"
)]
pub fn edit_compose_form(
    csrf: &str,
    status: &Status,
    languages: &[&'static Language],
    limits: ComposeLimits,
    prefill: &EditComposePrefill<'_>,
    locale: Locale,
) -> Html {
    let visibility_locked = visibility_meta(status.visibility()).map(|(_, fallback)| {
        let label_id = match status.visibility() {
            "public" => "visibility-public",
            "unlisted" => "visibility-unlisted",
            "private" => "visibility-private",
            "direct" => "visibility-direct",
            "local" => "visibility-local",
            _ => return fallback.to_owned(),
        };
        let mut args = FluentArgs::new();
        args.set("visibility", locale.text(label_id));
        locale.text_with("compose-visibility-locked", &args)
    });
    html! {
        form.compose.compose--full.compose--edit data-compose
            data-compose-preview-urlencoded
            data-i18n-preview-failed=(locale.text("compose-preview-failed")) method="post"
            action=(format!("/web/statuses/{}/edit", status.id())) {
            input type="hidden" name="csrf" value=(csrf);

            @if let Some(error) = prefill.error {
                p.compose__error role="alert" { (error) }
            }

            @if let Some(title) = prefill.title {
                (edit_title_field(title, status.object_type() == Some("Video"), locale))
            }
            @if let Some(metadata) = prefill.music {
                (music_fields(metadata, locale))
            }
            @if status.object_type() == Some("Video") {
                @if let Some(media_id) = prefill.media.first().and_then(|item| item["id"].as_str()) {
                    (video_edit_links(media_id, locale))
                }
            }

            div.compose__section data-compose-section="cw" {
                label.compose__field {
                    span.compose__legend { (locale.text("compose-content-warning")) }
                    input type="text" name="spoiler_text" data-compose-spoiler
                        value=(prefill.spoiler_text)
                        placeholder=(locale.text("compose-content-warning-placeholder"));
                }
            }

            label.compose__field.compose__text {
                span.visually-hidden { (locale.text("compose-post-text")) }
                textarea name="status" rows="5" data-autogrow
                    maxlength=(limits.textarea_maxlength())
                    data-max-chars=(limits.max_characters) { (prefill.text) }
            }

            @if !prefill.media.is_empty() {
                // Not a `compose__section`: those collapse behind toolbar
                // toggles under the `.js` root, and the kept attachments must
                // always stay visible.
                div.compose__edit-media {
                    span.compose__legend { (locale.text("compose-attachments")) }
                    @for item in prefill.media {
                        (attachment_keep_row(
                            item,
                            locale,
                            status.object_type() == Some("Article"),
                            status.object_type() == Some("Video"),
                        ))
                    }
                    label.compose__inline {
                        input type="hidden" name="sensitive" value="false";
                        input type="checkbox" name="sensitive" value="true"
                            checked[prefill.sensitive];
                        span { (locale.text("compose-sensitive")) }
                    }
                }
            }

            @if status.visibility() == "public" && status.in_reply_to_id().is_none()
                && status.in_reply_to_uri().is_none() && status.object_type() != Some("Event") {
                (advanced_options(Some(prefill.place), None, false, locale))
            }
            div.compose__toolbar {
                div.compose__tools {
                    (compose_toggle("cw", "alert", &locale.text("compose-content-warning")))
                    (compose_emoji_picker(locale))
                    @if let Some((glyph, _)) = visibility_meta(status.visibility()) {
                        span.compose__static-vis title=(visibility_locked.as_deref().unwrap_or_default()) {
                            (icon(glyph))
                        }
                        span.compose__hint { (visibility_locked.as_deref().unwrap_or_default()) }
                    }
                    @if status.boostable() {
                        (compose_menu("quote_policy", &locale.text("compose-quote-policy"),
                            prefill.quote_policy, &QUOTE_POLICIES, locale))
                    }
                    (compose_menu("content_type", &locale.text("compose-text-format"),
                        prefill.content_type, &POST_FORMATS, locale))
                    (language_combo("language", &locale.text("compose-post-language"),
                        languages, prefill.language, locale))
                }
                div.compose__actions {
                    span.compose__count data-compose-count aria-hidden="true" {}
                    button.compose__preview-btn type="submit" name="op" value="preview"
                        formnovalidate data-compose-preview-btn {
                            (locale.text("compose-preview"))
                        }
                    button.compose__publish type="submit" name="op" value="save" {
                        (locale.text("compose-save-changes"))
                    }
                }
            }
        }
        section.compose__preview data-compose-preview {
            @if let Some(preview) = &prefill.preview {
                h2.compose__preview-heading { (locale.text("compose-preview")) }
                (preview)
            }
        }
    }
}

/// The edit-history page's version list: the API's `StatusEdit`
/// entities rendered newest-first as compact read-only cards. An edit
/// snapshot carries no mentions/tags arrays, so its content gets the emoji
/// pass only — links inside stay as the sanitised HTML shipped them.
pub fn edit_history(versions: &[Value], clock: &ViewerClock, locale: Locale) -> Html {
    let field = |v: &Value, key: &str| -> String {
        v.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    html! {
        div.history {
            @for (index, version) in versions.iter().rev().enumerate() {
                @let emojis = version
                    .get("emojis")
                    .and_then(Value::as_array)
                    .map_or(&[][..], Vec::as_slice);
                @let spoiler = field(version, "spoiler_text");
                @let when = field(version, "created_at");
                article.history__version {
                    header.history__head {
                        span.history__label {
                            @if index == 0 { (locale.text("history-most-recent")) }
                            @else if index == versions.len() - 1 {
                                (locale.text("history-original"))
                            }
                            @else { (locale.text("history-edited")) }
                        }
                        (clock.element_absolute_iso(&when))
                    }
                    @if !spoiler.is_empty() {
                        p.history__spoiler dir="auto" lang=[version.get("language").and_then(Value::as_str)] {
                            (emojify_text(&spoiler, emojis))
                        }
                    }
                    div.status__content dir="auto" lang=[version.get("language").and_then(Value::as_str)] {
                        (emojify(&field(version, "content"), emojis))
                    }
                    @let media = version
                        .get("media_attachments")
                        .and_then(Value::as_array)
                        .map_or(&[][..], Vec::as_slice);
                    @if !media.is_empty() {
                        div.history__media {
                            @for item in media {
                                @let alt = field(item, "description");
                                @let preview = item
                                    .get("preview_url")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty());
                                @match preview {
                                    Some(preview) => {
                                        img.history__thumb src=(preview) alt=(alt)
                                            lang=[version.get("language").and_then(Value::as_str)]
                                            loading="lazy";
                                    }
                                    None => span.history__thumb.history__thumb--file { (icon("upload")) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One entry in a [`tab_strip`].
pub struct Tab<'a> {
    pub href: &'a str,
    pub label: &'a str,
    pub active: bool,
}

impl<'a> Tab<'a> {
    #[must_use]
    pub fn new(href: &'a str, label: &'a str, active: bool) -> Self {
        Self {
            href,
            label,
            active,
        }
    }
}

/// A reusable section selector: a `<details>` disclosure whose summary shows
/// the current section and opens a vertical list of the rest. It replaces the
/// old horizontally-scrolling tab strip, which was awkward on both desktop and
/// touch and could push the page wider than the viewport. One control serves
/// the two-item timeline switch and the twenty-item admin nav alike, never
/// scrolls sideways, and works with no JavaScript (the browser opens/closes the
/// disclosure; `app.js` adds outside-click / Escape closing and viewport-aware
/// placement, reusing the status-menu machinery).
pub fn tab_strip(aria_label: &str, tabs: &[Tab]) -> Html {
    let current = tabs
        .iter()
        .find(|tab| tab.active)
        .map_or(aria_label, |tab| tab.label);
    html! {
        nav.nav-select aria-label=(aria_label) {
            details.nav-select__menu data-nav-select {
                summary.nav-select__current {
                    span.nav-select__value { (current) }
                    span.nav-select__caret { (icon("chevron")) }
                }
                div.nav-select__pop {
                    @for tab in tabs {
                        a.nav-select__option.is-active[tab.active] href=(tab.href)
                            aria-current=(if tab.active { "page" } else { "false" }) {
                            span.nav-select__option-label { (tab.label) }
                            span.nav-select__option-check { (icon("check")) }
                        }
                    }
                }
            }
        }
    }
}

/// The one data-table shell, shared by every tabular surface in settings and
/// the admin console. `rows` is the table's own content (`thead`/`tbody`),
/// which differs per page; the chrome around it does not.
///
/// The wrapper is what resolves the width invariant for tables: it is a
/// horizontal scroll container, so a table wider than the column keeps its
/// natural column widths and scrolls, rather than being squeezed until cell
/// text wraps one letter per line (see the `overflow-wrap` note on
/// `.admin-table` in app.css). Local-attachment gradients on the wrapper fade
/// and shadow whichever edge still has content off-screen, so a scrollable
/// table announces itself with no JavaScript.
pub fn data_table(rows: &Html) -> Html {
    html! {
        div.table-scroll tabindex="0" {
            table.admin-table {
                (rows)
            }
        }
    }
}

/// The pinned posts leading a profile: each is the normal card under
/// a "Pinned" marker line, mirroring the boost-attribution treatment. Renders
/// nothing when the account has no pins.
pub fn pinned_feed(statuses: &[Value], ctx: &Ctx) -> Html {
    html! {
        @for value in statuses {
            @let status = Status(value);
            @let verdict = filter_verdict(&status, ctx, false);
            @if !verdict.hide {
                article.status data-kind="pinned" {
                    p.status__boost { (icon("pin")) " " (ctx.locale.text("profile-pinned")) }
                    (status_main(&status, ctx, false, &verdict, true))
                }
            }
        }
    }
}

/// Renders a list of status values as a feed, with an empty-state fallback.
pub fn feed(statuses: &[Value], ctx: &Ctx) -> Html {
    if statuses.is_empty() {
        return html! { p.empty { (ctx.locale.text("page-nothing-here")) } };
    }
    html! {
        // `data-paged` marks the container infinite scroll appends into.
        div.feed data-paged {
            @for value in statuses {
                (status_card(&Status(value), ctx))
            }
        }
    }
}

/// [`feed`] over a thread-grouped card list: the same container and the
/// same cards, with the exchanges the page happens to carry drawn together.
///
/// The container stays `div.feed data-paged` and a group is one of its
/// children, so infinite scroll (which appends the incoming document's
/// `[data-paged]` children wholesale) keeps working without knowing groups
/// exist.
pub fn threaded_feed(cards: &[thread::Card], ctx: &Ctx) -> Html {
    if cards.is_empty() {
        return html! { p.empty { (ctx.locale.text("page-nothing-here")) } };
    }
    html! {
        div.feed data-paged {
            @for card in cards {
                @match card {
                    thread::Card::Single(value) => (status_card(&Status(value), ctx)),
                    thread::Card::Group(group) => (thread_group(group, ctx)),
                }
            }
        }
    }
}

/// One exchange, parent first. A long one keeps its ends and folds everything
/// between them into a disclosure — a `<details>`, so it opens with JavaScript
/// off like every other disclosure in this UI.
///
/// `role="group"` with a name is the whole accessibility story here: the visual
/// grouping is a rail drawn in CSS, which a screen reader cannot see, and the
/// name is the one thing that says *why* these cards are together.
fn thread_group(group: &thread::Group, ctx: &Ctx) -> Html {
    let label = ctx.locale.text(match group.kind {
        thread::Kind::Thread => "thread-group-thread",
        thread::Kind::Conversation => "thread-group-conversation",
    });
    let (first, middle, last) = group.shown();
    let folded = group.folded();
    let mut args = FluentArgs::new();
    args.set("count", i64::try_from(folded.len()).unwrap_or(i64::MAX));
    html! {
        div.thread-group.thread-group--conversation[group.kind == thread::Kind::Conversation]
            role="group" aria-label=(label) {
            (status_card(&Status(first), ctx))
            @for value in middle { (status_card(&Status(value), ctx)) }
            @if !folded.is_empty() {
                details.thread-group__folded {
                    summary { (ctx.locale.text_with("thread-group-folded", &args)) }
                    @for value in folded { (status_card(&Status(value), ctx)) }
                }
            }
            (status_card(&Status(last), ctx))
        }
    }
}

/// The profile Media tab as a packed gallery: every attachment of every media
/// post, one square tile each, instead of the posts themselves. A tile links
/// to the containing post (the no-JS path from a picture to its context); JS
/// upgrades image/gifv clicks into the lightbox, whose "View post" link keeps
/// that path. Sensitive posts (and blur/warn filter matches) keep their tiles
/// but blur the thumbnails, honoring the viewer's media-display preference.
pub fn media_wall(statuses: &[Value], ctx: &Ctx) -> Html {
    let mut tiles: Vec<Html> = Vec::new();
    for value in statuses {
        let status = Status(value);
        let verdict = filter_verdict(&status, ctx, false);
        if verdict.hide {
            continue;
        }
        let proper = status.reblog().unwrap_or(Status(value));
        let gated = match ctx.prefs.expand_media {
            MediaDisplay::ShowAll => false,
            MediaDisplay::HideAll => true,
            MediaDisplay::Default => proper.sensitive(),
        } || !verdict.blur.is_empty()
            || !verdict.warn.is_empty();
        let permalink = status.permalink_anchored();
        for item in proper.media() {
            tiles.push(media_wall_tile(ctx.locale, item, &permalink, gated));
        }
    }
    if tiles.is_empty() {
        return html! { p.empty { (ctx.locale.text("page-nothing-here")) } };
    }
    html! {
        div.media-wall data-paged {
            @for tile in &tiles { (tile) }
        }
    }
}

/// One media-wall tile. The link always targets the post; for images and gifv
/// the media file rides along in `data-media-url` so the lightbox can show it
/// in place. Video/audio/unknown attachments stay plain post links (the
/// lightbox has no player for them) with a kind badge saying so.
fn media_wall_tile(
    locale: crate::web::i18n::Locale,
    item: &Value,
    permalink: &str,
    gated: bool,
) -> Html {
    let kind = item
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let url = item.get("url").and_then(Value::as_str).unwrap_or_default();
    let preview = item
        .get("preview_url")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        // Audio has no visual: never fall back to the audio file as an <img>.
        .or_else(|| Some(url).filter(|u| !u.is_empty() && matches!(kind, "image" | "gifv")))
        .filter(|s| !s.is_empty());
    let alt = item
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let blurhash = item
        .get("blurhash")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let (width, height) = preview_dimensions(item);
    let in_lightbox = matches!(kind, "image" | "gifv") && !url.is_empty();
    html! {
        figure.media-wall__item {
            a.media-wall__tile.is-sensitive[gated] href=(permalink)
                data-media-url=[in_lightbox.then_some(url)]
                data-gifv[kind == "gifv"] {
                @match preview {
                    Some(preview) => {
                        img src=(preview) alt=(alt) loading="lazy" width=[width] height=[height]
                            data-blurhash=[blurhash];
                    }
                    None => span.media-wall__placeholder { (icon("upload")) }
                }
            }
            @if gated || kind != "image" || !alt.is_empty() {
                div.media__badges {
                    @if gated { span.media__badge { (locale.text("ui-view-sensitive")) } }
                    @match kind {
                        "gifv" => { span.media__badge { "GIF" } }
                        "video" => { span.media__badge { (locale.text("ui-view-video")) } }
                        "audio" => { span.media__badge { (locale.text("ui-view-audio")) } }
                        _ => {}
                    }
                    @if !alt.is_empty() { (alt_badge(alt)) }
                }
            }
        }
    }
}

/// A compact account row (avatar, name, handle) linking to the profile — used
/// in search results and in account-only notifications.
pub fn account_card(account: &Account) -> Html {
    html! {
        a.account-card href=(account.profile_path()) {
            img.account-card__avatar src=(account.avatar()) alt="" data-avatar-id=(account.id()) width="40" height="40" loading="lazy";
            span.account-card__body {
                span.account-card__name { (account.name_markup()) }
                span.account-card__acct { (account.handle_prefix()) (account.display_acct()) }
            }
        }
    }
}

/// The human-readable action phrase for a notification kind.
fn notification_label(kind: &str, locale: Locale) -> String {
    locale.text(match kind {
        "follow" => "notice-followed-you",
        "follow_request" => "notice-requested-to-follow-you",
        "favourite" => "notice-favourited-your-post",
        "music.favourite" => "notice-favourited-your-music",
        "music.share" => "notice-shared-music-with-you",
        "music.download" => "notice-prepared-your-music-download",
        "webmention" => "notice-mentioned-you-on-a-website",
        "reblog" => "notice-boosted-your-post",
        "mention" => "notice-mentioned-you",
        "status" => "notice-posted",
        "live" => "notice-is-live-now",
        "poll" => "notice-ran-a-poll-that-ended",
        "update" => "notice-edited-a-post",
        "quoted_update" => "notice-edited-a-post-you-quoted",
        "quote" => "notice-quoted-your-post",
        "pleroma:emoji_reaction" => "notice-reacted-to-your-post",
        "admin.sign_up" => "notice-signed-up",
        "admin.report" => "notice-filed-a-report",
        "severed_relationships" => "notice-relationships-were-severed",
        "moderation_warning" => "notice-received-a-moderation-warning",
        "added_to_collection" => "notice-added-you-to-a-collection",
        "collection_update" => "notice-edited-a-collection-you-re-in",
        "annual_report" => "notice-made-your-annual-report-available",
        // Event participation (E-track). Without these the row reads "sent you a
        // notification", which tells the reader nothing about what to do next.
        "event.participation" => "notice-responded-to-your-event",
        "event.accepted" => "notice-confirmed-your-attendance",
        "event.rejected" => "notice-declined-your-attendance",
        "event.changed" => "notice-changed-an-event-you-re-attending",
        "event.invite" => "notice-invited-you-to-an-event",
        _ => "notice-sent-you-a-notification",
    })
}

/// A collection notification carries the collection itself, not a status. Give
/// that object the same useful treatment as a status notification: name,
/// description, size, a direct link, and the membership-revocation action.
fn collection_notification(note: &Value, actor: &Account, ctx: &Ctx, kind: &str) -> Html {
    let collection = note.get("collection").filter(|value| value.is_object());
    let unavailable = ctx.locale.text("collection-unavailable");
    let name = collection
        .and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .unwrap_or(&unavailable);
    let description = collection
        .and_then(|value| value.get("description"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let url = collection
        .and_then(|value| value.get("url"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    let item_count = collection
        .and_then(|value| value.get("item_count"))
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let collection_id = collection
        .and_then(|value| value.get("id"))
        .and_then(Value::as_str);
    let is_member = collection
        .and_then(|value| value.get("items"))
        .and_then(Value::as_array)
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.get("account_id").and_then(Value::as_str) == ctx.viewer_id
                    && item
                        .get("state")
                        .and_then(Value::as_str)
                        .is_some_and(|state| matches!(state, "pending" | "accepted"))
            })
        });
    let leave_action = collection_id.map(|id| format!("/web/collections/{id}/leave"));
    let leave_message = ctx.locale.plain_with(
        "notice-leave-collection",
        &[("name", name)].into_iter().collect(),
    );
    html! {
        article.notification data-kind=(kind) {
            p.notification__label {
                span.notification__icon { (icon(notification_icon(kind))) }
                span.notification__label-body {
                    a.notification__actor href=(actor.profile_path()) { (actor.name_markup()) }
                    span.notification__label-detail { (notification_label(kind, ctx.locale)) }
                }
            }
            section.notification__object.notification__collection {
                h2.notification__object-title {
                    @if let Some(url) = url {
                        a href=(url) { (name) }
                    } @else {
                        (name)
                    }
                }
                @if !description.is_empty() {
                    div.notification__object-description { (Html::from_already_escaped(description.to_owned())) }
                }
                p.notification__object-meta {
                    (ctx.locale.plain_with("notice-collection-size", &[("count", i64::try_from(item_count).unwrap_or(i64::MAX))].into_iter().collect()))
                }
                nav.notification__actions aria-label=(ctx.locale.text("ui-view-collection-actions")) {
                    @if let Some(url) = url {
                        a.notification__action href=(url) { (ctx.locale.text("ui-view-open-collection")) }
                    }
                    @if is_member
                        && let (Some(csrf), Some(action)) = (ctx.csrf, leave_action.as_deref()) {
                        form method="post" action=(CONFIRM_PATH)
                            data-confirm=(&leave_message) data-confirm-action=(action) {
                            input type="hidden" name="csrf" value=(csrf);
                            input type="hidden" name="return_to" value=(ctx.return_to);
                            (confirmation_fields(action, Some(&leave_message)))
                            button.notification__action.notification__action--danger type="submit" {
                                (ctx.locale.text("ui-view-remove-me"))
                            }
                        }
                    }
                }
            }
        }
    }
}

fn report_category(category: &str, locale: Locale) -> String {
    locale.text(match category {
        "spam" => "notice-spam",
        "legal" => "notice-illegal-content",
        "violation" => "notice-a-rule-violation",
        _ => "notice-another-concern",
    })
}

/// Staff report notifications embed the report. Render its target, category,
/// cited-post count, comment and moderation destination instead of repeating
/// the reporter's ordinary profile card.
fn admin_report_notification(note: &Value, actor: &Account, ctx: &Ctx) -> Html {
    let report = note.get("report").filter(|value| value.is_object());
    let target_value = report
        .and_then(|value| value.get("target_account"))
        .map(|target| target.get("account").unwrap_or(target));
    let target = target_value.map(Account);
    let report_id = report
        .and_then(|value| value.get("id"))
        .and_then(Value::as_str);
    let category = report
        .and_then(|value| value.get("category"))
        .and_then(Value::as_str)
        .unwrap_or("other");
    let comment = report
        .and_then(|value| value.get("comment"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let cited = report
        .and_then(|value| value.get("status_ids").or_else(|| value.get("statuses")))
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    html! {
        article.notification data-kind="admin.report" {
            p.notification__label {
                span.notification__icon { (icon(notification_icon("admin.report"))) }
                span.notification__label-body {
                    a.notification__actor href=(actor.profile_path()) { (actor.name_markup()) }
                    span.notification__label-detail {
                        @let target = if let Some(target) = &target {
                            html! {a.notification__target href=(target.profile_path()) { (target.name_markup()) }}
                        } else {html! {(ctx.locale.text("ui-view-an-account"))}};
                        (ctx.locale.markup("notice-report-detail", &[("target",target),("category",html! {(report_category(category, ctx.locale))})]))
                        @if let Some(group)=report.and_then(|r|r.get("group")).filter(|g|g.is_object()) {
                            " · " a href=(Account(group).profile_path()) {(Account(group).name_markup())}
                        }
                    }
                }
            }
            p.notification__object-meta {
                @if cited == 0 { (ctx.locale.text("ui-view-no-posts-were-attached")) }
                @else { (ctx.locale.plain_with("notice-cited-posts", &[("count", i64::try_from(cited).unwrap_or(i64::MAX))].into_iter().collect())) }
            }
            @if !comment.is_empty() {
                blockquote.notification__report-comment { (comment) }
            }
            @if let Some(href) = report.and_then(|value| value.get("action_url")).and_then(Value::as_str) {
                nav.notification__actions aria-label=(ctx.locale.text("ui-view-report-actions")) {
                    a.notification__action href=(href) { (ctx.locale.text("ui-view-review-report")) }
                }
            } @else if ctx.admin.manage_reports && let Some(id) = report_id {
                nav.notification__actions aria-label=(ctx.locale.text("ui-view-report-actions")) {
                    a.notification__action href=(format!("/admin/reports/{id}")) { (ctx.locale.text("ui-view-review-report")) }
                }
            }
        }
    }
}

fn moderation_warning_label(action: &str, locale: Locale) -> String {
    locale.text(match action {
        "disable" => "notice-your-account-has-been-disabled",
        "mark_statuses_as_sensitive" => "notice-some-of-your-posts-were-marked-as-sensitive",
        "delete_statuses" => "notice-some-of-your-posts-were-removed",
        "sensitive" => "notice-your-posts-will-now-be-marked-as-sensitive",
        "silence" => "notice-your-account-has-been-limited",
        "suspend" => "notice-your-account-has-been-suspended",
        _ => "notice-your-account-has-received-a-moderation-warning",
    })
}

/// Compatibility system events carry a placeholder account in the wire
/// envelope, but that account did not perform the event. Keep it out of the
/// sentence and present the actual consequence instead.
fn system_notification(kind: &str, locale: Locale) -> Html {
    let (label, detail) = if kind == "severed_relationships" {
        (
            "notice-some-follow-relationships-were-severed",
            "notice-a-server-level-moderation-or-availability-event-removed-one-or-more",
        )
    } else {
        (
            "notice-your-annual-report-is-ready",
            "notice-a-summary-of-your-activity-for-the-year-is-available",
        )
    };
    html! {
        article.notification data-kind=(kind) {
            p.notification__label {
                span.notification__icon { (icon(notification_icon(kind))) }
                span.notification__label-body { (locale.text(label)) }
            }
            p.notification__system-detail {
                @if kind=="annual_report" {a href="/annual-reports" {(locale.text(detail))}}
                @else {(locale.text(detail))}
            }
        }
    }
}

fn music_download_notification(note: &Value, ctx: &Ctx) -> Html {
    html! {article.notification data-kind="music.download" {
        p.notification__label{span.notification__icon{(icon("music"))}span.notification__label-body{(ctx.locale.text("music-download-notification"))}}
        @if let Some(url)=note["music_resource"]["url"].as_str() {p{a href=(url){(ctx.locale.text("music-download-open"))}}} @else {p{(ctx.locale.text("music-download-unavailable"))}}
    }}
}
fn music_share_notification(note: &Value, actor: &Account, ctx: &Ctx) -> Html {
    html! {article.notification data-kind="music.share"{
        p.notification__label{span.notification__icon{(icon("music"))}span.notification__label-body{a.notification__actor href=(actor.profile_path()){(actor.name_markup())}span.notification__label-detail{(ctx.locale.text("music-shares-notification"))}}}
        @if let Some(source)=note.get("music_resource").filter(|v|v.is_object()){@if let Some(url)=source["url"].as_str(){p{a href=(url){(source["name"].as_str().or_else(||source["title"].as_str()).unwrap_or_default())}}}}@else{p{(ctx.locale.text("music-saved-unavailable"))}}
    }}
}
fn music_favourite_notification(note: &Value, actor: &Account, ctx: &Ctx) -> Html {
    html! {article.notification data-kind=("music.favourite"){
        p.notification__label{span.notification__icon{(icon("favourite"))}span.notification__label-body{
            a.notification__actor href=(actor.profile_path()){(actor.name_markup())}
            span.notification__label-detail{(ctx.locale.text("music-favourites-notification"))}
        }}
        @if let Some(track)=note.get("music_track").filter(|v|v.is_object()){
            @if let (Some(url),Some(title))=(track["url"].as_str(),track["title"].as_str()){
                p{a href=(url){(title)} " — " (track["artist"].as_str().unwrap_or_default())}
            }
        }@else{p{(ctx.locale.text("music-favourites-unavailable"))}}
    }}
}

/// One notification entity (`entities::render_notifications`): an actor line
/// plus, when the notification carries one, the related status card. Pure
/// account notifications (follow / follow request) show the account card.
fn music_notification(note: &Value, actor: &Account, ctx: &Ctx, kind: &str) -> Option<Html> {
    match kind {
        "webmention" => Some(
            html! {article.notification data-kind="webmention" {p.notification__label{(ctx.locale.text("webmentions-notification"))}p{a href="/webmentions/archive"{(ctx.locale.text("webmentions-title"))}}}},
        ),
        "music.download" => Some(music_download_notification(note, ctx)),
        "music.share" => Some(music_share_notification(note, actor, ctx)),
        "music.favourite" => Some(music_favourite_notification(note, actor, ctx)),
        _ => None,
    }
}
fn actor_notification(
    note: &Value,
    actor: &Account,
    status: Option<&Value>,
    ctx: &Ctx,
    kind: &str,
) -> Html {
    html! { article.notification data-kind=(kind) {
        p.notification__label {
            span.notification__icon {(icon(notification_icon(plamenu_db::actor_notification::base_kind(kind))))}
            span.notification__label-body {
                // This HTML is assembled exclusively by our escaped
                // server-side template, never remote notification input.
                (Html::from_already_escaped(note["fallback"]["title"].as_str().unwrap_or_default().to_owned()))
            }
        }
        @if let Some(status) = status { (status_card(&Status(status), ctx)) }
        @else { (account_card(actor)) }
        @if let Some(contexts) = note["actor_contexts"].as_array() {
            @for context in contexts {
                @if matches!(context["event"].as_str(), Some("follow_request" | "invitation" | "transfer")) {
                    p.notification__warning-link { a href=(context["action_url"].as_str().unwrap_or_default()) { (ctx.locale.text("actor-notification-review")) } }
                }
            }
        }
    }}
}
pub fn notification_item(note: &Value, ctx: &Ctx) -> Html {
    let kind = note.get("type").and_then(Value::as_str).unwrap_or_default();
    let actor = Account(&note["account"]);
    let status = note.get("status").filter(|s| !s.is_null());
    // A hide-filter match on the related status drops the whole notification,
    // like Mastodon — an actor line over a vanished card helps no one.
    if let Some(value) = status
        && filter_verdict(&Status(value), ctx, false).hide
    {
        return html! {};
    }
    // A moderation warning has no meaningful actor (the sender is the
    // recipient themselves; the moderator stays hidden): render the strike
    // text and the path to the strikes page instead of an actor line.
    if kind == "moderation_warning" {
        let action = note
            .pointer("/moderation_warning/action")
            .and_then(Value::as_str)
            .unwrap_or("none");
        let text = note
            .pointer("/moderation_warning/text")
            .and_then(Value::as_str)
            .unwrap_or_default();
        return html! {
            article.notification data-kind=(kind) {
                p.notification__label {
                    span.notification__icon { (icon(notification_icon(kind))) }
                    span.notification__label-body { (moderation_warning_label(action, ctx.locale)) }
                }
                @if !text.is_empty() {
                    p.notification__warning-text { (text) }
                }
                p.notification__warning-link {
                    a href="/settings/strikes" { (ctx.locale.text("ui-view-review-the-action-and-appeal")) }
                }
            }
        };
    }
    if matches!(kind, "added_to_collection" | "collection_update") {
        return collection_notification(note, &actor, ctx, kind);
    }
    if let Some(item) = music_notification(note, &actor, ctx, kind) {
        return item;
    }
    if kind.starts_with("plamenu:actor.") {
        return actor_notification(note, &actor, status, ctx, kind);
    }
    if kind == "admin.report" {
        return admin_report_notification(note, &actor, ctx);
    }
    // These are system events, not actions performed by the account carried in
    // Mastodon's compatibility envelope. Never imply that account caused them.
    if matches!(kind, "severed_relationships" | "annual_report") {
        return system_notification(kind, ctx.locale);
    }
    // Pleroma emoji reactions carry the reacted emoji; show it inline rather
    // than collapsing to the generic phrase. A custom emoji brings its image
    // as `emoji_url` — render that instead of the literal `:shortcode:`.
    let emoji = note
        .get("emoji")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let emoji_url = note
        .get("emoji_url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    html! {
        article.notification data-kind=(kind) {
            p.notification__label {
                span.notification__icon { (icon(notification_icon(kind))) }
                span.notification__label-body {
                    a.notification__actor href=(actor.profile_path()) { (actor.name_markup()) }
                    span.notification__label-detail {
                        (notification_label(kind, ctx.locale))
                        @if kind == "pleroma:emoji_reaction" && !emoji.is_empty() {
                            " " span.notification__emoji {
                                @if emoji_url.is_empty() { (emoji) }
                                @else { (Html::from_already_escaped(emoji_img(emoji.trim_matches(':'), emoji_url))) }
                            }
                        }
                    }
                }
            }
            @if let Some(status) = status {
                (status_card(&Status(status), ctx))
            } @else {
                (account_card(&actor))
                // An incoming follow request is actionable — point at the
                // queue where accept/reject live.
                @if kind == "follow_request" {
                    p.notification__warning-link {
                        a href="/settings/relationships?rel=requests" {
                            (ctx.locale.text("ui-view-review-follow-requests"))
                        }
                    }
                }
                @if kind == "admin.sign_up" && ctx.admin.manage_users {
                    p.notification__warning-link {
                        a href=(format!("/admin/accounts/{}", actor.id())) {
                            (ctx.locale.text("ui-view-review-account"))
                        }
                    }
                }
            }
            @if kind == "event.participation" && let Some(status) = status {
                nav.notification__actions aria-label=(ctx.locale.text("ui-view-event-actions")) {
                    a.notification__action href=(Status(status).permalink()) {
                        (ctx.locale.text("ui-view-open-event-and-manage-attendees"))
                    }
                }
            }
        }
    }
}

/// One row of the Private-mentions inbox: the participant set, unread state,
/// and the latest message as an ordinary status card. The card carries its
/// own links, forms and menus, so the row is an article with explicit
/// affordances — one big anchor around it would nest interactive content
/// (invalid HTML) and break the card's disclosures.
pub fn conversation_row(conversation: &Value, ctx: &Ctx) -> Html {
    let row_id = conversation["id"].as_str().unwrap_or_default();
    let unread = conversation["unread"].as_bool().unwrap_or(false);
    let mut accounts: Vec<Account> = conversation["accounts"]
        .as_array()
        .map_or_default(|list| list.iter().map(Account).collect());
    let last_status = conversation
        .get("last_status")
        .filter(|s| !s.is_null())
        .map(Status);
    // The latest sender leads the avatar stack. They may be absent — the
    // viewer's own reply is last — in which case the stored order stands.
    if let Some(status) = &last_status
        && let Some(lead) = accounts
            .iter()
            .position(|a| a.id() == status.account().id())
        && lead > 0
    {
        let account = accounts.remove(lead);
        accounts.insert(0, account);
    }
    // "A", "A and B", "A, B and N more" — the Tusky recipe.
    let extra = accounts.len().saturating_sub(2);
    let mut extra_args = FluentArgs::new();
    extra_args.set("count", i64::try_from(extra).unwrap_or(i64::MAX));
    let names = html! {
        @for (i, account) in accounts.iter().take(2).enumerate() {
            @if i > 0 { span.conversation__separator { @if extra == 0 { " " (ctx.locale.text("conversation-and")) " " } @else { ", " } } }
            a.conversation__participant href=(account.profile_path()) { (account.name_markup()) }
        }
        @if extra > 0 { span.conversation__extra { " " (ctx.locale.text_with("conversation-more", &extra_args)) } }
    };
    html! {
        article.conversation.is-unread[unread] data-conversation-id=(row_id) {
            header.conversation__header {
                div.conversation__avatars aria-hidden="true" {
                    @for account in accounts.iter().take(4) {
                        img.conversation__avatar src=(account.avatar()) alt="" data-avatar-id=(account.id()) loading="lazy";
                    }
                }
                p.conversation__with {
                    @if unread {
                        span.conversation__dot aria-hidden="true" {}
                        span.visually-hidden { (ctx.locale.text("conversation-unread")) " " }
                    }
                    span.conversation__names { (names) }
                }
                @if let Some(csrf) = ctx.csrf {
                    details.status__menu.conversation__menu data-status-menu {
                        summary.action title=(ctx.locale.text("conversation-options")) { (icon("more")) }
                        div.status__menu-pop {
                            @if unread {
                                (menu_form(&format!("/web/conversations/{row_id}/read"),
                                    &ctx.locale.text("conversation-mark-read"), false, None, csrf, ctx.return_to))
                            } @else {
                                (menu_form(&format!("/web/conversations/{row_id}/unread"),
                                    &ctx.locale.text("conversation-mark-unread"), false, None, csrf, ctx.return_to))
                            }
                            (menu_form(&format!("/web/conversations/{row_id}/remove"),
                                &ctx.locale.text("conversation-remove"), true,
                                Some(&ctx.locale.text("conversation-remove-confirm")),
                                csrf, ctx.return_to))
                        }
                    }
                }
            }
            @if let Some(status) = &last_status {
                a.conversation__open href=(status.permalink_anchored()) {
                    @let preview = if status.spoiler_text().is_empty() {
                        crate::filters::plain_text(status.content_html())
                    } else {
                        status.spoiler_text().to_owned()
                    };
                    // This preview uses original text, not the optional translated
                    // body. The media fallback belongs to the interface language.
                    @let has_preview = !status.spoiler_text().is_empty() || !preview.trim().is_empty();
                    @let language = if has_preview { status.language() } else { None };
                    span.conversation__preview lang=[language] {
                        @if has_preview { (preview) }
                        @else { (ctx.locale.text("conversation-media")) }
                    }
                    span.conversation__meta {
                        (ctx.locale.text("conversation-open")) " · "
                        (ctx.clock.element_absolute_iso(status.created_at()))
                    }
                }
            } @else {
                // Never drop the row: a vanished last message must not orphan
                // the thread (the Tusky/Phanpy mistake).
                p.empty { (ctx.locale.text("conversation-last-deleted")) }
            }
        }
    }
}

/// The icon paired with a notification kind.
fn notification_icon(kind: &str) -> &'static str {
    match kind {
        "favourite" | "pleroma:emoji_reaction" => "favourite",
        "reblog" => "boost",
        "quote" | "quoted_update" => "quote",
        "follow" | "follow_request" | "admin.sign_up" => "profile",
        "admin.report" | "moderation_warning" | "severed_relationships" => "shield",
        "added_to_collection" | "collection_update" => "collection",
        "poll" => "poll",
        "update" => "compose",
        "annual_report"
        | "event.participation"
        | "event.accepted"
        | "event.rejected"
        | "event.changed"
        | "event.invite" => "calendar",
        _ => "bell",
    }
}

/// A link to session details; rendering never resolves or executes the app.
pub fn webxdc_invitation_card(
    locale: crate::web::i18n::Locale,
    invitation: Option<&Value>,
) -> Html {
    let Some(invitation) = invitation.filter(|v| v.is_object()) else {
        return html! {};
    };
    let name = invitation["name"].as_str().unwrap_or("Shared app");
    let href = invitation["open_url"].as_str().unwrap_or("/webxdc/open");
    html! {
        a.webxdc-invitation href=(href) {
            span.webxdc-invitation__icon aria-hidden="true" { (icon("apps")) }
            span { strong { (name) } span.webxdc-muted { (locale.text("ui-view-app-invitation-view-session")) } }
            span.webxdc-invitation__arrow aria-hidden="true" { "→" }
        }
    }
}

fn music_metadata(status: &Status, ctx: &Ctx<'_>) -> Html {
    let locale = ctx.locale;
    if status.object_type() != Some("Audio") {
        return Html::default();
    }
    let metadata = status.0.get("music").unwrap_or(&Value::Null);
    html! { @if metadata.is_object(){dl.status__music {
        @for (field,label) in [("artist","music-artist"),("album","music-album"),("genre","music-genre")] {
            @if let Some(value)=metadata[field].as_str().filter(|s|!s.is_empty()) {
                dt {(locale.text(label))} dd {(value)}
            }
        }
        @for (field,label) in [("release_year","music-year"),("track_number","music-track-number"),("disc_number","music-disc-number")] {
            @if let Some(value)=metadata[field].as_i64().filter(|v|*v>0) {
                dt {(locale.text(label))} dd {(value)}
            }
        }
        @if let Some(value)=metadata["musicbrainz_id"].as_str().filter(|v|!v.is_empty()) {
            dt {(locale.text("music-mbid"))} dd {(value)}
        }
    }
    }
    }
}

/// Native attachment controls are the post's primary player. Queue, library
/// and subscription controls remain available without competing with listening.
fn music_actions(status: &Status, ctx: &Ctx<'_>) -> Html {
    if status.object_type() != Some("Audio") {
        return Html::default();
    }
    let locale = ctx.locale;
    let has_audio = status.media().iter().any(|item| {
        item["type"].as_str() == Some("audio")
            && item["url"].as_str().is_some_and(|url| !url.is_empty())
    });
    // A release announcement has no attachment for the queue to resolve.
    if !has_audio {
        if !status.is_remote() || !plamenu_federation::is_federation_url(status.url()) {
            return Html::default();
        }
        return html! {div.status__release {
            @if matches!(status.visibility(),"public"|"unlisted")
                && let Some(release) = super::mirlo::Release::parse(status.uri(),status.account().uri(),status.url()) {
                details.status__release-player data-mirlo {
                    summary {
                        (icon("music"))
                        span.status__release-load {(localized_arg(locale,"music-release-load","host",&release.host))}
                        span.status__release-close {(locale.text("music-release-close"))}
                    }
                    template {iframe title=(locale.text("music-release-player")) src={ "/web/mirlo/" (status.id()) } referrerpolicy="no-referrer" {}}
                }
            }
            a href=(status.url()) target="_blank" rel="noopener noreferrer" {(locale.text("music-release-original"))}
        }};
    }
    let Some(csrf) = ctx.csrf.filter(|_| ctx.viewer_id.is_some()) else {
        return Html::default();
    };
    html! {
        details.status__music-tools {
            summary{(locale.text("music-post-options"))}
            p{a.music-player-open href=(format!("/music/player?status_id={}",status.id())) target="plamenu-music-player"{(locale.text("music-player-open"))}}
            div.status__music-tools__actions {
                (super::music_favourites::form(locale,csrf,None,Some(status.id()),false,ctx.return_to))
                @if ctx.viewer_id.is_some_and(|viewer|viewer!=status.account().id()) {
                    (super::music_saved::source_form(locale,csrf,&crate::music_saved::Reference{kind:crate::music_saved::Kind::Audio,id:status.id().to_owned()},false,ctx.return_to))
                }
                @if matches!(status.visibility(),"public"|"unlisted") && ctx.viewer_id.is_some_and(|viewer|viewer!=status.account().id()) {
                    form method="post" action="/web/music/follows" {
                        input type="hidden" name="csrf" value=(csrf);
                        input type="hidden" name="operation" value="follow";
                        input type="hidden" name="url" value=(status.uri());
                        button type="submit" {(locale.text("music-follow-track"))}
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn party() -> Vec<Value> {
        vec![json!({
            "shortcode": "party",
            "url": "https://plamenu.test/media/7.png",
            "static_url": "https://plamenu.test/media/7.png",
            "visible_in_picker": true,
        })]
    }

    const PARTY_IMG: &str = "<img class=\"emoji\" src=\"https://plamenu.test/media/7.png\" \
                             alt=\":party:\" title=\":party:\" draggable=\"false\" loading=\"lazy\">";

    #[test]
    fn emojify_swaps_references_in_text_nodes() {
        assert_eq!(
            emojify("<p>time to :party: hard</p>", &party()).into_string(),
            format!("<p>time to {PARTY_IMG} hard</p>")
        );
    }

    #[test]
    fn emojify_leaves_tags_and_unknown_codes_alone() {
        // A reference inside an attribute value (a URL path, say) is markup,
        // not text — rewriting it would corrupt the tag.
        let html = "<a href=\"https://x.example/:party:\">:party: :other:</a>";
        assert_eq!(
            emojify(html, &party()).into_string(),
            format!("<a href=\"https://x.example/:party:\">{PARTY_IMG} :other:</a>")
        );
        // No emoji on the entity: the markup passes through untouched.
        assert_eq!(emojify(html, &[]).into_string(), html);
    }

    #[test]
    fn emojify_text_escapes_before_swapping() {
        assert_eq!(
            emojify_text("a <b> :party:", &party()).into_string(),
            format!("a &lt;b&gt; {PARTY_IMG}")
        );
    }

    #[test]
    fn inline_article_images_expose_alt_text_to_sighted_keyboard_users() {
        let content = r#"<p>Before<img class="status__inline-image" src="/media/7.png" alt="A blue &amp; gold bird" data-media-id="7" loading="lazy">After</p>"#;
        let rendered = rewrite_content_links(content, &[], &[], LinkMode::Direct);

        assert!(
            rendered.contains(r#"<span class="status__inline-media"><a class="media__link""#),
            "{rendered}"
        );
        assert!(
            rendered.contains(
                r#"<button class="media__badge" type="button" aria-label="ALT: A blue &amp; gold bird" popovertarget="#
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains(r#"popover role="note">A blue &amp; gold bird</span>"#),
            "{rendered}"
        );
        assert!(!rendered.contains("<strong>ALT</strong>"), "{rendered}");
    }

    #[test]
    fn attachment_alt_badge_is_focusable_and_reveals_its_description() {
        let value = json!({
            "media_attachments": [{
                "type": "image",
                "url": "/media/full.png",
                "preview_url": "/media/preview.png",
                "description": "A lighthouse at dusk",
            }],
        });
        let rendered = media_gallery(&Status(&value), &view_ctx(None, None)).into_string();

        assert!(
            rendered.contains(
                r#"<button class="media__badge" type="button" aria-label="ALT: A lighthouse at dusk" popovertarget="#
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains(r#"popover role="note">A lighthouse at dusk</span>"#),
            "{rendered}"
        );
    }

    #[test]
    fn native_seek_previews_have_bounded_native_links_and_decorative_tiles() {
        let mut value = json!({"storyboard": {"url":"/media/7.draft.storyboard.jpg",
            "columns":10,"rows":2,"tile_count":12,"interval_seconds":5}});
        let markup = media_seek_previews(&value, Some("/media/7.draft.mp4"), Locale::default())
            .into_string();
        assert!(
            markup.contains("data-vod-controls="),
            "Unknown duration still offers controls; seeking waits for metadata"
        );
        value["meta"]["original"]["duration"] = json!(60.5);
        let enhanced = media_seek_previews(&value, Some("/media/7.draft.mp4"), Locale::default())
            .into_string();
        assert!(enhanced.contains("data-vod-controls="));
        for duration in [0.0, -1.0, 604_801.0] {
            value["meta"]["original"]["duration"] = json!(duration);
            assert!(
                media_seek_previews(&value, Some("/media/7.draft.mp4"), Locale::default())
                    .into_string()
                    .contains("data-vod-controls=")
            );
        }
        value["meta"]["original"]["duration"] = json!(60.5);
        value["live"] = json!({"state":"live"});
        assert!(
            media_seek_previews(&value, Some("/media/7.draft.mp4"), Locale::default())
                .into_string()
                .contains("data-vod-controls=")
        );
        value.as_object_mut().unwrap().remove("live");
        assert_eq!(markup.matches("data-chapter-seek=").count(), 12);
        assert!(markup.contains("/media/7.draft.mp4#t=55"));
        assert!(markup.contains("--sprite-x:-160px;--sprite-y:-90px"));
        assert!(markup.contains("aria-hidden=\"true\""));
        assert!(markup.contains("alt=\"\""));
        for (field, invalid) in [
            ("columns", 0),
            ("rows", 11),
            ("tile_count", 101),
            ("interval_seconds", 0),
        ] {
            let previous = value["storyboard"][field].take();
            value["storyboard"][field] = json!(invalid);
            assert!(
                media_seek_previews(&value, Some("/media/7.draft.mp4"), Locale::default())
                    .into_string()
                    .contains("data-vod-controls=")
            );
            value["storyboard"][field] = previous;
        }
    }

    #[test]
    fn remote_video_without_storyboard_gets_the_same_playback_controls() {
        let value = json!({"media_attachments":[{"type":"video", "url":"/media/play/9/video.mp4",
            "hls":{"master":"/media/hls/9/master.m3u8"}}]});
        let markup = media_gallery(&Status(&value), &view_ctx(None, None)).into_string();
        assert!(markup.contains("data-vod-controls="));
        assert!(markup.contains("controls playsinline"));
        assert!(!markup.contains("media__seek-grid"));
    }

    #[test]
    fn hls_video_keeps_a_script_blocker_safe_progressive_source() {
        let value = json!({
            "media_attachments": [{
                "type": "video",
                "url": "https://plamenu.test/media/play/7/video.mp4",
                "preview_url": "https://plamenu.test/media/preview/7",
                "description": "A long video",
                "hls": { "master": "https://plamenu.test/media/hls/7/master.m3u8" },
            }],
        });
        let rendered = media_gallery(&Status(&value), &view_ctx(None, None)).into_string();
        assert!(
            rendered.contains(r#"src="https://plamenu.test/media/play/7/video.mp4""#),
            "baseline video must be playable when script execution is blocked: {rendered}"
        );
        assert!(
            rendered.contains(r#"data-hls="https://plamenu.test/media/hls/7/master.m3u8""#),
            "JS can still upgrade the same element to HLS: {rendered}"
        );
        assert!(!rendered.contains("<noscript>"), "{rendered}");
    }

    #[test]
    fn progressive_html_preserves_source_candidates_quality_and_original_fallback() {
        let value = json!({"media_attachments":[{"type":"video","url":"/media/7.draft.progressive720.mp4","preview_url":"/media/poster.jpg","progressive":{"original_url":"/media/7.draft.mp4","height":720},"hls":{"master":"/media/hls/7/master.m3u8"}}]});
        let rendered = media_gallery(&Status(&value), &view_ctx(None, None)).into_string();
        assert!(
            rendered
                .contains(r#"<source src="/media/7.draft.progressive720.mp4" type="video/mp4">"#)
        );
        assert!(rendered.contains(r#"<source src="/media/7.draft.mp4" type="video/mp4">"#));
        assert!(rendered.contains(r#"data-original="/media/7.draft.mp4""#));
        assert!(rendered.contains("(MP4, 720p)"));
        assert!(
            !rendered.contains(r#"<video src=""#),
            "source candidates allow a missing derivative to fall back without JavaScript"
        );
        if let Ok(out) = std::env::var("PLAMENU_PROGRESSIVE_FIXTURE_DIR") {
            std::fs::write(
                std::path::Path::new(&out).join("production-gallery.html"),
                rendered,
            )
            .unwrap();
        }
    }

    #[test]
    fn video_exposes_captions_transcript_and_audio_description() {
        let value = json!({
            "language": "fr",
            "media_attachments": [{
                "type": "video",
                "url": "/media/video.mp4",
                "preview_url": "/media/poster.jpg",
                "description": "Une démonstration",
                "caption_url": "/media/7/captions.vtt",
                "transcript": "La personne montre le bouton <Publier>.",
                "audio_described": true,
            }],
        });
        let rendered = media_gallery(&Status(&value), &view_ctx(None, None)).into_string();
        assert!(rendered.contains(r#"<track kind="captions" src="/media/7/captions.vtt" srclang="fr" label="Captions" default>"#), "{rendered}");
        assert!(
            rendered.contains("Transcript and visual description"),
            "{rendered}"
        );
        assert!(
            rendered.contains(r#"lang="fr">La personne montre le bouton &lt;Publier&gt;."#),
            "{rendered}"
        );
        assert!(rendered.contains(">CC</span>"), "{rendered}");
        assert!(rendered.contains(">AD</span>"), "{rendered}");
        assert!(
            rendered.contains(r#"aria-label="ALT: Une démonstration""#),
            "video descriptions need the same touch/keyboard disclosure: {rendered}"
        );
        assert!(!rendered.contains("A/V"), "{rendered}");
    }

    #[test]
    fn profile_media_tiles_keep_alt_disclosures_outside_the_post_link() {
        let locale = Locale::default();
        let item = json!({
            "type": "video",
            "url": "/media/video.mp4",
            "preview_url": "/media/poster.jpg",
            "description": "A person signing hello",
        });
        let rendered = media_wall_tile(locale, &item, "/@alice/1#post-1", false).into_string();

        assert!(rendered.contains(r#"<figure class="media-wall__item">"#));
        assert!(
            rendered.contains(
                r#"</a><div class="media__badges"><span class="media__badge">Video</span><span class="media__alt"><button class="media__badge" type="button" aria-label="ALT: A person signing hello" popovertarget="#
            ),
            "the ALT button must be a sibling, not invalidly nested in the post link: {rendered}"
        );
    }

    #[test]
    fn decorative_images_and_soundtrack_complete_video_keep_distinct_semantics() {
        let value = json!({
            "media_attachments": [
                {
                    "type": "image",
                    "url": "/media/decorative.png",
                    "preview_url": "/media/decorative-small.png",
                    "description": "This stale text must not be announced",
                    "decorative": true,
                },
                {
                    "type": "video",
                    "url": "/media/video.mp4",
                    "preview_url": "/media/poster.jpg",
                    "description": "A narrated demonstration",
                    "audio_described": false,
                    "visuals_conveyed_in_audio": true,
                }
            ],
        });
        let rendered = media_gallery(&Status(&value), &view_ctx(None, None)).into_string();
        assert!(
            rendered.contains(r#"src="/media/decorative-small.png" alt="""#),
            "{rendered}"
        );
        assert!(
            !rendered.contains("This stale text must not be announced"),
            "{rendered}"
        );
        assert!(rendered.contains("A/V"), "{rendered}");
        assert!(
            rendered.contains("Important visual information is conveyed in the soundtrack"),
            "{rendered}"
        );
        assert!(!rendered.contains(">AD</span>"), "{rendered}");
    }

    #[test]
    fn linked_attachment_previews_have_type_aware_accessible_actions() {
        let value = json!({
            "media_attachments": [
                {
                    "type": "image",
                    "url": "/media/full.png",
                    "preview_url": "/media/preview.png",
                    "description": null,
                },
                {
                    "type": "gifv",
                    "url": "/media/animated.mp4",
                    "preview_url": "/media/animated.png",
                    "description": "A waving cat",
                },
            ],
        });
        let rendered = media_gallery(&Status(&value), &view_ctx(None, None))
            .into_string()
            .replace(['\u{2068}', '\u{2069}'], "");

        assert!(
            rendered
                .contains(r#"<span class="visually-hidden">Open image attachment 1 of 2</span>"#),
            "undescribed image link needs its own name: {rendered}"
        );
        assert!(
            rendered.contains(r#"alt="A waving cat""#)
                && rendered.contains(
                    r#"<span class="visually-hidden"> — Open animated image attachment 2 of 2</span>"#
                ),
            "described GIFV must retain its description and expose its action: {rendered}"
        );
    }

    fn bob_mention() -> Vec<Value> {
        vec![json!({
            "id": "17",
            "username": "bob",
            "acct": "bob@remote.example",
            "url": "https://remote.example/@bob",
        })]
    }

    fn rust_tag() -> Vec<Value> {
        vec![json!({
            "name": "rust",
            "url": "https://plamenu.test/tags/rust",
        })]
    }

    #[test]
    fn mention_anchors_are_rewritten_in_app() {
        let html = r#"<p><span class="h-card"><a href="https://remote.example/@bob" class="u-url mention">@<span>bob</span></a></span> hi</p>"#;
        assert_eq!(
            rewrite_content_links(html, &bob_mention(), &[], LinkMode::Direct),
            r#"<p><span class="h-card"><a href="/@bob@remote.example" class="u-url mention">@<span>bob</span></a></span> hi</p>"#
        );
    }

    #[test]
    fn scrollable_code_blocks_are_focusable_at_render_time() {
        assert_eq!(
            rewrite_content_links(
                "<pre><code>a very long line</code></pre>",
                &[],
                &[],
                LinkMode::Direct
            ),
            "<pre tabindex=\"0\"><code>a very long line</code></pre>"
        );
        assert_eq!(
            rewrite_content_links(
                "<pre tabindex=\"0\"><code>already enhanced</code></pre>",
                &[],
                &[],
                LinkMode::Direct,
            ),
            "<pre tabindex=\"0\"><code>already enhanced</code></pre>"
        );
    }

    #[test]
    fn scrollable_tables_are_focusable_at_render_time() {
        assert_eq!(
            rewrite_content_links(
                "<table><tr><td>wide</td></tr></table>",
                &[],
                &[],
                LinkMode::Direct
            ),
            "<table tabindex=\"0\"><tr><td>wide</td></tr></table>"
        );
        assert_eq!(
            rewrite_content_links(
                "<table class=\"remote\" tabindex=\"0\"><tr></tr></table>",
                &[],
                &[],
                LinkMode::Direct,
            ),
            "<table class=\"remote\" tabindex=\"0\"><tr></tr></table>"
        );

        let table = data_table(&html! { tbody { tr { td { "wide" } } } }).into_string();
        assert!(
            table.contains(r#"<div class="table-scroll" tabindex="0">"#),
            "{table}"
        );
    }

    #[test]
    fn ap_id_mention_anchors_are_rewritten_in_app() {
        // Pleroma links mentions to the AP id (`/users/name`), not the
        // profile page the mention entity carries.
        let html = r#"<a href="https://remote.example/users/bob" class="u-url mention">@bob</a>"#;
        assert_eq!(
            rewrite_content_links(html, &bob_mention(), &[], LinkMode::Direct),
            r#"<a href="/@bob@remote.example" class="u-url mention">@bob</a>"#
        );
        // But a lookalike path elsewhere on the site stays external.
        let other = r#"<a href="https://remote.example/blog/users/bob">x</a>"#;
        assert_eq!(
            rewrite_content_links(other, &bob_mention(), &[], LinkMode::Direct),
            r#"<a href="https://remote.example/blog/users/bob" target="_blank" rel="nofollow noopener noreferrer">x</a>"#
        );
    }

    #[test]
    fn hashtag_anchors_are_rewritten_in_app() {
        // Mastodon's remote shape: origin-server href, display casing.
        let mastodon = r#"<a href="https://remote.example/tags/Rust" class="mention hashtag" rel="tag">#<span>Rust</span></a>"#;
        assert_eq!(
            rewrite_content_links(mastodon, &[], &rust_tag(), LinkMode::Direct),
            r#"<a href="/tags/rust" class="mention hashtag" rel="tag">#<span>Rust</span></a>"#
        );
        // Pleroma uses a singular `/tag/` path.
        let pleroma = r#"<a href="https://pleroma.example/tag/rust">#rust</a>"#;
        assert_eq!(
            rewrite_content_links(pleroma, &[], &rust_tag(), LinkMode::Direct),
            r#"<a href="/tags/rust">#rust</a>"#
        );
        // A tag the entity doesn't carry stays external.
        let unknown = rewrite_content_links(
            r#"<a href="https://remote.example/tags/other">#other</a>"#,
            &[],
            &rust_tag(),
            LinkMode::Direct,
        );
        assert!(unknown.contains(r#"href="https://remote.example/tags/other""#));
        assert!(unknown.contains(r#"target="_blank""#));
    }

    #[test]
    fn pixelfed_hashtags_stay_in_app_in_every_link_mode() {
        let tags = [crate::entities::shallow_tag_json("plamenu.test", "Bird")];
        let html = r##"<a href="https://pixelfed.social/discover/tags/Bird?src=hash" title="#Bird" class="u-url hashtag" rel="nofollow noopener noreferrer">#Bird</a>"##;
        let expected = r##"<a href="/tags/bird" title="#Bird" class="u-url hashtag" rel="nofollow noopener noreferrer">#Bird</a>"##;
        for mode in [LinkMode::Direct, LinkMode::Both, LinkMode::Resolve] {
            assert_eq!(rewrite_content_links(html, &[], &tags, mode), expected);
        }
    }

    #[test]
    fn remote_hashtag_links_match_decoded_names() {
        let tags = [crate::entities::shallow_tag_json("plamenu.test", "Krähen")];
        for href in [
            "https://remote.example/tag/Kr%C3%A4hen/?source=post#top",
            "https://remote.example/collections/tags/Kr%C3%A4hen",
            "https://friendica.example/search?tag=Kr%C3%A4hen",
            "https://snac.example?t=Kr%C3%A4hen",
            "https://bsky.app/search?q=%23Kr%C3%A4hen",
        ] {
            let html =
                format!(r#"<a class="mention hashtag" href="{href}">#<span>Krähen</span></a>"#);
            assert_eq!(
                rewrite_content_links(&html, &[], &tags, LinkMode::Both),
                r#"<a class="mention hashtag" href="/tags/krähen">#<span>Krähen</span></a>"#,
                "{href}"
            );
        }
    }

    #[test]
    fn ordinary_queries_and_unlisted_hashtags_stay_external() {
        for html in [
            r#"<a href="https://remote.example/search?tag=rust">search</a>"#,
            r#"<a href="https://remote.example/?next=/tags/rust">read</a>"#,
            r#"<a href="https://remote.example/#/tags/rust">read</a>"#,
            r#"<a class="hashtag" href="https://remote.example/discover/tags/Other?src=hash">#Other</a>"#,
        ] {
            let out = rewrite_content_links(html, &[], &rust_tag(), LinkMode::Both);
            assert!(out.contains(r#"href="https://remote.example/"#), "{out}");
            assert!(out.contains(r#"class="link-lookup""#), "{out}");
        }
    }

    #[test]
    fn external_links_open_in_a_new_tab() {
        // Remote sanitised HTML: ammonia sets `rel` but never `target`.
        assert_eq!(
            rewrite_content_links(
                r#"<p><a href="https://news.example/story" rel="nofollow noopener noreferrer">read</a></p>"#,
                &[],
                &[],
                LinkMode::Direct,
            ),
            r#"<p><a href="https://news.example/story" rel="nofollow noopener noreferrer" target="_blank">read</a></p>"#
        );
        // A bare anchor gains both.
        assert_eq!(
            rewrite_content_links(
                r#"<a href="https://x.example/y">y</a>"#,
                &[],
                &[],
                LinkMode::Direct
            ),
            r#"<a href="https://x.example/y" target="_blank" rel="nofollow noopener noreferrer">y</a>"#
        );
        // Locally-composed anchors already carry a target; it isn't doubled.
        let local = rewrite_content_links(
            r#"<a href="https://x.example/y" target="_blank" rel="nofollow noopener">y</a>"#,
            &[],
            &[],
            LinkMode::Direct,
        );
        assert_eq!(local.matches("target=").count(), 1);
        assert!(local.contains(r#"rel="nofollow noopener""#));
    }

    #[test]
    fn link_post_groups_its_target_and_optional_lookup_in_one_row() {
        let url = "https://example.org/articles/a-long-post";
        let content = crate::entities::fold_typed_content("<p>Body</p>", Some("Title"), Some(url));
        let both = rewrite_content_links(&content, &[], &[], LinkMode::Both);
        assert!(both.contains(
            r#"<p>Body</p><span class="status__link-row"><a class="status__external-link""#
        ));
        assert!(both.contains(r#"</span></a><a class="link-lookup" href="/web/go?"#));
        assert!(both.ends_with("</svg></a></span>"));
        for mode in [LinkMode::Direct, LinkMode::Resolve] {
            let single = rewrite_content_links(&content, &[], &[], mode);
            assert!(!single.contains("status__link-row"));
            assert!(!single.contains("link-lookup"));
            assert_eq!(single.contains("/web/go?"), mode == LinkMode::Resolve);
        }
    }

    #[test]
    fn external_link_modes_keep_the_lookup_outside_the_original_anchor() {
        let html = r##"<a href="https://example.org/a?b=1&amp;c=2"><b>post</b></a>, <a href="#here">here</a>"##;
        let path = r#"href="/web/go?url=https%3A%2F%2Fexample.org%2Fa%3Fb%3D1%26c%3D2""#;
        let both = rewrite_content_links(html, &[], &[], LinkMode::Both);
        assert!(both.contains(r#"href="https://example.org/a?b=1&amp;c=2" target="_blank""#));
        assert!(both.contains(r#"<b>post</b></a><a class="link-lookup" "#));
        assert!(both.contains(r#"aria-label="Try opening in Plamenu""#));
        assert_eq!(both.matches(path).count(), 1);
        assert_eq!(both.matches("/web/go").count(), 1);
        assert!(both.contains("</svg></a>, "));
        let automatic = rewrite_content_links(html, &[], &[], LinkMode::Resolve);
        assert!(automatic.contains(path));
        assert!(!automatic.contains("link-lookup"));
        assert!(!automatic.contains("https://example.org"));
        assert!(automatic.contains(r#"target="_blank""#));
        for mode in [LinkMode::Both, LinkMode::Resolve, LinkMode::Direct] {
            let mention = r#"<a href="https://remote.example/@bob" class="u-url mention">@bob</a>"#;
            let out = rewrite_content_links(mention, &bob_mention(), &[], mode);
            assert!(out.contains(r#"href="/@bob@remote.example""#));
            assert!(!out.contains("/web/go"));
            assert!(!out.contains("target="));
            let mail = rewrite_content_links(r#"<a href="mailto:x@y.z">mail</a>"#, &[], &[], mode);
            assert!(!mail.contains("/web/go"));
        }
    }

    #[test]
    fn escaped_hrefs_still_match_mentions() {
        let mentions = vec![json!({
            "id": "17",
            "username": "bob",
            "acct": "bob@remote.example",
            "url": "https://remote.example/@bob?x=1&y=2",
        })];
        let html =
            r#"<a href="https://remote.example/@bob?x=1&amp;y=2" class="u-url mention">@bob</a>"#;
        assert_eq!(
            rewrite_content_links(html, &mentions, &[], LinkMode::Direct),
            r#"<a href="/@bob@remote.example" class="u-url mention">@bob</a>"#
        );
    }

    #[test]
    fn non_anchor_markup_passes_through_the_link_pass() {
        let html = "<p>no links <b>here</b></p>";
        assert_eq!(
            rewrite_content_links(html, &[], &[], LinkMode::Direct),
            html
        );
        // An anchor with no attributes (nothing to rewrite) is left alone.
        assert_eq!(
            rewrite_content_links("<a>x</a>", &[], &[], LinkMode::Direct),
            "<a>x</a>"
        );
    }

    // ---- Filter verdicts -------------------------------------------------

    fn filtered_status(action: &str, contexts: &[&str]) -> Value {
        json!({
            "id": "1",
            "created_at": "2026-07-04T12:00:00Z",
            "visibility": "public",
            "content": "<p>verboten wares</p>",
            "account": { "id": "9", "acct": "bob", "display_name": "Bob",
                         "avatar": "/a.png", "url": "https://plamenu.test/@bob" },
            "media_attachments": [],
            "filtered": [{
                "filter": {
                    "id": "5",
                    "title": "Bad words",
                    "context": contexts,
                    "expires_at": null,
                    "filter_action": action,
                },
                "keyword_matches": ["verboten"],
                "status_matches": [],
            }],
        })
    }

    fn view_ctx(filter_context: Option<FilterContext>, viewer_id: Option<&str>) -> Ctx<'_> {
        Ctx {
            csrf: None,
            viewer_id,
            return_to: "/",
            filter_context,
            prefs: ViewPrefs::default(),
            locale: Locale::default(),
            clock: ViewerClock::utc(Locale::default()),
            admin: AdminCapabilities::default(),
        }
    }

    #[test]
    fn conversation_row_localizes_controls_and_participant_summary() {
        let mut ctx = view_ctx(None, Some("7"));
        ctx.csrf = Some("fixture-csrf");
        ctx.locale = Locale::negotiate(Some("ru"), None);
        let mut value = json!({"id":"17", "unread":true, "accounts":[
            {"id":"1", "acct":"alice", "display_name":"Alice"},
            {"id":"2", "acct":"bob", "display_name":"Bob"}
        ], "last_status":null});
        let rendered = conversation_row(&value, &ctx).into_string();
        assert!(rendered.contains(r#"<span class="conversation__separator"> и </span>"#));
        for text in [
            "Непрочитано:",
            "Действия с перепиской",
            "Отметить прочитанной",
            "Убрать из входящих",
            "Новое сообщение вернёт её обратно.",
            "Последнее сообщение в этой переписке удалено.",
        ] {
            assert!(rendered.contains(text), "{text}");
        }
        value["accounts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"3", "acct":"carol"}));
        value["unread"] = json!(false);
        let rendered = conversation_row(&value, &ctx).into_string();
        assert!(rendered.contains("и ещё"));
        assert!(rendered.contains("Отметить непрочитанной"));
        assert!(!rendered.contains("Непрочитано:"));
    }

    #[test]
    fn conversation_preview_marks_original_text_language_without_relabeling_ui() {
        let mut ctx = view_ctx(None, Some("7"));
        ctx.locale = Locale::negotiate(Some("ru"), None);
        let mut value = json!({"id":"17", "accounts":[], "last_status":{
            "id":"23", "language":"fr", "content":"<p>Bonjour</p>",
            "_translation":{"language":"en", "content":"<p>Hello</p>"}
        }});
        let rendered = conversation_row(&value, &ctx).into_string();
        assert!(
            rendered.contains(r#"<span class="conversation__preview" lang="fr"> Bonjour </span>"#)
        );
        assert!(rendered.contains(r#"<span class="conversation__meta">Открыть разговор"#));
        assert!(!rendered.contains(r#"lang="en""#));
        value["last_status"]["spoiler_text"] = json!("Attention <ici>");
        let rendered = conversation_row(&value, &ctx).into_string();
        assert!(rendered.contains(
            r#"<span class="conversation__preview" lang="fr">Attention &lt;ici&gt;</span>"#
        ));
        value["last_status"]["language"] = Value::Null;
        let rendered = conversation_row(&value, &ctx).into_string();
        assert!(
            rendered
                .contains(r#"<span class="conversation__preview">Attention &lt;ici&gt;</span>"#)
        );
    }

    #[test]
    fn conversation_media_fallback_inherits_the_interface_language() {
        let mut ctx = view_ctx(None, Some("7"));
        ctx.locale = Locale::negotiate(Some("ru"), None);
        let value = json!({"id":"17", "accounts":[], "last_status":{
            "id":"23", "language":"fr", "content":"<p> </p>"
        }});
        let rendered = conversation_row(&value, &ctx).into_string();
        assert!(rendered.contains(&format!(
            r#"<span class="conversation__preview">{}</span>"#,
            ctx.locale.text("conversation-media")
        )));
        assert!(!rendered.contains("lang="));
    }

    #[test]
    fn audio_release_offers_tracks_and_original_without_unplayable_queue_actions() {
        let mut value = json!({"id":"42","object_type":"Audio","visibility":"public",
            "uri":"https://music.test/v1/ap/artists/band/releases/19",
            "url":"https://music.test/band/release/album",
            "account":{"id":"7","acct":"band@music.test","uri":"https://music.test/v1/ap/artists/band"},
            "media_attachments":[]});
        let mut ctx = view_ctx(None, Some("8"));
        ctx.csrf = Some("listener-csrf");
        let rendered = music_actions(&Status(&value), &ctx).into_string();
        assert!(rendered.contains("/web/mirlo/42"));
        assert!(rendered.contains("https://music.test/band/release/album"));
        assert!(!rendered.contains("<form") && !rendered.contains("/music/player"));
        let anonymous = music_actions(&Status(&value), &view_ctx(None, None)).into_string();
        assert!(anonymous.contains("https://music.test/band/release/album"));
        assert!(anonymous.contains("/web/mirlo/42"));
        value["account"]["uri"] = json!("https://music.test/v1/ap/artists/other");
        assert!(
            !music_actions(&Status(&value), &ctx)
                .into_string()
                .contains("/web/mirlo/")
        );
        value["url"] = json!("javascript:alert(1)");
        assert!(
            music_actions(&Status(&value), &ctx)
                .into_string()
                .is_empty()
        );
    }

    #[test]
    fn audio_attachment_is_the_only_primary_post_player() {
        let value = json!({
            "id":"42", "object_type":"Audio", "visibility":"public",
            "uri":"https://plamenu.test/audio/42", "account":{"id":"8"},
            "media_attachments":[{"type":"audio","url":"/media/song.m4a"}]
        });
        let mut ctx = view_ctx(None, Some("7"));
        ctx.csrf = Some("listener-csrf");
        let rendered = music_actions(&Status(&value), &ctx).into_string();
        assert!(!rendered.contains("action=\"/web/music/play\""));
        assert!(rendered.contains("<details class=\"status__music-tools\">"));
        assert!(!rendered.contains(" open"));
        assert!(rendered.contains("Open in music player"));
        assert!(rendered.contains("Save to your library"));
        assert!(rendered.contains("Subscribe to track updates"));
    }

    fn notification_account(id: &str, username: &str, name: &str) -> Value {
        json!({
            "id": id,
            "acct": username,
            "username": username,
            "display_name": name,
            "avatar": "/avatar.png",
            "url": format!("https://plamenu.test/@{username}"),
            "emojis": [],
        })
    }

    #[test]
    fn every_supported_notification_type_has_an_informative_label() {
        for kind in crate::routes::notifications::TYPES {
            if plamenu_db::actor_notification::KINDS.contains(kind) {
                // Managed-actor wording comes from the shared entity presenter,
                // including its channel/community context, not this static map.
                let note = json!({"type": kind,
                    "account": notification_account("2", "bob", "Bob"),
                    "fallback": {"title": "Bob interacted with the managed channel"}});
                let rendered = notification_item(&note, &view_ctx(None, None)).into_string();
                assert!(rendered.contains("Bob interacted with the managed channel"));
                assert!(!rendered.contains("sent you a notification"));
                continue;
            }
            assert_ne!(
                notification_label(kind, Locale::default()),
                "sent you a notification",
                "notification kind {kind} fell through to the generic label"
            );
        }
    }

    #[test]
    fn collection_notification_renders_object_link_and_remove_action() {
        let note = json!({
            "type": "added_to_collection",
            "account": notification_account("2", "carol", "Carol"),
            "collection": {
                "id": "44",
                "url": "/@carol/collections/44",
                "name": "Carol's picks",
                "description": "<p>People worth following</p>",
                "item_count": 3,
                "items": [{ "account_id": "1", "state": "accepted" }],
            },
        });
        let ctx = Ctx {
            csrf: Some("token"),
            viewer_id: Some("1"),
            return_to: "/notifications",
            ..view_ctx(Some(FilterContext::Notifications), Some("1"))
        };
        let card = notification_item(&note, &ctx).into_string();

        for expected in [
            ">Carol</a>",
            "added you to a collection",
            "Carol's picks",
            "People worth following",
            "3 members",
            r#"href="/@carol/collections/44""#,
            "Open collection",
            "Remove me",
            r#"data-confirm-action="/web/collections/44/leave""#,
        ] {
            assert!(card.contains(expected), "missing {expected:?}: {card}");
        }
        assert!(!card.contains("account-card"), "{card}");
    }

    #[test]
    fn admin_report_notification_surfaces_target_evidence_and_review_link() {
        let note = json!({
            "type": "admin.report",
            "account": notification_account("2", "reporter", "Reporter"),
            "report": {
                "id": "77",
                "category": "spam",
                "comment": "Repeated unsolicited links",
                "target_account": {
                    "account": notification_account("3", "target", "Target")
                },
                "statuses": [{"id": "8"}, {"id": "9"}],
            },
        });
        let ctx = Ctx {
            admin: AdminCapabilities {
                manage_reports: true,
                ..AdminCapabilities::default()
            },
            ..view_ctx(Some(FilterContext::Notifications), Some("1"))
        };
        let card = notification_item(&note, &ctx).into_string();

        for expected in [
            "Reporter",
            "reported",
            "Target",
            "for spam",
            "2 posts were attached",
            "Repeated unsolicited links",
            r#"href="/admin/reports/77""#,
            "Review report",
        ] {
            assert!(card.contains(expected), "missing {expected:?}: {card}");
        }
        assert!(!card.contains("account-card"), "{card}");
    }

    #[test]
    fn moderation_warning_uses_the_specific_enforcement_action() {
        let note = json!({
            "type": "moderation_warning",
            "account": notification_account("1", "alice", "Alice"),
            "moderation_warning": {
                "id": "9",
                "action": "delete_statuses",
                "text": "This post broke rule 2",
            },
        });
        let card = notification_item(
            &note,
            &view_ctx(Some(FilterContext::Notifications), Some("1")),
        )
        .into_string();
        assert!(card.contains("Some of your posts were removed"), "{card}");
        assert!(card.contains("This post broke rule 2"), "{card}");
        assert!(card.contains(r#"href="/settings/strikes""#), "{card}");
    }

    #[test]
    fn warn_filter_collapses_only_in_its_context() {
        let value = filtered_status("warn", &["home"]);
        let status = Status(&value);
        let matching = filter_verdict(&status, &view_ctx(Some(FilterContext::Home), None), false);
        assert!(!matching.hide);
        assert_eq!(matching.warn, ["Bad words"]);

        // The same filter is inert on a page whose context it doesn't cover.
        let other = filter_verdict(&status, &view_ctx(Some(FilterContext::Public), None), false);
        assert!(other.warn.is_empty() && !other.hide);

        // And on surfaces with no filter context at all.
        let none = filter_verdict(&status, &view_ctx(None, None), false);
        assert!(none.warn.is_empty() && !none.hide);
    }

    #[test]
    fn hide_filter_drops_except_where_downgraded() {
        let value = filtered_status("hide", &["thread"]);
        let status = Status(&value);
        let ctx = view_ctx(Some(FilterContext::Thread), None);
        assert!(filter_verdict(&status, &ctx, false).hide);

        // The thread page's focused post downgrades hide to the warn bar.
        let focused = filter_verdict(&status, &ctx, true);
        assert!(!focused.hide);
        assert_eq!(focused.warn, ["Bad words"]);

        // Search results likewise never lose entries without a trace.
        let hide_public = filtered_status("hide", &["public"]);
        let search = filter_verdict(
            &Status(&hide_public),
            &view_ctx(Some(FilterContext::Search), None),
            false,
        );
        assert!(!search.hide);
        assert_eq!(search.warn, ["Bad words"]);
    }

    #[test]
    fn own_posts_are_never_filtered() {
        let value = filtered_status("hide", &["home"]);
        let verdict = filter_verdict(
            &Status(&value),
            &view_ctx(Some(FilterContext::Home), Some("9")),
            false,
        );
        assert!(!verdict.hide && verdict.warn.is_empty());
    }

    #[test]
    fn blur_filter_gates_media_not_the_post() {
        let value = filtered_status("blur", &["home"]);
        let verdict = filter_verdict(
            &Status(&value),
            &view_ctx(Some(FilterContext::Home), None),
            false,
        );
        assert!(!verdict.hide);
        assert!(verdict.warn.is_empty());
        assert_eq!(verdict.blur, ["Bad words"]);
    }

    #[test]
    fn boost_is_judged_by_its_target() {
        let mut wrapper = filtered_status("hide", &["home"]);
        // The booster is someone else; the target is the viewer's own post,
        // so the match is discarded (Mastodon checks the reblogged author).
        wrapper["reblog"] = filtered_status("hide", &["home"]);
        wrapper["reblog"]["account"]["id"] = json!("42");
        let verdict = filter_verdict(
            &Status(&wrapper),
            &view_ctx(Some(FilterContext::Home), Some("42")),
            false,
        );
        assert!(!verdict.hide);
    }

    #[test]
    fn warn_bar_and_hide_render_through_status_card() {
        let warn = filtered_status("warn", &["home"]);
        let ctx = view_ctx(Some(FilterContext::Home), None);
        // The filter title is a Fluent variable, so it renders wrapped in
        // bidi isolation marks; strip them before asserting on the label.
        let card = status_card(&Status(&warn), &ctx)
            .into_string()
            .replace(['\u{2068}', '\u{2069}'], "");
        assert!(card.contains("Filtered: Bad words"), "warn bar: {card}");
        assert!(card.contains("Show anyway"));
        assert!(card.contains("verboten wares"), "body stays reachable");

        let hidden = filtered_status("hide", &["home"]);
        assert_eq!(status_card(&Status(&hidden), &ctx).into_string(), "");
    }

    #[test]
    fn reply_context_displays_unicode_domains_for_self_and_other_mentions() {
        let acct = "norayr@xn--69aa8bzb.xn--y9a3aq";
        for author in ["8", "9"] {
            let value = json!({
                "in_reply_to_id": "12",
                "in_reply_to_account_id": "8",
                "account": {"id": author, "acct": acct},
                "mentions": [{"id": "8", "acct": acct}],
            });
            let markup = reply_context(&Status(&value), Locale::default()).into_string();
            assert!(markup.contains("norayr@թութ.հայ"), "{markup}");
            assert!(!markup.contains("xn--"), "{markup}");
            assert!(markup.contains("/web/statuses/12"));
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn russian_locale_flows_through_shared_status_card_controls() {
        let value = json!({
            "id": "17",
            "created_at": "2026-07-04T12:00:00Z",
            "edited_at": "2026-07-04T13:00:00Z",
            "visibility": "public",
            "url": "https://plamenu.test/@alice/17",
            "content": "<p>Привет</p>",
            "language": "ru",
            "spoiler_text": "Предупреждение",
            "sensitive": true,
            "in_reply_to_id": "12",
            "in_reply_to_account_id": "8",
            "mentions": [{"id": "8", "acct": "bob"}],
            "account": {
                "id": "9",
                "acct": "alice",
                "display_name": "Alice",
                "avatar": "/a.png",
                "url": "https://plamenu.test/@alice",
                "bot": true,
                "locked": true,
            },
            "media_attachments": [{
                "id": "1",
                "type": "image",
                "url": "/media/full.png",
                "preview_url": "/media/preview.png",
                "description": "описание",
            }],
            "poll": {
                "multiple": false,
                "expired": true,
                "voted": true,
                "votes_count": 5,
                "own_votes": [],
                "options": [
                    {"title": "Да", "votes_count": 3},
                    {"title": "Нет", "votes_count": 2},
                ],
            },
            "replies_count": 1,
            "reblogs_count": 2,
            "favourites_count": 3,
            "quote_approval": {
                "automatic": ["public"],
                "manual": [],
                "current_user": "automatic",
            },
        });
        let locale = Locale::negotiate(Some("ru"), None);
        let ctx = Ctx {
            csrf: Some("tok"),
            viewer_id: Some("1"),
            return_to: "/",
            filter_context: None,
            prefs: ViewPrefs::default(),
            locale,
            clock: ViewerClock::utc(Locale::default()),
            admin: AdminCapabilities::default(),
        };
        let card = status_card(&Status(&value), &ctx)
            .into_string()
            .replace(['\u{2068}', '\u{2069}'], "");

        for expected in [
            "Автоматизированный аккаунт",
            "Подписка требует одобрения",
            "Открыть профиль @alice",
            "Открыть вложенное изображение (1 из 1)",
            "изменено",
            "В ответ @bob",
            "5 голосов",
            "Завершён",
            "Ответить",
            "Продвинуть",
            "Цитировать",
            "В избранное",
            "В закладки",
            "Другие действия",
            "Копировать ссылку",
        ] {
            assert!(card.contains(expected), "missing {expected:?} in {card}");
        }
        assert!(!card.contains("Sensitive content"));
        assert!(!card.contains("More options"));
        assert!(
            card.contains(r#"<summary dir="auto" lang="ru">Предупреждение</summary>"#),
            "content warning language: {card}"
        );
        assert!(
            card.contains(
                r#"<div class="status__content" dir="auto" lang="ru"><p>Привет</p></div>"#
            ),
            "status language: {card}"
        );
        assert_eq!(
            card.matches(r#"class="poll__title" dir="auto" lang="ru""#)
                .count(),
            2,
            "poll option languages: {card}"
        );
        assert!(
            card.contains(r#"alt="описание" lang="ru""#),
            "media description language: {card}"
        );
    }

    #[test]
    fn status_text_direction_is_automatic_without_reversing_card_chrome() {
        // Remote RTL content can be labelled English, as in the reported quote.
        let mut value = filtered_status("warn", &["home"]);
        value["language"] = json!("en");
        value["content"] = json!("<p>كيف نقدر نوسّع مساحة الترجمة؟</p>");
        let ctx = view_ctx(None, None);
        let content_start = r#"<div class="status__content" dir="auto" lang="en">"#;
        let normal = status_card(&Status(&value), &ctx).into_string();
        assert!(normal.contains(content_start), "{normal}");
        assert_eq!(normal.matches(r#"dir="auto""#).count(), 1, "{normal}");

        let quote = cited_status_card(&Status(&value), LinkMode::Direct).into_string();
        assert!(quote.contains(content_start), "{quote}");
        assert_eq!(quote.matches(r#"dir="auto""#).count(), 1, "{quote}");

        value["spoiler_text"] = json!("تنبيه");
        let warning = status_card(&Status(&value), &ctx).into_string();
        assert!(warning.contains(content_start), "{warning}");
        assert!(warning.contains(r#"<summary dir="auto" lang="en">تنبيه</summary>"#));
        let history = edit_history(&[value], &ctx.clock, ctx.locale).into_string();
        assert!(history.contains(content_start), "{history}");
        assert!(history.contains(r#"<p class="history__spoiler" dir="auto" lang="en">"#));
    }

    #[test]
    fn rendered_status_language_prefers_the_active_translation() {
        let value = json!({
            "language": "de",
            "_translation": {
                "content": "<p>Bonjour</p>",
                "language": "fr",
            },
        });
        assert_eq!(Status(&value).rendered_language(), Some("fr"));
    }

    #[test]
    fn confirmed_menu_forms_have_script_and_no_script_paths() {
        let rendered = menu_form(
            "/web/statuses/17/delete",
            "Delete",
            true,
            Some("Delete this post?"),
            "token",
            "/@alice/17",
        )
        .into_string();
        assert!(rendered.contains(r#"action="/web/confirm""#), "{rendered}");
        assert!(
            rendered.contains(r#"data-confirm-action="/web/statuses/17/delete""#),
            "{rendered}"
        );
        assert!(
            rendered.contains(r#"name="confirm_action" value="/web/statuses/17/delete""#),
            "{rendered}"
        );
        assert!(
            rendered.contains(r#"name="confirm_message" value="Delete this post?""#),
            "{rendered}"
        );
    }

    // ---- Contextual privileged-tools menus ------------------------------

    fn account_entity(id: &str, acct: &str, group: bool) -> Value {
        json!({
            "id": id,
            "acct": acct,
            "username": acct.split('@').next().unwrap_or(acct),
            "display_name": "Target",
            "avatar": "/a.png",
            "url": "https://example.test/profile",
            "group": group,
        })
    }

    #[test]
    fn account_privileged_menu_follows_target_and_exact_capabilities() {
        let locale = Locale::default();
        let local_person = account_entity("9", "bob", false);
        assert!(
            account_privileged_menu(
                &Account(&local_person),
                AdminCapabilities::default(),
                None,
                locale,
            )
            .is_none()
        );

        let account_admin = AdminCapabilities {
            manage_users: true,
            ..AdminCapabilities::default()
        };
        let menu = account_privileged_menu(&Account(&local_person), account_admin, None, locale)
            .unwrap()
            .into_string();
        assert!(menu.contains("data-privileged-menu"), "{menu}");
        assert!(menu.contains(r#"href="/admin/accounts/9""#), "{menu}");
        assert!(!menu.contains("/admin/instances/"), "{menu}");

        let remote_person = account_entity("10", "carol@remote.example", false);
        let federation_admin = AdminCapabilities {
            manage_federation: true,
            ..AdminCapabilities::default()
        };
        let menu =
            account_privileged_menu(&Account(&remote_person), federation_admin, None, locale)
                .unwrap()
                .into_string();
        assert!(
            menu.contains(r#"href="/admin/instances/remote.example""#),
            "{menu}"
        );
        assert!(!menu.contains("/admin/accounts/10"), "{menu}");

        let mut emoji_profile = remote_person.clone();
        emoji_profile["emojis"] = json!([{
            "shortcode": "blobcat",
            "url": "/media/proxy/emoji/1",
        }]);
        let emoji_admin = AdminCapabilities {
            manage_custom_emojis: true,
            ..AdminCapabilities::default()
        };
        let menu = account_privileged_menu(&Account(&emoji_profile), emoji_admin, None, locale)
            .unwrap()
            .into_string();
        assert!(
            menu.contains(r#"href="/admin/custom-emojis/borrow/account/10""#),
            "{menu}"
        );
        assert!(!menu.contains("/admin/accounts/10"), "{menu}");

        let local_group = account_entity("11", "hiking", true);
        let group_admin = AdminCapabilities {
            manage_groups: true,
            ..AdminCapabilities::default()
        };
        let menu = account_privileged_menu(
            &Account(&local_group),
            group_admin,
            Some("/groups/11/manage"),
            locale,
        )
        .unwrap()
        .into_string();
        assert!(menu.contains(r#"href="/groups/11/manage""#), "{menu}");
        assert!(menu.contains(r#"href="/admin/groups/11""#), "{menu}");

        // A remote Group has no group-console record; with MANAGE_USERS it
        // deliberately falls back to the known account record.
        let remote_group = account_entity("12", "memes@remote.example", true);
        let menu = account_privileged_menu(&Account(&remote_group), account_admin, None, locale)
            .unwrap()
            .into_string();
        assert!(menu.contains(r#"href="/admin/accounts/12""#), "{menu}");
        assert!(!menu.contains("/admin/groups/12"), "{menu}");
    }

    // ---- Group moderation in the shield menu ---------------------------

    fn group_post_entity() -> Value {
        json!({
            "id": "42",
            "created_at": "2026-07-13T12:00:00Z",
            "visibility": "public",
            "content": "<p>trail report</p>",
            "url": "https://plamenu.test/@bob/42",
            "account": { "id": "9", "acct": "bob", "username": "bob",
                         "display_name": "Bob", "avatar": "/a.png",
                         "url": "https://plamenu.test/@bob" },
            "media_attachments": [],
        })
    }

    fn mod_ctx() -> Ctx<'static> {
        Ctx {
            csrf: Some("tok"),
            viewer_id: Some("1"),
            return_to: "/@hiking",
            filter_context: None,
            prefs: ViewPrefs::default(),
            locale: Locale::default(),
            clock: ViewerClock::utc(Locale::default()),
            admin: AdminCapabilities::default(),
        }
    }

    #[test]
    fn group_vote_controls_expose_synchronizable_state() {
        let mut value = group_post_entity();
        value["group_post"] = json!(true);
        value["favourites_count"] = json!(7);
        value["downvotes_count"] = json!(2);
        value["favourited"] = json!(true);
        let card = status_card(&Status(&value), &mod_ctx()).into_string();

        assert!(card.contains(r#"data-action="upvote""#), "{card}");
        assert!(
            card.contains(r#"action="/web/statuses/42/unupvote""#),
            "{card}"
        );
        assert!(card.contains(r#"data-action="downvote""#), "{card}");
        assert!(
            card.contains(r#"class="status__score" title="Score">5</span>"#),
            "{card}"
        );
        assert!(card.contains(r#"data-inactive-title="Upvote""#), "{card}");
        assert!(
            card.contains(r#"data-active-title="Remove upvote""#),
            "{card}"
        );
        assert!(
            card.contains(r#"class="action action__btn is-active" aria-pressed="true""#),
            "{card}"
        );
        assert!(!card.contains(r#"role="menu""#), "{card}");
        assert!(!card.contains(r#"aria-haspopup="menu""#), "{card}");
    }

    #[test]
    fn custom_selectors_expose_linked_composite_semantics() {
        let menu = compose_menu(
            "visibility",
            "Visibility",
            "public",
            &VISIBILITY_LEVELS,
            Locale::default(),
        )
        .into_string();
        assert!(
            menu.contains(r#"aria-controls="compose-visibility-options""#),
            "{menu}"
        );
        assert!(
            menu.contains(
                r#"id="compose-visibility-options" role="listbox" aria-label="Visibility""#
            ),
            "{menu}"
        );
        assert!(menu.contains(r#"role="option" tabindex="-1""#), "{menu}");

        let languages = crate::languages::LANGUAGES
            .iter()
            .take(3)
            .collect::<Vec<_>>();
        let combo = language_combo(
            "language",
            "Post language",
            &languages,
            languages[0].code,
            Locale::default(),
        )
        .into_string();
        assert!(
            combo.contains(
                r#"role="combobox" aria-autocomplete="list" aria-expanded="false" aria-controls="compose-language-options""#
            ),
            "{combo}"
        );
        assert!(
            combo.contains(
                r#"id="compose-language-options" role="listbox" aria-label="Post language""#
            ),
            "{combo}"
        );
    }

    #[test]
    fn group_moderator_gets_contextual_menu_verbs() {
        // A fresh top-level post: remove, lock, and pin all offered, each as a
        // POST to the group action; pin/unpin and lock/unlock are single
        // contextual verbs, not both at once.
        let mut value = group_post_entity();
        inject_group_mod(&mut value, 7, false, false);
        let card = status_card(&Status(&value), &mod_ctx()).into_string();
        assert!(card.contains("data-privileged-menu"), "{card}");
        assert!(card.contains("Moderate"), "{card}");
        assert!(
            card.contains(r#"action="/web/groups/7/posts/42/remove""#),
            "{card}"
        );
        assert!(card.contains("Remove from group"));
        assert!(card.contains(r#"action="/web/groups/7/posts/42/lock""#));
        assert!(card.contains("Lock thread") && !card.contains("Unlock thread"));
        assert!(card.contains(r#"action="/web/groups/7/posts/42/pin""#));
        assert!(card.contains("Pin in group") && !card.contains("Unpin from group"));

        // Pinned + locked flips both to their inverse (single contextual verb).
        let mut pinned = group_post_entity();
        inject_group_mod(&mut pinned, 7, true, true);
        let card = status_card(&Status(&pinned), &mod_ctx()).into_string();
        assert!(
            card.contains(r#"action="/web/groups/7/posts/42/pin?unpin=1""#),
            "{card}"
        );
        assert!(card.contains("Unpin from group") && !card.contains("Pin in group"));
        assert!(card.contains(r#"action="/web/groups/7/posts/42/lock?unlock=1""#));
        assert!(card.contains("Unlock thread") && !card.contains("Lock thread"));
    }

    #[test]
    fn group_comment_has_no_pin() {
        // A reply (comment) can be removed or its thread locked, but not pinned.
        let mut reply = group_post_entity();
        reply["in_reply_to_id"] = json!("40");
        inject_group_mod(&mut reply, 7, false, false);
        let card = status_card(&Status(&reply), &mod_ctx()).into_string();
        assert!(card.contains("Remove from group"), "{card}");
        assert!(
            !card.contains("/posts/42/pin"),
            "no pin for a comment: {card}"
        );
    }

    #[test]
    fn group_mod_context_rides_the_boosted_object() {
        // A group announce carries the moderation context on the *reblogged*
        // post — what the card unwraps to and the menu acts on.
        let mut boost = json!({
            "id": "100",
            "created_at": "2026-07-13T12:00:00Z",
            "visibility": "public",
            "content": "",
            "media_attachments": [],
            "account": { "id": "7", "acct": "hiking", "username": "hiking",
                         "display_name": "Hiking", "avatar": "/g.png",
                         "url": "https://plamenu.test/@hiking", "group": true },
            "reblog": group_post_entity(),
        });
        inject_group_mod(&mut boost, 7, true, false);
        assert_eq!(displayed_status_id(&boost), Some(42));
        assert!(boost["reblog"].get("_group_mod").is_some());
        assert!(boost.get("_group_mod").is_none(), "not on the wrapper");
        // Rendered, the unwrapped card shows the contextual (pinned) verbs.
        let card = status_card(&Status(&boost), &mod_ctx()).into_string();
        assert!(
            card.contains(r#"action="/web/groups/7/posts/42/remove""#),
            "{card}"
        );
        assert!(card.contains("Unpin from group"));

        // Site-level shortcuts follow that same displayed object: the
        // original author, never the Group Announce wrapper.
        let mut ctx = mod_ctx();
        ctx.admin.manage_users = true;
        let card = status_card(&Status(&boost), &ctx).into_string();
        assert!(card.contains(r#"href="/admin/accounts/9""#), "{card}");
        assert!(!card.contains("/admin/groups/7"), "{card}");
    }

    #[test]
    fn no_group_mod_menu_without_context() {
        // An ordinary post (no injected context) shows no Moderate section.
        let value = group_post_entity();
        let card = status_card(&Status(&value), &mod_ctx()).into_string();
        assert!(!card.contains("Remove from group"), "{card}");
        assert!(!card.contains("status__menu-label"), "{card}");
    }
}
