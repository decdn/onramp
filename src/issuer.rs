//! The issuer: signs capabilities in-process with a key the pool owner made
//! one of the pool's issuers (`decdn pool set-issuer`).
//!
//! A capability is the EIP-712 struct
//! `Capability(address signer,uint256 spendingCap,bytes32 poolId,uint64 expiry)`
//! under the `PaymentPool` domain (decdn ADR 003 § Capability delegation). An
//! issuer signs capabilities for its pool and nothing else: it cannot move
//! the pool's funds or name other issuers. A node accepts a capability whose
//! signature recovers to the pool's owner or to one of its active issuers.
//!
//! The token handed to `decdn get --capability` is `dcap1:` followed by the
//! base64url (no padding) of the postcard encoding of decdn's
//! `CapabilityGrant`; [`token`] writes it, and its test pins it to a vector
//! from decdn's own encoder.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use alloy_primitives::{Address, B256, U256};
use alloy_signer::SignerSync;
use alloy_signer_local::PrivateKeySigner;
use alloy_sol_types::{Eip712Domain, SolStruct, eip712_domain};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

use crate::api::MicroUsdc;
use crate::secret::Secret;

/// The `PaymentPool` EIP-712 domain name.
pub const DOMAIN_NAME: &str = "PaymentPool";

/// The `PaymentPool` EIP-712 domain version.
pub const DOMAIN_VERSION: &str = "1";

/// The token prefix `decdn get --capability` takes.
pub const TOKEN_PREFIX: &str = "dcap1:";

mod sol_types {
    alloy_sol_types::sol! {
        #[allow(missing_docs)]
        struct Capability {
            address signer;
            uint256 spendingCap;
            bytes32 poolId;
            uint64 expiry;
        }
    }
}

/// The terms of every capability the onramp signs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Terms {
    /// Cap per capability (`ONRAMP_SPENDING_CAP_MICRO_USDC`).
    pub spending_cap: MicroUsdc,
    /// Lifetime per capability, in seconds (`ONRAMP_TTL_SECS`).
    pub ttl_secs: u64,
}

/// A signed capability: the `dcap1:` token and the terms it carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssuedCapability {
    /// The `dcap1:` token handed to `decdn get --capability`.
    pub token: String,
    /// Most the signer may spend against the pool under this capability.
    pub spending_cap: MicroUsdc,
    /// Unix time (seconds) after which the capability is void.
    pub expiry: u64,
}

/// The pool a capability draws from, and the EIP-712 domain it is signed
/// under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolRef {
    /// EIP-155 id of the payment chain.
    pub chain_id: u64,
    /// The `PaymentPool` contract.
    pub payment_pool: Address,
    /// The pool's `poolId`.
    pub pool_id: B256,
}

impl PoolRef {
    /// The `PaymentPool` EIP-712 domain on this chain.
    #[must_use]
    pub fn domain(&self) -> Eip712Domain {
        eip712_domain! {
            name: DOMAIN_NAME,
            version: DOMAIN_VERSION,
            chain_id: self.chain_id,
            verifying_contract: self.payment_pool,
        }
    }
}

/// decdn's `CapabilityGrant`, field for field: the shape the `dcap1:` token
/// postcard-encodes. The field order and types are the wire format.
#[derive(Serialize, Deserialize)]
struct Grant {
    pool_id: B256,
    signer: Address,
    spending_cap: u64,
    expiry: u64,
    owner_signature: Vec<u8>,
}

/// Signs capabilities for one pool with an issuer key. `Debug` leaves the key
/// out.
pub struct Issuer {
    key: PrivateKeySigner,
    pool: PoolRef,
    domain: Eip712Domain,
    issued: AtomicU64,
    active: AtomicBool,
}

impl std::fmt::Debug for Issuer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Issuer")
            .field("address", &self.key.address())
            .field("pool", &self.pool)
            .field("active", &self.is_active())
            .finish_non_exhaustive()
    }
}

