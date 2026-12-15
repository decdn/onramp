//! `onramp`: the public onramp for deCDN sponsored downloads. It serves the
//! installers, the gate page, and the API the installers poll, signs a
//! capability for each download key that passes the gate, and hands it from
//! the browser to the installer.
//!
//! The gate is an ALTCHA proof of work ([`gate::AltchaGate`]). To gate on
//! something else, edit [`gate`] and the page in `assets/`. Capabilities are
//! signed in-process with a pool issuer key ([`issuer::Issuer`]).

pub mod api;
pub mod chain;
pub mod config;
pub mod gate;
pub mod grants;
pub mod http;
pub mod installer;
pub mod issuer;
pub mod net;
pub mod secret;
pub mod state;
pub mod time;
pub mod tls;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
