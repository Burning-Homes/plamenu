//! One vocabulary for typed queries, form fields and saved searches.
//! Untrusted strings are never SQL identifiers or executable expressions.

use std::fmt::Write as _;
use time::{Date, OffsetDateTime, format_description::well_known::Rfc3339};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub(crate) enum Scope {
    #[default]
    All,
    People,
    Posts,
    Groups,
    Videos,
    Tags,
    Audio,
    Collections,
    Apps,
    Events,
    Servers,
    Settings,
}

impl Scope {
    pub const ALL: [Self; 12] = [
        Self::All,
        Self::People,
        Self::Posts,
        Self::Groups,
        Self::Videos,
        Self::Tags,
        Self::Audio,
        Self::Collections,
        Self::Apps,
        Self::Events,
        Self::Servers,
        Self::Settings,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::People => "people",
            Self::Posts => "posts",
            Self::Groups => "groups",
            Self::Videos => "videos",
            Self::Tags => "tags",
            Self::Audio => "audio",
            Self::Collections => "collections",
            Self::Apps => "apps",
            Self::Events => "events",
            Self::Servers => "servers",
            Self::Settings => "settings",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|scope| scope.key() == s)
            .or(match s {
                "person" | "account" | "accounts" => Some(Self::People),
                "post" | "statuses" => Some(Self::Posts),
                "group" | "community" | "communities" => Some(Self::Groups),
                "video" => Some(Self::Videos),
                "tag" | "hashtag" | "hashtags" => Some(Self::Tags),
                "music" => Some(Self::Audio),
                "collection" => Some(Self::Collections),
                "app" => Some(Self::Apps),
                "event" => Some(Self::Events),
                "server" => Some(Self::Servers),
                "setting" => Some(Self::Settings),
                _ => None,
            })
    }

    pub fn anonymous(self) -> bool {
        matches!(self, Self::All | Self::Tags | Self::People | Self::Groups)
    }

    pub fn kinds(self) -> &'static [&'static str] {
        match self {
            Self::People => &["individual", "organization", "bot", "service"],
            Self::Posts => &[
                "note", "article", "thread", "reply", "quote", "poll", "event", "video", "audio",
            ],
            Self::Videos => &[
                "recording",
                "channel",
                "live",
                "upcoming",
                "replay",
                "clip",
                "video-playlist",
            ],
            Self::Audio => &[
                "track",
                "artist",
                "album",
                "playlist",
                "library",
                "podcast",
                "episode",
                "radio",
                "audio-post",
            ],
            Self::Collections => &[
                "account-collection",
                "post-collection",
                "playlist",
                "library",
                "video-playlist",
            ],
            Self::Apps => &["personal", "instance", "catalogue", "session"],
            Self::Settings => &["mine", "admin"],
            _ => &[],
        }
    }

    pub fn sorts(self) -> &'static [&'static str] {
        match self {
            Self::All => &["relevance"],
            Self::People => &[
                "relevance",
                "name",
                "active",
                "newest",
                "oldest",
                "followed",
                "followers",
            ],
            Self::Groups => &["relevance", "name", "active", "members", "newest", "oldest"],
            Self::Tags => &["relevance", "name", "popular"],
            Self::Posts => &[
                "relevance",
                "newest",
                "oldest",
                "received",
                "active",
                "replies",
                "likes",
                "boosts",
                "saved",
            ],
            Self::Videos => &[
                "relevance",
                "newest",
                "oldest",
                "shortest",
                "longest",
                "views",
                "replies",
                "watched",
                "upcoming",
            ],
            Self::Audio => &[
                "relevance",
                "newest",
                "oldest",
                "name",
                "artist",
                "album",
                "year",
                "track",
                "shortest",
                "longest",
                "played",
                "plays",
            ],
            Self::Collections => &["relevance", "updated", "name", "newest", "oldest", "size"],
            Self::Apps => &["relevance", "name", "updated", "newest", "size"],
            Self::Events => &["relevance", "upcoming", "newest", "oldest", "updated"],
            Self::Servers => &["relevance", "name", "members"],
            Self::Settings => &["relevance", "section"],
        }
    }

    /// Order also determines which filters appear above the fold. Only
    /// controls supported by the chosen provider are advertised.
    pub fn fields(self) -> &'static [Key] {
        #[allow(clippy::enum_glob_use)] // Table of supported filters by scope.
        use Key::*;
        match self {
            Self::All => &[Origin, Server, Source],
            Self::People => &[
                Kind,
                Relationship,
                Server,
                Origin,
                Feed,
                Collection,
                Bio,
                Profile,
                Featured,
                Notes,
                Active,
                Since,
                Until,
                Within,
                Source,
            ],
            Self::Groups => &[
                Relationship,
                Server,
                Origin,
                Access,
                Members,
                Language,
                Tag,
                Active,
                Sensitive,
                Since,
                Until,
                Within,
                Source,
            ],
            Self::Posts => &[
                In,
                From,
                Group,
                Kind,
                Since,
                Until,
                Within,
                Has,
                Is,
                Tag,
                AnyTag,
                Language,
                Server,
                Origin,
                Relationship,
                Feed,
                Collection,
                Folder,
                Mentions,
                Domain,
                Url,
                Title,
                Field,
                Visibility,
                Sensitive,
                Replies,
                Likes,
                Boosts,
                Length,
                Words,
                Source,
            ],
            Self::Tags => &[In, Related],
            Self::Videos => &[
                Kind, Channel, Duration, In, From, Since, Until, Within, Language, Captions,
                Height, Category, Licence, Has, Watch, Collection, Server, Origin, Sensitive,
                Known, Field, Source,
            ],
            Self::Audio => &[
                Kind, Artist, Album, Duration, Genre, Year, In, Owner, Tag, Format, Quality,
                Download, Played, Collection, Server, Origin, Since, Until, Within, Known,
                Explicit, Field,
            ],
            Self::Collections => &[
                Kind, Owner, Contains, In, Server, Origin, Since, Until, Within, Size, Tag,
                Visibility,
            ],
            Self::Apps => &[Kind, Category, In, Version, Size, Publisher],
            Self::Events => &[
                When, Since, Until, Where, Place, From, Group, Attendance, Access, Capacity,
                Category, Language, Server, Origin, Sensitive,
            ],
            Self::Servers => &[Server, Capability, In, Members],
            Self::Settings => &[Kind, Area],
        }
    }

    pub fn accepts_collection(self, family: &str) -> bool {
        matches!(
            (self, family),
            (Self::People | Self::Posts, "account")
                | (Self::Posts, "post")
                | (Self::Videos, "video")
                | (Self::Audio, "music")
        )
    }

    pub fn accepts(self, key: Key) -> bool {
        self.fields().contains(&key)
            || (matches!(key, Key::After | Key::Before | Key::During)
                && self.fields().contains(&Key::Since))
    }
}