/// Why [`Issuer::issue`] signed nothing.
#[derive(Debug, thiserror::Error)]
pub enum IssueError {
    /// The last chain read found the key is not an active issuer of the
    /// pool, so a capability it signs would not outlive the revocation.
    #[error("the issuer key is not an active issuer of the pool")]
    Inactive,
    /// The key failed to sign, which a local key does not do in practice.
    #[error("signing failed: {0}")]
    Sign(#[from] alloy_signer::Error),
    /// The grant failed to encode, which this fixed shape does not do in
    /// practice.
    #[error("encoding the token failed: {0}")]
    Encode(#[from] postcard::Error),
}

impl Issuer {
    /// An issuer signing for `pool` with `key`, taken as active: the caller
    /// has checked the key on chain.
    #[must_use]
    pub fn new(key: PrivateKeySigner, pool: PoolRef) -> Self {
        Self {
            domain: pool.domain(),
            key,
            pool,
            issued: AtomicU64::new(0),
            active: AtomicBool::new(true),
        }
    }

    /// Whether the last chain read found the key an active issuer.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// Record the latest chain read; returns the previous answer.
    pub fn set_active(&self, active: bool) -> bool {
        self.active.swap(active, Ordering::SeqCst)
    }

    /// The issuer key's address: the one `decdn pool set-issuer` names.
    #[must_use]
    pub const fn address(&self) -> Address {
        self.key.address()
    }

    /// The pool this issuer signs for.
    #[must_use]
    pub const fn pool(&self) -> PoolRef {
        self.pool
    }

    /// Capabilities signed since startup.
    #[must_use]
    pub fn issued(&self) -> u64 {
        self.issued.load(Ordering::Relaxed)
    }

    /// Sign a capability for `signer` under `terms`, expiring `terms.ttl_secs`
    /// after `now`.
    ///
    /// # Errors
    ///
    /// The key is not an active issuer, or see [`IssueError`].
    pub fn issue(
        &self,
        signer: Address,
        terms: Terms,
        now: u64,
    ) -> Result<IssuedCapability, IssueError> {
        if !self.is_active() {
            return Err(IssueError::Inactive);
        }
        let expiry = now.saturating_add(terms.ttl_secs);
        let capability = sol_types::Capability {
            signer,
            spendingCap: U256::from(terms.spending_cap.0),
            poolId: self.pool.pool_id,
            expiry,
        };
        let hash = capability.eip712_signing_hash(&self.domain);
        let signature = self.key.sign_hash_sync(&hash)?;
        let token = token(
            self.pool.pool_id,
            signer,
            terms.spending_cap,
            expiry,
            &signature.as_bytes(),
        )?;
        self.issued.fetch_add(1, Ordering::Relaxed);
        Ok(IssuedCapability {
            token,
            spending_cap: terms.spending_cap,
            expiry,
        })
    }
}

/// The `dcap1:` token for a signed capability. `signature` is the 65-byte
/// `r‖s‖v` EIP-712 signature.
///
/// # Errors
///
/// Postcard fails to encode the grant, which this fixed shape does not do in
/// practice.
pub fn token(
    pool_id: B256,
    signer: Address,
    spending_cap: MicroUsdc,
    expiry: u64,
    signature: &[u8],
) -> Result<String, postcard::Error> {
    let grant = Grant {
        pool_id,
        signer,
        spending_cap: spending_cap.0,
        expiry,
        owner_signature: signature.to_vec(),
    };
    let bytes = postcard::to_allocvec(&grant)?;
    Ok(format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes)))
}

/// Decrypt the issuer key from an Ethereum keystore, as `decdn key-gen`
/// writes one.
///
/// # Errors
///
/// The file cannot be read, or the password does not open it.
pub fn load_key(keystore: &Path, password: &Secret) -> anyhow::Result<PrivateKeySigner> {
    PrivateKeySigner::decrypt_keystore(keystore, password.expose())
        .map_err(|e| anyhow::anyhow!("ONRAMP_ISSUER_KEYSTORE {}: {e}", keystore.display()))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests;
