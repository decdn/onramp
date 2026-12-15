use alloy_primitives::{address, b256};

use super::*;

/// The issuer of the test vectors in decdn ADR 003 § Capability token.
fn vector_issuer() -> Issuer {
    Issuer::new(
        PrivateKeySigner::from_bytes(&B256::repeat_byte(0x22)).unwrap(),
        PoolRef {
            chain_id: 421_614,
            payment_pool: address!("0000000000000000000000000000000000001234"),
            pool_id: b256!("11223344556677889900aabbccddeeff00112233445566778899aabbccddeeff"),
        },
    )
}

const VECTOR_SIGNER: Address = address!("00000000000000000000000000000000000000a1");

/// The expiry and the token of each vector. The first signature has `v` = 27,
/// the second 28.
const VECTORS: [(u64, &str); 2] = [
    (
        1_900_000_000,
        "dcap1:ESIzRFVmd4iZAKq7zN3u_wARIjNEVWZ3iJmqu8zd7v8AAAAAAAAAAAAAAAAAAAAAAAAAoQAAAAAAmJaAAAAAAHE_swBhtZusyS5o3-kvVvy_r2xM9spSNbK_am424aTucCnsrxVU1jl3LIwjVgZW4i0Rqgw3ve988mm2HZPr7hlYAVsNGw",
    ),
    (
        1_900_000_001,
        "dcap1:ESIzRFVmd4iZAKq7zN3u_wARIjNEVWZ3iJmqu8zd7v8AAAAAAAAAAAAAAAAAAAAAAAAAoQAAAAAAmJaAAAAAAHE_swERmOMTzvG0-Mh3LX3HfG7-IPuOOP27sw2Su4tHjmgDv1rwCYlJ51R9nMwcPkQVnbNMgOxN4MU_pap30QeV6F9VHA",
    ),
];

#[test]
fn issue_writes_the_adr_vectors_byte_for_byte() {
    let issuer = vector_issuer();
    assert_eq!(
        issuer.address(),
        address!("1563915e194D8CfBA1943570603F7606A3115508")
    );
    let terms = Terms {
        spending_cap: MicroUsdc(10_000_000),
        ttl_secs: 1_000,
    };
    for (expiry, token) in VECTORS {
        let cap = issuer.issue(VECTOR_SIGNER, terms, expiry - 1_000).unwrap();
        assert_eq!(cap.token, token);
        assert_eq!(cap.expiry, expiry);
        assert_eq!(cap.spending_cap, terms.spending_cap);
    }
    assert_eq!(issuer.issued(), 2);
}

#[test]
fn an_inactive_issuer_signs_nothing_until_it_is_active_again() {
    let issuer = vector_issuer();
    let terms = Terms {
        spending_cap: MicroUsdc(7),
        ttl_secs: 60,
    };
    assert!(issuer.set_active(false), "a new issuer starts active");
    assert!(matches!(
        issuer.issue(VECTOR_SIGNER, terms, 1_000),
        Err(IssueError::Inactive)
    ));
    assert_eq!(issuer.issued(), 0);
    assert!(!issuer.set_active(true));
    issuer.issue(VECTOR_SIGNER, terms, 1_000).unwrap();
    assert_eq!(issuer.issued(), 1);
}

#[test]
fn debug_leaves_the_key_out() {
    let shown = format!("{:?}", vector_issuer());
    assert!(shown.to_lowercase().contains("0x1563"), "{shown}");
    assert!(!shown.contains("2222222222"), "{shown}");
}

#[test]
fn load_key_opens_a_keystore_and_names_it_when_it_cannot() {
    let dir = std::env::temp_dir().join(format!("onramp-issuer-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut rng = rand::thread_rng();
    let (key, name) =
        PrivateKeySigner::encrypt_keystore(&dir, &mut rng, B256::repeat_byte(0x11), "pw", None)
            .unwrap();
    let path = dir.join(name);
    let loaded = load_key(&path, &"pw".into()).unwrap();
    assert_eq!(loaded.address(), key.address());

    let err = load_key(&path, &"wrong".into()).unwrap_err().to_string();
    assert!(err.contains("ONRAMP_ISSUER_KEYSTORE"), "{err}");
    assert!(err.contains(&path.display().to_string()), "{err}");
    std::fs::remove_dir_all(&dir).unwrap();
}
