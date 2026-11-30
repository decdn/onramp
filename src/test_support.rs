//! Fakes for the onramp's tests: a signer ([`FakeSigner`]) serving the
//! `decdn sponsor` HTTP API, a Turnstile siteverify ([`FakeSiteverify`]), and
//! a ready [`AppState`] over both, built the way production builds it.
//! Compiled for this crate's unit tests and, behind the `test-support`
//! feature, for its integration tests.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use alloy_primitives::Address;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use serde::Serialize;

use crate::api::{ErrorCode, Health, MicroUsdc};
use crate::config::{OnrampConfig, ReleasePin, TurnstileConfig};
use crate::gate::TURNSTILE_ACTION;
use crate::net::ClientIpSource;
use crate::signer::{Info, IssueRequest, IssuedCapability, routes};
use crate::state::{self, AppState};
use crate::time::{Clock, SystemClock};

/// The governance chain id of [`test_config`]: distinct from the pool chain
/// of [`test_info`], so a test sees which chain each value names.
pub const TEST_GOVERNANCE_CHAIN_ID: u64 = 11_155_111;

/// The bearer token every [`FakeSigner`] expects, and [`test_config`] sends.
pub const TEST_SIGNER_TOKEN: &str = "0123456789abcdef0123456789abcdef";

/// The [`Info`] every [`FakeSigner`] reports.
pub const fn test_info() -> Info {
    Info {
        chain_id: 421_614,
        payment_pool: Address::repeat_byte(0x22),
    }
}

/// A valid [`OnrampConfig`] with no rate limits. Its signer URL and
/// siteverify URL name no server: [`app_state_with_options`] points them at
/// its fakes.
///
/// Also installs the process-wide rustls provider, so a test that builds a
/// `reqwest::Client` after taking its config needs no call of its own.
pub fn test_config() -> OnrampConfig {
    crate::tls::install_crypto_provider();
    OnrampConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: "https://up.example.org".into(),
        signer_url: "http://127.0.0.1:1".into(),
        signer_token: TEST_SIGNER_TOKEN.into(),
        governance_rpc_url: "https://governance-rpc.example".into(),
        governance_chain_id: TEST_GOVERNANCE_CHAIN_ID,
        pool_rpc_url: "https://rpc.example".into(),
        capacity_bond: Address::repeat_byte(0x33),
        spending_cap: MicroUsdc(5_000_000),
        ttl_secs: 172_800,
        brand_name: "deCDN".into(),
        gate_template: None,
        turnstile: TurnstileConfig {
            secret: "secret".into(),
            sitekey: "TEST_SITEKEY".into(),
            expected_hostname: "up.example.org".into(),
            siteverify_url: "http://127.0.0.1:1/siteverify".into(),
        },
        client_ip: ClientIpSource::Peer,
        fund_rate_per_min: 0,
        poll_rate_per_min: 0,
        releases_base: "https://github.com/decdn".into(),
        decdn_release: ReleasePin {
            tag: "v0.4.0".into(),
            version: "0.4.0".into(),
            sums_sha256: "ab".repeat(32),
        },
    }
}

/// Serve `app` on an ephemeral localhost port; returns its base URL.
pub async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    url
}

/// How a [`FakeSigner`] answers `POST /v1/capabilities`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignerMode {
    /// Sign a fresh `dcap1:FAKE<n>` token with the requested terms.
    Issue,
    /// `401 unauthorized`, as for a wrong token.
    Unauthorized,
    /// `500 internal`, as for a failed signing or chain call.
    Internal,
}

/// The `decdn sponsor` signer API over HTTP, in memory. It checks the bearer
/// token and the request body as the real signer does (`401 unauthorized`,
/// `400 bad_request`, `400 zero`), and signs `dcap1:FAKE<n>` tokens carrying
/// the requested terms.
#[derive(Debug)]
pub struct FakeSigner {
    mode: Mutex<SignerMode>,
    issued: AtomicUsize,
    last_request: Mutex<Option<IssueRequest>>,
}

impl FakeSigner {
    /// Start a fake signer answering as `mode`; returns it and its base URL.
    pub async fn start(mode: SignerMode) -> (Arc<Self>, String) {
        let signer = Arc::new(Self {
            mode: Mutex::new(mode),
            issued: AtomicUsize::new(0),
            last_request: Mutex::new(None),
        });
        let app = Router::new()
            .route(routes::CAPABILITIES, post(fake_issue))
            .route(routes::INFO, get(fake_info))
            .route("/healthz", get(|| async { Json(Health { ok: true }) }))
            .route("/metrics", get(|| async { "" }))
            .with_state(signer.clone());
        let url = serve(app).await;
        (signer, url)
    }

