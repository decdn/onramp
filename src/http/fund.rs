//! `GET /fund` (the gate page) and `POST /v1/fund` (pass the gate, then get
//! a capability for the client's key from the signer; idempotent per key
//! while the held capability is valid).

use axum::Json;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{Query, State};
use axum::response::{Html, IntoResponse, Response};

use crate::api::{CapabilityResponse, ClientQuery, ErrorBody, ErrorCode, FundRequest};
use crate::net::ClientIp;
use crate::signer::SignerError;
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

/// `POST /v1/fund`: check the gate's proof, then hand back the capability
/// held for the client or one newly signed by the signer, and hold it for
/// the polling installer.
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

    match state.gate.verify(client, &req.proof, ip).await {
        Ok(true) => {}
        Ok(false) => return Err(ErrorCode::GateFailed.into()),
        Err(e) => {
            tracing::warn!("gate check failed: {e:#}");
            return Err(ErrorCode::Internal.into());
        }
    }

    // Idempotent: a key that already holds a still-valid capability gets it
    // back without a signer call. Otherwise the signer signs a fresh one with
    // the configured terms.
    //
    // Two concurrent requests for the same key can both miss here and both
    // call the signer. That is benign: each token is validly signed for the
    // same key and pool, the later `put` wins, and the installer reads back
    // whatever `GET /v1/capability` returns.
    if let Some(held) = state.grants.get(client, now) {
        return Ok(Json(CapabilityResponse {
            token: held.token,
            expiry: held.expiry,
        }));
    }

    let issued = match state.signer.issue(&state.terms.request(client)).await {
        Ok(issued) => issued,
        Err(SignerError::Unavailable(e)) => {
            tracing::warn!("signer unavailable: {e}");
            return Err(ErrorCode::Upstream.into());
        }
        Err(e @ SignerError::Rejected { .. }) => {
            tracing::error!(
                "{e}; check ONRAMP_SIGNER_TOKEN, ONRAMP_SPENDING_CAP_MICRO_USDC and ONRAMP_TTL_SECS"
            );
            return Err(ErrorCode::Internal.into());
        }
    };
    let response = CapabilityResponse {
        token: issued.token.clone(),
        expiry: issued.expiry,
    };
    state.grants.put(client, issued, now);
    Ok(Json(response))
}
