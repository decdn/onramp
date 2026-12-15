//! The two payment-chain reads the onramp makes: the chain's id, once at
//! startup, which the capability's EIP-712 domain and the installers carry;
//! and whether the issuer key is an active issuer of the pool, at startup and
//! then periodically. Plain JSON-RPC over the onramp's own HTTP client.

use alloy_primitives::{Address, B256, U64};
use alloy_sol_types::SolCall;
use serde::Deserialize;
use serde_json::json;

mod sol_types {
    alloy_sol_types::sol! {
        #[allow(missing_docs)]
        function issuerValidUntil(bytes32 poolId, address issuer) external view returns (uint64);
    }
}

/// A JSON-RPC client for one endpoint. Errors name the endpoint by host and
/// port only: its path and query may carry a provider's API key.
#[derive(Clone)]
pub struct Rpc {
    url: String,
    host: String,
    http: reqwest::Client,
}

impl std::fmt::Debug for Rpc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rpc")
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

/// `host[:port]` of `url`, or a placeholder when it does not parse.
fn host_of(url: &str) -> String {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|u| {
            let host = u.host_str()?.to_owned();
            Some(match u.port() {
                Some(port) => format!("{host}:{port}"),
                None => host,
            })
        })
        .unwrap_or_else(|| "<unparsable RPC URL>".to_owned())
}

#[derive(Deserialize)]
struct Response<T> {
    result: Option<T>,
    error: Option<RpcError>,
}

#[derive(Deserialize)]
struct RpcError {
    code: i64,
    message: String,
}

impl Rpc {
    /// A client for `url`; `http` sets the timeouts.
    #[must_use]
    pub fn new(url: String, http: reqwest::Client) -> Self {
        Self {
            host: host_of(&url),
            url,
            http,
        }
    }

    /// The endpoint's host and port, as errors name it.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// `eth_chainId`.
    ///
    /// # Errors
    ///
    /// The endpoint is unreachable or answers with an error.
    pub async fn chain_id(&self) -> anyhow::Result<u64> {
        let id: U64 = self.call("eth_chainId", json!([])).await?;
        Ok(id.to::<u64>())
    }

    /// Whether `issuer` is an active issuer of the pool at the latest block:
    /// `PaymentPool.issuerValidUntil(pool_id, issuer)` is `type(uint64).max`,
    /// the value `setIssuer` stores. `revokeIssuer` stores the end of the
    /// pool's dispute window instead. A key in that window still verifies on
    /// chain, but a capability it signs that no node registers before the
    /// window ends never registers, so the key is not active.
    ///
    /// # Errors
    ///
    /// The endpoint is unreachable, answers with an error, or returns
    /// something other than one ABI `uint64` (no contract at `payment_pool`).
    pub async fn issuer_active(
        &self,
        payment_pool: Address,
        pool_id: B256,
        issuer: Address,
    ) -> anyhow::Result<bool> {
        let data = sol_types::issuerValidUntilCall {
            poolId: pool_id,
            issuer,
        }
        .abi_encode();
        let out: alloy_primitives::Bytes = self
            .call(
                "eth_call",
                json!([{ "to": payment_pool, "data": alloy_primitives::Bytes::from(data) }, "latest"]),
            )
            .await?;
        let valid_until =
            sol_types::issuerValidUntilCall::abi_decode_returns(&out).map_err(|e| {
                anyhow::anyhow!(
                    "issuerValidUntil at {payment_pool}: {e} (is it the PaymentPool contract?)"
                )
            })?;
        Ok(valid_until == u64::MAX)
    }

    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> anyhow::Result<T> {
        let resp: Response<T> = self
            .http
            .post(&self.url)
            .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }))
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("{method} via {}: {}", self.host, e.without_url()))?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("{method} via {}: {}", self.host, e.without_url()))?
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("{method} via {}: {}", self.host, e.without_url()))?;
        if let Some(e) = resp.error {
            anyhow::bail!(
                "{method} via {}: error {}: {}",
                self.host,
                e.code,
                e.message
            );
        }
        resp.result
            .ok_or_else(|| anyhow::anyhow!("{method} via {}: no result", self.host))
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
