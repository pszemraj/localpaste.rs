//! Shared metadata collection rules for backend search and sidebar rendering.

use crate::backend::PasteSummary;
use chrono::{DateTime, Local, Utc};
use localpaste_core::semantic::PasteKind;

/// Smart collection applied to paste metadata before search limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidebarCollection {
    All,
    Today,
    Week,
    Recent,
    Unfiled,
    Code,
    Documents,
    Config,
    Logs,
    Links,
    Short,
    Other,
}

impl SidebarCollection {
    /// Stable value used to persist the active sidebar collection.
    ///
    /// # Returns
    /// The collection's storage label.
    pub(crate) fn storage_value(&self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Today => "today",
            Self::Week => "week",
            Self::Recent => "recent",
            Self::Unfiled => "unfiled",
            Self::Code => "code",
            Self::Documents => "documents",
            Self::Config => "config",
            Self::Logs => "logs",
            Self::Links => "links",
            Self::Short => "short",
            Self::Other => "other",
        }
    }

    /// Restores a collection from its persisted label.
    ///
    /// # Returns
    /// The recognized collection, or `None` for an unknown label.
    pub(crate) fn from_storage_value(value: &str) -> Option<Self> {
        match value {
            "all" => Some(Self::All),
            "today" => Some(Self::Today),
            "week" => Some(Self::Week),
            "recent" => Some(Self::Recent),
            "unfiled" => Some(Self::Unfiled),
            "code" => Some(Self::Code),
            "documents" => Some(Self::Documents),
            "config" => Some(Self::Config),
            "logs" => Some(Self::Logs),
            "links" => Some(Self::Links),
            "short" => Some(Self::Short),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// Captures one set of time boundaries for a list/search projection.
///
/// # Returns
/// Local day, week cutoff day, and thirty-day UTC cutoff.
pub(crate) fn current_filter_cutoffs() -> (chrono::NaiveDate, chrono::NaiveDate, DateTime<Utc>) {
    let local_now = Local::now();
    let today = local_now.date_naive();
    (
        today,
        today - chrono::Duration::days(7),
        local_now.with_timezone(&Utc) - chrono::Duration::days(30),
    )
}

struct SummaryPattern {
    kind: PasteKind,
    file_suffixes: &'static [&'static str],
    languages: &'static [&'static str],
    name_needles: &'static [&'static str],
    tag_needles: &'static [&'static str],
}

const SUMMARY_PATTERNS: [(SidebarCollection, SummaryPattern); 4] = [
    (
        SidebarCollection::Code,
        SummaryPattern {
            kind: PasteKind::Code,
            file_suffixes: CODE_FILE_SUFFIXES,
            languages: &[
                "rust",
                "python",
                "javascript",
                "typescript",
                "go",
                "java",
                "kotlin",
                "swift",
                "ruby",
                "php",
                "c",
                "cpp",
                "cs",
                "shell",
                "powershell",
                "sql",
                "html",
                "css",
                "scss",
                "sass",
                "dart",
                "zig",
                "lua",
                "perl",
                "elixir",
            ],
            name_needles: &[
                ".rs", ".py", ".js", ".ts", ".go", ".java", ".cs", ".sql", ".sh", "snippet",
                "script", ".ps1", ".rb", ".php", ".cpp", ".kt", ".swift", ".lua", ".pl", ".zig",
                "class", "function", "cargo ", "pytest ", "python ", "docker ", "kubectl ", "npm ",
                "pnpm ", "make ", "just ",
            ],
            tag_needles: &["code", "snippet", "script"],
        },
    ),
    (
        SidebarCollection::Config,
        SummaryPattern {
            kind: PasteKind::Config,
            file_suffixes: CONFIG_FILE_SUFFIXES,
            languages: &[
                "json",
                "jsonl",
                "yaml",
                "toml",
                "xml",
                "dockerfile",
                "makefile",
            ],
            name_needles: &[
                "config",
                "settings",
                ".env",
                ".yml",
                ".yaml",
                ".json",
                ".toml",
                ".xml",
                ".ini",
                ".cfg",
                ".conf",
                "dockerfile",
                "compose",
                "docker-compose",
                "k8s",
                "kubernetes",
                "helm",
            ],
            tag_needles: &[
                "config",
                "settings",
                "env",
                "docker",
                "k8s",
                "kubernetes",
                "helm",
            ],
        },
    ),
    (
        SidebarCollection::Logs,
        SummaryPattern {
            kind: PasteKind::Log,
            file_suffixes: LOG_FILE_SUFFIXES,
            languages: &["log"],
            name_needles: &[
                "log",
                "logs",
                "trace",
                "stderr",
                "stdout",
                "error",
                "traceback",
                "panic",
                "crash",
                "journalctl",
            ],
            tag_needles: &[
                "log",
                "logs",
                "trace",
                "stderr",
                "stdout",
                "error",
                "traceback",
                "panic",
            ],
        },
    ),
    (
        SidebarCollection::Links,
        SummaryPattern {
            kind: PasteKind::Link,
            file_suffixes: &[],
            languages: &[],
            name_needles: &["http://", "https://", "www.", "url", "link", "links"],
            tag_needles: &["url", "link", "links", "bookmark"],
        },
    ),
];

