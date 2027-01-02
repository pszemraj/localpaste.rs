//! Command-versus-prose regressions for notes that start with a tool name.

use super::commands::{extract_command_handle, has_prose_grammar, ShellCheck};
use super::{derive, PasteKind};
use crate::models::paste::{Paste, PasteMeta};
use crate::test_support::{assert_derived_kinds, kind_unless_short};

fn with_crlf(content: &str) -> [String; 2] {
    [content.to_owned(), content.replace('\n', "\r\n")]
}

#[test]
fn sentences_led_by_tool_names_stay_documents() {
    for content in [
        "git history doesn't lie about who broke the build",
        "git history from 2019 explains why the parser is so odd",
        "git push got rejected, someone force pushed main",
        "git blame says it was me, but I swear it wasn't",
        "echo chamber is what twitter's become",
        "echo what Sam said, great work everyone!",
        "echo hello there this is fine",
        "curl up with a good book tonight",
        "mkdir fails on the shared drive again today",
        "conda keeps hanging when I install pytorch, any tips?",
        "cargo build takes forever on my laptop, any ideas?",
        "npm install keeps failing behind the corporate proxy",
        "ssh keys need rotating every 90 days per the security policy",
        "brew a fresh pot of coffee for the 9am standup",
        "sudo make me a sandwich please",
        "make sure it's plugged in before you call IT",
        "cd and/or vinyl, whichever is cheaper",
        "git status shows what changed\ngit add stages files\ngit commit records them",
        "make retries configurable\n\nAdds RETRY_LIMIT to the environment so ops can tune it.",
        "cd repo\ngit pull\nThen tell the team the release notes are ready.",
        "rm is scary, double check before running it",
        "grep for the error in the logs please",
        "tar pit at La Brea was fun",
        "jq is great for this kind of thing",
        "gh pages deploy failed again?",
        "mv the old files out of the way before you start",
        "cp is faster than rsync for small files",
        "sed and awk are older than most of us",
        "chmod gives me a headache every time",
        "helm charts are a mess when you have too many values",
        "terraform apply scared the whole team yesterday",
        "scp keeps timing out when the VPN is down",
        "ffmpeg took forever on that video, any ideas?",
        "rm old files\nThen tell the team the cleanup is done.",
    ] {
        for content in with_crlf(content) {
            assert_eq!(extract_command_handle(&content), None, "{content}");
            assert!(!ShellCheck::Sequence.matches(&content), "{content}");
            for language in [None, Some("text")] {
                assert_eq!(
                    derive(&content, language).kind,
                    kind_unless_short(&content, language, PasteKind::Document),
                    "{content}: {language:?}"
                );
            }
            let paste = Paste::new(content.clone(), "note".into());
            assert_eq!(
                PasteMeta::from(&paste).derived.kind,
                kind_unless_short(&content, paste.language.as_deref(), PasteKind::Document),
                "{content}: {:?}",
                paste.language
            );
        }
    }
}

#[test]
fn git_subcommands_quoted_operands_and_transcripts_stay_commands() {
    for gap in [" ", "\t"] {
        let quote = format!(">{gap}brew coffee\n>{gap}curl hair");
        assert!(!ShellCheck::Sequence.matches(&quote));
        assert_eq!(extract_command_handle(&format!(">{gap}cargo")), None);
    }
    for (content, handle) in [
        ("git lfs pull", "git lfs"),
        ("git config user.name Peter", "git config"),
        ("git reflog", "git reflog"),
        ("git am patches.mbox", "git am"),
        ("git rev-parse HEAD", "git rev-parse"),
        ("git blame README.md", "git blame"),
        ("cd repo\ngit submodule update", "cd repo"),
        ("git commit -m \"fix the parser\"", "git commit"),
        ("echo 'this is a test'", "echo this"),
        ("npm i", "npm i"),
        ("docker compose up -d", "docker compose"),
        ("set /p prompt=Enter your full name", "set /p"),
        (
            "$ git status\nOn branch main\nnothing to commit, working tree clean",
            "git status",
        ),
    ] {
        for content in with_crlf(content) {
            assert_eq!(
                extract_command_handle(&content).as_deref(),
                Some(handle),
                "{content}"
            );
            for language in [None, Some("text")] {
                assert_eq!(
                    derive(&content, language).kind,
                    kind_unless_short(&content, language, PasteKind::Code),
                    "{content}"
                );
            }
        }
    }
}

