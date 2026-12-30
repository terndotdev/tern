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


def run(*arguments, **env):
    """Runs Node as on a person's computer, which sets no CI."""
    own = {name: value for name, value in os.environ.items() if name not in ("CI", "GITHUB_ACTIONS")}
    return subprocess.run(
        [NODE, *map(str, arguments)], cwd=SCRIPTS, env={**own, **env}, capture_output=True, text=True, timeout=60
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

    def test_a_case_never_runs_without_what_it_needs(self):
        needed, ordered = self.answer("""
            import { CASES, triedOn, withNeeds } from "./sign-in-site/page/cases.mjs";
            const at = (id) => CASES.findIndex((it) => it.id === id);
            const before = ({ id, needs }) => at(needs) >= 0 && at(needs) < at(id);
            const beside = (it) => ["http", "https"].every((scheme) => !triedOn(it, scheme) || triedOn(CASES[at(it.needs)], scheme));
            const needing = CASES.filter((it) => it.needs);
            say([withNeeds(["frame", "kept-restart", "agent"]).sort(), needing.every((it) => before(it) && beside(it))]);
        """)
        self.assertEqual(needed, ["agent", "cookies-visit", "frame", "kept-restart", "store"])
        self.assertTrue(ordered)

    def test_passkeys_need_both_methods_but_no_platform_authenticator(self):
        support, create, use, partial, available, unknown = self.answer("""
            import { passkeys } from "./sign-in-site/page/passkeys.mjs";
            const credentials = { create() { throw Error("unexpected"); }, get() { throw Error("unexpected"); } };
            const browser = { navigator: { credentials } };
            const keys = passkeys(1000, browser);
            const absent = [await keys.support(), await keys.make(), await keys.use()];
            browser.PublicKeyCredential = { isUserVerifyingPlatformAuthenticatorAvailable: async () => false };
            const partial = await passkeys(1000, { ...browser, navigator: { credentials: { create() {} } } }).support();
            const available = await keys.support();
            browser.PublicKeyCredential = {};
            say([...absent, partial, available, await keys.support()]);
        """)
        for result in (support, create, use, partial):
            self.assertEqual(result, {"ok": False, "said": "not there"})
        self.assertIsNone(available["ok"])
        self.assertIn("no user-verifying platform", available["said"])
        self.assertIsNone(unknown["ok"])

    def test_only_the_passkey_just_made_can_answer_and_nothing_of_it_is_recorded(self):
        results = self.answer("""
            import { passkeys } from "./sign-in-site/page/passkeys.mjs";
            const id = new Uint8Array([42, 17]);
            const data = new ArrayBuffer(1);
            const answer = (rawId, fields) => ({
              type: "public-key", rawId, response: { clientDataJSON: data, ...fields }
            });
            let registered, used, calls = 0;
            const credentials = {
              create({ publicKey }) {
                registered = publicKey;
                return answer(id.buffer, { attestationObject: data });
              },
              get({ publicKey }) {
                calls++;
                used = publicKey;
                return answer(id.buffer, { authenticatorData: data, signature: data });
              },
            };
            const keys = passkeys(1000, {
              PublicKeyCredential: { isUserVerifyingPlatformAuthenticatorAvailable: async () => false },
              navigator: { credentials },
            });
            await keys.support();
            const before = await keys.use();
            const made = await keys.make();
            const usedOnce = await keys.use();
            const first = used;
            const usedTwice = await keys.use();
            const allowed = first.allowCredentials;
            const same = allowed.length === 1 && allowed[0].type === "public-key"
              && String(allowed[0].id) === String(id);
            const distinct = new Set([registered, first, used].map((it) => String(it.challenge))).size;
            credentials.get = () => answer(new Uint8Array([42, 18]).buffer, { authenticatorData: data, signature: data });
            const different = await keys.use();
            credentials.get = () => null;
            const empty = await keys.use();
            keys.forget();
            const forgotten = await keys.use();
            say({ before, made, usedOnce, usedTwice, same, distinct, calls, different, empty, forgotten,
              discoverable: registered.authenticatorSelection.residentKey });
        """)
        self.assertTrue(results["same"])
        self.assertEqual(results["distinct"], 3)
        self.assertEqual(results["calls"], 2)
        self.assertEqual(results["discoverable"], "required")
        self.assertEqual(results["made"], {"ok": True, "said": "made"})
        for name in ("usedOnce", "usedTwice"):
            self.assertEqual(results[name], {"ok": True, "said": "assertion returned for the passkey just made"})
        self.assertFalse(results["different"]["ok"])
        self.assertIsNone(results["empty"]["ok"])
        self.assertEqual(results["before"], results["forgotten"])
        self.assertIsNone(results["before"]["ok"])

    def test_passkey_refusals_cancellation_and_no_answer_leave_no_stale_registration(self):
        results = self.answer("""
            import { passkeys } from "./sign-in-site/page/passkeys.mjs";
            const data = new ArrayBuffer(1);
            const credential = { type: "public-key", rawId: data, response: { clientDataJSON: data, attestationObject: data } };
            const credentials = { create: () => credential, get() {} };
            const keys = passkeys(20, { PublicKeyCredential: {}, navigator: { credentials } });
            await keys.make();
            const results = [];
            for (const name of ["NotAllowedError", "AbortError", "NotSupportedError", "private details"]) {
              credentials.get = () => { throw new DOMException("private details", name); };
              results.push(await keys.use());
            }
            let signal, finish;
            credentials.create = (options) => {
              signal = options.signal;
              return new Promise((resolve) => { finish = resolve; });
            };
            results.push(await keys.make());
            finish(credential);
            results.push(signal.aborted, await keys.use());
            say(results);
        """)
        self.assertNotIn("private details", json.dumps(results))
        self.assertIn("NotAllowedError", results[0]["said"])
        self.assertIn("AbortError", results[1]["said"])
        self.assertIn("NotSupportedError", results[2]["said"])
        self.assertIn("no answer", results[4]["said"])
        self.assertTrue(results[5])
        self.assertIn("first", results[6]["said"])
        for result in results[:5] + results[6:]:
            self.assertIsNot(result["ok"], True)

    @unittest.skipUnless(sys.platform == "linux", "the stand-in uses the Linux probe protocol")
    def test_the_probe_uses_a_passkey_in_the_page_that_made_it_or_skips_use(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        probe = Path(folder.name) / "probe"
        probe.write_text(
            f"#!{NODE}\n" + """
            const readline = require("node:readline");
            async function run() {
              let page, made = false;
              console.log(JSON.stringify({ ready: true, engine: "Stand-in" }));
              for await (const line of readline.createInterface({ input: process.stdin })) {
                const request = JSON.parse(line);
                if (request.do === "open") {
                  page = new URL(request.url);
                  made = false;
                }
                if (request.do === "press") {
                  const key = request.locator.slice("#try-".length);
                  const at = new URLSearchParams({ run: page.searchParams.get("run"), key: "http:" + key });
                  if (key === "passkey") made = process.env.MAKE === "yes";
                  const said = key === "passkey" ? "creation" : "use";
                  await fetch(page.origin + "/record?" + at, {
                    method: "POST", body: JSON.stringify({ ok: made, said }),
                  });
                }
                console.log(JSON.stringify({ id: request.id, ok: null }));
              }
            }
            run();
            """,
            encoding="utf-8",
        )
        probe.chmod(0o755)
        for make, expected in (("yes", "✓ use"), ("no", "– not tried: no passkey was made")):
            done = run(MEASURE, "--probe", probe, "--only", "passkey-use", "--disposable", MAKE=make)
            self.assertEqual(done.returncode, 0, done.stderr)
            self.assertIn(f"| Using the passkey just made | {expected} |", done.stdout)

    def test_a_command_that_never_ends_is_ended(self):
        code = self.answer("""
            import { tried } from "./measure-sign-ins/program.mjs";
            say(tried("sh", ["-c", "trap '' TERM; while :; do sleep 1; done"], 200).error?.code);
        """)
        self.assertEqual(code, "ETIMEDOUT")

    def test_cookies_an_earlier_start_left_are_not_taken_for_its_own(self):
        own, earlier = self.answer("""
            import { startSite } from "./sign-in-site/site.mjs";
            const [first, second] = [await startSite(), await startSite()];
            const set = await fetch(`${first.origins.http.other}/api/set?prefix=own`);
            const cookie = set.headers.getSetCookie().map((line) => line.split(";")[0]).join("; ");
            const arrived = async ({ origins }) =>
              (await (await fetch(`${origins.http.other}/api/cookies?prefix=own`, { headers: { cookie } })).json()).arrived;
            say([await arrived(first), await arrived(second)]);
            first.close();
            second.close();
        """)
        self.assertEqual(own, ["unmarked", "Lax", "Strict", "None", "Insecure", "Partitioned"])
        self.assertEqual(earlier, [])

    def test_a_failure_after_a_press_no_one_counted_is_not_judged(self):
        results = self.answer("""
            import { startSite } from "./sign-in-site/site.mjs";
            const site = await startSite();
            const post = (path, body) => fetch(site.origins.http.app + path, { method: "POST", body: body && JSON.stringify(body) });
            for (const [key, ok] of [["failed", false], ["worked", true]]) {
              await post(`/begin?run=x&key=${key}&unfelt=1`);
              await post(`/record?run=x&key=${key}`, { ok, said: key });
            }
            await post("/record?run=x&key=pressed", { ok: false, said: "refused" });
            say(site.results("x"));
            site.close();
        """)
        note = "after a press the browser did not count as a person's"
        self.assertEqual(results["failed"], {"ok": None, "said": f"failed, {note}"})
        self.assertEqual(results["worked"], {"ok": True, "said": f"worked, {note}"})
        self.assertEqual(results["pressed"], {"ok": False, "said": "refused"})

    def test_a_persons_browsers_and_data_are_left_alone(self):
        asks = [["--browsers", "safari"], ["--browsers", "chrome"], ["--probe", "tab", "--google"]]
        if sys.platform != "darwin":
            # Its tab always stores, so there is nothing to measure.
            asks.append(["--probe", "tab"])
        for asked in asks:
            for ci in ({}, {"CI": "false"}):
                with self.subTest(asked=asked, ci=ci):
                    refused = run(MEASURE, *asked, **ci)
                    self.assertEqual((refused.returncode, refused.stdout), (2, ""))
                    self.assertIn("--disposable", refused.stderr)

    @unittest.skipIf(os.name == "nt", "the stand-ins are shell scripts")
    def test_a_tab_on_a_persons_mac_keeps_and_asks_nothing(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        folder = Path(folder.name)
        log, script = folder / "log", folder / "probe.mjs"
        # Says how it was started and what it was asked, and tells the site that each case went well.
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
              const { origin, protocol, searchParams } = new URL(asked.url ?? "http://localhost");
              for (const it of searchParams.get("cases")?.split(",") ?? []) {
                const at = new URLSearchParams({ run: searchParams.get("run"), key: `${protocol}${it}` });
                await fetch(`${origin}/record?${at}`, { method: "POST", body: '{"ok":true,"said":"done"}' });
              }
              console.log(JSON.stringify({ id, ok: null }));
            }
            """,
            encoding="utf-8",
        )
        # Other systems take themselves for a Mac here, so their CI checks this as well.
        for name, does in (
            ("probe", f'NODE_TLS_REJECT_UNAUTHORIZED=0 exec "{NODE}" --no-warnings "{script}" "{log}" "$@"'),
            ("sw_vers", "echo 99.0"),
            ("codesign", ":"),
        ):
            (folder / name).write_text(f"#!/bin/sh\n{does}\n", encoding="utf-8")
            (folder / name).chmod(0o755)
        done = run(
            "--import", 'data:text/javascript,Object.defineProperty(process, "platform", { value: "darwin" })',
            MEASURE, "--probe", folder / "probe", "--only", "kept-tab,camera,clipboard-write,certificate,passkey-use",
            PATH=f"{folder}{os.pathsep}{os.environ['PATH']}", CLAUDE_CONFIG_DIR="/person/.claude",
        )
        self.assertEqual(done.returncode, 0, done.stderr)
        lines = [json.loads(line) for line in log.read_text(encoding="utf-8").splitlines()]
        starts = [line for line in lines if "args" in line]
        self.assertGreater(len(starts), 0)
        for start in starts:
            self.assertNotIn("--keep", start["args"])
            self.assertIn("tern-sign-ins-", start["home"])
            self.assertIsNone(start["claude"])
        # The page that stores is opened where nothing is kept, and never looked for after.
        opened = [line["url"] for line in lines if line.get("do") == "open"]
        self.assertFalse([url for url in opened if "kept-tab" in url or "camera" in url])
        self.assertFalse([line for line in lines if line.get("do") in ("press", "close", "newTab")])
        self.assertIn("| Stored by the page | ✓ done |", done.stdout)
        for title in ("There after the tab was closed", "Camera", "Writing the clipboard", "Making a passkey", "Using the passkey just made"):
            self.assertIn(f"| {title} | – not measured: it takes a computer to throw away |", done.stdout)

    def test_the_table_says_where_runs_and_schemes_differ(self):
        def measured(name, system="Linux (Test 1)", **said):
            results = {key.replace("_", ":", 1).replace("_", "-"): value for key, value in said.items()}
            return {"name": name, "system": system, "version": "1", "date": "2026-12-29", "results": results}

        read, refused = {"ok": True, "said": "read"}, {"ok": False, "said": "refused"}
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        files = []
        for number, runs in enumerate((
            [measured("tern", http_cors_port=read, https_cors_port=read, http_cors_loopback=read, https_cors_loopback=refused)],
            [measured("tern", http_cors_port=read, https_cors_port=read, http_cors_loopback=refused, https_cors_loopback=refused),
             measured("Chrome", http_cors_port=refused, https_cors_port=refused),
             measured("Chrome", "Windows 11", http_cors_port=read, https_cors_port=read)],
        )):
            files.append(Path(folder.name) / f"{number}.json")
            files[-1].write_text(json.dumps(runs), encoding="utf-8")
        printed = run(MEASURE, "--table", *files)
        self.assertEqual(printed.returncode, 0, printed.stderr)
        self.assertIn("### Linux\n\n| | tern | Chrome |", printed.stdout)
        self.assertIn("### Windows\n\n| | Chrome |", printed.stdout)
        self.assertIn("| An API on another port of `localhost` | ✓ read | ✗ refused |", printed.stdout)
        self.assertIn(
            "| An API on `127.0.0.1` | HTTP: ✓ read, in another run ✗ refused<br>HTTPS: ✗ refused | – not measured |",
            printed.stdout,
        )
        self.assertIn("Measured on Linux (Test 1), 2026-12-29: tern 1 (2 runs), Chrome 1 (1 run).", printed.stdout)
        self.assertNotIn("Camera", printed.stdout)


if __name__ == "__main__":
    unittest.main()
