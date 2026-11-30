//! Configuration: [`Args`], the `ONRAMP_*` environment variables and flags,
//! checked and resolved into [`OnrampConfig`] at startup.

use std::net::SocketAddr;
use std::path::PathBuf;

use alloy_primitives::Address;
use axum::http::HeaderName;
use clap::{ArgGroup, Parser};

use crate::api::MicroUsdc;
use crate::gate::SITEVERIFY;
use crate::net::ClientIpSource;
use crate::secret::Secret;

/// Tag prefix of the `decdn/decdn` release the installers download from:
/// it releases its whole workspace under one version, tagged
/// `vMAJOR.MINOR.PATCH`.
pub const RELEASE_TAG_PREFIX: &str = "v";

/// Default cap per capability: $5.
pub const DEFAULT_SPENDING_CAP: MicroUsdc = MicroUsdc(5_000_000);

/// Default lifetime per capability: 48 hours.
pub const DEFAULT_TTL_SECS: u64 = 48 * 60 * 60;

/// A GitHub Release the installers download binaries from, pinned by its tag
/// and by the SHA-256 of its `SHA256SUMS` file. The installer checks the
/// downloaded `SHA256SUMS` against `sums_sha256`, then each archive against
/// `SHA256SUMS`, so a release asset replaced after pinning is rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasePin {
    /// The release tag: `v`, then `MAJOR.MINOR.PATCH`, optionally with a
    /// `-pre.release` suffix.
    pub tag: String,
    /// The version in `tag`, which names the release's archives
    /// (`<binary>-<version>-<target>`).
    pub version: String,
    /// 64 lowercase hex characters.
    pub sums_sha256: String,
}

/// The oldest decdn release the installers work with. They run `decdn get`
/// without `-o` so that it picks the destination and keeps its overwrite and
/// hidden-path guards, which an explicit `-o` turns off. v0.3.0 is the oldest
/// `decdn get` that both picks the destination without `-o` and refuses a
/// hidden (`.`-prefixed) path on such a pull (GHSA-rff9-95mx-xpw9). v0.4.0 is
/// the oldest `decdn get` that verifies node answers under the `CapacityBond`
/// EIP-712 domain. An older one verifies them under the `SlashJudge` domain and
/// needs `--slash-judge-address`, which the installers do not pass.
pub const MIN_DECDN_RELEASE: (u64, u64, u64) = (0, 4, 0);

impl ReleasePin {
    /// All three values are interpolated into the POSIX and PowerShell
    /// installer scripts, so they are held to a strict shape rather than
    /// escaped.
    ///
    /// # Errors
    ///
    /// Returns an error if `tag` is not [`RELEASE_TAG_PREFIX`] followed by a
    /// semver version, if that version is below [`MIN_DECDN_RELEASE`] (a
    /// pre-release of it counts as below), or if `sums_sha256` is not 64
    /// lowercase hex characters.
    pub fn new(tag: &str, sums_sha256: &str) -> anyhow::Result<Self> {
        let version = tag
            .strip_prefix(RELEASE_TAG_PREFIX)
            .filter(|v| is_semver(v))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "release tag {tag:?} is not {RELEASE_TAG_PREFIX}MAJOR.MINOR.PATCH[-pre]"
                )
            })?;
        let (min_major, min_minor, min_patch) = MIN_DECDN_RELEASE;
        anyhow::ensure!(
            at_least(version, MIN_DECDN_RELEASE),
            "release tag {tag:?} is below {RELEASE_TAG_PREFIX}{min_major}.{min_minor}.{min_patch}, \
             the oldest decdn whose `get` picks the destination and refuses hidden paths \
             when the installers pass no `-o`, and verifies node answers under the \
             `CapacityBond` EIP-712 domain (an older `get` needs `--slash-judge-address`, \
             which the installers do not pass)"
        );
        anyhow::ensure!(
            sums_sha256.len() == 64
                && sums_sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "SHA256SUMS digest {sums_sha256:?} is not 64 lowercase hex characters"
        );
        Ok(Self {
            tag: tag.to_owned(),
            version: version.to_owned(),
            sums_sha256: sums_sha256.to_owned(),
        })
    }
}

