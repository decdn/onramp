use std::time::Duration;

use serde_json::json;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

const SIGNER: Address = Address::repeat_byte(0xaa);

fn client(base: &str) -> SignerClient {
    SignerClient::new(
        base,
        "tok".into(),
        crate::tls::install_crypto_provider_and_client(),
    )
}

fn request() -> IssueRequest {
    IssueRequest {
        signer: SIGNER,
        spending_cap: MicroUsdc(1_000_000),
        ttl_secs: 3_600,
    }
}

async fn mock_issue(status: u16, body: serde_json::Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(routes::CAPABILITIES))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn issue_sends_the_bearer_and_both_terms_and_parses_the_response() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(routes::CAPABILITIES))
        .and(header("authorization", "Bearer tok"))
        .and(body_json(json!({
            "signer": SIGNER,
            "spending_cap": 1_000_000,
            "ttl_secs": 3_600,
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "token": "dcap1:X", "spending_cap": 1_000_000, "expiry": 99
        })))
        .mount(&server)
        .await;
    let resp = client(&server.uri()).issue(&request()).await.unwrap();
    assert_eq!(
        resp,
        IssuedCapability {
            token: "dcap1:X".into(),
            spending_cap: MicroUsdc(1_000_000),
            expiry: 99,
        }
    );
}

#[tokio::test]
async fn a_trailing_slash_in_the_base_url_is_tolerated() {
    let server = mock_issue(
        200,
        json!({"token": "dcap1:X", "spending_cap": 1, "expiry": 2}),
    )
    .await;
    let base = format!("{}/", server.uri());
    assert!(client(&base).issue(&request()).await.is_ok());
}

#[test]
fn debug_leaves_the_token_out() {
    let shown = format!("{:?}", client("http://d"));
    assert!(!shown.contains("tok\""), "{shown}");
    assert!(shown.contains("<redacted>"));
}

#[tokio::test]
async fn client_errors_are_rejections() {
    for (status, code) in [
        (400, ErrorCode::BadRequest),
        (400, ErrorCode::Zero),
        (401, ErrorCode::Unauthorized),
    ] {
        let server = mock_issue(status, json!({"error": code})).await;
        let err = client(&server.uri()).issue(&request()).await.unwrap_err();
        assert!(
            matches!(err, SignerError::Rejected { status: s, code: c } if s == status && c == code),
            "{err}"
        );
    }
}

#[tokio::test]
async fn server_errors_and_refused_connections_are_unavailable() {
    let server = mock_issue(500, json!({"error": "internal"})).await;
    let err = client(&server.uri()).issue(&request()).await.unwrap_err();
    assert!(matches!(err, SignerError::Unavailable(_)));

    let err = client("http://127.0.0.1:1")
        .issue(&request())
        .await
        .unwrap_err();
    assert!(matches!(err, SignerError::Unavailable(_)));
}

#[tokio::test]
async fn a_hung_signer_times_out_as_unavailable() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(5)))
        .mount(&server)
        .await;
    crate::tls::install_crypto_provider();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_millis(200))
        .build()
        .unwrap();
    let c = SignerClient::new(&server.uri(), "tok".into(), http);
    let err = c.issue(&request()).await.unwrap_err();
    assert!(matches!(err, SignerError::Unavailable(_)));
}

#[tokio::test]
async fn info_parses() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(routes::INFO))
        .and(header("authorization", "Bearer tok"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "chain_id": 421_614,
            "payment_pool": Address::repeat_byte(0x22),
        })))
        .mount(&server)
        .await;
    assert_eq!(
        client(&server.uri()).info().await.unwrap(),
        Info {
            chain_id: 421_614,
            payment_pool: Address::repeat_byte(0x22),
        }
    );
}
