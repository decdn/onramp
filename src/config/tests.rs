use super::*;

/// An override value that drops the flag instead.
const UNSET: &str = "<unset>";

/// The required flags, with `overrides` (`[flag, value]` pairs)
/// replacing, adding to or ([`UNSET`]) removing them.
fn args(overrides: &[&str]) -> Result<Args, clap::Error> {
    let ab = "ab".repeat(32);
    let mut flags: Vec<(&str, &str)> = vec![
        ("--public-url", "https://up.example.org/"),
        (
            "--pool-id",
            "0x4444444444444444444444444444444444444444444444444444444444444444",
        ),
        (
            "--payment-pool",
            "0x0000000000000000000000000000000000000022",
        ),
        ("--issuer-keystore", "/run/secrets/issuer-keystore.json"),
        ("--issuer-password", "tok"),
        ("--governance-rpc-url", "https://governance-rpc.example"),
        ("--governance-chain-id", "11155111"),
        ("--pool-rpc-url", "https://rpc.example"),
        (
            "--capacity-bond",
            "0x0000000000000000000000000000000000000002",
        ),
        ("--decdn-release", "v0.4.0"),
        ("--decdn-sums-sha256", &ab),
    ];
    for pair in overrides.chunks(2) {
        let (flag, value) = (pair[0], pair[1]);
        flags.retain(|(f, _)| *f != flag);
        if value != UNSET {
            flags.push((flag, value));
        }
    }
    let argv = std::iter::once("onramp").chain(flags.iter().flat_map(|(f, v)| [*f, *v]));
    Args::try_parse_from(argv)
}

#[test]
fn reads_required_and_defaults() {
    let cfg = OnrampConfig::from_args(args(&[]).unwrap()).unwrap();
    assert_eq!(cfg.bind, "127.0.0.1:8080".parse().unwrap());
    assert_eq!(cfg.public_url, "https://up.example.org");
    assert_eq!(cfg.pool_id, B256::repeat_byte(0x44));
    assert_eq!(cfg.payment_pool, Address::with_last_byte(0x22));
    assert_eq!(
        cfg.issuer_keystore,
        PathBuf::from("/run/secrets/issuer-keystore.json")
    );
    assert_eq!(cfg.issuer_password.expose(), "tok");
    assert_eq!(cfg.releases_base, "https://github.com/decdn");
    assert_eq!(cfg.spending_cap, MicroUsdc(5_000_000));
    assert_eq!(cfg.ttl_secs, 172_800);
    assert_eq!(
        cfg.altcha,
        AltchaConfig {
            cost: DEFAULT_COST,
            widget_url: DEFAULT_WIDGET_URL.into(),
        }
    );
    assert_eq!(cfg.decdn_release.tag, "v0.4.0");
    assert_eq!(cfg.decdn_release.version, "0.4.0");
    assert_eq!(cfg.governance_rpc_url, "https://governance-rpc.example");
    assert_eq!(cfg.governance_chain_id, 11_155_111);
    assert_eq!(cfg.pool_rpc_url, "https://rpc.example");
    assert!(!format!("{cfg:?}").contains("\"tok\""));
}

#[test]
fn both_chains_are_required() {
    for flag in [
        "--governance-rpc-url",
        "--governance-chain-id",
        "--pool-rpc-url",
    ] {
        assert!(args(&[flag, UNSET]).is_err(), "{flag}");
    }
}

#[test]
fn public_url_is_required() {
    assert!(args(&["--public-url", UNSET]).is_err());
}

#[test]
fn the_pool_and_the_issuer_key_are_required() {
    for flag in [
        "--pool-id",
        "--payment-pool",
        "--issuer-keystore",
        "--issuer-password",
    ] {
        assert!(args(&[flag, UNSET]).is_err(), "{flag}");
    }
}

