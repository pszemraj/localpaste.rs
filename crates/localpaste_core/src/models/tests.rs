//! Model-level unit tests.

#[cfg(test)]
mod model_tests {
    use super::super::*;

    #[test]
    fn test_paste_new() {
        let content = "Hello, World!";
        let name = "test-paste";
        let paste = paste::Paste::new(content.to_string(), name.to_string());

        assert_eq!(paste.content, content);
        assert_eq!(paste.name, name);
        assert!(!paste.id.is_empty());
        assert!(paste.folder_id.is_none());
        assert_eq!(paste.tags.len(), 0);
    }

    #[test]
    fn test_paste_new_with_language_uses_provided_values_without_detection_override() {
        let paste = paste::Paste::new_with_language(
            "fn main() { println!(\"hi\"); }".to_string(),
            "manual".to_string(),
            Some("python".to_string()),
            true,
        );
        assert_eq!(paste.language.as_deref(), Some("python"));
        assert!(paste.language_is_manual);
    }

    #[test]
    fn test_detect_language_plain_text() {
        assert_eq!(crate::detection::detect_language("just some words"), None);
    }

    #[test]
    fn test_paste_detect_language_matrix() {
        let cases = [
            ("fn main() { println!(\"hi\"); }", Some("rust")),
            ("def main():\n    print('hi')", Some("python")),
            ("const x = () => console.log('hi');", Some("javascript")),
            ("#!/bin/bash\necho hello", Some("shell")),
            ("name: app\nversion: 1\n...\n", Some("yaml")),
            ("select id from users where active = 1", Some("sql")),
            ("[tool]\nname = \"demo\"\nversion = \"0.1.0\"", Some("toml")),
            (
                "import Foundation\nfunc main() { print(\"hi\") }",
                Some("swift"),
            ),
            ("fun main() { println(\"hi\") }", Some("kotlin")),
            ("just some plain text words", None),
        ];
        for (content, expected) in cases {
            assert_eq!(
                crate::detection::detect_language(content).as_deref(),
                expected,
                "content: {content}"
            );
        }
    }

    #[test]
    fn test_paste_new_stores_detected_language_in_auto_mode() {
        let paste = paste::Paste::new(
            "fn main() {\n    let greeting = \"hello from LocalPaste\";\n    println!(\"{greeting}\");\n}".to_string(),
            "rust".to_string(),
        );
        assert_eq!(paste.language.as_deref(), Some("rust"));
        assert!(!paste.language_is_manual);
    }

    #[test]
    fn test_paste_new_leaves_short_content_unresolved() {
        let content = "fn main() { println!(\"hi\"); }";
        assert_eq!(
            crate::detection::detect_language(content).as_deref(),
            Some("rust")
        );
        let paste = paste::Paste::new(content.to_string(), "short".to_string());
        assert_eq!(paste.language, None);
        assert!(!paste.language_is_manual);
    }

    #[test]
    fn test_auto_detect_language_requires_64_trimmed_chars() {
        use crate::detection::{auto_detect_language, detect_language};
        // A one-line Rust item whose string literal pads it to `len` characters.
        let rust_line = |len: usize, pad: char| {
            let base = "fn f() -> &'static str { \"\" }";
            let padding = pad.to_string().repeat(len - base.chars().count());
            format!("fn f() -> &'static str {{ \"{padding}\" }}")
        };
        let rust_block = |len: usize, pad: char| {
            let base = "fn f() -> &'static str {\n    \"\"\n}";
            let padding = pad.to_string().repeat(len - base.chars().count());
            format!("fn f() -> &'static str {{\n    \"{padding}\"\n}}")
        };
        for unresolved in [
            rust_line(63, 'x'),
            rust_block(63, 'x'),
            format!("\n  {}\t\n", rust_block(63, 'x')),
            rust_block(63, 'é'),
            "fn main() {\n\n  \n    println!(\"hi\"); }".to_string(),
            "fn main() {\n    println!(\"hi\");\n}".to_string(),
        ] {
            assert_eq!(
                detect_language(&unresolved).as_deref(),
                Some("rust"),
                "{unresolved:?}"
            );
            assert_eq!(auto_detect_language(&unresolved), None, "{unresolved:?}");
        }
        for detected in [
            rust_line(64, 'x'),
            rust_line(128, 'x'),
            format!("{}\n\n  \n// second nonblank line", rust_line(64, 'x')),
            rust_block(64, 'x'),
            rust_block(64, 'é'),
            format!("\n  {}\t\n", rust_block(64, 'x')),
            rust_block(64, 'x').replace('\n', "\r\n"),
        ] {
            assert_eq!(
                auto_detect_language(&detected).as_deref(),
                Some("rust"),
                "{detected:?}"
            );
        }
    }

