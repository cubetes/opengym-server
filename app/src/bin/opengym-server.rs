// The command line: set-up, status, start/stop, logs, backups, phone access, update, uninstall, and
// `run`, the supervisor the OS starts.
use opengym_server::coach_runtime::{self, RuntimeState};
use opengym_server::flows::{self, Mode};
use opengym_server::paths::{Os, Paths};
use opengym_server::status::{self, Nutrition, State};
use opengym_server::steps::run_in_terminal;
use opengym_server::{autostart, backup, cmd, settings, supervisor, update};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HELP: &str = "openGym Server (unofficial): runs openGym and openNutrition on this computer.

  opengym-server setup [--headless|--local] [--yes]   first run: settings, start entry, pictures
  opengym-server status [--json]     running? version, last sync, last backup, phone address, update
  opengym-server start | stop | restart
  opengym-server logs [-f]           print the server log (-f: keep following it)
  opengym-server backup              make today's copy of your data now
  opengym-server restore-nutrition <file>.dump   put openNutrition's database back from a backup
  opengym-server phone on [--yes]    phone access through Tailscale Serve
  opengym-server coach-runtime install | remove | status   optional Claude Code AI Coach runtime
  opengym-server update              install the newest release (or, after new app files are in place, restart onto them);
                                     on Windows it continues in a window of its own
  opengym-server uninstall [--yes]   stop, remove start entries and phone access; keeps your data
  opengym-server open                open openGym in the browser
  opengym-server run                 the server itself (the computer starts it; not for people)

--headless: for a computer without a screen; needs Tailscale. --yes answers the question a step asks.
";

fn usage() -> i32 {
    eprint!("{HELP}");
    2
}

