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
async fn is_issuer_calls_the_pool_with_the_abi_encoded_query() {
    let (fake, rpc) = rpc(RpcMode::Issuer).await;
    assert!(rpc.is_issuer(POOL, POOL_ID, ISSUER).await.unwrap());
    let params = fake.last_call().unwrap();
    assert_eq!(params[1], "latest");
    assert_eq!(
        params[0]["to"].as_str().unwrap().to_lowercase(),
        POOL.to_string().to_lowercase()
    );
    let data = params[0]["data"].as_str().unwrap();
    // `isIssuer(bytes32,address)` selector, then the two words.
    let selector = &alloy_primitives::keccak256("isIssuer(bytes32,address)")[..4];
    assert!(
        data.starts_with(&format!("0x{}", hex::encode(selector))),
        "{data}"
    );
    assert!(data.contains(&"44".repeat(32)), "{data}");
    assert!(data.ends_with(&"55".repeat(20)), "{data}");
}

#[tokio::test]
async fn is_issuer_reads_false() {
    let (_, rpc) = rpc(RpcMode::NotIssuer).await;
    assert!(!rpc.is_issuer(POOL, POOL_ID, ISSUER).await.unwrap());
}

#[tokio::test]
async fn an_rpc_error_or_an_empty_answer_is_an_error() {
    let (_, reverting) = rpc(RpcMode::Error).await;
    let err = reverting
        .is_issuer(POOL, POOL_ID, ISSUER)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("execution reverted"), "{err}");

    let (_, empty) = rpc(RpcMode::Empty).await;
    let err = empty
        .is_issuer(POOL, POOL_ID, ISSUER)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("PaymentPool"), "{err}");
}

#[tokio::test]
async fn an_unreachable_endpoint_is_named() {
    let rpc = Rpc::new(
        "http://127.0.0.1:1".into(),
        crate::tls::install_crypto_provider_and_client(),
    );
    let err = rpc.chain_id().await.unwrap_err().to_string();
    assert!(err.contains("http://127.0.0.1:1"), "{err}");
    assert!(err.contains("eth_chainId"), "{err}");
}
