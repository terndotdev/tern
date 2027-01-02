"""Exercise the release workflows' inline code and the release scripts without credentials or GitHub."""

import contextlib
import copy
import hashlib
import io
import json
import os
import re
import runpy
import shutil
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.error import HTTPError

import test_ci_benchmarks_retry as answers


ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/release.yml"
WINDOWS_WORKFLOW = ROOT / ".github/workflows/release-windows.yml"
LINUX_WORKFLOW = ROOT / ".github/workflows/release-linux.yml"
MACOS_WORKFLOW = ROOT / ".github/workflows/release-macos.yml"
CUT_WORKFLOW = ROOT / ".github/workflows/release-cut.yml"
TAG_WORKFLOW = ROOT / ".github/workflows/release-tag.yml"
TABLE = ROOT / ".github/release-platforms.json"
# Each platform's producer, and the name its tries give the system.
PRODUCERS = {MACOS_WORKFLOW: "macOS", LINUX_WORKFLOW: "Linux", WINDOWS_WORKFLOW: "Windows"}
RETRY = runpy.run_path(str(ROOT / "scripts/release-retry.py"))
TRIES = range(1, RETRY["TRIES"] + 1)
READ_THE_RUN = ["      actions: read", "      checks: read", "      contents: read"]
VERSION = "1.20261212.0"
TAG = f"v{VERSION}"
COMMIT = "a" * 40
FINGERPRINT = "0123456789ABCDEF0123456789ABCDEF01234567"
MACOS_ASSETS = ["SHA256SUMS-macos", "SHA256SUMS-macos.sig", "install-macos.sh", "latest-macos.json",
                "tern-macos-arm64.dmg", "tern-macos-arm64.zip"]
# Stand-ins for the files the macOS signer leaves beside its checksums.
MACOS_FILES = {
    "tern-macos-arm64.dmg": b"synthetic DMG",
    "tern-macos-arm64.zip": b"synthetic archive",
    "install-macos.sh": b"#!/bin/sh\n",
    "latest-macos.json": b"{}\n",
}
DEB = f"tern-desktop_{VERSION}_amd64.deb"
ARCH = f"tern-desktop-{VERSION}-1-x86_64.pkg.tar.zst"
# The names each release keeps, for the README's links to the latest one, and the package each is a copy of.
LINUX_COPIES = {"tern-linux-amd64.deb": DEB, "tern-linux-x86_64.pkg.tar.zst": ARCH}
LINUX_ASSETS = ["SHA256SUMS-linux", "SHA256SUMS-linux.sig", "install-linux.sh", ARCH, DEB, *LINUX_COPIES]
WINDOWS_ASSETS = ["SHA256SUMS-windows", "SHA256SUMS-windows.sig", "install-windows.ps1", "tern-windows-x86_64.exe"]
READY_PLATFORMS = "macos linux windows"
HAS_GPG = all(shutil.which(tool) for tool in ("gpg", "gpgconf"))


def workflow_step(name, workflow=WORKFLOW):
    step = workflow.read_text().split(f"      - name: {name}\n", 1)[1]
    lines = []
    for line in step.split("        run: |\n", 1)[1].splitlines():
        if line and not line.startswith("          "):
            break
        lines.append(line)
    code = compile(textwrap.dedent("\n".join(lines)), str(workflow), "exec")
    namespace = {"__name__": "release_test"}
    exec(code, namespace)
    return namespace


def job_lines(workflow, name):
    """The non-empty lines of a top-level job, as written."""
    lines = []
    for line in workflow.read_text().split(f"\n  {name}:\n", 1)[1].splitlines():
        if line and not line.startswith("    "):
            break
        if line.strip():
            lines.append(line)
    return lines


def job_names(workflow):
    return re.findall(r"^  ([\w-]+):$", workflow.read_text().split("\njobs:\n", 1)[1], flags=re.MULTILINE)


def from_the_try_that_ran(output):
    """What a producer returns: only the try that got a runner has any output."""
    return "        value: ${{ " + " || ".join(f"jobs.try-{number}.outputs.{output}" for number in TRIES) + " }}\n"


def sign_condition(platform):
    """When a platform is signed: on a release tag that ships it, once a try of its build handed over what it tested."""
    return [
        "    if: >-",
        "      !cancelled() && needs.validate.result == 'success' &&",
        "      github.event_name == 'push' && github.ref_type == 'tag' &&",
        f"      contains(fromJSON(needs.validate.outputs.platforms), '{platform}') &&",
        f"      needs.build-{platform}.outputs.handoff-id != ''",
    ]


def table(fingerprint=FINGERPRINT, **changes):
    """The real platform table with the release key pinned, and any changes."""
    loaded = json.loads(TABLE.read_text())
    loaded["release-key"]["fingerprint"] = fingerprint
    for platform, entry in changes.items():
        loaded["platforms"] = [p for p in loaded["platforms"] if p["id"] != platform]
        if entry is not None:
            loaded["platforms"].append({"id": platform, **entry})
    return json.dumps(loaded)


class ReleaseSource(unittest.TestCase):
    release_inputs = staticmethod(workflow_step("Validate release source")["release_inputs"])

    def tag(self, ready, text=None):
        return self.release_inputs("push", f"refs/tags/{TAG}", COMMIT, VERSION, ready, text or table())

    def test_release_tag_ships_all_three_platforms(self):
        self.assertIn(f'          READY_PLATFORMS: "{READY_PLATFORMS}"', job_lines(WORKFLOW, "validate"))
        outputs = self.tag(READY_PLATFORMS, TABLE.read_text())
        self.assertEqual(json.loads(outputs["platforms"]), ["macos", "linux", "windows"])
        self.assertEqual(json.loads(outputs["assets"])["assets"], {
            "macos": MACOS_ASSETS, "linux": LINUX_ASSETS, "windows": WINDOWS_ASSETS,
        })

    def test_matching_tag_releases_the_ready_platforms_with_their_table_assets(self):
        for ready, expected in [("", []), ("macos", ["macos"]), ("macos linux", ["macos", "linux"])]:
            with self.subTest(ready=ready):
                outputs = self.tag(ready)
                self.assertEqual(outputs["ref"], COMMIT)
                self.assertEqual(outputs["tag"], TAG)
                self.assertEqual(json.loads(outputs["platforms"]), expected)
                release = json.loads(outputs["assets"])
                self.assertEqual(list(release["assets"]), expected)
                self.assertEqual(release["key"], {"asset": "tern-release.asc", "fingerprint": FINGERPRINT})
        self.assertEqual(json.loads(self.tag("macos linux")["assets"])["assets"]["linux"], LINUX_ASSETS)
        self.assertEqual(json.loads(self.tag("macos")["assets"])["assets"]["macos"], MACOS_ASSETS)

    def test_versioned_asset_names_take_the_release_version(self):
        entry = {"producer": "release-windows.yml", "signer": {},
                 "assets": ["tern-windows-{version}.msi", "SHA256SUMS-windows", "SHA256SUMS-windows.sig"]}
        outputs = self.tag("windows", table(windows=entry))
        self.assertIn(f"tern-windows-{VERSION}.msi", json.loads(outputs["assets"])["assets"]["windows"])

    def test_unknown_repeated_or_off_contract_platforms_are_refused(self):
        for ready, message in [
            ("unknown", "does not list"),
            ("macos macos", "twice"),
        ]:
            with self.subTest(ready=ready), self.assertRaisesRegex(ValueError, message):
                self.tag(ready)

        legacy = {"producer": "release-linux.yml", "signer": {}, "assets": ["SHA256SUMS", "SHA256SUMS.sig"]}
        with self.assertRaisesRegex(ValueError, "not on the release contract"):
            self.tag("linux", table(linux=legacy))

    def test_two_platforms_with_the_same_file_name_are_refused(self):
        clash = {"producer": "release-windows.yml", "signer": {},
                 "assets": ["tern-macos-arm64.dmg", "SHA256SUMS-windows", "SHA256SUMS-windows.sig"]}
        with self.assertRaisesRegex(ValueError, "belongs to both macos and windows"):
            self.tag("macos", table(windows=clash))
        key = {"producer": "release-windows.yml", "signer": {},
               "assets": ["tern-release.asc", "SHA256SUMS-windows", "SHA256SUMS-windows.sig"]}
        with self.assertRaisesRegex(ValueError, "belongs to both release-key and windows"):
            self.tag("macos", table(windows=key))
        # Two templates that name the same file only at a version.
        versioned = {"producer": "release-windows.yml", "signer": {},
                     "assets": [f"tern-{VERSION}.zip", "tern-{version}.zip", "SHA256SUMS-windows",
                                "SHA256SUMS-windows.sig"]}
        with self.assertRaisesRegex(ValueError, "belongs to both windows and windows"):
            self.tag("windows", table(windows=versioned))

    def test_malformed_table_entries_are_refused(self):
        macos = json.loads(TABLE.read_text())["platforms"][0]
        for change, message in [
            ({"producer": "release-bundle.yml"}, "producer must be release-macos.yml"),
            ({"assets": []}, "lists no assets"),
            ({"assets": ["../tern.dmg", "SHA256SUMS-macos", "SHA256SUMS-macos.sig"]}, "invalid asset name"),
            ({"signer": None}, "exactly id, producer, assets and signer"),
            ({"extra": 1}, "exactly id, producer, assets and signer"),
        ]:
            entry = {key: value for key, value in {**copy.deepcopy(macos), **change}.items() if key != "id"}
            with self.subTest(change=change), self.assertRaisesRegex(ValueError, message):
                self.tag("macos", table(macos=entry))
        for fingerprint in ["0123", FINGERPRINT.lower()]:
            with self.subTest(fingerprint=fingerprint), self.assertRaisesRegex(ValueError, "release-key"):
                self.tag("macos", table(fingerprint))

    def test_a_tag_needs_the_pinned_release_key(self):
        with self.assertRaisesRegex(ValueError, "Set release-key.fingerprint"):
            self.tag("macos", table(""))
        self.assertEqual(json.loads(self.tag("", table(""))["platforms"]), [])

    def test_dispatch_is_smoke_only_even_with_ready_platforms(self):
        outputs = self.release_inputs("workflow_dispatch", "refs/heads/main", COMMIT, "0.0.0",
                                      READY_PLATFORMS, table(""))
        self.assertEqual(outputs["ref"], COMMIT)
        self.assertEqual(outputs["version"], "0.0.0")
        self.assertEqual(outputs["tag"], "")
        self.assertEqual(json.loads(outputs["platforms"]), [])
        self.assertEqual(json.loads(outputs["assets"]), {})

    def test_invalid_trigger_tag_date_version_and_commit_are_refused(self):
        for event, ref, commit, version in [
            ("pull_request", f"refs/tags/{TAG}", COMMIT, VERSION),
            ("push", "refs/heads/main", COMMIT, VERSION),
            ("workflow_dispatch", "refs/heads/feature", COMMIT, VERSION),
            ("workflow_dispatch", f"refs/tags/{TAG}", COMMIT, VERSION),
            ("push", f"refs/tags/{TAG}", COMMIT, "1.20261212.1"),
            ("push", "refs/tags/v1.20260229.0", COMMIT, "1.20260229.0"),
            ("push", f"refs/tags/{TAG}", "main", VERSION),
        ]:
            with self.subTest(event=event, ref=ref, commit=commit, version=version):
                with self.assertRaises(ValueError):
                    self.release_inputs(event, ref, commit, version, "macos", table())


