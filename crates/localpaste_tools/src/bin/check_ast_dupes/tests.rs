//! Unit tests for check-ast-dupes CLI validation and workflow guarantees.

use super::*;
use tempfile::TempDir;

fn write_file(path: &Path, content: &str) {
    fs::write(path, content).expect("write fixture file");
}

fn base_args(root: PathBuf) -> Args {
    Args {
        root,
        threshold: 0.78,
        near_miss_threshold: 0.70,
        k: 5,
        min_nodes: 28,
        top: 60,
        near_miss_top: 25,
        max_dead: 80,
        include_tests: false,
        include_pub: false,
        allow_parse_errors: false,
        fail_on_findings: false,
    }
}

#[test]
fn jaccard_is_stable() {
    let left = HashSet::from([1u64, 2u64, 3u64]);
    let right = HashSet::from([2u64, 3u64, 4u64]);
    let (score, overlap, union) = jaccard(&left, &right);
    assert!((score - 0.5).abs() < f64::EPSILON);
    assert_eq!(overlap, 2);
    assert_eq!(union, 4);
}

#[test]
fn infer_base_module_handles_mod_file() {
    let module = infer_base_module(Path::new("crates/localpaste_gui/src/app/mod.rs"));
    assert_eq!(
        module,
        vec!["localpaste_gui".to_string(), "app".to_string()]
    );
}

#[test]
fn fail_on_findings_accounts_for_near_miss_only_results() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("src");
    fs::create_dir_all(&root).expect("create src dir");
    let file = root.join("lib.rs");
    write_file(
        &file,
        r#"
        pub fn alpha(v: i32) -> i32 { v + 1 }
        pub fn beta(v: i32) -> i32 { v * 2 }
        "#,
    );

    let mut args = base_args(root);
    args.threshold = 1.0;
    args.near_miss_threshold = 0.0;
    args.k = 1;
    args.min_nodes = 1;
    args.near_miss_top = 0;
    args.fail_on_findings = true;

    let err = run(args).expect_err("near-miss findings should fail when requested");
    assert!(
        err.contains("findings detected"),
        "unexpected error: {}",
        err
    );
}

#[test]
fn parse_errors_fail_by_default_and_can_be_explicitly_allowed() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("src");
    fs::create_dir_all(&root).expect("create src dir");
    write_file(root.join("good.rs").as_path(), "pub fn ok() -> i32 { 1 }");
    write_file(
        root.join("bad.rs").as_path(),
        "pub fn broken( { let x = 1; }",
    );

    let args = base_args(root.clone());
    let err = run(args).expect_err("parse errors should fail by default");
    assert!(
        err.contains("parse errors detected"),
        "unexpected error: {}",
        err
    );

    let mut allow_args = base_args(root.clone());
    allow_args.allow_parse_errors = true;
    run(allow_args).expect("allow-parse-errors should continue past parse failures");

    fs::remove_file(root.join("good.rs")).expect("remove the sole parseable fixture");
    let mut no_functions = base_args(root);
    no_functions.allow_parse_errors = true;
    assert!(run(no_functions)
        .unwrap_err()
        .contains("no function-like bodies"));
}

#[test]
fn parse_errors_in_test_only_files_are_reported_without_including_test_bodies() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("src");
    fs::create_dir_all(root.join("tests")).unwrap();
    write_file(
        &root.join("lib.rs"),
        "#[cfg(test)] mod support; pub fn good() {}",
    );
    write_file(&root.join("support.rs"), "fn broken( {");
    write_file(&root.join("tests/broken.rs"), "fn broken( {");
    for dir in ["target", ".git"] {
        fs::create_dir_all(root.join(dir)).unwrap();
        write_file(&root.join(dir).join("generated.rs"), "fn broken( {");
    }
    assert_eq!(collect_rust_files(&root, &[]).unwrap().len(), 5);
    let files = collect_rust_files(&root, EXCLUDED_DIRS).unwrap();
    assert_eq!(files.len(), 3);
    for include_tests in [false, true] {
        let scan = scan_sources(temp.path(), &root, files.clone(), 5, include_tests);
        assert_eq!(scan.parse_errors.len(), 2);
        assert_eq!(scan.functions.len(), 1);
    }
    let args = base_args(root.clone());
    assert!(run(args).unwrap_err().contains("parse errors detected (2)"));
    let mut args = base_args(root);
    args.allow_parse_errors = true;
    run(args).expect("explicit override permits partial audit");
}