    #[test]
    fn test_detect_language_handles_large_payload_without_losing_prefix_signal() {
        let mut content = String::from("pub fn main() {\n    let value = 42;\n}\n");
        content.push_str(&"x".repeat(256 * 1024));
        assert_eq!(
            crate::detection::detect_language(&content),
            Some("rust".to_string())
        );
    }

    #[test]
    fn test_detect_language_keeps_json_for_large_truncated_sample() {
        let mut content = String::from("{\"items\":[");
        for idx in 0..6000 {
            if idx > 0 {
                content.push(',');
            }
            content.push_str("{\"id\":");
            content.push_str(idx.to_string().as_str());
            content.push_str(",\"name\":\"entry\"}");
        }
        content.push_str("]}");
        assert!(
            content.len() > 64 * 1024,
            "test fixture must exceed sampled prefix size"
        );
        assert_eq!(
            crate::detection::detect_language(&content),
            Some("json".to_string())
        );
    }

    #[test]
    fn test_paste_meta_from_populates_derived_retrieval_fields() {
        let code = paste::Paste::new(
            "fn handle_request() {\n    let fsdp2 = \"cublaslt\";\n    println!(\"{fsdp2}\");\n}\n"
                .to_string(),
            "random-slug".to_string(),
        );
        let config = paste::Paste::new(
            "model: gpt-4\nservice: trainer\n".to_string(),
            "config".to_string(),
        );
        let link = paste::Paste::new("https://example.com/docs\n".to_string(), "link".to_string());

        let code_meta = paste::PasteMeta::from(&code);
        let config_meta = paste::PasteMeta::from(&config);
        let link_meta = paste::PasteMeta::from(&link);

        assert_eq!(code_meta.derived.kind, crate::semantic::PasteKind::Code);
        assert_eq!(
            code_meta.derived.handle.as_deref(),
            Some("fn handle_request")
        );
        assert!(code_meta.derived.terms.iter().any(|term| term == "fsdp2"));
        assert_eq!(config_meta.derived.kind, crate::semantic::PasteKind::Short);
        assert_eq!(config_meta.derived.handle.as_deref(), Some("model gpt-4"));
        assert_eq!(link_meta.derived.kind, crate::semantic::PasteKind::Link);
        assert_eq!(link_meta.derived.handle.as_deref(), Some("example.com"));
    }

