use alloy_primitives::{Address, B256, Signature};
use alloy_signer_local::PrivateKeySigner;
use alloy_sol_types::SolStruct;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::*;

/// The issuer key, pool and terms of [`VECTOR`].
fn vector_issuer() -> Issuer {
    Issuer::new(
        PrivateKeySigner::from_bytes(&B256::repeat_byte(0x11)).unwrap(),
        PoolRef {
            chain_id: 421_614,
            payment_pool: Address::repeat_byte(0x22),
            pool_id: B256::repeat_byte(0x44),
        },
    )
}

const VECTOR_SIGNER: Address = Address::repeat_byte(0xaa);
const VECTOR_EXPIRY: u64 = 1_800_000_000;

/// From decdn's own encoder (`decdn-incentive`'s `Capability::sign` and
/// `CapabilityGrant::to_token`) for the key, pool and terms of
/// [`vector_issuer`]. The issuer key `[0x11; 32]` has address
/// `0x19E7E376E7C213B7E7e7e46cc70A5dD086DAff2A`.
const VECTOR: &str = "dcap1:IEREREREREREREREREREREREREREREREREREREREREREFKqqqqqqqqqqqqqqqqqqqqqqqqqqwJaxAoCkp9oGQZjyz54ZuYZtYHT9MlTVLkn2yFEdEWh9YNxPDZZzEWwDGXiyS3QH4YhuVlawTc_SloGYjm30cJThBysUvbMjsVUc";

/// decdn's EIP-712 signing hash for the same capability.
const VECTOR_HASH: &str = "0x0e699a10393c45537de0875e91ca4258b3013754c9d80e3c0a485b9f113a8763";

#[test]
fn issue_matches_decdns_encoder_byte_for_byte() {
    let issuer = vector_issuer();
    assert_eq!(
        issuer.address(),
        "0x19E7E376E7C213B7E7e7e46cc70A5dD086DAff2A"
            .parse::<Address>()
            .unwrap()
    );
    let terms = Terms {
        spending_cap: MicroUsdc(5_000_000),
        ttl_secs: 1_000,
    };
    let cap = issuer
        .issue(VECTOR_SIGNER, terms, VECTOR_EXPIRY - 1_000)
        .unwrap();
    assert_eq!(cap.token, VECTOR);
    assert_eq!(cap.expiry, VECTOR_EXPIRY);
    assert_eq!(cap.spending_cap, MicroUsdc(5_000_000));
    assert_eq!(issuer.issued(), 1);
}

#[test]
fn the_signing_hash_is_decdns() {
    let issuer = vector_issuer();
    let capability = sol_types::Capability {
        signer: VECTOR_SIGNER,
        spendingCap: U256::from(5_000_000_u64),
        poolId: B256::repeat_byte(0x44),
        expiry: VECTOR_EXPIRY,
    };
    let hash = capability.eip712_signing_hash(&issuer.pool().domain());
    assert_eq!(hash, VECTOR_HASH.parse::<B256>().unwrap());
}

#[test]
fn the_token_carries_the_terms_and_a_signature_that_recovers_the_issuer() {
    let issuer = vector_issuer();
    let terms = Terms {
        spending_cap: MicroUsdc(7),
        ttl_secs: 60,
    };
    let cap = issuer.issue(VECTOR_SIGNER, terms, 1_000).unwrap();
    let body = cap.token.strip_prefix(TOKEN_PREFIX).unwrap();
    let grant: Grant = postcard::from_bytes(&URL_SAFE_NO_PAD.decode(body).unwrap()).unwrap();
    assert_eq!(grant.pool_id, B256::repeat_byte(0x44));
    assert_eq!(grant.signer, VECTOR_SIGNER);
    assert_eq!(grant.spending_cap, 7);
    assert_eq!(grant.expiry, 1_060);

    let capability = sol_types::Capability {
        signer: grant.signer,
        spendingCap: U256::from(grant.spending_cap),
        poolId: grant.pool_id,
        expiry: grant.expiry,
    };
    let hash = capability.eip712_signing_hash(&issuer.pool().domain());
    let signature = Signature::from_raw(&grant.owner_signature).unwrap();
    assert_eq!(
        signature.recover_address_from_prehash(&hash).unwrap(),
        issuer.address()
    );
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
    assert!(shown.to_lowercase().contains("0x19e7"), "{shown}");
    assert!(!shown.contains("1111111111"), "{shown}");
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
