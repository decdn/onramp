use serde_json::json;

use super::*;

#[test]
fn micro_usdc_is_a_bare_integer_on_the_wire() {
    assert_eq!(serde_json::to_string(&MicroUsdc(5)).unwrap(), "5");
    assert_eq!(
        serde_json::from_str::<MicroUsdc>("7").unwrap(),
        MicroUsdc(7)
    );
}

#[test]
fn codes_are_snake_case_and_unknown_ones_parse() {
    let all = [
        ErrorCode::BadRequest,
        ErrorCode::Zero,
        ErrorCode::Unauthorized,
        ErrorCode::GateFailed,
        ErrorCode::RateLimited,
        ErrorCode::Internal,
        ErrorCode::Upstream,
    ];
    for code in all {
        assert_eq!(serde_json::to_value(code).unwrap(), json!(code.as_str()));
    }
    let parsed: ErrorBody = serde_json::from_value(json!({"error": "brand_new"})).unwrap();
    assert_eq!(parsed.error, ErrorCode::Unknown);
}

#[test]
fn error_body_is_the_code_alone() {
    assert_eq!(
        serde_json::to_value(ErrorBody::from(ErrorCode::GateFailed)).unwrap(),
        json!({"error": "gate_failed"})
    );
}
