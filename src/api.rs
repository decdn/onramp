//! The onramp's public HTTP API: what the installer scripts and the gate page
//! in the browser call. No route needs a token. Errors are
//! `{"error": "<code>"}` ([`ErrorBody`]), the same shape the signer answers
//! with.

use alloy_primitives::Address;
use axum::response::IntoResponse;
use serde::{Deserialize, Serialize};

/// Route paths.
pub mod routes {
    /// `GET ?client=0x..`: the gate page a person opens in the browser (HTML).
    pub const FUND_PAGE: &str = "/fund";
    /// `POST`: [`FundRequest`](super::FundRequest) →
    /// [`CapabilityResponse`](super::CapabilityResponse); the gate page calls
    /// it once its check passes.
    pub const FUND: &str = "/v1/fund";
    /// `GET ?client=0x..` → [`CapabilityResponse`](super::CapabilityResponse),
    /// or `204` while none is issued; the installer polls it.
    pub const CAPABILITY: &str = "/v1/capability";
    /// `GET`: the macOS/Linux installer (`sh`).
    pub const INSTALL_SH: &str = "/decdn.sh";
    /// `GET`: the Windows installer (PowerShell).
    pub const INSTALL_PS1: &str = "/decdn.ps1";
    /// `GET` → [`Health`](super::Health).
    pub const HEALTHZ: &str = "/healthz";
}

/// An amount of USDC in its base unit (6 decimals): `1_000_000` is $1. On the
/// wire it is a bare integer.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct MicroUsdc(pub u64);

impl std::fmt::Display for MicroUsdc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::str::FromStr for MicroUsdc {
    type Err = std::num::ParseIntError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.parse().map(MicroUsdc)
    }
}

/// The `?client=0x..` query of `GET /fund` and `GET /v1/capability`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientQuery {
    /// The download key's address.
    pub client: Address,
}

/// `POST /v1/fund`: ask for a capability for `client`, with the gate's proof
/// that the request may have one (for Turnstile, the widget's token).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundRequest {
    /// The download key's address, as in the gate page's `?client=`.
    pub client: Address,
    /// The gate's proof; for Turnstile, the widget's response token.
    pub proof: String,
}

/// The capability issued to a client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityResponse {
    /// The `dcap1:` token.
    pub token: String,
    /// Unix time (seconds) after which the capability is void.
    pub expiry: u64,
}

/// `GET /healthz`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    /// Always `true`: the server is up and answering.
    pub ok: bool,
}

/// Every error code the onramp answers with, and the signer codes it reads,
/// with its HTTP status ([`ErrorCode::http_status`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// 400: malformed body, query, or address.
    BadRequest,
    /// 400: a requested cap or TTL of 0 (signer).
    Zero,
    /// 401: missing or wrong bearer token (signer).
    Unauthorized,
    /// 403: the gate refused the request.
    GateFailed,
    /// 429: too many requests from this client.
    RateLimited,
    /// 500: a server-side failure.
    Internal,
    /// 502: the signer behind the onramp is unreachable or failing.
    Upstream,
    /// A code this version does not know.
    #[serde(other)]
    Unknown,
}

impl ErrorCode {
    /// The HTTP status this code is sent with.
    #[must_use]
    pub const fn http_status(self) -> u16 {
        match self {
            Self::BadRequest | Self::Zero => 400,
            Self::Unauthorized => 401,
            Self::GateFailed => 403,
            Self::RateLimited => 429,
            Self::Internal | Self::Unknown => 500,
            Self::Upstream => 502,
        }
    }

    /// The wire spelling, e.g. `"gate_failed"`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BadRequest => "bad_request",
            Self::Zero => "zero",
            Self::Unauthorized => "unauthorized",
            Self::GateFailed => "gate_failed",
            Self::RateLimited => "rate_limited",
            Self::Internal => "internal",
            Self::Upstream => "upstream",
            Self::Unknown => "unknown",
        }
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An error response body: `{"error": "<code>"}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// What went wrong, e.g. `"gate_failed"`.
    pub error: ErrorCode,
}

impl From<ErrorCode> for ErrorBody {
    fn from(error: ErrorCode) -> Self {
        Self { error }
    }
}

impl IntoResponse for ErrorBody {
    fn into_response(self) -> axum::response::Response {
        let status = axum::http::StatusCode::from_u16(self.error.http_status())
            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
        (status, axum::Json(self)).into_response()
    }
}

impl IntoResponse for ErrorCode {
    fn into_response(self) -> axum::response::Response {
        ErrorBody::from(self).into_response()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
