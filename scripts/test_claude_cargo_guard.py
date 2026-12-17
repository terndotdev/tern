"""Tests for scripts/claude-cargo-guard.py: which commands the hook denies.

usage: python3 -B -m unittest discover -s scripts -p 'test_*.py'
"""

import importlib.util
import json
import os
import subprocess
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("claude-cargo-guard.py")
spec = importlib.util.spec_from_file_location("claude_cargo_guard", SCRIPT)
guard = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guard)

DENIED = [
    "cargo test --workspace",
    "cargo build --workspace --locked",
    "cargo check --all",
    "cargo clippy --workspace --all-targets --locked -- -D warnings",
    "cargo nextest run --workspace",
    "cargo +nightly --locked t --workspace",
    "cargo -C crates/app test --workspace",
    "~/.cargo/bin/cargo test --workspace",
    "HOME=/tmp/x TERN_KEYCHAIN=off cargo test --workspace --locked 2>&1 | tail -5",
    "cd crates/app && (cargo test --workspace)",
    "cargo fmt --all\ncargo test \\\n  --workspace",
    "timeout 600 cargo test --workspace",
    "scripts/cargo-slot cargo test --workspace",
    "env -i PATH=/bin cargo test --workspace",
    "if cargo check --workspace; then echo ok; fi",
    "# don't stop here\ncargo test --workspace",
    "bash -lc 'cargo test --workspace'",
    "RUSTFLAGS='-C debuginfo=0' cargo build -p tern",
    "export CARGO_PROFILE_DEV_DEBUG=0; cargo build -p tern",
    "cargo clean",
    "cargo clean -p tern",
]

ALLOWED = [
    "scripts/verify",
    "scripts/cargo-slot cargo test -p tern-git --locked",
    "cargo test -p tern-git --locked",
    "cargo fmt --all",
    "cargo metadata --no-deps",
    "cargo nextest list --workspace",
    "cargo test -p tern-git -- --workspace",
    "cargo update --workspace --offline",
    "TERN_FULL=1 cargo test --workspace",
    "cd crates && TERN_FULL=1 cargo clean",
    "TERN_FULL=1 RUSTFLAGS=-g cargo build --workspace",
    "grep -rn 'cargo test --workspace' docs",
    "echo cargo test --workspace",
    "git commit -F - <<'EOF'\ndocs: drop\ncargo test --workspace\nEOF",
    "echo 'unfinished",
    "",
]


class Guard(unittest.TestCase):
    def test_denies_what_ci_does_or_what_rebuilds_everything(self):
        for command in DENIED:
            with self.subTest(command):
                self.assertIsNotNone(guard.problem(command))

    def test_allows_everything_else_and_what_is_asked_for_with_tern_full(self):
        for command in ALLOWED:
            with self.subTest(command):
                self.assertIsNone(guard.problem(command))

    def test_only_naming_tern_full_does_not_let_a_command_through(self):
        self.assertIsNotNone(guard.problem("echo TERN_FULL=1; cargo test --workspace"))
        self.assertIsNotNone(guard.problem("TERN_FULL=0 cargo test --workspace"))

    def test_a_heredoc_ends_where_it_says(self):
        command = "cat > a <<EOF\ntext\nEOF\ncargo test --workspace"
        self.assertIsNotNone(guard.problem(command))


class Hook(unittest.TestCase):
    """The command .claude/settings.json runs, as Claude Code runs it."""

    def call(self, text):
        root = SCRIPT.parent.parent
        settings = json.loads((root / ".claude" / "settings.json").read_text())
        (entry,) = settings["hooks"]["PreToolUse"]
        self.assertEqual(entry["matcher"], "Bash")
        result = subprocess.run(
            entry["hooks"][0]["command"],
            shell=True,
            input=text,
            env={**os.environ, "CLAUDE_PROJECT_DIR": str(root)},
            text=True,
            capture_output=True,
            check=True,
        )
        return result.stdout

    def test_a_denial_names_what_to_run_instead(self):
        output = self.call(json.dumps({"tool_input": {"command": "cargo test --workspace"}}))
        decision = json.loads(output)["hookSpecificOutput"]
        self.assertEqual(decision["hookEventName"], "PreToolUse")
        self.assertEqual(decision["permissionDecision"], "deny")
        self.assertIn("scripts/verify", decision["permissionDecisionReason"])
        self.assertIn("TERN_FULL=1", decision["permissionDecisionReason"])

    def test_an_allowed_or_unreadable_call_says_nothing(self):
        for text in (json.dumps({"tool_input": {"command": "cargo test -p tern"}}), "{}", "x"):
            self.assertEqual(self.call(text), "")


if __name__ == "__main__":
    unittest.main()
