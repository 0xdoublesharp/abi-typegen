use super::*;

#[test]
fn fetch_force_rejects_invalid_mutability_before_replacing_an_artifact() {
    let root = tempfile::tempdir().expect("tempdir");
    let input = root.path().join("abi.json");
    let output = root.path().join("out");
    let destination = fetch::artifact_path(&output, "Token");
    std::fs::create_dir_all(destination.parent().expect("parent")).expect("directory");
    std::fs::write(&destination, "old artifact").expect("old artifact");
    for (kind, state) in [
        ("function", "invalid"),
        ("fallback", "view"),
        ("receive", "nonpayable"),
    ] {
        std::fs::write(&input, serde_json::json!([{"type":kind,"name":"read","inputs":[],"outputs":[],"stateMutability":state}]).to_string()).expect("ABI");
        let error = run_fetch(
            FetchSource::File(&input),
            "Token",
            &generated_config(output.clone(), output.join("gen"), Target::Viem),
            true,
        )
        .expect_err("invalid mutability");
        assert!(format!("{error:#}").contains("mutability"), "{error:#}");
        assert_eq!(
            std::fs::read_to_string(&destination).expect("preserved artifact"),
            "old artifact"
        );
    }
}

#[test]
fn elixir_sdk_macro_names_fail_before_cleaning_but_keep_metadata_mode() {
    for name in ["unquote", "unquoteSplicing", "Unquote"] {
        let root = tempfile::tempdir().expect("tempdir");
        let artifacts = root.path().join("artifacts/Token.sol");
        std::fs::create_dir_all(&artifacts).expect("artifacts");
        let abi = serde_json::json!([{"type":"function","name":name,"inputs":[{"name":"x","type":"bool"}],"outputs":[],"stateMutability":"view"}]);
        std::fs::write(
            artifacts.join("Token.json"),
            serde_json::json!({"abi":abi}).to_string(),
        )
        .expect("ABI");
        let output = root.path().join("output");
        std::fs::create_dir(&output).expect("output");
        std::fs::write(output.join("Old.ex"), "preserve").expect("old binding");
        let mut config = generated_config(
            root.path().join("artifacts"),
            output.clone(),
            Target::Elixir,
        );
        let error = run_generate(&config, true).expect_err("unsupported SDK macro name");
        assert!(error.to_string().contains(name), "{error}");
        assert_eq!(
            std::fs::read_to_string(output.join("Old.ex")).expect("preserved"),
            "preserve"
        );
        assert!(!output.join("token.ex").exists());
        config.wrappers = false;
        run_generate(&config, false).expect("metadata remains supported");
        let metadata = std::fs::read_to_string(output.join("token.ex")).expect("metadata");
        assert!(metadata.contains(name));
        assert!(!metadata.contains("use Ethers.Contract"));
    }
}

#[test]
fn diff_reports_output_directory_errors_even_for_an_empty_selection() {
    let root = tempfile::tempdir().expect("tempdir");
    let artifacts = root.path().join("artifacts");
    std::fs::create_dir(&artifacts).expect("empty artifacts");
    let output = root.path().join("output");
    std::fs::write(&output, "ordinary file").expect("output file");
    let config = generated_config(artifacts, output.clone(), Target::Viem);
    let selected = selected_artifacts(&config).expect("empty selection");
    assert!(selected.is_empty());
    let error = collect_diff_entries(&config, &selected).expect_err("not a directory");
    assert!(error.to_string().contains("cannot read"));
    assert!(run_diff(&config).is_err());
    assert_eq!(
        std::fs::read_to_string(output).expect("preserved"),
        "ordinary file"
    );
}

#[test]
fn json_and_diff_accept_current_output_without_rewriting_it() {
    let root = tempfile::tempdir().expect("tempdir");
    let artifacts = root.path().join("artifacts");
    write_target_matrix_artifact(&artifacts, "Token");
    let output = root.path().join("output");
    let config = generated_config(artifacts, output.clone(), Target::Viem);
    run_generate(&config, false).expect("generate");
    let binding = output.join("Token.abi.ts");
    let original = std::fs::read(&binding).expect("binding");
    let modified = std::fs::metadata(&binding)
        .expect("metadata")
        .modified()
        .expect("mtime");
    std::fs::create_dir(output.join("scratch.abi.ts")).expect("unrelated directory");
    run_diff(&config).expect("current output");
    for pretty in [true, false] {
        run_json(&config, pretty).expect("JSON summary");
    }
    let summaries = collect_json_summaries(&config).expect("summaries");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0]["name"], "Token");
    assert_eq!(summaries[0]["functions"], 1);
    assert_eq!(std::fs::read(&binding).expect("unchanged"), original);
    assert_eq!(
        std::fs::metadata(&binding)
            .expect("metadata")
            .modified()
            .expect("mtime"),
        modified
    );
    assert!(output.join("scratch.abi.ts").is_dir());
}

