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

On Linux, tern appends `~/.local/bin` to the local tern server's `PATH` when that directory exists and is missing from the launcher's path. This lets the server start user-installed provider CLIs such as `codex` when tern is opened from the application menu. Directories already on `PATH` keep their priority.