const CODE_FILE_SUFFIXES: &[&str] = &[
    ".rs", ".py", ".js", ".ts", ".go", ".java", ".cs", ".sql", ".sh", ".ps1", ".rb", ".php",
    ".cpp", ".c", ".h", ".hpp", ".kt", ".swift", ".lua", ".pl", ".zig",
];
const CONFIG_FILE_SUFFIXES: &[&str] = &[
    ".json", ".yml", ".yaml", ".toml", ".xml", ".ini", ".cfg", ".conf", ".env",
];
const LOG_FILE_SUFFIXES: &[&str] = &[".log", ".out", ".err", ".trace", ".stdout", ".stderr"];
const COMMAND_NAME_PREFIXES: &[&str] = &[
    "cargo ",
    "pytest ",
    "python ",
    "uv ",
    "pip ",
    "git ",
    "docker ",
    "kubectl ",
    "npm ",
    "pnpm ",
    "make ",
    "just ",
    "curl ",
    "wget ",
    "ssh ",
    "torchrun ",
];

fn language_in_set(language: Option<&str>, values: &[&str]) -> bool {
    let Some(language) = language.map(str::trim).filter(|value| !value.is_empty()) else {
        return false;
    };
    let canonical = localpaste_core::detection::canonical::canonicalize(language);
    values
        .iter()
        .any(|value| canonical.eq_ignore_ascii_case(value))
}

fn summary_matches(item: &PasteSummary, pattern: &SummaryPattern, explicit: bool) -> bool {
    if (!explicit && item.derived.kind == pattern.kind)
        || language_in_set(item.language.as_deref(), pattern.languages)
    {
        return true;
    }

    let name = item.name.to_ascii_lowercase();
    let title = name.trim();
    if pattern
        .file_suffixes
        .iter()
        .any(|suffix| title.ends_with(suffix))
    {
        return true;
    }

    let specific_title = match pattern.kind {
        PasteKind::Code => COMMAND_NAME_PREFIXES.iter().any(|prefix| {
            if explicit {
                // These commands also introduce ordinary prose titles.
                !matches!(*prefix, "make " | "just ") && item.name.trim().starts_with(prefix)
            } else {
                title.starts_with(prefix)
            }
        }),
        PasteKind::Config => explicit && matches!(title, "dockerfile" | "makefile"),
        PasteKind::Link => {
            !title.contains(char::is_whitespace)
                && (title.starts_with("http://")
                    || title.starts_with("https://")
                    || title.starts_with("www.")
                    || title.contains("://"))
        }
        _ => false,
    };
    if specific_title {
        return true;
    }
    if explicit || pattern.kind == PasteKind::Log {
        // A title fragment such as the "log" in "analog" carries no log
        // evidence. Named log files already matched their suffix above.
        return (!explicit && contains_keyword(title, pattern.name_needles))
            || item
                .tags
                .iter()
                .any(|tag| contains_keyword(tag, pattern.tag_needles));
    }
    pattern
        .name_needles
        .iter()
        .any(|needle| name.contains(needle))
        || item.tags.iter().any(|tag| {
            let tag = tag.to_ascii_lowercase();
            pattern
                .tag_needles
                .iter()
                .any(|needle| tag.contains(needle))
        })
}

