//! [`AppState`], the state every HTTP handler shares, and [`build`], which
//! assembles it at startup.

use std::sync::Arc;

use crate::config::OnrampConfig;
use crate::gate::TurnstileGate;
use crate::grants::GrantCache;
use crate::installer::{Installers, Profile};
use crate::net::{ClientIpSource, RateLimiter};
use crate::signer::{IssueRequest, SignerClient};
use crate::time::{Clock, SystemClock};
use alloy_primitives::Address;

use crate::api::MicroUsdc;

/// The terms of every capability the onramp asks the signer for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Terms {
    /// Cap per capability (`ONRAMP_SPENDING_CAP_MICRO_USDC`).
    pub spending_cap: MicroUsdc,
    /// Lifetime per capability, in seconds (`ONRAMP_TTL_SECS`).
    pub ttl_secs: u64,
}

impl Terms {
    /// The signer request for `signer` under these terms.
    #[must_use]
    pub const fn request(self, signer: Address) -> IssueRequest {
        IssueRequest {
            signer,
            spending_cap: self.spending_cap,
            ttl_secs: self.ttl_secs,
        }
    }
}

/// Shared state handed to every HTTP handler. Its secrets stay inside the
/// gate and the signer client.
#[derive(Clone)]
pub struct AppState {
    /// What a person must pass before `POST /v1/fund` issues anything.
    pub gate: Arc<TurnstileGate>,
    /// Where capabilities come from: the `decdn sponsor` signer.
    pub signer: SignerClient,
    /// Capabilities issued and waiting for the polling installer.
    pub grants: Arc<GrantCache>,
    /// The terms asked of the signer for every capability.
    pub terms: Terms,
    /// The chain and contracts baked into the installers; the chain id and
    /// `PaymentPool` come from the signer's `/v1/info`, read once at startup.
    pub profile: Arc<Profile>,
    /// The installer scripts, rendered once at startup with the profile
    /// baked in.
    pub installers: Arc<Installers>,
    /// The time source for rate limits and hand-off expiry.
    pub clock: Arc<dyn Clock>,
    /// Where the requester's address comes from.
    pub client_ip: ClientIpSource,
    /// Per-address limit on `POST /v1/fund`.
    pub fund_limit: Arc<RateLimiter>,
    /// Per-address limit on `GET /v1/capability`.
    pub poll_limit: Arc<RateLimiter>,
}

// By hand: the clock is a trait object.
impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("signer", &self.signer)
            .field("terms", &self.terms)
            .field("profile", &self.profile)
            .field("client_ip", &self.client_ip)
            .finish_non_exhaustive()
    }
}

/// Assemble `AppState`: read the signer's `/v1/info`, build the gate, and
/// render the installers. `http` is the client for every outbound call (the
/// signer and siteverify); it sets their timeouts.
///
/// # Errors
///
/// The signer is unreachable or rejects the token.
pub async fn build(cfg: &OnrampConfig, http: reqwest::Client) -> anyhow::Result<AppState> {
    let signer = SignerClient::new(&cfg.signer_url, cfg.signer_token.clone(), http.clone());
    let info = signer
        .info()
        .await
        .map_err(|e| anyhow::anyhow!("read signer info from {}: {e}", signer.base()))?;
    let profile = Profile {
        governance_chain_id: cfg.governance_chain_id,
        governance_rpc_url: cfg.governance_rpc_url.clone(),
        capacity_bond: cfg.capacity_bond,
        pool_chain_id: info.chain_id,
        pool_rpc_url: cfg.pool_rpc_url.clone(),
        payment_pool: info.payment_pool,
    };
    let turnstile = &cfg.turnstile;
    let gate = TurnstileGate::new(
        turnstile.secret.clone(),
        turnstile.sitekey.clone(),
        turnstile.expected_hostname.clone(),
        cfg.brand_name.clone(),
        cfg.gate_template.clone(),
        http,
    )
    .with_endpoint(turnstile.siteverify_url.clone());
    Ok(AppState {
        gate: Arc::new(gate),
        signer,
        grants: Arc::default(),
        terms: Terms {
            spending_cap: cfg.spending_cap,
            ttl_secs: cfg.ttl_secs,
        },
        installers: Arc::new(Installers::render(cfg, &profile)),
        profile: Arc::new(profile),
        clock: Arc::new(SystemClock),
        client_ip: cfg.client_ip.clone(),
        fund_limit: Arc::new(RateLimiter::new(cfg.fund_rate_per_min)),
        poll_limit: Arc::new(RateLimiter::new(cfg.poll_rate_per_min)),
    })
}