class PlatformContract(unittest.TestCase):
    """What the checked-in table and workflows promise each other."""

    def test_macos_entry_ships_the_image_the_update_archive_and_their_checksums(self):
        loaded = json.loads(TABLE.read_text())
        macos = next(entry for entry in loaded["platforms"] if entry["id"] == "macos")
        self.assertEqual(macos["producer"], "release-macos.yml")
        self.assertEqual(sorted(macos["assets"]), MACOS_ASSETS)
        self.assertEqual(macos["signer"]["certificate"], "Developer ID Application: ")
        self.assertEqual(macos["signer"]["anchor"], "Apple Root CA")
        self.assertEqual(macos["signer"]["notarize-until"], "2027-03-01")
        self.assertRegex(macos["signer"]["team-id"], r"^[0-9A-Z]{10}$")
        self.assertEqual(loaded["release-key"]["asset"], "tern-release.asc")
        for entry in loaded["platforms"]:
            self.assertTrue((ROOT / ".github/workflows" / entry["producer"]).is_file(), entry["producer"])

    def test_the_latest_release_links_name_files_every_release_ships(self):
        shipped = {name for entry in json.loads(TABLE.read_text())["platforms"] for name in entry["assets"]}
        installers = {"tern-macos-arm64.dmg", "tern-windows-x86_64.exe", *LINUX_COPIES}
        self.assertLessEqual(installers, shipped)
        link = re.compile(r"\[([^\]]*)\]\(https://github\.com/terndotdev/tern/releases/latest/download/([^)]*)\)")
        for page in ["README.md", "README.en.md", "docs/install.md", "docs/install.en.md"]:
            with self.subTest(page=page):
                links = link.findall((ROOT / page).read_text(encoding="utf-8"))
                self.assertEqual({name for _, name in links}, installers)
                for text, name in links:
                    self.assertEqual(text, name)

    def test_the_curl_installer_pins_what_the_release_is_signed_with(self):
        loaded = json.loads(TABLE.read_text())
        macos = next(entry for entry in loaded["platforms"] if entry["id"] == "macos")
        installer = (ROOT / "scripts/install-macos.sh").read_text()
        bundle = (ROOT / "scripts/bundle-macos.sh").read_text()
        identifier = bundle.split("<key>CFBundleIdentifier</key>\n\t<string>", 1)[1].split("</string>", 1)[0]
        pins = dict(line.split("=", 1) for line in installer.splitlines()
                    if line.startswith(("bundle_id=", "team_id=", "release_fingerprint=")))
        self.assertEqual(pins, {
            "bundle_id": identifier,
            "team_id": macos["signer"]["team-id"],
            "release_fingerprint": loaded["release-key"]["fingerprint"],
        })

    def test_build_macos_job_passes_the_contract_inputs_and_no_secrets(self):
        self.assertCountEqual(job_lines(WORKFLOW, "build-macos"), [
            "    needs: validate",
            "    uses: ./.github/workflows/release-macos.yml",
            "    # The most a job in there may ask for: what says why a try has no result reads the",
            "    # run. The ones that build get `contents: read` alone.",
            "    permissions:",
            *READ_THE_RUN,
            "    with:",
            "      ref: ${{ needs.validate.outputs.ref }}",
            "      version: ${{ needs.validate.outputs.version }}",
            "      upload-artifacts: ${{ contains(fromJSON(needs.validate.outputs.platforms), 'macos') }}",
        ])
        self.assertIn("    needs: [validate, release-macos, release-macos-try-2, release-macos-try-3, "
                      "release-linux, release-windows]", job_lines(WORKFLOW, "publish"))

    def test_build_linux_job_uses_validated_inputs_and_no_secrets(self):
        self.assertCountEqual(job_lines(WORKFLOW, "build-linux"), [
            "    needs: validate",
            "    uses: ./.github/workflows/release-linux.yml",
            "    permissions:",
            *READ_THE_RUN,
            "    with:",
            "      ref: ${{ needs.validate.outputs.ref }}",
            "      version: ${{ needs.validate.outputs.version }}",
            "      upload-artifacts: ${{ contains(fromJSON(needs.validate.outputs.platforms), 'linux') }}",
        ])
        workflow = LINUX_WORKFLOW.read_text()
        for output in ("handoff-id", "deb-sha256", "arch-sha256"):
            self.assertIn(from_the_try_that_ran(output), workflow)
        self.assertNotIn("secrets.", workflow)
        self.assertNotIn("environment:", workflow)
        build = job_lines(LINUX_WORKFLOW, "try-1")
        self.assertEqual(build[build.index("        id: handoff") - 1], "        if: inputs.upload-artifacts")

    def test_windows_manual_runs_test_without_upload_or_signing(self):
        caller = job_lines(WORKFLOW, "build-windows")
        self.assertIn("    if: github.event_name == 'workflow_dispatch' || "
                      "contains(fromJSON(needs.validate.outputs.platforms), 'windows')", caller)
        self.assertIn("      upload-artifacts: ${{ contains(fromJSON(needs.validate.outputs.platforms), 'windows') }}",
                      caller)
        producer = WINDOWS_WORKFLOW.read_text()
        self.assertNotIn("secrets", producer)
        self.assertNotIn("environment:", producer)
        self.assertIn("  contents: read", producer)
        self.assertNotIn(": write", producer)
        build = job_lines(WINDOWS_WORKFLOW, "try-1")
        handoff = build.index("        id: handoff")
        self.assertLess(build.index("        run: ./scripts/check-windows-installer.ps1"), handoff)
        self.assertEqual(build[handoff - 1], "        if: inputs.upload-artifacts")
        sign = job_lines(WORKFLOW, "release-windows")
        start = sign.index("    if: >-")
        self.assertEqual(sign[start:start + 5], sign_condition("windows"))
        self.assertIn("    environment: release", sign)
        self.assertIn("    needs: [validate, build-windows]", sign)
        self.assertIn("      artifact-id: ${{ steps.upload.outputs.artifact-id }}", sign)
        self.assertIn("          INSTALLER_SHA256: ${{ needs.build-windows.outputs.installer-sha256 }}", sign)
        self.assertIn("          artifact-ids: ${{ needs.build-windows.outputs.handoff-id }}", sign)
        self.assertIn('        run: ./scripts/sign-release-checksums.sh "$RUNNER_TEMP/windows-packages" windows', sign)
        self.assertIn("          name: windows-release", sign)
        self.assertNotIn("contents: write", "\n".join(sign))
        self.assertEqual([line.strip() for line in sign if "secrets." in line], [
            "RELEASE_SIGNING_PRIVATE_KEY: ${{ secrets.RELEASE_SIGNING_PRIVATE_KEY }}",
        ])

    def test_every_platform_runs_the_packaged_tailnet_helper_before_it_hands_anything_over(self):
        # On Linux check-linux-packages.sh runs it from each installed package.
        runs = {
            MACOS_WORKFLOW: ("      - run: ./scripts/bundle-macos.sh",
                             "      - run: ./scripts/check-tailnet.sh --packaged target/release/tern.app/Contents/MacOS/tern-tailnet"),
            LINUX_WORKFLOW: ("        run: ./scripts/bundle-linux.sh", "        run: ./scripts/check-linux-packages.sh"),
            WINDOWS_WORKFLOW: ("        run: ./scripts/bundle-windows.sh",
                               '        run: ./scripts/check-tailnet.sh --packaged "$RUNNER_TEMP/tern-windows-x86_64/tern-tailnet.exe"'),
        }
        for workflow, steps in runs.items():
            with self.subTest(workflow=workflow.name):
                build = job_lines(workflow, "try-1")
                go = build.index("          go-version-file: tailnet/go.mod")
                packs, tries = ([line.startswith(step) for line in build].index(True) for step in steps)
                handoff = build.index("        if: inputs.upload-artifacts")
                self.assertEqual(sorted([go, packs, tries, handoff]), [go, packs, tries, handoff])
        packages = (ROOT / "scripts/check-linux-packages.sh").read_text(encoding="utf-8")
        self.assertIn("TERN_TAILNET=/usr/lib/tern-desktop/tern-tailnet /check/tailnet-tests", packages)

    def test_every_platform_uses_the_installed_app_before_it_hands_anything_over(self):
        runs = {
            MACOS_WORKFLOW: ("        run: ./scripts/bundle-macos-zip.sh", "          ./scripts/check-macos-installation.sh"),
            LINUX_WORKFLOW: ("        run: ./scripts/bundle-linux.sh", "        run: ./scripts/check-linux-packages.sh"),
            WINDOWS_WORKFLOW: ("        run: ./scripts/check-windows-installer.ps1",
                               "          node scripts/smoke-installed-app.mjs"),
        }
        for workflow, steps in runs.items():
            with self.subTest(workflow=workflow.name):
                build = job_lines(workflow, "try-1")
                packs, uses = ([line.startswith(step) for line in build].index(True) for step in steps)
                logs = build.index("      - name: Keep the logs of the installed app")
                handoff = build.index("        if: inputs.upload-artifacts")
                self.assertEqual(sorted([packs, uses, logs, handoff]), [packs, uses, logs, handoff])
                self.assertNotIn("continue-on-error", "\n".join(build))
                # A manual run hands nothing over, and a run that fails only its logs.
                uploads = [i for i, line in enumerate(build) if "actions/upload-artifact@" in line]
                self.assertEqual(len(uploads), 2)
                self.assertEqual(build[uploads[0] - 1], "        if: failure()")
                self.assertRegex(build[uploads[0] + 3], r"/(installed-app-logs|linux-packages/logs)/$")
                self.assertEqual(build[uploads[1] - 2:uploads[1]],
                                 ["        if: inputs.upload-artifacts", "        id: handoff"])
        self.assertIn("/check/scripts/smoke-installed-app.mjs", (ROOT / "scripts/check-linux-installation.sh").read_text())
        self.assertIn("smoke-installed-app.mjs", (ROOT / "scripts/check-macos-installation.sh").read_text())

    def test_the_daily_check_builds_as_a_release_does_without_handing_anything_over(self):
        daily = ROOT / ".github/workflows/ci-installed-app.yml"
        text = daily.read_text()
        for word in ("secrets", "environment:", ": write", "upload-artifacts"):
            self.assertNotIn(word, text)
        for platform in json.loads(TABLE.read_text())["platforms"]:
            job = [line for line in job_lines(daily, platform["id"]) if not line.startswith("    #")]
            self.assertEqual(job, [
                "    needs: plan",
                "    if: needs.plan.outputs.due == 'true'",
                f"    uses: ./.github/workflows/{platform['producer']}",
                "    permissions:",
                *READ_THE_RUN,
                "    with:",
                "      ref: ${{ github.sha }}",
                "      version: ${{ needs.plan.outputs.version }}",
            ])

    def test_windows_pc_artifacts_are_separate_from_the_release_handoff(self):
        workflow = ROOT / ".github/workflows/ci-windows-package.yml"
        text = workflow.read_text()
        self.assertIn("  contents: read", text)
        self.assertNotIn(": write", text)
        self.assertNotIn("secrets.", text)
        self.assertIn("persist-credentials: false", text)
        job = job_lines(workflow, "package")
        self.assertIn("          name: tern-windows-x86_64", job)
        artifact = job.index("          name: tern-windows-installer-test")
        self.assertLess(job.index("        run: ./scripts/check-windows-installer.ps1"), artifact)
        self.assertEqual(job[artifact + 1:], [
            "          path: |",
            "            ${{ runner.temp }}/baseline/tern-windows-x86_64.exe",
            "            ${{ runner.temp }}/windows-installer/tern-windows-x86_64.exe",
            "          if-no-files-found: error",
            "          retention-days: 14",
        ])

    def test_windows_signer_requires_the_exact_tested_installer_and_script(self):
        verify = workflow_step("Verify the tested Windows files")["verify"]
        with tempfile.TemporaryDirectory() as root:
            stage = Path(root)
            installer = stage / "tern-windows-x86_64.exe"
            helper = stage / "install-windows.ps1"
            script = ROOT / "scripts/install-windows.ps1"
            shutil.copyfile(script, helper)
            installer.write_bytes(b"tested")
            digest = hashlib.sha256(b"tested").hexdigest()
            verify(stage, digest, script)
            with self.assertRaisesRegex(ValueError, "tested bytes"):
                verify(stage, "0" * 64, script)
            helper.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "PowerShell"):
                verify(stage, digest, script)
            (stage / "extra").touch()
            with self.assertRaisesRegex(ValueError, "Unexpected"):
                verify(stage, digest, script)

    def test_only_the_linux_signing_step_reads_the_release_key_on_a_tag(self):
        sign = job_lines(WORKFLOW, "release-linux")
        for line in [
            "    needs: [validate, build-linux]",
            *sign_condition("linux"),
            "    environment: release",
            "      artifact-id: ${{ steps.upload.outputs.artifact-id }}",
            "          HANDOFF_ID: ${{ needs.build-linux.outputs.handoff-id }}",
            "          DEB_SHA256: ${{ needs.build-linux.outputs.deb-sha256 }}",
            "          ARCH_SHA256: ${{ needs.build-linux.outputs.arch-sha256 }}",
            "          name: linux-release",
        ]:
            self.assertIn(line, sign)
        self.assertNotIn("contents: write", "\n".join(sign))
        self.assertEqual([line.strip() for line in sign if "secrets." in line], [
            "RELEASE_SIGNING_PRIVATE_KEY: ${{ secrets.RELEASE_SIGNING_PRIVATE_KEY }}",
        ])
        step = sign.index("      - name: Sign the exact tested packages")
        self.assertIn("secrets.RELEASE_SIGNING_PRIVATE_KEY", sign[step + 3])

    def test_only_the_macos_sign_job_reads_secrets_on_a_tag(self):
        workflow = MACOS_WORKFLOW.read_text()
        header = workflow.split("\njobs:\n", 1)[0]
        for name in ["ref:", "version:", "upload-artifacts:"]:
            self.assertIn(name, header)
        for output in ["handoff-id", "app-sha256"]:
            self.assertIn(from_the_try_that_ran(output), header)
        self.assertNotIn("secrets", header)
        self.assertNotIn("secrets.", "\n".join(job_lines(MACOS_WORKFLOW, "try-1")))
        self.assertNotIn("environment:", workflow)
        sign = job_lines(WORKFLOW, "release-macos")
        for line in [
            "    needs: [validate, build-macos]",
            *sign_condition("macos"),
            "    environment: release",
            "      artifact-id: ${{ steps.upload.outputs.artifact-id }}",
            "          HANDOFF_ID: ${{ needs.build-macos.outputs.handoff-id }}",
            "          APP_SHA256: ${{ needs.build-macos.outputs.app-sha256 }}",
            "          RELEASE_SIGNING_PRIVATE_KEY: ${{ secrets.RELEASE_SIGNING_PRIVATE_KEY }}",
            "          name: macos-release",
        ]:
            self.assertIn(line, sign)
        # One for each platform, and macOS's two later tries.
        self.assertEqual(WORKFLOW.read_text().count("    environment: release\n"), 5)
        self.assertNotIn("contents: write", "\n".join(sign))
        self.assertIn("        if: always()", sign)
        self.assertIn("          ref: ${{ needs.validate.outputs.ref }}", sign)
        for job in ["validate", "publish", "build-macos", "build-linux", "build-windows", "milestone",
                    *(f"release-macos-why-{number}" for number in TRIES)]:
            body = "\n".join(job_lines(WORKFLOW, job))
            self.assertNotIn("environment:", body)
            self.assertNotIn("secrets.", body)

    def test_publish_requires_success_from_each_enabled_signer(self):
        publish = job_lines(WORKFLOW, "publish")
        start = publish.index("    if: >-") + 1
        self.assertEqual(publish[start:start + 7], [
            "      !cancelled() && needs.validate.result == 'success' &&",
            "      github.event_name == 'push' && github.ref_type == 'tag' &&",
            "      needs.validate.outputs.platforms != '[]' &&",
            "      (!contains(fromJSON(needs.validate.outputs.platforms), 'macos') || "
            "needs.release-macos.result == 'success' ||",
            "      needs.release-macos-try-2.result == 'success' || "
            "needs.release-macos-try-3.result == 'success') &&",
            "      (!contains(fromJSON(needs.validate.outputs.platforms), 'linux') || "
            "needs.release-linux.result == 'success') &&",
            "      (!contains(fromJSON(needs.validate.outputs.platforms), 'windows') || "
            "needs.release-windows.result == 'success')",
        ])


