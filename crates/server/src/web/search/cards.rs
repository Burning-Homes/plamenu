//! Compact, keyboard-navigable previews. Materialize only the rows selected
//! for display. Full posts retain the existing viewer-aware feed renderer.
use super::{ApiError, AppState, Html, Locale, Query, Scope, WebUser, controls, html, pages, view};
use crate::search::{Hit, Item, Key, Link, Results};
use crate::{entities, filters::plain_text};
use serde_json::Value;
use std::collections::HashMap;
use unicode_segmentation::UnicodeSegmentation;

struct Highlight {
    words: Vec<String>,
}
impl Highlight {
    fn new(q: &Query) -> Self {
        let raw = q
            .value(Key::Title)
            .or_else(|| q.value(Key::Bio))
            .unwrap_or(&q.text);
        let words = raw
            .unicode_words()
            .filter(|word| !word.eq_ignore_ascii_case("or"))
            .take(24)
            .map(str::to_lowercase)
            .collect();
        Self { words }
    }
    fn matches(&self, s: &str) -> bool {
        if self.words.is_empty() {
            return false;
        }
        let value = s.to_lowercase();
        self.words.iter().any(|w| value.contains(w))
    }

    /// Truncate on grapheme boundaries. Only the template can insert tags.
    fn excerpt(&self, raw: &str, limit: usize) -> Html {
        let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        let first = text
            .split_word_bound_indices()
            .find(|(_, word)| self.matches(word))
            .map_or(0, |(pos, _)| pos);
        // Keep short excerpts intact, even if the match is near the end.
        // Never cut a grapheme cluster or leave unused space at the tail.
        let latest = text
            .grapheme_indices(true)
            .rev()
            .nth(limit - 1)
            .map_or(0, |(at, _)| at);
        let start = text[..first]
            .grapheme_indices(true)
            .rev()
            .nth(limit / 3)
            .map_or(0, |(n, _)| n.min(latest));
        let end = text[start..]
            .grapheme_indices(true)
            .nth(limit)
            .map_or(text.len(), |(n, _)| n + start);
        html! {
            @if start>0{"…"}
            @for word in text[start..end].split_word_bounds(){
                @if self.matches(word){mark{(word)}}@else{(word)}
            }
            @if end<text.len(){"…"}
        }
    }
}

fn duration(s: f64) -> String {
    let n = format!("{s:.0}").parse::<u64>().unwrap_or(0);
    if n >= 3600 {
        format!("{}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
    } else {
        format!("{}:{:02}", n / 60, n % 60)
    }
}

struct Cards<'a> {
    q: &'a Query,
    people: HashMap<i64, Value>,
    posts: HashMap<i64, Value>,
    highlight: Highlight,
    ctx: view::Ctx<'a>,
}

