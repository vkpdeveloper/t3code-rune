# T3 Code Rune

A native desktop client for coding agents. It comes with a local T3 Code server.
**This is an unofficial fork. T3 Tools, Inc. does not make, maintain or endorse it.**

## Install

On Linux x64 or a Mac, run this in a terminal:

```sh
curl -fsSL https://raw.githubusercontent.com/vkpdeveloper/t3code-rune/main/install.sh | sh
```

On a Mac the app then opens without a trip to **Privacy & Security**. Linux needs glibc 2.39 or newer, such as Ubuntu 24.04.

Or download a package from [Releases](https://github.com/vkpdeveloper/t3code-rune/releases):

- **Linux x64** (Ubuntu 24.04 or compatible) - Run `sudo apt install ./t3-code-rune-*.deb` or make the AppImage executable with `chmod +x *.AppImage` and open it.
- **Mac** (macOS 13 or newer) - Get the `arm64` DMG for Apple silicon or the `x64` DMG for Intel. Open it and drag the app to Applications. macOS may block it. If you trust the download, try opening it once, then choose **System Settings > Privacy & Security > Open Anyway**.
- **Windows x64** - Run the unsigned .exe installer. If SmartScreen warns about an unknown publisher, verify that the file came from this repository’s Releases page. If you trust it, select **More info** and then **Run anyway**.

Rune checks for new versions in the background. Click **Update available** in the sidebar or **View update** in **Settings > About** to read the release notes. Choose **Update** to download or **Cancel** to keep your current version. For Rune alone, choose when to restart after the download. For a combined update, choose **Later** during the countdown to postpone the restart. Versions before 0.1.3 do not update, so install a newer one by hand once.

Data goes in `~/.t3-code-rune` unless you set `T3CODE_HOME`. To bring in your threads from the official app, go to Settings > Projects > Copy threads from T3 Code. The first time, this also copies your settings. It only reads the official data in `~/.t3`. The app can handle `t3code://` links. Check your default handler if you also use the official app.

## Build

Install Git, Rust with rustup, [Vite+](https://viteplus.dev/) and Node.js 26.15.1.
On Mac install Xcode. On Windows use Git Bash with MSVC Build Tools and NSIS on PATH.
On Ubuntu install `build-essential pkg-config cmake libasound2-dev libfontconfig-dev libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libvulkan-dev imagemagick`.

```sh
(cd apps/desktop-rune && cargo build --release --locked)
scripts/build-server.sh
scripts/package.sh
```

The first build also downloads Zig and builds Ghostty's terminal library with it, which takes a few minutes. The result stays in `~/.cache/t3-code-rune`.

Packages go in `out/`. Linux also builds an AppImage when `appimagetool` is on PATH.
The server script fetches the [pinned fork](scripts/server-rev) for its matching bot features. It then applies [the patches](scripts/server-patches) that the pinned commit does not have yet. It packages Node and the server without the web UI. For development, build the server once, then run `cargo run --locked` in `apps/desktop-rune`.

## Licence

Based on [T3 Code](https://github.com/pingdotgg/t3code), copyright 2026 T3 Tools Inc.
The [MIT licence](LICENSE) covers the source code only. T3 names, logos and branding belong to T3 Tools, Inc. Third-party assets and software retain their own licences.

## Privacy

T3 Code Rune does not send usage data: it starts its server with `T3CODE_TELEMETRY_ENABLED=false`. If you sign in to T3 Connect, you use a service run by T3 Tools, Inc., and [their privacy policy](https://t3.codes/privacy-policy) applies.