class TestedArtifacts(unittest.TestCase):
    """The draft job stages only what a platform job returned after it passed."""

    def require(self, platforms, jobs):
        with tempfile.TemporaryDirectory() as scratch:
            output = Path(scratch) / "output"
            output.touch()
            env = {"RELEASE_PLATFORMS": json.dumps(platforms), "JOB_RESULTS": json.dumps(jobs),
                   "GITHUB_OUTPUT": str(output)}
            with patch.dict(os.environ, env):
                workflow_step("Require artifact IDs from successful platform jobs")
            return output.read_text()

    def test_passing_platform_jobs_hand_over_their_artifact_ids(self):
        jobs = {"release-macos": {"result": "success", "outputs": {"artifact-id": "123"}},
                "release-linux": {"result": "success", "outputs": {"artifact-id": "456"}},
                "release-windows": {"result": "success", "outputs": {"artifact-id": "789"}}}
        self.assertEqual(self.require(["macos"], jobs), "ids=123\n")
        self.assertEqual(self.require(["macos", "linux"], jobs), "ids=123,456\n")
        self.assertEqual(self.require(["macos", "linux", "windows"], jobs), "ids=123,456,789\n")

    def test_failed_or_smoke_only_platform_job_stages_nothing(self):
        for job in [
            {"result": "failure", "outputs": {}},
            {"result": "failure", "outputs": {"artifact-id": "123"}},
            {"result": "cancelled", "outputs": {"artifact-id": "123"}},
            {"result": "skipped", "outputs": {"artifact-id": "123"}},
            {"result": "cancelled", "outputs": {}},
            {"result": "success", "outputs": {"artifact-id": ""}},
            {"result": "success", "outputs": {"artifact-id": "0"}},
        ]:
            for platform, other in (("macos", "linux"), ("linux", "macos"), ("windows", "macos")):
                jobs = {f"release-{platform}": job,
                        f"release-{other}": {"result": "success", "outputs": {"artifact-id": "456"}}}
                with self.subTest(platform=platform, job=job):
                    with self.assertRaisesRegex(ValueError, f"No tested {platform} artifact"):
                        self.require([platform, other], jobs)
        with self.assertRaisesRegex(ValueError, "No tested macos artifact"):
            self.require(["macos"], {})

    def test_the_try_that_signed_hands_over_the_artifact(self):
        def tries(*results):
            names = ("release-macos", "release-macos-try-2", "release-macos-try-3")
            return {name: {"result": result, "outputs": {"artifact-id": artifact_id} if artifact_id else {}}
                    for name, (result, artifact_id) in zip(names, results, strict=True)}

        signed, unused = ("success", "123"), ("skipped", "")
        for missed in ("abandoned", "cancelled"):
            for jobs in [tries(signed, unused, unused), tries((missed, ""), signed, unused),
                         tries((missed, ""), (missed, ""), signed)]:
                with self.subTest(jobs=jobs):
                    self.assertEqual(self.require(["macos"], jobs), "ids=123\n")
            # None of them, a later one that failed, and two that cannot both be the one.
            for jobs in [tries(*[(missed, "")] * 3), tries((missed, ""), ("failure", "123"), unused),
                         tries(signed, ("success", "456"), unused)]:
                with self.subTest(jobs=jobs), self.assertRaisesRegex(ValueError, "No tested macos artifact"):
                    self.require(["macos"], jobs)



