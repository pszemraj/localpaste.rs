//! Document projection upgrade uses the ordinary startup backup/rebuild path.

use super::*;
use crate::{
    models::paste::{SearchOptions, SearchScope},
    semantic::PasteKind,
};

#[test]
fn documents_rebuild_from_version_two_without_changing_canonical_content() {
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("db");
    let db = open_test_database(path.to_str().unwrap());
    let paste = Paste::new_with_language(
        "# Code notes\n```rust\nfn main() {}\n```\n".into(),
        "old code filter".into(),
        Some("markdown".into()),
        true,
    );
    db.pastes.create(&paste).unwrap();
    let mut stale = PasteMeta::from(&paste);
    stale.derived.kind = PasteKind::Code;
    install_stale_meta_projection(&db, [stale], 2);
    drop(db);

    let reopened = open_test_database(path.to_str().unwrap());
    assert_eq!(
        reopened.pastes.list_meta(10, None).unwrap()[0].derived.kind,
        PasteKind::Document
    );
    assert_eq!(
        reopened.pastes.get(&paste.id).unwrap().unwrap().content,
        paste.content
    );
    let backups = startup_backup_files(&path);
    assert_eq!(
        backups.len(),
        1,
        "upgrade must preserve a schema-repair backup"
    );
    {
        // Paste rows survive repair unchanged; only the stale marker and
        // projection row show that the backup predates the rebuild.
        let backup = redb::Database::create(&backups[0]).expect("open backup");
        let read_txn = backup.begin_read().expect("begin backup read");
        let marker = read_txn
            .open_table(PASTES_META_STATE)
            .expect("open backup meta state")
            .get(META_SCHEMA_VERSION_KEY)
            .expect("read backup marker")
            .map(|value| bincode::deserialize::<u64>(value.value()).expect("decode marker"));
        assert_eq!(
            marker,
            Some(2),
            "startup backup must predate projection repair"
        );
        let meta = read_txn
            .open_table(PASTES_META)
            .expect("open backup metas")
            .get(paste.id.as_str())
            .expect("read backup meta")
            .map(|value| bincode::deserialize::<PasteMeta>(value.value()).expect("decode meta"));
        assert_eq!(meta.map(|meta| meta.derived.kind), Some(PasteKind::Code));
    }
    drop(reopened);
    let again = open_test_database(path.to_str().unwrap());
    assert_eq!(
        again.pastes.list_meta(10, None).unwrap()[0].derived.kind,
        PasteKind::Document
    );
}

#[test]
fn semantic_kinds_rebuild_from_prior_versions_and_survive_restart() {
    for schema_version in [14, 15, 16, 17, 18, 19, 29, 30, 33, 34, 35, 41] {
        assert_semantic_kinds_rebuild_and_survive_restart(schema_version);
    }
}

#[test]
fn credential_values_leave_derived_metadata_when_version_36_is_rebuilt() {
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("db");
    let db = open_test_database(path.to_str().unwrap());
    let paste = Paste::new_with_language(
        "API_KEY=synthetic credential phrase\nREGION=example".into(),
        "environment".into(),
        Some("makefile".into()),
        true,
    );
    db.pastes.create(&paste).unwrap();
    let mut stale = PasteMeta::from(&paste);
    stale.derived.handle = Some("synthetic credential".into());
    stale.derived.terms = vec!["synthetic".into(), "credential".into()];
    install_stale_meta_projection(&db, [stale], 36);
    drop(db);

    for _ in 0..2 {
        let db = open_test_database(path.to_str().unwrap());
        let rows = db.pastes.list_meta(10, None).unwrap();
        assert_eq!(rows[0].derived.kind, PasteKind::Config);
        assert_eq!(rows[0].derived.handle.as_deref(), Some("api_key region"));
        assert_eq!(rows[0].derived.terms, ["api_key", "region"]);
        let stored = db.pastes.get(&paste.id).unwrap().unwrap();
        assert_eq!(stored.content, paste.content);
        assert_eq!(stored.language, paste.language);
        assert!(stored.language_is_manual);
        assert_eq!(startup_backup_files(&path).len(), 1);
    }
}

