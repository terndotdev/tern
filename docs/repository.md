# Repository

How the `terndotdev` organization and the `terndotdev/tern` repository are set up: who has access, what is public, how outside contributions come in, and the rules that guard branches. [CONTRIBUTING.md](../CONTRIBUTING.md) holds the rules every issue and pull request follows; this page holds the settings behind them.

A change to any setting here starts from an issue and updates this page in the same pull request, or in one opened right after the change, so the page always says what GitHub enforces.

## Organization

- `terndotdev` has two owners, `opficdev` and `ForAnything47`, and no teams. Both are admins of `tern`.
- Members get read access to the organization's repositories by default. Write access is granted per repository.
- New members join by invitation from an owner. Anyone else contributes from a fork ([Outside contributions](#outside-contributions)).

## Visibility

- `tern` is public. Its code, issues, pull requests and CI logs can be read by anyone.
- Issues are on. The wiki, Projects and Discussions are off: docs live in `docs/`, plans in issues and milestones, and questions in issues.
- Forking is allowed.
- Never put credentials, personal paths or private data in an issue, a pull request, a CI log or a commit ([SECURITY.md](../SECURITY.md)). Report a vulnerability privately, as SECURITY.md says, never in a public issue.

## Outside contributions

Anyone can open an issue with the templates and send a pull request from a fork. The rules in CONTRIBUTING.md apply as they do to members, with these differences:

- **Picking an issue:** issues open to anyone carry `good first issue` or `help wanted`. Comment on the issue before you start, so a maintainer can assign it to you; only people with write or triage access can assign themselves.
- **Branches:** the [branch name rules](#rulesets) cover branches in this repository only. Name a fork's branch the same way anyway (`feat/...`, `fix/...`, `refactor/...` or `chore/...`).
- **CI:** a first-time contributor's pull request runs its workflows only after a maintainer approves them. Workflows that run for a fork's pull request get a read-only token and no secrets.
- **Review and merge:** a maintainer asks Codex for follow-up reviews and adds the pull request to the merge queue. The rest of the [flow](../CONTRIBUTING.md#flow) is the same.
- **License:** a contribution is licensed under AGPL-3.0-only, as the rest of tern ([License](../CONTRIBUTING.md#license)). There is no separate contributor agreement.

## Merging

The repository allows squash merges only. A squash takes the pull request's title as its commit title and the pull request's commit messages as its body. Auto-merge is on, and GitHub deletes a pull request's branch once it merges. `main` takes pull requests through the merge queue ([Git](git.md#merging), [CI](ci.md#the-merge-queue)).

## Rulesets

Branches and release tags are guarded by repository rulesets, not by classic branch protection. No branch ruleset has a bypass actor, so an admin is held to them too, and `gh pr merge --admin` does not go around them. The one bypass is on `release tag creation`: a repository admin and the [release app](#release-app) can create a release tag, and nobody else can. Once created, a release tag cannot be moved or deleted by anyone, admins included.

| Ruleset | Applies to | Rules |
| --- | --- | --- |
| `main` | the default branch, `main` | No deletion and no force push. Changes come through a pull request, which needs no approving review, since Codex reviews instead, and merges by squash. The statuses `check` (CI) and `codex-review` (from GitHub Actions) must pass, without the branch being up to date. Merges go through the merge queue: squash, every entry must pass, up to two entries built at a time and up to five merged together, no wait for a fuller group, and a 60-minute limit for statuses. |
| `branch names` | every branch but the ones listed | Blocks creating a branch, so only `main`, `feat/**`, `fix/**`, `refactor/**`, `chore/**`, `dependabot/**`, `crate-map` and the merge queue's `gh-readonly-queue/main/**` can be created. |
| `linear history` | `feat/**`, `fix/**`, `refactor/**`, `chore/**` | No merge commits. Bring a branch up to date with a rebase, not a merge. |
| `release tags` | tags `v1.*` | No update and no deletion, with no bypass, so a release tag stays on the commit that was tested and signed ([Releases](release.md#branches-and-tags)). |
| `release tag creation` | tags `v1.*` | Blocks creating a tag, except for a repository admin and the release app, which bypass it always. |

- The queue writes its entries on `gh-readonly-queue/main/**`. Removing that from `branch names` makes the queue drop every pull request at once ([CI](ci.md#the-merge-queue)).
- `crate-map` holds the README's crate map, which `.github/workflows/repo-crate-map.yml` redraws after each push to `main`.
- `check` is the one status that stands for every CI job, so jobs can change without changing the ruleset ([CI](ci.md)).
- A release tag is the release milestone's version `1.YYYYMMDD.N` with a `v` in front, such as `v1.20261219.0` ([Versions and releases](../CLAUDE.md#versions-and-releases)). Both tag rulesets match `v1.*`, and `release.yml` refuses a tag that is not exactly that form.

## Environments

- `release` holds the secrets that sign a release ([Releases](release.md#signing-in-ci)). Only `v*` tags can deploy to it, and a run waits for a required reviewer, a maintainer, who may approve their own run. Only the `release-<id>` signing jobs in `release.yml` name it, so pull requests, the merge queue and manual runs never read its secrets.
- Its secrets are `MACOS_CERTIFICATE_P12`, `MACOS_CERTIFICATE_PASSWORD`, `MACOS_NOTARY_KEY`, `MACOS_NOTARY_KEY_ID`, `MACOS_NOTARY_ISSUER` and `RELEASE_SIGNING_PRIVATE_KEY`. Each is also kept outside GitHub, since no Developer ID certificate can be created once the Apple Developer Program membership ends.

- `release-cut` holds the release app's credentials ([Release app](#release-app)). Only `main` can deploy to it, and it has no required reviewer: running **Release: Cut** is the maintainer's decision, and **Release: Tag** must tag the release commit as soon as it lands. Only `release-cut.yml`'s `cut` job and `release-tag.yml`'s `tag` job name it.
- Its secrets are `RELEASE_APP_CLIENT_ID`, the app's client ID, and `RELEASE_APP_PRIVATE_KEY`, a private key generated for the app, in PEM. They are not repository secrets and not in `release`, so a signing job never holds them and a release job never holds the signing keys.

## Release app

A GitHub App, `terndotdev release` (app ID 6297514; `tern release` was taken), cuts releases for **Release: Cut** and **Release: Tag** ([Releases](release.md#cutting-a-release)). It exists because GitHub starts no workflow for what the built-in token does: a pull request the token opened would never run `check`, and a tag it pushed would never start `release.yml`.

- It is owned by `terndotdev` and installed on `tern` only. It has no webhook and no user authorization.
- Repository permissions: Contents read and write, to create the release branch, its commit and the tag; Pull requests read and write, to open the release pull request and turn on its auto-merge. Nothing else. Metadata read comes with every app.
- Its client ID and private key are the `release-cut` environment's secrets ([Environments](#environments)). Each run creates a token for this repository alone, which expires within the hour.
- The private key exists only in that secret: none is kept outside GitHub. If it has to change, generate a new key in the app's settings, replace `RELEASE_APP_PRIVATE_KEY`, then delete the old key there.
- It is the second bypass actor of `release tag creation`, so it can create a release tag. `release tags` gives it no bypass, so it can never move or delete one.
- It never pushes to `main`. The release pull request merges through the queue like any other.

## GitHub Actions

- The built-in token is read-only by default, and it cannot approve pull requests. A workflow asks for more in its own `permissions`, and only the jobs that need it get it ([CI](ci.md)).
- Every action is allowed. Workflows refer to actions by major version tag, and Dependabot keeps them current. The release workflow pins `actions/download-artifact` by commit, since its publish job holds write access, and the **Release: Cut** and **Release: Tag** workflows pin `actions/create-github-app-token` by commit, since it holds the release app's private key.
- Dependabot opens security updates and grouped monthly version updates for cargo and GitHub Actions (`.github/dependabot.yml`).
