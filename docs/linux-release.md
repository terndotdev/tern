# Linux packages

`tern-desktop` is available for x86_64 Ubuntu 24.04 and 26.04, Arch Linux, and
CachyOS when the requested version has Linux assets on [GitHub Releases][releases].
[Installing tern](install.en.md#linux) has the short steps. This page covers
verification, updates, removal and how the packages are built.
APT or pacman owns the launcher, icon, binaries and runtime dependencies. Start
tern from the application menu or with `tern-desktop`. The built-in browser
preview uses WebKitGTK 6.0.

Each package ships under two names:

| System | Versioned name | Name that stays the same |
| --- | --- | --- |
| Ubuntu | `tern-desktop_<version>_amd64.deb` | `tern-linux-amd64.deb` |
| Arch Linux, CachyOS | `tern-desktop-<version>-1-x86_64.pkg.tar.zst` | `tern-linux-x86_64.pkg.tar.zst` |

Both hold the same bytes and are in the signed `SHA256SUMS-linux`. The README
links to the second through `releases/latest/download`. Releases up to
1.20261226.0 have only the first. The in-app updater and `install-linux.sh` use
the versioned one, since its name ties the signed digest to a version.

## Verify a package you downloaded

Get `SHA256SUMS-linux`, `SHA256SUMS-linux.sig` and `tern-release.asc` from the
release the package came from, and put them beside it. In that folder, run each
command separately and stop on any error.

```bash
keys="$(mktemp -d)"
gpg --homedir "$keys" --import tern-release.asc
gpg --homedir "$keys" --no-auto-key-retrieve --verify SHA256SUMS-linux.sig SHA256SUMS-linux
sha256sum --check --ignore-missing SHA256SUMS-linux
```

Require a good signature and compare the signer's full primary fingerprint with
the [release key pin](release.md#platform-contract) from a trusted checkout. The
last command must report `OK` for the package. The name that stays the same does
not say which version it holds. To see it, run
`dpkg-deb -f tern-linux-amd64.deb Version` or
`pacman -Qp tern-linux-x86_64.pkg.tar.zst`.

## Verify and install with the script

Before you install, confirm that the chosen tag includes both Linux packages,
`install-linux.sh`, `SHA256SUMS-linux`, `SHA256SUMS-linux.sig` and the shared
public key `tern-release.asc`. The tag below is an example. Always use the
exact tag for every download.

Use the full 40-character OpenPGP primary-key fingerprint from the maintainers'
independent signing-key announcement. Compare it with the key pinned in the
[platform table](../.github/release-platforms.json) for that tag. The current
pin is documented in [Releases](release.md#platform-contract).
A fingerprint copied from the release
assets cannot establish trust in those assets. Stop if you cannot obtain the
fingerprint independently.

Run the following in Bash as your regular user. It requires curl, GnuPG and
`sha256sum`. Set the version to the release you want and replace the fingerprint
placeholder. Close tern and let its server exit first. The commands use a
temporary keyring, check the manifest signature against the pinned fingerprint
and verify the installer's SHA-256 digest before running it. Never pipe the
download directly into Bash.

```bash
tag=v1.20261212.0
fingerprint=PASTE_THE_INDEPENDENTLY_PUBLISHED_FINGERPRINT

(
  set -euo pipefail
  [[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]
  [[ "$fingerprint" =~ ^[[:xdigit:]]{40}$ ]]
  umask 077
  dir="$(mktemp -d)"
  trap 'gpgconf --homedir "$dir/keys" --kill gpg-agent 2>/dev/null || true; rm -rf -- "$dir"' EXIT
  cd "$dir"
  mkdir -m 700 keys
  base="https://github.com/terndotdev/tern/releases/download/$tag"
  download() {
    curl -q --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
      --connect-timeout 15 --max-time 600 --output "$1" "$base/$1"
  }
  download tern-release.asc
  download SHA256SUMS-linux
  download SHA256SUMS-linux.sig
  gpg_opts=(--no-options --homedir "$dir/keys" --batch --no-auto-key-retrieve)
  gpg "${gpg_opts[@]}" --import tern-release.asc
  status="$(gpg "${gpg_opts[@]}" --status-fd 1 --verify SHA256SUMS-linux.sig SHA256SUMS-linux)"
  awk -v expected="${fingerprint^^}" '
    $1 == "[GNUPG:]" && $2 == "GOODSIG" { good++ }
    $1 == "[GNUPG:]" && $2 == "VALIDSIG" { valid++; primary = $12 }
    END { exit !(good == 1 && valid == 1 && primary == expected) }
  ' <<< "$status"

  verify_asset() {
    local digest
    download "$1"
    digest="$(awk -v asset="$1" '
      $2 == asset {
        count++
        if (NF == 2 && length($1) == 64 && $1 ~ /^[0-9a-f]+$/) digest = $1
      }
      END {
        if (count != 1 || digest == "") exit 1
        print digest
      }
    ' SHA256SUMS-linux)"
    printf '%s  %s\n' "$digest" "$1" | sha256sum --check --strict
  }

  verify_asset install-linux.sh
  bash ./install-linux.sh "$tag" "$fingerprint"
)
```

The installer verifies the signed manifest again, selects the package for
your distribution and checks its SHA-256 digest. It calls `sudo` only to run the
package manager. If tern or its local server is
running, the installer asks you to quit and retry.

## Install manually

To skip the installer, replace the two lines starting with
`verify_asset install-linux.sh` and `bash ./install-linux.sh` inside the subshell
above with the commands for your system below. Run the entire modified block
so the signature and package digest are both checked before `sudo`. When installing
manually, check that tern and its server have exited before you start.

Ubuntu

```bash
package="tern-desktop_${tag#v}_amd64.deb"
verify_asset "$package"
# Permit APT's _apt user to read the verified package.
chmod 755 "$dir"
chmod 644 "$package"
sudo apt install --reinstall "$dir/$package"
```

Arch Linux and CachyOS

```bash
package="tern-desktop-${tag#v}-1-x86_64.pkg.tar.zst"
verify_asset "$package"
sudo pacman -U "$dir/$package"
```

## Update from tern

On an x86_64 installation of `tern-desktop`, open Settings > About. The app
checks which package owns both tern and tern-server and offers the matching
Debian or Arch file. Local builds and installations without `pkexec` can
use the manual procedure below.

The app uses GitHub's latest release for the tag and download size. It
verifies the tag's signed `SHA256SUMS-linux` with the built-in release key
and checks the digest of the exact versioned filename. Downloading waits
for a click. Choose Later to keep the download without quitting.

On confirmation, tern finishes saving edits and shuts down its server.
The desktop authentication agent asks for permission through `pkexec`.
The authorized Bash command receives the package on standard input,
checks the size, SHA-256 and package metadata in a root-owned staging
directory and runs `apt-get` or `pacman`. The app itself stays unprivileged.
Declining authorization opens the existing version again.

The next launch checks the running version and package database before
showing success. If authorization is unavailable, check that your desktop
authentication agent is running or update manually. If the installer
takes longer than 20 minutes, tern stops waiting and leaves the transaction
alone. Wait for the package manager to finish before reopening tern.
If an upgrade was interrupted, check the package database and repair the
installation with your distribution's package manager before retrying.
The updater never removes profile data or tries an automatic downgrade.

## Upgrade and remove

Quit tern, wait for its server to exit and repeat either verified installation
with the newer tag and the independently published fingerprint for that release.
To reinstall, use the same tag. Uninstall
with `sudo apt remove tern-desktop` on Ubuntu or `sudo pacman -R tern-desktop` on
Arch Linux and CachyOS. Close tern before removal. Package operations leave
your user profile, threads, attachments and settings in your home directory:
`~/.config/tern` and `~/.local/share/tern`, or
`~/Library/Application Support/tern` if you installed tern before 1.20261226
([where tern keeps its files](server.md#where-tern-keeps-its-files)).

## Build and signing

`release-linux.yml` is called by the release workflow. It builds on Ubuntu
24.04 x86_64 and checks the installed packages on Ubuntu 24.04 and 26.04 and
Arch Linux. These checks use fake Claude on a private loopback, exercise an
upgrade from a synthetic lower package revision and check that an existing
profile survives an upgrade, reinstall and removal, and that a new one uses
the XDG folders. A build-only call keeps
the packages on its runner and returns an empty artifact ID.

Both packages hold `tern-tailnet`, the Go helper that joins a tailnet
([Remote access](remote-access.md#the-helper)), in `/usr/lib/tern-desktop`, and
the licenses of what it is built from as `TAILNET` in
`/usr/share/licenses/tern-desktop`. Nothing starts it yet. The checks run its
tests on the installed one in each container.

Neither package carries the Claude Agent SDK. tern-server downloads it from
npm when the person installs it, and the checks fail if any file of
`@anthropic-ai/claude-agent-sdk` is under `/usr/lib/tern-desktop`. The smoke
tests fetch the SDK before they start and copy it into the test profile, so
they reach no registry.

Manual runs stop after testing. On a validated release tag, the build job
records both package digests and hands the tested files to a fresh signing
runner by artifact ID. The `release-linux` job in `release.yml` checks the
commit, file list and digests before staging the packages and installer.
`scripts/sign-linux-release.sh` makes the copies there, from the checked
packages, so a copy cannot differ from the package that was tested. Only this
job reads `RELEASE_SIGNING_PRIVATE_KEY` from the `release` environment.

The shared signer checks the key against the pinned primary fingerprint and
exports `tern-release.asc`. It writes `SHA256SUMS-linux` over both packages,
their copies, the installer and the public key, then signs it as
`SHA256SUMS-linux.sig`. It verifies the signature and checksums before
uploading `linux-release`.
The publish job checks both platforms and uploads one copy of the shared key.
Use disposable test keys and synthetic packages for local rehearsals.

[releases]: https://github.com/terndotdev/tern/releases
