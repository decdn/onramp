//! `state::build` at startup: the payment chain's id and the issuer check,
//! against a fake payment-chain RPC endpoint.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use onramp::state;
use onramp::test_support::{
    FakeOptions, FakeRpc, RpcMode, TEST_PAYMENT_POOL, TEST_POOL_CHAIN_ID, TEST_POOL_ID,
    app_state_with_options, test_config, test_issuer_key,
};

#[tokio::test]
async fn build_takes_the_pool_chain_from_its_rpc_and_the_governance_chain_from_config() {
    let cfg = test_config();
    let (st, rpc) = app_state_with_options(FakeOptions::default()).await;
    assert!(rpc.called());
    assert_eq!(st.profile.pool_chain_id, TEST_POOL_CHAIN_ID);
    assert_eq!(st.profile.payment_pool, TEST_PAYMENT_POOL);
    assert_eq!(st.profile.governance_chain_id, cfg.governance_chain_id);
    assert_eq!(st.profile.governance_rpc_url, cfg.governance_rpc_url);
    assert_ne!(
        st.profile.governance_chain_id, st.profile.pool_chain_id,
        "the fixtures keep the two chains apart"
    );
    let pool = st.issuer.pool();
    assert_eq!(pool.chain_id, TEST_POOL_CHAIN_ID);
    assert_eq!(pool.pool_id, TEST_POOL_ID);
    assert_eq!(st.issuer.address(), test_issuer_key().address());
}

#[tokio::test]
async fn build_refuses_a_key_that_is_not_an_issuer_and_says_how_to_name_it() {
    let (_, url) = FakeRpc::start(RpcMode::NotIssuer).await;
    let mut cfg = test_config();
    cfg.pool_rpc_url = url;
    let err = state::with_key(&cfg, test_issuer_key(), reqwest::Client::new())
        .await
        .err()
        .unwrap()
        .to_string();
    let address = test_issuer_key().address().to_string();
    assert!(err.contains("is not an active issuer"), "{err}");
    assert!(
        err.contains(&format!(
            "decdn pool set-issuer --pool-id {TEST_POOL_ID} --issuer {address}"
        )),
        "{err}"
    );
}

/// A revoked key still verifies on chain until its dispute window ends, but
/// what it signs dies with the window, so the onramp does not start on it.
#[tokio::test]
async fn build_refuses_a_revoked_key_in_its_dispute_window() {
    let (_, url) = FakeRpc::start(RpcMode::Revoked).await;
    let mut cfg = test_config();
    cfg.pool_rpc_url = url;
    let err = state::with_key(&cfg, test_issuer_key(), reqwest::Client::new())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("is not an active issuer"), "{err}");
}

#[tokio::test]
async fn build_refuses_an_unreachable_rpc_and_names_its_host_alone() {
    let mut cfg = test_config();
    cfg.pool_rpc_url = "http://127.0.0.1:1/v2/SECRET-KEY".into();
    let err = state::with_key(&cfg, test_issuer_key(), reqwest::Client::new())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("127.0.0.1:1"), "{err}");
    assert!(!err.contains("SECRET"), "{err}");
}

#[tokio::test]
async fn build_refuses_a_keystore_it_cannot_open() {
    let (rpc, url) = FakeRpc::start(RpcMode::Issuer).await;
    let mut cfg = test_config();
    cfg.pool_rpc_url = url;
    let err = state::build(&cfg, reqwest::Client::new())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("ONRAMP_ISSUER_KEYSTORE"), "{err}");
    assert!(!rpc.called(), "the key opens before any chain read");
}