class Tries(unittest.TestCase):
    """Which tries of a build or a signing start again. GitHub's answers are stand-ins, as
    scripts/test_ci_benchmarks_retry.py writes them."""

    def decide(self, stage, number, jobs, reasons=None, system="macOS"):
        """Whether the next try starts, and what the run's summary says. `jobs` is what GitHub lists, or an error,
        and `reasons` what it wrote on this try."""
        said = {answers.JOBS: jobs if isinstance(jobs, Exception) else {"jobs": jobs},
                answers.annotations(number): reasons}

        def answer(request, timeout):
            found = said[request.full_url]
            if found is None or isinstance(found, Exception):
                raise found or AssertionError("asked for the reason of a job that needs none")
            return contextlib.nullcontext(io.StringIO(json.dumps(found)))

        with tempfile.TemporaryDirectory() as folder:
            output, summary = Path(folder, "output"), Path(folder, "summary")
            output.touch()
            env = {"GITHUB_REPOSITORY": "example/tern", "GITHUB_RUN_ID": "56", "GITHUB_RUN_ATTEMPT": "1",
                   "GITHUB_TOKEN": "a-token", "GITHUB_OUTPUT": str(output), "GITHUB_STEP_SUMMARY": str(summary),
                   "STAGE": stage, "SYSTEM": system, "TRY": str(number)}
            with (patch.dict(os.environ, env), patch("urllib.request.urlopen", side_effect=answer),
                  contextlib.redirect_stdout(io.StringIO())):
                code = RETRY["main"]()
            again = output.read_text(encoding="utf-8") == "again=true\n"
            # It fails the job unless a next try follows.
            self.assertEqual(code, 0 if again else 1)
            text = summary.read_text(encoding="utf-8")
            self.assertTrue(text.startswith(f"**{RETRY['job_name'](stage, system, number)}:** "), text)
            return again, text

    def test_a_try_that_got_no_runner_starts_again_until_the_third(self):
        reasons = answers.reasons(answers.NOT_ACQUIRED)
        # The other systems' builds of the run got theirs, and why an earlier try ended is a job as well.
        others = [{**answers.ran(1, "success"), "name": f"build-{system.lower()} / try 1 on {system}"}
                  for system in ("Linux", "Windows")]
        others += [{"name": "build-macos / Why try 1 on macOS has no result"}, {"name": "Why release-macos has no result"}]
        for stage, names in [
            ("build", [f"build-macos / try {number} on macOS" for number in TRIES]),
            # CI: Installed app calls the same workflow under another name.
            ("build", [f"macos / try {number} on macOS" for number in TRIES]),
            ("sign", ["release-macos", "release-macos-try-2", "release-macos-try-3"]),
        ]:
            jobs = list(others)
            for number, name in zip(TRIES, names, strict=True):
                jobs.append(answers.job(number, name=name))
                with self.subTest(name=name):
                    again, summary = self.decide(stage, number, jobs, reasons)
                    self.assertEqual(again, number < 3)
                    if again:
                        self.assertIn(f"GitHub had no macOS runner for it, so try {number + 1} of 3 ", summary)
                        self.assertEqual("asks for an approval of its own now" in summary, stage == "sign")
                        self.assertIn("marks the whole run as failed", summary)
                        self.assertIn("`gh run rerun 56 --job <its ID>`", summary)
                    else:
                        self.assertIn("GitHub had no macOS runner for any of the 3 tries", summary)
                        self.assertIn("`gh run rerun 56 --failed`", summary)

    def test_every_system_goes_by_the_same_rule(self):
        for system in PRODUCERS.values():
            with self.subTest(system=system):
                jobs = [answers.job(1, name=f"build / try 1 on {system}")]
                again, summary = self.decide("build", 1, jobs, answers.reasons(answers.NOT_ACQUIRED), system)
                self.assertTrue(again)
                self.assertIn(f"GitHub had no {system} runner for it", summary)

    def test_a_try_that_got_its_runner_is_never_started_again(self):
        # A build, test, signature or notarization that failed, and a job out of time, which GitHub cancels.
        for stage, name in [("build", "build-macos / try 1 on macOS"), ("sign", "release-macos")]:
            for conclusion in ("failure", "cancelled"):
                with self.subTest(stage=stage, conclusion=conclusion):
                    again, summary = self.decide(stage, 1, [{**answers.ran(1, conclusion), "name": name}])
                    self.assertFalse(again)
                    self.assertIn("does not say that it had no runner", summary)

    def test_a_run_a_person_cancelled_and_an_unclear_answer_start_nothing(self):
        name = "release-macos"
        missed = answers.job(1, name=name)
        gone = HTTPError(answers.JOBS, 502, "Bad Gateway", None, None)
        no_runner = answers.reasons(answers.NOT_ACQUIRED)
        for jobs, reasons, said in [
            ([missed], answers.reasons("The run was canceled by @someone."), "does not say that it had no runner"),
            ([missed], [], "does not say that it had no runner"),
            ([missed], [*no_runner, no_runner[0]], "does not say that it had no runner"),
            ([missed], gone, "Bad Gateway"),
            (gone, no_runner, "Bad Gateway"),
            ([], no_runner, "the run has 0 jobs named release-macos"),
            ([missed, missed], no_runner, "the run has 2 jobs named release-macos"),
            ([{"name": name}], no_runner, "KeyError"),
        ]:
            with self.subTest(said=said, reasons=reasons):
                again, summary = self.decide("sign", 1, jobs, reasons)
                self.assertFalse(again)
                self.assertIn(said, summary)


class TryJobs(unittest.TestCase):
    """That the workflows hold the tries scripts/release-retry.py decides on, and what each job may do."""

    def check(self, workflow, stage, system, tried, why):
        """Checks the tries of one job, whose IDs `tried` and `why` give for a number."""
        parts = re.compile(r"^    ([\w-]+): ([&*])([\w-]+)")

        def shared(number, mark):
            found = [parts.match(line) for line in job_lines(workflow, tried(number))]
            return [match.group(1, 3) for match in found if match and match[2] == mark]

        plain = """fromJSON('["success", "failure", "skipped"]')"""
        first = job_lines(workflow, tried(1))
        # Everything the first try is, the others are, but for when they start.
        given = {re.match(r"    ([\w-]+):", line)[1] for line in first if re.match(r"    [\w-]", line)}
        self.assertEqual({part for part, _ in shared(1, "&")}, given - {"name", "needs", "if", "environment"})
        for number in TRIES:
            with self.subTest(workflow=workflow.name, number=number):
                job, asks = job_lines(workflow, tried(number)), job_lines(workflow, why(number))
                name = RETRY["job_name"](stage, system, number)
                self.assertIn(f"    name: {name}" if stage == "build" else f"    environment: release", job)
                self.assertEqual(name if stage == "sign" else f"try-{number}", tried(number))
                if number > 1:
                    self.assertEqual(shared(number, "*"), shared(1, "&"))
                    self.assertIn(f"    if: ${{{{ !cancelled() && needs.{why(number - 1)}.outputs.again == 'true' }}}}", job)
                    self.assertTrue(any(line.startswith("    needs: ") and why(number - 1) in line for line in job))
                    self.assertFalse([line for line in job if line.startswith("     ")])
                self.assertIn(f"    needs: {tried(number)}", asks)
                self.assertIn(f"    if: ${{{{ !cancelled() && !contains({plain}, needs.{tried(number)}.result) }}}}", asks)
                self.assertIn(f"    permissions: {'&' if number == 1 else '*'}read-the-run", asks)
                for line in (f"      STAGE: {stage}", f"      SYSTEM: {system}", f"      TRY: {number}"):
                    self.assertIn(line, asks)
                self.assertIn(f"    steps: {'&' if number == 1 else '*'}why", asks)
        asks = job_lines(workflow, why(1))
        permissions = asks.index("    permissions: &read-the-run") + 1
        self.assertEqual(asks[permissions:permissions + 4], [*READ_THE_RUN, "    outputs: &again"])
        self.assertIn("        run: python3 -I scripts/release-retry.py", asks)

    def test_each_build_has_three_tries_of_the_same_job(self):
        for workflow, system in PRODUCERS.items():
            self.check(workflow, "build", system, "try-{}".format, "why-{}".format)
            self.assertEqual(job_names(workflow), [f"{kind}-{number}" for number in TRIES for kind in ("try", "why")])

    def test_macos_signing_has_three_tries_of_the_same_job(self):
        def tried(number):
            return RETRY["job_name"]("sign", "macOS", number)

        self.check(WORKFLOW, "sign", "macOS", tried, "release-macos-why-{}".format)
        for number in (2, 3):
            self.assertIn(f"    needs: [validate, build-macos, release-macos-why-{number - 1}]",
                          job_lines(WORKFLOW, tried(number)))

    def test_a_release_keeps_its_jobs(self):
        platforms = ("macos", "linux", "windows")
        jobs = [name for name in job_names(WORKFLOW) if not re.search(r"-(why|try)-[123]$", name)]
        self.assertEqual(jobs, ["validate", *(f"{kind}-{platform}" for platform in platforms
                                              for kind in ("build", "release")), "publish", "milestone"])

    def test_only_what_asks_why_a_try_ended_reads_the_run(self):
        for workflow in (WORKFLOW, *PRODUCERS):
            self.assertIn("\npermissions:\n  contents: read\n\njobs:\n", workflow.read_text())
            for name in job_names(workflow):
                job = job_lines(workflow, name)
                granted = [line for line in job if re.match(r"    permissions:|      [\w-]+: (read|write)$", line)]
                with self.subTest(workflow=workflow.name, job=name):
                    if "why-" in name:
                        # It runs the script of the release's own commit, with no secret.
                        self.assertNotIn("ref:", "\n".join(job))
                        self.assertNotIn("environment:", "\n".join(job))
                        self.assertNotIn("secrets.", "\n".join(job))
                        self.assertEqual(granted[1:], READ_THE_RUN if name.endswith("-1") else [])
                    elif name.startswith("build-"):
                        self.assertEqual(granted, ["    permissions:", *READ_THE_RUN])
                        self.assertTrue(any(line.startswith("    uses: ") for line in job))
                    elif name not in ("publish", "milestone"):
                        self.assertEqual(granted, [])

    def test_a_try_hands_its_files_over_last_and_under_a_name_of_its_attempt(self):
        # What is returned is a try's whose every check passed, since nothing but the cleanup comes after.
        for workflow in PRODUCERS:
            with self.subTest(workflow=workflow.name):
                job = job_lines(workflow, "try-1")
                after = job[job.index("        id: handoff"):]
                self.assertRegex("\n".join(after), r"\n          name: [\w-]+-unsigned-\$\{\{ github\.run_attempt \}\}\n")
                steps = [index for index, line in enumerate(after) if line.startswith("      - ")]
                if steps:
                    self.assertEqual(after[steps[0]:], [
                        "      - name: Remove the package build directory",
                        "        if: always()",
                        '        run: rm -rf -- "$RUNNER_TEMP/linux-packages"',
                    ])


class FakeGitHub:
    repo = "repos/example/stand-ins"

    def __init__(self):
        self.releases = []
        self.assets = []
        self.uploads = []
        self.tag_commit = COMMIT
        self.notes_asked = []
        self.published = []
        self.fail_publish = False

    def verify_tag(self, tag, commit):
        if tag != TAG or commit != self.tag_commit:
            raise ValueError("The release tag no longer points to the tested commit")

    def list(self, endpoint):
        if endpoint == f"{self.repo}/releases":
            return self.releases
        if endpoint == f"{self.repo}/releases/1/assets":
            return self.assets
        raise AssertionError(endpoint)

    def api(self, endpoint, *args):
        if endpoint == f"{self.repo}/releases":
            assert not any(item["tag_name"] == TAG for item in self.releases)
            fields = dict(arg.split("=", 1) for arg in args if "=" in arg)
            assert fields["draft"] == "true" and fields["prerelease"] in ("true", "false")
            release = {"id": 1, "tag_name": TAG, "draft": True, "prerelease": fields["prerelease"] == "true",
                       "body": fields["body"]}
            self.releases.append(release)
            return release
        if endpoint == f"{self.repo}/releases/generate-notes":
            fields = dict(arg.split("=", 1) for arg in args if "=" in arg)
            self.notes_asked.append(fields)
            return {"name": fields["tag_name"], "body": f"Changes since {fields['previous_tag_name']}"}
        if endpoint == f"{self.repo}/releases/1":
            release = next(item for item in self.releases if item["id"] == 1)
            if "PATCH" in args:
                if self.fail_publish:
                    raise subprocess.CalledProcessError(1, "gh")
                fields = dict(arg.split("=", 1) for arg in args if "=" in arg)
                assert fields["draft"] == "false" and fields["make_latest"] in ("true", "false"), fields
                assert fields["prerelease"] == str(fields["make_latest"] == "false").lower(), fields
                self.published.append(TAG)
                release.update(draft=False, prerelease=fields["prerelease"] == "true",
                               latest=fields["make_latest"] == "true")
            return release
        upload_url = f"https://uploads.github.com/{self.repo}/releases/1/assets?name="
        if endpoint.startswith(upload_url):
            name = endpoint.removeprefix(upload_url)
            data = Path(args[args.index("--input") + 1]).read_bytes()
            asset = {"name": name, "digest": "sha256:" + hashlib.sha256(data).hexdigest(),
                     "size": len(data), "state": "uploaded"}
            self.uploads.append(name)
            self.assets.append(asset)
            return asset
        raise AssertionError(endpoint)


