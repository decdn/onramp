//! The onramp's HTTP contract, against a fake signer and siteverify served
//! over real HTTP.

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
use onramp::net::ClientIpSource;
use onramp::signer::{IssueRequest, IssuedCapability};
use onramp::test_support::{
    FakeOptions, SignerMode, app_state_with_fakes, app_state_with_options, test_config, test_info,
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

/// Fund `CLIENT` with a token the fake siteverify accepts for it.
fn fund() -> Request<Body> {
    fund_req(&json!({ "client": CLIENT, "proof": CLIENT }))
}

fn poll() -> Request<Body> {
    get(&format!("/v1/capability?client={CLIENT}"))
}

fn error_code(v: &Value) -> ErrorCode {
    serde_json::from_value::<ErrorBody>(v.clone())
        .unwrap()
        .error
}

#[tokio::test]
async fn healthz_ok() {
    let app = onramp::http::router(app_state_with_fakes().await);
    let (s, v) = send_json(&app, get("/healthz")).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v, json!({"ok": true}));
}

/// Every response forbids framing, the gate page's included, and so does a
/// route the onramp does not serve.
#[tokio::test]
async fn every_response_forbids_framing() {
    let app = onramp::http::router(app_state_with_fakes().await);
    for req in [
        get("/healthz"),
        get(&format!("/fund?client={CLIENT}")),
        get("/decdn.sh"),
        poll(),
        fund(),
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
async fn fund_issues_a_token_the_poll_then_returns() {
    let (state, fakes) = app_state_with_options(FakeOptions::default()).await;
    let app = onramp::http::router(state);

    let (s, v) = send_json(&app, poll()).await;
    assert_eq!((s, v), (StatusCode::NO_CONTENT, Value::Null));

    let (s, v) = send_json(&app, fund()).await;
    assert_eq!(s, StatusCode::OK);
    let token = v["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("dcap1:"));
    let expiry = v["expiry"].as_u64().unwrap();
    assert!(expiry > 0);

    let (s, v) = send_json(&app, poll()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["token"].as_str(), Some(token.as_str()));
    assert_eq!(v["expiry"].as_u64(), Some(expiry));

    // A second fund is idempotent: the same token, no second signer call.
    let (s, v) = send_json(&app, fund()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(v["token"].as_str(), Some(token.as_str()));
    assert_eq!(fakes.signer.issued_count(), 1);
}

#[tokio::test]
async fn a_refused_gate_is_403_gate_failed() {
    let (state, fakes) = app_state_with_options(FakeOptions {
        gate_passes: false,
        ..FakeOptions::default()
    })
    .await;
    let app = onramp::http::router(state);
    let (s, v) = send_json(&app, fund()).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(error_code(&v), ErrorCode::GateFailed);
    assert_eq!(fakes.signer.issued_count(), 0);
}

/// A token solved on the page for another key does not fund this one.
#[tokio::test]
async fn a_token_for_another_key_is_403_gate_failed() {
    let (state, fakes) = app_state_with_options(FakeOptions::default()).await;
    let app = onramp::http::router(state);
    let other = Address::repeat_byte(0xbb).to_string();
    let (s, v) = send_json(&app, fund_req(&json!({ "client": CLIENT, "proof": other }))).await;
    assert_eq!(s, StatusCode::FORBIDDEN);
    assert_eq!(error_code(&v), ErrorCode::GateFailed);
    assert_eq!(fakes.signer.issued_count(), 0);
}

#[tokio::test]
async fn malformed_requests_are_400_bad_request() {
    let app = onramp::http::router(app_state_with_fakes().await);
    for req in [
        fund_req(&json!({ "client": "0xnope", "proof": "ok" })),
        fund_req(&json!({ "client": CLIENT })),
        get("/v1/capability?client=%3Cscript%3E"),
        get("/v1/capability"),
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
    let app = onramp::http::router(app_state_with_fakes().await);
    let (s, body) = send(&app, get(&format!("/fund?client={CLIENT}"))).await;
    assert_eq!(s, StatusCode::OK);
    let html = String::from_utf8(body).unwrap();
    assert!(html.contains("data-sitekey=\"TEST_SITEKEY\""), "{html}");
    assert!(
        html.contains(&format!("data-cdata=\"{}\"", client())),
        "{html}"
    );
}

#[tokio::test]
async fn an_expired_capability_reads_as_absent_and_is_reissued() {
    let (mut state, fakes) = app_state_with_options(FakeOptions::default()).await;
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
    let app = onramp::http::router(state);
    let (s, v) = send_json(&app, poll()).await;
    assert_eq!(
        (s, v["token"].as_str()),
        (StatusCode::OK, Some("dcap1:STALE"))
    );

    clock.advance(10);
    let (s, _) = send_json(&app, poll()).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, v) = send_json(&app, fund()).await;
    assert_eq!(s, StatusCode::OK);
    assert_ne!(v["token"].as_str(), Some("dcap1:STALE"));
    assert_eq!(fakes.signer.issued_count(), 1);
}

/// A rejected request (a wrong token) is the onramp's own misconfiguration,
/// answered `500`; a failing or unreachable signer is `502`.
#[tokio::test]
async fn fund_maps_signer_outcomes() {
    for (mode, status, code) in [
        (
            SignerMode::Unauthorized,
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
        ),
        (
            SignerMode::Internal,
            StatusCode::BAD_GATEWAY,
            ErrorCode::Upstream,
        ),
    ] {
        let (state, fakes) = app_state_with_options(FakeOptions::default()).await;
        fakes.signer.set_mode(mode);
        let app = onramp::http::router(state);
        let (s, v) = send_json(&app, fund()).await;
        assert_eq!(s, status, "{mode:?}");
        assert_eq!(error_code(&v), code, "{mode:?}");
        let (s, _) = send_json(&app, poll()).await;
        assert_eq!(s, StatusCode::NO_CONTENT, "nothing held after {mode:?}");
    }

    let (mut state, _) = app_state_with_options(FakeOptions::default()).await;
    state.signer =
        onramp::signer::SignerClient::new("http://127.0.0.1:1", "t".into(), reqwest::Client::new());
    let app = onramp::http::router(state);
    let (s, v) = send_json(&app, fund()).await;
    assert_eq!(s, StatusCode::BAD_GATEWAY);
    assert_eq!(error_code(&v), ErrorCode::Upstream);
}

#[tokio::test]
async fn fund_asks_the_signer_for_the_configured_terms() {
    let mut config = test_config();
    config.spending_cap = MicroUsdc(1_000_000);
    config.ttl_secs = 3_600;
    let (state, fakes) = app_state_with_options(FakeOptions {
        config,
        ..FakeOptions::default()
    })
    .await;
    let app = onramp::http::router(state);
    let before = SystemClock.now_unix();
    let (s, v) = send_json(&app, fund()).await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(
        fakes.signer.last_request().unwrap(),
        IssueRequest {
            signer: client(),
            spending_cap: MicroUsdc(1_000_000),
            ttl_secs: 3_600,
        }
    );
    let expiry = v["expiry"].as_u64().unwrap();
    assert!(
        (before + 3_600..before + 3_700).contains(&expiry),
        "{expiry}"
    );
}

#[tokio::test]
async fn the_profile_is_not_served_separately() {
    let app = onramp::http::router(app_state_with_fakes().await);
    let (s, _) = send(&app, get("/v1/profile")).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

async fn installer(path: &str) -> String {
    let app = onramp::http::router(app_state_with_fakes().await);
    let (s, body) = send(&app, get(path)).await;
    assert_eq!(s, StatusCode::OK);
    let body = String::from_utf8(body).unwrap();
    assert!(!body.contains("{{"), "no placeholder should remain");
    body
}

/// The values each installer carries (`test_config` and the signer's
/// `test_info`): this onramp, the pinned decdn release, and the download
/// profile.
fn expected() -> [(&'static str, String); 11] {
    let info = test_info();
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
        ("POOL_CHAIN_ID", info.chain_id.to_string()),
        ("POOL_RPC_URL", "https://rpc.example".into()),
        ("PAYMENT_POOL", info.payment_pool.to_string()),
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
async fn decdn_sh_is_rendered_with_the_signers_chain_and_pool() {
    let body = installer("/decdn.sh").await;
    assert!(body.starts_with("#!/bin/sh"));
    for (name, value) in expected() {
        let line = format!("{name}=\"{value}\"");
        assert!(body.lines().any(|l| l == line), "{line}");
    }
}

#[tokio::test]
async fn decdn_ps1_is_rendered_with_the_signers_chain_and_pool() {
    let body = installer("/decdn.ps1").await;
    assert!(body.contains("-pc-windows-msvc"));
    for (name, value) in expected() {
        let line = format!("${} = '{value}'", ps1_name(name));
        assert!(body.lines().any(|l| l.trim() == line), "{line}");
    }
}

fn from_peer(mut req: Request<Body>, ip: &str) -> Request<Body> {
    let addr: SocketAddr = format!("{ip}:40000").parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    req
}

#[tokio::test]
async fn fund_and_poll_are_rate_limited_per_client_address() {
    let mut config = test_config();
    config.fund_rate_per_min = 1;
    config.poll_rate_per_min = 2;
    let (state, fakes) = app_state_with_options(FakeOptions {
        config,
        ..FakeOptions::default()
    })
    .await;
    let app = onramp::http::router(state);

    assert_eq!(
        send(&app, from_peer(fund(), "203.0.113.1")).await.0,
        StatusCode::OK
    );
    let (s, v) = send_json(&app, from_peer(fund(), "203.0.113.1")).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(error_code(&v), ErrorCode::RateLimited);
    assert_eq!(
        send(&app, from_peer(fund(), "203.0.113.2")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        fakes.siteverify.last_ip(),
        Some("203.0.113.2".parse().unwrap()),
        "the gate sees the client's address"
    );

    for _ in 0..2 {
        assert_eq!(
            send(&app, from_peer(poll(), "203.0.113.1")).await.0,
            StatusCode::OK
        );
    }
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
    let (state, fakes) = app_state_with_options(FakeOptions {
        config,
        ..FakeOptions::default()
    })
    .await;
    let app = onramp::http::router(state);

    // The proxy appends the real peer; whatever the client put before it is
    // ignored, so a spoofed left-hand address neither names the client nor
    // buys it a fresh rate-limit budget.
    for spoofed in ["192.0.2.1", "192.0.2.2"] {
        let mut req = from_peer(fund(), "10.0.0.1");
        req.headers_mut().insert(
            "x-forwarded-for",
            format!("{spoofed}, 198.51.100.9").parse().unwrap(),
        );
        let status = send(&app, req).await.0;
        if spoofed == "192.0.2.1" {
            assert_eq!(status, StatusCode::OK);
            assert_eq!(
                fakes.siteverify.last_ip(),
                Some("198.51.100.9".parse().unwrap())
            );
        } else {
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        }
    }

    // Without the header, the TCP peer is the client: still limited.
    assert_eq!(
        send(&app, from_peer(fund(), "10.0.0.7")).await.0,
        StatusCode::OK
    );
    assert_eq!(
        send(&app, from_peer(fund(), "10.0.0.7")).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
}
