//! [`AppState`], the state every HTTP handler shares, and [`build`], which
//! assembles it at startup.

use std::sync::Arc;

use alloy_signer_local::PrivateKeySigner;

use crate::chain::Rpc;
use crate::config::OnrampConfig;
use crate::gate::AltchaGate;
use crate::grants::GrantCache;
use crate::installer::{Installers, Profile};
use crate::issuer::{self, Issuer, PoolRef, Terms};
use crate::net::{ClientIpSource, RateLimiter};
use crate::time::{Clock, SystemClock};

/// Shared state handed to every HTTP handler. Its secrets stay inside the
/// gate and the issuer.
#[derive(Clone)]
pub struct AppState {
    /// What a person must pass before `POST /v1/fund` signs anything.
    pub gate: Arc<AltchaGate>,
    /// Signs capabilities with the pool's issuer key.
    pub issuer: Arc<Issuer>,
    /// Capabilities issued and waiting for the polling installer.
    pub grants: Arc<GrantCache>,
    /// The terms of every capability.
    pub terms: Terms,
    /// The chain and contracts baked into the installers; the payment
    /// chain's id is read from its RPC endpoint once at startup.
    pub profile: Arc<Profile>,
    /// The installer scripts, rendered once at startup with the profile
    /// baked in.
    pub installers: Arc<Installers>,
    /// The time source for rate limits, challenges, capabilities and
    /// hand-off expiry.
    pub clock: Arc<dyn Clock>,
    /// Where the requester's address comes from.
    pub client_ip: ClientIpSource,
    /// Per-address limit on `POST /v1/fund`.
    pub fund_limit: Arc<RateLimiter>,
    /// Per-address limit on `GET /v1/capability` and `GET /v1/altcha`.
    pub poll_limit: Arc<RateLimiter>,
}

// By hand: the clock is a trait object.
impl std::fmt::Debug for AppState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppState")
            .field("issuer", &self.issuer)
            .field("terms", &self.terms)
            .field("profile", &self.profile)
            .field("client_ip", &self.client_ip)
            .finish_non_exhaustive()
    }
}

/// Assemble `AppState`: decrypt the issuer key, then [`with_key`]. `http` is
/// the client for the startup chain reads; it sets their timeouts.
///
/// # Errors
///
/// The keystore does not open, or see [`with_key`].
pub async fn build(cfg: &OnrampConfig, http: reqwest::Client) -> anyhow::Result<AppState> {
    let key = issuer::load_key(&cfg.issuer_keystore, &cfg.issuer_password)?;
    with_key(cfg, key, http).await
}

/// Assemble `AppState` around the issuer `key`: read the payment chain's id,
/// check that `key` may sign capabilities for the pool, build the gate, and
/// render the installers.
///
/// # Errors
///
/// The payment-chain RPC endpoint is unreachable or failing, or the key is
/// not one of the pool's active issuers.
pub async fn with_key(
    cfg: &OnrampConfig,
    key: PrivateKeySigner,
    http: reqwest::Client,
) -> anyhow::Result<AppState> {
    let rpc = Rpc::new(cfg.pool_rpc_url.clone(), http);
    let chain_id = rpc.chain_id().await?;
    let pool = PoolRef {
        chain_id,
        payment_pool: cfg.payment_pool,
        pool_id: cfg.pool_id,
    };
    let issuer = Issuer::new(key, pool);
    let address = issuer.address();
    anyhow::ensure!(
        rpc.is_issuer(pool.payment_pool, pool.pool_id, address)
            .await?,
        "{address} is not an issuer of pool {pool_id} on PaymentPool {payment_pool} (chain \
         {chain_id}): the pool owner names it with \
         `decdn pool set-issuer --pool-id {pool_id} --issuer {address}`",
        pool_id = pool.pool_id,
        payment_pool = pool.payment_pool,
    );
    let profile = Profile {
        governance_chain_id: cfg.governance_chain_id,
        governance_rpc_url: cfg.governance_rpc_url.clone(),
        capacity_bond: cfg.capacity_bond,
        pool_chain_id: chain_id,
        pool_rpc_url: cfg.pool_rpc_url.clone(),
        payment_pool: cfg.payment_pool,
    };
    let gate = AltchaGate::new(
        cfg.altcha.cost,
        cfg.brand_name.clone(),
        cfg.altcha.widget_url.clone(),
        cfg.gate_template.clone(),
    )?;
    Ok(AppState {
        gate: Arc::new(gate),
        issuer: Arc::new(issuer),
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