    #[test]
    fn test_paste_new_classifies_structural_runtime_fixtures() {
        use crate::semantic::PasteKind;

        let cases = [
            (
                "# setup environment\nexport MODE=dev\nsource .env\nmkdir -p out\ncargo build --release\n",
                PasteKind::Code,
            ),
            (
                "```text\nINFO (main) Starting worker\nERROR (main) Worker stopped\n```",
                PasteKind::Log,
            ),
            (
                "yarn install v1.22.22\ninfo Resolving packages\nwarning Retrying request\nsuccess Saved lockfile",
                PasteKind::Log,
            ),
            (
                "yarn install v1.22.22\ninfo resolving package graph\ninfo fetching packages",
                PasteKind::Log,
            ),
            (
                "INFO\tStarting worker\nERROR\tWorker stopped",
                PasteKind::Log,
            ),
            (
                "info about the meeting is below\nerror handling is a topic we should discuss",
                PasteKind::Document,
            ),
            ("cd app\nsudo is required for installation", PasteKind::Document),
            (
                "fn main() {\n    println!(\"ready\");\n    // thread 'main' panicked at src/main.rs:12:5\n}",
                PasteKind::Code,
            ),
            (
                "# Runtime report\n\n```text\nthread 'main' panicked at src/main.rs:12:5\n```\n",
                PasteKind::Document,
            ),
        ];
        for (content, expected) in cases {
            let paste = paste::Paste::new(content.to_string(), "fixture".to_string());
            assert_eq!(
                paste::PasteMeta::from(&paste).derived.kind,
                crate::test_support::kind_unless_short(
                    content,
                    paste.language.as_deref(),
                    expected
                ),
                "language {:?}: {content}",
                paste.language
            );
        }

        let manual_markdown = paste::Paste::new_with_language(
            "# setup environment\nexport MODE=dev\nsource .env\nmkdir -p out\ncargo build --release\n"
                .to_string(),
            "manual notes".to_string(),
            Some("markdown".to_string()),
            true,
        );
        assert_eq!(
            paste::PasteMeta::from(&manual_markdown).derived.kind,
            PasteKind::Code
        );
        assert_eq!(manual_markdown.language.as_deref(), Some("markdown"));
        assert!(manual_markdown.language_is_manual);
        assert!(manual_markdown.is_markdown);
        let manual_command = paste::Paste::new_with_language(
            "# Todo\ngit pull".into(),
            "manual command".into(),
            Some("markdown".into()),
            true,
        );
        assert_eq!(
            paste::PasteMeta::from(&manual_command).derived.kind,
            PasteKind::Code
        );
        assert_eq!(manual_command.language.as_deref(), Some("markdown"));
        assert!(manual_command.language_is_manual);
        let manual_note = paste::Paste::new_with_language(
            "# Setup notes\n\nThese commands prepare the environment.\n\ncargo build --release"
                .to_string(),
            "manual notes".to_string(),
            Some("markdown".to_string()),
            true,
        );
        assert_eq!(
            paste::PasteMeta::from(&manual_note).derived.kind,
            PasteKind::Document
        );
        assert_eq!(manual_note.language.as_deref(), Some("markdown"));
        assert!(manual_note.language_is_manual);
        assert!(manual_note.is_markdown);
    }