/// Rebuild projections that either hid ordinary code or exposed credential
/// values, including mixed scripts, annotated bindings and config fields.
#[test]
fn credential_search_projection_is_rebuilt_from_prior_versions() {
    for version in [38, 39, 40, 42] {
        check_credential_projection(version);
    }
}

fn check_credential_projection(version: u64) {
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("db");
    let db = open_test_database(path.to_str().unwrap());
    let rows = [
        (
            "model = mistral.load(checkpoint)\ntokenizer = mistral.tokenizer(checkpoint)\ngenerate = model.generate\nresponse = generate(inputs, pad_token_id=tokenizer.eos_token_id, past_key_values=cache)",
            Some("python"),
            "mistral generate",
            Some("pad_token_id"),
        ),
        (
            "Anna will test retrieval after we add a separator token:\nAnna will compare retrieval results and keep the separator visible.",
            None,
            "anna retrieval",
            Some("token"),
        ),
        (
            "LR=3e-4 worked best, with warmup of 500 steps. Keep warmup separate when comparing batch size across batch schedules.",
            None,
            "warmup batch",
            Some("lr"),
        ),
        (
            "wandb.login(key=\"syntheticcredential\")\ncheckpoint = os.environ[\"HF_TOKEN\"] = 'syntheticcredential'\nmistral.generate(checkpoint)",
            Some("python"),
            "wandb checkpoint",
            None,
        ),
        (
            "import client\nSERVICE_TOKEN = 'syntheticcredential'\napiKey = 'syntheticcredential'\nclient.connect()",
            Some("python"),
            "client",
            None,
        ),
        (
            "def configure():\n    api_key: str = (\n        'syntheticcredential'\n    )\n    return api_key",
            Some("python"),
            "configure",
            None,
        ),
        (
            "import os\nOPENAI_API_KEY_PROD = 'syntheticcredential'",
            Some("python"),
            "openai_api_key_prod",
            None,
        ),
        (
            r#"{"api-key": "syntheticcredential"}"#,
            Some("json"),
            "api-key",
            None,
        ),
    ];
    let pastes: Vec<_> = rows
        .iter()
        .map(|(body, lang, _, _)| {
            let paste = Paste::new_with_language(
                (*body).into(),
                "example".into(),
                lang.map(str::to_owned),
                lang.is_some(),
            );
            db.pastes.create(&paste).unwrap();
            paste
        })
        .collect();
    let stale = pastes
        .iter()
        .zip(&rows)
        .map(|(paste, (_, _, _, previous_term))| {
            let mut stale = PasteMeta::from(paste);
            stale.derived.terms = vec![previous_term.unwrap_or("syntheticcredential").into()];
            stale.derived.handle = Some(stale.derived.terms[0].clone());
            stale
        });
    install_stale_meta_projection(&db, stale, version);
    drop(db);

    for _ in 0..2 {
        let db = open_test_database(path.to_str().unwrap());
        let search = |query| {
            db.pastes
                .search_scoped_with_options(
                    query,
                    10,
                    None,
                    None,
                    SearchOptions::default(),
                    SearchScope::Metadata,
                )
                .unwrap()
        };
        for (paste, (_, _, query, _)) in pastes.iter().zip(&rows) {
            let hits = search(query);
            assert!(
                hits.iter().any(|row| row.id == paste.id),
                "{query}: {hits:?} / {:?}",
                PasteMeta::from(paste).derived
            );
            for term in query.split_whitespace() {
                assert!(
                    search(term).iter().any(|row| row.id == paste.id),
                    "{term}: {:?}",
                    PasteMeta::from(paste).derived
                );
            }
            let stored = db.pastes.get(&paste.id).unwrap().unwrap();
            assert_eq!(stored.content, paste.content);
            assert_eq!(stored.language, paste.language);
        }
        assert!(search("syntheticcredential").is_empty());
        assert_eq!(startup_backup_files(&path).len(), 1);
    }
}

