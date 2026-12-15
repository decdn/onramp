//! The gate: what a person must pass before the onramp signs a capability.
//! It renders the page the installer sends them to and checks the proof that
//! page posts back to `POST /v1/fund`.
//!
//! This onramp's gate is [ALTCHA](https://altcha.org), a proof-of-work check
//! the onramp serves and verifies itself, with no third-party service. The
//! page's widget fetches a challenge from `GET /v1/altcha?client=<key>`,
//! solves it in the browser, and the page posts the widget's payload as the
//! proof. Each challenge is signed by the onramp, names the download key in
//! its signed `data`, expires after [`CHALLENGE_SECS`], and passes once.
//!
//! To gate on something else (a login session, a signed token from your own
//! site, an allowlist), change [`AltchaGate::page`] and
//! [`AltchaGate::verify`] and the page in `assets/altcha.html`. The page must,
//! once its check passes, `POST {"client": "<client>", "proof": "<proof>"}`
//! to `/v1/fund`.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;

use alloy_primitives::Address;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use zeroize::Zeroizing;

/// The built-in page: the ALTCHA widget, which posts its payload as the
/// proof. `{{WIDGET_URL}}`, `{{CHALLENGE_URL}}`, `{{CLIENT}}` and
/// `{{BRAND_NAME}}` are substituted.
pub const DEFAULT_TEMPLATE: &str = include_str!("../assets/altcha.html");

/// The ALTCHA widget script the built-in page loads: the copy the onramp
/// serves itself, at [`routes::WIDGET`](crate::api::routes::WIDGET).
pub const DEFAULT_WIDGET_URL: &str = crate::api::routes::WIDGET;

/// The vendored ALTCHA widget, release 3.9.0 (MIT,
/// `assets/altcha-LICENSE.txt`), byte for byte as npm publishes
/// `altcha@3.9.0/dist/main/altcha.min.js`. It runs its workers from inline
/// blobs and loads nothing else.
pub const WIDGET_JS: &str = include_str!("../assets/altcha-3.9.0.min.js");

/// The proof-of-work algorithm: the widget derives
/// `PBKDF2-HMAC-SHA-256(nonce ‖ counter, salt, cost)` for counter 0, 1, …
/// until the key starts with [`KEY_PREFIX`].
pub const ALGORITHM: &str = "PBKDF2/SHA-256";

/// Bytes of each derived key.
pub const KEY_LENGTH: u32 = 32;

/// The prefix a derived key must start with: one zero byte, about 256
/// attempts on average.
pub const KEY_PREFIX: &str = "00";

/// Default PBKDF2 iterations per attempt. About 1.3 million in all on
/// average, a second or two in a browser.
pub const DEFAULT_COST: u32 = 5_000;

/// How long a challenge stays solvable, in seconds.
pub const CHALLENGE_SECS: u64 = 5 * 60;

/// Most passed challenges remembered at once. Each is remembered until it
/// expires so that its payload passes only once; at the bound, the one
/// expiring first is dropped.
pub const MAX_SPENT: usize = 100_000;

/// The challenge parameters, which the onramp signs and the widget echoes
/// back. Serialized with the fields in this (sorted) order, which is the
/// byte string the signature covers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Parameters {
    /// [`ALGORITHM`].
    pub algorithm: String,
    /// PBKDF2 iterations per attempt.
    pub cost: u32,
    /// What the challenge is for: the download key.
    pub data: ChallengeData,
    /// Unix time (seconds) after which the challenge is refused.
    pub expires_at: u64,
    /// [`KEY_LENGTH`].
    pub key_length: u32,
    /// [`KEY_PREFIX`].
    pub key_prefix: String,
    /// 16 random bytes, lowercase hex.
    pub nonce: String,
    /// 16 random bytes, lowercase hex.
    pub salt: String,
}

/// The signed `data` of a challenge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChallengeData {
    /// The download key the challenge funds.
    pub client: Address,
}

/// `GET /v1/altcha`: a signed challenge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Challenge {
    /// What the widget solves.
    pub parameters: Parameters,
    /// HMAC-SHA-256 of the parameters' JSON, lowercase hex.
    pub signature: String,
}

/// The widget's answer to a challenge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Solution {
    /// The counter whose derived key has the prefix.
    pub counter: u32,
    /// That derived key, lowercase hex.
    pub derived_key: String,
}

/// The proof the page posts: the challenge and its solution, as JSON in
/// base64.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payload {
    /// The challenge, as the onramp signed it.
    pub challenge: Challenge,
    /// The widget's solution.
    pub solution: Solution,
}