#[test]
fn file_text_archive_and_cloud_tools_are_commands() {
    for (content, handle) in [
        ("cp notes.txt /tmp/the-notes/", "cp notes.txt"),
        ("cp -r src/ backup/src/", "cp"),
        ("mv old.log archive/old.log", "mv old.log"),
        ("rm -rf node_modules && npm ci", "rm"),
        ("grep -rn \"the\" src/", "grep"),
        ("rg 'fn main' --type rust", "rg fn"),
        ("tar -czf backup.tar.gz ~/Documents", "tar"),
        (
            "rsync -avz --delete ./build/ user@host:/var/www/site/",
            "rsync",
        ),
        (
            "scp build.tar.gz user@host:/srv/releases/",
            "scp build.tar.gz",
        ),
        ("chmod 755 deploy.sh", "chmod 755"),
        ("chown -R www-data:www-data /var/www", "chown"),
        ("sed -i '' 's/foo/bar/g' config.txt", "sed"),
        ("awk -F, '{print $2}' data.csv", "awk"),
        ("xargs -n1 -P4 gzip < files.txt", "xargs"),
        (
            "ffmpeg -i input.mp4 -vf scale=1280:-1 -c:a copy output.mp4",
            "ffmpeg",
        ),
        ("jq -r '.items[].name' response.json", "jq"),
        ("gh pr create --fill", "gh pr"),
        ("helm upgrade --install web ./chart", "helm upgrade"),
        ("terraform plan -out=tfplan", "terraform plan"),
        ("kubectl get pods -n web", "kubectl get"),
        ("$ rm -r build/\n$ cp -r dist build", "rm"),
        ("mv a.txt b.txt\nrm c.txt", "mv a.txt"),
        ("cd repo\nrm -r build\ncp -r dist/ /srv/app/", "cd repo"),
        ("# backup\ntar -czf backup.tar.gz ~/Documents", "tar"),
    ] {
        for content in with_crlf(content) {
            assert_eq!(
                extract_command_handle(&content).as_deref(),
                Some(handle),
                "{content}"
            );
            for language in [None, Some("text")] {
                assert_eq!(
                    derive(&content, language).kind,
                    kind_unless_short(&content, language, PasteKind::Code),
                    "{content}: {language:?}"
                );
            }
        }
    }
}

#[test]
fn words_that_open_sentences_are_not_listed_tools() {
    for content in [
        "find -name '*.log'",
        "cat notes.txt | less",
        "head -n 5 notes.txt",
        "which python",
        "touch /tmp/ready",
    ] {
        assert_eq!(extract_command_handle(content), None, "{content}");
    }
}

#[test]
fn scripts_with_status_messages_ranges_and_control_flow_stay_commands() {
    for (content, handle, sequence) in [
        (
            "# Run workspace validation from the repository root\n$ `cargo test --workspace`\n$ `cargo clippy --workspace`",
            None,
            true,
        ),
        (
            "> $ cargo test --workspace --locked\n> $ cargo clippy --workspace --all-targets",
            None,
            true,
        ),
        (
            "cd ~/projects/app\ngit pull\necho Done deploying the app",
            Some("cd ~/projects/app"),
            true,
        ),
        (
            "cargo build --release\necho Build finished, copying the binary\ncp target/release/app /usr/local/bin/",
            Some("cargo build"),
            true,
        ),
        // Another command makes the paste a script, so `echo` prints whatever it says.
        (
            "git pull\necho done deploying the app\ncargo build",
            Some("git pull"),
            true,
        ),
        ("echo Hello, world!", Some("echo Hello"), false),
        ("echo It's done", Some("echo It"), false),
        ("printf Done.", Some("printf Done."), false),
        ("git log main..", Some("git log"), false),
        ("git diff main...feature", Some("git diff"), false),
        (
            "for host in web1 web2 web3; do\n  ssh $host uptime\ndone",
            None,
            true,
        ),
        (
            "for target  in develop production; do\n  apply-release \"$target\"\ndone",
            None,
            true,
        ),
        (
            "for\ttarget\tin\tdevelop production; do\n  apply-release \"$target\"\ndone",
            None,
            true,
        ),
        (
            "for target in develop production; do\n  case \"$target\" in develop) apply-develop ;; *) apply-production ;; esac\ndone",
            None,
            true,
        ),
        (
            "for item in a b c; do\n  cat <<'END'\nThis is a line in a shell here document.\ndone\nEND\ndone",
            None,
            true,
        ),
        (
            "for file in *.csv; do\n  awk -F, '\n    {\n      if ($3 > largest) largest = $3\n    }\n    END { print largest }\n  ' \"$file\"\ndone",
            None,
            true,
        ),
        (
            "for host in web1 web2; do\n  cat <<'MESSAGE'\nThis is a message.\ndone\n# It includes a comment. \\\nMESSAGE\ndone",
            None,
            true,
        ),
        (
            "while git diff --quiet; do\n  grep -F test <<-FIR'ST' 3<<SECOND\n\telse\n\tFIRST\nUnquoted input can look like prose.\nSEC\\\nOND\n  git pull\ndone",
            None,
            true,
        ),
        (
            "cd /srv\nfor host in web1 web2 web3; do\n  ssh $host uptime\ndone",
            Some("cd /srv"),
            true,
        ),
        (
            "git fetch\nfor host in web1 web2\ndo\n  ssh $host uptime\ndone",
            Some("git fetch"),
            true,
        ),
        (
            "if [ -f .env ]; then\n  source .env\nelse\n  echo missing .env\nfi\ncargo run",
            None,
            true,
        ),
        (
            "while true; do\n  curl -fsS http://localhost:8080/health\ndone",
            None,
            true,
        ),
        (
            "while read -r host; do\n  ssh $host uptime\ndone < hosts.txt",
            None,
            true,
        ),
        (
            "for ((i = 0; i < 3; i++)); do\n  curl -fsS http://localhost:8080/health\ndone",
            None,
            true,
        ),
        (
            "for ((i = 1; i < 8; i <<= 1)); do\n  grep -F test <<< \"test $i\"\ndone",
            None,
            true,
        ),
        (
            "for ((i = 0; i < 8; i++)); do\n  train-model --config \"config-$i.yaml\"\ndone",
            None,
            true,
        ),
        (
            "while read -r experiment; do\n  train-model \"$experiment\"\ndone < experiments.txt",
            None,
            true,
        ),
        (
            "case \"$1\" in\n  start) systemctl start app ;;\n  stop) systemctl stop app ;;\nesac",
            None,
            true,
        ),
    ] {
        for content in with_crlf(content) {
            assert_eq!(
                extract_command_handle(&content).as_deref(),
                handle,
                "{content}"
            );
            assert_eq!(
                ShellCheck::Sequence.matches(&content),
                sequence,
                "{content}"
            );
            for language in [None, Some("text"), Some("shell")] {
                assert_eq!(
                    derive(&content, language).kind,
                    kind_unless_short(&content, language, PasteKind::Code),
                    "{content}: {language:?}"
                );
            }
            let paste = Paste::new(content.clone(), "script".into());
            assert_eq!(
                PasteMeta::from(&paste).derived.kind,
                kind_unless_short(&content, paste.language.as_deref(), PasteKind::Code),
                "{content}: {:?}",
                paste.language
            );
            if sequence {
                assert_eq!(
                    crate::detection::detect_language(&content).as_deref(),
                    Some("shell"),
                    "{content}"
                );
                let expected = (!crate::detection::too_short_to_classify(&content))
                    .then_some("shell");
                assert_eq!(paste.language.as_deref(), expected, "{content}");
            }
        }
    }
}

