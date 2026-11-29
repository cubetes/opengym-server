# openGym Server (unofficial)

Runs [openGym](https://github.com/DuarteSantos8/openGym) on your own computer: macOS, Windows or
Linux. A tray icon shows whether it's up, a command line does the rest, and the server starts with
the computer. Your phone reaches it through [Tailscale](https://tailscale.com).

This is not part of openGym and not made by its authors.

Work in progress: no release yet.

Click the icon for its panel: whether openGym is up, the last sync and backup, phone access, and
buttons to open, restart or start it. Right-click for the same as a menu. On Linux the icon only has
the menu; its first item opens the panel.

The panel uses the system's web view: built into macOS and Windows 10/11 (WebView2); on Linux it
needs WebKitGTK (`libwebkit2gtk-4.1-0` on Debian and Ubuntu). A computer without a screen doesn't
need it.

## Command line

```
opengym-server setup [--headless|--local] [--yes]
opengym-server status [--json]
opengym-server start | stop | restart
opengym-server logs [-f]
opengym-server backup
opengym-server phone on [--yes]
opengym-server update
opengym-server uninstall [--yes]
opengym-server open
```

`--headless` is for a computer without a screen. It needs Tailscale.

## Building

Mac: `build/build-macos.sh v1.4.5` makes `out/openGym-Server-<version>-<n>-macos-arm64.dmg`.
Needs Rust, Node 26 and Xcode's command line tools.

All four packages (Mac, Windows, Linux x64 and arm64) are built and tested by
`.github/workflows/build.yml`.

Tests: `cargo test --manifest-path app/Cargo.toml` and `node --test test/`.

## Licence

AGPL-3.0-or-later, the same as openGym. See `LICENSE`.
