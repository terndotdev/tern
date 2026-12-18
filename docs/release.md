# Releases

How tern ships: the branch model, the steps of a release, and how the macOS app is signed before and after the Apple Developer Program membership ends in March 2027. [CI](ci.md#release-workflow) says what `release.yml` checks on each run; this page is the process around it. Linux packages and how people verify them are in [Linux preview packages](linux-release.md).

## Branches and tags

- tern releases from `main`. There are no release or hotfix branches: the merge queue tests every commit before it lands on `main` ([CI](ci.md#the-merge-queue)), `release.yml` refuses a tag whose commit is not on `main`, and the `branch names` ruleset does not allow a `release/**` branch ([Repository](repository.md#rulesets)).
- A release is the tag `v1.YYYYMMDD.N` on the commit that set that version ([Versions and releases](../CLAUDE.md#versions-and-releases)).
- A fix after a release ships from `main`: the same day as the next `N`, otherwise in the next Saturday's release. Work on `main` that must not reach people yet stays behind an opt-in ([Git](git.md#size)), so a fix never needs a branch that leaves it out.
- Between releases, builds from `main` carry the last release's version. They are not releases.
- A release tag is never moved or deleted once pushed. A release that went wrong is followed by a new one with the next `N`.

## Cutting a release

Releases go out on Saturdays in Korea (KST).

1. Open the milestone `1.YYYYMMDD.0`. Move what has not merged to the next Saturday's milestone.
2. On the release day, run `./scripts/bump-version.sh` on a `chore/release-1.YYYYMMDD.N` branch. It dates the version with today in KST, so a bump made the day before names the wrong day. Open `chore(release): 1.YYYYMMDD.N` and merge it through the queue like any other pull request.
3. Tag the commit the queue squashed for that pull request and push the tag:

   ```sh
   git fetch origin
   git tag -a v1.YYYYMMDD.N <squashed commit> -m "tern 1.YYYYMMDD.N"
   git push origin v1.YYYYMMDD.N
   ```

4. `release.yml` validates the tag, builds and tests each enabled platform, and stages a prerelease draft ([CI](ci.md#release-workflow)). Once macOS signing is in place, approve the `release` environment when the run asks for it ([Signing in CI](#signing-in-ci)).
5. Review the draft's files and notes, then publish it as [CI](ci.md#release-workflow) describes. Close the milestone.

A same-day fix merges first, then repeats steps 2 to 5: the script counts `N` up when the version already has today's date.

## macOS signing

The Apple Developer Program membership ends in March 2027 and will not be renewed. Until then releases are notarized; after it, they are still signed but no longer notarized.

Gatekeeper checks an app only when it carries the quarantine attribute, which browsers put on what they download. `curl` and an app's own downloads do not set it, so a signed app that arrived that way opens without notarization.

tern relies on permissions macOS remembers by the app's signature: the Keychain items that hold connection tokens (`crates/connections`), Screen Recording and input control (`crates/devices-view/src/mac_app.rs`) and Automation for `osascript` (`crates/conversation-view/src/desktop.rs`). An ad hoc signature changes with every build, so each update would ask for all of them again. Releases are therefore signed with one Developer ID Application certificate for its whole five-year life, after notarization ends too.

| | Until March 2027 | From March 2027 |
| --- | --- | --- |
| Signature | Developer ID, hardened runtime, secure timestamp | The same |
| Notarization | Notarized and stapled | None |
| New installs | `tern-macos-arm64.dmg` from GitHub Releases, or the `curl` installer | The `curl` installer only. A browser download is blocked by Gatekeeper, so releases stop shipping the DMG and the README points to `curl` |
| Updates | The in-app updater (#420) | The in-app updater |

### Before March 2027

- **Hardened runtime.** Notarization requires it. Sign with `--options runtime` while still signing ad hoc, and check that the server, the Claude adapter, the browser preview, the devices view and `osascript` still work. Add only the entitlements a failure shows it needs, such as `com.apple.security.automation.apple-events`.
- **The certificate.** Create the Developer ID Application certificate, export it with its private key as a `.p12`, and keep it and its password outside GitHub as well as in the `release` environment. No certificate can be created once the membership ends.
- **The updater.** People who install from the last notarized DMG reach later releases only through the in-app updater, so it ships in notarized releases. Aim to merge #420 by mid-February 2027, so several notarized releases carry it.
- **Apple's terms.** Check what Apple's terms then say about signing with a Developer ID certificate after the membership ends.

### When the certificate expires

Five years after it was created, new builds need a new certificate, and so a membership again. People then grant the permissions above once more. Apple can also start to require notarization for apps without the quarantine attribute; that too would need a membership again.

## Signing in CI

Releases are signed in GitHub Actions, never on a maintainer's Mac, so every release is built and signed the same way.

- The certificate (a base64 `.p12` and its password) and, until March 2027, the App Store Connect API key for `notarytool` are secrets of a `release` environment. The environment accepts only `v*` tags and needs a maintainer's approval, so a pull request, a branch or a manual run never reads them.
- As in `release-linux.yml`, the job that builds and tests the bundle runs with `contents: read` and no secrets. A separate job in the `release` environment signs the tested bundle in a temporary keychain it deletes afterwards, nested code first, notarizes and staples it until March 2027, builds the release assets and returns their artifact ID to the `draft` job.
- Pull requests, the merge queue and manual runs keep signing ad hoc, as they do now.
- A tag ruleset blocks updating and deleting `v*` tags, so a tag stays on the commit that was tested and signed.

## Where things stand

On 2026-12-18:

- No release has been tagged yet. The workspace version is `0.0.0`.
- Tag runs smoke-test the macOS bundle, pack and check `tern-macos-arm64.dmg`, and stage it on a prerelease draft: `READY_PLATFORMS` is `macos` ([CI](ci.md#release-workflow)). Until the signing job exists, the image holds the ad hoc signed bundle, not notarized, and the README says what people see on first launch ([macOS에 설치하기](../README.md#macos에-설치하기)).
- Tag runs do not build Linux packages (#729, #664).
- The `curl` installer and in-app updater are #420.
- The hardened runtime, the `release` environment, the signing job and the tag ruleset do not exist yet. A change to a ruleset or an environment updates [Repository](repository.md) in the same pull request.
