//! Check the two shell examples against the environment readers in the workspace.

use localpaste_core::{
    config,
    db::{backup::BackupManager, lock::acquire_owner_lock_for_lifetime},
    env::{env_lock, EnvGuard},
    Config,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use syn::{
    visit::{self, Visit},
    Expr, Lit, Meta,
};
use walkdir::WalkDir;

const REFERENCE: &str = include_str!("../../../docs/config_reference.env");
const EXAMPLE: &str = include_str!("../../../.env.example");

/// Return the literal assignments used here, optionally including disabled examples.
fn assignments(text: &str, include_examples: bool) -> BTreeMap<&str, &str> {
    let mut values = BTreeMap::new();
    for line in text.lines().filter(|line| !line.is_empty()) {
        let line = match line.strip_prefix("# ") {
            Some(body)
                if include_examples
                    && body.split_once('=').is_some_and(|(k, _)| !k.contains(' ')) =>
            {
                body
            }
            Some(_) => continue,
            None => line,
        };
        let (key, value) = line.split_once('=').expect("expected KEY=value");
        assert!(values.insert(key, value).is_none(), "duplicate {key}");
    }
    values
}

#[derive(Default)]
struct Readers {
    keys: BTreeSet<String>,
    constants: BTreeMap<String, String>,
}

fn literal(expr: &Expr) -> Option<String> {
    if let Expr::Lit(lit) = expr {
        if let Lit::Str(text) = &lit.lit {
            return Some(text.value());
        }
    }
    None
}

impl<'ast> Visit<'ast> for Readers {
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        if module.ident != "tests" {
            visit::visit_item_mod(self, module);
        }
    }

    fn visit_item_const(&mut self, item: &'ast syn::ItemConst) {
        if let Some(value) = literal(&item.expr) {
            self.constants.insert(item.ident.to_string(), value);
        }
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Expr::Path(path) = &*call.func {
            let name = path.path.segments.last().unwrap().ident.to_string();
            match name.as_str() {
                "var"
                | "var_os"
                | "env_flag_enabled"
                | "env_truthy"
                | "optional_env"
                | "parse_env_number"
                | "parse_env_number_strict"
                | "parse_bool_env"
                | "parse_bool_env_strict"
                | "parse_retention_limit_permissive"
                | "parse_retention_limit_strict" => {
                    let arg = &call.args[0];
                    if let Some(value) = literal(arg) {
                        self.keys.insert(value);
                    } else if let Expr::Path(path) = arg {
                        let key = path.path.segments.last().unwrap().ident.to_string();
                        if let Some(value) = self.constants.get(&key) {
                            self.keys.insert(value.clone());
                        }
                    }
                }
                "try_from_default_env" => {
                    self.keys.insert("RUST_LOG".into());
                }
                _ => {}
            }
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        if attr.path().is_ident("arg") {
            let args = attr
                .parse_args_with(
                    syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated,
                )
                .unwrap();
            for arg in args {
                if let Meta::NameValue(pair) = arg {
                    if pair.path.is_ident("env") {
                        self.keys
                            .insert(literal(&pair.value).expect("literal clap env key"));
                    }
                }
            }
        }
    }
}

#[test]
fn environment_reference_matches_runtime_readers() {
    let mut readers = Readers::default();
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    // Restrict the scan to runtime source. Build scripts read Cargo's own environment.
    for entry in WalkDir::new(crates).into_iter().map(Result::unwrap) {
        let path = entry.path();
        let mut parts = path.strip_prefix(crates).unwrap().iter();
        if parts.nth(1).is_none_or(|part| part != "src")
            || parts.any(|part| part == "tests")
            || path.extension().is_none_or(|ext| ext != "rs")
            || path.file_name().unwrap() == "tests.rs"
        {
            continue;
        }
        let source = fs::read_to_string(path).unwrap();
        if source.contains("env") || source.contains("LOCALPASTE_") {
            readers.constants.clear();
            readers.visit_file(&syn::parse_file(&source).unwrap());
        }
    }
    // eframe, rather than the app, reads this when its inspection feature is enabled.
    if include_str!("../../localpaste_gui/Cargo.toml").contains("\"inspection\"") {
        readers.keys.insert("EGUI_INSPECTION".into());
    }
    // Platform paths and packaging markers are inherited from the host.
    for key in [
        "HOME",
        "USERPROFILE",
        "WINDIR",
        "HOMEDRIVE",
        "HOMEPATH",
        "LOCALAPPDATA",
        "XDG_DATA_HOME",
        "APPIMAGE",
    ] {
        readers.keys.remove(key);
    }
    let documented = assignments(REFERENCE, true)
        .into_keys()
        .map(str::to_owned)
        .collect();
    assert_eq!(readers.keys, documented);
}

#[test]
fn example_loads_and_reference_preserves_defaults() {
    let _lock = env_lock().lock().unwrap();
    let keys = assignments(REFERENCE, true);
    let _clean: Vec<_> = keys.keys().map(|key| EnvGuard::remove(key)).collect();
    let dir = tempfile::tempdir().unwrap();
    let _db = EnvGuard::set("DB_PATH", dir.path().to_str().unwrap());
    let defaults = Config::from_env_strict().unwrap();
    let interval = config::paste_version_interval_secs_from_env().unwrap();
    let retention = config::paste_version_retention_limit_from_env().unwrap();

    let load = |text| {
        assignments(text, false)
            .into_iter()
            .map(|(key, value)| EnvGuard::set(key, value))
            .collect::<Vec<_>>()
    };
    {
        let _example = load(EXAMPLE);
        let example = assignments(EXAMPLE, false);
        assert!(example.keys().all(|key| keys.contains_key(key)));
        let db = example["DB_PATH"];
        assert_eq!(Config::from_env().unwrap().db_path, db);
        assert_eq!(Config::from_env_strict().unwrap().db_path, db);
    }
    let _reference = load(REFERENCE);
    for cfg in [
        Config::from_env().unwrap(),
        Config::from_env_strict().unwrap(),
    ] {
        assert_eq!(cfg.db_path, defaults.db_path);
        assert_eq!(cfg.port, defaults.port);
        assert_eq!(cfg.max_paste_size, defaults.max_paste_size);
        assert_eq!(cfg.auto_save_interval, defaults.auto_save_interval);
        assert_eq!(cfg.auto_backup, defaults.auto_backup);
        assert_eq!(cfg.search_case_sensitive, defaults.search_case_sensitive);
    }
    assert_eq!(
        config::paste_version_interval_secs_from_env().unwrap(),
        interval
    );
    assert_eq!(
        config::paste_version_retention_limit_from_env().unwrap(),
        retention
    );
    let guard = acquire_owner_lock_for_lifetime(&defaults.db_path).unwrap();
    assert_eq!(
        BackupManager::from_env(&guard).unwrap().backup_dir(),
        dir.path().canonicalize().unwrap()
    );
    // The core loader doesn't consume all GUI and feature-specific switches.
    let mut active = assignments(REFERENCE, false);
    assert!(
        !active.contains_key("LOCALPASTE_VERSION_INTERVAL_SECS"),
        "an explicit zero disables grouping of contiguous insertions"
    );
    for key in [
        "PORT",
        "MAX_PASTE_SIZE",
        "AUTO_SAVE_INTERVAL",
        "LOCALPASTE_VERSION_RETENTION_LIMIT",
    ] {
        active.remove(key).expect("missing numeric default");
    }
    assert_eq!(active.remove("MAGIKA_FORCE_CPU"), Some("true"));
    for (key, value) in active {
        assert_eq!(value, "false", "unexpected override for {key}");
    }
}
