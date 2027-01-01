"""Regression checks for release-only builds and tag source selection."""

from __future__ import annotations

import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

import validate_workflow


REPO_ROOT = Path(__file__).resolve().parents[2]
WORKFLOW_PATH = REPO_ROOT / ".github/workflows/release-gui.yml"


def path_from_bash(value):
    """Translate Git Bash path output for native Windows assertions."""
    if os.name == "nt":
        value = subprocess.check_output(
            ["bash", "-c", 'cygpath -w "$1"', "bash", value], text=True,
        ).strip()
    return Path(value)


def load_workflow():
    """Read the actual release workflow, preserving PyYAML's event-key handling."""
    data, errors = validate_workflow.load_yaml(WORKFLOW_PATH)
    if errors or data is None:
        raise AssertionError(errors)
    return data


class ReleaseTriggerTests(unittest.TestCase):
    def test_release_workflow_accepts_only_manual_dispatch(self):
        data = load_workflow()
        self.assertEqual(set(validate_workflow.find_on_section(data)), {"workflow_dispatch"})
        self.assertEqual(validate_workflow.validate_release_trigger_rules(WORKFLOW_PATH, data), [])

        for trigger in ("release", "schedule", "push", "pull_request", "workflow_run"):
            with self.subTest(trigger=trigger):
                data = load_workflow()
                on = validate_workflow.find_on_section(data)
                on[trigger] = {"types": ["published"]} if trigger == "release" else {}
                errors = validate_workflow.validate_release_trigger_rules(WORKFLOW_PATH, data)
                self.assertTrue(any(f"must not define {trigger} trigger" in error for error in errors), errors)

    def test_ordinary_rust_validation_runs_on_one_linux_job_without_packaging(self):
        path = WORKFLOW_PATH.with_name("rust-tests.yml")
        data, errors = validate_workflow.load_yaml(path)
        self.assertEqual(errors, [])
        events = validate_workflow.find_on_section(data)
        self.assertEqual(set(events), {"pull_request", "workflow_dispatch"})
        self.assertEqual(set(events["pull_request"]["types"]), {"opened", "reopened", "synchronize"})
        self.assertIn("crates/**", events["pull_request"]["paths"])
        self.assertIn("docs/config_reference.env", events["pull_request"]["paths"])
        self.assertEqual(data["permissions"], {"contents": "read"})
        self.assertTrue(data["concurrency"]["cancel-in-progress"])
        self.assertEqual(set(data["jobs"]), {"test-workspace"})
        job = data["jobs"]["test-workspace"]
        self.assertTrue(job["runs-on"].startswith("ubuntu-"))
        self.assertNotIn("strategy", job)
        toolchain = tomllib.loads((REPO_ROOT / "rust-toolchain.toml").read_text())
        self.assertEqual(validate_workflow.find_step(job, step_name="Install Rust toolchain")["with"]["toolchain"],
                         toolchain["toolchain"]["channel"])
        self.assertEqual(validate_workflow.find_step(job, step_name="Test workspace")["run"],
                         "cargo test --locked --workspace --all-features")