def write_platform(directory, platform, files, key=b"stand-in key"):
    """A platform's release artifact with SHA256SUMS-<id> over its files, and a stand-in signature."""
    directory.mkdir(parents=True, exist_ok=True)
    for name, data in {**files, "tern-release.asc": key}.items():
        (directory / name).write_bytes(data)
    lines = "".join(f"{hashlib.sha256((directory / name).read_bytes()).hexdigest()}  {name}\n"
                    for name in sorted([*files, "tern-release.asc"]))
    (directory / f"SHA256SUMS-{platform}").write_text(lines)
    (directory / f"SHA256SUMS-{platform}.sig").write_bytes(b"stand-in signature")


class DraftRelease(unittest.TestCase):
    """The draft checks each artifact against the table and its checksums before staging it."""

    code = workflow_step("Publish the release")
    stage = staticmethod(code["stage"])

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.dmg = self.root / "tern-macos-arm64.dmg"
        write_platform(self.root, "macos", MACOS_FILES)
        self.release = {"assets": {"macos": MACOS_ASSETS},
                        "key": {"asset": "tern-release.asc", "fingerprint": FINGERPRINT}}
        self.signatures = []
        # The signature check needs GnuPG; SignedChecksums runs it for real.
        patcher = patch.dict(self.code, {"verify_signature": lambda *args: self.signatures.append(args)})
        patcher.start()
        self.addCleanup(patcher.stop)
        self.gh = FakeGitHub()

    def local_assets(self, platforms=("macos",)):
        return self.code["local_assets"](self.root, list(platforms), self.release)

    def stage_macos(self):
        with patch("builtins.print"):
            self.stage(self.gh, TAG, COMMIT, self.local_assets(), True)

    def stage_macos_unpublished(self):
        """A run that uploads every file and then fails to publish, leaving the draft for a retry."""
        self.gh.fail_publish = True
        with self.assertRaises(subprocess.CalledProcessError):
            self.stage_macos()
        self.gh.fail_publish = False
        self.assertTrue(self.gh.releases[0]["draft"])

    def test_publishes_the_latest_release_once_every_file_is_up(self):
        self.stage_macos()
        release = self.gh.releases[0]
        self.assertEqual(self.gh.published, [TAG])
        self.assertFalse(release["draft"])
        self.assertFalse(release["prerelease"])
        self.assertTrue(release["latest"])
        self.assertCountEqual(self.gh.uploads, [*MACOS_ASSETS, "tern-release.asc"])

    def test_only_a_release_with_every_platform_can_be_the_latest(self):
        can_be_latest = self.code["can_be_latest"]
        self.assertTrue(can_be_latest(READY_PLATFORMS.split()))
        for missing in READY_PLATFORMS.split():
            with self.subTest(missing=missing):
                self.assertFalse(can_be_latest([p for p in READY_PLATFORMS.split() if p != missing]))

    def test_a_release_that_cannot_be_the_latest_stays_a_prerelease(self):
        with patch("builtins.print"):
            self.stage(self.gh, TAG, COMMIT, self.local_assets(), False)
        release = self.gh.releases[0]
        self.assertEqual(self.gh.published, [TAG])
        self.assertTrue(release["prerelease"])
        self.assertFalse(release["latest"])

    def test_a_draft_missing_a_file_is_not_published(self):
        upload = self.gh.api
        def drop_dmg(endpoint, *args):
            asset = upload(endpoint, *args)
            if asset.get("name") == self.dmg.name:
                self.gh.assets.remove(asset)
            return asset
        with patch.object(self.gh, "api", drop_dmg), self.assertRaisesRegex(ValueError, "lacks tern-macos-arm64.dmg"):
            self.stage_macos()
        self.assertEqual(self.gh.published, [])

    def test_stages_the_table_files_and_the_release_key(self):
        self.assertEqual(sorted(self.local_assets()), sorted([*MACOS_ASSETS, "tern-release.asc"]))
        sums, signature, key, fingerprint = self.signatures[0]
        self.assertEqual((sums.name, signature.name, key.name, fingerprint),
                         ("SHA256SUMS-macos", "SHA256SUMS-macos.sig", "tern-release.asc", FINGERPRINT))

    def test_two_platforms_come_from_their_own_folders_and_share_one_key(self):
        for platform in ["macos", "windows"]:
            files = MACOS_FILES if platform == "macos" else {"tern-windows-x64.msi": b"windows"}
            write_platform(self.root / f"{platform}-release", platform, files)
        self.release["assets"]["windows"] = ["SHA256SUMS-windows", "SHA256SUMS-windows.sig", "tern-windows-x64.msi"]
        files = self.local_assets(["macos", "windows"])
        self.assertEqual(len(files), len(MACOS_FILES) + 6)
        self.assertEqual(files["tern-macos-arm64.dmg"][0].parent.name, "macos-release")
        write_platform(self.root / "windows-release", "windows", {"tern-windows-x64.msi": b"windows"},
                       key=b"another key")
        with self.assertRaisesRegex(ValueError, "differs from the other platforms"):
            self.local_assets(["macos", "windows"])

    def test_linux_package_and_manifest_entry_are_both_required(self):
        self.release["assets"]["linux"] = LINUX_ASSETS
        write_platform(self.root / "macos-release", "macos", MACOS_FILES)
        linux = self.root / "linux-release"
        copies = {name: b"copy" for name in LINUX_COPIES}
        write_platform(linux, "linux", {ARCH: b"arch", "install-linux.sh": b"installer", **copies})
        with self.assertRaisesRegex(ValueError, "Unexpected release asset list"):
            self.local_assets(["macos", "linux"])
        (linux / DEB).write_bytes(b"deb")
        with self.assertRaisesRegex(ValueError, "SHA256SUMS-linux does not list exactly"):
            self.local_assets(["macos", "linux"])

    def test_unknown_or_unvalidated_platforms_stage_nothing(self):
        for platforms in [[], ["windows"], ["macos", "macos"]]:
            with self.subTest(platforms=platforms), self.assertRaisesRegex(ValueError, "No eligible"):
                self.local_assets(platforms)
        self.release["key"]["fingerprint"] = ""
        with self.assertRaisesRegex(ValueError, "No eligible"):
            self.local_assets()

    def test_a_file_missing_from_the_checksums_is_refused(self):
        sums = self.root / "SHA256SUMS-macos"
        sums.write_text("".join(line + "\n" for line in sums.read_text().splitlines()
                                if not line.endswith(self.dmg.name)))
        with self.assertRaisesRegex(ValueError, "does not list exactly"):
            self.local_assets()
        sums.write_text(sums.read_text() + f"{'0' * 64}  extra.txt\n")
        with self.assertRaisesRegex(ValueError, "does not list exactly"):
            self.local_assets()
        sums.write_text("not a checksum line\n")
        with self.assertRaisesRegex(ValueError, "invalid or repeated line"):
            self.local_assets()

    def test_a_tampered_image_fails_the_checksum_check(self):
        self.dmg.write_bytes(b"tampered DMG")
        with self.assertRaisesRegex(ValueError, "tern-macos-arm64.dmg does not match SHA256SUMS-macos"):
            self.local_assets()

    def test_a_bad_signature_is_refused(self):
        def refuse(sums, signature, key, fingerprint):
            raise ValueError(f"{signature.name} is not a valid signature by the release key")
        with patch.dict(self.code, {"verify_signature": refuse}), self.assertRaisesRegex(ValueError, "not a valid"):
            self.local_assets()

    def test_retry_keeps_notes_and_unrelated_assets_and_skips_matching_content(self):
        self.stage_macos_unpublished()
        draft = self.gh.releases[0]
        draft["body"] = "Maintainer notes"
        self.gh.assets.append({"name": "manual-notes.txt"})
        uploaded = list(self.gh.uploads)

        self.stage_macos()

        self.assertEqual(self.gh.releases, [draft])
        self.assertEqual(self.gh.published, [TAG])
        self.assertEqual(draft["body"], "Maintainer notes")
        self.assertEqual(self.gh.uploads, uploaded)
        self.assertCountEqual([asset["name"] for asset in self.gh.assets],
                              [*MACOS_ASSETS, "tern-release.asc", "manual-notes.txt"])

    def test_the_first_release_has_no_generated_notes(self):
        self.stage_macos()
        self.assertEqual(self.gh.notes_asked, [])
        self.assertEqual(self.gh.releases[0]["body"], "")

    def test_notes_cover_the_changes_since_the_latest_published_release(self):
        def release(id, tag, draft=False):
            return {"id": id, "tag_name": tag, "draft": draft, "prerelease": False, "body": ""}
        self.gh.releases = [
            release(10, "v1.20261205.0"),
            release(11, "v1.20261205.1"),
            # Not published, so people never had it: the notes reach past it.
            release(12, "v1.20261211.0", draft=True),
            # A later release does not count, nor does a tag of another form.
            release(13, "v1.20261219.0"),
            release(14, "nightly"),
        ]
        self.stage_macos()
        self.assertEqual(self.gh.notes_asked, [{"tag_name": TAG, "target_commitish": COMMIT,
                                                "previous_tag_name": "v1.20261205.1"}])
        draft = next(item for item in self.gh.releases if item["tag_name"] == TAG)
        self.assertEqual(draft["body"], "Changes since v1.20261205.1")

    def test_retry_after_publishing_changes_nothing_and_refuses_a_missing_file(self):
        self.stage_macos()
        uploaded = list(self.gh.uploads)
        self.stage_macos()
        self.assertEqual((self.gh.uploads, self.gh.published), (uploaded, [TAG]))
        self.gh.assets = [asset for asset in self.gh.assets if asset["name"] != self.dmg.name]
        with self.assertRaisesRegex(ValueError, "lacks tern-macos-arm64.dmg"):
            self.stage_macos()
        self.assertEqual((self.gh.uploads, self.gh.published), (uploaded, [TAG]))

    def test_changed_tag_is_refused_before_upload_and_publish(self):
        self.stage_macos_unpublished()
        uploaded = list(self.gh.uploads)
        self.gh.tag_commit = "b" * 40
        with self.assertRaisesRegex(ValueError, "no longer points to the tested commit"):
            self.stage_macos()
        self.assertEqual((self.gh.uploads, self.gh.published), (uploaded, []))

    def test_conflict_and_incomplete_asset_stop_retry(self):
        self.stage_macos_unpublished()
        uploaded = list(self.gh.uploads)
        dmg = next(asset for asset in self.gh.assets if asset["name"] == self.dmg.name)
        dmg["state"] = "starter"
        with self.assertRaisesRegex(ValueError, "Conflicting release asset"):
            self.stage_macos()
        dmg["state"] = "uploaded"
        write_platform(self.root, "macos", {**MACOS_FILES, self.dmg.name: b"different DMG"})
        with self.assertRaisesRegex(ValueError, "Conflicting release asset"):
            self.stage_macos()
        self.assertEqual(self.gh.uploads, uploaded)

    def test_missing_extra_empty_and_symlink_assets_are_refused(self):
        self.dmg.unlink()
        with self.assertRaisesRegex(ValueError, "Unexpected release asset list"):
            self.local_assets()
        self.dmg.touch()
        with self.assertRaisesRegex(ValueError, "Invalid release asset"):
            self.local_assets()
        self.dmg.unlink()
        outside = self.root.parent / f"{self.root.name}-outside"
        outside.write_bytes(b"outside artifact")
        self.addCleanup(outside.unlink)
        self.dmg.symlink_to(outside)
        with self.assertRaisesRegex(ValueError, "Invalid release asset"):
            self.local_assets()
        (self.root / "extra.txt").touch()
        with self.assertRaisesRegex(ValueError, "Unexpected release asset list"):
            self.local_assets()
        self.assertEqual(self.gh.releases, [])