#[test]
fn fetch_rejects_names_that_cannot_be_safe_contract_paths_before_writing() {
    for name in [
        "",
        "../escape",
        "nested/Token",
        "Token\\Nested",
        "9Token",
        "bad-name",
        " Token",
        "Token.sol",
    ] {
        let root = tempfile::tempdir().expect("tempdir");
        let input = root.path().join("input.json");
        std::fs::write(&input, "[]").expect("ABI");
        let output = root.path().join("out");
        std::fs::create_dir(&output).expect("out");
        let sentinel = output.join("keep.txt");
        std::fs::write(&sentinel, "preserve me").expect("sentinel");
        let result = run_fetch(
            FetchSource::File(&input),
            name,
            &generated_config(output.clone(), output.join("gen"), Target::Viem),
            true,
        );
        assert!(result.is_err(), "accepted invalid name {name:?}");
        assert!(
            result
                .expect_err("invalid name")
                .to_string()
                .contains("contract name")
        );
        assert_eq!(
            std::fs::read_to_string(&sentinel).expect("preserved"),
            "preserve me"
        );
        assert_eq!(std::fs::read_dir(&output).expect("entries").count(), 1);
    }
}

#[test]
fn fetch_force_replaces_only_the_selected_valid_artifact() {
    for name in ["Token", "_Token2", "$Token"] {
        let root = tempfile::tempdir().expect("tempdir");
        let input = root.path().join("abi.json");
        std::fs::write(&input, "[]").expect("input");
        let output = root.path().join("out");
        let destination = fetch::artifact_path(&output, name);
        std::fs::create_dir_all(destination.parent().expect("parent")).expect("directory");
        std::fs::write(&destination, "old").expect("old artifact");
        let keep = output.join("unrelated.json");
        std::fs::write(&keep, "keep").expect("other artifact");
        run_fetch(
            FetchSource::File(&input),
            name,
            &generated_config(output.clone(), output.join("gen"), Target::Viem),
            true,
        )
        .expect("forced fetch");
        let value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(destination).expect("artifact")).expect("JSON");
        assert_eq!(value, serde_json::json!({"abi":[]}));
        assert_eq!(
            std::fs::read_to_string(keep).expect("other artifact"),
            "keep"
        );
    }
}

#[test]
fn duplicate_contract_names_fail_before_cleaning_or_writing() {
    let root = tempfile::tempdir().expect("tempdir");
    let artifacts = root.path().join("artifacts");
    for folder in ["a", "b"] {
        write_target_matrix_artifact(&artifacts.join(folder), "Token");
    }
    let output = root.path().join("output");
    std::fs::create_dir(&output).expect("output");
    std::fs::write(output.join("Old.abi.ts"), "keep").expect("old binding");
    let config = generated_config(artifacts, output.clone(), Target::Viem);
    let error = run_generate(&config, true).expect_err("duplicate name");
    assert!(
        error
            .to_string()
            .contains("duplicate contract name 'Token'")
    );
    assert_eq!(
        std::fs::read_to_string(output.join("Old.abi.ts")).expect("preserved"),
        "keep"
    );
    assert_eq!(std::fs::read_dir(output).expect("entries").count(), 1);
}

#[test]
fn check_and_diff_report_unreadable_expected_outputs_as_io_errors() {
    let root = tempfile::tempdir().expect("tempdir");
    let artifacts = root.path().join("artifacts");
    write_target_matrix_artifact(&artifacts, "Token");
    let output = root.path().join("output");
    std::fs::create_dir_all(output.join("Token.abi.ts")).expect("directory at output filename");
    let config = generated_config(artifacts, output.clone(), Target::Viem);
    let selected = selected_artifacts(&config).expect("selection");
    assert!(
        collect_diff_entries(&config, &selected)
            .expect_err("read error")
            .to_string()
            .contains("cannot read")
    );
    assert!(run_check(&config).is_err());
    assert!(
        run_generate(&config, false)
            .expect_err("write error")
            .to_string()
            .contains("cannot read")
    );
    assert!(output.join("Token.abi.ts").is_dir());
}

#[test]
fn clean_keeps_unrelated_directories_and_only_removes_stale_generated_files() {
    let root = tempfile::tempdir().expect("tempdir");
    let output = root.path();
    std::fs::create_dir(output.join("Old.abi.ts")).expect("directory");
    std::fs::write(output.join("README.md"), "keep").expect("README");
    std::fs::write(output.join("Current.abi.ts"), "current").expect("current");
    std::fs::write(output.join("Stale.abi.ts"), GENERATED_HEADER).expect("stale");
    let files = output::Files::from([("Current.abi.ts".into(), Rc::new("current".into()))]);
    let stale = output::stale_files(output, &files).expect("stale");
    assert_eq!(stale, ["Stale.abi.ts"]);
    output::clean(output, &stale).expect("clean");
    assert!(output.join("Old.abi.ts").is_dir());
    assert_eq!(
        std::fs::read_to_string(output.join("README.md")).expect("README"),
        "keep"
    );
    assert_eq!(
        std::fs::read_to_string(output.join("Current.abi.ts")).expect("current"),
        "current"
    );
    assert!(!output.join("Stale.abi.ts").exists());
}

