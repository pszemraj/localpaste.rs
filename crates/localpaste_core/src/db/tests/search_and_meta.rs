//! Search and metadata index behavior tests.

use super::*;
use crate::db::paste::{CURRENT_PASTES_META_SCHEMA_VERSION, META_SCHEMA_VERSION_KEY};
use crate::db::tables::{PASTES_META, PASTES_META_STATE};
use crate::models::paste::SearchScope;
use chrono::Duration;

#[test]
fn paste_list_meta_orders_by_updated_and_honors_limit() {
    let (db, _temp) = setup_test_db();
    let now = chrono::Utc::now();

    let mut older = Paste::new("old".to_string(), "old".to_string());
    older.updated_at = now - Duration::minutes(10);
    let older_id = older.id.clone();

    let mut newer = Paste::new("new".to_string(), "new".to_string());
    newer.updated_at = now;
    let newer_id = newer.id.clone();

    db.pastes.create(&older).expect("create older");
    db.pastes.create(&newer).expect("create newer");

    let metas = db.pastes.list_meta(1, None).expect("list");
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].id, newer_id);
    assert_ne!(metas[0].id, older_id);

    // The GUI lists every row this way.
    let every = db.pastes.list_meta(usize::MAX, None).expect("list all");
    let ids: Vec<&str> = every.iter().map(|meta| meta.id.as_str()).collect();
    assert_eq!(ids, [newer_id.as_str(), older_id.as_str()]);

    let mut tied = Paste::new("tied".to_string(), "tied".to_string());
    tied.updated_at = now;
    let tied_id = tied.id.clone();
    db.pastes
        .create(&tied)
        .expect("create with matching timestamp");
    let mut first_two = [newer_id.as_str(), tied_id.as_str()];
    first_two.sort();
    let page = db.pastes.list_meta(1, None).expect("first page");
    assert_eq!(page[0].id, first_two[0]);
    let cursor = (now.timestamp_millis() as u64, page[0].id.as_str());
    let tail = db
        .pastes
        .list_meta_after(usize::MAX, None, Some(cursor))
        .expect("next page");
    let ids: Vec<&str> = tail.iter().map(|meta| meta.id.as_str()).collect();
    assert_eq!(ids, [first_two[1], older_id.as_str()]);
}

