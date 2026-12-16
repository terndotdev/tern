# Integrations

tern works with tools and SDKs installed outside it, such as the Docker CLI, Xcode, the Android SDK or Node. This page says how tern finds them.

## Finding a tool

1. **Look on its own.** Use the tool's usual signals first: an environment variable the tool documents (`DOCKER_HOST`, `DEVELOPER_DIR`, `ANDROID_HOME`), its own selector (`xcode-select -p`), then `PATH`, then the places installers put it (an app bundle, Homebrew under `/opt/homebrew` or `/usr/local`).
2. **Let the user point at it.** Every tool tern depends on has a path setting on the settings page:
   - a text field, a "Choose…" button that opens a file or folder picker, and "Reset to automatic"
   - the path is saved in `settings.json`
   - a path the user sets wins over the automatic lookup
3. **Check the choice.** Run the tool's version command, or look for the file tern needs, and show what was found or the error next to the setting.
4. **Say when it is missing.** Wherever the tool is used, a "not found" state says what is missing and offers "Choose path…", which opens the same picker and saves the same setting. It never fails silently.

The lookup order is logic. Test it in `crates/core`, or the feature's GPUI-free crate, without touching the real tools.

## The Android SDK

Device support finds the SDK in this order and takes the first folder that holds `platform-tools/adb` or `emulator/emulator`:

1. `ANDROID_HOME`, then `ANDROID_SDK_ROOT`. When tern starts from Finder, tern-server takes both from the user's login shell where it started without them (`crates/server/src/own/login_shell.rs`), so a profile that exports them is enough.
2. Android Studio's folders: `~/Library/Android/sdk`, `~/Android/Sdk`, and `%LOCALAPPDATA%\Android\Sdk`.
3. On macOS, Homebrew's `android-commandlinetools`: `/opt/homebrew/share/android-commandlinetools`, then `/usr/local/share/android-commandlinetools`.
4. The SDK that holds an `adb` on `PATH`, after symlinks.

The hub, `adb`, the emulator and the local `agent-device` daemon then run with `ANDROID_HOME` set to that folder and its `platform-tools` and `emulator` first on `PATH` (`crates/server-devices/src/local/android.rs`). An SSH host takes the same variables and folders, without `PATH`, in `crates/server-devices/src/ssh/environment.sh`.

## The Claude Agent SDK

tern does not ship `@anthropic-ai/claude-agent-sdk`. Claude Code's adapter finds it in this order:

1. The version tern-server installed, in `tools/claude-agent-sdk/<version>` under the server's base folder (`~/Library/Application Support/tern/server` for this Mac's server). tern-server names it to the adapter in `TERN_CLAUDE_SDK`.
2. A `node_modules/@anthropic-ai/claude-agent-sdk` beside the adapter, as a source checkout has after `npm ci --omit=optional` in `bridge/`. The settings then say it uses the SDK in the adapter's folder, with nothing to remove.

With neither, Claude Code still shows as usable. The SDK's row on its card in the settings offers the install, and the first message to Claude asks for it in a dialog. The install downloads the version `bridge/package-lock.json` pins from `https://registry.npmjs.org` and checks it against the lockfile before unpacking. It needs no npm of its own, only the network. The person cannot choose another version or path, because the adapter is checked against the pinned one ([server orchestration](server-orchestration.md#where-it-lives-and-how-it-ships)).

The SDK does not bring Claude Code's CLI, `claude`, which the adapter runs and which signs accounts in. The user installs it, and tern-server looks for it at the path set for Claude Code, else on the login shell's `PATH`. While it is missing, the Claude Code card says so apart from the SDK's row, links to Anthropic's setup guide and does not start a sign-in. A refresh reads the login shell again, so a CLI installed while tern runs is found without a restart ([The login shell's `PATH`](server-orchestration.md#providers-in-own-mode)).

## GitHub App sign-in

Set `TERN_GITHUB_APP_CLIENT_ID` in the environment that starts `tern-server` to the public
client ID of a GitHub App with device flow enabled. The app must have the repository permissions
you want to use from tern. The Source Control settings then offer device sign-in for github.com.
The server stores the session in its existing settings secret store. GitHub Enterprise hosts
can use a GitHub CLI account or a personal access token.
