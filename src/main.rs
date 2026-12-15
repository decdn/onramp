//! The `onramp` binary: loads the `ONRAMP_*` configuration, opens the issuer
//! key, checks it against the pool, and serves the onramp, rechecking the key
//! on chain every few minutes.

use std::net::SocketAddr;
use std::time::Duration;

use onramp::config::OnrampConfig;
use onramp::time::{Clock, SystemClock};
use onramp::{http, state};
use tokio_util::sync::CancellationToken;

/// Bound on every outbound call (the payment-chain reads), so a hung
/// endpoint fails startup or one recheck instead of holding it.
const OUTBOUND_TIMEOUT: Duration = Duration::from_secs(10);

/// How often expired hand-offs and passed challenges are dropped from
/// memory, and the issuer key is rechecked on chain.
const SWEEP_EVERY: Duration = Duration::from_mins(5);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cfg = OnrampConfig::load()?;
    onramp::tls::install_crypto_provider();
    let http_client = reqwest::Client::builder()
        .timeout(OUTBOUND_TIMEOUT)
        .build()?;
    let state = state::build(&cfg, http_client).await?;
    let pool = state.issuer.pool();
    tracing::info!(
        issuer = %state.issuer.address(),
        pool_id = %pool.pool_id,
        payment_pool = %pool.payment_pool,
        chain_id = pool.chain_id,
        "signing capabilities as a pool issuer"
    );

    let shutdown = CancellationToken::new();
    let sweep_state = state.clone();
    let sweeper = shutdown.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SWEEP_EVERY);
        loop {
            tokio::select! {
                () = sweeper.cancelled() => return,
                _ = tick.tick() => {
                    let now = SystemClock.now_unix();
                    sweep_state.grants.sweep(now);
                    sweep_state.gate.sweep(now);
                    sweep_state.recheck_issuer().await;
                }
            }
        }
    });

    let app = http::router(state).into_make_service_with_connect_info::<SocketAddr>();
    let listener = tokio::net::TcpListener::bind(cfg.bind).await?;
    tracing::info!(bind = %cfg.bind, "onramp listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(shutdown))
        .await?;
    Ok(())
}

/// Resolve on Ctrl-C or SIGTERM, cancelling `shutdown`.
async fn shutdown_signal(shutdown: CancellationToken) {
    // A handler that fails to register waits forever instead of resolving,
    // so only an actual signal shuts the server down.
    let ctrl_c = async {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = term => {}
    }
    tracing::info!("shutting down");
    shutdown.cancel();
}
