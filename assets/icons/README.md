# Tern app icons

`tern-light.svg` and `tern-dark.svg` are the original artwork from [#571](https://github.com/terndotdev/tern/issues/571).

Run `python3 scripts/generate-native-icons.py <output-directory>` from the repository root. This needs Python 3 and `rsvg-convert` on `PATH` (from `librsvg2-bin` on Debian and Ubuntu, `librsvg` on Arch Linux and Homebrew). Use the same renderer and library versions to reproduce the PNG bytes.

The output directory contains `light/<size>.png` and `dark/<size>.png` with transparent corners, plus `tern.icns` and `tern.ico` using the light artwork. The ICNS is a fallback for macOS and the ICO is a multi-size Windows resource. Each PNG is rasterized directly from the SVG at its target size. Keep generated files outside the source tree.