#[test]
fn stale_target_selection_keeps_active_and_unknown_directories() {
    let root = tempfile::tempdir().expect("tempdir");
    for name in ["viem", "q", "my-project"] {
        std::fs::create_dir(root.path().join(name)).expect("directory");
    }
    std::fs::write(root.path().join("ocaml"), "ordinary file").expect("file");
    for name in ["viem/Current.abi.ts", "q/Old.q", "my-project/Old.abi.ts"] {
        std::fs::write(root.path().join(name), GENERATED_HEADER).expect("binding");
    }
    let files = output::Files::from([(
        "viem/Current.abi.ts".into(),
        Rc::new(GENERATED_HEADER.into()),
    )]);
    let stale = output::stale_files(root.path(), &files).expect("stale");
    assert_eq!(stale, ["q/Old.q"]);
    output::clean(root.path(), &stale).expect("clean");
    assert!(root.path().join("viem").is_dir());
    assert!(root.path().join("my-project").is_dir());
    assert_eq!(
        std::fs::read_to_string(root.path().join("ocaml")).expect("file"),
        "ordinary file"
    );
    assert!(!root.path().join("q").exists());
}

#[test]
fn hardhat_config_uses_its_artifact_default_and_honors_cli_overrides() {
    let root = tempfile::tempdir().expect("tempdir");
    let path = root.path().join("hardhat.abi-typegen.toml");
    std::fs::write(&path, "export default {};").expect("JavaScript config");
    let mut config = load_config(&path, true, false).expect("default");
    assert_eq!(config.artifacts_dir, PathBuf::from("artifacts/contracts"));
    apply_overrides(
        &mut config,
        Some(PathBuf::from("custom")),
        None,
        None,
        false,
        None,
    )
    .expect("overrides");
    assert_eq!(config.artifacts_dir, PathBuf::from("custom"));
}

#[test]
fn init_appends_once_without_changing_existing_configuration() {
    let root = tempfile::tempdir().expect("tempdir");
    let path = root.path().join("foundry.toml");
    let original = "[profile.default]\nout = 'custom-out'\n";
    std::fs::write(&path, original).expect("config");
    run_init(&path).expect("append");
    let first = std::fs::read_to_string(&path).expect("new config");
    assert!(first.starts_with(original));
    assert_eq!(first.matches("[abi-typegen]").count(), 1);
    run_init(&path).expect("second init");
    assert_eq!(std::fs::read_to_string(&path).expect("unchanged"), first);
}

#[test]
fn duplicate_cli_targets_are_rendered_once_and_empty_excludes_are_ignored() {
    let mut config = Config::from_toml_str("").expect("config");
    config.targets = vec![Target::Viem, Target::Viem, Target::Yaml];
    let outputs = target_configs(&config);
    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0].0, "viem/");
    assert_eq!(outputs[1].0, "yaml/");
    apply_exclude(&mut config, &Some(", ,*Mock,, I* ,".into()));
    assert_eq!(config.exclude, ["*Mock", "I*"]);
}

#[test]
fn contract_names_similar_to_runtime_headers_keep_both_headers_distinct() {
    let root = tempfile::tempdir().expect("tempdir");
    let artifacts = root.path().join("artifacts");
    write_target_matrix_artifact(&artifacts, "abi_typegen");
    let output = root.path().join("output");
    std::fs::create_dir(&output).expect("output");
    std::fs::write(output.join("README.txt"), "preserve").expect("old header");
    let config = generated_config(artifacts, output.clone(), Target::C);
    run_generate(&config, true).expect("distinct contract and runtime headers");
    assert!(output.join("atg_abi_typegen.h").is_file());
    assert!(output.join("abi_typegen.h").is_file());
    assert_eq!(
        std::fs::read_to_string(output.join("README.txt")).expect("old header"),
        "preserve"
    );
}

#[test]
fn diff_and_json_reject_missing_artifacts_before_creating_output() {
    let root = tempfile::tempdir().expect("tempdir");
    let output = root.path().join("output");
    let config = generated_config(root.path().join("missing"), output.clone(), Target::Viem);
    assert!(
        run_diff(&config)
            .expect_err("missing artifacts")
            .to_string()
            .contains("does not exist")
    );
    assert!(
        run_json(&config, false)
            .expect_err("missing artifacts")
            .to_string()
            .contains("does not exist")
    );
    assert!(!output.exists());
}