/// Whether the semver `version` (checked by [`is_semver`]) is `min` or later.
/// A pre-release of `min` sorts before it, as semver orders them.
fn at_least(version: &str, min: (u64, u64, u64)) -> bool {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let mut parts = core.split('.').map(|p| p.parse::<u64>().ok());
    let (Some(Some(major)), Some(Some(minor)), Some(Some(patch))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    match (major, minor, patch).cmp(&min) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Equal => pre.is_none(),
        std::cmp::Ordering::Less => false,
    }
}

fn is_semver(version: &str) -> bool {
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (version, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && pre.is_none_or(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        })
}

/// onramp: the public onramp in front of a `decdn sponsor` signer. Serves
/// the installers, the gate page, and the API the installers poll.
#[derive(Debug, Parser)]
#[command(name = "onramp", version)]
#[command(group(ArgGroup::new("signer_token_src").required(true).args(["signer_token", "signer_token_file"])))]
#[command(group(ArgGroup::new("turnstile_secret_src").required(true).args(["turnstile_secret", "turnstile_secret_file"])))]
pub struct Args {
    /// Address the HTTP server listens on.
    #[arg(long, env = "ONRAMP_BIND", default_value = "127.0.0.1:8080")]
    pub bind: SocketAddr,
    /// This onramp's public base URL, as users reach it; baked into the
    /// installers and the gate links.
    #[arg(long, env = "ONRAMP_PUBLIC_URL")]
    pub public_url: String,

