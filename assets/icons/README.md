# Tern app icons

`tern-light.svg` and `tern-dark.svg` are the original artwork from [#571](https://github.com/terndotdev/tern/issues/571).

Run `python3 scripts/generate-native-icons.py <output-directory>` from the repository root. This needs Python 3 and `rsvg-convert` on `PATH` (from `librsvg2-bin` on Debian and Ubuntu, `librsvg` on Arch Linux and Homebrew). Use the same renderer and library versions to reproduce the PNG bytes.

The output directory contains `light/<size>.png` and `dark/<size>.png` with transparent corners, `tern.icns` with the light artwork, `tern.ico` with the dark artwork, and `tern.icon`, an Icon Composer document. Each PNG is rasterized directly from the SVG at its target size. Keep generated files outside the source tree, except the ICO below.

Where each platform gets its icon:

- **macOS** follows the system appearance. `scripts/bundle-macos.sh` writes `tern.icon` alone (`--icon-composer`, which needs no `rsvg-convert`) and compiles it with Xcode's `actool` into `Assets.car`, with light and dark appearances, and into a light `tern.icns` for older macOS. The system derives the tinted and clear styles from the same mark by its lightness, so the mark is white there, as in Dark Mode. The system draws its own rounded square, so the mark is scaled by 1024 / 928 to keep its size against the background.
- **Linux** installs `tern-dark.svg` in the hicolor theme under the desktop entry's name (`scripts/bundle-linux.sh`). A desktop entry names one icon for every theme, so it is the dark artwork.
- **Windows** embeds `crates/app/windows/tern.ico` in `tern.exe` as resource 1 (`crates/app/build.rs`), which GPUI also loads for its windows. Windows shows one icon for an executable, so it is the dark artwork. It is checked in so Windows builds need no SVG renderer. After changing the SVGs, regenerate it and copy `tern.ico` over it.
