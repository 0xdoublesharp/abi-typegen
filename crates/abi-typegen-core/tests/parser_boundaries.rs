use abi_typegen_core::{
    ParseError,
    parser::{parse_artifact, parse_type_string},
    types::StateMutability,
};
use serde_json::{Value, json};

#[test]
fn special_entry_mutability_is_validated_at_the_parse_boundary() {
    for (kind, mutability) in [
        ("constructor", "view"),
        ("constructor", "pure"),
        ("fallback", "view"),
        ("fallback", "pure"),
        ("receive", "view"),
        ("receive", "pure"),
        ("receive", "nonpayable"),
    ] {
        let error = parse_artifact(
            "Token",
            &artifact(json!([{"type":kind,"inputs":[],"stateMutability":mutability}])),
        )
        .expect_err("invalid special entry mutability");
        assert!(error.to_string().contains(kind), "{error}");
    }
    parse_artifact("Token", &artifact(json!([{"type":"receive"}])))
        .expect("omitted receive mutability implies payable");
}

fn artifact(abi: Value) -> String {
    json!({"abi":abi}).to_string()
}

#[test]
fn nesting_limit_counts_tuple_and_array_layers_together() {
    let ty = format!("uint{}", "[2][]".repeat(32));
    assert!(parse_type_string(&ty).is_ok());
    assert!(matches!(
        parse_type_string(&format!("uint{}", "[]".repeat(10_000))),
        Err(ParseError::TypeTooDeep)
    ));
    let abi = json!([{"type":"function","name":"f","inputs":[
        {"name":"outer","type":"tuple","components":[{"type":ty}]}
    ]}]);
    let error = parse_artifact("Token", &artifact(abi)).expect_err("combined depth is 65");
    assert!(error.to_string().contains("outer"));
    assert!(error.to_string().contains("nesting"));
}

#[test]
fn named_items_need_names_and_special_entries_are_unique() {
    for kind in ["function", "event", "error"] {
        for item in [json!({"type":kind}), json!({"type":kind,"name":" "})] {
            assert!(matches!(
                parse_artifact("Token", &artifact(json!([item]))),
                Err(ParseError::MissingName(name)) if name == kind
            ));
        }
    }
    for kind in ["constructor", "fallback", "receive"] {
        let abi = json!([{"type":kind},{"type":kind}]);
        assert!(matches!(
            parse_artifact("Token", &artifact(abi)),
            Err(ParseError::DuplicateItem(name)) if name == kind
        ));
    }
}

#[test]
fn modern_mutability_overrides_legacy_flags_without_changing_raw_abi() {
    let abi = json!([
        {"type":"function","name":"read","constant":true,"payable":false},
        {"type":"function","name":"deposit","payable":true},
        {"type":"function","name":"update","constant":true,"stateMutability":"nonpayable"},
        {"type":"constructor","payable":true},
        {"type":"fallback","payable":true}
    ]);
    let ir = parse_artifact("Token", &artifact(abi.clone())).expect("legacy ABI");
    assert_eq!(ir.raw_abi, abi);
    assert_eq!(ir.functions[0].state_mutability, StateMutability::View);
    assert_eq!(ir.functions[1].state_mutability, StateMutability::Payable);
    assert_eq!(
        ir.functions[2].state_mutability,
        StateMutability::NonPayable
    );
    assert!(ir.fallback_is_payable());
    assert_eq!(
        ir.constructor.expect("constructor").state_mutability,
        StateMutability::Payable
    );
    let modern = json!([{"type":"fallback","stateMutability":"nonpayable","payable":true}]);
    assert!(
        !parse_artifact("Modern", &artifact(modern))
            .expect("modern ABI")
            .fallback_is_payable()
    );
}

#[test]
fn compiler_metadata_cannot_replace_the_abi_or_shadow_independent_doc_fallbacks() {
    let abi = json!([{"type":"function","name":"quote","inputs":[],"outputs":[]}]);
    let metadata = json!({
        "settings":{"outputSelection":{"*":{"*":["abi","metadata"]}}},
        "sources":{"Other.sol":{"urls":["ipfs://example"]}},
        "output":{
            "abi":[{"type":"function","name":"other"}],
            "devdoc":{"methods":{"quote()":{"details":"Compiler details"}}},
            "userdoc":false
        }
    });
    for value in [metadata.clone(), Value::String(metadata.to_string())] {
        let input = json!({
            "metadata":value, "abi":abi,
            "userdoc":{"methods":{"quote()":{"notice":"Top-level notice"}}}
        });
        let ir = parse_artifact("Book", &input.to_string()).expect("compiler artifact");
        assert_eq!(ir.raw_abi, abi);
        let doc = ir.functions[0]
            .natspec
            .as_ref()
            .expect("merged documentation");
        assert_eq!(doc.dev.as_deref(), Some("Compiler details"));
        assert_eq!(doc.notice.as_deref(), Some("Top-level notice"));
    }
}

