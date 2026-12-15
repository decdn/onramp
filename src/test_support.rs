//! Fakes for the onramp's tests: a payment-chain JSON-RPC endpoint
//! ([`FakeRpc`]), an ALTCHA solver ([`solve`], [`pass_gate`]), and a ready
//! [`AppState`] over a fixed issuer key, built the way production builds it.
//! Compiled for this crate's unit tests and, behind the `test-support`
//! feature, for its integration tests.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use alloy_primitives::{Address, B256};
use alloy_signer_local::PrivateKeySigner;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::{Value, json};

use crate::api::{MicroUsdc, routes};
use crate::config::{AltchaConfig, OnrampConfig, ReleasePin};
use crate::gate::{Challenge, DEFAULT_WIDGET_URL, Payload, Solution, derive};
use crate::net::ClientIpSource;
use crate::state::{self, AppState};

/// The governance chain id of [`test_config`]: distinct from
/// [`TEST_POOL_CHAIN_ID`], so a test sees which chain each value names.
pub const TEST_GOVERNANCE_CHAIN_ID: u64 = 11_155_111;

/// The payment chain id every [`FakeRpc`] reports.
pub const TEST_POOL_CHAIN_ID: u64 = 421_614;

/// The `PaymentPool` of [`test_config`].
pub const TEST_PAYMENT_POOL: Address = Address::repeat_byte(0x22);

/// The pool of [`test_config`].
pub const TEST_POOL_ID: B256 = B256::repeat_byte(0x44);

/// The issuer key the test states sign with.
pub fn test_issuer_key() -> PrivateKeySigner {
    PrivateKeySigner::from_bytes(&B256::repeat_byte(0x11)).unwrap()
}

/// A valid [`OnrampConfig`] with no rate limits and the cheapest ALTCHA. Its
/// pool RPC URL names no server: [`app_state_with_options`] points it at its
/// [`FakeRpc`]. Its keystore names no file: the test states take
/// [`test_issuer_key`] directly.
///
/// Also installs the process-wide rustls provider, so a test that builds a
/// `reqwest::Client` after taking its config needs no call of its own.
pub fn test_config() -> OnrampConfig {
    crate::tls::install_crypto_provider();
    OnrampConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: "https://up.example.org".into(),
        pool_id: TEST_POOL_ID,
        payment_pool: TEST_PAYMENT_POOL,
        issuer_keystore: "/nonexistent/keystore.json".into(),
        issuer_password: "pw".into(),
        governance_rpc_url: "https://governance-rpc.example".into(),
        governance_chain_id: TEST_GOVERNANCE_CHAIN_ID,
        pool_rpc_url: "http://127.0.0.1:1".into(),
        capacity_bond: Address::repeat_byte(0x33),
        spending_cap: MicroUsdc(5_000_000),
        ttl_secs: 172_800,
        brand_name: "deCDN".into(),
        gate_template: None,
        altcha: AltchaConfig {
            cost: 1,
            widget_url: DEFAULT_WIDGET_URL.into(),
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

/// How a [`FakeRpc`] answers `issuerValidUntil`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RpcMode {
    /// `type(uint64).max`: the key is an active issuer.
    Issuer = 0,
    /// `0`: the key was never named.
    NotIssuer = 1,
    /// A JSON-RPC error, as for a reverted call.
    Error = 2,
    /// `0x`: no contract at the address.
    Empty = 3,
    /// A finite time far ahead: the key is revoked and inside its dispute
    /// window, so `isIssuer` still reads `true`.
    Revoked = 4,
}

/// A payment-chain JSON-RPC endpoint, in memory: `eth_chainId` reports
/// [`TEST_POOL_CHAIN_ID`], and `eth_call` answers `issuerValidUntil` as its
/// mode says. It records the last `eth_call` it was sent.
#[derive(Debug)]
pub struct FakeRpc {
    mode: AtomicU8,
    called: AtomicBool,
    last_call: std::sync::Mutex<Option<Value>>,
}

impl FakeRpc {
    /// Start a fake answering as `mode`; returns it and its URL.
    pub async fn start(mode: RpcMode) -> (Arc<Self>, String) {
        let rpc = Arc::new(Self {
            mode: AtomicU8::new(mode as u8),
            called: AtomicBool::new(false),
            last_call: std::sync::Mutex::new(None),
        });
        let app = Router::new()
            .route("/", post(fake_rpc))
            .with_state(rpc.clone());
        let url = serve(app).await;
        (rpc, url)
    }

    /// The params of the last `eth_call`, if any.
    pub fn last_call(&self) -> Option<Value> {
        self.last_call.lock().unwrap().clone()
    }

    /// Whether any request reached the fake.
    pub fn called(&self) -> bool {
        self.called.load(Ordering::SeqCst)
    }

    /// Answer as `mode` from now on.
    pub fn set_mode(&self, mode: RpcMode) {
        self.mode.store(mode as u8, Ordering::SeqCst);
    }

    fn mode(&self) -> RpcMode {
        match self.mode.load(Ordering::SeqCst) {
            0 => RpcMode::Issuer,
            1 => RpcMode::NotIssuer,
            2 => RpcMode::Error,
            4 => RpcMode::Revoked,
            _ => RpcMode::Empty,
        }
    }
}

async fn fake_rpc(State(rpc): State<Arc<FakeRpc>>, Json(req): Json<Value>) -> Response {
    rpc.called.store(true, Ordering::SeqCst);
    let id = req["id"].clone();
    let result = match req["method"].as_str() {
        Some("eth_chainId") => json!(format!("{TEST_POOL_CHAIN_ID:#x}")),
        Some("eth_call") => {
            *rpc.last_call.lock().unwrap() = Some(req["params"].clone());
            match rpc.mode() {
                RpcMode::Issuer => json!(format!("0x{:064x}", u64::MAX)),
                RpcMode::NotIssuer => json!(format!("0x{:064x}", 0)),
                RpcMode::Revoked => json!(format!("0x{:064x}", 4_102_444_800_u64)),
                RpcMode::Empty => json!("0x"),
                RpcMode::Error => {
                    return Json(json!({
                        "jsonrpc": "2.0", "id": id,
                        "error": { "code": 3, "message": "execution reverted" },
                    }))
                    .into_response();
                }
            }
        }
        _ => {
            return Json(json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": "method not found" },
            }))
            .into_response();
        }
    };
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

