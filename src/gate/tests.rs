use alloy_primitives::Address;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

use super::*;
use crate::test_support::{proof, solve};

const CLIENT: Address = Address::repeat_byte(0xaa);
const NOW: u64 = 1_000_000;

fn gate() -> AltchaGate {
    AltchaGate::new(1, "Acme <Models>".into(), DEFAULT_WIDGET_URL.into(), None).unwrap()
}

fn verify(gate: &AltchaGate, client: Address, proof: &str, now: u64) -> bool {
    gate.verify(client, proof, None, now).unwrap()
}

#[test]
fn a_solved_challenge_passes_once() {
    let gate = gate();
    let challenge = gate.challenge(CLIENT, NOW).unwrap();
    let proof = solve(&challenge);
    assert!(verify(&gate, CLIENT, &proof, NOW + 1));
    assert_eq!(gate.spent_len(), 1);
    assert!(
        !verify(&gate, CLIENT, &proof, NOW + 2),
        "a payload passes only once"
    );
}

#[test]
fn the_challenge_carries_the_client_terms_and_expiry() {
    let challenge = gate().challenge(CLIENT, NOW).unwrap();
    let p = &challenge.parameters;
    assert_eq!(p.algorithm, ALGORITHM);
    assert_eq!(p.cost, 1);
    assert_eq!(p.data.client, CLIENT);
    assert_eq!(p.expires_at, NOW + CHALLENGE_SECS);
    assert_eq!(p.key_length, KEY_LENGTH);
    assert_eq!(p.key_prefix, KEY_PREFIX);
    assert_eq!(p.nonce.len(), 32);
    assert_eq!(p.salt.len(), 32);
    assert_eq!(challenge.signature.len(), 64);
    let other = gate().challenge(CLIENT, NOW).unwrap();
    assert_ne!(p.nonce, other.parameters.nonce);
}

/// The widget reads `parameters` with these camelCase names.
#[test]
fn the_challenge_json_uses_the_widgets_field_names() {
    let json = serde_json::to_value(gate().challenge(CLIENT, NOW).unwrap()).unwrap();
    let params = json["parameters"].as_object().unwrap();
    let mut keys: Vec<&str> = params.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "algorithm",
            "cost",
            "data",
            "expiresAt",
            "keyLength",
            "keyPrefix",
            "nonce",
            "salt"
        ]
    );
    assert!(json["signature"].is_string());
}

#[test]
fn a_challenge_for_another_client_is_refused() {
    let gate = gate();
    let proof = solve(&gate.challenge(Address::repeat_byte(0xbb), NOW).unwrap());
    assert!(!verify(&gate, CLIENT, &proof, NOW));
    assert_eq!(gate.spent_len(), 0);
}

#[test]
fn an_expired_challenge_is_refused() {
    let gate = gate();
    let proof = solve(&gate.challenge(CLIENT, NOW).unwrap());
    assert!(!verify(&gate, CLIENT, &proof, NOW + CHALLENGE_SECS));
}

#[test]
fn a_challenge_from_another_onramp_is_refused() {
    let proof = solve(&gate().challenge(CLIENT, NOW).unwrap());
    assert!(
        !verify(&gate(), CLIENT, &proof, NOW),
        "another key signed it"
    );
}

#[test]
fn edited_parameters_break_the_signature() {
    let gate = gate();
    let mut challenge = gate.challenge(CLIENT, NOW).unwrap();
    challenge.parameters.expires_at += 3_600;
    assert!(!verify(&gate, CLIENT, &solve(&challenge), NOW));

    let mut challenge = gate.challenge(CLIENT, NOW).unwrap();
    challenge.parameters.data.client = Address::repeat_byte(0xcc);
    assert!(!verify(
        &gate,
        Address::repeat_byte(0xcc),
        &solve(&challenge),
        NOW
    ));
}

/// A replay is refused as passed before its solution is checked, so it
/// costs the gate no key derivation.
#[test]
fn a_replay_is_refused_before_the_solution_is_checked() {
    let gate = gate();
    let challenge = gate.challenge(CLIENT, NOW).unwrap();
    assert!(verify(&gate, CLIENT, &solve(&challenge), NOW));
    let mut replay: Payload =
        serde_json::from_slice(&STANDARD.decode(proof(&challenge, 0)).unwrap()).unwrap();
    replay.solution.derived_key = "zz".into();
    assert_eq!(
        gate.refusal(CLIENT, &replay, NOW + 1).unwrap(),
        Some("challenge already passed")
    );
}

