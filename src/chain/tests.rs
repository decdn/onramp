use alloy_primitives::{Address, B256};

use super::*;
use crate::test_support::{FakeRpc, RpcMode, TEST_POOL_CHAIN_ID};

const POOL: Address = Address::repeat_byte(0x22);
const POOL_ID: B256 = B256::repeat_byte(0x44);
const ISSUER: Address = Address::repeat_byte(0x55);

async fn rpc(mode: RpcMode) -> (std::sync::Arc<FakeRpc>, Rpc) {
    let (fake, url) = FakeRpc::start(mode).await;
    (
        fake,
        Rpc::new(url, crate::tls::install_crypto_provider_and_client()),
    )
}

#[tokio::test]
async fn chain_id_parses_the_hex_quantity() {
    let (_, rpc) = rpc(RpcMode::Issuer).await;
    assert_eq!(rpc.chain_id().await.unwrap(), TEST_POOL_CHAIN_ID);
}

#[tokio::test]
async fn issuer_active_calls_the_pool_with_the_abi_encoded_query() {
    let (fake, rpc) = rpc(RpcMode::Issuer).await;
    assert!(rpc.issuer_active(POOL, POOL_ID, ISSUER).await.unwrap());
    let params = fake.last_call().unwrap();
    assert_eq!(params[1], "latest");
    assert_eq!(
        params[0]["to"].as_str().unwrap().to_lowercase(),
        POOL.to_string().to_lowercase()
    );
    let data = params[0]["data"].as_str().unwrap();
    // `issuerValidUntil(bytes32,address)` selector, then the two words.
    let selector = &alloy_primitives::keccak256("issuerValidUntil(bytes32,address)")[..4];
    assert!(
        data.starts_with(&format!("0x{}", hex::encode(selector))),
        "{data}"
    );
    assert!(data.contains(&"44".repeat(32)), "{data}");
    assert!(data.ends_with(&"55".repeat(20)), "{data}");
}

#[tokio::test]
async fn a_key_never_named_is_not_active() {
    let (_, rpc) = rpc(RpcMode::NotIssuer).await;
    assert!(!rpc.issuer_active(POOL, POOL_ID, ISSUER).await.unwrap());
}

/// A revoked key still verifies on chain until its dispute window ends, but
/// it is not active.
#[tokio::test]
async fn a_revoked_key_in_its_dispute_window_is_not_active() {
    let (_, rpc) = rpc(RpcMode::Revoked).await;
    assert!(!rpc.issuer_active(POOL, POOL_ID, ISSUER).await.unwrap());
}

#[tokio::test]
async fn an_rpc_error_or_an_empty_answer_is_an_error() {
    let (_, reverting) = rpc(RpcMode::Error).await;
    let err = reverting
        .issuer_active(POOL, POOL_ID, ISSUER)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("execution reverted"), "{err}");

    let (_, empty) = rpc(RpcMode::Empty).await;
    let err = empty
        .issuer_active(POOL, POOL_ID, ISSUER)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("PaymentPool"), "{err}");
}

#[tokio::test]
async fn an_unreachable_endpoint_is_named_by_host_alone() {
    let rpc = Rpc::new(
        "http://127.0.0.1:1/v2/SECRET-KEY?apikey=ALSO-SECRET".into(),
        crate::tls::install_crypto_provider_and_client(),
    );
    assert_eq!(rpc.host(), "127.0.0.1:1");
    let err = rpc.chain_id().await.unwrap_err().to_string();
    assert!(err.contains("127.0.0.1:1"), "{err}");
    assert!(err.contains("eth_chainId"), "{err}");
    assert!(!err.contains("SECRET"), "{err}");
    assert!(!format!("{rpc:?}").contains("SECRET"));
}

#[test]
fn host_of_drops_the_path_and_query() {
    assert_eq!(
        host_of("https://arb-sepolia.example.com/v2/KEY?x=1"),
        "arb-sepolia.example.com"
    );
    assert_eq!(host_of("http://10.0.0.1:8545/KEY"), "10.0.0.1:8545");
    assert_eq!(host_of("not a url"), "<unparsable RPC URL>");
}