#[test]
fn watch_loop_drains_a_burst_and_preserves_unrelated_files() {
    let root = tempfile::tempdir().expect("tempdir");
    let artifacts = root.path().join("artifacts");
    write_target_matrix_artifact(&artifacts, "Token");
    let output = root.path().join("output");
    std::fs::create_dir(&output).expect("output");
    std::fs::write(output.join("README.txt"), "preserve").expect("README");
    let config = generated_config(artifacts, output.clone(), Target::Viem);
    let (tx, rx) = std::sync::mpsc::channel();
    for _ in 0..4 {
        tx.send(Ok(notify::Event::new(notify::EventKind::Any)))
            .expect("event");
    }
    drop(tx);
    watch_loop(&config, &rx);
    run_check(&config).expect("generated output");
    assert_eq!(
        std::fs::read_to_string(output.join("README.txt")).expect("README"),
        "preserve"
    );
}

#[test]
fn discovery_ignores_directories_debug_files_and_empty_contract_names() {
    let root = tempfile::tempdir().expect("tempdir");
    write_target_matrix_artifact(root.path(), "Token");
    let folder = root.path().join("Token.sol");
    for name in ["Token.dbg.json", ".json", "notes.txt"] {
        std::fs::write(folder.join(name), "invalid ABI").expect("ignored file");
    }
    std::fs::create_dir(folder.join("directory.json")).expect("ignored directory");
    let discovered = discover_artifacts(root.path(), &[]).expect("discovery");
    assert_eq!(discovered.len(), 1);
    assert_eq!(discovered[0].0, "Token");
}

#[test]
fn unreal_clean_and_check_track_generated_cpp_files() {
    let root = tempfile::tempdir().expect("tempdir");
    let artifacts = root.path().join("artifacts");
    write_target_matrix_artifact(&artifacts, "Token");
    let output = root.path().join("output");
    let config = generated_config(artifacts, output.clone(), Target::Unreal);
    run_generate(&config, false).expect("generate unreal");
    assert!(output.join("TokenUnreal.cpp").is_file());
    let stale_cpp = output.join("StaleUnreal.cpp");
    std::fs::write(&stale_cpp, "// Generated by abi-typegen. Do not edit.\n").expect("stale cpp");
    assert!(
        run_check(&config).is_err(),
        "check should flag unexpected .cpp file"
    );
    run_generate(&config, true).expect("clean generate");
    assert!(
        !stale_cpp.exists(),
        "clean should remove stale generated .cpp file"
    );
    run_check(&config).expect("check passes after clean");
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn non_utf8_paths_are_ignored_and_preserved_during_discovery_clean_and_diff() {
    use std::os::unix::ffi::OsStringExt;
    let root = tempfile::tempdir().expect("tempdir");
    let artifacts = root.path().join("artifacts");
    write_target_matrix_artifact(&artifacts, "Token");
    let invalid = std::ffi::OsString::from_vec(vec![0xff]);
    let invalid_sol = std::ffi::OsString::from_vec(vec![0xff, b'.', b's', b'o', b'l']);
    std::fs::create_dir(artifacts.join(invalid_sol)).expect("invalid directory");
    std::fs::write(artifacts.join("Token.sol").join(&invalid), "preserve")
        .expect("invalid filename");
    let output = root.path().join("output");
    let config = generated_config(artifacts, output.clone(), Target::Viem);
    run_generate(&config, false).expect("generate");
    std::fs::write(output.join(&invalid), "preserve").expect("non UTF8 output");
    std::fs::create_dir(output.join("notes")).expect("ordinary directory");
    let invalid_target = output.join(std::ffi::OsString::from_vec(vec![0xfe]));
    std::fs::create_dir(&invalid_target).expect("non UTF8 target");
    let artifacts = selected_artifacts(&config).expect("selection");
    assert!(
        collect_diff_entries(&config, &artifacts)
            .expect("diff")
            .is_empty()
    );
    run_generate(&config, true).expect("clean generate");
    run_check(&config).expect("check");
    assert_eq!(
        std::fs::read_to_string(output.join(invalid)).expect("preserved"),
        "preserve"
    );
    assert!(invalid_target.is_dir());
}

#[test]
fn clean_and_diff_switch_layouts_without_touching_handwritten_files() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = generated_config(dir.path().join("out"), dir.path().join("gen"), Target::Viem);
    write_target_matrix_artifact(&config.artifacts_dir, "Token");
    run_generate(&config, false).unwrap();
    let root = &config.out_dir;
    std::fs::create_dir_all(root.join("go/subdir")).unwrap();
    for name in [
        "helpers.py",
        "custom.abi.ts",
        "go/app.go",
        "go/subdir/data.yaml",
    ] {
        std::fs::write(root.join(name), "handwritten").unwrap();
    }
    config.targets = EXPECTED_TARGETS
        .split('|')
        .map(|name| parse_target(name).unwrap())
        .collect();
    assert!(run_check(&config).is_err());
    run_generate(&config, true).unwrap();
    assert!(!root.join("index.ts").exists());
    run_check(&config).unwrap();

    config.targets = vec![Target::Python];
    assert!(run_check(&config).is_err());
    run_generate(&config, true).unwrap();
    run_check(&config).unwrap();
    for name in [
        "helpers.py",
        "custom.abi.ts",
        "go/app.go",
        "go/subdir/data.yaml",
    ] {
        assert_eq!(
            std::fs::read_to_string(root.join(name)).unwrap(),
            "handwritten"
        );
    }
    assert!(root.join("Token.py").is_file());
    assert!(!root.join("go/Token.go").exists());
    for target in EXPECTED_TARGETS.split('|').filter(|name| *name != "go") {
        assert!(!root.join(target).exists(), "left behind {target}");
    }
}

