# Integrations

tern works with tools and SDKs installed outside it, such as the Docker CLI, Xcode, the Android SDK or Node. This page says how tern finds them.

## Finding a tool

1. **Look on its own.** Use the tool's usual signals first: an environment variable the tool documents (`DOCKER_HOST`, `DEVELOPER_DIR`, `ANDROID_HOME`), its own selector (`xcode-select -p`), then `PATH`, then the places installers put it (an app bundle, Homebrew under `/opt/homebrew` or `/usr/local`, `%ProgramFiles%` and `%LOCALAPPDATA%\Programs` on Windows, Claude Code's installer under `~/.local/bin`). On Windows a tool is any of its names with an extension from `PATHEXT` that starts a program. `tern_core::cli::candidates` makes the list, and the feature gives the places installers use.
2. **Let the user point at it.** Every tool tern depends on has a path setting on the settings page:
   - a text field, a "Choose…" button that opens a file or folder picker, and "Reset to automatic"
   - the path is saved in `settings.json`
   - a path the user sets wins over the automatic lookup
3. **Check the choice.** Run the tool's version command, or look for the file tern needs, and show what was found or the error next to the setting.
4. **Say when it is missing.** Wherever the tool is used, a "not found" state says what is missing and offers "Choose path…", which opens the same picker and saves the same setting. It never fails silently. Node is the one tool tern cannot work without: with none to use, tern holds itself to its start screen, which offers the download page and the path setting ([Without Node](server.md#without-node)).

The lookup order is logic. Test it in `crates/core`, or the feature's GPUI-free crate, without touching the real tools.

## The Android SDK

Device support finds the SDK in this order and takes the first folder that holds `platform-tools/adb` or `emulator/emulator`:

1. `ANDROID_HOME`, then `ANDROID_SDK_ROOT`. When tern starts from Finder, tern-server takes both from the user's login shell where it started without them (`crates/server/src/own/login_shell.rs`), so a profile that exports them is enough.
2. Android Studio's folders: `~/Library/Android/sdk`, `~/Android/Sdk`, and `%LOCALAPPDATA%\Android\Sdk`.
3. On macOS, Homebrew's `android-commandlinetools`: `/opt/homebrew/share/android-commandlinetools`, then `/usr/local/share/android-commandlinetools`.
4. The SDK that holds an `adb` on `PATH`, after symlinks.

The hub, `adb`, the emulator and the local `agent-device` daemon then run with `ANDROID_HOME` set to that folder and its `platform-tools` and `emulator` first on `PATH` (`crates/server-devices/src/local/android.rs`). An SSH host takes the same variables and folders, without `PATH`, in `crates/server-devices/src/ssh/environment.sh`.

### Live Android screens

On Linux and Windows the desktop client uses a local FFmpeg executable to decode H.264. Set `SERVE_EMU_FFMPEG` to its absolute path before starting tern, or put `ffmpeg` (`ffmpeg.exe` on Windows) on the client’s `PATH`. Only absolute search directories are used. The client sends video through pipes. It never downloads a codec or runs a command supplied by the device host. macOS uses VideoToolbox.

The emulator host separately needs an FFmpeg build with the `libx264` encoder. Installing it only on a remote host leaves the client without a decoder. When live video is unavailable, input stops and the screenshot button still requests a PNG from the host.

## The simulators' language helper

An iOS simulator types in the computer's language ([ui.md](ui.md), "Device"). Programs started for each switch take about a second, and iOS has none that stays and takes requests. So tern-server compiles a small one and keeps it in each simulator in use.

- **What it is:** `crates/server-devices/src/local/ios/language/helper.c`, which tern-server carries as source. It reads a simulator's keyboards and switches between them, and does nothing else. tern ships no program for it.
- **When and with what:** as a simulator shows for the first time, tern-server runs `xcrun --sdk iphonesimulator clang` on the Mac that has the simulators, this one or one over SSH. It takes under a second. Switches meanwhile go the slower way.
- **Where it is kept:** `userdata/device/keyboard-language` under the server's base folder, or `~/.tern/device/hosts/<host>/keyboard-language` on a Mac over SSH, in a folder only the user can open. The file's name has the source's hash, so a new source is compiled anew and the old file goes. Each start checks that the folder and the file are the user's own, no links, and closed to others.
- **When it cannot be compiled,** as before Xcode's license is agreed to, tern says nothing on screen and uses the slower way until tern-server starts again. tern-server's log says why. One that was compiled and then fails is started again, after a pause that grows from 5 seconds to 10 minutes.
- **When it ends:** with tern-server or the SSH connection, with the simulator, when device support is turned off, and after ten minutes without a request.
- **To remove it,** quit tern and delete that folder. tern compiles it again when a simulator is next used.

## The Claude Agent SDK

tern does not ship `@anthropic-ai/claude-agent-sdk`. Claude Code's adapter finds it in this order:

1. The version tern-server installed, in `tools/claude-agent-sdk/<version>` under the server's base folder (`server` in [tern's folder](server.md#where-tern-keeps-its-files) for this computer's server). tern-server names it to the adapter in `TERN_CLAUDE_SDK`.
2. A `node_modules/@anthropic-ai/claude-agent-sdk` beside the adapter, as a source checkout has after `npm ci --omit=optional` in `bridge/`. The card then shows no SDK row, with nothing to install or remove.

With neither, Claude Code still shows as usable. The SDK's row on its card in the settings offers the install, and the first message to Claude asks for it in a dialog. Once the SDK is installed, with nothing under way and nothing the server said about it, the card leaves the row out (`claude_sdk_settled`), and the removal of the server's own copy moves to a trash button in the card's header, as Antigravity's card has ([UI](ui.md)); a failed removal or another word from the server brings the row back. The install downloads the version `bridge/package-lock.json` pins from `https://registry.npmjs.org` and checks it against the lockfile before unpacking. It needs no npm of its own, only the network. The person cannot choose another version or path, because the adapter is checked against the pinned one ([server orchestration](server-orchestration.md#where-it-lives-and-how-it-ships)).

The SDK does not bring Claude Code's CLI, `claude`, which the adapter runs and which signs accounts in. tern-server looks for it at the path set for Claude Code, else on the login shell's `PATH`, else where Anthropic's installer puts it: `~/.local/bin/claude`, or `%USERPROFILE%\.local\bin\claude.exe` on Windows (`tern-server-claude`'s `adapter::instance::binary`). On Windows the Claude Agent SDK starts only a program by its whole path, so tern gives it that path, and for npm's or WinGet's `claude.cmd` the `claude.exe` the script starts. A GUI app's login shell often leaves that folder off `PATH`, so tern finds the install without a change to the user's shell profile. A path the user set that does not exist stays an error and never falls back. The server names the binary it runs in Claude's snapshot (`binaryPath`, tern's own), and a sign-in runs that one, by its full path when it is off `PATH`.

While `claude` is missing and no path is set, the Claude Code card's sign-in row offers to install it, as upstream's onboarding does. It says that tern runs Anthropic's official installer from claude.ai in a terminal on the server's computer and its "명령어 복사" copies the exact command, `curl -fsSL https://claude.ai/install.sh | bash`, or `irm https://claude.ai/install.ps1 | iex` when the server runs Windows (`tern_providers::claude_install`). The server's system picks the command, not the client's. The row does not show the command itself; copying it is how the user sees what will run. Nothing runs before the user presses "설치". The terminal opens as the sign-in terminal does, under the card. When the command in it ends, or when the user presses "다시 확인", the server looks for `claude` again past its cache, and a refresh rebuilds a Claude instance whose installer's `claude` appeared since it was built (`Instance::cli_installed_since`). Once found, the terminal closes and the card shows Claude Code installed with its version and offers the sign-in. If the server still finds none, the terminal stays open with what the installer printed, and the row offers "다시 시도" and the Homebrew command, or the WinGet one when the server runs Windows.

tern never downloads, pins, ships or hosts the Claude Code executable itself. The installer puts a native Claude Code in the home folder, and that copy updates itself as Anthropic intends. It is the same single install the user would get by running the command in a terminal, shared with the terminal and other apps, and one the user installed that way earlier cannot be told apart from it. So tern offers no removal of Claude Code, as upstream offers none of Claude's or Codex's CLI; only the Claude Agent SDK, which is tern's own copy, can be removed. A debug build runs `TERN_CLAUDE_INSTALL_COMMAND` in the terminal instead when it is set, so a test never runs Anthropic's installer; the card still copies Anthropic's command. A refresh reads the login shell again, so a CLI installed another way while tern runs is found without a restart too ([The login shell's `PATH`](server-orchestration.md#providers-in-own-mode)).

## GitHub App sign-in

Set `TERN_GITHUB_APP_CLIENT_ID` in the environment that starts `tern-server` to the public
client ID of a GitHub App with device flow enabled. The app must have the repository permissions
you want to use from tern. The Source Control settings then offer device sign-in for github.com.
The server stores the session in its existing settings secret store. GitHub Enterprise hosts
can use a GitHub CLI account or a personal access token.
