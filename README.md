# openGym Server (unofficial)

Runs [openGym](https://github.com/DuarteSantos8/openGym) on your own computer: macOS, Windows or
Linux. A tray icon shows whether it's up, a command line does the rest, and the server starts with
the computer. Your phone reaches it through [Tailscale](https://tailscale.com).

This is not part of openGym and not made by its authors.

Work in progress: no release yet.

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