class SigningSecrets(unittest.TestCase):
    """The sign stage names every missing secret before it signs anything."""

    def run_script(self, script, args, env, text):
        with tempfile.TemporaryDirectory() as scratch:
            path = Path(scratch) / "platforms.json"
            path.write_text(text)
            return subprocess.run(
                [ROOT / "scripts" / script, *args], cwd=ROOT,
                env={"PATH": os.defpath, "HOME": scratch, "TERN_RELEASE_PLATFORMS": str(path), **env},
                capture_output=True, text=True, timeout=30,
            )

    def macos_table(self, until):
        loaded = json.loads(table())
        next(p for p in loaded["platforms"] if p["id"] == "macos")["signer"]["notarize-until"] = until
        return json.dumps(loaded)

    def test_macos_signing_names_the_missing_secrets(self):
        notary = ["MACOS_NOTARY_KEY", "MACOS_NOTARY_KEY_ID", "MACOS_NOTARY_ISSUER"]
        for until, env, missing, present in [
            ("2999-01-01", {}, ["MACOS_CERTIFICATE_P12", "MACOS_CERTIFICATE_PASSWORD", *notary], []),
            ("2999-01-01", {"MACOS_CERTIFICATE_P12": "x", "MACOS_CERTIFICATE_PASSWORD": "x"}, notary,
             ["MACOS_CERTIFICATE_P12"]),
            # After the table's date there is nothing to notarize, so no notary key.
            ("2000-01-01", {}, ["MACOS_CERTIFICATE_P12", "MACOS_CERTIFICATE_PASSWORD"], notary),
        ]:
            with self.subTest(until=until, env=env):
                result = self.run_script("sign-macos-release.sh", ["missing.app", VERSION, "out"], env,
                                         self.macos_table(until))
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn(f"missing {' '.join(missing)}.", result.stderr)
                self.assertIn("nothing was signed", result.stderr)
                for name in present:
                    self.assertNotIn(name, result.stderr)

    def test_macos_signing_needs_the_team_id_the_installer_pins(self):
        loaded = json.loads(self.macos_table("2999-01-01"))
        signer = next(p for p in loaded["platforms"] if p["id"] == "macos")["signer"]
        for team in [None, "", "4cpc6n38wa", "4CPC6N38W"]:
            with self.subTest(team=team):
                if team is None:
                    signer.pop("team-id", None)
                else:
                    signer["team-id"] = team
                result = self.run_script("sign-macos-release.sh", ["missing.app", VERSION, "out"], {},
                                         json.dumps(loaded))
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn("Could not read how to sign the macOS release", result.stderr)
                self.assertNotIn("missing MACOS_", result.stderr)

    def test_checksum_signing_needs_the_pinned_key_and_its_secret(self):
        with tempfile.TemporaryDirectory() as stage:
            result = self.run_script("sign-release-checksums.sh", [stage, "macos"], {}, table(""))
            self.assertEqual(result.returncode, 1)
            self.assertIn("Set release-key.fingerprint", result.stderr)
            result = self.run_script("sign-release-checksums.sh", [stage, "macos"], {}, table())
            self.assertEqual(result.returncode, 1)
            self.assertIn("missing RELEASE_SIGNING_PRIVATE_KEY", result.stderr)
            self.assertEqual(list(Path(stage).iterdir()), [])

    def test_checksum_signing_checks_the_stage_from_any_folder(self):
        with tempfile.TemporaryDirectory() as scratch:
            stage = Path(scratch) / "stage"
            stage.mkdir()
            (stage / "tern-macos-arm64.dmg").write_bytes(b"synthetic DMG")
            # The script runs from the repository, as the workflow runs it, so
            # a file is found in the stage only if it is checked there.
            env = {"RELEASE_SIGNING_PRIVATE_KEY": "not a key"}
            result = self.run_script("sign-release-checksums.sh", [stage, "macos"], env, table())
            self.assertEqual(result.returncode, 1)
            self.assertNotIn("not a regular file", result.stderr)
            self.assertEqual([path.name for path in stage.iterdir()], ["tern-macos-arm64.dmg"])
            (stage / "link").symlink_to(stage / "tern-macos-arm64.dmg")
            result = self.run_script("sign-release-checksums.sh", [stage, "macos"], env, table())
            self.assertIn("link is not a regular file", result.stderr)


@unittest.skipUnless(HAS_GPG, "requires GnuPG")
class SignedChecksums(unittest.TestCase):
    """sign-release-checksums.sh's output passes the draft's checks, and a wrong signature does not."""

    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory(prefix="tern-checksums-test-")
        cls.addClassCleanup(temp.cleanup)
        cls.root = Path(temp.name)
        keyring = cls.root / "keys"
        keyring.mkdir(mode=0o700)
        # GnuPG may live outside the system folders, as Homebrew installs it.
        gnupg = Path(shutil.which("gpg")).parent
        cls.env = {"HOME": str(cls.root), "PATH": f"{gnupg}{os.pathsep}{os.defpath}", "LC_ALL": "C"}
        cls.addClassCleanup(subprocess.run, ["gpgconf", "--homedir", str(keyring), "--kill", "all"],
                            capture_output=True, env=cls.env, timeout=10)
        cls.gpg = ["gpg", "--no-options", "--homedir", str(keyring), "--batch",
                   "--pinentry-mode", "loopback", "--passphrase", ""]
        cls.fingerprint = cls.make_key("Release Test")
        cls.run_gpg("--quick-add-key", cls.fingerprint, "ed25519", "sign", "1d")
        cls.other = cls.make_key("Wrong Test")
        cls.run_gpg("--quick-add-key", cls.other, "ed25519", "sign", "1d")
        cls.platforms = cls.root / "platforms.json"
        cls.platforms.write_text(table(cls.fingerprint))
        cls.release = {"assets": {"macos": MACOS_ASSETS},
                       "key": {"asset": "tern-release.asc", "fingerprint": cls.fingerprint}}

    @classmethod
    def run_gpg(cls, *args):
        return subprocess.run([*cls.gpg, *args], env=cls.env, capture_output=True, text=True,
                              check=True, timeout=30).stdout

    @classmethod
    def make_key(cls, name):
        cls.run_gpg("--quick-generate-key", f"{name} <test@example.invalid>", "ed25519", "cert", "1d")
        listing = cls.run_gpg("--with-colons", "--list-keys", name)
        return next(line.split(":")[9] for line in listing.splitlines() if line.startswith("fpr:"))

    def sign(self, stage, fingerprint, platform="macos"):
        key = self.run_gpg("--armor", "--export-secret-subkeys", fingerprint)
        return subprocess.run(
            [ROOT / "scripts/sign-release-checksums.sh", stage, platform],
            env={**self.env, "TERN_RELEASE_PLATFORMS": str(self.platforms), "RELEASE_SIGNING_PRIVATE_KEY": key},
            capture_output=True, text=True, timeout=30,
        )

    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="tern-checksums-stage-")
        self.addCleanup(temp.cleanup)
        self.stage = Path(temp.name) / "macos"
        self.stage.mkdir()
        for name, data in MACOS_FILES.items():
            (self.stage / name).write_bytes(data)

    def local_assets(self):
        return workflow_step("Publish the release")["local_assets"](self.stage, ["macos"], self.release)

    def test_all_three_signed_artifacts_stage_once_with_the_tested_package_digests(self):
        root = self.stage.parent
        macos = self.stage.rename(root / "macos-release")
        result = self.sign(macos, self.fingerprint)
        self.assertEqual(result.returncode, 0, result.stderr)
        packages = root / "packages"
        tested = {}
        for kind, name in [("deb", DEB), ("arch", ARCH)]:
            path = packages / kind / name
            path.parent.mkdir(parents=True)
            path.write_bytes(f"tested {kind}".encode())
            tested[name] = "sha256:" + hashlib.sha256(path.read_bytes()).hexdigest()
        for copy_name, name in LINUX_COPIES.items():
            tested[copy_name] = tested[name]
        key = self.run_gpg("--armor", "--export-secret-subkeys", self.fingerprint)
        result = subprocess.run(
            [ROOT / "scripts/sign-linux-release.sh", packages, root / "linux-release", VERSION],
            env={**self.env, "TERN_RELEASE_PLATFORMS": str(self.platforms), "RELEASE_SIGNING_PRIVATE_KEY": key},
            capture_output=True, text=True, timeout=30,
        )
        self.assertEqual(result.returncode, 0, result.stderr)

        windows = root / "windows-release"
        windows.mkdir()
        installer = windows / "tern-windows-x86_64.exe"
        installer.write_bytes(b"tested installer")
        script = ROOT / "scripts/install-windows.ps1"
        shutil.copyfile(script, windows / script.name)
        digest = hashlib.sha256(installer.read_bytes()).hexdigest()
        workflow_step("Verify the tested Windows files")["verify"](windows, digest, script)
        tested[installer.name] = "sha256:" + digest
        tested[script.name] = "sha256:" + hashlib.sha256(script.read_bytes()).hexdigest()
        result = self.sign(windows, self.fingerprint, "windows")
        self.assertEqual(result.returncode, 0, result.stderr)

        outputs = ReleaseSource.release_inputs("push", f"refs/tags/{TAG}", COMMIT, VERSION,
                                              READY_PLATFORMS, self.platforms.read_text())
        draft = workflow_step("Publish the release")
        files = draft["local_assets"](root, json.loads(outputs["platforms"]), json.loads(outputs["assets"]))
        gh = FakeGitHub()
        with patch("builtins.print"):
            draft["stage"](gh, TAG, COMMIT, files, True)
            gh.releases[0]["body"] = "Edited notes"
            draft["stage"](gh, TAG, COMMIT, files, True)
        self.assertEqual(len(gh.releases), 1)
        self.assertEqual(gh.releases[0]["body"], "Edited notes")
        self.assertEqual(gh.published, [TAG])
        self.assertCountEqual(gh.uploads, [*MACOS_ASSETS, *LINUX_ASSETS, *WINDOWS_ASSETS, "tern-release.asc"])
        self.assertEqual({a["name"]: a["digest"] for a in gh.assets if a["name"] in tested}, tested)

    def test_signed_checksums_pass_the_draft_checks(self):
        result = self.sign(self.stage, self.fingerprint)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(sorted(self.local_assets()), sorted([*MACOS_ASSETS, "tern-release.asc"]))
        listed = (self.stage / "SHA256SUMS-macos").read_text().split()[1::2]
        self.assertEqual(listed, sorted([*MACOS_FILES, "tern-release.asc"]))

    def test_a_key_other_than_the_pinned_one_is_refused(self):
        result = self.sign(self.stage, self.other)
        self.assertEqual(result.returncode, 1)
        self.assertIn("the one key the platform table pins", result.stderr)
        self.assertCountEqual([path.name for path in self.stage.iterdir()], MACOS_FILES)

    def test_a_bad_signature_is_refused(self):
        self.assertEqual(self.sign(self.stage, self.fingerprint).returncode, 0)
        sums = self.stage / "SHA256SUMS-macos"
        signature = self.stage / "SHA256SUMS-macos.sig"
        original = sums.read_bytes()
        # The list changed after it was signed.
        sums.write_bytes(original + b"\n")
        with self.assertRaisesRegex(ValueError, "not a valid signature"):
            self.local_assets()
        # A signature by another key over the same list.
        sums.write_bytes(original)
        signature.unlink()
        self.run_gpg("--local-user", self.other, "--detach-sign", "--output", str(signature), str(sums))
        with self.assertRaisesRegex(ValueError, "not a valid signature"):
            self.local_assets()


