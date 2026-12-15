//! The onramp's HTTP contract, over a fake payment-chain RPC and a real
//! ALTCHA gate and issuer.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::SocketAddr;
use std::sync::Arc;

use alloy_primitives::Address;
use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use onramp::api::{ErrorBody, ErrorCode, MicroUsdc};
use onramp::gate::Challenge;
use onramp::issuer::{IssuedCapability, Terms};
use onramp::net::ClientIpSource;
use onramp::state::AppState;
use onramp::test_support::{
    FakeOptions, RpcMode, TEST_PAYMENT_POOL, TEST_POOL_CHAIN_ID, app_state_with_fakes,
    app_state_with_options, proof_for, solve, test_config,
};
use onramp::time::{Clock, FixedClock, SystemClock};
use serde_json::{Value, json};
use tower::ServiceExt;

const CLIENT: &str = "0x00000000000000000000000000000000000000aa";

fn client() -> Address {
    CLIENT.parse().unwrap()
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, Vec<u8>) {
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, bytes.to_vec())
}

async fn send_json(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let (status, bytes) = send(app, req).await;
    let v = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, v)
}

fn get(uri: &str) -> Request<Body> {
    Request::get(uri).body(Body::empty()).unwrap()
}

fn fund_req(body: &Value) -> Request<Body> {
    Request::post("/v1/fund")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/// Fund `CLIENT` with a fresh proof that passes `state`'s gate.
fn fund(state: &AppState) -> Request<Body> {
    fund_req(&json!({ "client": CLIENT, "proof": proof_for(state, client()) }))
}

fn poll() -> Request<Body> {
    get(&format!("/v1/capability?client={CLIENT}"))
}

fn error_code(v: &Value) -> ErrorCode {
    serde_json::from_value::<ErrorBody>(v.clone())
        .unwrap()
        .error
}

/// A state and the router over it; the state stays to mint proofs.
async fn app() -> (AppState, Router) {
    let state = app_state_with_fakes().await;
    let app = onramp::http::router(state.clone());
    (state, app)
}

#[tokio::test]
async fn healthz_ok() {
    let (_, app) = app().await;
    let (s, v) = send_json(&app, get("/healthz")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, json!({"ok": true}));
}

/// Every response forbids framing, the gate page's included, and so does a
/// route the onramp does not serve.
#[tokio::test]
async fn every_response_forbids_framing() {
    let (state, app) = app().await;
    for req in [
        get("/healthz"),
        get(&format!("/fund?client={CLIENT}")),
        get(&format!("/v1/altcha?client={CLIENT}")),
        get("/decdn.sh"),
        poll(),
        fund(&state),
        get("/no-such-route"),
    ] {
        let uri = req.uri().clone();
        let resp = app.clone().oneshot(req).await.unwrap();
        let headers = resp.headers();
        assert_eq!(
            headers.get("content-security-policy").unwrap(),
            "frame-ancestors 'none'",
            "{uri}"
        );
        assert_eq!(headers.get("x-frame-options").unwrap(), "DENY", "{uri}");
    }
}

#[tokio::test]
async fn the_onramp_serves_the_widget_the_gate_page_loads() {
    let (_, app) = app().await;
    let page =
        String::from_utf8(send(&app, get(&format!("/fund?client={CLIENT}"))).await.1).unwrap();
    assert!(
        page.contains(&format!("src=\"{}\"", onramp::api::routes::WIDGET)),
        "{page}"
    );

    let resp = app
        .clone()
        .oneshot(get(onramp::api::routes::WIDGET))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let headers = resp.headers();
    assert_eq!(
        headers.get("content-type").unwrap(),
        "text/javascript; charset=utf-8"
    );
    assert!(
        headers
            .get("cache-control")
            .unwrap()
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(body, onramp::gate::WIDGET_JS.as_bytes());
}

#[tokio::test]
async fn the_challenge_names_the_client_and_is_never_cached() {
    let (_, app) = app().await;
    let resp = app
        .clone()
        .oneshot(get(&format!("/v1/altcha?client={CLIENT}")))
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get("cache-control").unwrap(), "no-store");
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let challenge: Challenge = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(challenge.parameters.data.client, client());
}

#[tokio::test]
async fn a_solved_challenge_from_the_route_funds_the_client() {
    let (_, app) = app().await;
    let (_, v) = send_json(&app, get(&format!("/v1/altcha?client={CLIENT}"))).await;
    let challenge: Challenge = serde_json::from_value(v).unwrap();
    let (s, v) = send_json(
        &app,
        fund_req(&json!({ "client": CLIENT, "proof": solve(&challenge) })),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["token"].as_str().unwrap().starts_with("dcap1:"));
}

#[tokio::test]
async fn fund_issues_a_token_the_poll_then_returns() {
    let (state, app) = app().await;

    let (s, v) = send_json(&app, poll()).await;
    assert_eq!((s, v), (StatusCode::NO_CONTENT, Value::Null));

    let (s, v) = send_json(&app, fund(&state)).await;
    assert_eq!(s, StatusCode::OK);
    let token = v["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("dcap1:"));
    let expiry = v["expiry"].as_u64().unwrap();
    assert!(expiry > 0);

    let (s, v) = send_json(&app, poll()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["token"].as_str(), Some(token.as_str()));
    assert_eq!(v["expiry"].as_u64(), Some(expiry));

    // A second fund is idempotent: the same token, no second signature.
    let (s, v) = send_json(&app, fund(&state)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["token"].as_str(), Some(token.as_str()));
    assert_eq!(state.issuer.issued(), 1);
}

/// A key revoked while the onramp runs stops signing at the next recheck,
/// and signs again once the pool owner names it again.
#[tokio::test]
async fn a_revoked_issuer_funds_nothing_until_it_is_named_again() {
    let (state, rpc) = app_state_with_options(FakeOptions::default()).await;
    let app = onramp::http::router(state.clone());

    rpc.set_mode(RpcMode::Revoked);
    state.recheck_issuer().await;
    assert!(!state.issuer.is_active());
    let (s, v) = send_json(&app, fund(&state)).await;
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(error_code(&v), ErrorCode::Internal);
    assert_eq!(state.issuer.issued(), 0);

    // A failed read keeps the last answer.
    rpc.set_mode(RpcMode::Error);
    state.recheck_issuer().await;
    assert!(!state.issuer.is_active());

    rpc.set_mode(RpcMode::Issuer);
    state.recheck_issuer().await;
    let (s, v) = send_json(&app, fund(&state)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(state.issuer.issued(), 1);
}

#[tokio::test]
async fn a_refused_proof_is_403_gate_failed() {
    let (state, app) = app().await;
    let (s, v) = send_json(
        &app,
        fund_req(&json!({ "client": CLIENT, "proof": "nope" })),
    )
    .await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(error_code(&v), ErrorCode::GateFailed);
    assert_eq!(state.issuer.issued(), 0);
}

/// A challenge solved for another key does not fund this one.
#[tokio::test]
async fn a_proof_for_another_key_is_403_gate_failed() {
    let (state, app) = app().await;
    let other = proof_for(&state, Address::repeat_byte(0xbb));
    let (s, v) = send_json(&app, fund_req(&json!({ "client": CLIENT, "proof": other }))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(error_code(&v), ErrorCode::GateFailed);
    assert_eq!(state.issuer.issued(), 0);
}

/// A proof passes once: replayed after the hand-off is gone, it signs
/// nothing new.
#[tokio::test]
async fn a_replayed_proof_is_403_gate_failed() {
    let (state, app) = app().await;
    let proof = proof_for(&state, client());
    let req = || fund_req(&json!({ "client": CLIENT, "proof": proof }));
    assert_eq!(send(&app, req()).await.0, StatusCode::OK);
    state.grants.sweep(u64::MAX);
    let (s, v) = send_json(&app, req()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(error_code(&v), ErrorCode::GateFailed);
    assert_eq!(state.issuer.issued(), 1);
}

#[tokio::test]
async fn malformed_requests_are_400_bad_request() {
    let (_, app) = app().await;
    for req in [
        fund_req(&json!({ "client": "0xnope", "proof": "ok" })),
        fund_req(&json!({ "client": CLIENT })),
        get("/v1/capability?client=%3Cscript%3E"),
        get("/v1/capability"),
        get("/v1/altcha?client=%3Cscript%3E"),
        get("/v1/altcha"),
        get("/fund?client=%3Cscript%3E"),
    ] {
        let uri = req.uri().clone();
        let (s, v) = send_json(&app, req).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(error_code(&v), ErrorCode::BadRequest, "{uri}");
    }
}

#[tokio::test]
async fn fund_page_is_the_gate_page_for_the_client() {
    let (_, app) = app().await;
    let (s, body) = send(&app, get(&format!("/fund?client={CLIENT}"))).await;
    assert_eq!(s, StatusCode::OK);
    let html = String::from_utf8(body).unwrap();
    assert!(html.contains("<altcha-widget"), "{html}");
    assert!(
        html.contains(&format!("challenge=\"/v1/altcha?client={}\"", client())),
        "{html}"
    );
}

#[tokio::test]
async fn an_expired_capability_reads_as_absent_and_is_reissued() {
    let (mut state, _) = app_state_with_options(FakeOptions::default()).await;
    let now = SystemClock.now_unix();
    let clock = Arc::new(FixedClock::new(now));
    state.clock = clock.clone();
    state.grants.put(
        client(),
        IssuedCapability {
            token: "dcap1:STALE".into(),
            spending_cap: MicroUsdc(1),
            expiry: now + 10,
        },
        now,
    );
    let app = onramp::http::router(state.clone());
    let (s, v) = send_json(&app, poll()).await;
    assert_eq!(
        (s, v["token"].as_str()),
        (StatusCode::OK, Some("dcap1:STALE"))
    );

    clock.advance(10);
    let (s, _) = send_json(&app, poll()).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, v) = send_json(&app, fund(&state)).await;
    assert_eq!(s, StatusCode::OK);
    assert_ne!(v["token"].as_str(), Some("dcap1:STALE"));
    assert_eq!(state.issuer.issued(), 1);
}

#[tokio::test]
async fn fund_signs_the_configured_terms() {
    let mut config = test_config();
    config.spending_cap = MicroUsdc(1_000_000);
    config.ttl_secs = 3_600;
    let (mut state, _) = app_state_with_options(FakeOptions {
        config,
        ..FakeOptions::default()
    })
    .await;
    let now = SystemClock.now_unix();
    state.clock = Arc::new(FixedClock::new(now));
    let app = onramp::http::router(state.clone());
    let (s, v) = send_json(&app, fund(&state)).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["expiry"].as_u64(), Some(now + 3_600));
    // ECDSA here is deterministic (RFC 6979): the same terms sign the same
    // token.
    let expected = state
        .issuer
        .issue(
            client(),
            Terms {
                spending_cap: MicroUsdc(1_000_000),
                ttl_secs: 3_600,
            },
            now,
        )
        .unwrap();
    assert_eq!(v["token"].as_str(), Some(expected.token.as_str()));
}

#[tokio::test]
async fn the_profile_is_not_served_separately() {
    let (_, app) = app().await;
    let (s, _) = send(&app, get("/v1/profile")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

async fn installer(path: &str) -> String {
    let (_, app) = app().await;
    let (s, body) = send(&app, get(path)).await;
    assert_eq!(s, StatusCode::OK);
    let body = String::from_utf8(body).unwrap();
    assert!(!body.contains("{{"), "no placeholder should remain");
    body
}

/// The values each installer carries (`test_config` and the fake RPC's
/// chain id): this onramp, the pinned decdn release, and the download
/// profile.
fn expected() -> [(&'static str, String); 11] {
    let bond = Address::repeat_byte(0x33).to_string();
    [
        ("ONRAMP_URL", "https://up.example.org".into()),
        ("RELEASES", "https://github.com/decdn".into()),
        ("DECDN_RELEASE", "v0.4.0".into()),
        ("DECDN_VERSION", "0.4.0".into()),
        ("DECDN_SUMS_SHA256", "ab".repeat(32)),
        ("GOVERNANCE_CHAIN_ID", "11155111".into()),
        (
            "GOVERNANCE_RPC_URL",
            "https://governance-rpc.example".into(),
        ),
        ("CAPACITY_BOND", bond),
        ("POOL_CHAIN_ID", TEST_POOL_CHAIN_ID.to_string()),
        ("POOL_RPC_URL", String::new()),
        ("PAYMENT_POOL", TEST_PAYMENT_POOL.to_string()),
    ]
}

/// `SCREAMING_SNAKE` to the PowerShell installer's `PascalCase`.
fn ps1_name(sh: &str) -> String {
    sh.split('_')
        .map(|w| {
            let w = w.to_ascii_lowercase();
            w[..1].to_ascii_uppercase() + &w[1..]
        })
        .collect()
}

#[tokio::test]
async fn decdn_sh_is_rendered_with_the_pools_chain_and_contract() {
    let body = installer("/decdn.sh").await;
    assert!(body.starts_with("#!/bin/sh"));
    for (name, value) in expected() {
        // The pool RPC URL is the fake's ephemeral one.
        let found = if value.is_empty() {
            body.lines()
                .any(|l| l.starts_with(&format!("{name}=\"http://127.0.0.1:")))
        } else {
            body.lines().any(|l| l == format!("{name}=\"{value}\""))
        };
        assert!(found, "{name}={value}");
    }
}

#[tokio::test]
async fn decdn_ps1_is_rendered_with_the_pools_chain_and_contract() {
    let body = installer("/decdn.ps1").await;
    assert!(body.contains("-pc-windows-msvc"));
    for (name, value) in expected() {
        let var = format!("${} = '", ps1_name(name));
        let found = if value.is_empty() {
            body.lines()
                .any(|l| l.trim().starts_with(&format!("{var}http://127.0.0.1:")))
        } else {
            body.lines().any(|l| l.trim() == format!("{var}{value}'"))
        };
        assert!(found, "{name}={value}");
    }
}

fn from_peer(mut req: Request<Body>, ip: &str) -> Request<Body> {
    let addr: SocketAddr = format!("{ip}:40000").parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    req
}

#[tokio::test]
async fn fund_poll_and_challenge_are_rate_limited_per_client_address() {
    let mut config = test_config();
    config.fund_rate_per_min = 1;
    config.poll_rate_per_min = 2;
    let (state, _) = app_state_with_options(FakeOptions {
        config,
        ..FakeOptions::default()
    })
    .await;
    let app = onramp::http::router(state.clone());

    assert_eq!(
        send(&app, from_peer(fund(&state), "203.0.113.1")).await.0,
        StatusCode::OK
    );
    let (s, v) = send_json(&app, from_peer(fund(&state), "203.0.113.1")).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error_code(&v), ErrorCode::RateLimited);
    assert_eq!(
        send(&app, from_peer(fund(&state), "203.0.113.2")).await.0,
        StatusCode::OK
    );

    // Polls and challenges share one budget per address.
    assert_eq!(
        send(&app, from_peer(poll(), "203.0.113.1")).await.0,
        StatusCode::OK
    );
    let challenge = get(&format!("/v1/altcha?client={CLIENT}"));
    assert_eq!(
        send(&app, from_peer(challenge, "203.0.113.1")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, from_peer(poll(), "203.0.113.1")).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn the_client_address_can_come_from_a_proxy_header() {
    let mut config = test_config();
    config.client_ip = ClientIpSource::Header("x-forwarded-for".parse().unwrap());
    config.fund_rate_per_min = 1;
    let (state, _) = app_state_with_options(FakeOptions {
        config,
        ..FakeOptions::default()
    })
    .await;
    let app = onramp::http::router(state.clone());

    // The proxy appends the real peer; whatever the client put before it is
    // ignored, so a spoofed left-hand address neither names the client nor
    // buys it a fresh rate-limit budget.
    for spoofed in ["192.0.2.1", "192.0.2.2"] {
        let mut req = from_peer(fund(&state), "10.0.0.1");
        req.headers_mut().insert(
            "x-forwarded-for",
            format!("{spoofed}, 198.51.100.9").parse().unwrap(),
        );
        let status = send(&app, req).await.0;
        if spoofed == "192.0.2.1" {
            assert_eq!(status, StatusCode::OK);
        } else {
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        }
    }

    // Without the header, the TCP peer is the client: still limited.
    assert_eq!(
        send(&app, from_peer(fund(&state), "10.0.0.7")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, from_peer(fund(&state), "10.0.0.7")).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}