macro_rules! keys {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Debug,Clone,Copy,PartialEq,Eq,PartialOrd,Ord)]
        pub(crate) enum Key { $($variant),+ }
        impl Key {
            pub fn parse(value:&str)-> Option<Self> {
                match value { $($name=>Some(Self::$variant),)+ _=>None }
            }
            pub fn name(self)-> &'static str {
                match self { $(Self::$variant=>$name,)+ }
            }
        }
    }
}

keys! {
    Related=>"related",AnyTag=>"anytag",Featured=>"featured",Notes=>"notes",Active=>"active",Capacity=>"capacity",Words=>"words", Known=>"known",Explicit=>"explicit",
    Kind=>"kind", Area=>"area", Origin=>"origin", Source=>"source", Server=>"server",
    Relationship=>"relationship", From=>"from", In=>"in", Group=>"group",
    Owner=>"owner", Channel=>"channel", Feed=>"feed", Collection=>"collection",
    Folder=>"folder", Contains=>"contains", Mentions=>"mentions",
    Tag=>"tag", Language=>"language", Within=>"within", Since=>"since", Until=>"until",
    Before=>"before", After=>"after", During=>"during", Has=>"has", Is=>"is",
    Title=>"title", Field=>"field", Bio=>"bio", Domain=>"domain", Url=>"url",
    Profile=>"profile", Access=>"access", Visibility=>"visibility",
    Sensitive=>"sensitive", Replies=>"replies", Likes=>"likes", Boosts=>"boosts",
    Length=>"length", Members=>"members", Duration=>"duration", Captions=>"captions",
    Height=>"height", Category=>"category", Licence=>"licence", Watch=>"watch",
    Artist=>"artist", Album=>"album", Genre=>"genre", Year=>"year", Format=>"format", Quality=>"quality", Download=>"download",
    Played=>"played", Size=>"size", Version=>"version", Publisher=>"publisher", When=>"when", Where=>"where",
    Place=>"place", Attendance=>"attendance", Capability=>"capability",
}

