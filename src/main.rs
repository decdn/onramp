//! The `onramp` binary: loads the `ONRAMP_*` configuration, reads the
//! signer's chain and pool, and serves the onramp.

use std::net::SocketAddr;
use std::time::Duration;

use onramp::config::OnrampConfig;
use onramp::time::{Clock, SystemClock};
use onramp::{http, state};
use tokio_util::sync::CancellationToken;

/// Bound on every outbound call (the signer and siteverify), so a hung peer
/// fails a request instead of holding it open.
const OUTBOUND_TIMEOUT: Duration = Duration::from_secs(10);

/// How often expired hand-offs are dropped from memory.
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
    tracing::info!(
        expected_hostname = %cfg.turnstile.expected_hostname,
        "turnstile gate accepts tokens for this hostname only"
    );
    let state = state::build(&cfg, http_client).await?;

    let shutdown = CancellationToken::new();
    let grants = state.grants.clone();
    let sweeper = shutdown.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SWEEP_EVERY);
        loop {
            tokio::select! {
                () = sweeper.cancelled() => return,
                _ = tick.tick() => grants.sweep(SystemClock.now_unix()),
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