#[test]
fn malformed_case_remains_invalid_inside_a_for_loop() {
    for content in [
        "for target in develop production; do\n  case \"$target\" in develop apply-develop ;; esac\ndone",
        "for target in develop production; do\n  case \"$target\" in develop) apply-develop ;;\ndone",
        "for target in develop production; do\n  case \"$target\" in develop) apply-develop ;; # ignored; esac\ndone",
    ] {
        for content in with_crlf(content) {
            assert!(!ShellCheck::Sequence.matches(&content), "{content}");
        }
    }
}

#[test]
fn sentences_with_echo_or_control_words_stay_documents() {
    let notes = [
        "echo I think the deploy went fine",
        "echo chamber is what twitter's become",
        "cd app\necho chamber is a common expression",
        "cd repo\nif you see errors, call me",
        "git pull\nfor the record, the deploy is done.",
        "do the dishes\nthen take out the trash",
        "for the record, nobody touched the config",
        "git pull\nThen tell the team the release notes are ready.",
        // Documented trade-off: unprompted output with a sentence reads as a note.
        "git status\nOn branch main\nnothing to commit, working tree clean",
    ];
    for note in notes.iter().flat_map(|note| with_crlf(note)) {
        assert_eq!(extract_command_handle(&note), None, "{note}");
        assert!(!ShellCheck::Sequence.matches(&note), "{note}");
    }
    assert_derived_kinds(&notes, &[None, Some("text")], PasteKind::Document);
}

#[test]
fn prose_grammar_scan_is_linear_in_quotes_after_a_word() {
    // Quoted text does not end a word, so every quote in this sample-sized
    // line follows the same 32 000-character word.
    let quoted = format!("x {}1{}", "a".repeat(32_000), "''".repeat(16_000));
    let started = std::time::Instant::now();
    assert!(!has_prose_grammar(&quoted));
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
    // An apostrophe after letters is still prose, and an escape is not a letter.
    for (text, prose) in [("it's", true), ("a\\b'c'", false), ("x1'y'", false)] {
        assert_eq!(has_prose_grammar(text), prose, "{text}");
    }
}

#[test]
fn makefile_recipes_may_echo_sentences() {
    let makefile = "all:\n\t@echo Building the app for you\n\tcargo build --release\n";
    for body in with_crlf(makefile) {
        assert_eq!(super::makefile_body_language(&body), Some("makefile"));
        assert!(!super::makefile_note_body(&body), "{body}");
    }
}
