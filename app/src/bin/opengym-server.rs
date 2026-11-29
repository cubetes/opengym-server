// The command line: set-up, status, start/stop, logs, backups, phone access, update, uninstall, and
// `run`, the supervisor the OS starts.
use opengym_server::flows::{self, Mode};
use opengym_server::paths::{Os, Paths};
use opengym_server::status::{self, State};
use opengym_server::steps::run_in_terminal;
use opengym_server::{autostart, backup, cmd, settings, supervisor};
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HELP: &str = "openGym Server (unofficial): runs openGym on this computer.

  opengym-server setup [--headless|--local] [--yes]   first run: settings, start entry, pictures
  opengym-server status [--json]     running? version, last sync, last backup, phone address, update
  opengym-server start | stop | restart
  opengym-server logs [-f]           print the server log (-f: keep following it)
  opengym-server backup              make today's copy of your data now
  opengym-server phone on [--yes]    phone access through Tailscale Serve
  opengym-server update              after new app files are in place: restart onto them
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
        match s.state {
            State::Up => "openGym is running",
            State::Partial => "openGym is partly running",
            State::Down if running => "openGym is starting, or not answering",
            State::Down => "openGym is not running",
        }
    );
    let build = s.build.map(|b| format!(" (build {b})")).unwrap_or_default();
    println!("Version {}{build} · Unofficial server", s.version);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    println!("Last sync: {}", s.last_sync.map_or("never".into(), |t| status::ago(t, now)));
    println!("Last backup: {}", s.last_backup.as_deref().unwrap_or("none yet"));
    println!("Phone: {}", s.phone.as_deref().unwrap_or("off (turn it on with: opengym-server phone on)"));
    if let Some(u) = s.update {
        println!("Update available: openGym {u} (https://github.com/cubetes/opengym-server/releases)");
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
    run_in_terminal(&flows::setup(p, mode), yes)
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
        ["phone", "on", rest @ ..] => yes(rest).map_or_else(usage, |y| run_in_terminal(&flows::phone(&q, y), y)),
        ["update"] => run_in_terminal(&flows::upgrade(&p), false),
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
