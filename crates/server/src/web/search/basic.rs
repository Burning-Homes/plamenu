//! Operator fallback. The compatibility search remains available even with
//! all new providers disabled. Do not reinterpret a saved ID or an advanced
//! constraint as a broader search during rollback.
use super::{
    ApiError, AppState, Html, Locale, Query, Response, WebUser, controls, empty, html, layout,
    pages, private, protected, resolve, view,
};
use crate::{
    entities,
    routes::search::{AccountSearchOpts, search_accounts},
};
use plamenu_db::{
    status::{self, StatusSearch},
    tag,
};

pub(super) async fn page(
    state: &AppState,
    user: Option<&WebUser>,
    l: Locale,
    text: &str,
    protected_link: bool,
    unsupported: bool,
) -> Result<Response, ApiError> {
    let query = Query {
        text: if protected_link || unsupported {
            String::new()
        } else {
            text.to_owned()
        },
        ..Query::default()
    };
    let results = if unsupported {
        html! {p.find-message role="status"{(l.text("search-basic-only"))}}
    } else if protected_link {
        protected(l, user, text, state)
    } else if let Some(user) = user
        && query.url()
    {
        resolve(state, user, &query, l).await?
    } else if text.is_empty() {
        Html::default()
    } else {
        lookup(state, user, l, &query).await?
    };
    let body = html! {
        section.column data-search-page{
            h1.visually-hidden{(l.text("page-search"))}
            form.search action="/search" method="post" role="search" data-search-form{
                (controls::csrf(user))
                label.visually-hidden for="search-q"{(l.text("page-search"))}
                input id="search-q" name="q" type="search" maxlength="4096" autocomplete="off"
                    placeholder=(l.text("page-search-placeholder")) value=(&query.text) autofocus;
                button type="submit"{(l.text("page-search"))}
            }
            @if user.is_some(){details.search-operators{summary{(l.text("search-operators"))} p{(l.text("search-operators-help"))}}}
            (results)
        }
    };
    Ok(private(layout::shell_visitor_localized(
        &l.text("page-search"),
        user,
        pages::anon_nav(state).await,
        &body,
        l,
    )))
}

async fn lookup(
    state: &AppState,
    user: Option<&WebUser>,
    l: Locale,
    q: &Query,
) -> Result<Html, ApiError> {
    let viewer = user.map(|u| &u.current.account);
    let viewer_id = viewer.map(|a| a.id);
    let accounts = search_accounts(
        state,
        viewer,
        &q.text,
        AccountSearchOpts {
            limit: 20,
            offset: 0,
            resolve: viewer.is_some(),
            following: false,
        },
    )
    .await?;
    let rendered =
        entities::render_accounts(&state.pool, &state.config.domain, &accounts, viewer_id).await?;
    let posts = if let Some(id) = viewer_id {
        let matches = status::search_on(
            &state.pool,
            &q.text,
            &StatusSearch {
                viewer: id,
                account_id: None,
                max_id: None,
                min_id: None,
                limit: 20,
                offset: 0,
            },
            &[&state.config.domain, &state.config.account_domain],
        )
        .await?;
        entities::render_statuses(&state.pool, &state.config.domain, &matches, viewer_id).await?
    } else {
        Vec::new()
    };
    let tags = tag::search(&state.pool, q.text.trim_start_matches('#'), 20, 0).await?;
    if posts.is_empty() && rendered.is_empty() && tags.is_empty() {
        return Ok(empty(q, l));
    }
    let viewer_id = viewer_id.map(|v| v.to_string());
    let ctx = view::Ctx {
        csrf: user.map(|u| u.csrf.as_str()),
        viewer_id: viewer_id.as_deref(),
        return_to: "/search",
        filter_context: Some(view::FilterContext::Search),
        prefs: pages::view_prefs(state, user, &posts).await?,
        locale: l,
        clock: pages::clock_for(user, l),
        admin: user.map_or_default(WebUser::admin_capabilities),
    };
    Ok(html! {
        @if !rendered.is_empty(){section.results{
            h2{(l.text("search-scope-people"))}
            div.account-list{@for account in rendered{(view::account_card(&view::Account(&account)))}}
        }}
        @if !tags.is_empty(){section.results{
            h2{(l.text("search-scope-tags"))}
            @for t in tags {a href=(format!("/tags/{}",t.name)){"#" (t.name)} " "}
        }}
        @if !posts.is_empty(){section.results{ h2{(l.text("search-scope-posts"))} (view::feed(&posts,&ctx)) }}
    })
}
