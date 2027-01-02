# Windows

Use this page to test a branch on a Windows 11 x86_64 PC without developer tools. For a version that includes Windows on [GitHub Releases](https://github.com/terndotdev/tern/releases), [verify the installer](windows-installer.md#verify-a-release) before running it.

## Get the build

The **CI: Windows package** workflow (`.github/workflows/ci-windows-package.yml`) builds `tern.exe`, `tern-server.exe` and `tern-tailnet.exe` in release, puts the packed Claude adapter, the [web client](web.md#served-by-tern-server) in `web\dist` and the licenses beside them (`scripts/bundle-windows.sh`), starts tern from the folder to check it (`scripts/smoke-windows.py`), and keeps the folder as the artifact `tern-windows-x86_64` for 14 days.

- It runs by itself on a pull request that changes how the folder or installer is made.
- For any other branch, run it by hand: `gh workflow run ci-windows-package.yml --ref <branch>`, or **Run workflow** in Actions.

`tern.exe` and `tern-server.exe` carry the C runtime, which the script links in, and `tern-tailnet.exe` is a Go program without one, so the PC needs no Visual C++ Redistributable.

## Try the installer

The same workflow keeps a separate `tern-windows-installer-test` artifact for 14 days. Download it from the workflow run and extract it. Use a disposable Windows 11 x86_64 profile. Setup and removal need neither administrator rights nor Node. Both the installed app and the ZIP build need a separate Node 18.14 or later to start the local server. Neither includes or installs Node.

1. Run `baseline/tern-windows-x86_64.exe`. Start tern from the Start menu, change a setting, quit and reopen it. Check that the setting stayed.
2. Quit tern. Run `windows-installer/tern-windows-x86_64.exe` and check the version in Installed apps. Both installers carry the same app build. The baseline reports version `0.0.0` so the second install can exercise an upgrade. CI also changes a package-owned license file and checks that the upgrade restores it.
3. Check the setting again, quit and remove tern from Installed apps. Its Start menu entry should disappear and `%LOCALAPPDATA%\tern` should remain. See [installer checks](windows-installer.md) for user-owned shortcuts and the unsigned installer.

## Try the ZIP on a PC

1. **Install Node.** The zip holds no Node, which tern needs to run its server. Install the LTS from [nodejs.org](https://nodejs.org) with its default options. An existing Node 18.14 or later works too.
2. **Download the artifact.** Sign in to GitHub, open the workflow run and download `tern-windows-x86_64` at the bottom of its page.
3. **Extract it.** Right-click the zip, choose "Extract All…", and keep the files together: `tern.exe` looks for `tern-server.exe` and `bridge` beside itself, and does not run from inside the zip. The server looks for `web` there too.
4. **Start `tern.exe`.**
	- SmartScreen says "Windows protected your PC", since the program is not signed and few people have run it. Choose "More info", then "Run anyway". It asks once per download.
	- Smart App Control, when it is on, blocks the program with no way to allow only this one. Check it under Windows Security, "App & browser control", "Smart App Control settings". The build runs only where it is off. Do not turn it off on a PC that needs it: it guards every app, and Windows may not let you turn it on again without a reset.

## What should appear

- tern's window without a separate console window.
- The sidebar, with no projects in it, within a few seconds, and no notice that the server did not start. In Settings, "Local server" shows the version of Node tern found and where.
- A folder of this PC can be added as a project. Its files, its branches and what Git changed show when [Git for Windows](https://git-scm.com/downloads/win) is installed. It opens in File Explorer and in the editors found on the PC.
- A thread runs [Claude Code](https://code.claude.com/docs/en/setup) or [Codex](https://developers.openai.com/codex) when its CLI is installed on the PC and signed in there. Settings, Providers says what is missing. It also installs a Codex of tern's own and signs in to it with ChatGPT. Stopping the thread or quitting tern leaves nothing the agent started in Task Manager.
- A second ChatGPT account for Codex shares the files in `.codex` of the user's folder, such as `config.toml`, with the first. Windows lets a program link files only in [Developer Mode](https://learn.microsoft.com/windows/apps/get-started/enable-your-device-for-development), so where it is off and there are such files, Settings, Providers says to turn it on.
- [Antigravity](https://antigravity.google) runs too: tern finds `agy`, or installs one of its own from Settings, Providers and signs in to it with Google. An account tern keeps apart follows the rules in `.gemini` of the user's folder, such as `GEMINI.md`, each time it starts.
- A picture, a video or a page an agent made on this PC shows in the thread.
- A terminal opens with PowerShell 7, or with the PowerShell in Windows where that is not installed. To open another shell, such as Git Bash, set the environment variable `TERN_TERMINAL_SHELL` to its path and start tern again. Closing a terminal ends what runs in it, and leaves a program with a window of its own, such as an editor opened from it.
- A server started in a terminal, such as `npm run dev`, is listed as that thread's local server within a few seconds, and stopping it there ends it. Windows cannot ask it to clean up first.
- Task Manager shows `tern.exe` and `tern-server.exe`, and both are gone after tern's window is closed. `tern-tailnet.exe`, which joins a [tailnet](remote-access.md#the-helper), does not run: nothing starts it yet.
- `%LOCALAPPDATA%\tern` holds `settings.json`, `server.json`, `tern-server.log` and `server`. No `Library` folder appears in the user's folder.
- After a restart, the window opens where it was, and the settings are kept.
- The Preview panel opens a page in WebView2. Test its address bar, reload and find actions, and ordinary editing in a page field. The default tern shortcuts use Ctrl.

If the server does not start, the notice in the window says why, and `%LOCALAPPDATA%\tern\tern-server.log` holds what it printed. To start over, quit tern and delete `%LOCALAPPDATA%\tern`. To remove the ZIP build, delete its extracted folder. The installed app shares the same data.

## Drawing a browser page under a menu

The interactive tab is a Wry child HWND. A GPUI element cannot draw over it. When a menu opens, the tab disables input to the child and asks WebView2 for the pixels currently on screen. The first frame that draws them schedules the child to hide on the next frame. The page keeps its document, scroll position and form values.

- `host/windows/overlay.rs` calls `CapturePreview` on the UI thread and returns an in-memory PNG of the viewport at device resolution. A page needs to have reached content loading. The capture reads only the WebView2 surface.
- `panel/overlay.rs` decodes the PNG on the background executor. `panel/surface.rs` draws the BGRA pixels into the clipped logical bounds used for the native child. Resizing scales the still until the child returns. A document change drops the picture. If the user switches tabs, the child stays hidden until its tab returns.
- WebView2 can hold a capture until a script dialog is answered. For an alert, confirmation or prompt, the tab disables the child and uses `SetWindowRgn` to cut the rounded card out of the child at the window's current DPI. This leaves the rest of the page in place without resizing it. If a menu opens over that card, the tab uses GPUI hit testing after popup placement to find the rectangle where the menu blocks the pointer. It rounds the full popup before subtracting it from the child so a popup crossing the edge of the page keeps its straight sides. Closing the menu restores just that part. The last overlay to close gives input back to the child.
- An inline page can reuse the capture and drawing steps with its own web view. Capture alone supplies neither isolated storage nor input forwarding, and does not establish that a hidden view has rendered its page. Keep the tab's profile, file grants and navigation policy separate from inline pages.