#[test]
fn multi_target_abi_is_rendered_once_per_contract() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = generated_config(dir.path().join("out"), dir.path().join("gen"), Target::Viem);
    config.targets = vec![Target::Viem, Target::Zod, Target::Wagmi];
    write_target_matrix_artifact(&config.artifacts_dir, "Token");
    let (files, _) =
        render_artifacts(&config, &selected_artifacts(&config).unwrap(), None).unwrap();
    for target in ["zod", "wagmi"] {
        assert!(Rc::ptr_eq(
            &files["viem/Token.abi.ts"],
            &files[&format!("{target}/Token.abi.ts")]
        ));
    }
}

#[test]
fn an_invalid_later_destination_does_not_partially_update_output() {
    let dir = tempfile::tempdir().unwrap();
    let config = generated_config(dir.path().join("out"), dir.path().join("gen"), Target::Viem);
    write_target_matrix_artifact(&config.artifacts_dir, "Token");
    std::fs::create_dir_all(config.out_dir.join("index.ts")).unwrap();
    let file = config.out_dir.join("Token.abi.ts");
    std::fs::write(&file, [0xff]).unwrap();
    assert!(run_generate(&config, false).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), [0xff]);
    std::fs::remove_dir(config.out_dir.join("index.ts")).unwrap();
    let diffs = collect_diff_entries(&config, &selected_artifacts(&config).unwrap()).unwrap();
    assert!(diffs.contains(&"M Token.abi.ts".to_string()));
    run_generate(&config, false).unwrap();
    run_check(&config).unwrap();
}

#[cfg(unix)]
#[test]
fn generated_outputs_cannot_follow_links_into_other_projects() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let mut config = generated_config(dir.path().join("out"), dir.path().join("gen"), Target::Viem);
    write_target_matrix_artifact(&config.artifacts_dir, "Token");
    std::fs::create_dir_all(&config.out_dir).unwrap();
    let external = dir.path().join("external");
    std::fs::create_dir(&external).unwrap();
    let sentinel = external.join("Token.abi.ts");
    std::fs::write(&sentinel, GENERATED_HEADER).unwrap();
    symlink(&external, config.out_dir.join("viem")).unwrap();
    symlink(&sentinel, config.out_dir.join("Token.abi.ts")).unwrap();
    assert!(run_generate(&config, true).is_err());
    config.targets.push(Target::Yaml);
    assert!(run_generate(&config, true).is_err());
    config.targets = vec![Target::Yaml];
    run_generate(&config, true).unwrap();
    run_check(&config).unwrap();
    assert_eq!(
        std::fs::read_to_string(&sentinel).unwrap(),
        GENERATED_HEADER
    );
    assert!(config.out_dir.join("Token.abi.ts").is_symlink());
}

#[test]
fn watch_coalesces_the_first_burst_and_ignores_its_own_reads() {
    use notify::event::{AccessKind, AccessMode, Event, EventKind};
    for (changes, expected) in [(0, 0), (4, 1)] {
        let (tx, rx) = std::sync::mpsc::channel();
        for _ in 0..changes {
            tx.send(Ok(Event::new(EventKind::Access(AccessKind::Close(
                AccessMode::Write,
            )))))
            .unwrap();
        }
        for kind in [
            AccessKind::Open(AccessMode::Read),
            AccessKind::Read,
            AccessKind::Close(AccessMode::Read),
        ] {
            tx.send(Ok(Event::new(EventKind::Access(kind)))).unwrap();
        }
        drop(tx);
        let mut runs = 0;
        debounce_changes(&rx, || runs += 1);
        assert_eq!(runs, expected);
    }
}

