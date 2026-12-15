//! The two payment-chain reads the onramp makes, once at startup: the chain's
//! id, which the capability's EIP-712 domain and the installers carry, and
//! whether the issuer key may sign capabilities for the pool. Plain JSON-RPC
//! over the onramp's own HTTP client.

use alloy_primitives::{Address, B256, U64};
use alloy_sol_types::SolCall;
use serde::Deserialize;
use serde_json::json;

mod sol_types {
    alloy_sol_types::sol! {
        #[allow(missing_docs)]
        function isIssuer(bytes32 poolId, address issuer) external view returns (bool);
    }
}

/// A JSON-RPC client for one endpoint.
#[derive(Clone, Debug)]
pub struct Rpc {
    url: String,
    http: reqwest::Client,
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
    pub const fn new(url: String, http: reqwest::Client) -> Self {
        Self { url, http }
    }

    /// The endpoint's URL.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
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

    /// `PaymentPool.isIssuer(pool_id, issuer)` at the latest block: whether
    /// `issuer` may sign capabilities for the pool now.
    ///
    /// # Errors
    ///
    /// The endpoint is unreachable, answers with an error, or returns
    /// something other than one ABI `bool` (no contract at `payment_pool`).
    pub async fn is_issuer(
        &self,
        payment_pool: Address,
        pool_id: B256,
        issuer: Address,
    ) -> anyhow::Result<bool> {
        let data = sol_types::isIssuerCall {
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
        sol_types::isIssuerCall::abi_decode_returns(&out).map_err(|e| {
            anyhow::anyhow!("isIssuer at {payment_pool}: {e} (is it the PaymentPool contract?)")
        })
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
            .map_err(|e| anyhow::anyhow!("{method} via {}: {}", self.url, e.without_url()))?
            .error_for_status()
            .map_err(|e| anyhow::anyhow!("{method} via {}: {}", self.url, e.without_url()))?
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("{method} via {}: {}", self.url, e.without_url()))?;
        if let Some(e) = resp.error {
            anyhow::bail!("{method} via {}: error {}: {}", self.url, e.code, e.message);
        }
        resp.result
            .ok_or_else(|| anyhow::anyhow!("{method} via {}: no result", self.url))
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