#[test]
fn malformed_optional_metadata_keeps_top_level_documentation() {
    for metadata in [
        json!("not encoded JSON"),
        json!(r#"{"output":{"devdoc":{"details":"partial"}}} trailing"#),
        json!(false),
        json!(null),
        json!(-1),
        json!(42),
        json!(0.25),
        json!([{"devdoc":{"details":"wrong"}}]),
        json!({"output":[{"details":"wrong"},null]}),
        json!({"output":"{\"devdoc\":{\"details\":\"wrong\"}}"}),
    ] {
        let input = json!({"abi":[], "metadata":metadata, "devdoc":{"details":"fallback"}});
        let ir = parse_artifact("Book", &input.to_string()).expect("valid ABI");
        assert_eq!(
            ir.natspec.expect("top-level docs").dev.as_deref(),
            Some("fallback")
        );
    }
}

#[test]
fn skipped_metadata_still_requires_valid_json() {
    let input = r#"{"abi":[],"metadata":{"output":{"abi":[1,]}}}"#;
    assert!(matches!(
        parse_artifact("Book", input),
        Err(ParseError::Json(_))
    ));
}

#[test]
fn metadata_keys_use_json_escapes_and_the_last_value() {
    let input = r#"{"abi":[],"metadata":{
        "output":{"userdoc":{"notice":"replaced"}},
        "out\u0070ut":{"devdoc":{"details":"first"},"devdoc":{"details":"last"}}
    }}"#;
    let docs = parse_artifact("Book", input)
        .expect("valid ABI")
        .natspec
        .expect("docs");
    assert_eq!(docs.dev.as_deref(), Some("last"));
    assert_eq!(docs.notice, None);
}

#[test]
fn solc_error_doc_arrays_do_not_erase_other_natspec() {
    let abi = json!([
        {"type":"error","name":"Denied","inputs":[{"name":"user","type":"address"}]},
        {"type":"function","name":"test","inputs":[],"outputs":[{"type":"bool"}]}
    ]);
    let output = json!({
        "devdoc":{"errors":{"Denied(address)":[{"details":"Denied to user","params":{"user":"Not allowed"}}]}},
        "userdoc":{"errors":{"Denied(address)":[{"notice":"Access denied"}]},
            "methods":{"test()":{"notice":"Returns true"}},"notice":"My contract"}
    });
    let metadata = json!({"output":output});
    for artifact in [
        json!({"abi":abi,"metadata":metadata}),
        json!({"abi":abi,"metadata":metadata.to_string()}),
        json!({"abi":abi,"devdoc":output["devdoc"],"userdoc":output["userdoc"]}),
        json!({"abi":abi,"metadata":{"output":{"devdoc":null,"userdoc":null}},
            "devdoc":output["devdoc"],"userdoc":output["userdoc"]}),
    ] {
        let ir = parse_artifact("Example", &artifact.to_string()).expect("solc artifact");
        assert_eq!(
            ir.natspec.expect("contract").notice.as_deref(),
            Some("My contract")
        );
        assert_eq!(
            ir.functions[0]
                .natspec
                .as_ref()
                .expect("function")
                .notice
                .as_deref(),
            Some("Returns true")
        );
        let doc = ir.errors[0].natspec.as_ref().expect("error");
        assert_eq!(doc.notice.as_deref(), Some("Access denied"));
        assert_eq!(doc.dev.as_deref(), Some("Denied to user"));
        assert_eq!(doc.params["user"], "Not allowed");
    }
}

