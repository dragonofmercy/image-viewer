<p align="center">
  <img src="https://raw.githubusercontent.com/dragonofmercy/image-viewer/main/.github/icon.png" alt="Image Viewer" width="96" height="96">
</p>

<h1 align="center">Image Viewer for Windows</h1>

<p align="center">Simple image viewer for Windows.</p>

<p align="center">
  <a href="https://github.com/dragonofmercy/image-viewer/releases/latest"><img src="https://badgen.net/github/release/dragonofmercy/image-viewer/stable?icon=github" alt="Latest release"></a>
  <a href="https://github.com/dragonofmercy/image-viewer/releases"><img src="https://badgen.net/github/assets-dl/dragonofmercy/image-viewer?icon=github" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://badgen.net/github/license/dragonofmercy/image-viewer" alt="License"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-stable-DEA584?logo=rust&logoColor=white" alt="Rust"></a>
  <a href="https://www.microsoft.com/windows"><img src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6?logo=windows&logoColor=white" alt="Platform"></a>
  <a href="https://ko-fi.com/dragonofmercy"><img src="https://img.shields.io/badge/Donate-Ko--fi-FF5E5B?logo=kofi&logoColor=white" alt="Donate"></a>
</p>

Image extensions supported: jpg, jpeg, jfif, bmp, png, gif, tif, tiff, tga, ico, webp, svg, jxl (JPEG XL), avif, heic and heif. Nothing to install: every format is decoded by the app itself.

![](/.github/screen.webp)

## Features

- Browse the images of a folder in natural order, with the next one loaded in advance
- Zoom from 10% to 1000%, fit to window or actual size, drag to pan, fullscreen
- Animated GIF, WebP and PNG playback, and a picker for each size stored in an ICO file
- Crop (free, original proportions, 1:1, 16:9, 16:10 or 4:3), rotate and flip
- Save as JPEG, PNG, WebP, BMP, GIF, TIFF, TGA or JPEG XL, with adjustable JPEG and WebP quality. Animations stay animated in GIF, WebP and PNG
- EXIF data and color profile kept when saving as JPEG, PNG or WebP
- Copy and paste images through the clipboard, or drop a file on the window to open it
- Print, delete to the recycle bin, and a file information panel with the shooting details of photos (camera, lens, settings, date taken, location on a map)
- Open the image in an external editor of your choice (Paint by default), and see it reloaded when the file changes on disk
- Light and dark themes, optional checkerboard behind transparent images
- Available in English, French, German, Spanish, Italian, Portuguese (Brazil), Russian and Simplified Chinese
- Added to the Windows "Open with" menu without changing your default apps

## How to build

**Requirements**: Windows 10 1809 or later (x64) and the [Rust](https://rustup.rs/) stable toolchain for MSVC (Visual Studio Build Tools with the C++ workload).

```pwsh
cargo build --release
```

The runnable exe is `target\release\ImageViewer.exe`. The DLLs from `native\` must stay next to the exe: the C++ runtime is needed to start the app, libheif to open heic, heif and avif files, libjxl to save as JPEG XL.

Before you open a pull request, run `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --check`.

## How to install

**Requirements**: Windows 10 1809 or later (x64). The app is self-contained, nothing to install first.

1. Download `ImageViewer-X.Y.Z-setup.exe` from the [latest release](https://github.com/dragonofmercy/image-viewer/releases).
2. Run it. Windows SmartScreen will warn that the file is not signed - click **More info** then **Run anyway**.
3. The installer puts the app in `%LOCALAPPDATA%\Programs\Image Viewer\`, adds a Start Menu shortcut and launches the app when done. It replaces an older copy installed with the previous `Setup.exe` and keeps your settings.
4. The app checks for updates and shows a notification when a new version is available. Download and install it from the notification, or with the **Check for updates** button in the About dialog. The update is a signed setup that is verified before it runs.

A portable zip (`ImageViewer-X.Y.Z-portable.zip`) is also published with each release: unzip it anywhere and run it, without updates or file associations. To uninstall, use **Settings > Apps > Installed apps > Image Viewer > Uninstall**.

## Credits

This project stands on the shoulders of these open-source libraries:

- [Slint](https://slint.dev/) - the user interface toolkit, used under the Slint Royalty-free license
- [image](https://github.com/image-rs/image) - image decoding, encoding and processing
- [jxl-oxide](https://github.com/tirr-c/jxl-oxide) - JPEG XL decoding
- [resvg](https://github.com/linebender/resvg) - SVG rendering
- [libheif](https://github.com/strukturag/libheif) - HEIC, HEIF and AVIF support, with [libde265](https://github.com/strukturag/libde265) (HEVC decoding), [dav1d](https://code.videolan.org/videolan/dav1d) and [aom](https://aomedia.googlesource.com/aom/) (AV1)
- [libjxl](https://github.com/libjxl/libjxl) with [Brotli](https://github.com/google/brotli) - JPEG XL encoding
- [NSIS](https://nsis.sourceforge.io/) - installer

Their licenses are listed in the app, under **About > Third-party licenses**.

## AI disclaimer

This application is developed with the help of [Claude Code](https://claude.com/claude-code),
an AI coding assistant. I decide what gets built and review the changes, and every
feature is tested by hand by me before it is released.

## Support

If this project helps to increase your productivity, you can give me a cup of coffee :)

<a href="https://ko-fi.com/dragonofmercy"><img src="https://cdn.ko-fi.com/cdn/kofi2.png?v=3" alt="Donate" width="160"></a>