#[test]
fn init_respects_toml_structure_and_never_appends_toml_to_hardhat() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("foundry.toml");
    for original in [
        "# [abi-typegen]\n",
        "[ 'abi-typegen' ]\ntarget = 'go'\n",
        "abi-typegen.target = 'go'",
    ] {
        std::fs::write(&path, original).unwrap();
        run_init(&path).unwrap();
        let parsed = Config::from_file(&path).unwrap();
        if original.starts_with('#') {
            assert!(
                std::fs::read_to_string(&path)
                    .unwrap()
                    .contains("\n[abi-typegen]\n")
            );
        } else {
            assert_eq!(parsed.target(), &Target::Go);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
    }
    let config = load_config(&path, true, true).unwrap();
    assert_eq!(config.artifacts_dir, Path::new("artifacts/contracts"));
    assert_eq!(config.target(), &Target::Go);
    std::fs::write(&path, "invalid [").unwrap();
    assert!(run_init(&path).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "invalid [");
    let path = dir.path().join("hardhat.config.ts");
    std::fs::write(&path, "export default {};").unwrap();
    assert!(
        run(Cli {
            command: Commands::Init,
            config: Some(path.clone()),
            hardhat: true
        })
        .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "export default {};"
    );
    assert!(Cli::try_parse_from(["abi-typegen", "forge-install", "--shell", "shark"]).is_err());
}

#[test]
fn missing_or_empty_contract_names_cannot_replace_a_valid_selection() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = generated_config(dir.path().join("out"), dir.path().join("gen"), Target::Viem);
    write_target_matrix_artifact(&config.artifacts_dir, "Token");
    run_generate(&config, true).unwrap();
    assert!(apply_contracts(&mut config, &[" ".into()]).is_err());
    config.contracts = vec!["Token".into(), "UnknownToken".into()];
    assert!(
        run_generate(&config, true)
            .unwrap_err()
            .to_string()
            .contains("UnknownToken")
    );
    assert!(run_check(&config).is_err());
    assert!(config.out_dir.join("Token.abi.ts").is_file());
    config.contracts.clear();
    write_target_matrix_artifact(&config.artifacts_dir, "Bad-Name");
    assert!(run_generate(&config, true).is_err());
    assert!(!config.out_dir.join("Bad-Name.abi.ts").exists());
}