#[test]
fn checkout_under_tests_directory_keeps_production_bodies_in_the_audit() {
    let temp = TempDir::new().expect("temp dir");
    let checkout = temp.path().join("tests/checkout");
    let root = checkout.join("src");
    fs::create_dir_all(root.join("tests")).unwrap();
    write_file(&root.join("lib.rs"), "fn production_helper() {}");
    write_file(&root.join("tests/support.rs"), "fn test_helper() {}");
    let files = collect_rust_files(&root, EXCLUDED_DIRS).unwrap();
    let scan = scan_sources(temp.path(), &root, files.clone(), 5, false);
    assert_eq!(scan.functions.len(), 1);
    assert_eq!(scan.functions[0].simple_name, "production_helper");
    assert!(!scan.functions[0].has_cfg);
    let with_tests = scan_sources(temp.path(), &root, files, 5, true);
    assert_eq!(with_tests.functions.len(), 2);
    assert!(
        with_tests
            .functions
            .iter()
            .find(|info| info.simple_name == "test_helper")
            .unwrap()
            .has_cfg
    );
    let mut args = base_args(root);
    args.max_dead = 0;
    args.fail_on_findings = true;
    assert!(run(args).unwrap_err().contains("findings detected"));
}

#[test]
fn parse_helpers_reject_out_of_range_values() {
    assert!(parse_unit_interval("1.1").is_err());
    assert!(parse_positive_usize("0").is_err());
}

#[test]
fn test_module_context_applies_to_inline_and_external_helpers() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("src");
    fs::create_dir_all(root.join("fixtures")).expect("create fixture directory");
    write_file(
        &root.join("lib.rs"),
        r#"
        #[cfg(test)]
        mod resolver_checks {
            fn test_helper() {}
            #[test] fn uses_helper() { test_helper(); }
        }
        #[cfg(test)]
        #[path = "fixtures/support.rs"]
        mod fixture_support;
        pub struct State;
        #[cfg(test)]
        impl State {
            fn test_method() { fixture_support::setup(); }
        }
        "#,
    );
    write_file(
        &root.join("fixtures/support.rs"),
        "mod nested; pub(crate) fn setup() { nested::setup_nested(); }",
    );
    write_file(
        &root.join("fixtures/nested.rs"),
        "pub(crate) fn setup_nested() {}",
    );

    let mut args = base_args(root.clone());
    args.fail_on_findings = true;
    let error = run(args).expect_err("production audit contains no eligible function bodies");
    assert!(error.contains("no function-like bodies"));
    let files = collect_rust_files(&root, EXCLUDED_DIRS).expect("collect fixtures");
    let scan = scan_sources(temp.path(), &root, files.clone(), 5, false);
    assert!(scan.functions.is_empty());
    let scan = scan_sources(temp.path(), &root, files, 5, true);
    assert_eq!(scan.functions.len(), 5);
    assert!(scan.functions.iter().all(|info| info.has_cfg));

    write_file(&root.join("unused.rs"), "fn unused_production_helper() {}");
    let mut args = base_args(root);
    args.fail_on_findings = true;
    let error = run(args).expect_err("real unreferenced helpers must still fail");
    assert!(error.contains("findings detected"));
}

#[test]
fn attribute_callback_refs_preserve_live_callbacks_without_masking_unrelated_symbols() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("src");
    fs::create_dir_all(&root).expect("create fixture directory");
    write_file(
        &root.join("main.rs"),
        r#"
        #[derive(Default)]
        struct Defaults;
        #[allow(dead_code)]
        struct Allowed;
        struct Args {
            #[arg(value_parser = callbacks::parse_limit)]
            limit: usize,
            #[serde(default = "callbacks::parse_default")]
            defaulted: usize,
        }
        #[cfg_attr(any(unix, default = "condition_only"), serde(default = "callbacks::parse_cfg_default"))]
        struct CfgDefault;
        #[cfg(test)]
        struct TestOnly {
            #[arg(value_parser = only_test_callback)]
            value: usize,
        }
        mod callbacks {
            pub(crate) fn parse_limit(raw: &str) -> usize { raw.len() }
            pub(crate) fn parse_default() -> usize { 1 }
            pub(crate) fn parse_cfg_default() -> usize { 2 }
        }
        fn Default() {}
        fn dead_code() {}
        fn condition_only() {}
        fn only_test_callback(raw: &str) -> usize { raw.len() }
        fn main() {}
        "#,
    );
    let mut scan = scan_sources(
        temp.path(),
        &root,
        collect_rust_files(&root, EXCLUDED_DIRS).unwrap(),
        5,
        false,
    );
    let callback_refs = HashSet::from([
        "parse_cfg_default".to_string(),
        "parse_default".to_string(),
        "parse_limit".to_string(),
    ]);
    assert_eq!(scan.attribute_refs, callback_refs);
    let include_tests = scan_sources(
        temp.path(),
        &root,
        collect_rust_files(&root, EXCLUDED_DIRS).unwrap(),
        5,
        true,
    );
    assert_eq!(include_tests.attribute_refs, callback_refs);
    for (id, function) in scan.functions.iter_mut().enumerate() {
        function.id = id;
    }
    let args = base_args(root);
    let resolved = resolve_callers(&scan.functions);
    let dead = find_likely_dead_symbols(&scan.functions, &resolved, &scan.attribute_refs, &args);
    let dead_names: HashSet<&str> = dead
        .iter()
        .map(|finding| scan.functions[finding.id].simple_name.as_str())
        .collect();
    assert!(dead_names.contains("Default"));
    assert!(dead_names.contains("dead_code"));
    assert!(dead_names.contains("only_test_callback"));
    assert!(dead_names.contains("condition_only"));
    assert!(!dead_names.contains("parse_cfg_default"));
    assert!(!dead_names.contains("parse_default"));
    assert!(!dead_names.contains("parse_limit"));
}

