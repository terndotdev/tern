"""Tests for the wire schema to TypeScript generator."""

import importlib.util
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("protocol-ts.py")
SPEC = importlib.util.spec_from_file_location("protocol_ts", SCRIPT)
protocol_ts = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(protocol_ts)


class Shapes(unittest.TestCase):
    def generate(self, types):
        return protocol_ts.generate("# Types\n" + types)

    def test_records_references_and_collection_shapes(self):
        generated = self.generate(
            "type ids::Id (read and written) = string\n"
            "type example::Data (read) = {\n"
            "  enabled: bool\n"
            "  optional?: ids::Id | null\n"
            "  values: array<map<string, [u64, f64, json | null]>>\n"
            "  ...: example::Extra\n"
            "}\n"
            "type example::Extra (read) = {}\n"
        )
        self.assertIn("export type ids$Id = string;", generated)
        self.assertIn('"enabled": boolean;', generated)
        self.assertIn('"optional"?: ids$Id | null;', generated)
        self.assertIn('"values": Array<Record<string, [number, number, JsonValue | null]>>;', generated)
        self.assertIn("} & (example$Extra);", generated)
        self.assertIn("export type example$Extra = Record<string, never>;", generated)

    def test_directional_fields_and_hand_written_types(self):
        generated = self.generate(
            "type example::Both (read and written) = {\n"
            "  flag?: bool | null (as read)\n"
            "  flag: bool (as written)\n"
            "}\n"
            "type example::Read (read and written) = {\n"
            '  renamed-field: string (read by `loader`) (or "old")\n'
            "}\n"
            "  written by hand, naming: nothing\n"
            "type example::Manual (read)\n"
            "  read by hand, naming: value\n"
        )
        self.assertIn('"flag": boolean;', generated)
        self.assertNotIn('"flag"?', generated)
        self.assertIn('({ "renamed-field": string; } | { "old": string; })', generated)
        self.assertIn("export type example$Manual = unknown;", generated)

    def test_string_enum_aliases_and_fallback_for_reading(self):
        generated = self.generate(
            'type State (read) = one of {\n  "ok" or "fine"\n  "other" and any other\n}\n'
            'type Choice (written) = one of {\n  "yes"\n  "other" and any other (never written)\n}\n'
        )
        self.assertIn('export type State = "ok" | "fine" | "other" | string;', generated)
        self.assertIn('export type Choice = "yes";', generated)

    def test_tagged_untagged_and_external_enums(self):
        generated = self.generate(
            'type Tagged (written) = one of tagged by "_tag" {\n'
            '  "stop"\n  "start" {\n    id: string\n  }\n'
            '  "resume" Payload\n  "empty" {}\n}\n'
            'type Untagged (read) = one of untagged {\n  "Many" array<string>\n  "One" string\n}\n'
            'type External (written) = one of {\n  "First" u32\n  "Second"\n}\n'
            'type Payload (written) = {\n  id: string\n}\n'
        )
        self.assertIn('export type Tagged = { "_tag": "stop"; } | ({ "_tag": "start"; } & ({', generated)
        self.assertIn('({ "_tag": "resume"; } & (Payload)) | { "_tag": "empty"; };', generated)
        self.assertIn("export type Untagged = Array<string> | string;", generated)
        self.assertIn('export type External = { "First": number; } | "Second";', generated)

    def test_version_text_and_method_table(self):
        generated = protocol_ts.generate(
            'version ORCHESTRATION_PROTOCOL_VERSION = 2\n'
            'version usage::CONTRACT_VERSION = 6\n'
            '# Methods, with the types their comments link\n'
            'method api.get takes Request gives Response, Failure\n'
            'method api.ping\n'
            '# Other texts both sides know\ntext "a\\nb"\n'
            '# Types\n'
            'type Request (written) = string\n'
            'type Response (read) = bool\n'
            'type Failure (read) = json\n'
        )
        self.assertIn("export const ORCHESTRATION_PROTOCOL_VERSION = 2;", generated)
        self.assertIn("export const usage$CONTRACT_VERSION = 6;", generated)
        self.assertIn('  "a\\nb",', generated)
        self.assertIn('"api.get": { input: Request; result: Response | Failure; };', generated)
        self.assertIn('"api.ping": { input: void; result: void; };', generated)

    def test_unknown_shapes_report_the_source_line(self):
        for shape in ("mystery<string>", "array<missing::Type>", "one of sideways {}"):
            with self.subTest(shape=shape):
                with self.assertRaisesRegex(protocol_ts.InvalidSchema, r"protocol\.txt:3:"):
                    self.generate(f"type Invalid (written) = {{\n  field: {shape}\n}}\n")

    def test_unknown_top_level_lines_fail(self):
        with self.assertRaisesRegex(protocol_ts.InvalidSchema, r"protocol\.txt:2:"):
            self.generate("unknown section\n")


class CommandLine(unittest.TestCase):
    def test_check_detects_a_missing_edited_or_stale_file_without_rewriting_it(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            script = root / "scripts" / SCRIPT.name
            script.parent.mkdir()
            shutil.copyfile(SCRIPT, script)
            schema = root / protocol_ts.SCHEMA
            schema.parent.mkdir(parents=True)
            schema.write_text("# Types\ntype Value (read) = string\n", encoding="utf-8")
            output = root / protocol_ts.OUTPUT
            state = root / protocol_ts.STATE_SOURCE
            state.parent.mkdir(parents=True)
            state.write_text("#[derive(Serialize)]\npub struct Turn { pub wake: f64 }\n", encoding="utf-8")
            state_output = root / protocol_ts.STATE_OUTPUT

            def run(*args):
                return subprocess.run(
                    [sys.executable, str(script), *args],
                    cwd=directory,
                    capture_output=True,
                    text=True,
                    timeout=10,
                    # The copy reads the Rust source with the modules beside the original.
                    env={**os.environ, "PYTHONPATH": str(SCRIPT.parent)},
                )

            self.assertEqual(run("--check").returncode, 1)
            self.assertFalse(output.exists())
            self.assertEqual(run().returncode, 0)
            original = output.read_bytes()
            self.assertEqual(run().returncode, 0)
            self.assertEqual(output.read_bytes(), original)
            self.assertEqual(run("--check").returncode, 0)
            output.write_bytes(original + b"// hand edit\n")
            self.assertEqual(run("--check").returncode, 1)
            self.assertTrue(output.read_bytes().endswith(b"// hand edit\n"))
            self.assertEqual(run().returncode, 0)
            schema.write_text("# Types\ntype Value (read) = bool\n", encoding="utf-8")
            stale = run("--check")
            self.assertEqual(stale.returncode, 1)
            self.assertIn("is stale", stale.stderr)
            self.assertEqual(output.read_bytes(), original)
            self.assertEqual(run().returncode, 0)
            self.assertEqual(run("--check").returncode, 0)
            self.assertIn("export type wire$Turn", state_output.read_text(encoding="utf-8"))
            state.write_text("#[derive(Serialize)]\npub struct Turn { pub wake: u32, pub left: bool }\n", encoding="utf-8")
            stale = run("--check")
            self.assertEqual(stale.returncode, 1)
            self.assertIn(f"{protocol_ts.STATE_OUTPUT} is stale", stale.stderr)


if __name__ == "__main__":
    unittest.main()