    /// Base URL of the `decdn sponsor` signer.
    #[arg(
        long,
        env = "ONRAMP_SIGNER_URL",
        default_value = "http://127.0.0.1:8090"
    )]
    pub signer_url: String,
    /// The signer's bearer token.
    #[arg(long, env = "ONRAMP_SIGNER_TOKEN", hide_env_values = true)]
    pub signer_token: Option<String>,
    /// File holding the signer token, instead of `--signer-token`.
    #[arg(long, env = "ONRAMP_SIGNER_TOKEN_FILE")]
    pub signer_token_file: Option<PathBuf>,

    /// Public JSON-RPC endpoint end users' `decdn` reads the governance
    /// chain through: the chain of the `CapacityBond`.
    #[arg(long, env = "ONRAMP_GOVERNANCE_RPC_URL")]
    pub governance_rpc_url: String,
    /// EIP-155 id of the governance chain.
    #[arg(long, env = "ONRAMP_GOVERNANCE_CHAIN_ID")]
    pub governance_chain_id: u64,
    /// Public JSON-RPC endpoint end users' `decdn` reads and pays the
    /// payment pool through: the chain of the signer's `PaymentPool`.
    #[arg(long, env = "ONRAMP_POOL_RPC_URL")]
    pub pool_rpc_url: String,
    /// `CapacityBond` contract address on the governance chain, for node
    /// discovery and the domain node signatures verify under.
    #[arg(long, env = "ONRAMP_CAPACITY_BOND_ADDR")]
    pub capacity_bond: Address,

    /// Cap of each capability, in micro-USDC (1000000 is $1).
    #[arg(long, env = "ONRAMP_SPENDING_CAP_MICRO_USDC", default_value_t = DEFAULT_SPENDING_CAP)]
    pub spending_cap: MicroUsdc,
    /// Lifetime of each capability, in seconds.
    #[arg(long, env = "ONRAMP_TTL_SECS", default_value_t = DEFAULT_TTL_SECS)]
    pub ttl_secs: u64,

    /// Name shown on the gate page.
    #[arg(long, env = "ONRAMP_BRAND_NAME", default_value = "deCDN")]
    pub brand_name: String,
    /// HTML file to serve as the gate page instead of the built-in one; see
    /// `assets/turnstile.html` for the placeholders it may use.
    #[arg(long, env = "ONRAMP_GATE_TEMPLATE")]
    pub gate_template: Option<PathBuf>,

    /// Cloudflare Turnstile server-side secret.
    #[arg(long, env = "ONRAMP_TURNSTILE_SECRET", hide_env_values = true)]
    pub turnstile_secret: Option<String>,
    /// File holding the Turnstile secret, instead of `--turnstile-secret`.
    #[arg(long, env = "ONRAMP_TURNSTILE_SECRET_FILE")]
    pub turnstile_secret_file: Option<PathBuf>,
    /// Cloudflare Turnstile sitekey, shown in the gate page.
    #[arg(long, env = "ONRAMP_TURNSTILE_SITEKEY")]
    pub turnstile_sitekey: String,

    /// Header the trusted reverse proxy in front of the onramp puts the
    /// client's address in (e.g. `CF-Connecting-IP`, `X-Forwarded-For`; of a
    /// list, the right-most address counts). Unset uses the TCP peer. Set it
    /// only when every request comes through exactly that one proxy.
    #[arg(long, env = "ONRAMP_CLIENT_IP_HEADER")]
    pub client_ip_header: Option<HeaderName>,
    /// `POST /v1/fund` requests allowed per client (an IPv4 address or an
    /// IPv6 /64) per minute; 0 disables the limit.
    #[arg(long, env = "ONRAMP_FUND_RATE_PER_MIN", default_value_t = 10)]
    pub fund_rate_per_min: u32,
    /// `GET /v1/capability` polls allowed per client (an IPv4 address or an
    /// IPv6 /64) per minute (the installer polls every 2 s); 0 disables the
    /// limit.
    #[arg(long, env = "ONRAMP_POLL_RATE_PER_MIN", default_value_t = 120)]
    pub poll_rate_per_min: u32,

    /// Where the installers download release binaries from:
    /// `<base>/<repo>/releases/download/<tag>/`.
    #[arg(
        long,
        env = "ONRAMP_RELEASES_BASE",
        default_value = "https://github.com/decdn"
    )]
    pub releases_base: String,
    /// `decdn/decdn` release tag the installers install `decdn` from
    /// (`vMAJOR.MINOR.PATCH[-pre]`).
    #[arg(long, env = "ONRAMP_DECDN_RELEASE")]
    pub decdn_release: String,
    /// SHA-256 of that release's `SHA256SUMS` file.
    #[arg(long, env = "ONRAMP_DECDN_SUMS_SHA256")]
    pub decdn_sums_sha256: String,
}

/// The Turnstile gate's settings.
#[derive(Debug, Clone)]
pub struct TurnstileConfig {
    /// Server-side secret for Cloudflare's siteverify call, from
    /// `ONRAMP_TURNSTILE_SECRET` or `ONRAMP_TURNSTILE_SECRET_FILE`.
    pub secret: Secret,
    /// Letters, digits, `_` and `-` only: it is interpolated into the page.
    pub sitekey: String,
    /// The host of `ONRAMP_PUBLIC_URL`: the only hostname siteverify may
    /// report for a token the gate accepts.
    pub expected_hostname: String,
    /// The siteverify endpoint: Cloudflare's ([`SITEVERIFY`]), or a fake in
    /// tests.
    pub siteverify_url: String,
}