#[test]
fn paste_search_combines_full_content_and_metadata_derived_matches() {
    let (db, _temp) = setup_test_db();
    let content_only = Paste::new(
        "plain exact full body marker only in content".to_string(),
        "plain-title".to_string(),
    );
    let derived_terms = Paste::new(
        "fsdp2 validation failed after cublaslt retry\nfsdp2 validation repeated\n".to_string(),
        "silent-forest".to_string(),
    );
    let mut language_only = Paste::new("hello world".to_string(), "language-note".to_string());
    language_only.language = Some("python".to_string());
    language_only.language_is_manual = true;

    db.pastes.create(&content_only).expect("create content");
    db.pastes.create(&derived_terms).expect("create derived");
    db.pastes.create(&language_only).expect("create language");

    let content_results = db
        .pastes
        .search_scoped_with_options(
            "exact full body marker",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::All,
        )
        .expect("content search");
    assert_eq!(content_results.len(), 1);
    assert_eq!(content_results[0].id, content_only.id);

    let derived_results = db
        .pastes
        .search_scoped_with_options(
            "fsdp2 cublaslt",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::All,
        )
        .expect("derived search");
    assert_eq!(derived_results.len(), 1);
    assert_eq!(derived_results[0].id, derived_terms.id);

    let language_results = db
        .pastes
        .search_scoped_with_options(
            "python",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::All,
        )
        .expect("language search");
    assert_eq!(language_results.len(), 1);
    assert_eq!(language_results[0].id, language_only.id);

    let mut tagged = Paste::new("data".into(), "examples".into());
    tagged.tags.push("Torch".into());
    let body = Paste::new("import torch".into(), "training".into());
    let generated = Paste::new("unrelated".into(), "silver-torch".into());
    for paste in [&tagged, &body, &generated] {
        db.pastes.create(paste).unwrap();
    }
    let ranked = |query, limit, case_sensitive| {
        db.pastes
            .search_scoped_with_options(
                query,
                limit,
                None,
                None,
                SearchOptions { case_sensitive },
                SearchScope::All,
            )
            .unwrap()
            .into_iter()
            .map(|meta| meta.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ranked("torch", 2, false), [tagged.id, body.id.clone()]);
    assert_eq!(ranked("torch", 1, true), [body.id]);
    assert_eq!(ranked("SILVER-TORCH", 1, false), [generated.id]);
}

#[test]
fn paste_search_meta_uses_persisted_metadata_and_derived_terms() {
    let (db, _temp) = setup_test_db();

    let mut by_name = Paste::new("hello".to_string(), "rust-note".to_string());
    by_name.language = None;
    by_name.tags = vec![];

    let mut by_tag = Paste::new("hello".to_string(), "misc".to_string());
    by_tag.language = None;
    by_tag.tags = vec!["rusty".to_string()];

    let mut by_derived = Paste::new("rust appears in content".to_string(), "plain".to_string());
    by_derived.language = None;
    by_derived.tags = vec![];

    db.pastes.create(&by_name).expect("create");
    db.pastes.create(&by_tag).expect("create");
    db.pastes.create(&by_derived).expect("create");

    let results = db
        .pastes
        .search_scoped_with_options(
            "rust",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::Metadata,
        )
        .expect("search");
    let ids: Vec<String> = results.into_iter().map(|m| m.id).collect();
    assert!(ids.contains(&by_name.id));
    assert!(ids.contains(&by_tag.id));
    assert!(ids.contains(&by_derived.id));
}

#[test]
fn paste_search_meta_case_sensitive_keeps_exact_language_matches() {
    let (db, _temp) = setup_test_db();
    let mut language_only = Paste::new("plain body".to_string(), "language-only".to_string());
    language_only.language = Some("rust".to_string());
    language_only.language_is_manual = true;
    language_only.tags = Vec::new();

    db.pastes.create(&language_only).expect("create language");

    let exact_results = db
        .pastes
        .search_scoped_with_options(
            "rust",
            10,
            None,
            None,
            SearchOptions {
                case_sensitive: true,
            },
            SearchScope::Metadata,
        )
        .expect("case-sensitive language search");
    assert_eq!(exact_results.len(), 1);
    assert_eq!(exact_results[0].id, language_only.id);

    let mismatched_results = db
        .pastes
        .search_scoped_with_options(
            "Rust",
            10,
            None,
            None,
            SearchOptions {
                case_sensitive: true,
            },
            SearchScope::Metadata,
        )
        .expect("case-sensitive language search");
    assert!(
        mismatched_results.is_empty(),
        "case-sensitive metadata search should not fold language case"
    );
}

#[test]
fn paste_search_meta_case_sensitive_keeps_exact_derived_metadata_matches() {
    let (db, _temp) = setup_test_db();
    let handle = Paste::new_with_language(
        "fn RenderPanel() {}\n".to_string(),
        "handler".to_string(),
        Some("rust".to_string()),
        true,
    );
    let terms = Paste::new(
        "FSDP2 validation failed after CUBLASLT retry\nFSDP2 validation repeated\n".to_string(),
        "trainer".to_string(),
    );
    let kind = Paste::new_with_language(
        "fn main() {}\n".to_string(),
        "kind-note".to_string(),
        Some("rust".to_string()),
        true,
    );

    db.pastes.create(&handle).expect("create handle");
    db.pastes.create(&terms).expect("create terms");
    db.pastes.create(&kind).expect("create kind");

    let handle_results = db
        .pastes
        .search_scoped_with_options(
            "RenderPanel",
            10,
            None,
            None,
            SearchOptions {
                case_sensitive: true,
            },
            SearchScope::Metadata,
        )
        .expect("case-sensitive handle search");
    assert!(handle_results.iter().any(|meta| meta.id == handle.id));

    let term_results = db
        .pastes
        .search_scoped_with_options(
            "fsdp2",
            10,
            None,
            None,
            SearchOptions {
                case_sensitive: true,
            },
            SearchScope::Metadata,
        )
        .expect("case-sensitive derived term search");
    assert!(term_results.iter().any(|meta| meta.id == terms.id));

    let mismatched_term_results = db
        .pastes
        .search_scoped_with_options(
            "FSDP2",
            10,
            None,
            None,
            SearchOptions {
                case_sensitive: true,
            },
            SearchScope::Metadata,
        )
        .expect("case-sensitive derived term search");
    assert!(
        mismatched_term_results
            .iter()
            .all(|meta| meta.id != terms.id),
        "case-sensitive metadata search should compare derived terms as stored"
    );

    let kind_results = db
        .pastes
        .search_scoped_with_options(
            "Code",
            10,
            None,
            None,
            SearchOptions {
                case_sensitive: true,
            },
            SearchScope::Metadata,
        )
        .expect("case-sensitive kind search");
    assert!(kind_results.iter().any(|meta| meta.id == kind.id));
}

#[test]
fn paste_search_meta_multi_term_queries_rank_combined_metadata_hits() {
    let (db, _temp) = setup_test_db();

    let mut combined = Paste::new("body".to_string(), "docker compose".to_string());
    combined.language = Some("yaml".to_string());
    combined.language_is_manual = true;
    combined.tags = vec!["postgres".to_string()];

    let mut partial = Paste::new("body".to_string(), "docker".to_string());
    partial.language = Some("yaml".to_string());
    partial.language_is_manual = true;
    partial.tags = vec!["misc".to_string()];

    let mut weak = Paste::new("body".to_string(), "plain".to_string());
    weak.language = Some("yaml".to_string());
    weak.language_is_manual = true;
    weak.tags = vec!["postgres".to_string()];

    db.pastes.create(&combined).expect("create combined");
    db.pastes.create(&partial).expect("create partial");
    db.pastes.create(&weak).expect("create weak");

    let results = db
        .pastes
        .search_scoped_with_options(
            "docker postgres",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::Metadata,
        )
        .expect("search");
    let ids: Vec<String> = results.into_iter().map(|meta| meta.id).collect();

    assert_eq!(ids.first().map(String::as_str), Some(combined.id.as_str()));
    assert!(ids.iter().position(|id| id == &partial.id) < ids.iter().position(|id| id == &weak.id));
}

#[test]
fn paste_search_meta_matches_derived_handle_and_terms() {
    let (db, _temp) = setup_test_db();

    let handle = Paste::new(
        "cargo test --package trainer\n".to_string(),
        "untamed-tundra".to_string(),
    );
    let terms = Paste::new(
        "fsdp2 validation failed after cublaslt retry\nfsdp2 validation repeated\n".to_string(),
        "silent-forest".to_string(),
    );
    let tag_only = Paste::new("body".to_string(), "misc".to_string());
    let mut tag_only = tag_only;
    tag_only.tags = vec!["fsdp2".to_string()];

    db.pastes.create(&handle).expect("create handle");
    db.pastes.create(&terms).expect("create terms");
    db.pastes.create(&tag_only).expect("create tag");

    let handle_results = db
        .pastes
        .search_scoped_with_options(
            "cargo test",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::Metadata,
        )
        .expect("search");
    assert_eq!(
        handle_results.first().map(|meta| meta.id.as_str()),
        Some(handle.id.as_str())
    );

    let term_results = db
        .pastes
        .search_scoped_with_options(
            "fsdp2 cublaslt",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::Metadata,
        )
        .expect("search");
    let ids: Vec<String> = term_results.into_iter().map(|meta| meta.id).collect();
    assert_eq!(ids.first().map(String::as_str), Some(terms.id.as_str()));
    assert!(ids.iter().any(|id| id == &tag_only.id));
}

#[test]
fn paste_search_meta_normalizes_query_terms_like_derived_terms() {
    let (db, _temp) = setup_test_db();
    let flag = Paste::new(
        "cargo build --release\ncargo build --release\n".to_string(),
        "silent-forest".to_string(),
    );
    let note = Paste::new(
        "Note: rotate the staging keys\nNote: rotate weekly\n".to_string(),
        "quiet-river".to_string(),
    );
    let unicode = Paste::new(
        "naïve café menu\nnaïve café\n".to_string(),
        "untamed-tundra".to_string(),
    );
    // `ét` is too short to be a term, so only the handle `name ÉT` can match.
    let handle = Paste::new("name: ÉT\n".to_string(), "misc".to_string());
    for paste in [&flag, &note, &unicode, &handle] {
        db.pastes.create(paste).expect("create");
    }

    for (query, expected) in [
        ("--release", &flag.id),
        ("Note:", &note.id),
        ("Café", &unicode.id),
        ("NAÏVE", &unicode.id),
        ("ÉT", &handle.id),
    ] {
        let ids: Vec<String> = db
            .pastes
            .search_scoped_with_options(
                query,
                10,
                None,
                None,
                SearchOptions::default(),
                SearchScope::Metadata,
            )
            .expect("search")
            .into_iter()
            .map(|meta| meta.id)
            .collect();
        assert_eq!(ids, [expected.as_str()], "{query}");
    }
}

#[test]
fn paste_search_meta_keeps_name_above_tags_above_language() {
    let (db, _temp) = setup_test_db();

    let mut by_name = Paste::new("body".to_string(), "python-guide".to_string());
    by_name.language = None;
    by_name.tags = Vec::new();

    let mut by_tag = Paste::new("body".to_string(), "misc".to_string());
    by_tag.language = None;
    by_tag.tags = vec!["python".to_string()];

    let mut by_language = Paste::new("body".to_string(), "plain".to_string());
    by_language.language = Some("python".to_string());
    by_language.language_is_manual = true;
    by_language.tags = Vec::new();

    db.pastes.create(&by_name).expect("create by_name");
    db.pastes.create(&by_tag).expect("create by_tag");
    db.pastes.create(&by_language).expect("create by_language");

    let results = db
        .pastes
        .search_scoped_with_options(
            "python",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::Metadata,
        )
        .expect("search");
    let ids: Vec<String> = results.into_iter().map(|meta| meta.id).collect();

    assert_eq!(ids.first().map(String::as_str), Some(by_name.id.as_str()));
    assert!(
        ids.iter().position(|id| id == &by_tag.id)
            < ids.iter().position(|id| id == &by_language.id)
    );
}

#[test]
fn search_language_filters_are_case_insensitive_and_trimmed_for_full_and_meta_queries() {
    enum SearchKind {
        Full,
        Meta,
    }

    let cases = [SearchKind::Full, SearchKind::Meta];
    for case in cases {
        let (db, _temp) = setup_test_db();
        match case {
            SearchKind::Full => {
                let mut python = Paste::new("def run():\n    pass".to_string(), "py".to_string());
                python.language = Some("python".to_string());
                python.language_is_manual = true;

                let mut rust = Paste::new("fn run() {}".to_string(), "rs".to_string());
                rust.language = Some("rust".to_string());
                rust.language_is_manual = true;

                db.pastes.create(&python).expect("create");
                db.pastes.create(&rust).expect("create");

                let results = db
                    .pastes
                    .search_scoped_with_options(
                        "run",
                        10,
                        None,
                        Some("  PyThOn  ".to_string()),
                        SearchOptions::default(),
                        SearchScope::All,
                    )
                    .expect("search");
                assert_eq!(results.len(), 1);
                assert_eq!(results[0].id, python.id);
            }
            SearchKind::Meta => {
                let mut python = Paste::new("hello".to_string(), "python-note".to_string());
                python.language = Some("python".to_string());
                python.language_is_manual = true;
                python.tags = vec!["tips".to_string()];

                let mut rust = Paste::new("hello".to_string(), "rust-note".to_string());
                rust.language = Some("rust".to_string());
                rust.language_is_manual = true;
                rust.tags = vec!["tips".to_string()];

                db.pastes.create(&python).expect("create");
                db.pastes.create(&rust).expect("create");

                let results = db
                    .pastes
                    .search_scoped_with_options(
                        "tips",
                        10,
                        None,
                        Some(" PYTHON ".to_string()),
                        SearchOptions::default(),
                        SearchScope::Metadata,
                    )
                    .expect("search");
                assert_eq!(results.len(), 1);
                assert_eq!(results[0].id, python.id);
            }
        }
        for language in ["json", "jsonl"] {
            let paste = Paste::new_with_language(
                "{\"record\":1}".into(),
                "record format".into(),
                Some(language.into()),
                true,
            );
            db.pastes.create(&paste).expect("create record");
        }
        for language in ["json", "jsonl"] {
            let labels: Vec<_> = match case {
                SearchKind::Full => db
                    .pastes
                    .search_scoped_with_options(
                        "record",
                        10,
                        None,
                        Some(language.into()),
                        SearchOptions::default(),
                        SearchScope::All,
                    )
                    .expect("search record")
                    .into_iter()
                    .map(|paste| paste.language)
                    .collect(),
                SearchKind::Meta => db
                    .pastes
                    .search_scoped_with_options(
                        "record",
                        10,
                        None,
                        Some(language.into()),
                        SearchOptions::default(),
                        SearchScope::Metadata,
                    )
                    .expect("search record metadata")
                    .into_iter()
                    .map(|paste| paste.language)
                    .collect(),
            };
            assert_eq!(labels, vec![Some(language.into())]);
        }
    }
}

#[test]
fn paste_search_ignores_empty_or_whitespace_queries() {
    let (db, _temp) = setup_test_db();
    let paste = Paste::new("hello world".to_string(), "note".to_string());
    db.pastes.create(&paste).expect("create");

    let empty = db
        .pastes
        .search_scoped_with_options(
            "",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::All,
        )
        .expect("search");
    assert!(empty.is_empty());

    let whitespace = db
        .pastes
        .search_scoped_with_options(
            "   ",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::All,
        )
        .expect("search");
    assert!(whitespace.is_empty());

    let meta_empty = db
        .pastes
        .search_scoped_with_options(
            "",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::Metadata,
        )
        .expect("search");
    assert!(meta_empty.is_empty());

    let meta_whitespace = db
        .pastes
        .search_scoped_with_options(
            "   ",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::Metadata,
        )
        .expect("search");
    assert!(meta_whitespace.is_empty());
}

#[test]
fn meta_indexes_stay_consistent_after_update_and_delete() {
    let (db, _temp) = setup_test_db();
    let paste = Paste::new("one".to_string(), "alpha".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    let update = UpdatePasteRequest {
        content: Some("updated body".to_string()),
        name: Some("beta".to_string()),
        language: None,
        language_is_manual: None,
        folder_id: None,
        tags: Some(vec!["tag".to_string()]),
    };
    db.pastes
        .update(&paste_id, update, None)
        .expect("update")
        .expect("row");

    let metas = db.pastes.list_meta(10, None).expect("list");
    let updated = metas.into_iter().find(|m| m.id == paste_id).expect("meta");
    assert_eq!(updated.name, "beta");
    assert_eq!(updated.content_len, "updated body".len());
    assert_eq!(updated.tags, vec!["tag".to_string()]);

    db.pastes.delete(&paste_id, None).expect("delete");
    let metas_after_delete = db.pastes.list_meta(10, None).expect("list");
    assert!(!metas_after_delete.into_iter().any(|m| m.id == paste_id));
}

#[test]
fn database_new_rebuilds_markerless_current_meta_rows() {
    let temp_dir = tempfile::TempDir::new().expect("temp dir");
    let db_path = temp_dir.path().join("db");
    let db_path_str = db_path.to_str().expect("db path").to_string();

    let db = open_test_database(&db_path_str);
    let paste = Paste::new(
        "cargo test --package trainer\n".to_string(),
        "stable-meta".to_string(),
    );
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    let mut current_meta = PasteMeta::from(&paste);
    current_meta.derived = crate::semantic::DerivedMeta {
        kind: crate::semantic::PasteKind::Other,
        handle: Some("frozen-handle".to_string()),
        terms: vec!["frozen-term".to_string()],
    };
    let encoded = bincode::serialize(&current_meta).expect("serialize");
    let write_txn = db.db.begin_write().expect("begin write");
    {
        let mut metas = write_txn.open_table(PASTES_META).expect("open metas");
        let mut meta_state = write_txn
            .open_table(PASTES_META_STATE)
            .expect("open meta state");
        metas
            .insert(paste_id.as_str(), encoded.as_slice())
            .expect("overwrite current meta");
        let _ = meta_state
            .remove(META_SCHEMA_VERSION_KEY)
            .expect("remove schema marker");
    }
    write_txn.commit().expect("commit");
    drop(db);

    let reopened = open_test_database(&db_path_str);
    let first_meta = reopened
        .pastes
        .list_meta(10, None)
        .expect("list")
        .into_iter()
        .find(|meta| meta.id == paste_id)
        .expect("meta row");
    assert_eq!(first_meta.derived.kind, crate::semantic::PasteKind::Short);
    assert_eq!(first_meta.derived.handle.as_deref(), Some("cargo test"));
    assert!(
        !first_meta
            .derived
            .terms
            .iter()
            .any(|term| term == "frozen-term"),
        "marker-less databases must rebuild derived metadata before stamping it current"
    );

    let read_txn = reopened.db.begin_read().expect("begin read");
    let meta_state = read_txn
        .open_table(PASTES_META_STATE)
        .expect("open meta state");
    let stored_version = meta_state
        .get(META_SCHEMA_VERSION_KEY)
        .expect("schema lookup")
        .expect("schema row");
    let stored_version: u64 =
        bincode::deserialize(stored_version.value()).expect("decode schema version");
    assert_eq!(stored_version, CURRENT_PASTES_META_SCHEMA_VERSION);
    drop(read_txn);
    drop(reopened);

    let reopened_again = open_test_database(&db_path_str);
    let second_meta = reopened_again
        .pastes
        .list_meta(10, None)
        .expect("list again")
        .into_iter()
        .find(|meta| meta.id == paste_id)
        .expect("meta row");
    assert_eq!(second_meta.derived.kind, crate::semantic::PasteKind::Short);
    assert_eq!(second_meta.derived.handle.as_deref(), Some("cargo test"));
    assert!(
        !second_meta
            .derived
            .terms
            .iter()
            .any(|term| term == "frozen-term"),
        "rebuilt metadata should remain current on subsequent opens"
    );
}

#[test]
fn database_new_rebuilds_stale_schema_meta_rows_for_semantic_handle_changes() {
    let temp_dir = tempfile::TempDir::new().expect("temp dir");
    let db_path = temp_dir.path().join("db");
    let db_path_str = db_path.to_str().expect("db path").to_string();

    let db = open_test_database(&db_path_str);
    let paste = Paste::new_with_language(
        "export const renderPanel = () => {};\n".to_string(),
        "stale-semantic-meta".to_string(),
        Some("typescript".to_string()),
        true,
    );
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    let mut stale_meta = PasteMeta::from(&paste);
    stale_meta.derived = crate::semantic::DerivedMeta {
        kind: crate::semantic::PasteKind::Code,
        handle: Some("renderpanel".to_string()),
        terms: vec!["renderpanel".to_string()],
    };
    install_stale_meta_projection(&db, [stale_meta], 1);
    drop(db);

    let reopened = open_test_database(&db_path_str);
    let meta = reopened
        .pastes
        .list_meta(10, None)
        .expect("list")
        .into_iter()
        .find(|meta| meta.id == paste_id)
        .expect("meta row");
    assert_eq!(
        meta.derived.handle.as_deref(),
        Some("export const renderPanel"),
        "stale schema marker must force derived JS/TS handles to rebuild"
    );

    let search_results = reopened
        .pastes
        .search_scoped_with_options(
            "export const renderPanel",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::Metadata,
        )
        .expect("search rebuilt handle");
    assert_eq!(
        search_results.first().map(|meta| meta.id.as_str()),
        Some(paste_id.as_str())
    );

    let read_txn = reopened.db.begin_read().expect("begin read");
    let meta_state = read_txn
        .open_table(PASTES_META_STATE)
        .expect("open meta state");
    let stored_version = meta_state
        .get(META_SCHEMA_VERSION_KEY)
        .expect("schema lookup")
        .expect("schema row");
    let stored_version: u64 =
        bincode::deserialize(stored_version.value()).expect("decode schema version");
    assert_eq!(stored_version, CURRENT_PASTES_META_SCHEMA_VERSION);
}

#[test]
fn database_new_rebuilds_v3_document_classification() {
    let temp_dir = tempfile::TempDir::new().expect("temp dir");
    let db_path = temp_dir.path().join("db");
    let db_path_str = db_path.to_str().expect("db path").to_string();

    let db = open_test_database(&db_path_str);
    let paste = Paste::new_with_language(
        "name,age\nAda,37".to_string(),
        "contacts.csv".to_string(),
        Some("text".to_string()),
        true,
    );
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    let mut stale_meta = PasteMeta::from(&paste);
    stale_meta.derived.kind = crate::semantic::PasteKind::Document;
    install_stale_meta_projection(&db, [stale_meta], 3);
    drop(db);

    let reopened = open_test_database(&db_path_str);
    let meta = reopened
        .pastes
        .list_meta(10, None)
        .expect("list")
        .into_iter()
        .find(|meta| meta.id == paste_id)
        .expect("meta row");
    assert_eq!(meta.derived.kind, crate::semantic::PasteKind::Other);
}

#[test]
fn database_from_shared_respects_meta_schema_marker_states() {
    let cases = [
        ("missing", None, true),
        ("malformed", Some(vec![0xff]), true),
        (
            "older",
            Some(bincode::serialize(&(CURRENT_PASTES_META_SCHEMA_VERSION - 1)).expect("serialize")),
            true,
        ),
        (
            "current",
            Some(bincode::serialize(&CURRENT_PASTES_META_SCHEMA_VERSION).expect("serialize")),
            false,
        ),
    ];
    for (case, marker, should_rebuild) in cases {
        let (db, _temp) = setup_test_db();
        let paste = Paste::new(
            "cargo test --package trainer\n".to_string(),
            "shared-meta".to_string(),
        );
        let paste_id = paste.id.clone();
        db.pastes.create(&paste).expect("create");

        let mut current_meta = PasteMeta::from(&paste);
        let canonical_derived = current_meta.derived.clone();
        assert_eq!(canonical_derived.kind, crate::semantic::PasteKind::Short);
        assert_eq!(canonical_derived.handle.as_deref(), Some("cargo test"));
        current_meta.derived = crate::semantic::DerivedMeta {
            kind: crate::semantic::PasteKind::Other,
            handle: Some("stale-shared-handle".to_string()),
            terms: vec!["stale-shared-term".to_string()],
        };
        let expected_derived = if should_rebuild {
            canonical_derived
        } else {
            current_meta.derived.clone()
        };
        let encoded = bincode::serialize(&current_meta).expect("serialize");
        let write_txn = db.db.begin_write().expect("begin write");
        {
            let mut metas = write_txn.open_table(PASTES_META).expect("open metas");
            let mut meta_state = write_txn
                .open_table(PASTES_META_STATE)
                .expect("open meta state");
            metas
                .insert(paste_id.as_str(), encoded.as_slice())
                .expect("overwrite current meta");
            if let Some(marker) = marker {
                meta_state
                    .insert(META_SCHEMA_VERSION_KEY, marker.as_slice())
                    .expect("set schema marker");
            } else {
                let _ = meta_state
                    .remove(META_SCHEMA_VERSION_KEY)
                    .expect("remove schema marker");
            }
        }
        write_txn.commit().expect("commit");

        let reopened = Database::from_shared(db.db.clone()).expect("from_shared");
        for attempt in 0..2 {
            if attempt > 0 {
                reopened
                    .pastes
                    .ensure_meta_index_current()
                    .expect("ensure current");
            }
            let meta = reopened
                .pastes
                .list_meta(10, None)
                .expect("list")
                .into_iter()
                .find(|meta| meta.id == paste_id)
                .expect("meta row");
            assert_eq!(meta.derived, expected_derived, "marker state: {case}");

            let read_txn = reopened.db.begin_read().expect("begin read");
            let meta_state = read_txn
                .open_table(PASTES_META_STATE)
                .expect("open meta state");
            let stored_version = meta_state
                .get(META_SCHEMA_VERSION_KEY)
                .expect("schema lookup")
                .expect("schema row");
            let stored_version: u64 =
                bincode::deserialize(stored_version.value()).expect("decode schema version");
            assert_eq!(
                stored_version, CURRENT_PASTES_META_SCHEMA_VERSION,
                "marker state: {case}"
            );
        }
    }
}