#[test]
fn versioned_artifacts_use_plain_names_and_never_guess_between_compilers() {
    let root = tempfile::tempdir().unwrap();
    let mut config = generated_config(
        root.path().join("out"),
        root.path().join("gen"),
        Target::Viem,
    );
    write_target_matrix_artifact(&config.artifacts_dir, "Keep");
    let dir = config.artifacts_dir.join("IERC20.sol");
    std::fs::create_dir_all(&dir).unwrap();
    let first = dir.join("IERC20.0.8.19.json");
    std::fs::write(&first, TARGET_MATRIX_ARTIFACT_JSON).unwrap();
    config.contracts = vec!["IERC20".into()];
    run_generate(&config, false).unwrap();
    run_check(&config).unwrap();
    assert_file_contains(&config.out_dir.join("IERC20.abi.ts"), "balanceOf");
    assert_eq!(
        collect_json_summaries(&config).unwrap()[0]["name"],
        "IERC20"
    );
    std::fs::write(dir.join("IERC20.0.8.20.json"), r#"{"abi":[]}"#).unwrap();
    assert!(selected_artifacts(&config).is_err());
    config.contracts.clear();
    assert_eq!(selected_artifacts(&config).unwrap().len(), 1);
    assert!(run_generate(&config, true).is_err());
    assert!(config.out_dir.join("IERC20.abi.ts").exists());
    config.exclude = vec!["IERC20.0.8.20".into()];
    run_generate(&config, true).unwrap();
    assert_file_contains(&config.out_dir.join("IERC20.abi.ts"), "balanceOf");
    config.exclude.clear();
    std::fs::write(dir.join("IERC20.json"), r#"{"abi":[]}"#).unwrap();
    run_generate(&config, true).unwrap();
    run_check(&config).unwrap();
    assert_file_contains(&config.out_dir.join("IERC20.abi.ts"), "IERC20Abi = []");
    for name in [
        "Bad.0.1",
        "Bad.1..2",
        "Bad.v0.1.2",
        "Bad.1.2.3.4",
        "Bad.",
        "Bad.1.2.3.",
        "Bad.a b",
        "Bad.a.b",
    ] {
        assert_eq!(artifact_contract_name(name), name);
    }
}

#[test]
fn compiler_profile_artifacts_use_the_contract_name() {
    let root = tempfile::tempdir().unwrap();
    let mut config = generated_config(
        root.path().join("out"),
        root.path().join("gen"),
        Target::Viem,
    );
    let dir = config.artifacts_dir.join("Shared.sol");
    std::fs::create_dir_all(&dir).unwrap();
    let versioned = dir.join("Shared.0.8.20.via-ir.json");
    std::fs::write(&versioned, TARGET_MATRIX_ARTIFACT_JSON).unwrap();
    run_generate(&config, true).unwrap();
    assert_file_contains(&config.out_dir.join("Shared.abi.ts"), "balanceOf");

    // Two profiles can expose different ABIs, so neither one is a safe default.
    let profile = dir.join("Shared.via-ir.json");
    std::fs::write(&profile, r#"{"abi":[]}"#).unwrap();
    assert!(selected_artifacts(&config).unwrap().is_empty());
    assert!(run_generate(&config, true).is_err());
    config.contracts = vec!["Shared".into()];
    assert!(selected_artifacts(&config).is_err());
    config.exclude = vec!["Shared.0.8.20.via-ir".into()];
    assert_eq!(selected_artifacts(&config).unwrap()[0].1, profile);

    config.exclude.clear();
    let plain = dir.join("Shared.json");
    std::fs::write(&plain, TARGET_MATRIX_ARTIFACT_JSON).unwrap();
    assert_eq!(
        selected_artifacts(&config).unwrap(),
        [("Shared".into(), plain)]
    );
}

#[test]
fn foundry_extra_output_files_are_not_contracts() {
    let root = tempfile::tempdir().unwrap();
    let config = generated_config(
        root.path().join("out"),
        root.path().join("gen"),
        Target::Viem,
    );
    write_target_matrix_artifact(&config.artifacts_dir, "Token");
    let dir = config.artifacts_dir.join("Token.sol");
    for (name, content) in [
        ("Token.abi.json", "[]"),
        ("Token.metadata.json", r#"{"output":{"abi":[]}}"#),
        ("Token.legacyAssembly.json", "{}"),
        ("Token.0.8.20.metadata.json", "{}"),
        ("Token.0.8.20.via-ir.abi.json", "[]"),
    ] {
        std::fs::write(dir.join(name), content).unwrap();
    }
    run_generate(&config, true).unwrap();
    run_check(&config).unwrap();
    assert_eq!(
        selected_artifacts(&config).unwrap(),
        [("Token".into(), dir.join("Token.json"))]
    );
}

#[test]
fn fetch_skips_invalid_or_ambiguous_companions_but_rejects_import_collisions() {
    let root = tempfile::tempdir().unwrap();
    let config = generated_config(
        root.path().join("out"),
        root.path().join("gen"),
        Target::Viem,
    );
    let input = root.path().join("abi.json");
    std::fs::write(&input, "[]").unwrap();
    write_target_matrix_artifact(&config.artifacts_dir, "Keep");
    write_target_matrix_artifact(&config.artifacts_dir, "Bad-Name");
    for folder in ["a", "b"] {
        write_target_matrix_artifact(&config.artifacts_dir.join(folder), "Clash");
    }
    write_target_matrix_artifact(&config.artifacts_dir, "Invalid");
    std::fs::write(
        fetch::artifact_path(&config.artifacts_dir, "Invalid"),
        "bad JSON",
    )
    .unwrap();
    run_fetch(FetchSource::File(&input), "Token", &config, false).unwrap();
    let index = std::fs::read_to_string(config.out_dir.join("index.ts")).unwrap();
    assert!(index.contains("Token") && index.contains("Keep"));
    assert!(!index.contains("Clash") && !index.contains("Invalid") && !index.contains("Bad-Name"));
    assert!(run_generate(&config, false).is_err());
    assert!(run_fetch(FetchSource::File(&input), "Clash", &config, false).is_err());
    assert!(!fetch::artifact_path(&config.artifacts_dir, "Clash").exists());
    assert_eq!(
        std::fs::read_to_string(config.out_dir.join("index.ts")).unwrap(),
        index
    );
}

#[test]
fn fetch_accepts_companion_filters_and_always_includes_the_import() {
    let root = tempfile::tempdir().unwrap();
    let artifacts = root.path().join("out");
    for name in ["Keep", "Skip", "Extra"] {
        write_target_matrix_artifact(&artifacts, name);
    }
    let config = root.path().join("test.toml");
    let generated = root.path().join("generated");
    std::fs::write(&config, format!("[abi-typegen]\nout = {generated:?}\n")).unwrap();
    let input = root.path().join("abi.json");
    std::fs::write(&input, "[]").unwrap();
    let cli = Cli::try_parse_from([
        "abi-typegen",
        "--config",
        config.to_str().unwrap(),
        "fetch",
        "--artifacts",
        artifacts.to_str().unwrap(),
        "--name",
        "Token",
        "--file",
        input.to_str().unwrap(),
        "--contracts",
        "Keep,Skip",
        "--exclude",
        "Skip,Token",
    ])
    .unwrap();
    run(cli).unwrap();
    let index = std::fs::read_to_string(generated.join("index.ts")).unwrap();
    assert!(index.contains("Token") && index.contains("Keep"));
    assert!(!index.contains("Skip") && !index.contains("Extra"));
}

#[cfg(unix)]
#[test]
fn init_preserves_relative_symlinks_and_reports_dangling_targets() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("foundry.toml");
    let shared = root.path().join("shared.toml");
    std::os::unix::fs::symlink("shared.toml", &config).unwrap();
    let error = run_init(&config).unwrap_err();
    assert!(error.to_string().contains("configuration symlink"));
    assert!(config.is_symlink() && !shared.exists());
    std::fs::write(&shared, "[profile.default]\n").unwrap();
    run_init(&config).unwrap();
    run_init(&config).unwrap();
    assert!(config.is_symlink());
    let updated = std::fs::read_to_string(&shared).unwrap();
    assert!(updated.starts_with("[profile.default]"));
    assert_eq!(updated.matches("[abi-typegen]").count(), 1);
}

#[test]
fn fetching_two_contracts_preserves_shared_indexes_and_checks_collisions_before_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = generated_config(dir.path().join("out"), dir.path().join("gen"), Target::Viem);
    config.targets.push(Target::Rust);
    let input = dir.path().join("abi.json");
    std::fs::write(&input, "[]").unwrap();
    for name in ["Token", "IToken"] {
        run_fetch(FetchSource::File(&input), name, &config, false).unwrap();
    }
    run_check(&config).unwrap();
    for file in ["viem/index.ts", "rust/mod.rs"] {
        assert_file_contains(&config.out_dir.join(file), "Token");
        assert_file_contains(&config.out_dir.join(file), "IToken");
    }
    config.targets.push(Target::Solidity);
    let token = fetch::artifact_path(&config.artifacts_dir, "Token");
    let original = std::fs::read(&token).unwrap();
    std::fs::write(&input, TARGET_MATRIX_ARTIFACT_JSON).unwrap();
    assert!(run_fetch(FetchSource::File(&input), "Token", &config, true).is_err());
    assert_eq!(std::fs::read(token).unwrap(), original);
}

#[cfg(unix)]
#[test]
fn discovery_skips_nested_symlinks_and_fetch_refuses_linked_destinations() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let config = generated_config(dir.path().join("out"), dir.path().join("gen"), Target::Viem);
    write_target_matrix_artifact(&config.artifacts_dir, "Token");
    symlink(&config.artifacts_dir, config.artifacts_dir.join("loop")).unwrap();
    let other = dir.path().join("external");
    std::fs::create_dir(&other).unwrap();
    symlink(&other, config.artifacts_dir.join("Other.sol")).unwrap();
    assert_eq!(selected_artifacts(&config).unwrap().len(), 1);
    let input = dir.path().join("abi.json");
    std::fs::write(&input, "[]").unwrap();
    assert!(run_fetch(FetchSource::File(&input), "Other", &config, true).is_err());
    assert!(!other.join("Other.json").exists());
}

#[test]
fn clean_handles_case_only_contract_renames_and_rejects_ambiguous_output() {
    let root = tempfile::tempdir().unwrap();
    let config = generated_config(
        root.path().join("out"),
        root.path().join("gen"),
        Target::Viem,
    );
    write_target_matrix_artifact(&config.artifacts_dir, "Book");
    run_generate(&config, true).unwrap();
    std::fs::remove_file(config.artifacts_dir.join("Book.sol/Book.json")).unwrap();
    write_target_matrix_artifact(&config.artifacts_dir, "BOOK");
    assert!(run_check(&config).is_err());
    run_generate(&config, true).unwrap();
    assert_file_contains(&config.out_dir.join("BOOK.abi.ts"), "export const BOOKAbi");
    let names: HashSet<_> = std::fs::read_dir(&config.out_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(
        names.contains("BOOK.abi.ts") && names.contains("BOOK.viem.ts"),
        "{names:?}"
    );
    assert!(!names.contains("Book.abi.ts") && !names.contains("Book.viem.ts"));
    run_check(&config).unwrap();
    // A case-only mismatch must also be noticed if the contents match.
    std::fs::rename(
        config.out_dir.join("BOOK.abi.ts"),
        config.out_dir.join("Book.abi.ts"),
    )
    .unwrap();
    assert!(run_check(&config).is_err());
    run_generate(&config, true).unwrap();
    run_check(&config).unwrap();
    write_target_matrix_artifact(&config.artifacts_dir.join("duplicate"), "Book");
    assert!(run_generate(&config, true).is_err());
}

#[cfg(unix)]
#[test]
fn regeneration_preserves_permissions_and_never_truncates_other_hard_links() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let config = generated_config(
        root.path().join("out"),
        root.path().join("gen"),
        Target::Viem,
    );
    write_target_matrix_artifact(&config.artifacts_dir, "Book");
    std::fs::create_dir(&config.out_dir).unwrap();
    let file = config.out_dir.join("Book.abi.ts");
    let link = root.path().join("original");
    let barrel = config.out_dir.join("index.ts");
    std::fs::write(&file, "original").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::hard_link(&file, &link).unwrap();
    std::fs::write(&barrel, "locked").unwrap();
    std::fs::set_permissions(&barrel, std::fs::Permissions::from_mode(0o444)).unwrap();
    assert!(run_generate(&config, true).is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "original");
    std::fs::remove_file(&barrel).unwrap();
    run_generate(&config, true).unwrap();
    run_check(&config).unwrap();
    assert_eq!(std::fs::read_to_string(&link).unwrap(), "original");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
