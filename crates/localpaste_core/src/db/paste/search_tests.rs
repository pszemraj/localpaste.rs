//! Scoped search fixtures, including proof that metadata scopes never read bodies.

use super::*;
use chrono::{Duration, Utc};
use tempfile::TempDir;

#[test]
fn scopes_match_only_their_fields_and_preserve_case_policy() {
    let dir = TempDir::new().unwrap();
    let db = crate::Database::new(dir.path().to_str().unwrap()).unwrap();
    let title = Paste::new("ordinary content".into(), "TitleNeedle".into());
    let mut metadata = Paste::new("different ordinary content".into(), "second".into());
    metadata.tags = vec!["TagNeedle".into()];
    let body = Paste::new("BodyNeedle some raw text".into(), "third".into());
    for paste in [&title, &metadata, &body] {
        db.pastes.create(paste).unwrap();
    }
    let search = |query, scope, case_sensitive| {
        db.pastes
            .search_scoped_with_options(
                query,
                100,
                None,
                None,
                SearchOptions { case_sensitive },
                scope,
            )
            .unwrap()
    };
    for (query, scope, id) in [
        ("titleneedle", SearchScope::Title, &title.id),
        ("tagneedle", SearchScope::Metadata, &metadata.id),
        ("bodyneedle", SearchScope::Body, &body.id),
    ] {
        assert_eq!(search(query, scope, false)[0].id, *id);
        assert_eq!(search(query, SearchScope::All, false)[0].id, *id);
        assert!(search(query, scope, true).is_empty());
    }
    assert!(search("TagNeedle", SearchScope::Title, true).is_empty());
    assert!(search("TitleNeedle", SearchScope::Body, true).is_empty());
    assert!(search("BodyNeedle", SearchScope::Title, true).is_empty());
    assert_eq!(search("TitleNeedle", SearchScope::Title, true).len(), 1);
    // Metadata deliberately includes the existing body-derived projection.
    assert_eq!(search("bodyneedle", SearchScope::Metadata, false).len(), 1);

    let accent = Paste::new(
        "Validation results at the Café\n du Port. Try (weight\r\n decay), too.".into(),
        "results".into(),
    );
    db.pastes.create(&accent).unwrap();
    for scope in [SearchScope::All, SearchScope::Body] {
        let hits = search("cafe du port", scope, false);
        assert_eq!(hits[0].id, accent.id);
        assert!(search("cafe du port", scope, true).is_empty());
        assert_eq!(search("weight decay", scope, true)[0].id, accent.id);
    }
    assert!(search("eight decay", SearchScope::Body, false).is_empty());
    assert!(search("weight dec", SearchScope::Body, false).is_empty());
}

#[test]
fn language_aliases_match_individual_query_terms() {
    let (db, _dir) = crate::test_support::setup_temp_db();
    let paste = Paste::new_with_language(
        "ordinary body".into(),
        "sample".into(),
        Some("javascript".into()),
        true,
    );
    db.pastes.create(&paste).unwrap();
    for scope in [SearchScope::Metadata, SearchScope::All] {
        let search = |query, case_sensitive| {
            db.pastes
                .search_scoped_with_options(
                    query,
                    10,
                    None,
                    None,
                    SearchOptions { case_sensitive },
                    scope,
                )
                .unwrap()
        };
        let canonical = search("javascript zzzzz", false);
        assert_eq!(canonical[0].id, paste.id);
        for alias in ["js zzzzz", "js!", "JS zzzzz"] {
            assert_eq!(search(alias, false), canonical, "{scope:?} {alias}");
            assert!(search(alias, true).is_empty(), "{scope:?} {alias}");
        }
    }
}

#[test]
fn title_and_metadata_scopes_do_not_deserialize_canonical_bodies() {
    let dir = TempDir::new().unwrap();
    let raw = Arc::new(crate::db::Connection::unmanaged(
        redb::Database::create(dir.path().join("test.redb")).unwrap(),
    ));
    let db = PasteDb::new(raw.clone()).unwrap();
    let paste = Paste::new("payload".into(), "Find this title".into());
    let readable = Paste::new("different payload".into(), "Readable body".into());
    db.create(&paste).unwrap();
    db.create(&readable).unwrap();
    let txn = raw.begin_write().unwrap();
    txn.open_table(PASTES)
        .unwrap()
        .insert(paste.id.as_str(), &[255_u8][..])
        .unwrap();
    txn.commit().unwrap();
    for scope in [SearchScope::Title, SearchScope::Metadata, SearchScope::All] {
        let hits = db
            .search_scoped_with_options("title", 10, None, None, SearchOptions::default(), scope)
            .unwrap();
        assert_eq!(hits[0].id, paste.id);
    }
    let hits = db
        .search_scoped_with_options(
            "payload",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::Body,
        )
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, readable.id);
}