#[test]
fn overload_order_uses_canonical_selectors_and_preserves_metadata() {
    let nested = json!({"type":"function","name":"route","stateMutability":"payable",
        "inputs":[
            {"name":"items","type":"tuple[][2]","internalType":"struct Routes.Item[][2]","components":[
                {"name":"amount","type":"uint"},
                {"name":"children","type":"tuple[]","components":[
                    {"name":"owner","type":"address"},{"name":"tags","type":"bytes32[2]"}
                ]}
            ]},
            {"name":"weights","type":"uint256[3][]"}
        ],"outputs":[{"name":"result","type":"int"}]});
    let simple = json!({"type":"function","name":"route","stateMutability":"view",
        "inputs":[{"name":"keys","type":"bytes32[2][]"},{"name":"weights","type":"uint256[3][]"}],
        "outputs":[{"name":"ok","type":"bool"}]});
    let middle = json!({"type":"function","name":"middle","inputs":[],"outputs":[]});
    let signature = "route((uint256,(address,bytes32[2])[])[][2],uint256[3][])";
    for pair in [
        [nested.clone(), simple.clone()],
        [simple.clone(), nested.clone()],
    ] {
        let source = json!({"abi":[
            {"type":"constructor","inputs":[{"name":"owner","type":"address"}]},
            pair[0], middle, {"type":"event","name":"Changed","inputs":[],"anonymous":true},
            pair[1], {"type":"error","name":"Denied","inputs":[]},
            {"type":"fallback","stateMutability":"payable"},{"type":"receive","stateMutability":"payable"}
        ],"metadata":{"output":{"userdoc":{"notice":"Routes", "methods":{
            (signature):{"notice":"Nested route"}
        }}}}});
        let ir = parse_artifact("Routes", &source.to_string()).unwrap();
        assert_eq!(ir.raw_abi, source["abi"]);
        let indices = ir.function_abi_indices();
        assert_eq!(indices.len(), 3);
        assert_eq!(indices["middle()"], 2);
        assert_eq!(source["abi"][indices[signature]], nested);
        assert_eq!(
            source["abi"][indices["route(bytes32[2][],uint256[3][])"]],
            simple
        );
        assert_eq!(
            ir.functions[0].signature(),
            "route(bytes32[2][],uint256[3][])"
        );
        assert_eq!(ir.functions[0].selector().to_string(), "0x2c65d8fc");
        assert_eq!(ir.functions[1].name, "middle");
        let f = &ir.functions[2];
        assert_eq!(f.signature(), signature);
        assert_eq!(f.selector().to_string(), "0x7248a337");
        assert_eq!(f.inputs[0].name, "items");
        assert_eq!(f.inputs[1].name, "weights");
        assert_eq!(
            f.inputs[0].internal_type.as_deref(),
            Some("struct Routes.Item[][2]")
        );
        assert_eq!(f.outputs[0].ty.canonical(), "int256");
        assert_eq!(f.state_mutability, StateMutability::Payable);
        assert_eq!(
            f.natspec.as_ref().unwrap().notice.as_deref(),
            Some("Nested route")
        );
        assert_eq!(
            ir.natspec.as_ref().unwrap().notice.as_deref(),
            Some("Routes")
        );
        assert_eq!(ir.constructor.as_ref().unwrap().inputs[0].name, "owner");
        assert!(ir.events[0].anonymous);
        assert_eq!(ir.errors[0].name, "Denied");
        assert!(ir.has_receive && ir.has_fallback && ir.fallback_is_payable());
    }
}

#[test]
fn explicit_unknown_mutability_is_rejected_instead_of_becoming_nonpayable() {
    for kind in ["function", "constructor", "fallback", "receive"] {
        for mutability in ["invalid", "", "Payable", "readonly"] {
            let abi = json!([{"type":kind,"name":"read","inputs":[],"outputs":[],"stateMutability":mutability}]);
            let error = parse_artifact("Token", &artifact(abi)).expect_err("unknown mutability");
            assert!(error.to_string().contains("mutability"), "{error}");
        }
    }
}

#[test]
fn omitted_mutability_retains_legacy_nonpayable_default() {
    let ir = parse_artifact(
        "Token",
        &artifact(json!([
            {"type":"function","name":"read","inputs":[],"outputs":[]},
            {"type":"constructor","inputs":[]}
        ])),
    )
    .expect("legacy ABI");
    assert_eq!(
        ir.functions[0].state_mutability,
        StateMutability::NonPayable
    );
    assert_eq!(
        ir.constructor.expect("constructor").state_mutability,
        StateMutability::NonPayable
    );
}

#[test]
fn natspec_lookup_canonicalizes_integer_aliases_inside_tuple_arrays() {
    let artifact = json!({"abi":[
        {"type":"function","name":"read","inputs":[{"name":"items","type":"tuple[]","components":[{"name":"n","type":"uint"},{"name":"signed","type":"int[2]"}]}],"outputs":[],"stateMutability":"view"},
        {"type":"event","name":"Changed","inputs":[{"name":"n","type":"uint","indexed":false}],"anonymous":false},
        {"type":"error","name":"Denied","inputs":[{"name":"n","type":"int"}]}
    ],"metadata":{"output":{"userdoc":{
        "methods":{"read((uint256,int256[2])[])":{"notice":"Reads aliases"}},
        "events":{"Changed(uint256)":{"notice":"Changed aliases"}},
        "errors":{"Denied(int256)":{"notice":"Denied aliases"}}
    }}}});
    let ir = parse_artifact("Token", &artifact.to_string()).expect("ABI");
    assert_eq!(
        ir.functions[0]
            .natspec
            .as_ref()
            .and_then(|ns| ns.notice.as_deref()),
        Some("Reads aliases")
    );
    assert_eq!(
        ir.events[0]
            .natspec
            .as_ref()
            .and_then(|ns| ns.notice.as_deref()),
        Some("Changed aliases")
    );
    assert_eq!(
        ir.errors[0]
            .natspec
            .as_ref()
            .and_then(|ns| ns.notice.as_deref()),
        Some("Denied aliases")
    );
}