fn said(r: Result<(), String>, ok: &str) -> i32 {
    match r {
        Ok(()) => {
            println!("{ok}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn status(p: &Paths, json: bool) -> i32 {
    let s = status::read(p);
    let running = autostart::is_running(p);
    if json {
        let mut v = serde_json::to_value(&s).expect("status is JSON");
        v["running"] = running.into();
        println!("{v}");
        return 0;
    }
    println!(
        "{}",
        match (&s.state, &s.problem) {
            (State::Up, _) => "openGym is running".to_string(),
            (State::Partial, Some(problem)) => format!("openGym is partly running: {problem}"),
            (State::Partial, None) => "openGym is partly running".to_string(),
            (State::Down, _) if running => "openGym is starting, or not answering".to_string(),
            (State::Down, _) => "openGym is not running".to_string(),
        }
    );
    // The copy whose files are read, not necessarily this program (run from source: no build.txt).
    let app = s.build.as_deref().map_or_else(|| env!("CARGO_PKG_VERSION").to_string(), status::build_label);
    let nut = s.nutrition_version.as_deref().map_or(String::new(), |v| format!(" · openNutrition {v}"));
    println!("Version {app} · openGym {}{nut} · Unofficial server", s.version);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    println!("Last sync: {}", s.last_sync.map_or("never".into(), |t| status::ago(t, now)));
    println!("Last backup: {}", s.last_backup.as_deref().unwrap_or("none yet"));
    println!("Phone: {}", s.phone.as_deref().unwrap_or("off (turn it on with: opengym-server phone on)"));
    if let Some(n) = &s.nutrition {
        let state = match n {
            Nutrition::Up => match &s.nutrition_address {
                Some(a) => format!("running ({a})"),
                None => "running".to_string(),
            },
            Nutrition::NotSetUp => "not set up".to_string(),
            Nutrition::Down => "stopped".to_string(),
            Nutrition::Held(why) => why.clone(),
        };
        println!("Nutrition: {state}");
    }
    if let Some(u) = s.update {
        // The icon offers Install only once the update is downloaded and checked.
        let how = if s.update_ready { "Install it from the icon, or run" } else { "Run" };
        println!("Update available: {}. {how}: opengym-server update", status::build_label(&u));
    }
    if let Some(f) = s.flow_problem {
        println!("{f}");
    }
    0
}

fn tail(file: &Path, lines: usize) {
    let text = fs::read_to_string(file).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    println!("== {} ==", file.display());
    for l in &all[all.len().saturating_sub(lines)..] {
        println!("{l}");
    }
}

fn logs(p: &Paths, follow: bool) -> i32 {
    let (api, web) = (p.logs.join("api.log"), p.logs.join("web.log"));
    if !api.exists() && !web.exists() {
        eprintln!("No log yet in {}.", p.logs.display());
        return 1;
    }
    tail(&api, 40);
    tail(&web, 40);
    if !follow {
        return 0;
    }
    println!("== following {} (Ctrl-C to stop) ==", api.display());
    let mut at = fs::metadata(&api).map_or(0, |m| m.len());
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let len = fs::metadata(&api).map_or(0, |m| m.len());
        if len < at {
            at = 0; // rotated: the new file starts from the top
        }
        let mut buf = Vec::new();
        if len > at && fs::File::open(&api).and_then(|mut f| f.seek(SeekFrom::Start(at)).and_then(|_| f.read_to_end(&mut buf))).is_ok() {
            at += buf.len() as u64;
            let _ = std::io::stdout().write_all(&buf);
            let _ = std::io::stdout().flush();
        }
    }
}

fn backup_now(p: &Paths) -> i32 {
    if !p.data().is_dir() {
        println!("Nothing to back up yet: openGym has no data.");
        return 0;
    }
    let today = chrono::Local::now().date_naive();
    let dest = p.backups.join(today.format("%Y-%m-%d").to_string());
    let existed = dest.exists();
    match backup::daily_backup(p, today) {
        Ok(()) if existed => println!("Today's copy is already there: {}", dest.display()),
        Ok(()) => println!("Copied to {}", dest.display()),
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    }
    0
}

fn coach_runtime_cmd(p: &Paths, sub: &str) -> i32 {
    match sub {
        "status" => {
            match coach_runtime::status(p) {
                RuntimeState::Unsupported { reason } => println!("{reason}"),
                RuntimeState::Unavailable => println!("This build has no Claude Code runtime manifest."),
                RuntimeState::NotInstalled { wanted } => println!("Claude Code runtime is not installed (v{wanted} available). Run: opengym-server coach-runtime install"),
                RuntimeState::Installed { version } => println!("Claude Code runtime v{version} is installed."),
                RuntimeState::UpdateAvailable { installed, wanted } => {
                    println!("Claude Code runtime v{installed} is installed (v{wanted} available). Run: opengym-server coach-runtime install");
                }
            }
            0
        }
        "install" => match coach_runtime::install(p, &mut |msg| println!("{msg}")) {
            Ok(ver) => {
                if autostart::is_running(p) {
                    if let Err(e) = autostart::restart(p) {
                        eprintln!("Claude Code runtime v{ver} installed, but restarting the server failed: {e}");
                        return 1;
                    }
                    println!("Claude Code runtime v{ver} is installed, and the server restarted.");
                } else {
                    println!("Claude Code runtime v{ver} is installed.");
                }
                0
            }
            Err(e) => fail(&e),
        },
        "remove" => match coach_runtime::remove(p) {
            Ok(()) => {
                if autostart::is_running(p)
                    && let Err(e) = autostart::restart(p)
                {
                    eprintln!("Claude Code runtime removed, but restarting the server failed: {e}");
                    return 1;
                }
                println!("Claude Code runtime removed.");
                0
            }
            Err(e) => fail(&e),
        },
        _ => usage(),
    }
}

fn open(p: &Paths) -> i32 {
    let Ok(env) = fs::read_to_string(p.env_file()) else {
        eprintln!("There are no settings yet. Run `opengym-server setup` first.");
        return 1;
    };
    let url = settings::address(&env);
    said(cmd::open_url(&url).map_err(|e| format!("Couldn't open {url}: {e}")), &url)
}

fn setup(p: &Paths, flags: &[&str]) -> i32 {
    let (mut mode, mut yes) = (None, false);
    for f in flags {
        match (*f, mode) {
            ("--headless", None) => mode = Some(Mode::Headless),
            ("--local", None) => mode = Some(Mode::Local),
            ("--yes", _) if !yes => yes = true,
            _ => return usage(),
        }
    }
    let mode = mode.unwrap_or_else(|| Mode::default_for(Os::current(), &|k| std::env::var(k).ok()));
    let code = run_in_terminal(&flows::setup(p, mode), yes);
    // openNutrition's set-up is its own flow: openGym is ready even if it fails.
    if code == 0 && flows::nutrition_needed(p) { run_in_terminal(&flows::nutrition(p), yes) } else { code }
}

/// `[]`, `--after <pid>` or `--then-icon --after <pid>`: (start the icon after, wait for this pid).
fn update_flags(f: &[&str]) -> Option<(bool, Option<u32>)> {
    match f {
        [] => Some((false, None)),
        ["--after", pid] => Some((false, Some(pid.parse().ok()?))),
        ["--then-icon", "--after", pid] => Some((true, Some(pid.parse().ok()?))),
        _ => None,
    }
}

fn update(p: &Paths, flags: &[&str]) -> i32 {
    let Some((icon, after)) = update_flags(flags) else { return usage() };
    if cfg!(windows) && !update::is_staged(p) && inside(std::env::current_dir().ok(), &p.install) {
        let exe = p.install.join("opengym-server.exe");
        eprintln!(
            "Windows can't replace the app's folder while a window is open in it. Leave it first, then run the app by its full path:\n  cd \\\n  \"{0}\" update      (PowerShell: & \"{0}\" update)",
            exe.display()
        );
        return 1;
    }
    // Started in a window of its own by `opengym-server update` on Windows: keep the result on screen.
    // Only the window update_in_own_window opens carries this mark. 1.4.6's CLI also passes --after,
    // but its update shares the user's own terminal, where an Enter prompt would take their input.
    // Over SSH nobody can press Enter (the refusal below covers it; this is a second guard).
    let own_window = cfg!(windows) && std::env::var_os(UPDATE_WINDOW).is_some() && !icon && std::env::var_os("SSH_CONNECTION").is_none();
    let finish = |code: i32| {
        if own_window {
            println!("{}", if code == 0 { "Done. Press Enter to close this window." } else { "Press Enter to close this window." });
            let _ = std::io::stdin().read_line(&mut String::new());
        }
        code
    };
    if let Some(pid) = after {
        // The icon quits once it has started us; Windows can't move its folder while it runs.
        // One that hangs is stopped, or it would stay beside the new icon.
        if !update::wait_gone(pid, Duration::from_secs(30)) {
            eprintln!("The old icon didn't quit, so it was stopped.");
            cmd::kill(pid);
            update::wait_gone(pid, Duration::from_secs(10));
        }
    }
    // A downloaded copy installs from update/: it holds the download lock meanwhile, so the icon
    // neither downloads over it nor clears it. The copy that started it may still hold it briefly.
    let _lock = if update::is_staged(p) {
        match update::wait_for_lock(&p.root, Duration::from_secs(30)) {
            Ok(lock) => Some(lock),
            Err(e) => {
                eprintln!("{e}");
                if icon {
                    flows::start_icon(p);
                }
                return finish(1);
            }
        }
    } else {
        None
    };
    // Windows ends what an SSH session starts when it closes, and an icon can't come back on the
    // desktop from there: over SSH, refuse before anything is stopped. Not only the installed CLI: an
    // older one (1.4.6) starts the downloaded copy over SSH too. Only the icon passes --then-icon,
    // and it never runs over SSH.
    if cfg!(windows) && !icon && std::env::var_os("SSH_CONNECTION").is_some() {
        eprintln!("On Windows the update can't run over SSH: it would close the icon on the desktop and stop when the session ends. Use Install… in the icon's panel, or run this at the computer.");
        return 1;
    }
    if flags.is_empty() && !update::is_staged(p) && p.resources == flows::installed_resources(p) && let Some(code) = newest_release(p) {
        return code;
    }
    // Windows: a running icon holds the app's folder, which can't be replaced then. Started from the
    // command line, the update stops it and starts it again afterwards.
    let installed_icon = Paths { resources: flows::installed_resources(p), ..p.clone() }.exe("opengym-server-tray");
    let icon = icon || (cfg!(windows) && update::is_staged(p) && cmd::kill_program(&installed_icon) > 0);
    // Mac: an update that points the login items at this copy closes the old copy's icon.
    let icon_was_up = cfg!(target_os = "macos") && cmd::is_running(&installed_icon);
    let code = run_in_terminal(&flows::upgrade(p), false);
    if code != 0 {
        // Never leave the server stopped.
        let _ = autostart::start(&Paths { resources: flows::installed_resources(p), ..p.clone() });
    }
    // An icon that starts next sets openNutrition up itself; without one, it's done here. Its result
    // doesn't fail the update: openGym is updated either way.
    if code == 0 && !icon && !icon_was_up && flows::nutrition_needed(p) {
        let _ = run_in_terminal(&flows::nutrition(p), false);
    }
    if icon {
        flows::start_icon(p);
    } else if icon_was_up {
        // Where the app lives now (the login items may point at this copy since the update).
        let now = Paths::current();
        if !cmd::is_running(&Paths { resources: flows::installed_resources(&now), ..now.clone() }.exe("opengym-server-tray")) {
            flows::start_icon(&now);
        }
    }
    finish(code)
}

/// `dir` is `folder` or inside it, comparing the real paths (Windows paths differ in case and form).
fn inside(dir: Option<PathBuf>, folder: &Path) -> bool {
    let real = |d: &Path| fs::canonicalize(d).unwrap_or_else(|_| d.to_path_buf());
    dir.is_some_and(|d| real(&d).starts_with(real(folder)))
}

/// From the installed copy: download and check the newest release, then run its own `update`.
/// None: nothing to download, so the installed files are restarted onto as before.
fn newest_release(p: &Paths) -> Option<i32> {
    let build = fs::read_to_string(p.resources.join("build.txt")).ok().map(|b| b.trim().to_string())?;
    let installed = fs::read_to_string(p.root.join(".installed-build")).ok().map(|b| b.trim().to_string());
    let Some(latest) = update::latest() else {
        if installed.as_deref() == Some(build.as_str()) {
            eprintln!("Couldn't reach GitHub to look for a newer release. Check the internet connection and try again.");
            return Some(1);
        }
        return None;
    };
    if !update::newer_build(&latest.build, &build) {
        if installed.as_deref() == Some(build.as_str()) {
            println!("openGym Server is up to date ({}).", status::build_label(&build));
            return Some(0);
        }
        return None;
    }
    println!("Downloading openGym Server {}…", status::build_label(&latest.build));
    let key = update::unhex(update::RELEASE_KEY_HEX).expect("the release key is hex");
    if let Err(e) = update::stage(p, &latest, &key) {
        eprintln!("{e}");
        return Some(1);
    }
    let Some(s) = update::staged(p) else {
        eprintln!("The downloaded update is gone. Run this again.");
        return Some(1);
    };
    if cfg!(windows) {
        return Some(update_in_own_window(p, &s));
    }
    let mut c = std::process::Command::new(s.exe("opengym-server"));
    // Never in the app's folder: Windows can't replace a folder a program has as its current one.
    c.arg("update").current_dir(&p.root);
    Some(c.status().map_or_else(|e| fail(&format!("Couldn't start the update: {e}")), |st| st.code().unwrap_or(1)))
}

/// Set on the update that runs in a window of its own (passed on by `start`).
const UPDATE_WINDOW: &str = "OPENGYM_UPDATE_WINDOW";

/// Windows can't move a folder whose program runs, so we quit and the downloaded copy's update
/// waits for us. It runs in a window of its own (closing this one can't stop it halfway): `start`
/// gives it its own console, which a child sharing our handles wouldn't get.
#[cfg(windows)]
fn update_in_own_window(p: &Paths, staged: &Paths) -> i32 {
    use std::os::windows::process::CommandExt;
    let line = format!("/C start \"openGym Server update\" \"{}\" update --after {}", staged.exe("opengym-server").display(), std::process::id());
    match std::process::Command::new("cmd").raw_arg(line).env(UPDATE_WINDOW, "1").current_dir(&p.root).status() {
        Ok(st) if st.success() => {
            println!("The update continues in a new window. Check there that it finishes.");
            0
        }
        Ok(_) => fail("Couldn't start the update."),
        Err(e) => fail(&format!("Couldn't start the update: {e}")),
    }
}

#[cfg(not(windows))]
fn update_in_own_window(_p: &Paths, _staged: &Paths) -> i32 {
    unreachable!("Windows only")
}

fn fail(e: &str) -> i32 {
    eprintln!("{e}");
    1
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let p = Paths::current();
    // Windows, Linux: once installed, every other command works on the installed copy.
    let q = Some(flows::installed(&p)).filter(|q| q.exe("opengym-server").exists()).unwrap_or_else(|| p.clone());
    let yes = |rest: &[&str]| match rest {
        [] => Some(false),
        ["--yes"] => Some(true),
        _ => None,
    };
    let code = match a.as_slice() {
        ["--help" | "-h" | "help"] => {
            print!("{HELP}");
            0
        }
        ["setup", flags @ ..] => setup(&p, flags),
        ["status"] => status(&q, false),
        ["status", "--json"] => status(&q, true),
        ["start"] => said(autostart::start(&q), "openGym Server is running."),
        ["stop"] => said(autostart::stop(&q), "openGym Server is stopped."),
        ["restart"] => said(autostart::restart(&q), "openGym Server restarted."),
        ["logs"] => logs(&q, false),
        ["logs", "-f"] => logs(&q, true),
        ["backup"] => backup_now(&q),
        ["restore-nutrition", file] => said(backup::restore_nutrition(&q, Path::new(file)), "openNutrition's database is back from the backup, and the server is running again."),
        ["phone", "on", rest @ ..] => yes(rest).map_or_else(usage, |y| run_in_terminal(&flows::phone(&q, y), y)),
        ["coach-runtime", sub @ ("status" | "install" | "remove")] => coach_runtime_cmd(&q, sub),
        ["update", flags @ ..] => update(&p, flags),
        ["uninstall", rest @ ..] => yes(rest).map_or_else(usage, |y| run_in_terminal(&flows::uninstall(&q), y)),
        ["open"] => open(&q),
        ["run"] => supervisor::run(&q),
        // Not in the help: a one-off for the owner's own install.
        ["adopt", checkout, rest @ ..] if rest.is_empty() || rest == ["--rehearse"] => {
            let rehearse = !rest.is_empty();
            match flows::adopt_refusal(rehearse) {
                Some(why) => {
                    eprintln!("{why}");
                    1
                }
                None => run_in_terminal(&flows::adopt(&p, Path::new(checkout), rehearse), false),
            }
        }
        _ => usage(),
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_inside_the_app_folder() {
        let app = std::env::temp_dir().join(format!("ogs-inside-{}", std::process::id())).join("app");
        fs::create_dir_all(app.join("sub")).unwrap();
        assert!(inside(Some(app.join("sub")), &app));
        assert!(inside(Some(app.clone()), &app));
        assert!(!inside(app.parent().map(Path::to_path_buf), &app));
        assert!(!inside(None, &app));
        fs::remove_dir_all(app.parent().unwrap()).unwrap();
    }

    #[test]
    fn update_flags_accepted() {
        assert_eq!(update_flags(&[]), Some((false, None)));
        assert_eq!(update_flags(&["--after", "12"]), Some((false, Some(12))));
        assert_eq!(update_flags(&["--then-icon", "--after", "12"]), Some((true, Some(12))));
        assert_eq!(update_flags(&["--then-icon"]), None);
        assert_eq!(update_flags(&["--after", "x"]), None);
        assert_eq!(update_flags(&["--after"]), None);
    }
}