#[test]
fn the_issuer_password_can_come_from_a_file() {
    let dir = std::env::temp_dir().join(format!("onramp-password-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("password");
    std::fs::write(&file, "from-file\n").unwrap();
    let parsed = args(&[
        "--issuer-password",
        UNSET,
        "--issuer-password-file",
        file.to_str().unwrap(),
    ])
    .unwrap();
    let cfg = OnrampConfig::from_args(parsed).unwrap();
    assert_eq!(cfg.issuer_password.expose(), "from-file");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_altcha_settings_are_checked() {
    let cfg = OnrampConfig::from_args(
        args(&[
            "--altcha-cost",
            "20000",
            "--altcha-widget-url",
            "/assets/altcha.js",
        ])
        .unwrap(),
    )
    .unwrap();
    assert_eq!(cfg.altcha.cost, 20_000);
    assert_eq!(cfg.altcha.widget_url, "/assets/altcha.js");

    let err = OnrampConfig::from_args(args(&["--altcha-cost", "0"]).unwrap()).unwrap_err();
    assert!(err.to_string().contains("ONRAMP_ALTCHA_COST"), "{err}");
    for bad in [
        "javascript:alert(1)",
        "altcha.js",
        "ftp://x/altcha.js",
        "//cdn.example/altcha.js",
    ] {
        let err =
            OnrampConfig::from_args(args(&["--altcha-widget-url", bad]).unwrap()).unwrap_err();
        assert!(
            err.to_string().contains("ONRAMP_ALTCHA_WIDGET_URL"),
            "{bad}: {err}"
        );
    }
}

#[test]
fn the_capability_terms_are_configured_and_above_zero() {
    let cfg = OnrampConfig::from_args(
        args(&["--spending-cap", "1000000", "--ttl-secs", "3600"]).unwrap(),
    )
    .unwrap();
    assert_eq!(cfg.spending_cap, MicroUsdc(1_000_000));
    assert_eq!(cfg.ttl_secs, 3_600);

    let err = OnrampConfig::from_args(args(&["--spending-cap", "0"]).unwrap()).unwrap_err();
    assert!(
        err.to_string().contains("ONRAMP_SPENDING_CAP_MICRO_USDC"),
        "{err}"
    );
    let err = OnrampConfig::from_args(args(&["--ttl-secs", "0"]).unwrap()).unwrap_err();
    assert!(err.to_string().contains("ONRAMP_TTL_SECS"), "{err}");
}

#[test]
fn urls_the_installers_cant_quote_are_refused() {
    for bad in [
        "https://up.example.org/$(id)",
        "https://up.example.org/'x",
        "ftp://up.example.org",
        "not a url",
    ] {
        let parsed = args(&["--public-url", bad]).unwrap();
        assert!(OnrampConfig::from_args(parsed).is_err(), "{bad}");
    }
    let plain_http = args(&["--releases-base", "http://mirror.example"]).unwrap();
    assert!(OnrampConfig::from_args(plain_http).is_err());
    // Paths are appended to these two, so a query or fragment would
    // swallow them; an RPC URL may keep its query (an API key).
    for (flag, bad) in [
        ("--public-url", "https://up.example.org/?x=1"),
        ("--public-url", "https://up.example.org/#x"),
        ("--releases-base", "https://mirror.example/?mirror=x"),
    ] {
        let parsed = args(&[flag, bad]).unwrap();
        assert!(OnrampConfig::from_args(parsed).is_err(), "{flag} {bad}");
    }
    for flag in ["--governance-rpc-url", "--pool-rpc-url"] {
        let keyed_rpc = args(&[flag, "https://rpc.example/v2?key=abc"]).unwrap();
        assert!(OnrampConfig::from_args(keyed_rpc).is_ok(), "{flag}");
        let bad = args(&[flag, "https://rpc.example/'x"]).unwrap();
        assert!(OnrampConfig::from_args(bad).is_err(), "{flag}");
    }
}

#[test]
fn a_gate_template_without_the_challenge_url_is_refused() {
    let dir = std::env::temp_dir().join(format!("onramp-template-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let without = dir.join("without.html");
    let with = dir.join("with.html");
    std::fs::write(&without, "<altcha-widget></altcha-widget>").unwrap();
    std::fs::write(
        &with,
        r#"<altcha-widget challenge="{{CHALLENGE_URL}}"></altcha-widget>"#,
    )
    .unwrap();

    let refused = args(&["--gate-template", without.to_str().unwrap()]).unwrap();
    let err = OnrampConfig::from_args(refused).unwrap_err();
    assert!(err.to_string().contains("{{CHALLENGE_URL}}"), "{err}");

    let accepted = args(&["--gate-template", with.to_str().unwrap()]).unwrap();
    assert!(OnrampConfig::from_args(accepted).is_ok());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn release_pin_accepts_semver_tags_and_hex_digests() {
    let digest = "0123456789abcdef".repeat(4);
    for (tag, version) in [
        ("v0.4.0", "0.4.0"),
        ("v0.4.1", "0.4.1"),
        ("v0.5.0-rc.1", "0.5.0-rc.1"),
        ("v10.20.30", "10.20.30"),
        ("v1.0.0-rc.1", "1.0.0-rc.1"),
        ("v1.0.0-beta-2", "1.0.0-beta-2"),
    ] {
        let pin = ReleasePin::new(tag, &digest).unwrap();
        assert_eq!(pin.version, version, "{tag}");
    }
}

/// The installers run `decdn get` without `-o`, which v0.1.x refuses and
/// v0.2.x runs without the hidden-path guard, and without
/// `--slash-judge-address`, which v0.3.x needs to verify node answers. A pin
/// below v0.4.0 (a pre-release of it included) is refused at startup rather
/// than served to every download.
#[test]
fn release_pin_refuses_a_decdn_below_the_installers_minimum() {
    let digest = "ab".repeat(32);
    for tag in [
        "v0.1.0",
        "v0.1.9",
        "v0.0.4",
        "v0.2.0",
        "v0.2.9",
        "v0.3.0",
        "v0.3.9",
        "v0.4.0-rc.1",
        "v0.4.0-beta-2",
    ] {
        let err = ReleasePin::new(tag, &digest).unwrap_err().to_string();
        assert!(err.contains("below v0.4.0"), "{tag}: {err}");
        assert!(err.contains("refuses hidden paths"), "{tag}: {err}");
        assert!(err.contains("--slash-judge-address"), "{tag}: {err}");
    }
    let parsed = args(&["--decdn-release", "v0.3.0"]).unwrap();
    let err = OnrampConfig::from_args(parsed).unwrap_err().to_string();
    assert!(err.contains("ONRAMP_DECDN_RELEASE"), "{err}");
    assert!(err.contains("below v0.4.0"), "{err}");
}

#[test]
fn release_pin_refuses_per_crate_tags() {
    let digest = "ab".repeat(32);
    assert!(ReleasePin::new("decdn-cli-v0.4.0", &digest).is_err());
    assert!(ReleasePin::new("sponsord-v0.4.0", &digest).is_err());
}

#[test]
fn release_pin_rejects_anything_a_script_could_misread() {
    // Every input sits at or above the minimum, so the shape and digest
    // checks, not the version floor, refuse them.
    let digest = "ab".repeat(32);
    for tag in [
        "0.4.0",
        "v0.4",
        "v0.4.0.1",
        "v0..0",
        "v0.4.0-",
        "v0.4.0 ",
        "v0.4.0;rm",
        "v0.4.0$(id)",
        "v0.4.0'",
        "v1.0.0-x;rm",
        "v1.0.0-$(id)",
        "v1.0.0-a'b",
    ] {
        let err = ReleasePin::new(tag, &digest).unwrap_err().to_string();
        assert!(
            err.contains("is not vMAJOR.MINOR.PATCH[-pre]"),
            "{tag:?}: {err}"
        );
    }
    for bad in [&"AB".repeat(32), &"ab".repeat(31), &"zz".repeat(32)] {
        let err = ReleasePin::new("v0.4.0", bad).unwrap_err().to_string();
        assert!(
            err.contains("is not 64 lowercase hex characters"),
            "{bad}: {err}"
        );
    }
}
