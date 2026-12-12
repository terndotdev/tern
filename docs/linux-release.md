# Linux preview packages

`tern-desktop` is available for x86_64 Ubuntu 24.04 and 26.04, Arch Linux, and
CachyOS when the requested version has Linux assets on [GitHub Releases][releases].
APT or pacman owns the launcher, icon, binaries and runtime dependencies. Start
tern from the application menu or with `tern-desktop`. The built-in browser
preview uses WebKitGTK 6.0.

## Verify the download

Use the full 40-character OpenPGP primary-key fingerprint from the maintainers'
independent signing-key announcement. A fingerprint copied from the release
assets cannot establish trust in those assets. Stop if you cannot obtain the
fingerprint independently.

Run the following in Bash as your regular user. It requires curl, GnuPG and
`sha256sum`. Set the version to the release you want and replace the fingerprint
placeholder. This creates a private download and keyring directory.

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
  download tern-linux-release.asc
  download SHA256SUMS
  download SHA256SUMS.sig
  gpg_opts=(--no-options --homedir "$dir/keys" --batch --no-auto-key-retrieve)
  gpg "${gpg_opts[@]}" --import tern-linux-release.asc
  status="$(gpg "${gpg_opts[@]}" --status-fd 1 --verify SHA256SUMS.sig SHA256SUMS)"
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
    ' SHA256SUMS)"
    printf '%s  %s\n' "$digest" "$1" | sha256sum --check --strict
  }

  verify_asset install-linux.sh
  bash ./install-linux.sh "$tag" "$fingerprint"
)
```

The installer verifies the signed manifest again, selects the package for
your distribution and checks its SHA-256 digest. It calls `sudo` only to run the
package manager. Close tern before starting. If tern or its local server is
running, the installer asks you to quit and retry.

For a manual install, replace the last two commands inside the block with the
pair for your system. Close tern before running either pair.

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

## Upgrade and remove

Quit tern and repeat the verified installation for the newer tag. Uninstall
with `sudo apt remove tern-desktop` on Ubuntu or `sudo pacman -R tern-desktop` on
Arch Linux and CachyOS. Close tern before removal. Package operations leave
your user profile, threads, attachments and settings in your home directory.

## Build and signing

`release-linux.yml` is called by the release workflow. It builds on Ubuntu
24.04 x86_64 and checks the installed packages on Ubuntu 24.04 and 26.04 and
Arch Linux. These checks use fake Claude on a private loopback, exercise an
upgrade from a synthetic lower package revision and check that an existing
profile survives an upgrade, reinstall and removal. A build-only call keeps
the packages on its runner and returns an empty artifact ID.

Neither package carries the Claude Agent SDK. tern-server downloads it from
npm when the person installs it, and the checks fail if any file of
`@anthropic-ai/claude-agent-sdk` is under `/usr/lib/tern-desktop`. The smoke
tests fetch the SDK before they start and copy it into the test profile, so
they reach no registry. On the
matching release tag, the caller sets `upload-artifacts`, passes the bare
workspace version, exact commit SHA and independently pinned primary
fingerprint, and supplies `LINUX_SIGNING_PRIVATE_KEY` to the signing job. The
secret holds an ASCII-armored dedicated signing key or signing subkey that
GnuPG can use noninteractively. Keep the primary certification key offline
when using a signing subkey.

The signer runs on a fresh runner, downloads the two tested packages by the
immutable artifact ID from that workflow run and checks their recorded
digests. It signs `SHA256SUMS`, which covers both packages and the installer.
The final `linux-release` artifact adds the detached signature
`SHA256SUMS.sig` and public certificate `tern-linux-release.asc`. The caller
uses the returned artifact ID when staging a draft. Keep the signing key out
of build-only runs and use disposable test keys with synthetic files in
rehearsals.

[releases]: https://github.com/terndotdev/tern/releases