/// Whether a title or tag contains one of the supplied whole keywords.
fn contains_keyword(text: &str, keywords: &[&str]) -> bool {
    text.split(|ch: char| !ch.is_alphanumeric()).any(|word| {
        keywords
            .iter()
            .any(|keyword| word.eq_ignore_ascii_case(keyword))
    })
}

/// Returns whether a summary matches one of the semantic sidebar collections.
///
/// # Arguments
/// - `item`: Sidebar summary under evaluation.
/// - `collection`: Semantic collection bucket to test.
///
/// # Returns
/// `true` when derived kind or legacy summary heuristics match the requested
/// semantic collection bucket.
fn matches_semantic_collection(item: &PasteSummary, collection: SidebarCollection) -> bool {
    if localpaste_core::semantic::is_document_language(item.language.as_deref())
        && item.derived.kind == PasteKind::Document
    {
        return collection == SidebarCollection::Documents;
    }
    // Strong runtime log structure can override an incidental locked detector
    // label, so that stale label must not put the same log back in Code/Config.
    if item.derived.kind == PasteKind::Log {
        return collection == SidebarCollection::Logs;
    }
    let explicit = item.derived.kind == PasteKind::Document;
    match collection {
        SidebarCollection::Documents => {
            explicit
                && !SUMMARY_PATTERNS
                    .iter()
                    .any(|(_, pattern)| summary_matches(item, pattern, true))
        }
        SidebarCollection::Short => item.derived.kind == PasteKind::Short,
        SidebarCollection::Other => item.derived.kind == PasteKind::Other,
        _ => SUMMARY_PATTERNS
            .iter()
            .find(|(candidate, _)| *candidate == collection)
            .is_some_and(|(_, pattern)| summary_matches(item, pattern, explicit)),
    }
}

