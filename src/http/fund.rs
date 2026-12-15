//! `GET /fund` (the gate page), `GET /v1/altcha` (a challenge for that
//! page's widget) and `POST /v1/fund` (pass the gate, then get a capability
//! for the client's key; idempotent per key while the held capability is
//! valid).

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::http::{HeaderValue, header};
use axum::response::{Html, IntoResponse, Response};

use crate::api::{CapabilityResponse, ClientQuery, ErrorBody, ErrorCode, FundRequest};
use crate::net::ClientIp;
use crate::state::AppState;

/// `GET /fund`: the gate page for `client`, or `400` without a valid
/// `client` query.
pub async fn page(
    State(state): State<AppState>,
    query: Result<Query<ClientQuery>, QueryRejection>,
) -> Response {
    let Ok(Query(ClientQuery { client })) = query else {
        return ErrorCode::BadRequest.into_response();
    };
    Html(state.gate.page(client)).into_response()
}

/// `GET /v1/altcha`: a fresh challenge funding `client`, or `400` without a
/// valid `client` query. Never cached: each challenge passes once.
pub async fn challenge(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    query: Result<Query<ClientQuery>, QueryRejection>,
) -> Response {
    let now = state.clock.now_unix();
    if !state.poll_limit.allow(ip, now) {
        return ErrorCode::RateLimited.into_response();
    }
    let Ok(Query(ClientQuery { client })) = query else {
        return ErrorCode::BadRequest.into_response();
    };
    match state.gate.challenge(client, now) {
        Ok(challenge) => {
            let mut resp = Json(challenge).into_response();
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            resp
        }
        Err(e) => {
            tracing::error!("altcha challenge failed: {e:#}");
            ErrorCode::Internal.into_response()
        }
    }
}

/// `POST /v1/fund`: check the gate's proof, then hand back the capability
/// held for the client or a newly signed one, and hold it for the polling
/// installer. `500` while the issuer key is not an active issuer.
pub async fn submit(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    body: Result<Json<FundRequest>, JsonRejection>,
) -> Result<Json<CapabilityResponse>, ErrorBody> {
    let now = state.clock.now_unix();
    if !state.fund_limit.allow(ip, now) {
        return Err(ErrorCode::RateLimited.into());
    }
    let Ok(Json(req)) = body else {
        return Err(ErrorCode::BadRequest.into());
    };
    let client = req.client;

    // Before the gate, so a person's solved challenge is not spent on a
    // request the onramp cannot fund.
    if !state.issuer.is_active() {
        tracing::error!(
            issuer = %state.issuer.address(),
            "refusing to fund: the issuer key is not an active issuer of the pool"
        );
        return Err(ErrorCode::Internal.into());
    }

    match state.gate.verify(client, &req.proof, ip, now) {
        Ok(true) => {}
        Ok(false) => return Err(ErrorCode::GateFailed.into()),
        Err(e) => {
            tracing::warn!("gate check failed: {e:#}");
            return Err(ErrorCode::Internal.into());
        }
    }

    // Idempotent: a key that already holds a still-valid capability gets it
    // back. Otherwise the issuer signs a fresh one with the configured terms.
    if let Some(held) = state.grants.get(client, now) {
        return Ok(Json(CapabilityResponse {
            token: held.token,
            expiry: held.expiry,
        }));
    }

    let issued = state.issuer.issue(client, state.terms, now).map_err(|e| {
        tracing::error!("signing a capability failed: {e}");
        ErrorBody::from(ErrorCode::Internal)
    })?;
    tracing::info!(%client, expiry = issued.expiry, "capability issued");
    let response = CapabilityResponse {
        token: issued.token.clone(),
        expiry: issued.expiry,
    };
    state.grants.put(client, issued, now);
    Ok(Json(response))
}
