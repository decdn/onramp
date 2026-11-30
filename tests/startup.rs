//! `state::build` at startup: the signer's info, a wrong token, and an
//! unreachable signer.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use onramp::state;
use onramp::test_support::{FakeSigner, SignerMode, test_config, test_info};

#[tokio::test]
async fn build_takes_the_pool_chain_from_the_signer_and_the_governance_chain_from_config() {
    let (_, url) = FakeSigner::start(SignerMode::Issue).await;
    let mut cfg = test_config();
    cfg.signer_url = url;
    let st = state::build(&cfg, reqwest::Client::new()).await.unwrap();
    assert_eq!(st.profile.pool_chain_id, test_info().chain_id);
    assert_eq!(st.profile.payment_pool, test_info().payment_pool);
    assert_eq!(st.profile.pool_rpc_url, cfg.pool_rpc_url);
    assert_eq!(st.profile.governance_chain_id, cfg.governance_chain_id);
    assert_eq!(st.profile.governance_rpc_url, cfg.governance_rpc_url);
    assert_ne!(
        st.profile.governance_chain_id, st.profile.pool_chain_id,
        "the fixtures keep the two chains apart"
    );
}

#[tokio::test]
async fn build_refuses_a_wrong_signer_token() {
    let (_, url) = FakeSigner::start(SignerMode::Issue).await;
    let mut cfg = test_config();
    cfg.signer_url.clone_from(&url);
    cfg.signer_token = "wrong".into();
    let err = state::build(&cfg, reqwest::Client::new())
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains(&url), "{err}");
    assert!(err.contains("401 unauthorized"), "{err}");
}

#[tokio::test]
async fn build_refuses_an_unreachable_signer_and_names_it() {
    let mut cfg = test_config();
    cfg.signer_url = "http://127.0.0.1:1".into();
    let err = state::build(&cfg, reqwest::Client::new())
        .await
        .err()
        .unwrap();
    assert!(err.to_string().contains("http://127.0.0.1:1"), "{err}");
}