/// Tests one sidebar summary against active collection and language filters.
///
/// # Arguments
/// - `item`: Sidebar summary to test.
/// - `active_collection`: Active smart collection filter.
/// - `active_language_filter`: Optional active language filter.
/// - `today_local`: Current local calendar day.
/// - `week_cutoff_day`: Oldest local calendar day included in `This Week`.
/// - `recent_cutoff`: Oldest UTC instant included in `Recent`.
///
/// # Returns
/// `true` when the item should remain visible under the provided filters.
pub(crate) fn matches_active_filters(
    item: &PasteSummary,
    active_collection: &SidebarCollection,
    active_language_filter: Option<&str>,
    today_local: chrono::NaiveDate,
    week_cutoff_day: chrono::NaiveDate,
    recent_cutoff: DateTime<Utc>,
) -> bool {
    let updated_local_day = item.updated_at.with_timezone(&Local).date_naive();
    let collection_match = match active_collection {
        SidebarCollection::All => true,
        SidebarCollection::Today => updated_local_day == today_local,
        SidebarCollection::Week => updated_local_day >= week_cutoff_day,
        SidebarCollection::Recent => item.updated_at >= recent_cutoff,
        SidebarCollection::Unfiled => item.folder_id.is_none(),
        SidebarCollection::Code
        | SidebarCollection::Documents
        | SidebarCollection::Config
        | SidebarCollection::Logs
        | SidebarCollection::Links
        | SidebarCollection::Short
        | SidebarCollection::Other => matches_semantic_collection(item, active_collection.clone()),
    };
    if !collection_match {
        return false;
    }
    match active_language_filter {
        None => true,
        Some(lang) => {
            let canonical_filter = localpaste_core::detection::canonical::canonicalize(lang);
            item.language
                .as_deref()
                .map(localpaste_core::detection::canonical::canonicalize)
                .map(|value| value == canonical_filter)
                .unwrap_or(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prose_documents_ignore_title_fragments_and_partial_tags() {
        let mut item = PasteSummary {
            id: "prose".into(),
            name: "notes".into(),
            language: None,
            content_len: 30,
            updated_at: Utc::now(),
            folder_id: None,
            tags: vec!["blog".into(), "transcript".into()],
            derived: localpaste_core::semantic::DerivedMeta {
                kind: PasteKind::Document,
                ..Default::default()
            },
            match_excerpt: None,
        };
        for title in [
            "holographic-otter",
            "analog-badger",
            "Blog draft",
            "Changelog",
            "Technology notes",
            "Meeting transcript",
            "Product description",
            "Things to make tomorrow",
            "just notes",
            "make a note",
            "Python 3.12 is now installed",
            "Git is down for maintenance",
            "Brew is ready for deployment",
        ] {
            item.name = title.into();
            assert!(
                matches_semantic_collection(&item, SidebarCollection::Documents),
                "{title}"
            );
            for collection in [
                SidebarCollection::Code,
                SidebarCollection::Config,
                SidebarCollection::Logs,
                SidebarCollection::Links,
            ] {
                assert!(
                    !matches_semantic_collection(&item, collection.clone()),
                    "{title}: {collection:?}"
                );
            }
        }
        item.name = "notes".into();
        item.tags = vec!["server-logs".into()];
        assert!(matches_semantic_collection(&item, SidebarCollection::Logs));
        assert!(!matches_semantic_collection(
            &item,
            SidebarCollection::Documents
        ));

        item.tags = vec!["blog".into()];
        for kind in [PasteKind::Short, PasteKind::Other, PasteKind::Code] {
            item.derived.kind = kind;
            for title in ["holographic-otter", "analog-badger", "Blog draft"] {
                item.name = title.into();
                assert!(
                    !matches_semantic_collection(&item, SidebarCollection::Logs),
                    "{kind:?}: {title}"
                );
            }
            for title in ["server log", "deploy.log", "compile-stderr"] {
                item.name = title.into();
                assert!(
                    matches_semantic_collection(&item, SidebarCollection::Logs),
                    "{kind:?}: {title}"
                );
            }
        }
    }

    #[test]
    fn documents_exclude_code_even_with_code_titles_and_tags() {
        let mut item = PasteSummary {
            id: "doc".into(),
            name: "function snippet.rs".into(),
            language: Some("markdown".into()),
            content_len: 30,
            updated_at: Utc::now(),
            folder_id: None,
            tags: vec!["code".into()],
            derived: localpaste_core::semantic::DerivedMeta {
                kind: PasteKind::Document,
                ..Default::default()
            },
            match_excerpt: None,
        };
        assert!(matches_semantic_collection(
            &item,
            SidebarCollection::Documents
        ));
        assert!(!matches_semantic_collection(&item, SidebarCollection::Code));
        item.language = None;
        item.derived.kind = PasteKind::Document;
        assert!(matches_semantic_collection(&item, SidebarCollection::Code));
        assert!(!matches_semantic_collection(
            &item,
            SidebarCollection::Documents
        ));
        item.name = "notes".into();
        item.tags.clear();
        assert!(matches_semantic_collection(
            &item,
            SidebarCollection::Documents
        ));
        assert!(!matches_semantic_collection(&item, SidebarCollection::Code));
    }

    #[test]
    fn detected_fenced_snippets_and_documents_reach_their_semantic_collections() {
        let mut cases = [
            (
                "```python\nprint('hello from the LocalPaste classification fixture')\n```",
                PasteKind::Code,
                SidebarCollection::Code,
            ),
            (
                "```json\n{\"name\":\"Ada\",\"description\":\"LocalPaste classification fixture\"}\n```",
                PasteKind::Config,
                SidebarCollection::Config,
            ),
            (
                "{\"name\":\"Ada\"}\n{\"name\":\"Grace\"}\n",
                PasteKind::Config,
                SidebarCollection::Config,
            ),
            (
                "~~~sh\necho \"hello from the LocalPaste semantic classification fixture\"\n~~~",
                PasteKind::Code,
                SidebarCollection::Code,
            ),
            (
                "```\necho \"hello from the LocalPaste semantic classification fixture\"\n```",
                PasteKind::Code,
                SidebarCollection::Code,
            ),
            (
                "# Notes about the example\n```python\nprint('hello from LocalPaste')\n```",
                PasteKind::Document,
                SidebarCollection::Documents,
            ),
            (
                "```markdown\n# Read me before running the LocalPaste classification fixture\n```",
                PasteKind::Document,
                SidebarCollection::Documents,
            ),
            (
                "[INFO] Server started on port 3055\nINFO Starting background worker\nWARN Queue full",
                PasteKind::Log,
                SidebarCollection::Logs,
            ),
            (
                "thread 'main' panicked at src/main.rs:12:5:\ncalled `Option::unwrap()` on a `None` value\nnote: run with `RUST_BACKTRACE=1` to display a backtrace",
                PasteKind::Log,
                SidebarCollection::Logs,
            ),
            (
                "```\nhello world this is a plain note about the LocalPaste fixture\n```",
                PasteKind::Document,
                SidebarCollection::Documents,
            ),
            (
                "```text\nhello world this is a plain note about the LocalPaste fixture\n```",
                PasteKind::Document,
                SidebarCollection::Documents,
            ),
        ]
        .into_iter()
        .map(|(content, kind, collection)| {
            (
                localpaste_core::models::paste::Paste::new(content.into(), "notes".into()),
                kind,
                Some(collection),
            )
        })
        .collect::<Vec<_>>();
        // Without a language these are too short to classify, so no content
        // kind claims them on a few words of evidence; the Short filter lists them.
        for content in [
            "sudo systemctl restart nginx",
            "echo hello world",
            "INFO Starting the server",
            "[INFO] Server started successfully",
            "info about the current project",
            "echo chamber is a common metaphor",
            "Dear team,\nsudo is required only in some environments.",
            "Python 3.12 is now installed on the workstation.",
            "Git is down for scheduled maintenance.",
        ] {
            cases.push((
                localpaste_core::models::paste::Paste::new(content.into(), "notes".into()),
                PasteKind::Short,
                Some(SidebarCollection::Short),
            ));
        }
        for (content, kind) in [
            ("# install\napt install -y git curl", PasteKind::Other),
            ("# build\nFOO=bar cargo build --release", PasteKind::Code),
            ("# install\n> apt install -y git curl", PasteKind::Other),
            ("# build\n> FOO=bar cargo build --release", PasteKind::Code),
            ("# Notes\nThis is a manual document.", PasteKind::Document),
            ("", PasteKind::Document),
            (" \n\t", PasteKind::Document),
        ] {
            for content in [content.to_owned(), content.replace('\n', "\r\n")] {
                for language in if kind == PasteKind::Document {
                    &["markdown", "rst", "latex"][..]
                } else {
                    &["markdown"][..]
                } {
                    let paste = localpaste_core::models::paste::Paste::new_with_language(
                        content.clone(),
                        "notes".into(),
                        Some((*language).into()),
                        true,
                    );
                    cases.push((
                        paste,
                        kind,
                        match kind {
                            PasteKind::Document => Some(SidebarCollection::Documents),
                            PasteKind::Code => Some(SidebarCollection::Code),
                            _ => None,
                        },
                    ));
                }
            }
        }
        for (paste, kind, collection) in cases {
            let content = &paste.content;
            let meta = localpaste_core::models::paste::PasteMeta::from(&paste);
            assert_eq!(meta.derived.kind, kind, "{content}: {:?}", meta.language);
            let item = PasteSummary {
                id: meta.id,
                name: meta.name,
                language: meta.language,
                content_len: meta.content_len,
                updated_at: meta.updated_at,
                folder_id: meta.folder_id,
                tags: meta.tags,
                derived: meta.derived,
                match_excerpt: None,
            };
            if let Some(collection) = collection {
                assert!(
                    matches_semantic_collection(&item, collection.clone()),
                    "{content}: {collection:?}"
                );
            }
            if kind != PasteKind::Document {
                assert!(
                    !matches_semantic_collection(&item, SidebarCollection::Documents),
                    "{content}"
                );
            }
            if kind != PasteKind::Short {
                assert!(
                    !matches_semantic_collection(&item, SidebarCollection::Short),
                    "{content}"
                );
            } else {
                for collection in [
                    SidebarCollection::Code,
                    SidebarCollection::Config,
                    SidebarCollection::Logs,
                    SidebarCollection::Links,
                ] {
                    assert!(
                        !matches_semantic_collection(&item, collection.clone()),
                        "{content}: {collection:?}"
                    );
                }
            }
            assert_eq!(
                matches_semantic_collection(&item, SidebarCollection::Other),
                kind == PasteKind::Other,
                "{content}"
            );
            if kind == PasteKind::Log {
                assert!(
                    !matches_semantic_collection(&item, SidebarCollection::Config),
                    "{content}"
                );
                assert!(
                    !matches_semantic_collection(&item, SidebarCollection::Code),
                    "{content}"
                );
            }
        }
    }

    #[test]
    fn every_collection_restores_from_its_storage_value() {
        for collection in [
            SidebarCollection::All,
            SidebarCollection::Today,
            SidebarCollection::Week,
            SidebarCollection::Recent,
            SidebarCollection::Unfiled,
            SidebarCollection::Code,
            SidebarCollection::Documents,
            SidebarCollection::Config,
            SidebarCollection::Logs,
            SidebarCollection::Links,
            SidebarCollection::Short,
            SidebarCollection::Other,
        ] {
            assert_eq!(
                SidebarCollection::from_storage_value(collection.storage_value()),
                Some(collection)
            );
        }
        assert_eq!(SidebarCollection::Short.storage_value(), "short");
    }

    #[test]
    fn smart_summary_heuristics_cover_suffixes_commands_and_urls() {
        let mut base = PasteSummary {
            id: "id".to_string(),
            name: "sample".to_string(),
            language: None,
            content_len: 10,
            updated_at: chrono::Utc::now(),
            folder_id: None,
            tags: Vec::new(),
            derived: Default::default(),
            match_excerpt: None,
        };
        base.derived.kind = PasteKind::Document;

        let explicit_document = PasteSummary {
            name: "deploy.log".to_string(),
            language: Some("markdown".to_string()),
            ..base.clone()
        };
        assert!(matches_semantic_collection(
            &explicit_document,
            SidebarCollection::Documents
        ));
        assert!(!matches_semantic_collection(
            &explicit_document,
            SidebarCollection::Logs
        ));
        let tagged_log = PasteSummary {
            tags: vec!["logs".to_string()],
            ..base.clone()
        };
        assert!(matches_semantic_collection(
            &tagged_log,
            SidebarCollection::Logs
        ));
        assert!(!matches_semantic_collection(
            &tagged_log,
            SidebarCollection::Documents
        ));

        let code = PasteSummary {
            name: "cargo test --workspace".to_string(),
            ..base.clone()
        };
        let config = PasteSummary {
            name: "docker-compose.override.yml".to_string(),
            ..base.clone()
        };
        let log = PasteSummary {
            name: "panic.stderr".to_string(),
            ..base.clone()
        };
        let link = PasteSummary {
            name: "https://example.com/docs".to_string(),
            ..base
        };

        assert!(matches_semantic_collection(&code, SidebarCollection::Code));
        assert!(matches_semantic_collection(
            &config,
            SidebarCollection::Config
        ));
        assert!(matches_semantic_collection(&log, SidebarCollection::Logs));
        assert!(matches_semantic_collection(&link, SidebarCollection::Links));
        for item in [code, config, log, link] {
            assert!(!matches_semantic_collection(
                &item,
                SidebarCollection::Documents
            ));
        }
    }

    #[test]
    fn derived_kind_overrides_weak_name_and_tag_heuristics() {
        let base = PasteSummary {
            id: "id".to_string(),
            name: "plain".to_string(),
            language: None,
            content_len: 10,
            updated_at: chrono::Utc::now(),
            folder_id: None,
            tags: Vec::new(),
            derived: Default::default(),
            match_excerpt: None,
        };

        let code = PasteSummary {
            derived: localpaste_core::semantic::DerivedMeta {
                kind: PasteKind::Code,
                handle: Some("fn handle_request".to_string()),
                terms: vec!["handle_request".to_string()],
            },
            ..base.clone()
        };
        let config = PasteSummary {
            derived: localpaste_core::semantic::DerivedMeta {
                kind: PasteKind::Config,
                handle: Some("model gpt-4".to_string()),
                terms: vec!["gpt-4".to_string()],
            },
            ..base.clone()
        };
        let log = PasteSummary {
            derived: localpaste_core::semantic::DerivedMeta {
                kind: PasteKind::Log,
                handle: Some("panic failed".to_string()),
                terms: vec!["panic".to_string()],
            },
            ..base.clone()
        };
        let link = PasteSummary {
            derived: localpaste_core::semantic::DerivedMeta {
                kind: PasteKind::Link,
                handle: Some("example.com".to_string()),
                terms: vec!["example".to_string()],
            },
            ..base
        };

        assert!(matches_semantic_collection(&code, SidebarCollection::Code));
        assert!(matches_semantic_collection(
            &config,
            SidebarCollection::Config
        ));
        assert!(matches_semantic_collection(&log, SidebarCollection::Logs));
        assert!(matches_semantic_collection(&link, SidebarCollection::Links));
    }
}
