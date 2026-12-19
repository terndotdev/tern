"""Exercise the release workflow's inline code without credentials or GitHub."""

import hashlib
import json
import os
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest.mock import patch


WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/release.yml"
VERSION = "1.20261212.0"
TAG = f"v{VERSION}"
COMMIT = "a" * 40


def workflow_step(name):
    step = WORKFLOW.read_text().split(f"      - name: {name}\n", 1)[1]
    lines = []
    for line in step.split("        run: |\n", 1)[1].splitlines():
        if line and not line.startswith("          "):
            break
        lines.append(line)
    code = compile(textwrap.dedent("\n".join(lines)), str(WORKFLOW), "exec")
    namespace = {"__name__": "release_test"}
    exec(code, namespace)
    return namespace


class ReleaseSource(unittest.TestCase):
    release_inputs = staticmethod(workflow_step("Validate release source")["release_inputs"])

    def test_matching_tag_releases_the_ready_platforms(self):
        for ready, expected in [("", []), ("macos", ["macos"]), ("macos linux", ["macos", "linux"])]:
            with self.subTest(ready=ready):
                outputs = self.release_inputs("push", f"refs/tags/{TAG}", COMMIT, VERSION, ready)
                self.assertEqual(outputs["ref"], COMMIT)
                self.assertEqual(outputs["tag"], TAG)
                self.assertEqual(json.loads(outputs["platforms"]), expected)

    def test_unknown_or_repeated_platforms_are_refused(self):
        for ready in ["windows", "macos macos"]:
            with self.subTest(ready=ready), self.assertRaises(ValueError):
                self.release_inputs("push", f"refs/tags/{TAG}", COMMIT, VERSION, ready)

    def test_dispatch_is_smoke_only_even_with_ready_platforms(self):
        outputs = self.release_inputs("workflow_dispatch", "refs/heads/main", COMMIT, "0.0.0",
                                      "macos linux")
        self.assertEqual(outputs["ref"], COMMIT)
        self.assertEqual(outputs["version"], "0.0.0")
        self.assertEqual(outputs["tag"], "")
        self.assertEqual(json.loads(outputs["platforms"]), [])

    def test_linux_smoke_only_receives_validated_inputs_without_secrets(self):
        workflow = WORKFLOW.read_text()
        job = []
        for line in workflow.split("\n  linux-smoke:\n", 1)[1].splitlines():
            if line and not line.startswith("    "):
                break
            if line.strip():
                job.append(line)
        self.assertCountEqual(job, [
            "    needs: validate",
            "    if: github.event_name == 'workflow_dispatch'",
            "    uses: ./.github/workflows/release-linux.yml",
            "    with:",
            "      ref: ${{ needs.validate.outputs.ref }}",
            "      version: ${{ needs.validate.outputs.version }}",
            "      upload-artifacts: false",
        ])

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
                    self.release_inputs(event, ref, commit, version, "linux")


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

    def test_passing_bundle_job_hands_over_its_artifact_id(self):
        jobs = {"release-macos": {"result": "success", "outputs": {"artifact-id": "123"}}}
        self.assertEqual(self.require(["macos"], jobs), "macos=123\n")

    def test_failed_or_smoke_only_bundle_job_stages_nothing(self):
        for job in [
            {"result": "failure", "outputs": {}},
            {"result": "failure", "outputs": {"artifact-id": "123"}},
            {"result": "cancelled", "outputs": {}},
            {"result": "success", "outputs": {"artifact-id": ""}},
            {"result": "success", "outputs": {"artifact-id": "0"}},
        ]:
            with self.subTest(job=job), self.assertRaisesRegex(ValueError, "No tested macos artifact"):
                self.require(["macos"], {"release-macos": job})
        with self.assertRaisesRegex(ValueError, "No tested macos artifact"):
            self.require(["macos"], {})


class FakeGitHub:
    repo = "repos/example/stand-ins"

    def __init__(self):
        self.releases = []
        self.assets = []
        self.uploads = []
        self.tag_commit = COMMIT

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
            assert not self.releases and "draft=true" in args and "prerelease=true" in args
            release = {"id": 1, "tag_name": TAG, "draft": True, "prerelease": True, "body": ""}
            self.releases.append(release)
            return release
        if endpoint == f"{self.repo}/releases/1":
            return self.releases[0]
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


class DraftRelease(unittest.TestCase):
    code = workflow_step("Stage a draft release")
    local_assets = staticmethod(code["local_assets"])
    stage = staticmethod(code["stage"])

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.macos = self.root / "macos"
        self.macos.mkdir()
        self.dmg = self.macos / "tern-macos-arm64.dmg"
        self.dmg.write_bytes(b"synthetic DMG")
        self.gh = FakeGitHub()

    def stage_macos(self):
        with patch("builtins.print"):
            self.stage(self.gh, TAG, COMMIT, self.local_assets(self.root, ["macos"], VERSION))

    def test_retry_keeps_notes_and_unrelated_assets_and_skips_matching_content(self):
        self.stage_macos()
        draft = self.gh.releases[0]
        draft["body"] = "Maintainer notes"
        self.gh.assets.append({"name": "manual-notes.txt"})

        self.stage_macos()

        self.assertEqual(self.gh.releases, [draft])
        self.assertTrue(draft["prerelease"])
        self.assertEqual(draft["body"], "Maintainer notes")
        self.assertEqual(self.gh.uploads, [self.dmg.name])
        self.assertEqual([asset["name"] for asset in self.gh.assets], [self.dmg.name, "manual-notes.txt"])

    def test_published_release_and_changed_tag_are_refused_before_upload(self):
        self.stage_macos()
        self.gh.releases[0]["draft"] = False
        with self.assertRaisesRegex(ValueError, "must still be a draft"):
            self.stage_macos()
        self.gh.tag_commit = "b" * 40
        with self.assertRaisesRegex(ValueError, "no longer points to the tested commit"):
            self.stage_macos()
        self.assertEqual(self.gh.uploads, [self.dmg.name])

    def test_conflict_and_incomplete_asset_stop_retry(self):
        self.stage_macos()
        self.gh.assets[0]["state"] = "starter"
        with self.assertRaisesRegex(ValueError, "Conflicting release asset"):
            self.stage_macos()
        self.gh.assets[0]["state"] = "uploaded"
        self.dmg.write_bytes(b"different DMG")
        with self.assertRaisesRegex(ValueError, "Conflicting release asset"):
            self.stage_macos()
        self.assertEqual(self.gh.uploads, [self.dmg.name])

    def test_missing_extra_empty_and_symlink_assets_are_refused(self):
        self.dmg.unlink()
        with self.assertRaisesRegex(ValueError, "Unexpected release asset list"):
            self.stage_macos()
        self.dmg.touch()
        with self.assertRaisesRegex(ValueError, "Invalid release asset"):
            self.stage_macos()
        self.dmg.unlink()
        unrelated = self.root / "unrelated"
        unrelated.write_bytes(b"outside artifact")
        self.dmg.symlink_to(unrelated)
        with self.assertRaisesRegex(ValueError, "Invalid release asset"):
            self.stage_macos()
        (self.macos / "extra.txt").touch()
        with self.assertRaisesRegex(ValueError, "Unexpected release asset list"):
            self.stage_macos()
        self.assertEqual(self.gh.releases, [])


if __name__ == "__main__":
    unittest.main()