TODAY = "20261219"
HEAD = "c" * 40


class BumpVersion(unittest.TestCase):
    """scripts/bump-version.sh, run with a fixed day in Korea and a stand-in cargo on macOS and Linux alike."""

    def bump(self, current, today=TODAY):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            (root / "scripts").mkdir()
            for script in ("bump-version.sh", "cargo-path.sh"):
                shutil.copy(ROOT / "scripts" / script, root / "scripts" / script)
            manifest = root / "Cargo.toml"
            text = (f'[workspace]\nmembers = ["crates/*"]\n\n[workspace.package]\nversion = "{current}"\n'
                    'edition = "2024"\n\n[workspace.dependencies]\nserde = { version = "1.0.0" }\n')
            manifest.write_text(text)
            manifest.chmod(0o640)
            bin_dir = root / "bin"
            bin_dir.mkdir()
            calls = root / "cargo-calls"
            for name, body in [
                # The script must ask for the day in Korea.
                ("date", f'[[ "$TZ" == Asia/Seoul && "$1" == +%Y%m%d ]] || exit 3\necho {today}\n'),
                ("cargo", f'printf "%s\\n" "$*" >> "{calls}"\n'),
            ]:
                tool = bin_dir / name
                tool.write_text(f"#!/usr/bin/env bash\n{body}")
                tool.chmod(0o755)
            env = {**os.environ, "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}"}
            env.pop("CARGO", None)
            done = subprocess.run(["bash", str(root / "scripts/bump-version.sh")], env=env, capture_output=True,
                                  text=True, timeout=30)
            self.assertEqual(done.returncode, 0, done.stderr)
            after = manifest.read_text()
            self.assertEqual(after, text.replace(f'version = "{current}"', f'version = "{done.stdout.strip()}"'))
            self.assertEqual(manifest.stat().st_mode & 0o777, 0o640)
            self.assertEqual(sorted(p.name for p in root.iterdir()), ["Cargo.toml", "bin", "cargo-calls", "scripts"])
            self.assertEqual(calls.read_text(),
                             f"update --workspace --offline --manifest-path {manifest} --quiet\n")
            return done.stdout

    def test_first_release_of_the_day_is_zero(self):
        self.assertEqual(self.bump("0.0.0"), f"1.{TODAY}.0\n")

    def test_same_day_counts_up(self):
        self.assertEqual(self.bump(f"1.{TODAY}.0"), f"1.{TODAY}.1\n")
        self.assertEqual(self.bump(f"1.{TODAY}.9"), f"1.{TODAY}.10\n")

    def test_next_day_starts_again_at_zero(self):
        self.assertEqual(self.bump(f"1.{TODAY}.3", today="20261220"), "1.20261220.0\n")


class FakeMilestones:
    """Milestones and the open issues each holds, as the GitHub API returns and changes them."""

    def __init__(self, milestones, items=()):
        self.milestones = [dict(m) for m in milestones]
        self.items = {number: milestone for number, milestone in items}
        self.calls = []

    def find(self, number):
        return next(m for m in self.milestones if m["number"] == number)

    def list(self, endpoint):
        if endpoint == "milestones?state=all":
            return self.milestones
        milestone = int(endpoint.removeprefix("issues?milestone=").removesuffix("&state=open"))
        return [{"number": number} for number, held in self.items.items() if held == milestone]

    def api(self, endpoint, *args):
        fields = dict(arg.split("=", 1) for arg in args if "=" in arg)
        self.calls.append((endpoint, fields))
        if endpoint == "milestones":
            created = {"number": len(self.milestones) + 1, "state": "open", **fields}
            self.milestones.append(created)
            return created
        if endpoint.startswith("milestones/"):
            milestone = self.find(int(endpoint.removeprefix("milestones/")))
            milestone.update(fields)
            return milestone
        number = int(endpoint.removeprefix("issues/"))
        self.items[number] = int(fields["milestone"])
        return {"number": number}


class MilestoneRollover(unittest.TestCase):
    """After a release goes out, its milestone closes and what is left moves to the next Saturday's."""

    code = workflow_step("Roll the milestone over to the next release")

    def roll(self, gh, version="1.20261219.0"):
        with patch("builtins.print"):
            self.code["roll_over"](gh, version)

    def test_the_next_release_is_the_following_saturday(self):
        import datetime
        saturday = self.code["next_saturday"]
        self.assertEqual(saturday(datetime.date(2026, 12, 19)), datetime.date(2026, 12, 26))
        self.assertEqual(saturday(datetime.date(2026, 12, 18)), datetime.date(2026, 12, 19))
        self.assertEqual(saturday(datetime.date(2026, 12, 20)), datetime.date(2026, 12, 26))

    def test_open_items_move_to_a_new_milestone_and_the_old_one_closes(self):
        gh = FakeMilestones([{"number": 2, "title": "1.20261219.0", "state": "open"}], [(1140, 2), (1154, 2)])
        self.roll(gh)
        created = next(m for m in gh.milestones if m["title"] == "1.20261226.0")
        self.assertEqual(created["due_on"], "2026-12-26T00:00:00Z")
        self.assertEqual(gh.items, {1140: created["number"], 1154: created["number"]})
        self.assertEqual(gh.find(2)["state"], "closed")

    def test_an_existing_next_milestone_is_reused_or_reopened(self):
        for state in ("open", "closed"):
            with self.subTest(state=state):
                gh = FakeMilestones([{"number": 2, "title": "1.20261219.0", "state": "open"},
                                     {"number": 3, "title": "1.20261226.0", "state": state}], [(1140, 2)])
                self.roll(gh)
                self.assertEqual(len(gh.milestones), 2)
                self.assertEqual(gh.find(3)["state"], "open")
                self.assertEqual(gh.items, {1140: 3})

    def test_a_same_day_release_moves_what_was_added_since(self):
        gh = FakeMilestones([{"number": 2, "title": "1.20261219.0", "state": "closed"},
                             {"number": 3, "title": "1.20261226.0", "state": "open"}], [(1162, 2)])
        self.roll(gh, "1.20261219.1")
        self.assertEqual(gh.items, {1162: 3})
        self.assertNotIn(("milestones/2", {"state": "closed"}), gh.calls)

    def test_without_a_milestone_for_the_release_only_the_next_one_is_made(self):
        gh = FakeMilestones([])
        self.roll(gh)
        self.assertEqual([m["title"] for m in gh.milestones], ["1.20261226.0"])

    def test_an_unexpected_version_changes_nothing(self):
        gh = FakeMilestones([{"number": 2, "title": "1.20261219.0", "state": "open"}], [(1140, 2)])
        with self.assertRaisesRegex(ValueError, "Expected a version"):
            self.roll(gh, "2.0")
        self.assertEqual(gh.calls, [])

    def test_runs_only_after_the_release_is_published(self):
        job = job_lines(WORKFLOW, "milestone")
        self.assertIn("    needs: [validate, publish]", job)
        self.assertIn("    if: ${{ !cancelled() && needs.publish.result == 'success' }}", job)
        self.assertNotIn("      contents: write", job)