fn assert_semantic_kinds_rebuild_and_survive_restart(schema_version: u64) {
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("db");
    let db = open_test_database(path.to_str().unwrap());
    let cases = [
        ("# Build\nSRCS = a.c \\\n       b.c\nall: $(SRCS)\n\t$(CC) $(SRCS)\n", "markdown", PasteKind::Document, PasteKind::Code),
        ("# Build\noverride CFLAGS += -g\nall:\n\t$(CC) main.c\n", "markdown", PasteKind::Document, PasteKind::Code),
        ("# Build\nvpath %.c src\nall:\n\tcc main.c\n", "markdown", PasteKind::Document, PasteKind::Code),
        ("# Build\nall:\n\t$(call compile,main.c)\n", "markdown", PasteKind::Document, PasteKind::Code),
        ("# Build\nall:\n\t[ -d out ] || mkdir out\n", "markdown", PasteKind::Document, PasteKind::Code),
        ("# Build\n$(info Building the project)\nall:\n\tcc main.c\n", "markdown", PasteKind::Document, PasteKind::Code),
        ("# Shopping\nDairy:\n\tmilk\n\teggs\n", "markdown", PasteKind::Code, PasteKind::Document),
        ("# Shopping\nDairy:\n\tmilk\n\teggs\n", "shell", PasteKind::Code, PasteKind::Document),
        ("# Todo\nToday:\n\tcall the bank\n\treply to emails\n", "markdown", PasteKind::Code, PasteKind::Document),
        ("# Todo\nToday:\n\tcall the bank\n\treply to emails\n", "makefile", PasteKind::Config, PasteKind::Document),
        ("Groceries:\n\tflour sugar eggs\n", "makefile", PasteKind::Config, PasteKind::Document),
        ("Groceries:\n\tflour sugar eggs\n", "markdown", PasteKind::Code, PasteKind::Document),
        ("Let me know if the function works for you", "javascript", PasteKind::Code, PasteKind::Document),
        ("Let me know if the function works for you (please)", "javascript", PasteKind::Code, PasteKind::Document),
        ("Let me know if the function works for you; thanks", "javascript", PasteKind::Code, PasteKind::Document),
        ("make sure it's done before friday", "", PasteKind::Code, PasteKind::Short),
        ("```\nLet me know if the function works for you\n```", "markdown", PasteKind::Code, PasteKind::Document),
        ("# Load project rules\ninclude rules.mk\n", "markdown", PasteKind::Document, PasteKind::Code),
        ("# Build recipe\ndefine compile\n\t$(CC) main.c\nendef\n", "markdown", PasteKind::Document, PasteKind::Code),
        ("check logs in /var/log/app", "text", PasteKind::Other, PasteKind::Document),
        ("step: 46 loss: 0.262 lr: 0.0001", "", PasteKind::Short, PasteKind::Log),
        ("Train Epoch: 1 [640/60000 (1%)]\tLoss: 1.9354", "", PasteKind::Short, PasteKind::Log),
        ("inspect logs at C:\\projects\\app", "batch", PasteKind::Other, PasteKind::Document),
        ("buy milk - 2 cartons", "text", PasteKind::Other, PasteKind::Document),
        ("$ 5 for a coffee is too much honestly", "text", PasteKind::Other, PasteKind::Document),
        ("> python rocks", "markdown", PasteKind::Code, PasteKind::Document),
        ("class is cancelled today: bring your notes", "markdown", PasteKind::Code, PasteKind::Document),
        ("# Todo\nls", "markdown", PasteKind::Code, PasteKind::Document),
        ("```\nfrom os import path\n# Load\nx = 1\n```", "markdown", PasteKind::Document, PasteKind::Code),
        ("# build all\nfor f in *.c; do cc \"$f\"; done", "markdown", PasteKind::Document, PasteKind::Code),
        ("for file in *.csv; do\n  awk -F, '\n    {\n      if ($3 > largest) largest = $3\n    }\n    END { print largest }\n  ' \"$file\"\ndone", "", PasteKind::Other, PasteKind::Code),
        ("Traceback (most recent call last):\n  File \"demo.py\", line 1, in <module>\n    int('bad')\n> ValueError: invalid literal for int()", "markdown", PasteKind::Document, PasteKind::Log),
        ("", "markdown", PasteKind::Other, PasteKind::Document),
        (" \t\r\n", "markdown", PasteKind::Other, PasteKind::Document),
        ("", "rst", PasteKind::Other, PasteKind::Document),
        (" \t\r\n", "latex", PasteKind::Other, PasteKind::Document),
        (
            "# install\npip install foo",
            "markdown",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "# run it\ndocker run -it --rm ubuntu bash",
            "markdown",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "# deps\nnpm i",
            "markdown",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "# run tests\npytest",
            "markdown",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "# fetch the page\ncurl https://example.com",
            "markdown",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "# connect\nssh user@host",
            "markdown",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "# containers\ndocker ps",
            "markdown",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "# Makefile for app\nCC = gcc\nall:\n\t$(CC) main.c",
            "markdown",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "npm ERR! code 1\nnpm ERR! command failed\n> demo@1.0.0 test\n> pytest",
            "markdown",
            PasteKind::Code,
            PasteKind::Log,
        ),
        (
            "> Traceback (most recent call last):\n>   File \"demo.py\", line 1, in <module>\n> ValueError: bad value",
            "markdown",
            PasteKind::Document,
            PasteKind::Log,
        ),
        (
            "import X",
            "markdown",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "stderr:\n> error: failed\nexit code 1",
            "markdown",
            PasteKind::Document,
            PasteKind::Log,
        ),
        (
            "$ pip install foo bar",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "apt install -y git curl",
            "text",
            PasteKind::Document,
            PasteKind::Other,
        ),
        (
            "rustup update stable",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "FOO=bar cargo build --release",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "cd Program Files\r\ngit status",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "set \"my variable\"\r\n",
            "batch",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "export PATH\r\ncargo check",
            "batch",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "source env\r\ncargo check",
            "batch",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "cd repo && git status\r\n",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "export -n PATH\r\n",
            "batch",
            PasteKind::Document,
            PasteKind::Code,
        ),
        ("export -p\n", "text", PasteKind::Other, PasteKind::Code),
        (
            "export PATH MODE=dev\r\n",
            "batch",
            PasteKind::Document,
            PasteKind::Code,
        ),
        ("cd -P repo\r\n", "batch", PasteKind::Other, PasteKind::Code),
        (
            "source \"project setup.env\"\r\ncargo check",
            "text",
            PasteKind::Other,
            PasteKind::Code,
        ),
        (
            "set \"long variable name=value\"\r\n",
            "batch",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "set \"my variable=hello world\"\n",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "set long variable name=value\r\n",
            "batch",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "cd /d C:\\work\r\n",
            "batch",
            PasteKind::Other,
            PasteKind::Code,
        ),
        (
            "cd C:\\Program Files\r\n",
            "batch",
            PasteKind::Other,
            PasteKind::Code,
        ),
        (
            "set /p prompt=Enter your full name\r\n",
            "batch",
            PasteKind::Other,
            PasteKind::Code,
        ),
        (
            "set timer for 10 minutes\r\n",
            "batch",
            PasteKind::Other,
            PasteKind::Document,
        ),
        (
            "source code is at https://example.com\r\n",
            "batch",
            PasteKind::Other,
            PasteKind::Document,
        ),
        (
            "VGhpcyBpcyBhIHNlY3JldCB0b2tlbg==",
            "text",
            PasteKind::Document,
            PasteKind::Other,
        ),
        (
            "debug: true\nname: foo",
            "text",
            PasteKind::Log,
            PasteKind::Config,
        ),
        (
            "Warning: do not touch the deployment settings.",
            "text",
            PasteKind::Log,
            PasteKind::Document,
        ),
        (
            "Hello, Bob\nSee you soon, Alice",
            "text",
            PasteKind::Other,
            PasteKind::Document,
        ),
        (
            "Just a reminder to save your work.",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "```python\nprint('hello')\n```",
            "markdown",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "```json\n{\"a\":1}\n```",
            "markdown",
            PasteKind::Document,
            PasteKind::Config,
        ),
        (
            "sudo systemctl restart nginx",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "INFO Starting the server",
            "text",
            PasteKind::Document,
            PasteKind::Log,
        ),
        (
            "[INFO] Server started successfully",
            "text",
            PasteKind::Document,
            PasteKind::Log,
        ),
        (
            "thread 'main' panicked at src/main.rs:12:5",
            "text",
            PasteKind::Document,
            PasteKind::Log,
        ),
        (
            "Git is down for scheduled maintenance.",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "[INFO] Server started\nINFO Starting worker\nWARN Queue full",
            "dockerfile",
            PasteKind::Config,
            PasteKind::Log,
        ),
        (
            "thread 'main' panicked at src/main.rs:12:5",
            "html",
            PasteKind::Code,
            PasteKind::Log,
        ),
        (
            "info about the current project",
            "text",
            PasteKind::Log,
            PasteKind::Document,
        ),
        (
            "echo chamber is a common metaphor",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "Dear team,\nsudo is required only in some environments.",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "info () { printf hello; }",
            "shell",
            PasteKind::Log,
            PasteKind::Code,
        ),
        (
            "ERROR\tcount\tname\n404\t2\twidget",
            "tsv",
            PasteKind::Log,
            PasteKind::Other,
        ),
        (
            "```\nhello world this is a plain note\n```",
            "markdown",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "```text\nINFO Starting server\n```",
            "markdown",
            PasteKind::Document,
            PasteKind::Log,
        ),
        (
            "fn main() {}\n// thread 'main' panicked at src/main.rs:12:5",
            "rust",
            PasteKind::Log,
            PasteKind::Code,
        ),
        (
            "ERROR\tcount\tname",
            "tsv",
            PasteKind::Log,
            PasteKind::Other,
        ),
        (
            "```\nERROR\tcount\tname\n404\t2\twidget\n```",
            "markdown",
            PasteKind::Document,
            PasteKind::Other,
        ),
        (
            "make sure to save your work before leaving",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "git history helps explain this change",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "cd app\nnpm install\nnpm run dev",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "just wanted to say thanks for your help",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "INFO (main) Starting the server",
            "text",
            PasteKind::Document,
            PasteKind::Log,
        ),
        (
            "info Resolving packages...\nwarning Retrying request\nsuccess Saved lockfile.",
            "text",
            PasteKind::Document,
            PasteKind::Log,
        ),
        (
            "INFO\tStarting worker\nERROR\tWorker stopped",
            "tsv",
            PasteKind::Other,
            PasteKind::Log,
        ),
        (
            "$ cargo run\nthread 'main' panicked at src/main.rs:12:5",
            "text",
            PasteKind::Document,
            PasteKind::Log,
        ),
        (
            "set timer for 10 minutes",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "set the table for 6 people before dinner",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "export markets are down 5% this quarter",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "source code is at https://example.com",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "set oven to 180C",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "set default timeout to 30s",
            "text",
            PasteKind::Code,
            PasteKind::Document,
        ),
        (
            "git rev-parse HEAD",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "git blame README.md",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        (
            "cd repo\r\ngit submodule update",
            "text",
            PasteKind::Document,
            PasteKind::Code,
        ),
        // An unlabeled paste too short to classify is Short, whatever kind an
        // older projection guessed for it; a single URL stays a Link.
        (
            "if ready:\n\tresult = 1",
            "",
            PasteKind::Document,
            PasteKind::Short,
        ),
        (
            "These release notes need a careful review before we share them with the team tomorrow.",
            "",
            PasteKind::Document,
            PasteKind::Document,
        ),
        (
            "fn main() {\n    println!(\"hi\");\n}",
            "",
            PasteKind::Code,
            PasteKind::Short,
        ),
        // The new minimum only reclassifies unlabeled content, preserving
        // stored languages and their lock state through both restarts.
        (
            "fn main() {\n    println!(\"hi\");\n}",
            "rust",
            PasteKind::Code,
            PasteKind::Code,
        ),
        (
            "https://example.com/some/page",
            "",
            PasteKind::Link,
            PasteKind::Link,
        ),
        (
            "OPENAI_API_KEY=fake-test-secret\nLOCAL_MODE=offline",
            "",
            PasteKind::Other,
            PasteKind::Config,
        ),
    ];
    let pastes: Vec<_> = cases
        .iter()
        .map(|(content, language, _, _)| {
            Paste::new_with_language(
                (*content).into(),
                "review notes".into(),
                (!language.is_empty()).then(|| (*language).into()),
                !language.is_empty(),
            )
        })
        .collect();
    for paste in &pastes {
        db.pastes.create(paste).unwrap();
    }
    install_stale_meta_projection(
        &db,
        pastes
            .iter()
            .zip(&cases)
            .map(|(paste, (_, _, stale_kind, _))| {
                let mut stale = PasteMeta::from(paste);
                stale.derived.kind = *stale_kind;
                stale.derived.handle = Some(
                    if paste.content.starts_with("OPENAI_API_KEY=") {
                        "fake-test-secret"
                    } else {
                        "old projection handle"
                    }
                    .into(),
                );
                stale
            }),
        schema_version,
    );
    drop(db);

    let assert_rebuilt = || {
        let reopened = open_test_database(path.to_str().unwrap());
        let metas = reopened.pastes.list_meta(pastes.len(), None).unwrap();
        for (paste, (_, _, _, expected)) in pastes.iter().zip(&cases) {
            let rebuilt = metas.iter().find(|meta| meta.id == paste.id).unwrap();
            assert_eq!(
                rebuilt.derived.kind, *expected,
                "content: {}",
                paste.content
            );
            assert_eq!(rebuilt.derived, PasteMeta::from(paste).derived);
            if paste.content.starts_with("OPENAI_API_KEY=") {
                assert!(rebuilt
                    .derived
                    .handle
                    .as_deref()
                    .is_some_and(|handle| !handle.contains("fake-test-secret")));
            }
            let stored = reopened.pastes.get(&paste.id).unwrap().unwrap();
            assert_eq!(stored.content, paste.content);
            assert_eq!(stored.language, paste.language);
            assert_eq!(stored.language_is_manual, paste.language_is_manual);
        }
        drop(reopened);
    };

    assert_rebuilt();
    assert_eq!(
        startup_backup_files(&path).len(),
        1,
        "v{schema_version} upgrade must create one backup"
    );

    assert_rebuilt();
    assert_eq!(
        startup_backup_files(&path).len(),
        1,
        "current projection restart must not create another backup"
    );
}

#[test]
fn auto_detected_shell_sequence_persists_as_code_projection() {
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("db");
    let db = open_test_database(path.to_str().unwrap());
    let paste = Paste::new(
        "# setup environment\nexport MODE=dev\nsource .env\nmkdir -p out\ncargo build --release\n"
            .into(),
        "setup".into(),
    );
    assert_eq!(paste.language.as_deref(), Some("shell"));
    assert!(!paste.language_is_manual);
    db.pastes.create(&paste).unwrap();
    assert_eq!(
        db.pastes.list_meta(10, None).unwrap()[0].derived.kind,
        PasteKind::Code
    );
    drop(db);

    let reopened = open_test_database(path.to_str().unwrap());
    let stored = reopened.pastes.get(&paste.id).unwrap().unwrap();
    assert_eq!(stored.language.as_deref(), Some("shell"));
    assert!(!stored.language_is_manual);
    assert_eq!(
        reopened.pastes.list_meta(10, None).unwrap()[0].derived.kind,
        PasteKind::Code
    );
}