/// Solve `challenge` as the widget does, and return the proof the gate page
/// posts: the base64 of the payload's JSON.
pub fn solve(challenge: &Challenge) -> String {
    let p = &challenge.parameters;
    let nonce = hex::decode(&p.nonce).unwrap();
    let salt = hex::decode(&p.salt).unwrap();
    let prefix = hex::decode(&p.key_prefix).unwrap();
    let counter = (0..=u32::MAX)
        .find(|&c| derive(&nonce, c, &salt, p.cost).starts_with(&prefix))
        .unwrap();
    proof(challenge, counter)
}

/// The proof for `challenge` claiming `counter`, whether or not it solves it.
pub fn proof(challenge: &Challenge, counter: u32) -> String {
    let p = &challenge.parameters;
    let derived = derive(
        &hex::decode(&p.nonce).unwrap(),
        counter,
        &hex::decode(&p.salt).unwrap(),
        p.cost,
    );
    let payload = Payload {
        challenge: challenge.clone(),
        solution: Solution {
            counter,
            derived_key: hex::encode(derived),
        },
    };
    STANDARD.encode(serde_json::to_vec(&payload).unwrap())
}

/// Pass the gate of the onramp at `onramp` for `client` over HTTP, as the
/// gate page does: fetch a challenge, solve it, and post the proof. Returns
/// the `POST /v1/fund` response.
pub async fn pass_gate(onramp: &str, client: &str) -> reqwest::Response {
    let http = reqwest::Client::new();
    let challenge: Challenge = http
        .get(format!("{onramp}{}?client={client}", routes::ALTCHA))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    http.post(format!("{onramp}{}", routes::FUND))
        .json(&json!({ "client": client, "proof": solve(&challenge) }))
        .send()
        .await
        .unwrap()
}

/// A proof that passes `state`'s gate for `client` once.
pub fn proof_for(state: &AppState, client: Address) -> String {
    solve(
        &state
            .gate
            .challenge(client, state.clock.now_unix())
            .unwrap(),
    )
}

/// How [`app_state_with_options`] sets up its fake.
#[derive(Debug)]
pub struct FakeOptions {
    /// How the [`FakeRpc`] answers `issuerValidUntil`.
    pub rpc: RpcMode,
    /// The configuration the state is built from; its pool RPC URL is
    /// replaced with the fake's.
    pub config: OnrampConfig,
}

impl Default for FakeOptions {
    fn default() -> Self {
        Self {
            rpc: RpcMode::Issuer,
            config: test_config(),
        }
    }
}

/// An `AppState` over a [`FakeRpc`] and [`test_issuer_key`], built the way
/// production builds it after decrypting the key (`state::with_key`).
pub async fn app_state_with_options(opts: FakeOptions) -> (AppState, Arc<FakeRpc>) {
    let mut config = opts.config;
    let (rpc, url) = FakeRpc::start(opts.rpc).await;
    config.pool_rpc_url = url;
    let state = state::with_key(&config, test_issuer_key(), reqwest::Client::new())
        .await
        .unwrap();
    (state, rpc)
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