class CutRelease(unittest.TestCase):
    """release-cut.yml: when it refuses to start and what it opens."""

    check = workflow_step("Check that main has a release to cut", CUT_WORKFLOW)
    refusal = staticmethod(check["refusal"])
    code = workflow_step("Open the release pull request", CUT_WORKFLOW)
    release_names = staticmethod(code["release_names"])
    pull_body = staticmethod(code["pull_body"])
    Stop = code["Stop"]
    head = {"sha": HEAD, "title": "feat(app): something new (#1200)"}

    def test_main_with_new_work_and_no_release_open_can_cut(self):
        pulls = [{"number": 7, "title": "feat(app): next", "branch": "feat/next", "url": "u7"},
                 {"number": 8, "title": "chore(release): sign macOS releases", "branch": "chore/sign", "url": "u8"}]
        self.assertIsNone(self.refusal("refs/heads/main", self.head, pulls, {"v1.20261212.0": "d" * 40}))

    def test_refusals_say_why_and_what_to_do(self):
        for ref, head, pulls, tags, reason in [
            ("refs/heads/feat/x", self.head, [], {}, "only on main"),
            ("refs/heads/main", self.head,
             [{"number": 9, "title": "chore(release): 1.20261219.0", "branch": "chore/release-1.20261219.0",
               "url": "u9"}], {}, "#9 is already open"),
            ("refs/heads/main", self.head,
             [{"number": 10, "title": "Renamed", "branch": "chore/release-1.20261219.0", "url": "u10"}], {},
             "#10 is already open"),
            ("refs/heads/main", self.head, [], {"v1.20261212.0": HEAD}, "already released as v1.20261212.0"),
            ("refs/heads/main", {"sha": HEAD, "title": "chore(release): 1.20261219.0 (#1201)"}, [], {},
             "release commit for 1.20261219.0"),
        ]:
            with self.subTest(reason=reason):
                why = self.refusal(ref, head, pulls, tags)
                self.assertIsNotNone(why)
                self.assertIn(reason, why[0])
                self.assertTrue(why[1])

    def test_names_follow_the_version_and_its_milestone(self):
        self.assertEqual(self.release_names("1.20261219.0"),
                         ("chore/release-1.20261219.0", "chore(release): 1.20261219.0", "1.20261219.0"))
        # A same-day fix ships from the day's .0 milestone (CONTRIBUTING.md, "Issues").
        self.assertEqual(self.release_names("1.20261219.2")[2], "1.20261219.0")
        for version in ["0.0.0", "1.2026121.0", "1.20261219.01", "1.20261219.0 "]:
            with self.subTest(version=version), self.assertRaises(ValueError):
                self.release_names(version)

    def test_body_links_the_milestone_and_mentions_nobody(self):
        milestone = {"title": "1.20261219.0", "html_url": "https://example.invalid/milestone/3"}
        body = self.pull_body("1.20261219.0", milestone, "https://example.invalid/run")
        self.assertIn("[1.20261219.0](https://example.invalid/milestone/3)", body)
        self.assertIn("2026-12-19", body)
        self.assertIn("`v1.20261219.0`", body)
        self.assertNotIn("No milestone", body)
        self.assertIn("No milestone is named `1.20261219.0`", self.pull_body("1.20261219.1", None, "r"))
        self.assertNotIn("@", body)

    def cut(self, gh, version="1.20261219.0"):
        with tempfile.TemporaryDirectory() as scratch, patch("subprocess.run") as run:
            cwd = os.getcwd()
            os.chdir(scratch)
            try:
                Path("Cargo.toml").write_text('version = "1.20261219.0"\n')
                Path("Cargo.lock").write_text("lock\n")
                url = self.code["cut"](gh, version, HEAD, "https://example.invalid/run")
            finally:
                os.chdir(cwd)
            return url, [call.args[0] for call in run.call_args_list]

    def test_cut_branches_commits_opens_and_queues_in_that_order(self):
        gh = FakeCutGitHub()
        url, commands = self.cut(gh)
        self.assertEqual(url, "https://example.invalid/pull/12")
        self.assertEqual([call[0] for call in gh.writes], ["ref", "commit", "pull"])
        ref, commit, pull = (call[1] for call in gh.writes)
        self.assertEqual(ref, {"ref": "refs/heads/chore/release-1.20261219.0", "sha": HEAD})
        change = commit["variables"]["input"]
        self.assertEqual(change["expectedHeadOid"], HEAD)
        self.assertEqual(change["message"]["headline"], "chore(release): 1.20261219.0")
        self.assertEqual([f["path"] for f in change["fileChanges"]["additions"]], ["Cargo.toml", "Cargo.lock"])
        self.assertEqual(pull["title"], "chore(release): 1.20261219.0")
        self.assertEqual((pull["head"], pull["base"]), ("chore/release-1.20261219.0", "main"))
        self.assertIn("(https://example.invalid/milestone/3)", pull["body"])
        self.assertEqual(commands, [["gh", "pr", "merge", "12", "--repo", "example/stand-ins", "--auto", "--squash"]])

    def test_existing_tag_or_branch_stops_before_anything_is_created(self):
        for existing, reason in [("tags/v1.20261219.0", "tag v1.20261219.0 already exists"),
                                 ("heads/chore/release-1.20261219.0", "branch chore/release-1.20261219.0 already")]:
            gh = FakeCutGitHub(existing={existing})
            with self.subTest(existing=existing), self.assertRaises(self.Stop) as stop:
                self.cut(gh)
            self.assertIn(reason, stop.exception.reason)
            self.assertEqual(gh.writes, [])

    def test_a_failed_stage_says_what_it_left_and_what_to_do(self):
        for failing, left, next_step in [
            ("ref", "Nothing was created", "Run **Release: Cut** again"),
            ("commit", "exists without the version commit", "Delete `chore/release-1.20261219.0`"),
            ("pull", "holds the version commit", "by hand"),
        ]:
            gh = FakeCutGitHub(failing=failing)
            with self.subTest(failing=failing), self.assertRaises(self.Stop) as stop:
                self.cut(gh)
            self.assertIn(left, stop.exception.reason)
            self.assertIn(next_step, stop.exception.next_step)


class FakeCutGitHub:
    repo = "example/stand-ins"

    def __init__(self, existing=(), failing=None):
        self.existing = set(existing)
        self.failing = failing
        self.writes = []

    def api(self, endpoint, *args, body=None, missing=False):
        ref = endpoint.removeprefix(f"repos/{self.repo}/git/ref/")
        if ref != endpoint:
            assert missing
            return {"object": {"sha": "e" * 40}} if ref in self.existing else None
        if endpoint.startswith(f"repos/{self.repo}/milestones"):
            return [[{"title": "1.20261212.0", "html_url": "https://example.invalid/milestone/2"},
                     {"title": "1.20261219.0", "html_url": "https://example.invalid/milestone/3"}]]
        kind = {f"repos/{self.repo}/git/refs": "ref", "graphql": "commit", f"repos/{self.repo}/pulls": "pull"}[endpoint]
        if kind == self.failing:
            raise RuntimeError(f"HTTP 422 for {kind}")
        self.writes.append((kind, body))
        if kind == "commit":
            return {"data": {"createCommitOnBranch": {"commit": {"oid": "f" * 40}}}}
        if kind == "pull":
            return {"number": 12, "html_url": "https://example.invalid/pull/12"}
        return {}


class TagRelease(unittest.TestCase):
    """release-tag.yml: which pushes create a tag, and when the tag is refused."""

    find = workflow_step("Find a release commit in the push", TAG_WORKFLOW)
    release_version = staticmethod(find["release_version"])
    check_release = staticmethod(find["check_release"])
    code = workflow_step("Create the release tag", TAG_WORKFLOW)
    tag_action = staticmethod(code["tag_action"])
    tag_release = staticmethod(code["tag_release"])

    def manifest(self, version):
        return f'[workspace.package]\nversion = "{version}"\n'

    def test_only_a_release_title_names_a_version(self):
        for message, version in [
            ("chore(release): 1.20261219.0 (#1201)", "1.20261219.0"),
            ("chore(release): 1.20261219.1 (#1202)\n\n* chore(release): 1.20261219.9", "1.20261219.1"),
            ("chore(release): 1.20261219.0", "1.20261219.0"),
            ("chore(release): 1.20261219.0 and more (#1)", None),
            ("chore(release): sign macOS releases (#1139)", None),
            ("feat(app): chore(release): 1.20261219.0", None),
            ("chore(release): 1.20261219.01 (#3)", None),
            ("", None),
        ]:
            with self.subTest(message=message):
                self.assertEqual(self.release_version(message), version)

    def test_a_release_commit_sets_that_version_in_one_squashed_commit(self):
        version = "1.20261219.0"
        self.assertIsNone(self.check_release(version, ["p" * 40], self.manifest(version), self.manifest("0.0.0")))
        for parents, manifest, parent, reason in [
            (["p" * 40, "q" * 40], self.manifest(version), self.manifest("0.0.0"), "2 parents"),
            (["p" * 40], self.manifest("1.20261219.1"), self.manifest("0.0.0"), "not 1.20261219.0"),
            (["p" * 40], self.manifest(version), self.manifest(version), "does not change the version"),
            (["p" * 40], "[workspace]\n", self.manifest("0.0.0"), "None"),
        ]:
            with self.subTest(reason=reason):
                self.assertIn(reason, self.check_release(version, parents, manifest, parent))

    def test_tag_is_created_once_and_never_moved(self):
        tag = "v1.20261219.0"
        self.assertEqual(self.tag_action(tag, HEAD, None)[0], "create")
        self.assertEqual(self.tag_action(tag, HEAD, HEAD)[0], "done")
        action, message = self.tag_action(tag, HEAD, "d" * 40)
        self.assertEqual(action, "refuse")
        self.assertIn("already exists", message)
        self.assertEqual(self.tag_action("v1.20261219", HEAD, None)[0], "refuse")
        self.assertEqual(self.tag_action(tag, "main", None)[0], "refuse")

    def test_creates_an_annotated_tag_on_the_release_commit(self):
        gh = FakeTagGitHub()
        action, _ = self.tag_release(gh, "1.20261219.0", HEAD)
        self.assertEqual(action, "created")
        self.assertEqual(gh.created_tag, {"tag": "v1.20261219.0", "message": "tern 1.20261219.0",
                                          "object": HEAD, "type": "commit"})
        self.assertEqual(gh.refs["v1.20261219.0"], "t" * 40)
        self.assertEqual(self.tag_release(gh, "1.20261219.0", HEAD)[0], "done")

    def test_refuses_a_commit_off_main_or_a_tag_elsewhere(self):
        gh = FakeTagGitHub(on_main="diverged")
        self.assertEqual(self.tag_release(gh, "1.20261219.0", HEAD), ("refuse", f"{HEAD[:12]} is no longer on main."))
        gh = FakeTagGitHub(refs={"v1.20261219.0": "d" * 40})
        self.assertEqual(self.tag_release(gh, "1.20261219.0", HEAD)[0], "refuse")
        self.assertIsNone(gh.created_tag)

    def test_a_tag_created_at_the_same_moment_is_read_back(self):
        gh = FakeTagGitHub(race=HEAD)
        self.assertEqual(self.tag_release(gh, "1.20261219.0", HEAD)[0], "done")
        gh = FakeTagGitHub(race="d" * 40)
        self.assertEqual(self.tag_release(gh, "1.20261219.0", HEAD)[0], "refuse")


class FakeTagGitHub:
    repo = "example/stand-ins"

    def __init__(self, refs=None, on_main="ahead", race=None):
        self.refs = dict(refs or {})
        self.on_main = on_main
        self.race = race
        self.created_tag = None

    def tagged_commit(self, tag):
        target = self.refs.get(tag)
        return HEAD if target == "t" * 40 else target

    def api(self, endpoint, *args, body=None, missing=False):
        if endpoint == f"repos/{self.repo}/compare/{HEAD}...main":
            return {"status": self.on_main}
        if endpoint == f"repos/{self.repo}/git/tags":
            self.created_tag = body
            return {"sha": "t" * 40}
        if endpoint == f"repos/{self.repo}/git/refs":
            tag = body["ref"].removeprefix("refs/tags/")
            if self.race:
                self.refs[tag] = self.race
                raise RuntimeError("Reference already exists (HTTP 422)")
            self.refs[tag] = body["sha"]
            return {}
        raise AssertionError(endpoint)


if __name__ == "__main__":
    unittest.main()