impl Key {
    pub fn choices(self, scope: Scope) -> &'static [&'static str] {
        match self {
            Self::Kind => scope.kinds(),
            Self::Origin => &["local", "remote"],
            Self::Explicit => &["clean", "explicit"],
            Self::Download => &["original"],
            Self::Quality => &["lossless", "lossy"],
            Self::Known => &["known", "unknown"],
            Self::Within | Self::Active => &["day", "week", "month", "year"],
            Self::Source => &["stored", "discover"],
            Self::Relationship => match scope {
                Scope::Groups => &["following", "managed", "unfollowed"],
                _ => &["following", "followers", "mutuals", "unfollowed", "neither"],
            },
            Self::In => match scope {
                Scope::Posts => &[
                    "public",
                    "library",
                    "mine",
                    "following",
                    "mentions",
                    "favourites",
                    "bookmarks",
                    "boosts",
                    "participated",
                    "voted",
                ],
                Scope::Tags => &["following"],
                Scope::Videos => &["following", "mine"],
                Scope::Audio => &["mine", "saved", "liked", "subscribed"],
                Scope::Collections => &["mine", "public"],
                Scope::Apps => &["owned", "joined", "invited"],
                Scope::Servers => &["following", "connected", "verified-source"],
                _ => &[],
            },
            Self::Has if scope == Scope::Videos => &[
                "captions",
                "audio-description",
                "spoken-visuals",
                "transcript",
            ],
            Self::Has | Self::Is => &[
                "image",
                "video",
                "audio",
                "media",
                "poll",
                "link",
                "embed",
                "sensitive",
                "reply",
                "quote",
                "edited",
                "alt-text",
                "missing-alt",
            ],
            Self::Field if matches!(scope, Scope::Videos | Scope::Audio) => {
                &["title", "body", "warning", "alt", "transcript"]
            }
            Self::Field => &[
                "body",
                "title",
                "warning",
                "alt",
                "poll",
                "links",
                "preview",
                "transcript",
            ],
            Self::Visibility if scope == Scope::Collections => {
                &["public", "private", "local", "unlisted"]
            }
            Self::Visibility => &["public", "unlisted", "local", "private", "direct"],
            Self::Profile => &["avatar", "bio", "verified", "locked", "open", "moved"],
            Self::Sensitive => &["exclude", "only"],
            Self::Access if scope == Scope::Groups => &["open", "restricted"],
            Self::Access => &["free", "restricted", "invite", "external"],
            Self::Watch => &["unwatched", "started", "completed"],
            Self::Played => &["yes", "no", "started"],
            Self::When => &["upcoming", "ongoing", "past", "cancelled"],
            Self::Where => &["online", "physical"],
            Self::Attendance => &["attending", "pending", "invited", "available"],
            _ => &[],
        }
    }

    pub fn excludable(self) -> bool {
        matches!(
            self,
            Self::Has
                | Self::Is
                | Self::Tag
                | Self::From
                | Self::Group
                | Self::Server
                | Self::Mentions
                | Self::Language
                | Self::Before
                | Self::After
                | Self::During
                | Self::Channel
                | Self::Owner
        )
    }

    pub fn repeatable(self) -> bool {
        matches!(
            self,
            Self::Has
                | Self::Is
                | Self::Tag
                | Self::AnyTag
                | Self::From
                | Self::Server
                | Self::Language
                | Self::Mentions
                | Self::Channel
                | Self::Group
                | Self::Owner
        )
    }

    fn default_scope(self, value: &str) -> Scope {
        match self {
            Self::Bio | Self::Profile | Self::Active | Self::Featured | Self::Notes => {
                Scope::People
            }
            Self::Members => Scope::Groups,
            Self::Related => Scope::Tags,
            Self::Duration
            | Self::Channel
            | Self::Captions
            | Self::Height
            | Self::Licence
            | Self::Watch => Scope::Videos,
            Self::Artist
            | Self::Album
            | Self::Genre
            | Self::Year
            | Self::Played
            | Self::Quality
            | Self::Download
            | Self::Format
            | Self::Explicit => Scope::Audio,
            Self::Version | Self::Publisher => Scope::Apps,
            Self::Size | Self::Contains | Self::Owner => Scope::Collections,
            Self::When | Self::Where | Self::Place | Self::Attendance | Self::Capacity => {
                Scope::Events
            }
            Self::Capability => Scope::Servers,
            Self::Area => Scope::Settings,
            Self::Kind => Scope::ALL
                .into_iter()
                .find(|s| s.kinds().contains(&value))
                .unwrap_or_default(),
            Self::Origin | Self::Source | Self::Server => Scope::All,
            _ => Scope::Posts,
        }
    }

    pub fn is_date(self) -> bool {
        matches!(
            self,
            Self::Within | Self::Since | Self::Until | Self::Before | Self::After | Self::During
        )
    }

    pub fn numeric(self) -> bool {
        matches!(
            self,
            Self::Duration
                | Self::Height
                | Self::Members
                | Self::Replies
                | Self::Likes
                | Self::Boosts
                | Self::Year
                | Self::Length
                | Self::Words
                | Self::Capacity
                | Self::Size
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rule {
    pub key: Key,
    pub value: String,
    pub exclude: bool,
}

impl Rule {
    pub fn syntax(&self) -> String {
        let sign = if self.exclude { "-" } else { "" };
        let key = self.key.name();
        let v = &self.value;
        if v.contains(['"', '\\']) || v.contains(char::is_whitespace) {
            format!(
                r#"{sign}{key}:"{}""#,
                v.replace('\\', "\\\\").replace('"', r#"\""#)
            )
        } else {
            format!("{sign}{key}:{v}")
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Query {
    pub scope: Scope,
    pub text: String,
    pub expanded: Option<String>,
    pub rules: Vec<Rule>,
    pub sort: String,
    pub full: bool,
    pub personal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Problem {
    TooLong,
    Invalid,
    Operator,
    Grouping,
    Conflict,
    Date,
    Range,
    Sort,
    Reference,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Bounds {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub strict: bool,
}

impl Bounds {
    pub fn parse(raw: &str, duration: bool) -> Option<Self> {
        let num = |s: &str| {
            let mut factor = 1.;
            let mut text = s.trim();
            if duration {
                for (unit, n) in [("h", 3600.), ("m", 60.), ("s", 1.)] {
                    if let Some(value) = text.strip_suffix(unit) {
                        text = value;
                        factor = n;
                        break;
                    }
                }
            }
            let v = text.parse::<f64>().ok()? * factor;
            (v.is_finite() && (0.0..=1e12).contains(&v) && (duration || v.fract() == 0.))
                .then_some(v)
        };
        let (min, max, strict) = if let Some((left, right)) = raw.split_once("..") {
            let low = if left.is_empty() {
                None
            } else {
                Some(num(left)?)
            };
            let high = if right.is_empty() {
                None
            } else {
                Some(num(right)?)
            };
            if low.is_none() && high.is_none() || low.zip(high).is_some_and(|(a, b)| a > b) {
                return None;
            }
            (low, high, false)
        } else if let Some(rest) = raw.strip_prefix('>') {
            (
                Some(num(rest.strip_prefix('=').unwrap_or(rest))?),
                None,
                !rest.starts_with('='),
            )
        } else if let Some(rest) = raw.strip_prefix('<') {
            (
                None,
                Some(num(rest.strip_prefix('=').unwrap_or(rest))?),
                !rest.starts_with('='),
            )
        } else {
            let n = num(raw)?;
            (Some(n), Some(n), false)
        };
        Some(Self { min, max, strict })
    }
}

pub(crate) fn date(s: &str) -> Option<Date> {
    Date::parse(s, time::macros::format_description!("[year]-[month]-[day]")).ok()
}
pub(crate) fn instant(s: &str) -> Option<OffsetDateTime> {
    if let Ok(epoch) = s.parse::<i64>() {
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(epoch) * 1_000_000).ok()
    } else {
        OffsetDateTime::parse(s, &Rfc3339).ok()
    }
}

/// Keep quoted phrases, escaped quotes and URLs intact. PostgreSQL's
/// websearch parser handles phrases, exclusions and OR in the remaining text.
pub(crate) fn tokens(input: &str) -> Vec<&str> {
    let mut quoted = false;
    let mut escaped = false;
    input
        .split(|c: char| {
            if c == '"' && !escaped {
                quoted = !quoted;
            }
            escaped = c == '\\' && !escaped;
            c.is_whitespace() && !quoted
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn clean_value(s: &str) -> String {
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        s[1..s.len() - 1]
            .replace(r#"\""#, "\"")
            .replace("\\\\", "\\")
    } else {
        s.to_owned()
    }
}

fn parse_type(value: &str) -> Result<(Scope, Option<&str>), Problem> {
    if let Some(scope) = Scope::parse(value) {
        return Ok((scope, None));
    }
    Scope::ALL
        .into_iter()
        .find(|s| s.kinds().contains(&value))
        .map(|s| (s, Some(value)))
        .ok_or(Problem::Invalid)
}

impl Default for Query {
    fn default() -> Self {
        Self {
            scope: Scope::All,
            text: String::new(),
            expanded: None,
            rules: Vec::new(),
            sort: "relevance".into(),
            full: false,
            personal: true,
        }
    }
}

impl Query {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.rules.is_empty()
    }
    pub fn value(&self, k: Key) -> Option<&str> {
        self.rules
            .iter()
            .find(|rule| rule.key == k && !rule.exclude)
            .map(|r| r.value.as_str())
    }
    pub fn has(&self, k: Key) -> bool {
        self.rules.iter().any(|r| r.key == k)
    }
    pub fn kind(&self) -> Option<&str> {
        self.value(Key::Kind)
    }

    // The ordinary no-script form supplies two inclusive bounds. Store the
    // same operator as the syntax editor so saved queries need no UI state.
    fn ranges(&mut self, pairs: &[(String, String)]) -> Result<(), Problem> {
        for (i, (name, raw)) in pairs.iter().enumerate() {
            let Some((side, field)) = name.split_once('.') else {
                continue;
            };
            if !matches!(side, "min" | "max") || raw.is_empty() {
                continue;
            }
            let key = Key::parse(field)
                .filter(|k| k.numeric())
                .ok_or(Problem::Invalid)?;
            let get = |prefix: &str| {
                pairs
                    .iter()
                    .find(|(name, _)| name.split_once('.') == Some((prefix, field)))
                    .map_or("", |(_, v)| v.trim())
            };
            let lower = get("min");
            let upper = get("max");
            if side == "max" && !lower.is_empty() {
                continue;
            }
            if pairs[..i].iter().any(|(k, _)| k == name)
                || pairs[i + 1..].iter().any(|(k, _)| k == name)
            {
                return Err(Problem::Conflict);
            }
            let unit = if key == Key::Duration {
                match get("unit") {
                    "" | "s" => "s",
                    "m" => "m",
                    "h" => "h",
                    _ => return Err(Problem::Range),
                }
            } else {
                ""
            };
            let bound = |v: &str| -> Result<String, Problem> {
                if v.is_empty() {
                    return Ok(String::new());
                }
                if !v.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
                    || v.matches('.').count() > 1
                {
                    return Err(Problem::Range);
                }
                Ok(format!("{v}{unit}"))
            };
            let lo = bound(lower)?;
            let hi = bound(upper)?;
            let value = if lo == hi { lo } else { format!("{lo}..{hi}") };
            self.add(key, value, false)?;
        }
        Ok(())
    }

    /// Repeated 'rule' values are carried by the short search form. The
    /// expanded form uses named fields and replaces the previous rule set.
    pub fn parse(pairs: &[(String, String)]) -> Result<Self, Problem> {
        if pairs.len() > 128 || pairs.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>() > 8192 {
            return Err(Problem::TooLong);
        }
        let get = |k: &str| {
            pairs
                .iter()
                .rev()
                .find(|(key, _)| key == k)
                .map_or("", |(_, v)| v.trim())
        };
        let mut q = Self::default();
        if !get("scope").is_empty() {
            q.scope = Scope::parse(get("scope")).ok_or(Problem::Invalid)?;
        }
        if !get("sort").is_empty() {
            get("sort").clone_into(&mut q.sort);
        }
        q.personal = get("personal") != "0";
        q.full = get("view") == "full";
        let raw = get("q");
        if raw.len() > 4096 || raw.contains('\0') {
            return Err(Problem::TooLong);
        }
        let mut text = Vec::new();
        q.ranges(pairs)?;
        for (name, value) in pairs {
            if value.trim().is_empty() {
                continue;
            }
            if let Some(field) = name.strip_prefix("f.") {
                let (k, exclude) = field
                    .strip_prefix('-')
                    .map_or((field, false), |f| (f, true));
                q.add(
                    Key::parse(k).ok_or(Problem::Invalid)?,
                    value.trim().to_string(),
                    exclude,
                )?;
            } else if name == "rule" {
                q.operator(value)?;
            }
        }
        let normalized = raw.replace(
            ['“', '”', '„', '«', '»', '「', '」', '『', '』', '《', '》'],
            "\"",
        );
        let words = tokens(&normalized);
        if words.len() > 96
            || words
                .iter()
                .filter(|w| w.eq_ignore_ascii_case("or"))
                .count()
                >= 12
        {
            return Err(Problem::TooLong);
        }
        // Type changes the vocabulary of e.g. 'in:following'. Determine it
        // before interpreting the remaining constraints, in either order.
        for &token in &words {
            if token
                .split_once(':')
                .is_some_and(|(op, _)| op.eq_ignore_ascii_case("type"))
            {
                q.operator(token)?;
            }
        }
        let grouped =
            normalized.contains('(') && words.iter().any(|t| t.eq_ignore_ascii_case("or"));
        let mut depth = 0usize;
        for token in words {
            if grouped {
                depth += token.len() - token.trim_start_matches('(').len();
                if depth > 0 && super::expression::is_filter(token.trim_start_matches('(')) {
                    return Err(Problem::Grouping);
                }
                depth = depth.saturating_sub(token.len() - token.trim_end_matches(')').len());
            }
            if token
                .split_once(':')
                .is_some_and(|(op, _)| op.eq_ignore_ascii_case("type"))
            {
                continue;
            }
            if super::expression::is_filter(token) {
                q.operator(token)?;
            } else {
                text.push(token);
            }
        }
        q.text = text.join(" ");
        q.expanded = super::expression::expand(&q.text)?;
        q.validate()?;
        Ok(q)
    }

    fn operator(&mut self, token: &str) -> Result<(), Problem> {
        let exclude = token.starts_with('-');
        let (key, value) = token
            .trim_start_matches('-')
            .split_once(':')
            .ok_or(Problem::Invalid)?;
        let value = clean_value(value);
        match key.to_ascii_lowercase().as_str() {
            "type" if !exclude => {
                let (scope, sub) = parse_type(&value)?;
                if self.scope != Scope::All && scope != self.scope {
                    return Err(Problem::Conflict);
                }
                self.scope = scope;
                if let Some(kind) = sub {
                    self.add(Key::Kind, kind.to_owned(), false)?;
                }
            }
            "sort" if !exclude => self.sort = value,
            "in" if exclude && matches!(value.as_str(), "library" | "public") => {
                self.add(
                    Key::In,
                    if value == "library" {
                        "public"
                    } else {
                        "library"
                    }
                    .to_owned(),
                    false,
                )?;
            }
            "in" if self.scope == Scope::People && value == "following" => {
                self.add(Key::Relationship, value, exclude)?;
            }
            k => self.add(Key::parse(k).ok_or(Problem::Operator)?, value, exclude)?,
        }
        Ok(())
    }

    fn add(&mut self, key: Key, value: String, exclude: bool) -> Result<(), Problem> {
        if value.is_empty() || value.contains('\0') {
            return Err(Problem::Invalid);
        }
        if self.rules.len() >= 32 || value.len() > if key == Key::Url { 4096 } else { 512 } {
            return Err(Problem::TooLong);
        }
        if value.contains(',')
            && matches!(
                key,
                Key::Language
                    | Key::Server
                    | Key::From
                    | Key::Group
                    | Key::Tag
                    | Key::AnyTag
                    | Key::Mentions
                    | Key::Channel
                    | Key::Owner
            )
        {
            for part in value.split(',') {
                self.add(key, part.trim().to_owned(), exclude)?;
            }
            return Ok(());
        }
        let value = match key {
            Key::From | Key::Owner | Key::Channel | Key::Group | Key::Mentions => {
                let bare = value.trim_start_matches(['@', '!']);
                if let Some((user, host)) = bare.split_once('@')
                    && let Ok(acct) = plamenu_ap::acct::Acct::new(user, host)
                {
                    format!("{}{acct}", &value[..value.len() - bare.len()])
                } else {
                    value
                }
            }
            Key::Server | Key::Domain => {
                url::Host::parse(&value).map_or(value, |host| host.to_string())
            }
            _ => value,
        };
        let rule = Rule {
            key,
            value,
            exclude,
        };
        if !self.rules.contains(&rule) {
            self.rules.push(rule);
        }
        Ok(())
    }

    fn validate(&mut self) -> Result<(), Problem> {
        if self.scope == Scope::All
            && let Some(rule) = self.rules.iter().find(|rule| !Scope::All.accepts(rule.key))
        {
            self.scope = rule.key.default_scope(&rule.value);
        }
        if self.scope == Scope::Events && self.is_empty() && self.sort == "relevance" {
            self.sort = "upcoming".into();
        }
        if !self.scope.sorts().contains(&self.sort.as_str()) {
            return Err(Problem::Sort);
        }
        let mut seen = Vec::new();
        for r in &mut self.rules {
            let k = r.key;
            if !self.scope.accepts(k) || (seen.contains(&k) && !k.repeatable()) {
                return Err(Problem::Conflict);
            }
            seen.push(k);
            let choices = k.choices(self.scope);
            if !choices.is_empty() {
                r.value.make_ascii_lowercase();
                if !choices.contains(&r.value.as_str()) {
                    return Err(Problem::Invalid);
                }
            }
            if k.is_date()
                && k != Key::Within
                && date(&r.value).is_none()
                && (matches!(k, Key::Since | Key::Until) || instant(&r.value).is_none())
            {
                return Err(Problem::Date);
            }
            if k.numeric() && Bounds::parse(&r.value, k == Key::Duration).is_none() {
                return Err(Problem::Range);
            }
            if r.exclude && !k.excludable() {
                return Err(Problem::Conflict);
            }
        }
        if self
            .value(Key::Since)
            .zip(self.value(Key::Until))
            .is_some_and(|(a, b)| a > b)
        {
            return Err(Problem::Date);
        }
        if self.value(Key::Known) == Some("unknown") && self.has(Key::Duration)
            || self.value(Key::Source) == Some("discover")
                && (self.value(Key::Origin) == Some("local")
                    || !matches!(
                        self.sort.as_str(),
                        "relevance" | "name" | "newest" | "oldest"
                    )
                    || self.rules.iter().any(|r| {
                        !matches!(
                            r.key,
                            Key::Source
                                | Key::Origin
                                | Key::Server
                                | Key::Language
                                | Key::Sensitive
                        )
                    }))
            || self.scope == Scope::Apps
                && self.has(Key::In)
                && self.kind().is_some_and(|k| k != "session")
        {
            return Err(Problem::Conflict);
        }
        if self.text.is_empty() && self.has(Key::Field) {
            return Err(Problem::Invalid);
        }
        if self.scope != Scope::Posts {
            self.full = false;
        }
        Ok(())
    }

    pub fn syntax(&self) -> String {
        let mut out = self.text.clone();
        for r in &self.rules {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&r.syntax());
        }
        out
    }

    pub fn advanced(&self) -> String {
        let mut out = self.syntax();
        if self.scope != Scope::All {
            let _ = write!(out, " type:{}", self.scope.key());
        }
        if self.sort != "relevance" {
            let _ = write!(out, " sort:{}", self.sort);
        }
        out.trim().to_owned()
    }

    pub fn params(&self) -> Vec<(&'static str, String)> {
        let mut fields = Vec::new();
        if !self.text.is_empty() {
            fields.push(("q", self.text.clone()));
        }
        if self.scope != Scope::All {
            fields.push(("scope", self.scope.key().to_owned()));
        }
        for rule in &self.rules {
            if rule.key == Key::Notes {
                continue;
            }
            fields.push(("rule", rule.syntax()));
        }
        if self.sort != "relevance" {
            fields.push(("sort", self.sort.clone()));
        }
        if self.full {
            fields.push(("view", "full".into()));
        }
        if !self.personal {
            fields.push(("personal", "0".into()));
        }
        fields
    }

    pub fn path(&self) -> String {
        let params = serde_urlencoded::to_string(self.params()).unwrap_or_default();
        if params.is_empty() {
            "/search".into()
        } else {
            format!("/search?{params}")
        }
    }

    pub fn switch(&self, scope: Scope) -> Self {
        let mut next = self.clone();
        next.scope = scope;
        next.rules.retain(|r| {
            scope.accepts(r.key)
                && (r.key != Key::Collection
                    || r.value
                        .split_once(':')
                        .is_none_or(|(family, _)| scope.accepts_collection(family)))
                && (r.key.choices(scope).is_empty()
                    || r.key.choices(scope).contains(&r.value.as_str()))
        });
        if !scope.sorts().contains(&next.sort.as_str()) {
            next.sort = "relevance".into();
        }
        if scope != Scope::Posts {
            next.full = false;
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(q: &str) -> Result<Query, Problem> {
        Query::parse(&[("q".into(), q.into())])
    }
    #[test]
    fn inclusive_bounds_work_without_learning_operator_syntax() {
        let form = |a: &str, b: &str| {
            Query::parse(&[
                ("scope".into(), "videos".into()),
                ("min.duration".into(), a.into()),
                ("max.duration".into(), b.into()),
                ("unit.duration".into(), "m".into()),
            ])
        };
        for (lo, hi, syntax) in [
            ("5", "20", "5m..20m"),
            ("", "20", "..20m"),
            ("5", "", "5m.."),
            ("0", "0", "0m"),
        ] {
            assert_eq!(
                form(lo, hi).unwrap(),
                parse(&format!("type:video duration:{syntax}")).unwrap()
            );
        }
        assert_eq!(form("25", "20"), Err(Problem::Range));
        assert_eq!(form("1..4", ""), Err(Problem::Range));
    }

    #[test]
    fn typed_and_visual_queries_are_interchangeable() {
        for syntax in [
            r#""night sailing" from:me -has:poll in:library sort:newest"#,
            "type:person in:following bio:photography",
            "in:following type:person",
            "from:@alice,@bob language:en,ru within:week",
            "type:album genre:ambient year:1980..1989",
            "type:video captions:en duration:5m..20m",
            r#"type:post feed:"Close friends" -is:reply"#,
            "type:account-collection contains:@alice@example.org",
            "тест OR музыка before:2026-12-01",
            "https://social.example/@person/post?type=tag",
            "type:setting notification volume",
        ] {
            let q = parse(syntax).unwrap();
            assert_eq!(parse(&q.advanced()).unwrap(), q);
            let url = q.path();
            let params = serde_urlencoded::from_str::<Vec<(String, String)>>(
                url.strip_prefix("/search?").unwrap(),
            )
            .unwrap();
            assert_eq!(Query::parse(&params).unwrap(), q);
        }
    }
    #[test]
    fn refuses_ambiguous_or_unsafe_combinations() {
        assert_eq!(parse("type:video in:bookmarks"), Err(Problem::Invalid));
        assert_eq!(parse("type:post duration:10m"), Err(Problem::Conflict));
        assert_eq!(parse("type:post sort:height"), Err(Problem::Sort));
        assert_eq!(parse("type:video duration:10m..5m"), Err(Problem::Range));
        assert_eq!(parse("duration:NaN"), Err(Problem::Range));
        assert_eq!(parse("before:2026-02-30"), Err(Problem::Date));
        assert_eq!(parse("before:"), Err(Problem::Invalid));
        assert_eq!(parse("form:me"), Err(Problem::Operator));
        assert!(parse("type:people bio:alice").unwrap().text.is_empty());
        assert_eq!(parse("has:video").unwrap().scope, Scope::Posts);
        assert_eq!(parse("type:video").unwrap().scope, Scope::Videos);
        assert_eq!(parse("“form:me”").unwrap().text, "\"form:me\"");
    }
}