/// Resolved configuration.
#[derive(Debug)]
pub struct OnrampConfig {
    /// Address the HTTP server listens on (`ONRAMP_BIND`).
    pub bind: SocketAddr,
    /// This onramp's own public base URL, baked into the installers.
    pub public_url: String,
    /// Base URL of the signer (`ONRAMP_SIGNER_URL`).
    pub signer_url: String,
    /// Bearer token for the signer's API, from `ONRAMP_SIGNER_TOKEN` or
    /// `ONRAMP_SIGNER_TOKEN_FILE`.
    pub signer_token: Secret,
    /// Public governance-chain RPC URL handed to end users
    /// (`ONRAMP_GOVERNANCE_RPC_URL`).
    pub governance_rpc_url: String,
    /// EIP-155 id of the governance chain (`ONRAMP_GOVERNANCE_CHAIN_ID`).
    pub governance_chain_id: u64,
    /// Public payment-chain RPC URL handed to end users
    /// (`ONRAMP_POOL_RPC_URL`).
    pub pool_rpc_url: String,
    /// `CapacityBond` contract address handed to end users for node
    /// discovery and signature checks (`ONRAMP_CAPACITY_BOND_ADDR`).
    pub capacity_bond: Address,
    /// Cap of each capability (`ONRAMP_SPENDING_CAP_MICRO_USDC`); above zero.
    pub spending_cap: MicroUsdc,
    /// Lifetime of each capability in seconds (`ONRAMP_TTL_SECS`); above
    /// zero.
    pub ttl_secs: u64,
    /// Name shown on the gate page (`ONRAMP_BRAND_NAME`).
    pub brand_name: String,
    /// The gate page template, read at startup; `None` is the built-in one.
    pub gate_template: Option<String>,
    /// The Turnstile gate's settings.
    pub turnstile: TurnstileConfig,
    /// Where the requester's address comes from: the TCP peer, or the
    /// `ONRAMP_CLIENT_IP_HEADER` a trusted proxy sets.
    pub client_ip: ClientIpSource,
    /// `POST /v1/fund` requests allowed per client (an IPv4 address or an
    /// IPv6 /64) per minute; 0 disables the limit (`ONRAMP_FUND_RATE_PER_MIN`).
    pub fund_rate_per_min: u32,
    /// `GET /v1/capability` polls allowed per client (an IPv4 address or an
    /// IPv6 /64) per minute; 0 disables the limit (`ONRAMP_POLL_RATE_PER_MIN`).
    pub poll_rate_per_min: u32,
    /// Base URL of the release downloads, without a trailing `/`.
    pub releases_base: String,
    /// The `decdn/decdn` release the installers install `decdn` from.
    pub decdn_release: ReleasePin,
}

impl OnrampConfig {
    /// Parse the command line and environment.
    ///
    /// # Errors
    ///
    /// See [`OnrampConfig::from_args`].
    pub fn load() -> anyhow::Result<Self> {
        Self::from_args(Args::parse())
    }

