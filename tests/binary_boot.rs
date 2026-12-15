//! The `onramp` binary boots far enough to open its issuer keystore, build
//! its HTTP client and read the payment chain. reqwest is built with
//! `rustls-no-provider`, so a `main` that built a client before installing
//! the provider would panic on every start; this test runs the real binary,
//! not the library.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use alloy_primitives::B256;
use alloy_signer_local::PrivateKeySigner;

#[test]
fn the_binary_opens_the_keystore_and_names_an_unreachable_rpc() {
    let dir = std::env::temp_dir().join(format!("onramp-boot-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut rng = rand::thread_rng();
    let (_, name) =
        PrivateKeySigner::encrypt_keystore(&dir, &mut rng, B256::repeat_byte(0x11), "pw", None)
            .unwrap();
    let keystore = dir.join(name);

    // Bound and dropped: nothing listens on the port, so the boot read is
    // refused and the binary exits with that error.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let rpc_url = format!("http://127.0.0.1:{port}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_onramp"))
        .env_clear()
        .env("ONRAMP_BIND", "127.0.0.1:0")
        .env("ONRAMP_PUBLIC_URL", "https://up.example.org")
        .env("ONRAMP_POOL_ID", format!("0x{}", "44".repeat(32)))
        .env(
            "ONRAMP_PAYMENT_POOL_ADDR",
            "0x2222222222222222222222222222222222222222",
        )
        .env("ONRAMP_ISSUER_KEYSTORE", &keystore)
        .env("ONRAMP_ISSUER_PASSWORD", "pw")
        .env(
            "ONRAMP_GOVERNANCE_RPC_URL",
            "https://governance-rpc.example.org/",
        )
        .env("ONRAMP_GOVERNANCE_CHAIN_ID", "11155111")
        .env("ONRAMP_POOL_RPC_URL", &rpc_url)
        .env(
            "ONRAMP_CAPACITY_BOND_ADDR",
            "0x3333333333333333333333333333333333333333",
        )
        .env("ONRAMP_DECDN_RELEASE", "v0.4.0")
        .env("ONRAMP_DECDN_SUMS_SHA256", "ab".repeat(32))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_mins(1);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("onramp did not exit");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr.contains(&format!("eth_chainId via 127.0.0.1:{port}")),
        "the chain read is reached and its error names the endpoint's host: {stderr}"
    );
    for marker in ["panicked", "CryptoProvider", "rustls"] {
        assert!(!stderr.contains(marker), "{marker}: {stderr}");
    }
}
