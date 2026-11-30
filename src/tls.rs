//! The process-wide rustls crypto provider.
//!
//! reqwest is built with `rustls-no-provider`, so the binary links one TLS
//! backend, ring, and no aws-lc-rs. `reqwest::Client::build` panics until a
//! provider is installed, so `main` installs ring before it builds a client.

/// Install ring as the process-wide rustls crypto provider.
///
/// Idempotent: a second call, or a provider installed earlier, leaves the
/// installed provider in place.
pub fn install_crypto_provider() {
    // `Err` means a provider is already installed, which is the goal.
    let _ = rustls::crypto::ring::default_provider().install_default();
}

/// [`install_crypto_provider`], then a default `reqwest::Client`.
#[cfg(test)]
pub(crate) fn install_crypto_provider_and_client() -> reqwest::Client {
    install_crypto_provider();
    reqwest::Client::new()
}
