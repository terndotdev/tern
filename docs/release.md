# Releases

How tern ships: the branch model, the steps of a release, and how the macOS app is signed before and after the Apple Developer Program membership ends in March 2027. [CI](ci.md#release-workflow) says what `release.yml` checks on each run; this page is the process around it. How people install each platform's files is in [Installing tern](install.en.md), and how they verify the Linux packages in [Linux packages](linux-release.md).

## Branches and tags

- tern releases from `main`. There are no release or hotfix branches: the merge queue tests every commit before it lands on `main` ([CI](ci.md#the-merge-queue)), `release.yml` refuses a tag whose commit is not on `main`, and the `branch names` ruleset does not allow a `release/**` branch ([Repository](repository.md#rulesets)).
- A release is the tag `v1.YYYYMMDD.N` on the commit that set that version ([Versions and releases](../CLAUDE.md#versions-and-releases)).
- A fix after a release ships from `main`: the same day as the next `N`, otherwise in the next Saturday's release. Work on `main` that must not reach people yet stays behind an opt-in ([Git](git.md#size)), so a fix never needs a branch that leaves it out.
- Between releases, builds from `main` carry the last release's version. They are not releases.
- A release tag is never moved or deleted once pushed: the `release tags` ruleset blocks both, for admins too, and only a repository admin and the release app can create one ([Repository](repository.md#rulesets)). A release that went wrong is followed by a new one with the next `N`.

## Cutting a release

Releases go out on Saturdays in Korea (KST). A release takes one button and the `release` environment's approval; the workflows do the rest ([CI](ci.md#release-cut-and-release-tag)).

1. Open the milestone `1.YYYYMMDD.0` and check what it still holds. Nothing has to move by hand: the workflow moves it after the release (step 5).
2. On the release day, run **Release: Cut** from Actions with `main` selected. It dates the version with today in KST, so a run the day before names the wrong day. It opens `chore(release): 1.YYYYMMDD.N` from `chore/release-1.YYYYMMDD.N` with auto-merge on, and the merge queue merges it once `check` and `codex-review` pass. The pull request needs no approving review: `main` requires none, and GitHub's extra approval for unattributed pull requests applies only to Copilot's and only where an approval is required. Neither needs anything from you: a pull request that changes only the version runs no CI job, and `codex-review` passes without a review ([CI](ci.md#codex-review-status)).
3. When the queue lands it, **Release: Tag** creates the annotated tag `v1.YYYYMMDD.N` ("tern 1.YYYYMMDD.N") on the commit the queue squashed. The tag starts `release.yml`.
4. `release.yml` validates the tag and builds and tests each enabled platform. That ends with installing the package and using tern as a person does, in the same ten steps on each ([The installed app scenario](ci.md#the-installed-app-scenario)). A platform that fails stops the release for all: fix it on `main` and cut the next `N`. One that got no runner [starts again by itself](#when-github-has-no-runner). Approve the `release` environment when the run asks for it, so each platform's `release-<id>` job can sign ([Signing in CI](#signing-in-ci)).
5. Once all enabled platforms are signed, the workflow publishes the release as the latest one ([CI](ci.md#release-workflow)). Its `milestone` job then closes `1.YYYYMMDD.0` and moves the issues and pull requests still open in it to the next Saturday's milestone, which it creates, or reopens, when needed.

A same-day fix merges first, then repeats steps 2 to 5: `scripts/bump-version.sh` counts `N` up when the version already has today's date.

### A security fix in the tailnet helper

Every package holds `tern-tailnet`, which has Tailscale's client in it and is to face the network ([Remote access](remote-access.md#the-helper)). A person cannot update it without tern. So a security fix in Tailscale's client, in another module of `tailnet/go.mod` or in Go ships the same day, and does not wait for Saturday:

1. Dependabot opens a pull request for a module with a known weakness, without waiting for its monthly run. For a fix it does not know of, such as one Tailscale announces in its [security bulletins](https://tailscale.com/security-bulletins), or a new version of Go, change `tailnet/go.mod` by hand and run `scripts/check-tailnet.sh`.
2. Besides `check`, wait for **CI: Installed app**, which runs the helper from the package on all three systems. It is not required, but it alone shows that the new version still opens no port on macOS and Windows.
3. Merge it, then run **Release: Cut** and go on as for any [same-day fix](#cutting-a-release).

**Release: Cut** refuses to start, and its run summary says what to do, when:

- it runs on a branch other than `main`;
- a release pull request, titled `chore(release): 1.YYYYMMDD.N` or from a `chore/release-1.*` branch, is already open: let it merge, or close it and delete its branch;
- `main`'s head already carries a `v*` tag, so nothing new would ship;
- `main`'s head is a release commit **Release: Tag** has not tagged yet: wait for that run, or read its summary.

A run that stops later names the step in its summary, what it left behind, such as a branch with no pull request, and what to do next.

### When GitHub has no runner

A build, and the signing on macOS, start again by themselves when GitHub had no runner for them, three tries in all ([CI](ci.md#release-workflow)). The run's summary says so.

- **A signing try asks for an approval again.** Every job in the `release` environment has one of its own, so when `release-macos` got no runner after you approved it, approve `release-macos-try-2` as well. Nothing was signed in between.
- **The run is marked as failed although the release is out.** That mark stays once a try got no runner. When `publish` and `milestone` succeeded, there is nothing left to do. Do not start the failed jobs again.
- **All three tries got no runner.** The run fails, its summary says that GitHub had no runner, and nothing is published. Once it has ended, which includes the approvals of the other platforms, run `gh run rerun <run> --failed`. It starts over from the first try and keeps what the other platforms built and signed. GitHub keeps the tested macOS app for a day. If the signing is started again after that, it finds no app: start the build that made it again instead, with `gh run rerun <run> --job <ID>`, and what depends on it follows.
- **A later job failed in a run that had a try without a runner.** Start that job alone with `gh run rerun <run> --job <ID>`, whose ID `gh run view <run>` lists. `--failed` would start the lost try again too, and so build and sign the platform once more. After `publish` has uploaded files, the new ones differ from them and it stops.

`release-linux` and `release-windows` have one try. If GitHub had no runner for one of them, start it again the same way once the run has ended.

### By hand

When the release app is unavailable, a run stops at "Create the release app's token". Do its steps by hand, then go on from step 4:

1. On the release day, run `./scripts/bump-version.sh` on a `chore/release-1.YYYYMMDD.N` branch from `main`. Open `chore(release): 1.YYYYMMDD.N` and merge it through the queue like any other pull request.
2. Tag the commit the queue squashed for that pull request and push the tag. Only a repository admin can ([Repository](repository.md#rulesets)).

   ```sh
   git fetch origin
   git tag -a v1.YYYYMMDD.N <squashed commit> -m "tern 1.YYYYMMDD.N"
   git push origin v1.YYYYMMDD.N
   ```

**Release: Tag** also runs for a pull request opened by hand. When it stops at the app's token, tag by hand as above.

## macOS signing

The Apple Developer Program membership ends in March 2027 and will not be renewed. Until then releases are notarized; after it, they are still signed but no longer notarized.

Gatekeeper checks an app only when it carries the quarantine attribute, which browsers put on what they download. `curl` and an app's own downloads do not set it, so a signed app that arrived that way opens without notarization.

tern relies on permissions macOS remembers by the app's signature: the Keychain items that hold connection tokens (`crates/connections`), Screen Recording and input control (`crates/devices-view/src/mac_app.rs`) and Automation for `osascript` (`crates/conversation-view/src/desktop.rs`). An ad hoc signature changes with every build, so each update would ask for all of them again. Releases are therefore signed with one Developer ID Application certificate for its whole five-year life, after notarization ends too.

| | Until March 2027 | From March 2027 |
| --- | --- | --- |
| Signature | Developer ID, hardened runtime, secure timestamp | The same |
| Notarization | Notarized and stapled | None |
| New installs | `tern-macos-arm64.dmg` from GitHub Releases, or the `curl` installer | The `curl` installer only. A browser download is blocked by Gatekeeper, so releases stop shipping the DMG, and the README and the [installation guide](install.en.md#macos) point to `curl` |
| Updates | The in-app updater (#420) | The in-app updater |

### Before March 2027

- **Hardened runtime.** Notarization requires it. Every build is signed with `--options runtime`, ad hoc outside a release tag, with the app's camera and audio input entitlements ([Signing in CI](#signing-in-ci)). Add an entitlement to `scripts/tern.entitlements` only when a failure shows the need.
- **The certificate.** Create the Developer ID Application certificate, export it with its private key as a `.p12`, and keep it and its password outside GitHub as well as in the `release` environment. No certificate can be created once the membership ends.
- **The updater.** People who install from the last notarized DMG reach later releases only through the in-app updater, so it ships in notarized releases. Aim to merge #420 by mid-February 2027, so several notarized releases carry it.
- **Apple's terms.** Check what Apple's terms then say about signing with a Developer ID certificate after the membership ends.

### When the certificate expires

Five years after it was created, new builds need a new certificate, and so a membership again. People then grant the permissions above once more. Apple can also start to require notarization for apps without the quarantine attribute; that too would need a membership again.

## Platform contract

Each platform needs a table entry, a reusable build workflow and a pair of jobs in `release.yml`.

1. **One platform table.** `.github/release-platforms.json` lists each platform once:
   - `id`: `macos`, `linux`, `windows`.
   - `producer`: the reusable workflow, `release-<id>.yml`.
   - `assets`: the exact file names the platform ships, with `{version}` where the version appears.
   - `signer`: what the sign stage needs that is not secret. For macOS: the name the certificate starts with (`Developer ID Application: `), the root its chain ends at (`Apple Root CA`), `notarize-until`, the day notarization stops (`2027-03-01`), and `team-id`, the certificate's Team ID (`4CPC6N38WA`), which the `curl` installer and the in-app updater pin.

   Beside the platforms, `release-key` names the OpenPGP release key's public file (`tern-release.asc`) and pins its primary fingerprint, 40 capital hex digits. It pins `B79637B70295E3DE97E0E815729C56339AF5D111`, an ed25519 key that only signs, created on 2026-12-19. A table whose fingerprint is empty makes `validate` refuse a release tag.

   `validate` checks `READY_PLATFORMS` against the table: an unknown or repeated platform, a platform whose assets lack `SHA256SUMS-<id>` and its `.sig`, a file name two platforms or the release key share, a producer that is not `release-<id>.yml` or does not exist, and a missing fingerprint are each refused. It hands the `publish` job each ready platform's file names at the release's version. GitHub needs literal `uses:` and `needs:` entries. For each platform, add `build-<id>` and `release-<id>` in `release.yml` and include the signer in the publish job's dependencies and success condition.
2. **One producer interface.** Each `build-<id>` calls `release-<id>.yml` with `ref`, `version` and `upload-artifacts` and no secrets. The call also grants `actions: read` and `checks: read`, which only the workflow's job that asks why a try had no result takes. On a release tag the workflow returns `handoff-id` and the digests of the tested files, from the try that got a runner. The signing job runs directly in `release.yml` because a rehearsal found that the called workflow could not read the environment secrets. It returns `artifact-id`, the ID of the signed `<id>-release` artifact. On macOS it has [three tries](#when-github-has-no-runner), of which `publish` takes the one that succeeded.
3. **The same stages, in this order.**
   1. `build`: builds once from `ref`, with `contents: read` and no secrets.
   2. `test`: tests the product as a person gets it: the platform's own checks, such as the disk image on macOS or the package owners on Linux, and then [the installed app scenario](ci.md#the-installed-app-scenario), whose steps are the same on every platform. A manual run stops here and uploads nothing but the logs when the scenario fails. Each producer builds and tests on one runner.
   3. `release-<id>`: runs on a release tag only, in the `release` environment. It signs the tested bytes without rebuilding them, verifies its own output, writes the checksums and uploads `<id>-release`.
4. **The same asset shape.** Each `<id>-release` artifact holds:
   - The packages, named `tern-<id>-<arch>.<ext>`, unless a package manager requires its own name, such as `.deb` and `.pkg.tar.zst`. Linux ships each package under that name and, as a copy, under `tern-linux-<arch>.<ext>`, so every platform has an installer whose name stays the same for the README's `releases/latest/download` links ([Linux packages](linux-release.md)).
   - `install-<id>.sh` when the platform has a `curl` installer, `install-windows.ps1` on Windows.
   - On macOS, `tern-macos-arm64.zip`, the signed app packed with `ditto`, which the `curl` installer and the in-app updater install, and `latest-macos.json`, which names it ([The update archive](#the-update-archive)).
   - `SHA256SUMS-<id>`, covering every other file in the artifact, and `SHA256SUMS-<id>.sig`, signed with the one OpenPGP release key every platform uses. `scripts/sign-release-checksums.sh` writes both, and the key's public half as `tern-release.asc`, which every artifact carries and the release ships once. A platform's own code signature, such as Developer ID or Authenticode, comes on top of this and does not replace it.

   Only the shared public key has the same file name across platforms, so one draft holds all of them.
5. **One publish job for all platforms.**
   - It downloads each ready platform's artifact by its returned ID.
   - It checks that the files match the table exactly, that every file matches `SHA256SUMS-<id>`, that the signature verifies against `tern-release.asc`, which must hold the pinned key alone, and that every platform carries the same `tern-release.asc`.
   - It then uploads the files to a draft and publishes it, with the retry, conflict and permission rules [CI](ci.md#release-workflow) lists.
6. **Tests.** `scripts/test_release_workflow.py` refuses an unknown platform, two platforms with the same file name, a file missing from `SHA256SUMS-<id>`, a tampered file, a bad signature and a sign stage without its secrets. It also checks when a try [starts again](#when-github-has-no-runner), on written answers of GitHub, and that every try is the same job. The checks that need GnuPG run where it is installed, as in CI's `common-lint` job.

## Windows installer

A manual **Release** run from `main` tests all three platforms without uploading files. The Windows job builds the same x86_64 bundle as **CI: Windows package**, tests the [per-user installer](windows-installer.md) on a disposable runner, and uses the installed app there ([The installed app scenario](ci.md#the-installed-app-scenario)). Use the separate [Windows package artifacts](windows.md) to rehearse installation and upgrade as a standard user.

On a validated tag, the Windows job hands only `tern-windows-x86_64.exe` and `install-windows.ps1` to `release-windows`. After approval, it checks the source commit, the installer digest and the script against the checkout, then signs `SHA256SUMS-windows` with the shared OpenPGP key. The installer has no Authenticode signature. Publication requires all three signing jobs to succeed.

For the first Windows release (#1167), check that the tag includes both files alongside the macOS and Linux assets. [Verify the signed checksums](windows-installer.md#verify-a-release) from that tag, then install on a clean Windows 11 x86_64 machine without elevation. Install Node 18.14 or later separately for the local server. Check agent startup, the WebView2 preview, notifications and the taskbar badge, and reconnect to a saved server after restarting tern.

## Signing in CI

Releases are signed in GitHub Actions, never on a maintainer's Mac, so every release is built and signed the same way.

- Every build of `tern.app`, ad hoc or not, is signed with the hardened runtime (`scripts/bundle-macos.sh`). Both the local signature and the release signature apply `scripts/tern.entitlements` to the app alone. The browser tab needs camera and audio input under the hardened runtime ([bundle comparison](browser-sign-in.md#questions)). The app describes those uses and location in `Info.plist`. A location entitlement remains unproven. Neither the server nor the disk image receives the app's entitlements.
- In the original hardened runtime checks on 2026-12-19, `tern-server` and the Claude adapter passed `scripts/smoke-server.mjs`, the browser preview's `WKWebView` loaded a local page and ran its script, `osascript` answered the default browser as `open_browser` asks (it sends no Apple Events, so no Automation entitlement), and the devices view's capture and input calls (`CGWindowListCopyWindowInfo`, ScreenCaptureKit, `CGEventPostToPid`) behaved as they do without it. Whether macOS grants Screen Recording and input control to the signed app is confirmed on the first signed release.
- The `release` environment holds the secrets, accepts only `v*` tags and needs a maintainer's approval, so a pull request, a branch or a manual run never reads them:
  - `MACOS_CERTIFICATE_P12` and `MACOS_CERTIFICATE_PASSWORD`: the Developer ID Application certificate with its private key, a `.p12` in base64, and its password.
  - `MACOS_NOTARY_KEY`, `MACOS_NOTARY_KEY_ID` and `MACOS_NOTARY_ISSUER`: until March 2027, the App Store Connect API key for `notarytool` (the `.p8` file's text), its key ID and its issuer ID.
  - `RELEASE_SIGNING_PRIVATE_KEY`: the armored OpenPGP release key, whose fingerprint `release-key` pins.
- The job in `release-macos.yml` builds and tests the bundle with `contents: read` and no secrets, and on a tag hands the tested app to `release-macos` with its digest. `release-macos` checks the digest, then runs:
  - `scripts/sign-macos-release.sh`: imports the certificate into a temporary keychain it deletes afterwards, puts that keychain first on the keychain search list while it signs (codesign finds no identity in a keychain off the list, even one `--keychain` names) and puts the list back, and a later `always()` step deletes it too if the job was stopped first. It signs `tern-server`, `tern-tailnet`, any native file under the Claude adapter's folder, then the app, with the hardened runtime and a secure timestamp, and checks each signature's certificate, chain, runtime flag and timestamp. Until the table's `notarize-until`, it notarizes the app, staples it and checks it with `spctl`. It then packs `tern-macos-arm64.dmg` with `scripts/bundle-macos-dmg.sh`, signs the image and, until that date, notarizes and staples it too. Last, `scripts/bundle-macos-zip.sh` packs the signed, stapled app into `tern-macos-arm64.zip` and writes `latest-macos.json`, and the script adds `install-macos.sh`. Each signature it makes must carry the table's `team-id`.
  - `scripts/sign-release-checksums.sh`: writes `SHA256SUMS-macos`, its signature and `tern-release.asc`, and checks them against the exported key alone.
  - A missing secret, a failed notarization or a failed check fails the job with a message that names what is missing, and nothing is uploaded.
- `release-linux.yml` hands both tested packages and their digests to `release-linux` in `release.yml`. After checking the handoff, the job calls `scripts/sign-linux-release.sh` to stage the packages, their copies under the names that stay the same, and the installer. That script calls `scripts/sign-release-checksums.sh` with the same release key as macOS.
- Pull requests, the merge queue and manual runs never enter the `release` environment and keep signing ad hoc.
- The `release tags` ruleset blocks updating and deleting `v1.*` tags, so a tag stays on the commit that was tested and signed, and `release tag creation` lets only a repository admin and the release app create one ([Repository](repository.md#rulesets)).

## The update archive

`tern-macos-arm64.zip` holds the signed, stapled `tern.app` alone, packed with `ditto -c -k --sequesterRsrc --keepParent`, so the signature, symlinks and ticket unpack unchanged. `latest-macos.json` names it:

```json
{
  "schema": 1,
  "version": "1.20261226.0",
  "archive": "tern-macos-arm64.zip",
  "sha256": "<the archive's SHA-256>",
  "size": 123456789
}
```

The manifest has no signature of its own: `SHA256SUMS-macos` lists it and the archive, and the release key signs that list, so one key vouches for every file people install.

### The `curl` installer

`install-macos.sh [vVERSION]` installs the latest release, or the one named, into `/Applications`, or into `TERN_INSTALL_DIR`. With no version it reads the version from the latest release's `latest-macos.json`, then downloads every file from that version's tag, so a release published meanwhile cannot mix two versions. It installs only when:

- `latest-macos.json` matches `SHA256SUMS-macos`, names that version and gives the archive the same SHA-256 the list does, and the archive matches it;
- with GnuPG installed, `SHA256SUMS-macos.sig` verifies against the pinned release key; macOS has no GnuPG of its own, so without it this check is skipped and the next one stands alone;
- the unpacked app is that version and passes `codesign --verify --deep --strict` against the requirement `identifier "io.github.opficdev.tern" and anchor apple generic and certificate leaf[subject.OU] = "4CPC6N38WA"`: Apple's Developer ID chain and tern's Team ID, pinned in the script. `scripts/test_release_workflow.py` checks the pins match the platform table and `scripts/bundle-macos.sh`.

It refuses to run as root, on an Intel Mac, while tern or its server runs, or when it cannot write the folder. The new app is copied next to the old one and then renamed into place, so `tern.app` is never half copied; if the rename fails, the old app goes back. `curl` sets no quarantine attribute and `ditto --noqtn` keeps none, so the app opens without a Gatekeeper prompt after notarization ends too. `scripts/test_macos_installer.py` runs it against local release files in a scratch folder, with GnuPG and without, in CI's `macos` job.

### The in-app updater

`tern-updater` ([Crates](crates.md)) runs in the macOS app signed with tern's Developer ID, from a folder it can write; a local build, an app outside a bundle or a read-only folder such as a disk image says so in the settings instead. Linux uses [the package updater](linux-release.md#update-from-tern). At launch and every six hours the macOS app reads the latest release's `latest-macos.json` for its version, and, when that is newer, the tag's `SHA256SUMS-macos`, `SHA256SUMS-macos.sig` and `latest-macos.json`:

- `SHA256SUMS-macos.sig` must verify against the release key built into the app (`crates/updater/keys/tern-release.asc`, which must have the platform table's fingerprint). tern reads the OpenPGP signature itself, so it needs no GnuPG: a version 4 binary signature over SHA-256 or SHA-512 by that Ed25519 key, not expired and with no critical subpacket it does not know;
- the tag's manifest must match the list, name the same version and give the archive the digest the list does.

Downloading and installing wait for the person. The archive goes to `~/Library/Caches/tern/updates` and must have the signed size and SHA-256; an earlier release's archive there is removed first. Installing reads the archive's digest again, unpacks it with `ditto --noqtn` into a folder beside the app, checks that it holds `tern.app` alone, of that version, passing `codesign --verify --deep --strict` against the same requirement as the `curl` installer, then renames the old app aside and the new one into place, putting the old one back if that fails. A helper in its own process group waits for tern to quit, removes the old app and opens the new one. tern checks for unsaved edits before installing and again before quitting, since the person can edit files during installation. A failed or timed-out save keeps the app open. If the new bundle is already in place, the helper waits for the person to quit.

## Where things stand

`READY_PLATFORMS` is `macos linux windows`. A matching tag publishes the macOS image, update archive, manifest and installer, the Linux packages and installer, the Windows installer and PowerShell script, each platform's signed checksums and one copy of `tern-release.asc` ([CI](ci.md#release-workflow)). Earlier releases do not gain Windows assets.

On 2026-12-19, before the first tag:

- The workspace version was `0.0.0`.
- The signing credentials are in place. The Developer ID Application certificate and the App Store Connect API key exist. The OpenPGP release key exists, and `release-key` pins its fingerprint. The `release` environment holds the six secrets above ([Repository](repository.md#environments)).
- What only the first signed tag shows is still to be confirmed on a clean Mac: the DMG downloaded in a browser opens without a Gatekeeper warning, `spctl` accepts it, and a Keychain item saved by the previous signed build stays readable after the update, with no new permission prompts.
- The tag rulesets exist since 2026-12-19: `release tags` blocks updating and deleting `v1.*` tags, and `release tag creation` lets only a repository admin create one ([Repository](repository.md#rulesets)). The release app joins it as a bypass actor once it exists.
- **Release: Cut** and **Release: Tag** are in place (#1143). They need the release app and the `release-cut` environment, which a maintainer sets up ([Repository](repository.md#release-app)). Until then a run stops at the app's token, and releases are cut [by hand](#by-hand). The first run confirms that the app can turn on auto-merge, that Codex reviews the app's pull request, and that the app's tag starts `release.yml`.
- The installation guide says the image is notarized and what macOS asks on first launch ([macOS](install.en.md#macos), and [in Korean](install.md#macos)). Update both, and the README's macOS link, when notarization ends in March 2027.
- `tern-linux-amd64.deb` and `tern-linux-x86_64.pkg.tar.zst` first ship in the release after `1.20261226.0`. Until it is out, the README's Linux links answer 404.
- The `macos` entry ships `tern-macos-arm64.zip`, `install-macos.sh` and `latest-macos.json`, which the in-app updater reads (#420). What only a release shows is still to be confirmed: the first signed release that carries the updater updates to the next one in place, with no new permission prompts.
