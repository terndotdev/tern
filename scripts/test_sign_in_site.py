"""Tests for the sign-in test site and what measures browsers on it (docs/browser-sign-in.md):
that the site is reached from this computer alone and leads nowhere else, that nothing is stored,
asked or opened on a person's computer, and that the table says where runs differ. No browser runs.

usage: python3 scripts/test_sign_in_site.py
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
MEASURE = SCRIPTS / "measure-sign-ins.mjs"
NODE = shutil.which("node")


def run(*arguments):
    """Runs Node as on a person's computer, which sets no CI."""
    env = {name: value for name, value in os.environ.items() if name != "CI"}
    return subprocess.run(
        [NODE, *map(str, arguments)], cwd=SCRIPTS, env=env, capture_output=True, text=True, timeout=60
    )


class Site(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(NODE, "Install Node 22.13 or later; the test site runs on it")

    def answer(self, script):
        """What a module that ends in `say(value)` said."""
        say = "const say = (value) => console.log(JSON.stringify(value));\n"
        done = run("--input-type=module", "-e", say + script)
        self.assertEqual(done.returncode, 0, done.stderr)
        return json.loads(done.stdout)

    def test_the_site_listens_on_loopback_alone(self):
        hosts = self.answer("""
            import net from "node:net";
            const { listen } = net.Server.prototype;
            const hosts = new Set();
            net.Server.prototype.listen = function (options, ...rest) {
              hosts.add(options.host);
              return listen.call(this, options, ...rest);
            };
            const { startSite } = await import("./sign-in-site/site.mjs");
            (await startSite()).close();
            say([...hosts]);
        """)
        self.assertEqual(hosts, ["127.0.0.1", "::1"])

    def test_the_site_leads_to_no_other_site(self):
        statuses = self.answer("""
            import { startSite } from "./sign-in-site/site.mjs";
            const site = await startSite();
            const { app, other } = site.origins.http;
            const status = async (back) =>
              (await fetch(`${other}/visit?again=1&key=x&back=${encodeURIComponent(back)}`)).status;
            say([await status(`${app}/?run=x`), await status("https://example.com/"), await status("javascript:1")]);
            site.close();
        """)
        self.assertEqual(statuses, [200, 400, 400])

    def test_its_certificate_is_for_loopback_and_signed_by_itself(self):
        checked = self.answer("""
            import { X509Certificate } from "node:crypto";
            import { selfSigned } from "./sign-in-site/certificate.mjs";
            const made = new X509Certificate(selfSigned().cert);
            say([made.checkHost("localhost"), made.checkIP("127.0.0.1"), made.checkIP("::1"),
              made.checkHost("example.com") ?? null, made.verify(made.publicKey)]);
        """)
        self.assertEqual(checked, ["localhost", "127.0.0.1", "::1", None, True])

    def test_the_page_does_every_case_it_lists(self):
        listed, done = self.answer("""
            globalThis.location = { search: "", protocol: "http:", origin: "http://localhost" };
            globalThis.fetch = async () => Response.json({ http: {}, https: {} });
            const { CASES } = await import("./sign-in-site/page/cases.mjs");
            const { STEPS } = await import("./sign-in-site/page/steps.mjs");
            say([CASES.map(({ id }) => id), Object.keys(STEPS)]);
        """)
        self.assertEqual(sorted(listed), sorted(done))

    def test_a_persons_browsers_and_data_are_left_alone(self):
        for asked in (["--browsers", "safari"], ["--browsers", "chrome"], ["--probe", "tab", "--google"]):
            with self.subTest(asked=asked):
                refused = run(MEASURE, *asked)
                self.assertEqual((refused.returncode, refused.stdout), (2, ""))
                self.assertIn("--disposable", refused.stderr)

    @unittest.skipUnless(sys.platform == "darwin", "elsewhere a person's computer measures nothing")
    def test_a_tab_on_a_persons_mac_keeps_and_asks_nothing(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        probe, log = Path(folder.name) / "probe", Path(folder.name) / "log"
        # Says how it was started and what it was asked, and does nothing of it.
        script = Path(folder.name) / "probe.mjs"
        script.write_text(
            """
            import fs from "node:fs";
            import readline from "node:readline";
            const [log, ...args] = process.argv.slice(2);
            const note = (what) => fs.appendFileSync(log, `${JSON.stringify(what)}\\n`);
            note({ args, home: process.env.HOME, claude: process.env.CLAUDE_CONFIG_DIR ?? null });
            console.log(JSON.stringify({ ready: true, engine: "Stand-in 1" }));
            for await (const line of readline.createInterface({ input: process.stdin })) {
              const { id, ...asked } = JSON.parse(line);
              note(asked);
              console.log(JSON.stringify({ id, ok: asked.do === "state" ? { url: null } : null }));
            }
            """,
            encoding="utf-8",
        )
        probe.write_text(f'#!/bin/sh\nexec "{NODE}" "{script}" "{log}" "$@"\n', encoding="utf-8")
        probe.chmod(0o755)
        done = run(MEASURE, "--probe", probe, "--only", "kept-restart,camera,clipboard-write,certificate")
        self.assertEqual(done.returncode, 0, done.stderr)
        lines = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]
        starts = [line for line in lines if "args" in line]
        for start in starts:
            self.assertNotIn("--keep", start["args"])
            self.assertIn("tern-sign-ins-", start["home"])
            self.assertIsNone(start["claude"])
        self.assertEqual([line["do"] for line in lines if "do" in line], ["open"])
        for title in ("There after a restart", "Camera", "Writing the clipboard"):
            self.assertIn(f"| {title} | – not measured |", done.stdout)

    def test_the_table_says_where_runs_and_schemes_differ(self):
        def measured(name, **said):
            results = {key.replace("_", ":", 1).replace("_", "-"): value for key, value in said.items()}
            return {"name": name, "system": "Linux (Test 1)", "version": "1", "date": "2026-12-29", "results": results}

        read, refused = {"ok": True, "said": "read"}, {"ok": False, "said": "refused"}
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        files = []
        for number, runs in enumerate((
            [measured("tern", http_cors_port=read, https_cors_port=read, http_cors_loopback=read, https_cors_loopback=refused)],
            [measured("tern", http_cors_port=read, https_cors_port=read, http_cors_loopback=refused, https_cors_loopback=refused),
             measured("Chrome", http_cors_port=refused, https_cors_port=refused)],
        )):
            files.append(Path(folder.name) / f"{number}.json")
            files[-1].write_text(json.dumps(runs), encoding="utf-8")
        printed = run(MEASURE, "--table", *files)
        self.assertEqual(printed.returncode, 0, printed.stderr)
        self.assertIn("| | tern, Linux | Chrome, Linux |", printed.stdout)
        self.assertIn("| An API on another port of `localhost` | ✓ read | ✗ refused |", printed.stdout)
        self.assertIn(
            "| An API on `127.0.0.1` | HTTP: ✓ read, in another run ✗ refused<br>HTTPS: ✗ refused | – not measured |",
            printed.stdout,
        )
        self.assertIn("| tern | Linux (Test 1) | 1 | 2, 2026-12-29 |", printed.stdout)
        self.assertNotIn("Camera", printed.stdout)


if __name__ == "__main__":
    unittest.main()