    /// Answer every later request as `mode`.
    pub fn set_mode(&self, mode: SignerMode) {
        *self.mode.lock().unwrap() = mode;
    }

    /// Tokens signed so far.
    pub fn issued_count(&self) -> usize {
        self.issued.load(Ordering::SeqCst)
    }

    /// The last well-formed `POST /v1/capabilities` body, if any.
    pub fn last_request(&self) -> Option<IssueRequest> {
        self.last_request.lock().unwrap().clone()
    }
}

fn authorized(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        == Some(format!("Bearer {TEST_SIGNER_TOKEN}").as_str())
}

async fn fake_issue(
    State(signer): State<Arc<FakeSigner>>,
    headers: HeaderMap,
    body: Result<Json<IssueRequest>, JsonRejection>,
) -> Response {
    let mode = *signer.mode.lock().unwrap();
    if mode == SignerMode::Unauthorized || !authorized(&headers) {
        return ErrorCode::Unauthorized.into_response();
    }
    let Ok(Json(req)) = body else {
        return ErrorCode::BadRequest.into_response();
    };
    if req.spending_cap.0 == 0 || req.ttl_secs == 0 {
        return ErrorCode::Zero.into_response();
    }
    *signer.last_request.lock().unwrap() = Some(req.clone());
    if mode == SignerMode::Internal {
        return ErrorCode::Internal.into_response();
    }
    let n = signer.issued.fetch_add(1, Ordering::SeqCst) + 1;
    Json(IssuedCapability {
        token: format!("dcap1:FAKE{n}"),
        spending_cap: req.spending_cap,
        expiry: SystemClock.now_unix() + req.ttl_secs,
    })
    .into_response()
}

async fn fake_info(headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return ErrorCode::Unauthorized.into_response();
    }
    Json(test_info()).into_response()
}

/// Cloudflare's siteverify, in memory. A passing fake accepts a token as
/// minted on the page for the key it names: it reports the token itself as
/// the widget's cdata, so a test passes the gate for `client` by posting
/// `client`'s address as the proof. A refusing fake answers every token
/// `invalid-input-response`.
#[derive(Debug)]
pub struct FakeSiteverify {
    pass: AtomicBool,
    hostname: String,
    last_ip: Mutex<Option<IpAddr>>,
}

#[derive(Serialize)]
struct SiteVerifyAnswer {
    success: bool,
    hostname: String,
    action: &'static str,
    cdata: String,
    #[serde(rename = "error-codes")]
    error_codes: Vec<&'static str>,
}

impl FakeSiteverify {
    /// Start a fake that passes (`pass`) or refuses every token, reporting
    /// `hostname` for the ones it passes; returns it and its siteverify URL.
    pub async fn start(pass: bool, hostname: &str) -> (Arc<Self>, String) {
        let fake = Arc::new(Self {
            pass: AtomicBool::new(pass),
            hostname: hostname.to_owned(),
            last_ip: Mutex::new(None),
        });
        let app = Router::new()
            .route("/siteverify", post(fake_siteverify))
            .with_state(fake.clone());
        let url = format!("{}/siteverify", serve(app).await);
        (fake, url)
    }

    /// The `remoteip` of the last siteverify call, if it carried one.
    pub fn last_ip(&self) -> Option<IpAddr> {
        *self.last_ip.lock().unwrap()
    }
}

async fn fake_siteverify(
    State(fake): State<Arc<FakeSiteverify>>,
    Form(form): Form<HashMap<String, String>>,
) -> Json<SiteVerifyAnswer> {
    *fake.last_ip.lock().unwrap() = form.get("remoteip").and_then(|ip| ip.parse().ok());
    let pass = fake.pass.load(Ordering::SeqCst);
    Json(SiteVerifyAnswer {
        success: pass,
        hostname: fake.hostname.clone(),
        action: TURNSTILE_ACTION,
        cdata: form.get("response").cloned().unwrap_or_default(),
        error_codes: if pass {
            vec![]
        } else {
            vec!["invalid-input-response"]
        },
    })
}

/// How [`app_state_with_options`] sets up its fakes.
#[derive(Debug)]
pub struct FakeOptions {
    /// Whether the [`FakeSiteverify`] passes every token.
    pub gate_passes: bool,
    /// How the [`FakeSigner`] answers `POST /v1/capabilities`.
    pub signer: SignerMode,
    /// The configuration the state is built from; its signer and siteverify
    /// URLs are replaced with the fakes'.
    pub config: OnrampConfig,
}

