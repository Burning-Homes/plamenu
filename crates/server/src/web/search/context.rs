//! Contextual entry points use the same typed constraints as the form.
use super::{Html, Key, Locale, Query, Rule, Scope, html, view};

pub(in crate::web) enum Context<'a> {
    Author(&'a view::Account<'a>),
    Tag(&'a str),
    Feed(i64),
    Bookmarks(Option<i64>),
    Accounts(i64),
    Posts(i64),
    Videos(i64),
    Audio(i64),
    Server(&'a str),
}

impl Context<'_> {
    pub fn link(&self, l: Locale) -> Html {
        let (scope, key, value, label) = match self {
            Self::Author(a) if a.video_channel() => (
                Scope::Videos,
                Key::Channel,
                format!("id:{}", a.id()),
                "search-by-channel",
            ),
            Self::Author(a) if a.group() => (
                Scope::Posts,
                Key::Group,
                format!("id:{}", a.id()),
                "search-by-group",
            ),
            Self::Author(a) => (
                Scope::Posts,
                Key::From,
                format!("id:{}", a.id()),
                "search-by-author",
            ),
            Self::Feed(id) => (Scope::Posts, Key::Feed, id.to_string(), "search-by-feed"),
            Self::Tag(tag) => (Scope::Posts, Key::Tag, (*tag).to_owned(), "search-by-tag"),
            Self::Server(host) => (
                Scope::Posts,
                Key::Server,
                (*host).to_owned(),
                "search-by-server",
            ),
            Self::Bookmarks(Some(folder)) => (
                Scope::Posts,
                Key::Folder,
                folder.to_string(),
                "search-by-bookmarks",
            ),
            Self::Bookmarks(None) => (
                Scope::Posts,
                Key::In,
                "bookmarks".into(),
                "search-by-bookmarks",
            ),
            Self::Accounts(id) => (
                Scope::People,
                Key::Collection,
                format!("account:{id}"),
                "search-by-collection",
            ),
            Self::Posts(id) => (
                Scope::Posts,
                Key::Collection,
                format!("post:{id}"),
                "search-by-collection",
            ),
            Self::Audio(id) => (
                Scope::Audio,
                Key::Collection,
                format!("music:{id}"),
                "search-by-collection",
            ),
            Self::Videos(id) => (
                Scope::Videos,
                Key::Collection,
                format!("video:{id}"),
                "search-by-collection",
            ),
        };
        let q = Query {
            scope,
            rules: vec![Rule {
                key,
                value,
                exclude: false,
            }],
            ..Query::default()
        };
        let menu = matches!(self, Self::Author(_));
        html! {
            a.find-context[!menu].status__menu-item[menu] href=(q.path()) data-search-link{
                @if !menu{(view::icon("search"))}
                (l.text(label))
            }
        }
    }
}