#[test]
fn document_and_short_kinds_do_not_match_partial_kind_labels() {
    let dir = TempDir::new().unwrap();
    let db = crate::Database::new(dir.path().to_str().unwrap()).unwrap();
    let document = Paste::new_with_language(
        "A private note for later.".into(),
        "untitled".into(),
        Some("text".into()),
        true,
    );
    let short = Paste::new("tiny note".into(), "scratch".into());
    for paste in [&document, &short] {
        db.pastes.create(paste).unwrap();
    }
    let mut kinds: Vec<_> = db
        .pastes
        .list_meta(2, None)
        .unwrap()
        .into_iter()
        .map(|meta| meta.derived.kind.label())
        .collect();
    kinds.sort_unstable();
    assert_eq!(kinds, ["Document", "Short"]);

    for scope in [SearchScope::All, SearchScope::Metadata] {
        for query in ["doc", "ment", "cum", "short", "shor", "ort"] {
            assert!(
                db.pastes
                    .search_scoped_with_options(
                        query,
                        10,
                        None,
                        None,
                        SearchOptions::default(),
                        scope,
                    )
                    .unwrap()
                    .is_empty(),
                "{query} unexpectedly matched a kind label in {scope:?} scope"
            );
        }
    }
}

#[test]
fn caller_filter_runs_before_body_load_and_top_k() {
    let dir = TempDir::new().unwrap();
    let raw = Arc::new(crate::db::Connection::unmanaged(
        redb::Database::create(dir.path().join("test.redb")).unwrap(),
    ));
    let db = PasteDb::new(raw.clone()).unwrap();
    let mut target = Paste::new_with_language(
        "needle in the included body".into(),
        "included".into(),
        Some("rust".into()),
        true,
    );
    target.updated_at = Utc::now() - Duration::days(1);
    let excluded = Paste::new_with_language(
        "needle in a newer excluded body".into(),
        "excluded".into(),
        Some("python".into()),
        true,
    );
    let corrupt = Paste::new_with_language(
        "this row should never be deserialized".into(),
        "corrupt".into(),
        Some("python".into()),
        true,
    );
    for paste in [&target, &excluded, &corrupt] {
        db.create(paste).unwrap();
    }
    let txn = raw.begin_write().unwrap();
    txn.open_table(PASTES)
        .unwrap()
        .insert(corrupt.id.as_str(), &[255_u8][..])
        .unwrap();
    txn.commit().unwrap();

    let included_language = |meta: &PasteMeta| meta.language.as_deref() == Some("rust");
    for scope in [SearchScope::All, SearchScope::Body] {
        let hits = db
            .search_scoped_with_options(
                "needle",
                1,
                None,
                None,
                SearchOptions::default(),
                ScopedSearchFilter {
                    scope,
                    predicate: &included_language,
                    canceled: &|| false,
                    project: &|meta, body| (meta, body.map(str::to_owned)),
                },
            )
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.id, target.id);
        assert_eq!(hits[0].1.as_deref(), Some(target.content.as_str()));
    }
}

#[test]
fn canceled_search_stops_visiting_metadata_and_discards_partial_matches() {
    let dir = TempDir::new().unwrap();
    let db = crate::test_support::open_test_database(dir.path().to_str().unwrap());
    for name in ["first", "second", "third"] {
        db.pastes
            .create(&Paste::new("needle".into(), name.into()))
            .unwrap();
    }
    let visited = std::cell::Cell::new(0);
    let hits = db
        .pastes
        .search_scoped_with_options(
            "needle",
            10,
            None,
            None,
            SearchOptions::default(),
            ScopedSearchFilter {
                scope: SearchScope::Body,
                predicate: &|_| {
                    visited.set(visited.get() + 1);
                    true
                },
                canceled: &|| visited.get() >= 1,
                project: &|meta, _| meta,
            },
        )
        .unwrap();
    assert!(hits.is_empty());
    assert_eq!(visited.get(), 1);
}