/// A gate that serves ALTCHA challenges and checks their solutions. It
/// signs challenges with a key drawn at startup, so a restart voids the
/// challenges in flight and their pages fetch new ones.
pub struct AltchaGate {
    key: Zeroizing<[u8; 32]>,
    cost: u32,
    brand_name: String,
    widget_url: String,
    template: String,
    spent: Mutex<HashMap<String, u64>>,
}

// By hand: the key stays out, and the template is a whole HTML page.
impl std::fmt::Debug for AltchaGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AltchaGate")
            .field("cost", &self.cost)
            .field("brand_name", &self.brand_name)
            .field("widget_url", &self.widget_url)
            .finish_non_exhaustive()
    }
}

impl AltchaGate {
    /// A gate whose challenges cost `cost` PBKDF2 iterations per attempt,
    /// rendering `template` (or [`DEFAULT_TEMPLATE`]) with the widget from
    /// `widget_url`. `brand_name` and `widget_url` are HTML-escaped.
    ///
    /// # Errors
    ///
    /// The system has no randomness for the challenge key.
    pub fn new(
        cost: u32,
        brand_name: String,
        widget_url: String,
        template: Option<String>,
    ) -> anyhow::Result<Self> {
        let mut key = Zeroizing::new([0_u8; 32]);
        getrandom::fill(key.as_mut_slice())
            .map_err(|e| anyhow::anyhow!("no randomness for the ALTCHA key: {e}"))?;
        Ok(Self {
            key,
            cost,
            brand_name,
            widget_url,
            template: template.unwrap_or_else(|| DEFAULT_TEMPLATE.to_owned()),
            spent: Mutex::new(HashMap::new()),
        })
    }

    /// The HTML page for `client`. Once its check passes it posts
    /// `{"client": "<client>", "proof": "<payload>"}` to `/v1/fund`.
    pub fn page(&self, client: Address) -> String {
        // `client` is a parsed address, so its text is hex and escaping it
        // changes nothing; the call is what CodeQL's rust/xss recognises.
        let client = html_escape(&client.to_string());
        let challenge_url = format!("{}?client={client}", crate::api::routes::ALTCHA);
        self.template
            .replace("{{WIDGET_URL}}", &html_escape(&self.widget_url))
            .replace("{{CHALLENGE_URL}}", &challenge_url)
            .replace("{{BRAND_NAME}}", &html_escape(&self.brand_name))
            .replace("{{CLIENT}}", &client)
    }

    /// A fresh challenge funding `client`, solvable until
    /// [`CHALLENGE_SECS`] after `now`.
    ///
    /// # Errors
    ///
    /// The system has no randomness for the nonce and salt.
    pub fn challenge(&self, client: Address, now: u64) -> anyhow::Result<Challenge> {
        let mut random = [0_u8; 32];
        getrandom::fill(&mut random)
            .map_err(|e| anyhow::anyhow!("no randomness for an ALTCHA challenge: {e}"))?;
        let (nonce, salt) = random.split_at(16);
        let parameters = Parameters {
            algorithm: ALGORITHM.to_owned(),
            cost: self.cost,
            data: ChallengeData { client },
            expires_at: now.saturating_add(CHALLENGE_SECS),
            key_length: KEY_LENGTH,
            key_prefix: KEY_PREFIX.to_owned(),
            nonce: hex::encode(nonce),
            salt: hex::encode(salt),
        };
        let signature = hex::encode(self.mac(&parameters)?.finalize().into_bytes());
        Ok(Challenge {
            parameters,
            signature,
        })
    }

    /// Whether `proof` lets `client` have a capability at `now`: a payload
    /// for a challenge this gate signed for `client`, unexpired, never passed
    /// before, and solved. `client_ip` is the requester's address when the
    /// onramp knows it; this gate does not use it.
    ///
    /// # Errors
    ///
    /// The gate's own failure, answered `500`: for this gate, a challenge
    /// signature it cannot compute.
    pub fn verify(
        &self,
        client: Address,
        proof: &str,
        client_ip: Option<IpAddr>,
        now: u64,
    ) -> anyhow::Result<bool> {
        let _ = client_ip;
        let refusal = match decode(proof) {
            Some(payload) => self.refusal(client, &payload, now)?,
            None => Some("not a payload"),
        };
        if let Some(reason) = refusal {
            tracing::debug!(%client, reason, "altcha proof refused");
            return Ok(false);
        }
        Ok(true)
    }

