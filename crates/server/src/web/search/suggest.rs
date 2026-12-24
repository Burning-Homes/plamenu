//! Optional local suggestions. Keep the input out of URLs, require a
//! matching session, and never run post search, discovery or resolution.
use super::{
    ApiError, AppState, Bytes, Html, Page, Plan, Query, Response, Scope, State, WebUser, controls,
    field, html, private, sensitive_link, session, settings,
};
use crate::search::Item;

pub(in crate::web) async fn suggestions(
    State(state): State<AppState>,
    user: WebUser,
    raw: Bytes,
) -> Result<Response, ApiError> {
    if !state
        .config
        .web_search
        .available(Some(&user.current.account.username))
        || !state.config.web_search.suggestions
    {
        return Err(ApiError::NotFound);
    }
    let pairs = super::super::settings::form_pairs(&raw).map_err(ApiError::BadRequest)?;
    if !user.csrf_ok(field(&pairs, "csrf").unwrap_or_default()) {
        return Ok(session::csrf_rejection());
    }
    let input = field(&pairs, "q").unwrap_or_default().trim();
    let Ok(q) = Query::parse(&pairs) else {
        return Ok(private(Html::default()));
    };
    if !(3..=128).contains(&input.chars().count())
        || sensitive_link(input)
        || !q.rules.is_empty()
        || q.remote_lookup()
        || q.text.is_empty()
        || !matches!(
            q.scope,
            Scope::All
                | Scope::People
                | Scope::Groups
                | Scope::Tags
                | Scope::Settings
                | Scope::Videos
        )
    {
        return Ok(private(Html::default()));
    }
    let viewer = Some(user.current.account.id);
    let page = Page::new(&q, viewer, None).expect("a new search has no cursor");
    let plan = Plan {
        can_catalog: false,
        state: &state,
        viewer,
        q: &q,
        page: &page,
        zone: user.clock.name(),
    };
    let results = plan
        .execute(
            Some(&user.current.account),
            settings::lookup(&user, &q, &state),
            true,
        )
        .await?;
    let body = html! {
        @for hit in results.items().take(5) {
            @match &hit.item {
                Item::Link(link) => {
                    div role="option" aria-selected="false" data-target=(&link.url){
                        (controls::icon(hit.scope))
                        span.find-copy{
                            strong{(&link.title)}
                            @if !link.detail.is_empty(){small{(&link.detail)}}
                        }
                    }
                }
                Item::Account{handle,name,..} => {
                    @let prefix=if hit.scope==Scope::Groups && handle.contains('@'){'!'}else{'@'};
                    div role="option" aria-selected="false" data-target=(format!("/{prefix}{handle}"))
                        data-handle=(format!("{}{handle}", if hit.scope==Scope::Groups{'!'}else{'@'})){
                        (controls::icon(hit.scope))
                        span.find-copy{
                            @if !name.is_empty(){strong{(name)}}
                            small{(prefix)(handle)}
                        }
                    }
                }
                _ => {}
            }
        }
    };
    Ok(private(body))
}