impl Cards<'_> {
    fn link(&self, scope: Scope, link: &Link) -> Html {
        let l = self.ctx.locale;
        let h = &self.highlight;
        let kind = if scope == Scope::Tags {
            l.text("search-key-tag")
        } else if link.kind.is_empty() {
            controls::title(l, scope)
        } else {
            l.text(&format!("search-kind-{}", link.kind))
        };
        let copy = html! {
            a.find-row href=(&link.url){
                @if let Some(src)=link.image.as_ref().filter(|_|!link.sensitive) {
                    img.find-cover loading="lazy" src=(src) width="46" height="46" alt="";
                } @else {
                    span.find-glyph{(controls::icon(scope))}
                }
                span.find-copy {
                    span.find-name {
                        @if scope==Scope::Tags && h.matches(&link.title){mark{(&link.title)}}
                        @else{(h.excerpt(&link.title,110))}
                    }
                    span.find-byline{
                        @if !link.kind.is_empty(){(kind) @if !link.detail.is_empty(){" · "}}
                        @if !link.detail.is_empty(){(&link.detail)}
                        @else if link.kind.is_empty(){(kind)}
                        @if let Some(when)=link.date{" · "(self.ctx.clock.element_date(when))}
                    }
                    @if !link.description.is_empty(){
                        span.find-description{(h.excerpt(&link.description,145))}
                    }
                }
                @if let Some(seconds)=link.duration {span.find-length{(duration(seconds))}}
                @else{span.find-arrow{(view::icon("chevron"))}}
            }
        };
        if link.sensitive {
            html! {details.find-warning{summary{(l.text("status-sensitive-content"))}(copy)}}
        } else {
            copy
        }
    }

    fn account(
        &self,
        acct: &Value,
        following: bool,
        follower: bool,
        excerpt: Option<&str>,
        scope: Scope,
    ) -> Html {
        let l = self.ctx.locale;
        let a = view::Account(acct);
        let bio = excerpt.map_or_default(plain_text);
        let relationship = match (following, follower) {
            (true, true) => Some("search-status-mutuals"),
            (true, _) => Some("search-status-following"),
            (_, true) => Some("search-status-followers"),
            _ => None,
        };
        html! {
            div.account-list {
                a.account-card.find-row href=(a.profile_path()){
                    img.account-card__avatar loading="lazy" src=(a.avatar()) data-avatar-id=(a.id()) alt="" width="44" height="44";
                    span.find-copy {
                        span.find-name {(a.name_markup())
                            @if let Some(key)=relationship {span.find-relationship{(l.text(key))}}
                        }
                        span.find-byline{(if scope == Scope::Videos { "@" } else { a.handle_prefix() }) (a.display_acct())}
                        @if self.q.has(Key::Notes) {span.find-description{(l.text("search-notes-match"))}}
                        @if self.highlight.matches(&bio) || (!bio.is_empty() && self.q.scope!=Scope::All) {
                            span.find-description {(self.highlight.excerpt(&bio,135))}
                        }
                    }
                    span.find-kind {
                        (controls::icon(scope))
                        (l.text(match scope {
                            Scope::Videos=>"search-key-channel",
                            Scope::Groups=>"search-key-group",
                            _=>"search-kind-account",
                        }))
                    }
                }
            }
        }
    }

    fn evidence<'a>(
        &'a self,
        s: &view::Status<'a>,
        body: &str,
        extra: Option<&'a str>,
    ) -> Option<(&'a str, &'a str)> {
        let h = &self.highlight;
        let alt = s
            .media()
            .iter()
            .filter_map(|m| m["description"].as_str())
            .find(|v| h.matches(v));
        let poll = s
            .poll()
            .and_then(|p| p["options"].as_array())
            .and_then(|opts| {
                opts.iter()
                    .filter_map(|o| o["title"].as_str())
                    .find(|v| h.matches(v))
            });
        if let Some(extra) = extra {
            Some((self.q.value(Key::Field).unwrap_or("links"), extra))
        } else if self.q.value(Key::Field) == Some("alt") || !h.matches(body) {
            alt.map(|v| ("alt", v))
                .or_else(|| poll.map(|v| ("poll", v)))
        } else if self.q.value(Key::Field) == Some("poll") {
            poll.map(|v| ("poll", v))
        } else {
            None
        }
    }

    fn post(&self, post: &Value, title: Option<&str>, extra: Option<&str>, scope: Scope) -> Html {
        let s = view::Status(post);
        if self.q.full {
            return view::status_card(&s, &self.ctx);
        }
        let ctx = &self.ctx;
        let author = s.account();
        let l = ctx.locale;
        let verdict = view::filter_verdict(&s, ctx, false);
        if verdict.hide {
            return Html::default();
        }
        let h = &self.highlight;
        let body = plain_text(s.content_html());
        // Some API renderings prepend a linked article/event heading.
        // The compact card already shows that heading on its own line.
        let body = body.trim();
        let body = title
            .and_then(|t| body.strip_prefix(t))
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
            .unwrap_or(body)
            .trim_start();
        let matching = self.evidence(&s, body, extra);
        let medium = s.media().first();
        let thumb = medium
            .and_then(|m| m["preview_url"].as_str())
            .filter(|url| {
                !url.is_empty()
                    && !s.sensitive()
                    && verdict.blur.is_empty()
                    && (url.starts_with('/') || url.starts_with("https://"))
            });
        let seconds = medium
            .and_then(|m| m["meta"]["original"]["duration"].as_f64())
            .filter(|v| *v > 0.);
        let cw = s.spoiler_text();
        let content = html! {
            a.find-post__body href=(s.permalink()) lang=[s.language()]{
                span.find-copy{
                    @if let Some(title)=title.filter(|v|!v.is_empty()){
                        strong.find-name{(h.excerpt(title,130))}
                    }
                    @if post["event"]["event_status"].as_str().is_some_and(|v|v.eq_ignore_ascii_case("cancelled")){
                        strong.find-date {(l.text("status-event-cancelled"))}
                    }
                    @if let Some(start)=post["event"]["start_time"].as_str() {
                        span.find-date{(view::icon("calendar")) (ctx.clock.element_absolute_iso(start))
                            @if let Some(place)=post["event"]["location_name"].as_str(){" · "(place)}
                        }
                    }
                    @if let Some((field,text))=matching {
                        span.find-byline {(l.text(&format!("search-match-{field}")))}
                        span {(h.excerpt(text,200))}
                    }@else if !body.is_empty(){span {(h.excerpt(body,205))}}
                    @else if title.is_none(){(l.text("search-open"))}
                }
                @if let Some(src)=thumb{
                    span.find-thumb{
                        img loading="lazy" src=(src) width="112" height="68" alt="";
                        @if let Some(time)=seconds{span.find-length{(duration(time))}}
                    }
                }@else if let Some(time)=seconds{span.find-length{(duration(time))}}
                @else if medium.is_some(){(view::icon("media"))}
            }
        };
        let main = html! {
            (view::group_attribution_banner(&s,l,None))
            div.find-post__head{
                a.find-author href=(author.profile_path()){
                    img src=(author.avatar()) data-avatar-id=(author.id()) width="24" height="24" alt="" loading="lazy";
                    strong{(author.name_markup())}
                    span.find-byline{"@" (author.display_acct())}
                }
                span.find-byline{
                    @if self.q.scope==Scope::All && scope!=Scope::Posts {(controls::icon(scope))}
                    @if s.visibility()!="public" && let Some(label)=view::visibility_label(s.visibility(),l) {
                        span.find-private{(view::icon("lock")) (label)}
                    }
                    (ctx.clock.date_iso(s.created_at()))
                }
            }
            @if !cw.is_empty() || s.sensitive(){
                details.find-warning{
                    summary{@if cw.is_empty(){(l.text("status-sensitive-content"))}@else{(h.excerpt(cw,150))}}
                    (content)
                }
            }@else{(content)}
        };
        html! {article.find-post id=(format!("post-{}",s.id())){
            @if !verdict.warn.is_empty(){(view::filter_bar(&verdict.warn,&main,l))}@else{(main)}
        }}
    }

    fn card(&self, hit: &Hit) -> Html {
        let l = self.ctx.locale;
        let id = format!("{}-{}", hit.point.source, hit.point.id.0);
        html! {
            div.find-item data-search-hit=(id) data-search-type=(hit.scope.key())
                data-search-updated=[hit.post().map(|s| s.updated_at.unix_timestamp_nanos())]{
                @match &hit.item{
                    Item::Account{id,following,follower,excerpt,..}=>{
                        @if let Some(acct)=self.people.get(id){(self.account(acct,*following,*follower,excerpt.as_deref(),hit.scope))}
                    }
                    Item::Post{status,extra}=>{
                        @if let Some(post)=self.posts.get(&status.id){(self.post(post,status.title.as_deref(),extra.as_deref(),hit.scope))}
                    }
                    Item::Link(link)=>{
                        (self.link(hit.scope,link))
                        @if hit.scope==Scope::Servers{(super::Context::Server(&link.title).link(l))}
                    }
                    Item::Discover(entry)=>{
                        @if let Some(csrf)=self.ctx.csrf {
                            @let title=entry.title.as_deref().unwrap_or(&entry.canonical_uri);
                            form.find-discover method="post" action=(format!("/web/discover/{}/open",entry.id)){
                                input type="hidden" name="csrf" value=(csrf);
                                input type="hidden" name="back" value=(self.ctx.return_to);
                                input type="hidden" name="view" value=(match entry.kind.as_str(){"community"=>"communities","post"=>"posts","video"=>"videos",_=>"people"});
                                button.find-row type="submit"{
                                    span.find-glyph{(controls::icon(hit.scope))}
                                    span.find-copy{
                                        span.find-name{@if entry.sensitive{(l.text("discovery-sensitive"))}@else{(self.highlight.excerpt(title,100))}}
                                        span.find-byline{(l.text("search-discovered"))" · "(controls::title(l,hit.scope))}
                                        @if !entry.sensitive && let Some(summary)=entry.summary.as_deref(){span.find-description{(self.highlight.excerpt(summary,120))}}
                                    }
                                    span.find-arrow{(view::icon("chevron"))}
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn by_id(items: Vec<Value>) -> HashMap<i64, Value> {
    items
        .into_iter()
        .filter_map(|v| Some((v["id"].as_str()?.parse().ok()?, v)))
        .collect()
}

pub(super) async fn render(
    state: &AppState,
    user: Option<&WebUser>,
    q: &Query,
    l: Locale,
    results: &Results,
    back: &str,
) -> Result<Html, ApiError> {
    let viewer = user.map(|u| u.current.account.id);
    let actors = results
        .items()
        .filter_map(|h| {
            if let Item::Account { id, .. } = h.item {
                Some(id)
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    let posts = results
        .items()
        .filter_map(Hit::post)
        .cloned()
        .collect::<Vec<_>>();
    let (people, posts) = if actors.is_empty() && posts.is_empty() {
        (HashMap::new(), Vec::new())
    } else if !q.full {
        let data =
            entities::search::previews(&state.pool, &state.config.domain, &posts, viewer, &actors)
                .await?;
        (data.accounts, data.statuses)
    } else if let Some(viewer) = viewer {
        let data = entities::render_statuses_and_accounts(
            &state.pool,
            &state.config.domain,
            &posts,
            viewer,
            &actors,
        )
        .await?;
        (data.accounts, data.statuses)
    } else {
        (
            by_id(
                entities::render_accounts_by_ids(&state.pool, &state.config.domain, &actors, None)
                    .await?,
            ),
            Vec::new(),
        )
    };
    let viewer = viewer.map(|id| id.to_string());
    let ctx = view::Ctx {
        csrf: user.map(|u| u.csrf.as_str()),
        viewer_id: viewer.as_deref(),
        return_to: back,
        filter_context: Some(view::FilterContext::Search),
        prefs: if q.full {
            pages::view_prefs(state, user, &posts).await?
        } else {
            view::ViewPrefs::default()
        },
        locale: l,
        clock: pages::clock_for(user, l),
        admin: user.map_or_default(WebUser::admin_capabilities),
    };
    let cards = Cards {
        q,
        people,
        posts: by_id(posts),
        ctx,
        highlight: Highlight::new(q),
    };
    Ok(list(&cards, q, results, user, l))
}

fn list(
    cards: &Cards<'_>,
    q: &Query,
    results: &Results,
    user: Option<&WebUser>,
    l: Locale,
) -> Html {
    let all = q.scope == Scope::All;
    html! {
        @if !results.best.is_empty(){
            section.find-results{
                @if results.best.len()==1 && results.sections.is_empty(){
                    @let scope=results.best[0].scope;
                    div.find-heading{
                        h2 {(controls::title(l,scope))}
                        a href=(q.switch(scope).path()) data-search-link{(l.text("search-all-results"))(view::icon("chevron"))}
                    }
                }@else{h2 {(l.text("search-top"))}}
                div.find-list{@for hit in &results.best{(cards.card(hit))}}
            }
        }
        @for (scope,items) in &results.sections{
            section.find-results{
                div.find-heading{
                    h2 {(controls::title(l,*scope))}
                    @if all{a href=(q.switch(*scope).path()) data-search-link{
                        (l.text("search-all-results")) span.visually-hidden{" "(controls::title(l,*scope))}
                        (view::icon("chevron"))
                    }}
                }
                div.find-list.find-list--full[q.full]{@for hit in items{(cards.card(hit))}}
            }
        }
        @if !results.more.is_empty(){
            section.find-others{
                h2 {(l.text("search-others"))}
                @for &s in &results.more{a href=(q.switch(s).path()) data-search-link{
                    (controls::icon(s)) (controls::title(l,s))
                    @if s==Scope::Settings && let Some(label)=&results.setting_label{ " · " (label) }
                }}
            }
        }
        @if results.limited{
            p.find-message{
                (l.text("search-limited"))
                @if matches!(q.scope,Scope::All|Scope::Posts){
                    @let other=Query{sort:"received".into(),..q.switch(Scope::Posts)};
                    " " a href=(other.path()) data-search-link{(l.text("search-sort-received"))}
                }
            }
        }
        @if let Some(cursor)=&results.next{
            nav.find-pager{
                @if q.has(Key::Notes){
                    form method="post" action="/search" data-search-form{
                        (controls::csrf(user))
                        @for (key,value) in q.params(){input type="hidden" name=(key) value=(value);}
                        input type="hidden" name="f.notes" value=(q.value(Key::Notes).unwrap_or_default());
                        input type="hidden" name="cursor" value=(cursor);
                        button type="submit"{(l.text("search-next"))(view::icon("chevron"))}
                    }
                }@else{
                    a.button href=(format!("{}&cursor={cursor}",q.path())) data-search-link {(l.text("search-next")) (view::icon("chevron"))}
                }
            }
        }
    }
}