impl Default for FakeOptions {
    fn default() -> Self {
        Self {
            gate_passes: true,
            signer: SignerMode::Issue,
            config: test_config(),
        }
    }
}

/// The fakes behind an [`AppState`], for tests to inspect.
#[derive(Debug)]
pub struct Fakes {
    /// The fake signer.
    pub signer: Arc<FakeSigner>,
    /// The fake siteverify behind the gate.
    pub siteverify: Arc<FakeSiteverify>,
}

/// An `AppState` over a fake signer and siteverify, built the way
/// production builds it (`state::build`).
pub async fn app_state_with_options(opts: FakeOptions) -> (AppState, Fakes) {
    let mut config = opts.config;
    let (signer, signer_url) = FakeSigner::start(opts.signer).await;
    let (siteverify, siteverify_url) =
        FakeSiteverify::start(opts.gate_passes, &config.turnstile.expected_hostname).await;
    config.signer_url = signer_url;
    config.turnstile.siteverify_url = siteverify_url;
    let state = state::build(&config, reqwest::Client::new()).await.unwrap();
    (state, Fakes { signer, siteverify })
}

/// An [`AppState`] over the default [`FakeOptions`].
pub async fn app_state_with_fakes() -> AppState {
    app_state_with_options(FakeOptions::default()).await.0
}

/// A stub `decdn` for running the installers, configured by environment
/// variables. `key-gen --output-dir <dir> ...` writes `<dir>/keystore.json`
/// and prints a fresh address (`0x00..01`, then `0x00..02`, counted in
/// `$STUB_DIR/keys`). Anything else appends its arguments as one line to
/// `$STUB_DIR/calls` and exits with `$STUB_EXIT` (default 0).
#[cfg(unix)]
pub const STUB_DECDN: &str = r#"#!/bin/sh
case "$1" in
  key-gen)
    n=$(($(cat "$STUB_DIR/keys" 2>/dev/null || echo 0) + 1))
    echo "$n" >"$STUB_DIR/keys"
    echo '{}' >"$3/keystore.json"
    echo "node id: stub"
    printf 'eth address: 0x%040x\n' "$n"
    ;;
  *)
    echo "$@" >>"$STUB_DIR/calls"
    exit "${STUB_EXIT:-0}"
    ;;
esac
"#;

/// Every target `decdn.sh` can pick, so a published release serves any host.
#[cfg(unix)]
const SH_TARGETS: [&str; 4] = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
];

/// The SHA-256 of `path` as lowercase hex, from `sha256sum` or `shasum`.
#[cfg(unix)]
pub fn sha256_file(path: &std::path::Path) -> String {
    use std::process::Command;
    let run = |cmd: &str, args: &[&str]| Command::new(cmd).args(args).arg(path).output().ok();
    let out = run("sha256sum", &[])
        .filter(|o| o.status.success())
        .or_else(|| run("shasum", &["-a", "256"]))
        .expect("sha256sum or shasum");
    String::from_utf8(out.stdout).unwrap()[..64].to_owned()
}

/// Publish `<root>/<repo>/releases/download/<tag>/` the way a GitHub Release
/// lays it out for `decdn.sh`: one `<bin>-<version>-<target>.tar.gz` per
/// target holding `bin` with `contents`, and a `SHA256SUMS`. Returns the
/// `SHA256SUMS` digest to pin.
#[cfg(unix)]
pub fn publish_release(
    root: &std::path::Path,
    repo: &str,
    bin: &str,
    tag: &str,
    version: &str,
    contents: &str,
) -> String {
    use std::fmt::Write as _;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let dir = root.join(repo).join("releases/download").join(tag);
    let stage = root.join(format!("stage-{bin}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&stage).unwrap();
    let stub = stage.join(bin);
    std::fs::write(&stub, contents).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

    let mut sums = String::new();
    for target in SH_TARGETS {
        let archive = format!("{bin}-{version}-{target}.tar.gz");
        let status = Command::new("tar")
            .arg("-czf")
            .arg(dir.join(&archive))
            .arg("-C")
            .arg(&stage)
            .arg(bin)
            .status()
            .unwrap();
        assert!(status.success(), "tar {archive}");
        writeln!(sums, "{}  {archive}", sha256_file(&dir.join(&archive))).unwrap();
    }
    let sums_path = dir.join("SHA256SUMS");
    std::fs::write(&sums_path, sums).unwrap();
    sha256_file(&sums_path)
}
