//! Short-lived, browser-bound OAuth requests. State lives only in this server
//! process. After a restart the client must begin a new authorization.
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::http::HeaderMap;
use axum::response::Response;
use plamenu_db::oauth::App;
use plamenu_db::two_factor::OauthChallengeRequest;

use crate::auth::{generate_secret, hash_secret, secret_hash_eq};
use crate::error::ApiError;
use crate::state::AppState;
use crate::web::session;

const TTL: Duration = Duration::from_mins(10);
const MAX_PENDING: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Prompt {
    Create,
    Login,
}

#[derive(Clone)]
pub(crate) struct Pending {
    pub id: String,
    pub request: OauthChallengeRequest,
    pub invite: Option<String>,
    pub app_name: String,
    app_id: i64,
    prompt: Prompt,
    binding: String,
    started: Instant,
}

#[derive(Default)]
pub(crate) struct Prompts(Mutex<HashMap<String, Pending>>);

fn expired() -> ApiError {
    ApiError::BadRequest("Authorization expired. Restart the request from your app.".into())
}

impl Prompts {
    pub(super) fn start(
        &self,
        app: &App,
        request: OauthChallengeRequest,
        prompt: Prompt,
        invite: Option<String>,
    ) -> Result<(Pending, String), ApiError> {
        let secret = generate_secret();
        let flow = Pending {
            id: generate_secret(),
            app_id: app.id,
            app_name: app.name.clone(),
            request,
            prompt,
            invite,
            binding: hash_secret(&secret),
            started: Instant::now(),
        };
        let cookie = format!(
            "__Host-pl-oauth-{}={secret}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age={}",
            flow.id,
            TTL.as_secs()
        );
        self.insert(&flow)?;
        Ok((flow, cookie))
    }

    pub(crate) fn insert(&self, flow: &Pending) -> Result<(), ApiError> {
        let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        pending.retain(|_, entry| entry.started.elapsed() < TTL);
        if flow.started.elapsed() >= TTL {
            return Err(expired());
        }
        if pending.len() >= MAX_PENDING {
            return Err(ApiError::TooManyRequests);
        }
        pending.insert(flow.id.clone(), flow.clone());
        Ok(())
    }

    pub(crate) fn take(
        &self,
        id: &str,
        headers: &HeaderMap,
        prompt: Prompt,
    ) -> Result<Pending, ApiError> {
        let mut pending = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let flow = pending.get(id).ok_or_else(expired)?;
        let secret =
            session::cookie_value(headers, &format!("__Host-pl-oauth-{id}")).ok_or_else(expired)?;
        if flow.prompt != prompt
            || !secret_hash_eq(&flow.binding, &hash_secret(secret))
            || flow.started.elapsed() >= TTL
        {
            return Err(expired());
        }
        pending.remove(id).ok_or_else(expired)
    }
}

impl Pending {
    pub(crate) async fn app(&self, state: &AppState) -> Result<App, ApiError> {
        let app =
            super::known_app(state, &self.request.client_id, &self.request.redirect_uri).await?;
        if app.id != self.app_id || app.name != self.app_name {
            return Err(expired());
        }
        super::granted_scopes(&app, Some(&self.request.scope))?;
        Ok(app)
    }

    pub(crate) fn clear_cookie(&self, response: &mut Response) -> Result<(), ApiError> {
        super::append_cookie(
            response,
            &format!(
                "__Host-pl-oauth-{}=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0",
                self.id
            ),
        )
    }
}