    /// Why `payload` does not pass for `client` at `now`, or `None` once it
    /// passes and is recorded as passed.
    fn refusal(
        &self,
        client: Address,
        payload: &Payload,
        now: u64,
    ) -> anyhow::Result<Option<&'static str>> {
        let Payload {
            challenge,
            solution,
        } = payload;
        let params = &challenge.parameters;
        let mac = self.mac(params)?;
        let reason =
            if !hex::decode(&challenge.signature).is_ok_and(|sig| mac.verify_slice(&sig).is_ok()) {
                "not signed by this onramp"
            } else if params.expires_at <= now {
                "challenge expired"
            } else if params.data.client != client {
                "challenge for another client"
            // The cheap lookup before the costly key derivation, so a replay
            // costs the onramp no PBKDF2 run.
            } else if self.is_spent(&params.nonce, now) {
                "challenge already passed"
            } else if !solves(params, solution) {
                "wrong solution"
            // Again under the lock: two requests may race past the lookup.
            } else if !self.spend(&params.nonce, params.expires_at, now) {
                "challenge already passed"
            } else {
                return Ok(None);
            };
        Ok(Some(reason))
    }

    /// Whether the challenge with `nonce` already passed and is unexpired.
    fn is_spent(&self, nonce: &str, now: u64) -> bool {
        self.lock().get(nonce).is_some_and(|&exp| now < exp)
    }

    /// Record the challenge with `nonce` as passed; `false` if it already
    /// was.
    fn spend(&self, nonce: &str, expires_at: u64, now: u64) -> bool {
        let mut spent = self.lock();
        if spent.get(nonce).is_some_and(|&exp| now < exp) {
            return false;
        }
        if spent.len() >= MAX_SPENT {
            spent.retain(|_, exp| now < *exp);
            if spent.len() >= MAX_SPENT
                && let Some(first) = spent
                    .iter()
                    .min_by_key(|(_, exp)| **exp)
                    .map(|(k, _)| k.clone())
            {
                spent.remove(&first);
            }
        }
        spent.insert(nonce.to_owned(), expires_at);
        true
    }

    /// Drop every passed challenge past its expiry. `verify` also sweeps when
    /// the record is full.
    pub fn sweep(&self, now: u64) {
        self.lock().retain(|_, exp| now < *exp);
    }

    /// Passed challenges remembered, including any expired and not yet
    /// swept.
    #[must_use]
    pub fn spent_len(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        // A panic while holding the lock leaves a map that is still valid.
        self.spent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The HMAC over `params`' JSON, ready to finalize or verify.
    fn mac(&self, params: &Parameters) -> anyhow::Result<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(self.key.as_slice())?;
        mac.update(&serde_json::to_vec(params)?);
        Ok(mac)
    }
}

/// The payload in `proof`: base64 (standard, or base64url) of its JSON.
fn decode(proof: &str) -> Option<Payload> {
    let proof = proof.trim();
    let bytes = STANDARD
        .decode(proof)
        .or_else(|_| URL_SAFE_NO_PAD.decode(proof.trim_end_matches('=')))
        .ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Whether `solution` solves `params`: its derived key is
/// `PBKDF2-HMAC-SHA-256(nonce ‖ counter_be32, salt, cost, key_length)` and
/// starts with the key prefix. Only parameters this gate signed reach here.
fn solves(params: &Parameters, solution: &Solution) -> bool {
    let (Ok(nonce), Ok(salt), Ok(prefix), Ok(claimed)) = (
        hex::decode(&params.nonce),
        hex::decode(&params.salt),
        hex::decode(&params.key_prefix),
        hex::decode(&solution.derived_key),
    ) else {
        return false;
    };
    if params.algorithm != ALGORITHM || params.key_length != KEY_LENGTH {
        return false;
    }
    let derived = derive(&nonce, solution.counter, &salt, params.cost);
    derived.as_slice() == claimed.as_slice() && derived.starts_with(&prefix)
}

/// `PBKDF2-HMAC-SHA-256(nonce ‖ counter_be32, salt, cost)`, [`KEY_LENGTH`]
/// bytes.
#[must_use]
pub fn derive(nonce: &[u8], counter: u32, salt: &[u8], cost: u32) -> [u8; 32] {
    let mut password = nonce.to_vec();
    password.extend_from_slice(&counter.to_be_bytes());
    let mut out = [0_u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(&password, salt, cost, &mut out);
    out
}

/// Escape `s` for use in HTML text or a double-quoted attribute.
#[must_use]
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests;