#[test]
fn paste_search_respects_exact_match_and_top_k_ranking() {
    enum SearchCase {
        ExactMatch,
        TopKRanking,
    }

    let cases = [SearchCase::ExactMatch, SearchCase::TopKRanking];
    for case in cases {
        let (db, _temp) = crate::test_support::setup_temp_db();
        match case {
            SearchCase::ExactMatch => {
                let paste1 = Paste::new("Rust is awesome".to_string(), "p1".to_string());
                let paste2 = Paste::new("Python is great".to_string(), "p2".to_string());
                let paste3 = Paste::new("JavaScript rocks".to_string(), "p3".to_string());

                db.pastes.create(&paste1).expect("create");
                db.pastes.create(&paste2).expect("create");
                db.pastes.create(&paste3).expect("create");

                let results = db
                    .pastes
                    .search_scoped_with_options(
                        "rust",
                        10,
                        None,
                        None,
                        SearchOptions::default(),
                        SearchScope::All,
                    )
                    .expect("search");
                assert_eq!(results.len(), 1);
                assert_eq!(results[0].id, paste1.id);
            }
            SearchCase::TopKRanking => {
                let strongest = Paste::new(
                    "no query term in body".to_string(),
                    "needle-name".to_string(),
                );
                let medium = Paste::new(
                    "contains needle in content".to_string(),
                    "plain-a".to_string(),
                );
                let weak = Paste::new("also needle in content".to_string(), "plain-b".to_string());

                db.pastes.create(&strongest).expect("create");
                db.pastes.create(&medium).expect("create");
                db.pastes.create(&weak).expect("create");

                let results = db
                    .pastes
                    .search_scoped_with_options(
                        "needle",
                        1,
                        None,
                        None,
                        SearchOptions::default(),
                        SearchScope::All,
                    )
                    .expect("search");
                assert_eq!(results.len(), 1);
                assert_eq!(results[0].id, strongest.id);

                let phrase =
                    Paste::new("Loss on validation is reported here".into(), "note".into());
                let wrapped = Paste::new(
                    "LOSS\n\ton validation is reported here".into(),
                    "wrapped".into(),
                );
                db.pastes.create(&phrase).unwrap();
                db.pastes.create(&wrapped).unwrap();
                for index in 0..65 {
                    let partial = Paste::new(
                        "report unrelated results".into(),
                        format!("log on run {index}"),
                    );
                    db.pastes.create(&partial).unwrap();
                }
                for scope in [SearchScope::All, SearchScope::Body] {
                    let hits = db
                        .pastes
                        .search_scoped_with_options(
                            "loss on validation",
                            2,
                            None,
                            None,
                            SearchOptions::default(),
                            scope,
                        )
                        .unwrap();
                    assert_eq!(
                        hits.iter().map(|meta| &meta.id).collect::<Vec<_>>(),
                        [&phrase.id, &wrapped.id]
                    );
                }
            }
        }
    }
}

#[test]
fn paste_search_matches_content_case_insensitively_by_default_and_case_sensitively_when_requested()
{
    let (db, _temp) = crate::test_support::setup_temp_db();
    let paste = Paste::new(
        "The Basic Substring Needle lives only in content.".to_string(),
        "plain-title".to_string(),
    );
    db.pastes.create(&paste).expect("create");

    let default_results = db
        .pastes
        .search_scoped_with_options(
            "basic substring needle",
            10,
            None,
            None,
            SearchOptions::default(),
            SearchScope::All,
        )
        .expect("default search");
    assert_eq!(default_results.len(), 1);
    assert_eq!(default_results[0].id, paste.id);

    let mismatched_case_results = db
        .pastes
        .search_scoped_with_options(
            "basic substring needle",
            10,
            None,
            None,
            SearchOptions {
                case_sensitive: true,
            },
            SearchScope::All,
        )
        .expect("case-sensitive search");
    assert!(mismatched_case_results.is_empty());

    let exact_case_results = db
        .pastes
        .search_scoped_with_options(
            "Basic Substring Needle",
            10,
            None,
            None,
            SearchOptions {
                case_sensitive: true,
            },
            SearchScope::All,
        )
        .expect("case-sensitive search");
    assert_eq!(exact_case_results.len(), 1);
    assert_eq!(exact_case_results[0].id, paste.id);
}