class NavProbeAssertionTests(unittest.TestCase):
    def test_empty_or_inapplicable_log_can_never_pass_an_assertion(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "frames.ndjson"
            spec = log.with_name("spec.json")
            spec.write_text(json.dumps({"scenarios": [{
                "id": "example",
                "platforms": ["linux"],
                "driver": {"linux_x11": {"keys": ["ctrl+Home"]}},
                "expect": {"cursor.primary": 0},
            }]}), encoding="utf-8")
            command = [sys.executable, str(REPO_ROOT / "tools/nav_probe_assert.py"), str(log), str(spec)]
            log.write_text("", encoding="utf-8")
            empty = subprocess.run([*command, "--platform", "macos"], capture_output=True, text=True)
            self.assertEqual(empty.returncode, 1)
            self.assertIn("contains no frames", empty.stderr)

            log.write_text('{"event":"nav_probe_frame","scenario":"example","cursor":{"primary":0}}\n',
                           encoding="utf-8")
            mismatch = subprocess.run([*command, "--platform", "macos"], capture_output=True, text=True)
            self.assertEqual(mismatch.returncode, 1)
            self.assertIn("no spec scenarios apply to macos", mismatch.stderr)
            matching = subprocess.run([*command, "--platform", "linux"], capture_output=True, text=True)
            self.assertEqual(matching.returncode, 0, matching.stderr)
            partial = subprocess.run(
                [*command, "--platform", "linux", "--scenario", "example", "--scenario", "absent"],
                capture_output=True, text=True,
            )
            self.assertEqual(partial.returncode, 1)
            self.assertIn("no spec scenarios matched selection: absent", partial.stderr)


class ReleaseShapeTests(unittest.TestCase):
    def test_draft_upload_requires_all_platform_artifacts(self):
        for failure in ("merged", "optional", "reordered"):
            with self.subTest(failure=failure):
                data = load_workflow()
                publish = data["jobs"]["publish"]
                download = validate_workflow.find_step(publish, step_name="Download packaged assets")
                verify = validate_workflow.find_step(publish, step_id="verify_release_assets")
                upload = validate_workflow.find_step(publish, step_id="publish_release")
                self.assertEqual(validate_workflow.validate_release_note_rules(WORKFLOW_PATH, data), [])
                if failure == "merged":
                    download["with"]["merge-multiple"] = True
                elif failure == "optional":
                    verify["continue-on-error"] = True
                else:
                    publish["steps"].remove(verify)
                    publish["steps"].insert(publish["steps"].index(upload) + 1, verify)
                self.assertTrue(validate_workflow.validate_release_note_rules(WORKFLOW_PATH, data))

    def test_workflow_discovery_rejects_empty_directory_among_valid_inputs(self):
        with tempfile.TemporaryDirectory() as empty:
            with self.assertRaisesRegex(ValueError, "no workflow files found in"):
                validate_workflow.discover_workflow_paths([str(WORKFLOW_PATH), empty])

    def test_gui_payload_startup_and_notices_are_checked_before_upload(self):
        job = load_workflow()["jobs"]["build_package"]
        upload = validate_workflow.find_step(job, step_name="Upload release assets")
        for name in (
            "Verify Windows MSI extraction and payload",
            "Verify Linux AppImage runtime and payload",
            "Verify macOS DMG usability",
        ):
            with self.subTest(platform_check=name):
                check = validate_workflow.find_step(job, step_name=name)
                self.assertIn("release_gui_smoke.py", check["run"])
                self.assertIn("THIRD-PARTY-NOTICES.txt", check["run"])
                self.assertLess(job["steps"].index(check), job["steps"].index(upload))

    def test_invalid_jobs_mapping_does_not_interrupt_validation(self):
        for value in (None, [], "invalid"):
            with self.subTest(value=value):
                data = {"jobs": value}
                self.assertTrue(validate_workflow.validate_release_job_shape(WORKFLOW_PATH, data))
                self.assertEqual(validate_workflow.validate_release_note_rules(WORKFLOW_PATH, data), [])

    def test_invalid_packaging_loader_env_reports_missing_workflow_sha(self):
        for value in (None, [], "invalid"):
            with self.subTest(value=value):
                data = load_workflow()
                loader = validate_workflow.find_step(data["jobs"]["build_package"],
                    step_name="Load packaging helpers from workflow commit")
                loader["env"] = value
                errors = validate_workflow.validate_release_packaging_helpers(WORKFLOW_PATH, data)
                self.assertTrue(any("must load packaging helpers from github.workflow_sha" in e for e in errors))


class ReleaseSourceTests(unittest.TestCase):
    def setUp(self):
        self.tempdir = tempfile.TemporaryDirectory(prefix="localpaste-release-test-")
        self.addCleanup(self.tempdir.cleanup)
        self.root = Path(self.tempdir.name)
        scripts = self.root / ".github/scripts"
        scripts.mkdir(parents=True)
        for name in (
            "normalize_release_tag.sh",
            "workspace_version.sh",
            "normalize_packaging_tag.py",
            "release_versioning.py",
        ):
            shutil.copy2(REPO_ROOT / ".github/scripts" / name, scripts / name)
        self.env = os.environ | {"GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_NOSYSTEM": "1"}
        self.git("init", "--quiet")
        manifest = self.root / "Cargo.toml"
        manifest.write_text('[workspace.package]\nversion = "0.5.0"\n', encoding="utf-8")
        (self.root / "Cargo.lock").write_text("# release lockfile\n", encoding="utf-8")
        self.git("add", ".")
        self.git("commit", "--quiet", "-m", "release")
        self.release_sha = self.git("rev-parse", "HEAD")
        self.git("tag", "v0.5.0")
        manifest.write_text('[workspace.package]\nversion = "0.5.1"\n', encoding="utf-8")
        self.git("add", "Cargo.toml")
        self.git("commit", "--quiet", "-m", "next development version")
        self.current_sha = self.git("rev-parse", "HEAD")
        self.git("remote", "add", "origin", str(self.root))

    def git(self, *args):
        """Run Git only in the disposable fixture, with no signing or hooks."""
        return subprocess.run(
            [
                "git", "-c", "user.name=Release test", "-c", "user.email=release@example.invalid",
                "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null", *args,
            ],
            cwd=self.root, env=self.env, check=True, capture_output=True, text=True,
        ).stdout.strip()

    def resolve(self, **inputs):
        """Execute the workflow's source resolver against the fixture repository."""
        step = validate_workflow.find_step(load_workflow()["jobs"]["resolve_tag"], step_id="resolve")
        self.assertIsNotNone(step)
        output = self.root / "outputs"
        output.unlink(missing_ok=True)
        env = self.env | {
            "GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(self.root / "summary"),
            "GITHUB_SHA": self.current_sha, "GITHUB_REF_NAME": "main",
            "INPUT_SOURCE_MODE": "", "INPUT_TAG": "", **inputs,
        }
        script = step["run"].replace("python3", shlex.quote(Path(sys.executable).as_posix()))
        result = subprocess.run(
            ["bash", "-c", script], cwd=self.root, env=env,
            capture_output=True, text=True,
        )
        outputs = {}
        if output.exists():
            outputs = dict(line.split("=", 1) for line in output.read_text().splitlines())
        return result, outputs

    def test_manual_release_builds_the_existing_tag_commit(self):
        for tag in ("0.5.0", "v0.5.0"):
            with self.subTest(tag=tag):
                result, outputs = self.resolve(INPUT_SOURCE_MODE="release_tag", INPUT_TAG=tag)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(outputs, {
                    "source_mode": "release_tag", "resolved_tag": "v0.5.0", "source_ref": self.release_sha,
                })
                self.assertNotEqual(outputs["source_ref"], self.current_sha)

    def test_manual_rehearsal_defaults_to_current_ref(self):
        result, outputs = self.resolve()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(outputs, {
            "source_mode": "current_ref", "resolved_tag": "v0.5.1", "source_ref": self.current_sha,
        })

    def test_missing_release_tag_fails_before_building(self):
        result, outputs = self.resolve(INPUT_SOURCE_MODE="release_tag", INPUT_TAG="v0.9.9")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("release tag does not exist: v0.9.9", result.stderr)
        self.assertEqual(outputs, {})

    def test_manual_retry_uses_workflow_helpers_without_changing_tagged_source(self):
        helper = self.root / ".github/scripts/release_gui_prepare.py"
        helper.write_text("# corrected packaging helper\n")
        self.git("add", str(helper))
        self.git("commit", "--quiet", "-m", "fix packaging")
        workflow_sha = self.git("rev-parse", "HEAD")
        self.git("checkout", "--quiet", "v0.5.0")
        self.assertFalse(helper.exists())
        runner_temp = self.root / "runner-temp"
        runner_temp.mkdir()
        github_env = self.root / "github-env"
        step = validate_workflow.find_step(load_workflow()["jobs"]["build_package"],
            step_name="Load packaging helpers from workflow commit")
        result = subprocess.run(["bash", "-c", step["run"]], cwd=self.root,
            env=self.env | {"RUNNER_TEMP": str(runner_temp), "WORKFLOW_SHA": workflow_sha,
                            "GITHUB_ENV": str(github_env)}, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        scripts = path_from_bash(github_env.read_text().strip().split("=", 1)[1])
        self.assertEqual((scripts / helper.name).read_text(), "# corrected packaging helper\n")
        self.assertFalse(helper.exists())
        self.assertEqual(self.git("rev-parse", "HEAD"), self.release_sha)

    def test_local_mac_build_uses_tagged_source_with_checkout_cache_and_config(self):
        """Exercise the real source/cache/config shell logic without a native Mac build."""
        manifest = self.root / "Cargo.toml"
        lockfile = self.root / "Cargo.lock"
        manifest.write_text("[workspace\n# unfinished local edit\n")
        lockfile.write_text("# unfinished local lockfile\n")
        before = (manifest.read_bytes(), lockfile.read_bytes(), self.git("rev-parse", "HEAD"))
        tagged_manifest = self.git("show", "v0.5.0:Cargo.toml") + "\n"
        tagged_lockfile = self.git("show", "v0.5.0:Cargo.lock") + "\n"

        script = (REPO_ROOT / "tools/build-macos-app.sh").read_text()
        prefix, marker, _ = script.partition("\npackage_id=")
        self.assertTrue(marker, "could not locate the boundary before the native build")
        tools = self.root / "tools"
        tools.mkdir()
        probe = tools / "cache-probe.sh"
        # Only native platform detection and JSON decoding are substituted.
        prefix = prefix.replace("set -euo pipefail", 'set -euo pipefail\nexport PATH="$TEST_BIN:$PATH"')
        probe.write_text(prefix.replace("/usr/bin/plutil", "plutil") +
                         '\nprintf "%s\\n" "$target_dir"\n'
                         'if [[ -f .cargo/config.toml ]]; then cat .cargo/config.toml; fi\n',
                         newline="\n")
        stubs = self.root / "test-bin"
        stubs.mkdir()
        commands = {
            "uname": "#!/bin/sh\nprintf 'Darwin\\n'\n",
            "plutil": f"#!{Path(sys.executable).as_posix()}\nimport json, sys\n"
                      "print(json.load(sys.stdin)['target_directory'])\n",
            "cargo": f"#!{Path(sys.executable).as_posix()}\n" + """import json, os, subprocess, sys
from pathlib import Path
args = sys.argv[1:]
assert args[0] == "metadata" and "--locked" in args and "--no-deps" in args
manifest = (Path(args[args.index("--manifest-path") + 1])
            if "--manifest-path" in args else Path.cwd() / "Cargo.toml")
assert manifest.read_text() == os.environ["EXPECTED_TAG_MANIFEST"], "dirty workspace evaluated"
assert (manifest.parent / "Cargo.lock").read_text() == os.environ["EXPECTED_TAG_LOCKFILE"]
configured = os.environ.get("CARGO_TARGET_DIR")
target = Path(configured) if configured else manifest.parent / "target"
target = target if target.is_absolute() else Path.cwd() / target
Path(os.environ["METADATA_LOG"]).write_text(json.dumps({
    "manifest": str(manifest), "cwd": str(Path.cwd()),
}))
target = str(target.resolve())
if os.name == "nt":
    target = subprocess.check_output(["cygpath", "-u", target], text=True).strip()
print(json.dumps({"target_directory": target}))
""",
        }
        for name, content in commands.items():
            command = stubs / name
            command.write_text(content, newline="\n")
            command.chmod(0o755)
        metadata_log = self.root / "metadata-log.json"
        test_bin = subprocess.check_output(
            ["bash", "-c", 'cygpath -u "$1"', "bash", str(stubs)], text=True,
        ).strip() if os.name == "nt" else str(stubs)
        env = self.env | {
            "PATH": str(stubs) + os.pathsep + os.environ["PATH"],
            "TEST_BIN": test_bin,
            "EXPECTED_TAG_MANIFEST": tagged_manifest, "EXPECTED_TAG_LOCKFILE": tagged_lockfile,
            "METADATA_LOG": str(metadata_log),
        }
        env.pop("CARGO_TARGET_DIR", None)
        local_config = self.root / ".cargo/config.toml"
        cases = [(configured, cargo_config)
                 for configured in (None, str(self.root / "cache with spaces"), "relative cache")
                 for cargo_config in (None, "[build]\njobs = 3\n")]
        for configured, cargo_config in cases:
            with self.subTest(configured=configured, cargo_config=cargo_config):
                if cargo_config:
                    local_config.parent.mkdir(exist_ok=True)
                    local_config.write_text(cargo_config)
                elif local_config.exists():
                    local_config.unlink()
                case_env = env | ({"CARGO_TARGET_DIR": configured} if configured else {})
                result = subprocess.run(
                    ["bash", probe.as_posix(), "v0.5.0"], cwd=self.root,
                    env=case_env, capture_output=True, text=True,
                )
                self.assertEqual(result.returncode, 0, result.stderr)
                expected = Path(configured) if configured else self.root / "target"
                if not expected.is_absolute():
                    expected = self.root / expected
                target, _, build_config = result.stdout.partition("\n")
                self.assertEqual(path_from_bash(target).resolve(), expected.resolve())
                # The untracked repo-local Cargo config reaches the build's working directory.
                self.assertEqual(build_config, cargo_config or "")
                metadata = json.loads(metadata_log.read_text())
                self.assertEqual(Path(metadata["cwd"]), self.root.resolve())
                self.assertNotEqual(Path(metadata["manifest"]), manifest.resolve())
                self.assertEqual(
                    (manifest.read_bytes(), lockfile.read_bytes(), self.git("rev-parse", "HEAD")),
                    before,
                )


if __name__ == "__main__":
    unittest.main()
