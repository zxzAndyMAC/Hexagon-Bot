use computer_use_contract::TOOL;
use proptest::prelude::*;
use serde_json::{json, Value};
use std::sync::LazyLock;

static INPUT: LazyLock<jsonschema::Validator> =
    LazyLock::new(|| jsonschema::validator_for(&TOOL["inputSchema"]).unwrap());

fn observed(action: Value) -> Value {
    json!({"protocol_version":1,"session_id":"session","observation_id":"receipt","target_generation":1,"action":action})
}

#[test]
fn action_arguments_and_identity_fields_have_v1_bounds() {
    for (allowed, refused) in [
        (
            json!({"type":"wait","ms":10000}),
            json!({"type":"wait","ms":10001}),
        ),
        (
            json!({"type":"type","text":"界".repeat(4096)}),
            json!({"type":"type","text":"界".repeat(4097)}),
        ),
        (
            json!({"type":"drag","path":vec![json!({"x":0,"y":1});64]}),
            json!({"type":"drag","path":vec![json!({"x":0,"y":1});65]}),
        ),
        (
            json!({"type":"keypress","keys":["CTRL","ALT","SHIFT","A"]}),
            json!({"type":"keypress","keys":["CTRL","ALT","SHIFT","CMD","A"]}),
        ),
        (
            json!({"type":"scroll","x":0,"y":1,"scroll_x":-4096,"scroll_y":4096}),
            json!({"type":"scroll","x":0,"y":1,"scroll_x":-4097,"scroll_y":4096}),
        ),
        (
            json!({"type":"click","x":16383,"y":0,"button":"right"}),
            json!({"type":"click","x":0,"y":1,"button":"unknown"}),
        ),
    ] {
        assert!(INPUT.is_valid(&observed(allowed)));
        assert!(!INPUT.is_valid(&observed(refused)));
    }
    let mut args = observed(json!({"type":"move","x":1,"y":1}));
    for field in ["session_id", "observation_id"] {
        args[field] = json!("a".repeat(65));
        assert!(!INPUT.is_valid(&args));
        args[field] = json!("a".repeat(64));
        assert!(INPUT.is_valid(&args));
    }
    args["target_generation"] = json!(0);
    assert!(!INPUT.is_valid(&args));
    args["target_generation"] = json!(9_007_199_254_740_992u64);
    assert!(!INPUT.is_valid(&args));
}

proptest! {
    #[test]
    fn mutation_needs_both_observation_references_and_bounded_pixels(
        x in -32768i32..32768, y in -32768i32..32768, receipt in any::<bool>(), generation in any::<bool>()
    ) {
        let mut args=observed(json!({"type":"double_click","x":x,"y":y}));
        if !receipt { args.as_object_mut().unwrap().remove("observation_id"); }
        if !generation { args.as_object_mut().unwrap().remove("target_generation"); }
        prop_assert_eq!(INPUT.is_valid(&args), receipt && generation && (0..16384).contains(&x) && (0..16384).contains(&y));
    }
}