    #[test]
    fn auto_detection_distinguishes_research_notes_and_technical_formats() {
        use crate::semantic::PasteKind;

        for (content, language, kind) in [
            (
                "We implement a simple baseline first.\nThen we compare the variables across the final runs.\nPlease send me the validation results.",
                None,
                PasteKind::Document,
            ),
            (
                "Hi Jordan, please change anything that reads oddly.\nIf we go ahead with your plan we can publish the interface this week.\nThanks again for the review.",
                None,
                PasteKind::Document,
            ),
            (
                "lr=3e-4, bs=32\nThis was the setting for the initial comparison and should be included in the notes.\nWe need a new run before presenting these results.",
                None,
                PasteKind::Document,
            ),
            (
                "LR=3e-4 worked best, with warmup of 500 steps and a batch size of 64",
                None,
                PasteKind::Document,
            ),
            (
                "// We round the score before rendering so the display stays stable.\nconst score = Math.round(input);\nconsole.log(score);",
                Some("javascript"),
                PasteKind::Code,
            ),
            (
                "# This prints a short confirmation message for the current deployment.\nprint('ready')",
                Some("python"),
                PasteKind::Code,
            ),
            (
                "console.log(score);\n// The next step reads this score to compare the results.",
                Some("javascript"),
                PasteKind::Code,
            ),
            (
                "-- This counts the rows available for the next scheduled run.\nSELECT COUNT(*) FROM samples;",
                Some("sql"),
                PasteKind::Code,
            ),
            (
                "# Running the smoke test\nThis prints a confirmation message.\n\n```python\nprint('ready')\n```",
                Some("markdown"),
                PasteKind::Document,
            ),
            (
                "<|im_start|>system\nRespond with a summary of the discussion.<|im_end|>\n<|im_start|>user\nWhat should we do next?<|im_end|>",
                None,
                PasteKind::Document,
            ),
            (
                "step 100 | loss 2.345 | lr 3.0e-4\nstep 101 | loss 2.225 | lr 3.0e-4",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "{\"step\": 100, \"loss\": 2.345, \"lr\": 0.0003}\n{\"step\": 200, \"loss\": 1.901, \"lr\": 0.0002}\n",
                Some("jsonl"),
                PasteKind::Config,
            ),
            (
                "{\"Step\": 123, \"Loss\": 0.485632, \"Acc\": 76.1241, \"Learning_Rate\": 0.00001}",
                Some("json"),
                PasteKind::Config,
            ),
            (
                "{'step': 123, 'loss': 0.485632, 'acc': 76.1241, 'learning_rate': 0.00001}",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "step=100, train_loss=2.345, lr=3.0e-4\nstep=101, train_loss=2.225, lr=3.0e-4",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "step 45 loss 0.274 lr 0.0002\nstep: 46 loss: 0.262 lr: 0.0001\nstep: 47 loss: 0.259 lr: 0.0001",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "Epoch 1/5 - loss: 0.71 - accuracy: 0.91\nEpoch 2/5 - loss: 0.66 - accuracy: 0.93",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "Train Epoch: 1 [0/60000 (0%)]\tLoss: 2.3100\nTrain Epoch: 1 [640/60000 (1%)]\tLoss: 1.9354",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "Step 45 loss 0.274 was the lowest value we saw while training the model.",
                None,
                PasteKind::Document,
            ),
            (
                "Step 100/1000: loss=2.345, lr=3.0e-4\nStep 200/1000: loss=1.843, lr=2.7e-4",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "[rank0]: [Step 100/1000] train/loss=2.345 lr=3.0e-4\n[rank0]: [Step 200/1000] train/loss=1.843 lr=2.7e-4",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "Epoch 1/3\n32/32 ━━━━━━━━━━━━━━━━━━━━ 1s 24ms/step - loss: 0.52 - accuracy: 0.79\nEpoch 2/3\n32/32 [=======================] - 0s 12ms/step - loss: 0.41 - accuracy: 0.83",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "Training: 42%|████████     | 42/100 [00:01<00:02, 50.32it/s]\rTraining: 99%|████████████| 99/100 [00:02<00:00, 48.90it/s]",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "Epoch 1/3\nThe loss improved faster after we changed the batch size.",
                None,
                PasteKind::Document,
            ),
            (
                "Epoch: [1][250/500]\tTime 0.321 (0.324)\tData 0.006 (0.005)\tLoss 1.2345 (1.5678)\tAcc@1 67.188 (61.924)\nEpoch: [1][251/500]\tTime 0.324 (0.324)\tData 0.005 (0.005)\tLoss 1.2000 (1.5670)\tAcc@1 69.188 (62.024)",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "{'loss': 0.3638, 'grad_norm': 1.861, 'learning_rate': 0.000191, 'epoch': 1.02}\n{'loss': 0.2995, 'learning_rate': 0.000189, 'epoch': 1.04}",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "python3 -m venv .venv\npython3 train.py --config optim.yaml\nnvidia-smi",
                Some("shell"),
                PasteKind::Code,
            ),
            (
                "pip install --index-url https://download.example.invalid/wheels example_project",
                Some("shell"),
                PasteKind::Code,
            ),
            (
                "ssh -o UserKnownHostsFile=/tmp/example_known_hosts dev@remote.example.invalid",
                Some("shell"),
                PasteKind::Code,
            ),
            (
                "Setup Instructions\n==================\n\n.. note::\n\n   This setting is read when the server starts.",
                Some("rst"),
                PasteKind::Document,
            ),
            (
                "# Writing a note\n\nUse this example below.\n\n~~~rst\n\n.. note::\n\n   The flag is optional.\n~~~",
                Some("markdown"),
                PasteKind::Document,
            ),
            (
                "interface Example { title: string; enabled: boolean; }\nlet fixture: string = `\n\n.. note::\n\n   The flag is optional.\n`;",
                Some("typescript"),
                PasteKind::Code,
            ),
            (
                "DATABASE_URL=sqlite:///example.db my_program --write-to-directory ./output",
                Some("shell"),
                PasteKind::Code,
            ),
            (
                "import json\nOPEN = \"<|im_start|>\"\nCLOSE = \"<|im_end|>\"\nprint(json.dumps([OPEN, \"system\", CLOSE]))",
                Some("python"),
                PasteKind::Code,
            ),
            (
                "const open = \"[INST]\";\nconst close = \"[/INST]\";\nfunction format(prompt) {\n  return open + prompt + close;\n}\nconsole.log(format(\"dummy\"));",
                Some("javascript"),
                PasteKind::Code,
            ),
            (
                "# Visualize the training curves\nimport pandas as pd\nframe = pd.read_csv(\"history.csv\")\nframe.plot()",
                Some("python"),
                PasteKind::Code,
            ),
            (
                "[rank0]: Traceback (most recent call last):\n[rank0]:   File \"train.py\", line 34, in <module>\n[rank0]: ValueError: missing model",
                Some("log"),
                PasteKind::Log,
            ),
            (
                "Model: the downstream system will be different\nI want to record what we learned during the run.",
                None,
                PasteKind::Document,
            ),
            (
                "library(ggplot2)\nvalues <- data.frame(x = c(2, 3), y = c(5, 8))\nplot(values)",
                Some("r"),
                PasteKind::Code,
            ),
            (
                "diff --git a/train.py b/train.py\n--- a/train.py\n+++ b/train.py\n@@ -1 +1 @@\n-print(1)\n+print(2)",
                Some("diff"),
                PasteKind::Document,
            ),
            (
                "@article{smith2025,\n  title = {A comparative study of optimization},\n  author = {Smith},\n  year = {2025}\n}",
                Some("bibtex"),
                PasteKind::Document,
            ),
            (
                "{\"cells\":[{\"cell_type\":\"code\",\"source\":[\"import pandas\"]}],\"nbformat\":4,\"metadata\":{}}",
                Some("ipynb"),
                PasteKind::Code,
            ),
        ] {
            let paste = paste::Paste::new(content.into(), "fixture".into());
            assert_eq!(paste.language.as_deref(), language, "{content}");
            assert!(!paste.language_is_manual, "{content}");
            assert_eq!(paste::PasteMeta::from(&paste).derived.kind, kind, "{content}");
            if matches!(language, Some("json" | "jsonl")) {
                // Older versions pinned training metrics as logs. Projection
                // rebuilds should recover the kind without changing the label.
                let mut pinned = paste;
                pinned.language = Some("log".into());
                pinned.language_is_manual = true;
                let meta = paste::PasteMeta::from(&pinned);
                assert_eq!(meta.language.as_deref(), Some("log"));
                assert_eq!(meta.derived.kind, kind, "{content}");
            }
        }
    }