#[test]
fn production_declaration_keeps_shared_test_support_in_the_audit() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    write_file(
        &root.join("lib.rs"),
        r#"
        #[cfg(test)] #[path = "shared.rs"] mod checks;
        #[path = "shared.rs"] mod production;
    "#,
    );
    write_file(&root.join("shared.rs"), "fn unused_shared_helper() {}");
    let mut files = collect_rust_files(root, EXCLUDED_DIRS).unwrap();
    for _ in 0..2 {
        let scan = scan_sources(root, root, files.clone(), 5, false);
        assert_eq!(scan.functions.len(), 1);
        assert!(!scan.functions[0].has_cfg);
        files.reverse();
    }
    let mut args = base_args(root.to_path_buf());
    args.fail_on_findings = true;
    assert!(run(args).is_err());
}

#[test]
fn external_mod_file_inherits_test_context_without_becoming_a_root() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path();
    fs::create_dir_all(root.join("support")).unwrap();
    write_file(&root.join("lib.rs"), "#[cfg(test)] mod support;");
    write_file(&root.join("support/mod.rs"), "fn support_helper() {}");
    let mut files = collect_rust_files(root, EXCLUDED_DIRS).unwrap();
    for _ in 0..2 {
        assert!(scan_sources(root, root, files.clone(), 5, false)
            .functions
            .is_empty());
        let scan = scan_sources(root, root, files.clone(), 5, true);
        assert_eq!(scan.functions.len(), 1);
        assert!(scan.functions[0].has_cfg);
        files.reverse();
    }

    write_file(
        &root.join("lib.rs"),
        "#[cfg(test)] mod support; #[path = \"support/mod.rs\"] mod production;",
    );
    let scan = scan_sources(root, root, files, 5, false);
    assert_eq!(scan.functions.len(), 1);
    assert!(!scan.functions[0].has_cfg);
}

#[test]
fn standalone_bin_modules_resolve_next_to_the_entrypoint() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("src/bin");
    fs::create_dir_all(&root).unwrap();
    write_file(&root.join("a.rs"), "#[cfg(test)] mod support; fn main() {}");
    write_file(&root.join("support.rs"), "fn support_helper() {}");
    let mut files = collect_rust_files(&root, EXCLUDED_DIRS).unwrap();
    for _ in 0..2 {
        let production = scan_sources(temp.path(), &root, files.clone(), 5, false);
        assert_eq!(production.functions.len(), 1);
        assert_eq!(production.functions[0].simple_name, "main");
        let with_tests = scan_sources(temp.path(), &root, files.clone(), 5, true);
        assert_eq!(with_tests.functions.len(), 2);
        assert!(
            with_tests
                .functions
                .iter()
                .find(|info| info.simple_name == "support_helper")
                .unwrap()
                .has_cfg
        );
        files.reverse();
    }
}

#[test]
fn orphan_root_discovery_follows_path_modules_before_seeding_children() {
    let temp = TempDir::new().expect("temp dir");
    let root = temp.path().join("src");
    fs::create_dir_all(root.join("fixtures")).unwrap();
    write_file(
        &root.join("z_driver.rs"),
        "#[cfg(test)] #[path = \"fixtures/support.rs\"] mod support;",
    );
    write_file(&root.join("fixtures/support.rs"), "mod nested;");
    write_file(&root.join("fixtures/nested.rs"), "fn nested_helper() {}");
    let mut files = collect_rust_files(&root, EXCLUDED_DIRS).unwrap();
    for _ in 0..2 {
        assert!(scan_sources(temp.path(), &root, files.clone(), 5, false)
            .functions
            .is_empty());
        let scan = scan_sources(temp.path(), &root, files.clone(), 5, true);
        assert_eq!(scan.functions.len(), 1);
        assert!(scan.functions[0].has_cfg);
        files.reverse();
    }
}

#[test]
fn test_cfg_detection_preserves_possible_production_code() {
    for (predicate, test_only) in [
        ("test", true),
        ("all(test, unix)", true),
        ("any(test, all(test, windows))", true),
        ("not(test)", false),
        ("any(test, unix)", false),
        ("feature = \"test-support\"", false),
    ] {
        let item: syn::ItemFn = syn::parse_str(&format!("#[cfg({predicate})] fn sample() {{}}"))
            .expect("parse cfg fixture");
        assert_eq!(has_cfg_attr(&item.attrs), test_only, "{predicate}");
    }
}
