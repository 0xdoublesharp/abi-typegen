use abi_typegen_codegen::{ethers, ethers5, viem, wagmi, web3js, zod};
use abi_typegen_core::parser::parse_artifact;

#[test]
fn colliding_typescript_parameter_names_remain_distinct() {
    let ir = parse_artifact("Cases", r#"{"abi":[{"type":"function","name":"run","stateMutability":"nonpayable","inputs":[{"name":"class","type":"uint256"},{"name":"_class","type":"bool"}],"outputs":[] }]}"#).unwrap();
    for rendered in [
        ethers::render_ethers_file(&ir),
        ethers5::render_ethers5_file(&ir),
    ] {
        assert!(rendered.contains("_class2: boolean"), "{rendered}");
    }
    assert!(viem::render_viem_file(&ir).contains("_class2: boolean"));
    assert!(wagmi::render_wagmi_file(&ir).contains("args._class2"));
    assert!(web3js::render_web3js_file(&ir).contains("_class2: boolean"));
    assert!(zod::render_zod_file(&ir).contains("_class2: z.boolean()"));
}

#[test]
fn normalized_export_names_do_not_collide() {
    let ir = parse_artifact("Cases", r#"{"abi":[{"type":"function","name":"foo_bar","stateMutability":"nonpayable","inputs":[{"name":"amount","type":"uint256"}],"outputs":[]},{"type":"function","name":"fooBar","stateMutability":"nonpayable","inputs":[{"name":"enabled","type":"bool"}],"outputs":[] }]}"#).unwrap();
    assert!(viem::render_viem_file(&ir).contains("CasesFooBar2Params"));
    assert!(zod::render_zod_file(&ir).contains("CasesFooBar2ParamsSchema"));
}

#[test]
fn tuple_input_properties_keep_abi_names() {
    let ir = parse_artifact("Cases", r#"{"abi":[{"type":"function","name":"run","stateMutability":"nonpayable","inputs":[{"name":"item","type":"tuple","components":[{"name":"class","type":"uint256"},{"name":"_class","type":"bool"}]}],"outputs":[] }]}"#).unwrap();
    for rendered in [
        ethers::render_ethers_file(&ir),
        ethers5::render_ethers5_file(&ir),
    ] {
        assert!(
            rendered.contains("{ class: BigNumberish; _class: boolean"),
            "{rendered}"
        );
    }
    assert!(viem::render_viem_file(&ir).contains("{ class: bigint; _class: boolean"));
    assert!(zod::render_zod_file(&ir).contains("{ class: z.bigint()"));
}

#[test]
fn tuple_output_properties_keep_abi_names() {
    let ir = parse_artifact("Cases", r#"{"abi":[{"type":"function","name":"read","stateMutability":"view","inputs":[],"outputs":[{"name":"item","type":"tuple","components":[{"name":"class","type":"uint256"},{"name":"_class","type":"bool"}]}]}]}"#).unwrap();
    assert!(ethers::render_ethers_file(&ir).contains("{ class: bigint; _class: boolean }"));
    assert!(ethers5::render_ethers5_file(&ir).contains("{ class: BigNumber; _class: boolean }"));
}

#[test]
fn ethers_keeps_sdk_methods_and_binds_colliding_aliases() {
    let ir = parse_artifact(
        "Bridge",
        r#"{"abi":[
        {"type":"function","name":"connect","inputs":[{"type":"address"}]},
        {"type":"function","name":"connectFn","inputs":[]},
        {"type":"function","name":"filters","inputs":[]},
        {"type":"function","name":"get","inputs":[{"type":"address"}]},
        {"type":"function","name":"get","inputs":[{"type":"bool"}]}
    ]}"#,
    )
    .unwrap();
    let e6 = ethers::render_ethers_file(&ir);
    assert!(
        e6.contains(r#"getAddress_2: target.getFunction("get(address)")"#),
        "{e6}"
    );
    assert!(
        e6.contains(r#"connectFn_2: target.getFunction("connect(address)")"#),
        "{e6}"
    );
    let e5 = ethers5::render_ethers5_file(&ir);
    assert!(
        e5.contains(r#"getAddress: contract["get(address)"]"#),
        "{e5}"
    );
    assert!(
        e5.contains(r#"connectFn_2: contract["connect(address)"]"#),
        "{e5}"
    );
    for rendered in [e5, e6] {
        assert!(rendered.contains("filtersFn(overrides?:"), "{rendered}");
        assert!(
            rendered.contains("Contract.prototype.connect.call(")
                && rendered.contains("Contract.prototype.attach.call("),
            "{rendered}"
        );
        assert!(
            rendered.contains("return attachAliases(contract);"),
            "{rendered}"
        );
    }
}

#[test]
fn ethers_tuples_only_offer_runtime_accessible_properties() {
    let ir = parse_artifact("Bridge", r#"{"abi":[
        {"type":"function","name":"check","stateMutability":"view","inputs":[
            {"name":"part","type":"tuple","components":[{"name":"x","type":"uint256"},{"name":"","type":"bool"}]},
            {"name":"dup","type":"tuple","components":[{"name":"x","type":"bool"},{"name":"x","type":"bool"}]}
        ],"outputs":[{"name":"x","type":"bool"},{"name":"x","type":"bool"},{"name":"unique","type":"bool"}]}
    ]}"#).unwrap();
    for rendered in [
        ethers::render_ethers_file(&ir),
        ethers5::render_ethers5_file(&ir),
    ] {
        assert!(
            rendered.contains("part: [BigNumberish, boolean], dup: [boolean, boolean]"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Promise<[boolean, boolean, boolean] & { unique: boolean }>"),
            "{rendered}"
        );
    }
}

#[test]
fn large_and_nested_fixed_arrays_keep_length_without_unbounded_expansion() {
    let ir = parse_artifact(
        "Vector",
        r#"{"abi":[
        {"type":"function","name":"set","stateMutability":"nonpayable","inputs":[
            {"name":"xs","type":"bool[1000000000][]"},
            {"name":"ys","type":"bool[100][100][100]"}],"outputs":[]},
        {"type":"function","name":"get","stateMutability":"view","inputs":[],
         "outputs":[{"type":"bool[1000000000][]"}]}
    ]}"#,
    )
    .unwrap();
    for rendered in [
        ethers::render_ethers_file(&ir),
        ethers5::render_ethers5_file(&ir),
    ] {
        assert_eq!(
            rendered
                .matches("(Array<boolean> & { readonly length: 1000000000 })[]")
                .count(),
            2
        );
        assert!(rendered.contains("extends infer T ? [T, T,"), "{rendered}");
        assert!(rendered.len() < 10_000);
    }
    for rendered in [viem::render_viem_file(&ir), wagmi::render_wagmi_file(&ir)] {
        assert!(
            rendered.contains("ReadonlyArray<boolean> & { readonly length: 1000000000 }"),
            "{rendered}"
        );
        assert!(
            rendered.contains("extends infer T ? readonly [T, T,"),
            "{rendered}"
        );
        assert!(rendered.len() < 10_000);
    }
    let schema = zod::render_zod_file(&ir);
    assert!(schema.contains("z.array(fixedArray(z.boolean(), 1000000000))"));
    assert!(schema.contains("fixedArray(fixedArray(z.tuple(["));
    assert_eq!(schema.matches("function fixedArray<").count(), 1);
    assert!(schema.contains("z.array(item).length(size)"));
    assert!(schema.len() < 10_000);
}

#[test]
fn ethers_named_nested_outputs_do_not_double_in_size_at_each_level() {
    let mut component = serde_json::json!({"name":"flag", "type":"bool"});
    for _ in 0..16 {
        component = serde_json::json!({"name":"inner","type":"tuple","components":[component]});
    }
    let artifact = serde_json::json!({"abi":[{"type":"function","name":"get","stateMutability":"view","inputs":[],"outputs":[component]}]});
    let ir = parse_artifact("Nested", &artifact.to_string()).unwrap();
    for rendered in [
        ethers::render_ethers_file(&ir),
        ethers5::render_ethers5_file(&ir),
    ] {
        assert!(rendered.contains("T & { inner: T[0] }"));
        assert!(rendered.contains("flag: boolean"));
        assert!(rendered.len() < 16_384);
    }
}

#[test]
fn wagmi_hooks_use_exact_overloads_and_distinct_read_cache_keys() {
    let ir = parse_artifact("Book", r#"{"abi":[
        {"type":"function","name":"quote","stateMutability":"view","inputs":[{"name":"id","type":"uint32"}],"outputs":[{"type":"bool"}]},
        {"type":"error","name":"BadPrice","inputs":[]},
        {"type":"function","name":"quote","stateMutability":"view","inputs":[{"name":"id","type":"uint16"}],"outputs":[{"type":"uint256"}]},
        {"type":"function","name":"quote","stateMutability":"payable","inputs":[{"name":"id","type":"uint8"}],"outputs":[]},
        {"type":"error","name":"Expired","inputs":[]}
    ]}"#).unwrap();
    let rendered = wagmi::render_wagmi_file(&ir);
    assert!(rendered.contains("const contractErrors = [BookAbi[1], BookAbi[4]] as const;"));
    assert!(!rendered.contains("BookAbi.filter("));
    for (bits, index) in [(32, 0), (16, 2), (8, 3)] {
        let abi = format!("_useBookQuoteUint{bits}Abi");
        assert!(
            rendered.contains(&format!(
                "const {abi} = [BookAbi[{index}], ...contractErrors] as const;"
            )),
            "{rendered}"
        );
        assert!(rendered.contains(&format!("abi: {abi},")), "{rendered}");
    }
    assert!(rendered.contains("scopeKey: 'quote(uint32)'"));
    assert!(rendered.contains("scopeKey: 'quote(uint16)'"));
    assert_eq!(rendered.matches("scopeKey:").count(), 2);
    assert!(!rendered.contains("abi: BookAbi,"));
}

#[test]
fn repeated_event_signatures_keep_named_filters_and_emit_each_overload_once() {
    let ir = parse_artifact(
        "Book",
        r#"{"abi":[
        {"type":"event","name":"Moved","inputs":[{"name":"id","type":"uint256","indexed":true}]},
        {"type":"event","name":"Moved","inputs":[{"name":"other","type":"uint","indexed":true}]},
        {"type":"event","name":"Quote","inputs":[{"name":"id","type":"uint16","indexed":true}]},
        {"type":"event","name":"Quote","inputs":[{"name":"id","type":"uint32","indexed":true}]},
        {"type":"event","name":"Quote","inputs":[{"name":"value","type":"uint16","indexed":true}]}
    ]}"#,
    )
    .unwrap();
    for rendered in [
        ethers::render_ethers_file(&ir),
        ethers5::render_ethers5_file(&ir),
    ] {
        assert_eq!(rendered.matches("    Moved(").count(), 1);
        assert_eq!(rendered.matches(r#""Quote(uint16)"("#).count(), 1);
        assert_eq!(rendered.matches(r#""Quote(uint32)"("#).count(), 1);
    }
    let rendered = wagmi::render_wagmi_file(&ir);
    assert_eq!(rendered.matches("eventName: 'Moved'").count(), 1);
    assert_eq!(rendered.matches("log.eventName === 'Quote'").count(), 1);
}

#[test]
fn overloaded_events_only_use_unambiguous_sdk_filters() {
    let ir = parse_artifact(
        "Book",
        r#"{"abi":[
        {"type":"event","name":"Quote","inputs":[{"name":"id","type":"uint16","indexed":true}]},
        {"type":"event","name":"Quote","inputs":[{"name":"id","type":"uint32","indexed":true}]},
        {"type":"event","name":"Other","inputs":[]}
    ]}"#,
    )
    .unwrap();
    for rendered in [
        ethers::render_ethers_file(&ir),
        ethers5::render_ethers5_file(&ir),
    ] {
        assert!(rendered.contains(r#""Quote(uint16)"("#));
        assert!(rendered.contains(r#""Quote(uint32)"("#));
        assert!(!rendered.contains("    Quote("));
        assert!(rendered.contains("    Other("));
    }
    let rendered = wagmi::render_wagmi_file(&ir);
    assert_eq!(rendered.matches("function useBookQuoteEvent(").count(), 1);
    assert!(rendered.contains("if (log.eventName === 'Quote') listener(log);"));
    assert!(!rendered.contains("eventName: 'Quote'"));
    assert!(rendered.contains("eventName: 'Other'"));
}
