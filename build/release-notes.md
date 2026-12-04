openGym Server {VERSION} runs [openGym {OPENGYM}](https://github.com/DuarteSantos8/openGym/releases/tag/v{OPENGYM}) on your own computer. Unofficial: not part of openGym and not made by its authors.

## What's new

- **openGym {OPENGYM}.** What changed in openGym is in [its own release notes](https://github.com/DuarteSantos8/openGym/releases/tag/v{OPENGYM}).

| System | Download |
|---|---|
| Mac (Apple silicon) | `openGym-Server-{BUILD}-macos-arm64.dmg` |
| Windows (x64) | `openGym-Server-{BUILD}-windows-x64.zip` |
| Linux (x64) | `openGym-Server-{BUILD}-linux-x64.tar.gz` |
| Linux (arm64) | `openGym-Server-{BUILD}-linux-arm64.tar.gz` |

**Updating:** a running openGym Server downloads this by itself and shows **Install…** in its panel; one click installs it. Without a screen, run `opengym-server update`. Version 1.4.6 build 14 and older can't do this yet: install this one the same way as the first time ([README](https://github.com/cubetes/opengym-server#update)). Your data is not touched.

`SHA256SUMS` lists every package's checksum and `SHA256SUMS.sig` signs that list; the app checks both before it installs an update.

The app isn't signed with an Apple or Microsoft certificate:

- Mac: the first time, open **System Settings → Privacy & Security** and click **Open Anyway**.
- Windows: SmartScreen warns about an unknown app. Click **More info**, then **Run anyway**.

## What's been tested

- Every package is installed, set up, used (an account is created and a workout saved), updated the
  way the panel's Install… does it, and removed by the automated build on macOS, Windows, Linux x64
  and Linux arm64.