    #[test]
    fn test_paste_is_markdown() {
        let md_paste = paste::Paste::new(
            "# Header\n```rust\ncode\n```".to_string(),
            "test".to_string(),
        );
        assert!(md_paste.is_markdown);

        let not_md = paste::Paste::new("just plain text".to_string(), "test".to_string());
        assert!(!not_md.is_markdown);

        let rust_attr = paste::Paste::new(
            "#[derive(Debug)]\nstruct Example;".to_string(),
            "rust-attr".to_string(),
        );
        assert!(
            !rust_attr.is_markdown,
            "Rust attributes should not be treated as markdown headings"
        );

        let css_hex = paste::Paste::new(
            "body {\n  color: #333;\n}".to_string(),
            "css-hex".to_string(),
        );
        assert!(
            !css_hex.is_markdown,
            "CSS hex colors should not trigger markdown detection"
        );

        let shebang =
            paste::Paste::new("#!/bin/bash\necho hello".to_string(), "script".to_string());
        assert!(
            !shebang.is_markdown,
            "shell shebang/comments should not trigger markdown detection"
        );
    }

    #[test]
    fn test_folder_new() {
        let name = "My Folder";
        let folder = folder::Folder::new(name.to_string());

        assert_eq!(folder.name, name);
        assert!(!folder.id.is_empty());
        assert_eq!(folder.paste_count, 0);
        assert!(folder.parent_id.is_none());
    }
}