    /// # Errors
    ///
    /// A secret or template file cannot be read, a URL is malformed or carries
    /// characters the installer scripts can't hold, the sitekey isn't a
    /// plain token, a gate template lacks `{{ACTION}}` or `{{CDATA}}`, a
    /// capability term is zero, or a release pin is malformed.
    pub fn from_args(args: Args) -> anyhow::Result<Self> {
        let releases_base = base_url("ONRAMP_RELEASES_BASE", &args.releases_base)?;
        anyhow::ensure!(
            releases_base.starts_with("https://"),
            "ONRAMP_RELEASES_BASE must be an https URL"
        );
        let public_url = base_url("ONRAMP_PUBLIC_URL", &args.public_url)?;
        anyhow::ensure!(
            args.spending_cap.0 > 0,
            "ONRAMP_SPENDING_CAP_MICRO_USDC must be above zero"
        );
        anyhow::ensure!(args.ttl_secs > 0, "ONRAMP_TTL_SECS must be above zero");
        let gate_template = args
            .gate_template
            .map(|path| {
                std::fs::read_to_string(&path)
                    .map_err(|e| anyhow::anyhow!("ONRAMP_GATE_TEMPLATE {}: {e}", path.display()))
            })
            .transpose()?;
        let sitekey = args.turnstile_sitekey;
        anyhow::ensure!(
            !sitekey.is_empty()
                && sitekey
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
            "ONRAMP_TURNSTILE_SITEKEY must be letters, digits, '_' and '-'"
        );
        // Siteverify reports the widget's `data-action` and `data-cdata`, and
        // the gate refuses every token whose action is not its own or whose
        // cdata names another client.
        for (placeholder, attr) in [("{{ACTION}}", "action"), ("{{CDATA}}", "cdata")] {
            anyhow::ensure!(
                gate_template
                    .as_deref()
                    .is_none_or(|t| t.contains(placeholder)),
                "ONRAMP_GATE_TEMPLATE must set data-{attr}=\"{placeholder}\" on the \
                 Turnstile widget, or the gate refuses every token"
            );
        }
        // A browser reaches the gate page at this host, so it is the hostname
        // Turnstile reports for the widget's token.
        let expected_hostname = reqwest::Url::parse(&public_url)?
            .host_str()
            .ok_or_else(|| anyhow::anyhow!("ONRAMP_PUBLIC_URL has no hostname"))?
            .to_owned();
        let turnstile = TurnstileConfig {
            secret: Secret::resolve(
                "ONRAMP_TURNSTILE_SECRET",
                args.turnstile_secret,
                args.turnstile_secret_file.as_deref(),
            )?,
            sitekey,
            expected_hostname,
            siteverify_url: SITEVERIFY.to_owned(),
        };
        Ok(Self {
            bind: args.bind,
            public_url,
            signer_url: args.signer_url,
            signer_token: Secret::resolve(
                "ONRAMP_SIGNER_TOKEN",
                args.signer_token,
                args.signer_token_file.as_deref(),
            )?,
            governance_rpc_url: script_safe_url(
                "ONRAMP_GOVERNANCE_RPC_URL",
                &args.governance_rpc_url,
            )?,
            governance_chain_id: args.governance_chain_id,
            pool_rpc_url: script_safe_url("ONRAMP_POOL_RPC_URL", &args.pool_rpc_url)?,
            capacity_bond: args.capacity_bond,
            spending_cap: args.spending_cap,
            ttl_secs: args.ttl_secs,
            turnstile,
            brand_name: args.brand_name,
            gate_template,
            client_ip: args
                .client_ip_header
                .map_or(ClientIpSource::Peer, ClientIpSource::Header),
            fund_rate_per_min: args.fund_rate_per_min,
            poll_rate_per_min: args.poll_rate_per_min,
            releases_base,
            decdn_release: ReleasePin::new(&args.decdn_release, &args.decdn_sums_sha256).map_err(
                |e| anyhow::anyhow!("ONRAMP_DECDN_RELEASE/ONRAMP_DECDN_SUMS_SHA256: {e}"),
            )?,
        })
    }
}

/// `raw` as an http(s) URL without a trailing `/`, refusing anything the
/// POSIX or PowerShell installer could misread inside a quoted string.
fn script_safe_url(name: &str, raw: &str) -> anyhow::Result<String> {
    let url = reqwest::Url::parse(raw).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    anyhow::ensure!(
        matches!(url.scheme(), "http" | "https"),
        "{name} must be an http or https URL"
    );
    let s = url.as_str().trim_end_matches('/').to_owned();
    anyhow::ensure!(
        !s.chars()
            .any(|c| c.is_whitespace() || matches!(c, '\'' | '"' | '`' | '$' | '\\' | '{' | '}')),
        "{name} {s:?} holds a character the installers can't quote"
    );
    Ok(s)
}

/// A [`script_safe_url`] that paths are appended to (routes, release
/// downloads), so it may carry neither a query nor a fragment: either would
/// swallow everything appended after it.
fn base_url(name: &str, raw: &str) -> anyhow::Result<String> {
    let url = reqwest::Url::parse(raw).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
    anyhow::ensure!(
        url.query().is_none() && url.fragment().is_none(),
        "{name} must be a base URL, without a query or fragment"
    );
    script_safe_url(name, raw)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
mod tests;