#[test]
fn a_wrong_solution_is_refused() {
    let gate = gate();
    let challenge = gate.challenge(CLIENT, NOW).unwrap();
    let nonce = hex::decode(&challenge.parameters.nonce).unwrap();
    let salt = hex::decode(&challenge.parameters.salt).unwrap();
    // A counter whose key lacks the prefix, with its true derived key.
    let miss = (0..=u32::MAX)
        .find(|&c| derive(&nonce, c, &salt, 1).first() != Some(&0))
        .unwrap();
    assert!(!verify(&gate, CLIENT, &proof(&challenge, miss), NOW));

    // A claimed key that is not the derivation.
    let good = solve(&challenge);
    let mut payload: Payload = serde_json::from_slice(&STANDARD.decode(&good).unwrap()).unwrap();
    payload.solution.derived_key = format!("00{}", "11".repeat(31));
    let forged = STANDARD.encode(serde_json::to_vec(&payload).unwrap());
    assert!(!verify(&gate, CLIENT, &forged, NOW));
    assert_eq!(gate.spent_len(), 0);
}

#[test]
fn malformed_proofs_are_refused() {
    let gate = gate();
    for proof in [
        "",
        "not base64!",
        &STANDARD.encode("[]"),
        &STANDARD.encode("{}"),
    ] {
        assert!(!verify(&gate, CLIENT, proof, NOW), "{proof:?}");
    }
}

#[test]
fn a_base64url_proof_passes_too() {
    let gate = gate();
    let challenge = gate.challenge(CLIENT, NOW).unwrap();
    let json = STANDARD.decode(solve(&challenge)).unwrap();
    assert!(verify(&gate, CLIENT, &URL_SAFE_NO_PAD.encode(json), NOW));
}

#[test]
fn sweep_forgets_expired_passes() {
    let gate = gate();
    let proof = solve(&gate.challenge(CLIENT, NOW).unwrap());
    assert!(verify(&gate, CLIENT, &proof, NOW));
    gate.sweep(NOW + CHALLENGE_SECS - 1);
    assert_eq!(gate.spent_len(), 1);
    gate.sweep(NOW + CHALLENGE_SECS);
    assert_eq!(gate.spent_len(), 0);
}

#[test]
fn debug_leaves_the_key_and_template_out() {
    let shown = format!("{:?}", gate());
    assert!(shown.contains("cost"), "{shown}");
    assert!(!shown.contains("key"), "{shown}");
    assert!(!shown.contains("<html"), "{shown}");
}

#[test]
fn page_carries_the_widget_the_challenge_url_and_escaped_brand() {
    let html = gate().page(CLIENT);
    assert!(html.contains(&format!("src=\"{DEFAULT_WIDGET_URL}\"")));
    assert!(html.contains(&format!("challenge=\"/v1/altcha?client={CLIENT}\"")));
    assert!(html.contains(&format!("const CLIENT = \"{CLIENT}\"")));
    assert!(html.contains("Acme &lt;Models&gt;"));
    assert!(!html.contains("{{"));
    // It posts to the fund route and tells a refused verification, a rate
    // limit and a service fault apart.
    assert!(html.contains("fetch(\"/v1/fund\""));
    assert!(html.contains("id=\"refused\"") && html.contains("resp.status === 403"));
    assert!(html.contains("id=\"busy\"") && html.contains("resp.status === 429"));
    assert!(html.contains("Verification was not accepted."));
    assert!(html.contains("Too many attempts."));
    assert!(html.contains("The service is having a problem. Please try again later."));
}

#[test]
fn the_widget_url_is_escaped_into_the_page() {
    let gate = AltchaGate::new(1, "x".into(), "/w.js?a=1&b=\"2\"".into(), None).unwrap();
    assert!(
        gate.page(CLIENT)
            .contains("src=\"/w.js?a=1&amp;b=&quot;2&quot;\"")
    );
}

#[test]
fn escapes_html_metacharacters() {
    assert_eq!(
        html_escape(r#"<a href="x">Tom & 'Jerry'</a>"#),
        "&lt;a href=&quot;x&quot;&gt;Tom &amp; &#39;Jerry&#39;&lt;/a&gt;"
    );
}

/// The vendored widget is npm's `altcha@3.9.0/dist/main/altcha.min.js`, byte
/// for byte. Replacing it means a new release: update the file, its name in
/// `routes::WIDGET`, and this digest together.
#[test]
fn the_vendored_widget_is_the_pinned_release() {
    use sha2::Digest;
    assert_eq!(
        hex::encode(Sha256::digest(WIDGET_JS.as_bytes())),
        "7aafa044426e37fb7d57d59336e0d80d490b31eaa3c18263cf5a85cafedecd95"
    );
}
