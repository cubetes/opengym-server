# openGym Server (unofficial)

Runs [openGym](https://github.com/DuarteSantos8/openGym) and
[openNutrition](https://github.com/DuarteSantos8/openNutrition) on your own computer: macOS, Windows
or Linux. The server starts with the computer. An icon shows whether it is up. Your phone reaches it
through [Tailscale](https://tailscale.com).

This is not part of openGym or openNutrition and not made by their authors.

Download it from [Releases](https://github.com/cubetes/opengym-server/releases). Early version: on Windows
and Linux it is tested by the automated build only, not yet on a real desktop.

## Install

### Mac

1. Open the `.dmg` and drag **openGym Server** to Applications.
2. Open it from Applications. The app isn't notarised by Apple, so macOS stops it the first time.
   Open **System Settings → Privacy & Security**, scroll down, and click **Open Anyway**.
3. A page opens in your browser and shows each set-up step as it runs.

### Windows

1. Unzip the `.zip` anywhere, for example in Downloads.
2. Open the **openGym Server** folder and run `opengym-server-tray.exe`.
   Windows SmartScreen may warn that the app is unknown. Click **More info**, then **Run anyway**.
3. Set-up copies the app to `%LOCALAPPDATA%\Programs\openGym Server`. After that you can delete the
   unzipped folder.

The panel uses Microsoft Edge WebView2. It is part of Windows 10 and 11.

### Linux

1. Unpack the `.tar.gz`: `tar -xzf openGym-Server-*-linux-x64.tar.gz`
2. With a desktop: run `opengym-server/opengym-server-tray`. Without a screen: see
   [Computers without a screen](#computers-without-a-screen).
3. Set-up copies the app to `~/.local/share/opengym-server/app` and puts the `opengym-server`
   command in `~/.local/bin`.

The icon and panel need two system libraries. On Debian and Ubuntu:

```
sudo apt install libwebkit2gtk-4.1-0 libayatana-appindicator3-1
```

The server starts as a systemd user service. If set-up asks for it, run
`sudo loginctl enable-linger $USER` once, so the server also starts when nobody is logged in.

## First run

Set-up runs once and shows its progress in the browser:

- It writes your settings. The server uses ports 3000 and 8080, or the next free ones if those are
  taken.
- It sets the server, and the icon, to start with the computer.
- It starts the server and waits for it to answer.
- It downloads the exercise pictures from openGym.

At the end it opens openGym. Turn on phone access before you create your account (see below), so the
account is made at the address your phone will use.

## Everyday use

Click the icon for its panel. It shows whether openGym is up, the last sync from your phone, the last
backup, and phone access. Its buttons open openGym, restart or start the server, and show the log.
Right-click the icon for the same as a menu. On Linux the icon only has the menu; its first item,
**Open panel…**, opens the panel.

The gear in the panel (or **Settings…** in the menu) opens the settings: the server's name, who can
make an account and how people sign in, what admins can see, and the activity log. **Open** next to
Admin dashboard goes to openGym's own admin page, for people, roles and invite codes. Saving restarts
openGym. Every other option is in the settings file (**Edit settings file…**); openGym's README lists
them.

The command line does the same and more:

```
opengym-server setup [--headless|--local] [--yes]
opengym-server status [--json]
opengym-server start | stop | restart
opengym-server logs [-f]
opengym-server backup
opengym-server phone on [--yes]
opengym-server coach-runtime install | remove | status
opengym-server update
opengym-server uninstall [--yes]
opengym-server open
```

`--yes` answers a step's question for you, for scripts.

## Phone access

Your phone reaches the server through Tailscale, a private network between your own devices.

1. Install Tailscale on the computer and on your phone, and sign in on both with the same account.
2. In the Tailscale admin console, turn on HTTPS.
3. Click **Turn on…** next to Phone in the panel, or run `opengym-server phone on`.

This publishes openGym inside your Tailscale network at an address like
`https://your-computer.your-tailnet.ts.net`. Only your own signed-in devices can open it. Open that
address on your phone and create your account there.

## openNutrition

openNutrition tracks what you eat: meals, a barcode scanner, supplements and body weight. It runs
next to openGym, with its own database (PostgreSQL, shipped with the app) and about 13,600 foods
built in. After set-up or the update to 3.0.0 it sets itself up; the panel's **Nutrition** row says
how it is and opens it.

- **Phone:** with phone access on, it gets its own address on the same computer name, with its own
  port, like `https://your-computer.your-tailnet.ts.net:8443`. Use that address in the openNutrition
  app or your phone's browser. The first account you make becomes its admin; nobody else can sign up
  unless you invite them.
- **Linking the two:** in openNutrition, Settings → Connected apps → Link openGym shows a code. In
  openGym, Settings → Integrations → Sister apps → openNutrition: enter openNutrition's address and
  the code. openGym then shows your nutrition; openNutrition reads your body weight from openGym.
- **Photo analysis:** off until you turn it on in openNutrition's settings with your own AI key.
- **Food lookups:** barcodes and some searches ask Open Food Facts and the NIH supplement database
  on the internet. The app identifies itself to them by this project's address, never yours.

## Computers without a screen

On a Linux computer with no desktop, set-up runs in the terminal:

```
opengym-server/opengym-server setup --headless
```

This mode needs Tailscale, because the phone is the only way in. There is no icon.

## Update

The icon looks for a new release once a day and downloads it by itself. When it is ready, the panel
shows **Update** with the new version: click **Install…**, then **Install now**. openGym can't be
reached for about a minute while it installs, then the new icon comes back. Your data is not touched.

Without a screen, `opengym-server update` does the same in the terminal. On Windows, run it by its
full path from any folder outside the app's (Windows can't replace a folder a window is open in):

- cmd: `"%LOCALAPPDATA%\Programs\openGym Server\opengym-server.exe" update`
- PowerShell: `& "$env:LOCALAPPDATA\Programs\openGym Server\opengym-server.exe" update`

The update continues in a window of its own, and closes the icon while it replaces the app, then
starts it again. It doesn't run over SSH on Windows: use **Install…** in the panel, or run it at the
computer.

Every release is signed. The app installs an update only when its signature and checksum match, and
only when it is newer than the one you have.

Version 1.4.6 build 14 and older can't update themselves: install the new version once by hand, as
on the first install (Mac: drag it to Applications and replace the old one; Windows and Linux: unpack
it and run its `opengym-server-tray`). If the icon is already running, it hands over to the new one.

## Your data and backups

| | Data | Backups | Logs |
|---|---|---|---|
| Mac | `~/Library/Application Support/openGym Server` | iCloud Drive `Backups/openGym Server`, or `backups` in the data folder without iCloud Drive | `~/Library/Logs/openGym Server` |
| Windows | `%APPDATA%\openGym Server` | `backups` in the data folder | `%LOCALAPPDATA%\openGym Server\logs` |
| Linux | `~/.local/share/opengym-server` | `backups` in the data folder | `~/.local/state/opengym-server` |

The server makes one backup a day and keeps the newest 14. `opengym-server backup` makes today's
backup now. Each day's backup holds openGym's data and `nutrition.dump`, openNutrition's database;
a day counts only when both are there. Before a new openNutrition version first runs, its database is
also saved as `nutrition-before-<version>.dump` (the last 3 are kept), and openNutrition waits until
that has worked.

To put openNutrition's database back from a backup, run
`opengym-server restore-nutrition <file>.dump`. It stops the server, replaces the database with the
backup's, and starts the server again. openGym's data is a plain copy: stop the server and copy a
day's folder back over `data`.

## Remove

Click **Uninstall…** in the panel or the menu, or run `opengym-server uninstall`. It asks first, then:

- turns off phone access,
- stops the server,
- removes the start entries,
- removes the app.

Your workouts stay in the data folder, with the backups. Delete that folder yourself if you want
them gone.

## Building

Mac: `build/build-macos.sh v1.4.6` makes `out/openGym-Server-<app version>-<n>-macos-arm64.dmg`.
Needs Rust, Node 26 and Xcode's command line tools.

The tray and menu bar icons are pixel art for each system and size, in `app/assets/tray/`.
To change them, edit and run `python3 build/tray-icons.py` (needs `rsvg-convert` and ImageMagick): it
redraws every icon and checks contrast and sharpness.

All four packages (Mac, Windows, Linux x64 and arm64) are built and tested by
`.github/workflows/build.yml`.

Tests: `cargo test --manifest-path app/Cargo.toml --features tray` and
`node --test test/*.test.mjs`.

## Releases

openGym Server has its own version (`version` in `app/Cargo.toml`, 2.0.0 onwards); the openGym
version it runs is `build/OPENGYM_TAG`. A release is tagged `v<version>-<build>`, the build being the
CI run number, for example `v2.0.1-27`: openGym Server 2.0.1 (build 27). Every release needs a new
version; the release job refuses one that is already out.

`.github/workflows/release.yml` runs once a day. When openGym has a newer release, it commits that
tag with the next patch version (2.0.0 → 2.0.1) and starts `build.yml` with `release` on; that build
publishes a release only if every test passes. A version on `main` that isn't released yet (its
build failed, or it was raised by hand) is built again by the next daily run, until it is out.

To release a change to this app, raise the version (2.0 → 2.1 for a feature; 3.0 when an update
needs care), write what changed under `## <version>` in `CHANGELOG.md`, push, then run `build.yml`
on `main` with `release` on (or let the daily run do it). The release job refuses a version without
its section, and one that runs a newer openGym without the line `- New: runs openGym <version>.`
(the daily run writes that line itself). The same lines are the release page's "What's new" and the
app's "What's new" note after an update.

The release job signs `SHA256SUMS` with the `UPDATE_SIGNING_KEY` secret (an Ed25519 key in PEM). It
refuses to sign unless that key matches `RELEASE_KEY_HEX` in `app/src/update.rs`, the public key
every install trusts. Lost key: put a new public key in `app/src/update.rs` and a new secret; every
install then needs one update by hand.

## Licence

AGPL-3.0-or-later, the same as openGym and openNutrition. See `LICENSE`. PostgreSQL ships under the
PostgreSQL licence (`postgres/LICENSE` in the app).
