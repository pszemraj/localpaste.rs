//! Result ordering across title, tags, derived terms and body hits.

use super::*;
use crate::models::paste::SearchScope;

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

    // A short metadata projection can be filled by other identifiers.
    let snippet = Paste::new(
        "Mistral tokenizer snippet\nfrom transformers import AutoTokenizer\nmodel.generate(input_ids, pad_token_id=tokenizer.eos_token_id, past_key_values=None)".into(),
        "sampling".into(),
    );
    db.pastes.create(&snippet).unwrap();
    assert_eq!(
        ranked("mistral generate", 1, false),
        std::slice::from_ref(&snippet.id)
    );
    assert_eq!(ranked("Mistral snippet tokenizer", 1, true), [snippet.id]);
    assert!(ranked("mistral generate", 1, true).is_empty());
    assert!(ranked("Mistral generat", 1, true).is_empty());
    assert!(ranked("Mistral input", 1, true).is_empty());

    let mut tagged = Paste::new("data".into(), "reference".into());
    tagged.tags.push("rag".into());
    let partial = Paste::new("notes".into(), "storage notes".into());
    let word = Paste::new("notes".into(), "RAG guide".into());
    for paste in [&tagged, &partial, &word] {
        db.pastes.create(paste).unwrap();
    }
    for scope in [SearchScope::All, SearchScope::Metadata] {
        let hits = db
            .pastes
            .search_scoped_with_options("rag", 3, None, None, SearchOptions::default(), scope)
            .unwrap();
        assert_eq!(
            hits.iter().map(|row| &row.id).collect::<Vec<_>>(),
            [&word.id, &tagged.id, &partial.id]
        );
    }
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
