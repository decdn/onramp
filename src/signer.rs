//! The signer the onramp gets capabilities from: `decdn sponsor`
//! (<https://github.com/decdn/decdn>), and the wire types of its HTTP API.
//!
//! Every `/v1` route needs `Authorization: Bearer <token>`; `/healthz` and
//! `/metrics` need none. The signer signs exactly the terms it is asked for,
//! every time, so the onramp's configuration decides the cap and TTL of each
//! capability. A fresh capability for a signer already registered on-chain
//! raises its registered terms, since registration keeps the per-field
//! maximum.

use alloy_primitives::Address;
use serde::{Deserialize, Serialize};

use crate::api::{ErrorBody, ErrorCode, MicroUsdc};
use crate::secret::Secret;

/// Route paths.
pub mod routes {
    /// `POST`: [`IssueRequest`](super::IssueRequest) →
    /// [`IssuedCapability`](super::IssuedCapability).
    pub const CAPABILITIES: &str = "/v1/capabilities";
    /// `GET` → [`Info`](super::Info).
    pub const INFO: &str = "/v1/info";
}

/// `POST /v1/capabilities`: a capability for `signer` with these terms. Both
/// terms are required and must be above zero (else `400 zero`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueRequest {
    /// The download key the capability authorizes to sign vouchers.
    pub signer: Address,
    /// Most the signer may spend, in micro-USDC.
    pub spending_cap: MicroUsdc,
    /// Seconds from now until the capability expires.
    pub ttl_secs: u64,
}

/// A signed capability: the `dcap1:` token and the terms it carries. The
/// `POST /v1/capabilities` success body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedCapability {
    /// The `dcap1:` token handed to `decdn get --capability`.
    pub token: String,
    /// Most the signer may spend against the pool under this capability.
    pub spending_cap: MicroUsdc,
    /// Unix time (seconds) after which the capability is void.
    pub expiry: u64,
}

/// `GET /v1/info`: the chain and pool the signer signs for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    /// EIP-155 id of the chain the pool is on.
    pub chain_id: u64,
    /// The `PaymentPool` contract.
    pub payment_pool: Address,
}

/// Why a signer call failed.
#[derive(Debug, thiserror::Error)]
pub enum SignerError {
    /// The signer rejected the request itself (`4xx`): a wrong token, or
    /// zero terms. Retrying will not help.
    #[error("signer rejected the request: {status} {code}")]
    Rejected {
        /// The HTTP status, `400`–`499`.
        status: u16,
        /// The body's error code, or [`ErrorCode::Unknown`] if it had none.
        code: ErrorCode,
    },
    /// The signer could not be reached, timed out, or failed on its side.
    #[error("signer unavailable: {0}")]
    Unavailable(String),
}

/// Client for the signer's bearer-token API. The token is held as a
/// [`Secret`]: `Debug` leaves it out, and it is wiped on drop.
#[derive(Clone)]
pub struct SignerClient {
    base: String,
    token: Secret,
    http: reqwest::Client,
}

impl std::fmt::Debug for SignerClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignerClient")
            .field("base", &self.base)
            .field("token", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl SignerClient {
    /// `base` is the signer's base URL (a trailing `/` is fine); `token` its
    /// bearer token. `http` sets the timeouts.
    #[must_use]
    pub fn new(base: &str, token: Secret, http: reqwest::Client) -> Self {
        Self {
            base: base.trim_end_matches('/').to_owned(),
            token,
            http,
        }
    }

    /// The signer's base URL, without a trailing `/`.
    #[must_use]
    pub fn base(&self) -> &str {
        &self.base
    }

    /// `POST /v1/capabilities`.
    ///
    /// # Errors
    ///
    /// See [`SignerError`].
    pub async fn issue(&self, req: &IssueRequest) -> Result<IssuedCapability, SignerError> {
        let resp = self
            .http
            .post(format!("{}{}", self.base, routes::CAPABILITIES))
            .bearer_auth(self.token.expose())
            .json(req)
            .send()
            .await
            .map_err(unavailable)?;
        parse(resp).await
    }

    /// `GET /v1/info`.
    ///
    /// # Errors
    ///
    /// See [`SignerError`].
    pub async fn info(&self) -> Result<Info, SignerError> {
        let resp = self
            .http
            .get(format!("{}{}", self.base, routes::INFO))
            .bearer_auth(self.token.expose())
            .send()
            .await
            .map_err(unavailable)?;
        parse(resp).await
    }
}

fn unavailable(e: reqwest::Error) -> SignerError {
    SignerError::Unavailable(e.without_url().to_string())
}

async fn parse<T: serde::de::DeserializeOwned>(resp: reqwest::Response) -> Result<T, SignerError> {
    let status = resp.status();
    if status.is_success() {
        return resp.json().await.map_err(unavailable);
    }
    let code = resp
        .json::<ErrorBody>()
        .await
        .map_or(ErrorCode::Unknown, |b| b.error);
    if status.is_client_error() {
        Err(SignerError::Rejected {
            status: status.as_u16(),
            code,
        })
    } else {
        Err(SignerError::Unavailable(format!("{status} {code}")))
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests;
