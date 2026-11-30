//! `onramp`: the public onramp in front of a `decdn sponsor` signer. It
//! serves the installers, the gate page, and the API the installers poll,
//! and hands each capability from the browser to the installer.
//!
//! The gate is a Cloudflare Turnstile captcha ([`gate::TurnstileGate`]). To
//! gate on something else, edit [`gate`] and the page in `assets/`.

pub mod api;
pub mod config;
pub mod gate;
pub mod grants;
pub mod http;
pub mod installer;
pub mod net;
pub mod secret;
pub mod signer;
pub mod state;
pub mod time;
pub mod tls;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
