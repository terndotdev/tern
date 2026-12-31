#!/usr/bin/env bash
# Runs as root inside the private, offline package test container. The
# app, server and installer run as a scratch user.
set -euo pipefail

package="${1:?pass the current package path}"
version="${2:?pass the bare version}"
older="${3:?pass the older package path}"
scratch=/tmp/package-test
profile_home="$scratch/profile-check/home"
lib=/usr/lib/tern-desktop
app_id=io.github.terndotdev.tern

as_test_user() {
	runuser -u package-test -- env -i HOME="$scratch" PATH=/usr/bin:/bin TERN_KEYCHAIN=off \
		TERN_SMOKE_CLAUDE_SDK=/check/claude-agent-sdk "$@"
}

# tern does not redistribute the Claude Agent SDK, so no package may hold it.
check_no_sdk() {
	local found
	found="$(find "$lib" -path '*claude-agent-sdk*' -print -quit)"
	if [[ -n "$found" ]]; then
		echo "The package ships the Claude Agent SDK: $found" >&2
		exit 1
	fi
}

case "$package" in
	*.deb)
		install_package() { apt-get install --reinstall -yq "$package"; }
		remove_package() { apt-get remove -yq tern-desktop; }
		installed_version() { dpkg-query -W -f='${Version}' tern-desktop; }
		check_owner() { dpkg-query -S /usr/bin/tern-desktop; }
		expected="$version"
		previous="$version~profile-test"
		;;
	*.pkg.tar.zst)
		install_package() { pacman -U --noconfirm "$package"; }
		remove_package() { pacman -R --noconfirm tern-desktop; }
		installed_version() { pacman -Q tern-desktop | cut -d' ' -f2; }
		check_owner() { pacman -Qo /usr/bin/tern-desktop; }
		expected="$version-1"
		previous="$version-0.1"
		;;
	*) exit 1 ;;
esac

check_profile() {
	as_test_user /check/node --input-type=module - "$profile_home" <<'JS'
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";

const profile = path.join(process.argv[2], "Library/Application Support/tern");
const settings = JSON.parse(fs.readFileSync(path.join(profile, "settings.json"), "utf8"));
assert.equal(settings.appearance, "dark");
assert.equal(settings.localServerPort, 3774);
assert.ok(settings.localServersDismissed.includes("ws://127.0.0.1:3773"));
const base = path.join(profile, "server/userdata");
const db = new DatabaseSync(path.join(base, "statev2.sqlite"), { readOnly: true });
const thread = db.prepare("SELECT title FROM orchestration_v2_projection_threads WHERE thread_id = ?")
  .get("package-check-thread");
assert.equal(thread?.title, "Stored Linux thread");
db.close();
const attachments = path.join(base, "attachments");
assert.ok(fs.readdirSync(attachments).some((name) => name.endsWith(".txt") &&
  fs.readFileSync(path.join(attachments, name), "utf8") === "Stored Linux attachment"));
JS
}

# Runs the installed app on the home folder given.
launch() {
	as_test_user timeout 210s xvfb-run -a -s "-screen 0 1600x1000x24" dbus-run-session -- \
		/check/scripts/smoke-linux-installed.sh /check/bridge/test/fixtures/fake-claude.mjs \
		"$1" /check/scripts/install-linux.sh "v$version"
}

cd "$scratch"
test "$(installed_version)" = "$previous"
check_owner
check_no_sdk
as_test_user env TERN_NODE=/usr/bin/node /check/node /check/scripts/smoke-server.mjs \
	"$lib/tern-server" - "$scratch/profile-check" --seed-linux-profile
check_profile
launch "$profile_home"
test "$(installed_version)" = "$previous"

install_package
test "$(installed_version)" = "$expected"
check_owner
check_no_sdk
check_profile
as_test_user env TERN_NODE=/usr/bin/node /check/node /check/scripts/smoke-server.mjs \
	"$lib/tern-server" - "$scratch/web-check" --check-web
launch "$profile_home"
launch "$scratch/new/home"

install_package
test "$(installed_version)" = "$expected"
check_owner
check_no_sdk
check_profile

remove_package
test ! -e /usr/bin/tern-desktop
test ! -L /usr/bin/tern-desktop
test ! -e "$lib/tern"
test ! -e "$lib/web"
test ! -e "/usr/share/applications/$app_id.desktop"
test ! -e "/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
check_profile
echo 'smoke: upgrade, reinstall and removal preserved the thread, attachment and settings'

# Then as a person uses it, from the installation on (docs/ci.md, "The installed
# app scenario"). The person may install packages with sudo.
echo 'package-test ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/package-test
as_test_user env LANG=C.UTF-8 timeout 1200s xvfb-run -a -s "-screen 0 1600x1000x24" dbus-run-session -- \
	sh -c 'openbox & exec "$0" "$@"' /check/node /check/scripts/smoke-installed-app.mjs \
	--disposable-computer --package "$package" --older "$older" --version "$version" \
	--sdk /check/claude-agent-sdk --logs /logs
if ! grep -q 'VERSION_ID="26' /etc/os-release; then
	as_test_user env LANG=C.UTF-8 timeout 1500s xvfb-run -a -s "-screen 0 1600x1000x24" dbus-run-session -- \
		sh -c 'openbox & exec "$0" "$@"' /check/node /check/scripts/installed-app/breaks.mjs \
		--package "$package" --older "$older" --version "$version" \
		--sdk /check/claude-agent-sdk --logs /logs
fi
