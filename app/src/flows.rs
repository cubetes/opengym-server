// The step lists people see: set-up, phone access, update, uninstall and the exercise pictures.
// Each `*_steps` builder takes what it would otherwise look up on the system, so tests can fake it.
use crate::autostart;
use crate::cmd;
use crate::media;
use crate::paths::{Os, Paths};
use crate::settings::{choose_nutrition_ports, choose_ports, env_port, env_value, https_origin, is_port_free, new_password, nutrition_env, nutrition_ports, with_origin};
use crate::status::{agent, answers, local_agent};
use crate::steps::{Flow, Step, StepResult};
use crate::tailscale::{self, PhoneStatus, our_serve_port, serve_port};
use crate::update;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MEDIA_BASE: &str = "https://codeload.github.com";
const TS_HELP: &str = "Install Tailscale from https://tailscale.com/download and sign in, then try again.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Local,
    Headless,
}

impl Mode {
    /// Headless on a Linux computer without a screen, else Local.
    pub fn default_for(os: Os, var: &dyn Fn(&str) -> Option<String>) -> Mode {
        let screen = ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|k| var(k).is_some_and(|v| !v.is_empty()));
        if os == Os::Linux && !screen { Mode::Headless } else { Mode::Local }
    }
}

type Find = Box<dyn FnMut() -> Option<PathBuf> + Send>;

/// What one Tailscale step learns for the next ones.
#[derive(Default)]
struct Found {
    cli: PathBuf,
    host: String,
    port: u16,
    /// openNutrition's HTTPS port; 0 when none was free.
    nutrition_port: u16,
}

type Shared = Arc<Mutex<Found>>;

fn done(text: impl Into<String>) -> StepResult {
    StepResult::Done(Some(text.into()))
}

fn result(r: Result<Option<String>, String>) -> StepResult {
    r.map_or_else(StepResult::Failed, StepResult::Done)
}

fn env(p: &Paths) -> String {
    fs::read_to_string(p.env_file()).unwrap_or_default()
}

fn test_home() -> bool {
    std::env::var_os("OPENGYM_SERVER_HOME").is_some_and(|v| !v.is_empty())
}

/// The installed copy (Windows, Linux); a Mac app runs where it is.
pub fn installed(p: &Paths) -> Paths {
    if Os::current() == Os::Mac { p.clone() } else { Paths { resources: p.install.clone(), ..p.clone() } }
}

/// Polls `url` once a second until it answers 200 or `secs` pass.
fn wait_up(url: &str, secs: u64, local: bool) -> bool {
    let a = if local { local_agent() } else { agent() };
    let t = Instant::now();
    loop {
        if answers(&a, url) {
            return true;
        }
        if t.elapsed() >= Duration::from_secs(secs) {
            return false;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// .env rewritten in one go (owner-only on Unix), so a crash never leaves half a file.
pub fn write_env(p: &Paths, text: &str) -> io::Result<()> {
    write_private(&p.env_file(), text)
}

/// nutrition.env rewritten in one go (owner-only on Unix), so a crash never leaves half a file.
pub fn write_nutrition_env(p: &Paths, text: &str) -> io::Result<()> {
    write_private(&p.nutrition_env(), text)
}

/// Owner-only on Unix, replaced in one go (a half-written settings file is never read).
fn write_private(file: &Path, text: &str) -> io::Result<()> {
    let tmp = file.with_extension("new");
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    io::Write::write_all(&mut o.open(&tmp)?, text.as_bytes())?;
    fs::rename(&tmp, file)
}

/// The tray compares this with build.txt to tell an update from a first run.
fn mark_installed(p: &Paths) {
    if let Ok(b) = fs::read_to_string(p.resources.join("build.txt")) {
        let _ = fs::write(p.root.join(".installed-build"), b);
    }
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let dest = to.join(e.file_name());
        let kind = e.file_type()?;
        if kind.is_dir() {
            copy_dir(&e.path(), &dest)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            std::os::unix::fs::symlink(fs::read_link(e.path())?, &dest)?;
            #[cfg(windows)]
            fs::copy(e.path(), &dest).map(|_| ())?;
        } else {
            fs::copy(e.path(), &dest)?;
        }
    }
    Ok(())
}

/// Copies `from` to `<to>.new`, runs `before_swap`, then swaps it in for `to`; a failure before the
/// last rename leaves the old files working.
fn swap_in(from: &Path, to: &Path, before_swap: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let fail = |e: io::Error| format!("Couldn't copy the app to {}: {e}", to.display());
    let (new, old) = (to.with_extension("new"), to.with_extension("old"));
    let _ = fs::remove_dir_all(&new);
    copy_dir(from, &new).map_err(fail)?;
    before_swap()?;
    let _ = fs::remove_dir_all(&old);
    if to.exists() {
        fs::rename(to, &old).map_err(|e| format!("Couldn't replace the old app files: {e}. Quit the openGym Server icon, close any window open in {}, and try again.", to.display()))?;
    }
    if let Err(e) = fs::rename(&new, to) {
        let _ = fs::rename(&old, to);
        return Err(fail(e));
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

/// Where the installed app keeps build.txt.
pub fn installed_resources(p: &Paths) -> PathBuf {
    if Os::current() == Os::Mac { p.install.join("Contents").join("Resources") } else { p.install.clone() }
}

/// Copies the package to the App files folder (a Mac app: the whole `.app`).
fn install_files(p: &Paths) -> Result<Option<String>, String> {
    let in_app = p.resources.ends_with(Path::new("Contents").join("Resources"));
    let from = if in_app { p.resources.parent().and_then(Path::parent).unwrap_or(&p.resources) } else { &p.resources };
    if from == p.install {
        return Ok(Some("Already in place".into()));
    }
    swap_in(from, &p.install, || {
        // Windows can't replace files in use: the running server's go first.
        let q = Paths { resources: installed_resources(p), ..p.clone() };
        if autostart::is_running(&q) { autostart::stop(&q) } else { Ok(()) }
    })?;
    let mut said = p.install.display().to_string();
    if Os::current() == Os::Linux && !test_home() {
        said = link_command(p).map_or_else(|e| format!("{said} · {e}"), |()| format!("{said} · `opengym-server` is in ~/.local/bin"));
    }
    Ok(Some(said))
}

#[cfg(unix)]
fn command_link() -> Option<PathBuf> {
    Some(std::env::home_dir()?.join(".local").join("bin").join("opengym-server"))
}

/// ~/.local/bin/opengym-server → the installed binary; anything else already there is kept.
#[cfg(unix)]
fn link_command(p: &Paths) -> Result<(), String> {
    let link = command_link().ok_or("no home folder")?;
    let target = installed(p).exe("opengym-server");
    if link.symlink_metadata().is_ok_and(|m| !m.file_type().is_symlink()) {
        return Err(format!("{} is something else, so it was left alone", link.display()));
    }
    let _ = fs::remove_file(&link);
    let _ = fs::create_dir_all(link.parent().unwrap_or(Path::new("/")));
    std::os::unix::fs::symlink(&target, &link).map_err(|e| format!("couldn't link {}: {e}", link.display()))
}
#[cfg(windows)]
fn link_command(_p: &Paths) -> Result<(), String> {
    Ok(())
}

fn app_files_step(title: &str, p: &Paths) -> Step {
    let p = p.clone();
    Step::new(title, move |_| {
        // A downloaded update installs itself on a Mac too (before test mode, so CI swaps as well).
        if Os::current() != Os::Mac || update::is_staged(&p) {
            return result(install_files(&p));
        }
        if test_home() {
            return done("Test mode: the app runs where it is");
        }
        if in_applications(&p.resources) {
            StepResult::Done(None)
        } else {
            StepResult::Failed("Move openGym Server to Applications, then open it again.".into())
        }
    })
}

fn settings_step(p: &Paths) -> Step {
    let p = p.clone();
    Step::new("Creating your settings", move |_| {
        let made = fs::create_dir_all(&p.root).and_then(|()| fs::create_dir_all(&p.logs)).and_then(|()| choose_ports(&p.env_file()));
        match made {
            Ok((api, web)) => done(format!("{} · server {api}, web page {web}", p.root.display())),
            Err(e) => StepResult::Failed(format!("Couldn't write the settings in {}: {e}", p.root.display())),
        }
    })
}

fn autostart_step(p: &Paths, headless: bool) -> Step {
    let p = p.clone();
    Step::new("Setting it to start by itself", move |_| {
        let when = if headless { "It starts by itself when the computer starts" } else { "It starts by itself when you log in" };
        result(autostart::install(&p, headless).map(|note| Some(note.unwrap_or_else(|| when.into()))))
    })
}

fn restart_step(title: &str, p: &Paths) -> Step {
    let p = p.clone();
    // A restart, so settings changed on the way are read again.
    Step::new(title, move |_| result(autostart::restart(&p).map(|()| None)))
}

fn wait_step(p: &Paths) -> Step {
    let p = p.clone();
    Step::new("Waiting for openGym to answer", move |_| {
        let e = env(&p);
        let (api, web) = (env_port(&e, "PORT", 3000), env_port(&e, "WEB_PORT", 8080));
        // The first start prepares the exercise library; on a small computer that takes a while.
        if wait_up(&format!("http://127.0.0.1:{api}/api/health"), 90, true) && wait_up(&format!("http://127.0.0.1:{web}/"), 30, true) {
            StepResult::Done(None)
        } else {
            StepResult::Failed(format!("openGym didn't answer. The logs in {} may say why.", p.logs.display()))
        }
    })
}

fn media_step(p: &Paths) -> Step {
    let p = p.clone();
    Step::new("Downloading the exercise pictures from openGym", move |c| {
        let Some((commit, tree)) = fs::read_to_string(p.resources.join("media-source.txt")).ok().and_then(|t| media::media_source(&t)) else {
            return StepResult::Failed("This copy of the app doesn't say which pictures it needs.".into());
        };
        if !media::media_needed(media::installed_media(&p).as_deref(), Some(&tree)) {
            return done("Already up to date");
        }
        result(media::download_media(&p, &commit, &tree, MEDIA_BASE, &mut |s| c.detail(s)).map(|()| None))
    })
}

fn finding_step(p: &Paths, f: &Shared, mut find: Find) -> Step {
    let (p, f) = (p.clone(), f.clone());
    Step::new("Finding Tailscale", move |_| {
        if !p.env_file().exists() {
            return StepResult::Failed("There are no settings yet. Run `opengym-server setup` first.".into());
        }
        let Some(cli) = find() else { return StepResult::Failed(TS_HELP.into()) };
        f.lock().unwrap().cli = cli.clone();
        done(cli.display().to_string())
    })
}

fn signed_in_step(f: &Shared) -> Step {
    let f = f.clone();
    Step::new("Checking Tailscale is signed in with HTTPS on", move |_| {
        let cli = f.lock().unwrap().cli.clone();
        let status = tailscale::json(&cli, &["status", "--json"]);
        match tailscale::phone_status(Some(&cli), status.as_ref(), None, 0) {
            PhoneStatus::Ready => {
                let host = status.as_ref().and_then(tailscale::dns_name).unwrap_or_default();
                f.lock().unwrap().host = host.clone();
                done(host)
            }
            PhoneStatus::NotReady(m) => StepResult::Failed(format!("{m} Then try again.")),
            _ => StepResult::Failed(TS_HELP.into()),
        }
    })
}

/// The HTTPS port openGym is (or would be) published on, and whether that entry exists already.
fn plan_port(cli: &Path, web: u16) -> Result<(u16, bool), String> {
    let s = tailscale::json(cli, &["serve", "status", "--json"]).ok_or("Couldn't read Tailscale Serve settings. Nothing was changed.")?;
    if let Some(port) = our_serve_port(&s, web) {
        return Ok((port, true));
    }
    serve_port(&s).map(|port| (port, false)).ok_or_else(|| "Tailscale Serve already uses ports 443, 8443 and 10000 here. Nothing was changed.".into())
}

fn accounts_step(p: &Paths, f: &Shared, assume_yes: bool) -> Step {
    let (p, f) = (p.clone(), f.clone());
    Step::new("Checking for accounts", move |c| {
        if assume_yes || c.confirmed() {
            return StepResult::Done(None);
        }
        let og_has = tailscale::accounts_exist(&p);
        let nut_env = fs::read_to_string(p.nutrition_env()).ok();
        let nut_has = nut_env.as_deref().is_some_and(|t| nutrition_accounts(&p, t));
        if !og_has && !nut_has {
            return StepResult::Done(None);
        }
        let (cli, host) = { let g = f.lock().unwrap(); (g.cli.clone(), g.host.clone()) };
        let Some(s) = tailscale::json(&cli, &["serve", "status", "--json"]) else {
            return StepResult::Failed("Couldn't read Tailscale Serve settings. Nothing was changed.".into());
        };
        let web = env_port(&env(&p), "WEB_PORT", 8080);
        let og_port = our_serve_port(&s, web).or_else(|| serve_port(&s));
        if og_has && og_port.is_none() {
            return StepResult::Failed("Tailscale Serve already uses ports 443, 8443 and 10000 here. Nothing was changed.".into());
        }
        // Passkeys are tied to the address: no change, nothing to warn about.
        let og_moves = og_has && og_port.is_some_and(|port| env_value(&env(&p), "ORIGIN").as_deref() != Some(https_origin(&host, port).as_str()));
        let nut_moves = nut_has
            && nut_env.as_deref().and_then(nutrition_ports).is_some_and(|(app, _)| {
                let port = our_serve_port(&s, app).or_else(|| [443, 8443, 10000].into_iter().find(|pt| s["TCP"].get(pt.to_string()).is_none() && Some(*pt) != og_port));
                port.is_some_and(|pt| env_value(nut_env.as_deref().unwrap_or_default(), "APP_URL").as_deref() != Some(https_origin(&host, pt).as_str()))
            });
        let message = match (og_moves, nut_moves) {
            (false, false) => return done("The address stays the same"),
            (true, true) => "Passkeys made so far stop working in openGym and openNutrition; you will need to sign up again.",
            (true, false) => "Passkeys made so far stop working; you will need to sign up again.",
            (false, true) => "openNutrition's passkeys made so far stop working; its passwords keep working.",
        };
        StepResult::NeedsUser { message: message.into(), action: "Continue anyway".into() }
    })
}

fn publishing_step(p: &Paths, f: &Shared) -> Step {
    let (p, f) = (p.clone(), f.clone());
    Step::new("Publishing openGym on your Tailscale network", move |_| {
        let cli = f.lock().unwrap().cli.clone();
        let web = env_port(&env(&p), "WEB_PORT", 8080);
        let (port, ours) = match plan_port(&cli, web) {
            Ok(x) => x,
            Err(e) => return StepResult::Failed(e),
        };
        if !ours {
            let _ = crate::cmd::capture(&cli, &["serve", "--bg", &format!("--https={port}"), &format!("http://127.0.0.1:{web}")], Duration::from_secs(30));
            // Read back: only Tailscale's own settings say whether it worked.
            let now = tailscale::json(&cli, &["serve", "status", "--json"]);
            if now.as_ref().and_then(|s| our_serve_port(s, web)) != Some(port) {
                let linux = if Os::current() == Os::Linux { " On Linux, also run `sudo tailscale set --operator=$USER` once." } else { "" };
                return StepResult::Failed(format!("Tailscale wouldn't publish openGym. Check that HTTPS is on in your Tailscale admin console.{linux}"));
            }
        }
        f.lock().unwrap().port = port;
        done(if port == 443 { "The standard address".to_string() } else { format!("Port {port} (another app already uses the standard one)") })
    })
}

fn saving_step(p: &Paths, f: &Shared) -> Step {
    let (p, f) = (p.clone(), f.clone());
    Step::new("Saving the new address", move |_| {
        let (host, port) = { let g = f.lock().unwrap(); (g.host.clone(), g.port) };
        match write_env(&p, &with_origin(&env(&p), &host, port)) {
            Ok(()) => done(https_origin(&host, port)),
            Err(e) => StepResult::Failed(format!("Couldn't save the settings: {e}")),
        }
    })
}

fn address_step(p: &Paths) -> Step {
    let p = p.clone();
    Step::new("Checking the address answers", move |_| {
        let o = env_value(&env(&p), "ORIGIN").unwrap_or_default();
        // The first time, Tailscale is still getting this computer's certificate.
        if wait_up(&format!("{}/api/health", o.trim_end_matches('/')), 90, false) {
            StepResult::Done(None)
        } else {
            StepResult::Failed("The Tailscale address doesn't answer yet. Try again in a minute.".into())
        }
    })
}

pub fn setup_steps(p: &Paths, mode: Mode, find: Find) -> Vec<Step> {
    let q = installed(p);
    let headless = mode == Mode::Headless;
    let f = Shared::default();
    let mut steps = vec![app_files_step("Installing the app files", p), settings_step(&q)];
    if headless {
        steps.extend([finding_step(&q, &f, find), signed_in_step(&f), publishing_step(&q, &f), saving_step(&q, &f)]);
    }
    steps.extend([autostart_step(&q, headless), restart_step("Starting the server", &q), wait_step(&q), media_step(&q)]);
    if headless {
        steps.push(address_step(&q));
    }
    steps
}

pub fn setup(p: &Paths, mode: Mode) -> Flow {
    let q = installed(p);
    // A first install has nothing new to tell, even while set-up is unfinished; the card is for updates.
    let _ = crate::news::mark_seen(&q.root, env!("CARGO_PKG_VERSION"));
    Flow::new("Set-up", setup_steps(p, mode, Box::new(tailscale::current_cli)), &p.root).with_next(move || {
        mark_installed(&q);
        let o = env_value(&env(&q), "ORIGIN").unwrap_or_default();
        match mode {
            Mode::Headless => format!("Open {o} on your phone or computer."),
            Mode::Local if o.starts_with("https://") => format!("openGym is running: {o}"),
            Mode::Local => "Open openGym. Turn on phone access before you sign up.".into(),
        }
    })
}

pub fn phone_steps(p: &Paths, assume_yes: bool, find: Find) -> Vec<Step> {
    let f = Shared::default();
    let mut steps = vec![finding_step(p, &f, find), signed_in_step(&f), accounts_step(p, &f, assume_yes), publishing_step(p, &f), saving_step(p, &f)];
    if p.nutrition_env().exists() {
        steps.extend([nutrition_publish_step(p, &f), nutrition_address_step(p, &f)]);
    }
    steps.extend([restart_step("Restarting the server", p), address_step(p)]);
    steps
}

pub fn phone(p: &Paths, assume_yes: bool) -> Flow {
    let q = p.clone();
    Flow::new("Phone access", phone_steps(p, assume_yes, Box::new(tailscale::current_cli)), &p.root).with_next(move || {
        let o = env_value(&env(&q), "ORIGIN").unwrap_or_default();
        format!("Phone access is on: {o}\nOpen it on your phone (signed in to the same Tailscale) and create your account there.")
    })
}

/// openNutrition's settings, written once: its ports, a new database password, openGym's address.
fn ensure_nutrition_env(p: &Paths) -> Result<String, String> {
    if let Ok(t) = fs::read_to_string(p.nutrition_env()) {
        return Ok(t);
    }
    let e = env(p);
    let (api, web) = (env_port(&e, "PORT", 3000), env_port(&e, "WEB_PORT", 8080));
    let (pg, app) = choose_nutrition_ports(&is_port_free, &[api, web]);
    let origin = env_value(&e, "ORIGIN").filter(|o| o.starts_with("https://")).unwrap_or_default();
    let uploads = p.nutrition().join("uploads");
    let text = nutrition_env(app, pg, &new_password(), &format!("http://127.0.0.1:{app}"), &format!("http://127.0.0.1:{web}"), &origin, &uploads, env!("CARGO_PKG_VERSION"));
    let fail = |e: io::Error| format!("Couldn't write openNutrition's settings in {}: {e}", p.root.display());
    fs::create_dir_all(&uploads).map_err(fail)?;
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    io::Write::write_all(&mut o.open(p.nutrition_env()).map_err(fail)?, text.as_bytes()).map_err(fail)?;
    Ok(text)
}

/// The database password, from nutrition.env's DATABASE_URL.
fn nutrition_password(text: &str) -> String {
    env_value(text, "DATABASE_URL").and_then(|u| Some(u.split_once("opennutrition:")?.1.split_once('@')?.0.to_string())).unwrap_or_default()
}

/// Runs a shipped PostgreSQL tool against this computer's database; stderr is the error.
pub(crate) fn pg_tool(p: &Paths, text: &str, tool: &str, args: &[&str]) -> Result<String, String> {
    let (_, port) = nutrition_ports(text).ok_or("openNutrition's settings have no database address.")?;
    let out = std::process::Command::new(p.postgres(tool))
        .args(["-h", "127.0.0.1", "-p", &port.to_string(), "-U", "opennutrition"])
        .args(args)
        .env("PGPASSWORD", nutrition_password(text))
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("Couldn't run {tool}: {e}"))?;
    if out.status.success() { Ok(String::from_utf8_lossy(&out.stdout).into_owned()) } else { Err(format!("{tool}: {}", String::from_utf8_lossy(&out.stderr).trim())) }
}

/// A new PostgreSQL data folder, owned by openNutrition's database user.
/// Built into `pg.partial` first so the supervisor never starts PostgreSQL mid-initdb.
fn init_database(p: &Paths, text: &str) -> Result<(), String> {
    let data = p.nutrition().join("pg");
    if data.join("PG_VERSION").exists() {
        return Ok(());
    }
    let partial = p.nutrition().join("pg.partial");
    // initdb wants an empty folder: a failed earlier try leaves one behind.
    let _ = fs::remove_dir_all(&data);
    let _ = fs::remove_dir_all(&partial);
    let pw = p.nutrition().join(".pwfile");
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    io::Write::write_all(&mut o.open(&pw).map_err(|e| e.to_string())?, format!("{}\n", nutrition_password(text)).as_bytes()).map_err(|e| e.to_string())?;
    let out = std::process::Command::new(p.postgres("initdb"))
        .arg("-D")
        .arg(&partial)
        .arg(format!("--pwfile={}", pw.display()))
        .args(["-U", "opennutrition", "-A", "scram-sha-256", "-E", "UTF8", "--locale=C"])
        .stdin(std::process::Stdio::null())
        .output();
    let _ = fs::remove_file(&pw);
    match out {
        Ok(o) if o.status.success() => fs::rename(&partial, &data).map_err(|e| format!("Couldn't move the food database into place: {e}")),
        Ok(o) => {
            let _ = fs::remove_dir_all(&partial);
            Err(format!("Couldn't create the food database: {}", String::from_utf8_lossy(&o.stderr).trim()))
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&partial);
            Err(format!("Couldn't run initdb: {e}"))
        }
    }
}

/// Runs a PostgreSQL tool (name, arguments) and returns its output.
type PgTool<'a> = &'a dyn Fn(&str, &[&str]) -> Result<String, String>;

/// The food catalogue, into a fresh database. The marker is written last, so a failed load is redone.
fn load_catalogue(p: &Paths, pg: PgTool) -> Result<(), String> {
    let marker = p.nutrition().join("catalogue-loaded");
    if marker.exists() {
        return Ok(());
    }
    let version = fs::read_to_string(p.resources.join("NUTRITION_VERSION")).map_err(|_| "This copy of the app has no openNutrition.".to_string())?;
    let catalogue = p.catalogue().to_string_lossy().into_owned();
    // openNutrition never ran on it (it waits for the marker), so nothing is lost.
    pg("psql", &["-d", "postgres", "-qAt", "-c", "drop database if exists opennutrition"])?;
    pg("psql", &["-d", "postgres", "-qAt", "-c", "create database opennutrition"])?;
    pg("pg_restore", &["--no-owner", "-d", "opennutrition", &catalogue])?;
    fs::write(p.nutrition().join("version"), version.trim()).map_err(|e| e.to_string())?;
    fs::write(&marker, "").map_err(|e| e.to_string())
}

fn nutrition_settings_step(p: &Paths) -> Step {
    let p = p.clone();
    Step::new("Writing openNutrition's settings", move |_| result(ensure_nutrition_env(&p).map(|_| None)))
}

/// The HTTPS port openNutrition is (or would be) published on, and whether that entry exists already;
/// None when 443, 8443 and 10000 are all taken (openGym keeps its own).
fn plan_nutrition_port(s: &serde_json::Value, app: u16) -> Option<(u16, bool)> {
    our_serve_port(s, app).map(|port| (port, true)).or_else(|| serve_port(s).map(|port| (port, false)))
}

fn nutrition_publish_step(p: &Paths, f: &Shared) -> Step {
    let (p, f) = (p.clone(), f.clone());
    Step::new("Publishing openNutrition on your Tailscale network", move |_| {
        let cli = f.lock().unwrap().cli.clone();
        let Ok(text) = fs::read_to_string(p.nutrition_env()) else { return StepResult::Failed("openNutrition has no settings yet.".into()) };
        let Some((app, _)) = nutrition_ports(&text) else {
            return StepResult::Failed("openNutrition has no settings yet.".into());
        };
        let Some(s) = tailscale::json(&cli, &["serve", "status", "--json"]) else {
            return StepResult::Failed("Couldn't read Tailscale Serve settings. Nothing was changed.".into());
        };
        let Some((port, ours)) = plan_nutrition_port(&s, app) else {
            f.lock().unwrap().nutrition_port = 0;
            return done("No phone address for openNutrition: Tailscale Serve already uses ports 443, 8443 and 10000 here. openGym is unchanged.");
        };
        if !ours {
            let _ = crate::cmd::capture(&cli, &["serve", "--bg", &format!("--https={port}"), &format!("http://127.0.0.1:{app}")], Duration::from_secs(30));
            if tailscale::json(&cli, &["serve", "status", "--json"]).as_ref().and_then(|s| our_serve_port(s, app)) != Some(port) {
                return StepResult::Failed("Tailscale wouldn't publish openNutrition. Check that HTTPS is on in your Tailscale admin console.".into());
            }
        }
        f.lock().unwrap().nutrition_port = port;
        done(format!("Port {port}"))
    })
}

/// openNutrition has accounts (its database answers and has users); unknown counts as yes.
fn nutrition_accounts(p: &Paths, text: &str) -> bool {
    if !p.nutrition().join("catalogue-loaded").exists() {
        return false;
    }
    pg_tool(p, text, "psql", &["-d", "opennutrition", "-qAt", "-c", "select count(*) from users"]).map_or(true, |n| n.trim() != "0")
}

/// openNutrition's own address (its passkeys are bound to it) and openGym's, which may read its summary.
fn nutrition_address_step(p: &Paths, f: &Shared) -> Step {
    let (p, f) = (p.clone(), f.clone());
    Step::new("Saving openNutrition's address", move |_| {
        let (host, port) = { let g = f.lock().unwrap(); (g.host.clone(), g.nutrition_port) };
        if port == 0 {
            return done("Skipped: no free port");
        }
        let Ok(text) = fs::read_to_string(p.nutrition_env()) else { return StepResult::Failed("openNutrition has no settings yet.".into()) };
        let opengym = env_value(&env(&p), "ORIGIN").filter(|o| o.starts_with("https://")).unwrap_or_default();
        let url = https_origin(&host, port);
        let new = crate::settings::set_values(&text, &[("APP_URL", url.as_str()), ("INTEGRATION_ORIGINS", opengym.as_str())]);
        match write_private(&p.nutrition_env(), &new) {
            Ok(()) => done(url),
            Err(e) => StepResult::Failed(format!("Couldn't save openNutrition's settings: {e}")),
        }
    })
}

fn nutrition_check_step(p: &Paths) -> Step {
    let p = p.clone();
    Step::new("Checking openNutrition's address answers", move |_| {
        let url = fs::read_to_string(p.nutrition_env()).ok().and_then(|t| env_value(&t, "APP_URL")).unwrap_or_default();
        if !url.starts_with("https://") {
            return done("It has no phone address");
        }
        if wait_up(&format!("{}/api/v1/health", url.trim_end_matches('/')), 90, false) {
            StepResult::Done(None)
        } else {
            StepResult::Failed("openNutrition's Tailscale address doesn't answer yet. Try again in a minute.".into())
        }
    })
}

fn food_database_step(p: &Paths) -> Step {
    let p = p.clone();
    Step::new("Setting up the food database", move |_| {
        // The icon and `opengym-server` may both start this after an update: one at a time.
        let _ = fs::create_dir_all(p.nutrition());
        let lock = fs::OpenOptions::new().create(true).truncate(false).write(true).open(p.nutrition().join(".setup.lock"));
        let Ok(lock) = lock else { return StepResult::Failed(format!("Couldn't write in {}.", p.nutrition().display())) };
        if lock.try_lock().is_err() {
            return StepResult::Failed("openNutrition is already being set up. Try again in a minute.".into());
        }
        let text = match ensure_nutrition_env(&p).and_then(|t| init_database(&p, &t).map(|()| t)) {
            Ok(t) => t,
            Err(e) => return StepResult::Failed(e),
        };
        // The supervisor starts PostgreSQL once its folder exists (or start the server if stopped).
        if !autostart::is_running(&p)
            && let Err(e) = autostart::start(&p)
        {
            return StepResult::Failed(e);
        }
        let port = nutrition_ports(&text).map_or(0, |(_, pg)| pg);
        let t = Instant::now();
        while !crate::supervisor::port_answers(port) {
            if t.elapsed() > Duration::from_secs(120) {
                return StepResult::Failed(format!("The food database didn't start. The log in {} may say why.", p.logs.join("postgres.log").display()));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        match load_catalogue(&p, &|tool, args| pg_tool(&p, &text, tool, args)) {
            Ok(()) => done("13,000+ foods ready"),
            Err(e) => StepResult::Failed(format!("Couldn't load the food catalogue: {e}")),
        }
    })
}

fn nutrition_wait_step(p: &Paths) -> Step {
    let p = p.clone();
    Step::new("Starting openNutrition", move |_| {
        let port = fs::read_to_string(p.nutrition_env()).ok().and_then(|t| nutrition_ports(&t)).map_or(0, |(app, _)| app);
        // The first start applies its database changes.
        if wait_up(&format!("http://127.0.0.1:{port}/api/v1/health"), 180, true) {
            StepResult::Done(None)
        } else {
            StepResult::Failed(format!("openNutrition didn't answer. The log in {} may say why.", p.logs.join("nutrition.log").display()))
        }
    })
}

/// With phone access on, openNutrition is published and gets its address before it first starts, so
/// no account is ever made under another one.
pub fn nutrition_steps(p: &Paths, find: Find) -> Vec<Step> {
    let f = Shared::default();
    let mut steps = vec![nutrition_settings_step(p)];
    let phone = env_value(&env(p), "ORIGIN").is_some_and(|o| o.starts_with("https://"));
    if phone {
        steps.extend([finding_step(p, &f, find), signed_in_step(&f), nutrition_publish_step(p, &f), nutrition_address_step(p, &f)]);
    }
    steps.extend([food_database_step(p), nutrition_wait_step(p)]);
    if phone {
        steps.push(nutrition_check_step(p));
    }
    steps
}

/// This copy ships openNutrition and it isn't set up yet.
pub fn nutrition_needed(p: &Paths) -> bool {
    let q = installed(p);
    q.resources.join("NUTRITION_VERSION").exists() && !q.nutrition().join("catalogue-loaded").exists()
}

/// After set-up or an update that brings openNutrition: its own flow, so openGym never waits on it.
pub fn nutrition(p: &Paths) -> Flow {
    let q = installed(p);
    let r = q.clone();
    Flow::new("openNutrition", nutrition_steps(&q, Box::new(tailscale::current_cli)), &p.root).with_next(move || {
        let url = fs::read_to_string(r.nutrition_env()).ok().and_then(|t| env_value(&t, "APP_URL")).unwrap_or_default();
        format!("openNutrition is running: {url}\nOpen it from the panel, or on your phone (signed in to the same Tailscale).")
    })
}

/// Mac: under /Applications or ~/Applications, where set-up accepts the app (not a disk image,
/// Downloads or a translocated copy).
fn in_applications(path: &Path) -> bool {
    path.starts_with("/Applications") || std::env::home_dir().is_some_and(|h| path.starts_with(h.join("Applications")))
}

/// Mac: the copy being run is newer than the one the login items start (a new copy dragged to
/// another Applications folder by hand): they must start this one, or the old server keeps running.
pub fn repoint(running: &Path, install: &Path, ours: Option<&str>, theirs: Option<&str>) -> bool {
    running != install && ours.is_some_and(|o| theirs.is_none_or(|t| update::newer_build(o, t)))
}

pub fn upgrade(p: &Paths) -> Flow {
    let q = if update::is_staged(p) { Paths { resources: installed_resources(p), ..p.clone() } } else { installed(p) };
    let mut steps = Vec::new();
    // On a Mac too: a copy opened from the disk image or Downloads stops here ("Move openGym Server
    // to Applications"), before it restarts anything or records itself as installed.
    if q.resources != p.resources {
        steps.push(app_files_step("Installing the new app files", p));
    } else if Os::current() == Os::Mac {
        steps.push(app_files_step("Checking where the app is", p));
    }
    if Os::current() == Os::Mac && !update::is_staged(p) && !test_home() {
        let build = |r: &Path| fs::read_to_string(r.join("build.txt")).ok().map(|b| b.trim().to_string());
        if let Some(running) = p.resources.ancestors().nth(2)
            && in_applications(running)
            && repoint(running, &p.install, build(&p.resources).as_deref(), build(&installed_resources(p)).as_deref())
        {
            let (s, old_icon) = (p.clone(), Paths { resources: installed_resources(p), ..p.clone() }.exe("opengym-server-tray"));
            let headless = !autostart::has_tray_entry();
            // First, so nothing later can make it hand over to a copy that's on its way out.
            steps.push(Step::new("Closing the old copy's icon", move |_| {
                cmd::kill_program(&old_icon);
                done("Closed")
            }));
            steps.push(Step::new("Pointing the login items at this copy", move |_| {
                // launchd keeps a loaded job's old program: stop it so the new item is read afresh.
                // If that fails partway, the server is started again rather than left stopped.
                let r = autostart::stop(&s).and_then(|()| autostart::install(&s, headless));
                if r.is_err() {
                    let _ = autostart::start(&s);
                }
                result(r.map(|_| None))
            }));
        }
    }
    steps.extend([restart_step("Restarting the server", &q), wait_step(&q), media_step(&q)]);
    let r = q.clone();
    Flow::new("Update", steps, &p.root).with_next(move || {
        mark_installed(&r);
        let v = crate::status::version(&r);
        format!("openGym Server is up to date: {} · openGym {v}.", env!("CARGO_PKG_VERSION"))
    })
}

/// Starts the installed copy's icon. False when it didn't stay up (Linux without its web view
/// library stops at once).
pub fn start_icon(p: &Paths) -> bool {
    if Os::current() == Os::Mac && !test_home() {
        let _ = cmd::capture("open", &["-n", &p.install.to_string_lossy()], Duration::from_secs(10));
        return true;
    }
    // Test mode on a Mac: a folder named `app` isn't an app to `open`, so the binary is run itself.
    let q = Paths { resources: installed_resources(p), ..p.clone() };
    let _ = fs::create_dir_all(&p.logs);
    match cmd::spawn_detached(&q.exe("opengym-server-tray"), &[], &p.logs.join("tray.log")) {
        Ok(pid) => {
            std::thread::sleep(Duration::from_secs(2));
            cmd::pid_alive(pid)
        }
        Err(_) => false,
    }
}

pub fn media(p: &Paths) -> Flow {
    Flow::new("Exercise pictures", vec![media_step(p)], &p.root).with_next(|| "The exercise pictures are ready.".into())
}

fn serve_off_step(p: &Paths, mut find: Find) -> Step {
    let p = p.clone();
    Step::new("Removing phone access", move |_| {
        let Some(cli) = find() else { return done("Tailscale isn't installed") };
        let web = env_value(&env(&p), "WEB_PORT").and_then(|v| v.parse::<u16>().ok());
        let nutrition = fs::read_to_string(p.nutrition_env()).ok().and_then(|t| nutrition_ports(&t)).map(|(app, _)| app);
        let ours: Vec<u16> = web.into_iter().chain(nutrition).collect();
        if ours.is_empty() {
            return done("Nothing to remove");
        }
        let read = || tailscale::json(&cli, &["serve", "status", "--json"]);
        let Some(s) = read() else { return done("Couldn't read Tailscale's settings; nothing was changed there") };
        // Only our own entries: someone else's on another port is never touched.
        let published: Vec<u16> = ours.iter().filter_map(|to| our_serve_port(&s, *to)).collect();
        if published.is_empty() {
            return done("It wasn't on");
        }
        for port in &published {
            let _ = crate::cmd::capture(&cli, &["serve", &format!("--https={port}"), "off"], Duration::from_secs(30));
        }
        match read().map(|s| ours.iter().filter_map(|to| our_serve_port(&s, *to)).collect::<Vec<_>>()) {
            Some(left) if left.is_empty() => StepResult::Done(None),
            left => {
                let port = left.and_then(|l| l.first().copied()).unwrap_or(published[0]);
                StepResult::Failed(format!("Tailscale still publishes openGym Server on port {port}. Remove it with: tailscale serve --https={port} off"))
            }
        }
    })
}

/// Moves the Mac app to the Bin, or deletes the installed folder (Windows: just after we exit,
/// since a running program's files can't be deleted there).
fn remove_app(p: &Paths) -> Result<Option<String>, String> {
    match Os::current() {
        Os::Mac => {
            if test_home() {
                return Ok(Some("Test mode: the app was left where it is".into()));
            }
            let app = p.resources.parent().and_then(Path::parent).filter(|a| a.extension().is_some_and(|x| x == "app")).ok_or("This isn't an installed app.")?;
            let script = ["-e", "on run argv", "-e", "tell application \"Finder\" to delete (POSIX file (item 1 of argv) as alias)", "-e", "end run"];
            let app = app.to_string_lossy();
            let mut args = script.to_vec();
            args.push(&app);
            match crate::cmd::capture("osascript", &args, Duration::from_secs(60)) {
                Some((true, _)) => Ok(Some("Moved to the Bin".into())),
                _ => Err(format!("Couldn't move {app} to the Bin. Drag it there yourself.")),
            }
        }
        Os::Windows => remove_later(&p.install).map(|()| Some("It is removed in a few seconds".into())),
        Os::Linux => {
            match fs::remove_dir_all(&p.install) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(format!("Couldn't remove {}: {e}", p.install.display())),
                _ => {}
            }
            #[cfg(unix)]
            if let Some(link) = command_link().filter(|l| !test_home() && fs::read_link(l).is_ok_and(|t| t.starts_with(&p.install))) {
                let _ = fs::remove_file(link);
            }
            Ok(None)
        }
    }
}

#[cfg(windows)]
fn remove_later(dir: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    // `ping` waits without a console (`timeout` needs one); raw, because cmd reads its own quotes.
    let line = format!("/C \"ping -n 4 127.0.0.1 >nul & rmdir /S /Q \"{}\"\"", dir.display());
    let mut c = std::process::Command::new("cmd");
    c.raw_arg(line).creation_flags(0x0000_0008 | 0x0800_0000 | 0x0000_0200);
    c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    c.spawn().map(|_| ()).map_err(|e| format!("Couldn't remove {}: {e}", dir.display()))
}
#[cfg(not(windows))]
fn remove_later(dir: &Path) -> Result<(), String> {
    fs::remove_dir_all(dir).map_err(|e| format!("Couldn't remove {}: {e}", dir.display()))
}

pub fn uninstall_steps(p: &Paths, find: Find) -> Vec<Step> {
    let (root, p1, p2, p3) = (p.root.clone(), p.clone(), p.clone(), p.clone());
    vec![
        Step::new("Confirm", move |c| {
            if c.confirmed() {
                return StepResult::Done(None);
            }
            StepResult::NeedsUser { message: format!("This stops openGym Server and removes the app. Your workouts stay in {}.", root.display()), action: "Uninstall".into() }
        }),
        serve_off_step(p, find),
        Step::new("Stopping the server", move |_| {
            if !autostart::is_running(&p1) {
                return done("It wasn't running");
            }
            result(autostart::stop(&p1).map(|()| None))
        }),
        Step::new("Removing the start entries", move |_| result(autostart::remove(&p2).map(|()| None))),
        Step::new("Removing the app", move |_| result(remove_app(&p3))),
    ]
}

pub fn uninstall(p: &Paths) -> Flow {
    let root = p.root.clone();
    Flow::new("Uninstall", uninstall_steps(p, Box::new(tailscale::current_cli)), &p.root)
        .with_next(move || format!("openGym Server is removed. Your workouts are still in {}; delete that folder if you want them gone.", root.display()))
}

/// The owner's .env for the app: his values, the ports his old start entry set outside the file,
/// and no DATA_DIR (the app has its own). A rehearsal only moves the ports off his.
fn adopt_env(his: &str, rehearse: bool, free: &dyn Fn(u16) -> bool) -> String {
    let kept: String = his.split_inclusive('\n').filter(|l| !l.trim_start().starts_with("DATA_DIR=")).collect();
    let (api, web) = if rehearse {
        let api = crate::settings::first_free(3100, None, free);
        (api, crate::settings::first_free(8180, Some(api), free))
    } else {
        (env_port(his, "PORT", 3000), env_port(his, "WEB_PORT", 8080))
    };
    let proxy = env_value(his, "TRUST_PROXY").unwrap_or_else(|| "1".into());
    crate::settings::set_values(&kept, &[("PORT", &api.to_string()), ("WEB_PORT", &web.to_string()), ("TRUST_PROXY", &proxy)])
}

/// Files and bytes under `dir`.
fn tally(dir: &Path) -> io::Result<(u64, u64)> {
    let mut t = (0, 0);
    for e in fs::read_dir(dir)? {
        let e = e?;
        if e.file_type()?.is_dir() {
            let (n, b) = tally(&e.path())?;
            t = (t.0 + n, t.1 + b);
        } else {
            t = (t.0 + 1, t.1 + e.path().symlink_metadata()?.len());
        }
    }
    Ok(t)
}

/// Copies `from` to `to` through a `.partial` folder, checked file for file; an existing `to`
/// (a first start's empty data) is kept aside as `data.before-move`.
fn copy_data(from: &Path, to: &Path) -> io::Result<(u64, u64)> {
    let partial = to.with_file_name("data.partial");
    let _ = fs::remove_dir_all(&partial);
    copy_dir(from, &partial)?;
    let (want, got) = (tally(from)?, tally(&partial)?);
    if want != got {
        return Err(io::Error::other(format!("the copy has {} files ({} bytes), the original {} ({} bytes)", got.0, got.1, want.0, want.1)));
    }
    if to.exists() {
        let aside = to.with_file_name("data.before-move");
        let _ = fs::remove_dir_all(&aside);
        fs::rename(to, aside)?;
    }
    fs::rename(&partial, to)?;
    Ok(got)
}

fn users(db: &Path) -> Option<usize> {
    let v: serde_json::Value = serde_json::from_slice(&fs::read(db).ok()?).ok()?;
    v["users"].as_array().map(Vec::len)
}

#[cfg(unix)]
fn uid() -> u32 {
    unsafe { libc::getuid() }
}
#[cfg(windows)]
fn uid() -> u32 {
    0
}

const OLD_JOBS: [&str; 2] = ["ch.opengym.api", "ch.opengym.web"];

/// The commands that turn the owner's old server back on.
fn undo_old_jobs(u: u32) -> String {
    OLD_JOBS.iter().map(|j| format!("  launchctl enable gui/{u}/{j}; launchctl bootstrap gui/{u} ~/Library/LaunchAgents/{j}.plist\n")).collect()
}

pub fn adopt_steps(p: &Paths, checkout: &Path, rehearse: bool) -> Vec<Step> {
    let old = checkout.to_path_buf();
    let (o1, o2, o3, o4) = (old.clone(), old.clone(), old.clone(), old);
    let (p1, p2, p3, p4, p5) = (p.clone(), p.clone(), p.clone(), p.clone(), p.clone());
    let mut steps = vec![
        Step::new("Reading your current setup", move |_| {
            if !o1.join(".env").is_file() {
                return StepResult::Failed(format!("There is no .env in {}.", o1.display()));
            }
            let Some(n) = users(&o1.join("data").join("db.json")) else { return StepResult::Failed(format!("Couldn't read {}.", o1.join("data").join("db.json").display())) };
            let files = tally(&o1.join("data")).map(|t| t.0).unwrap_or(0);
            done(format!("{n} account{} · {files} files", if n == 1 { "" } else { "s" }))
        }),
        Step::new("Checking this app has no data of its own yet", move |_| {
            if tailscale::accounts_exist(&p1) {
                StepResult::Failed(format!("This app already has accounts in {}. Nothing was changed.", p1.data().display()))
            } else {
                StepResult::Done(None)
            }
        }),
    ];
    if !rehearse {
        steps.push(Step::new("Stopping your old server", |_| {
            for job in OLD_JOBS {
                let target = format!("gui/{}/{job}", uid());
                // Not loaded is fine; disabled so it doesn't come back at the next login. Its plist stays.
                let _ = crate::cmd::capture("launchctl", &["bootout", &target], Duration::from_secs(30));
                if !matches!(crate::cmd::capture("launchctl", &["disable", &target], Duration::from_secs(30)), Some((true, _))) {
                    return StepResult::Failed(format!("Couldn't disable {job}."));
                }
            }
            let t = Instant::now();
            while ![3000, 8080].iter().all(|&port| crate::settings::is_port_free(port)) {
                if t.elapsed() > Duration::from_secs(15) {
                    return StepResult::Failed("The old server stopped, but ports 3000 and 8080 are still in use.".into());
                }
                std::thread::sleep(Duration::from_millis(300));
            }
            // Said now: if a later step fails, the old server stays off until these are run.
            done(format!("Stopped and turned off; its files are kept. To turn it back on:\n{}", undo_old_jobs(uid()).trim_end()))
        }));
    }
    steps.extend([
        Step::new("Copying your data", move |_| {
            if autostart::is_running(&p2)
                && let Err(e) = autostart::stop(&p2)
            {
                return StepResult::Failed(e);
            }
            match fs::create_dir_all(&p2.root).and_then(|()| copy_data(&o2.join("data"), &p2.data())) {
                Ok((n, b)) => done(format!("{n} files, {:.1} MB · the original stays where it is", b as f64 / 1e6)),
                Err(e) => StepResult::Failed(format!("Couldn't copy your data: {e}")),
            }
        }),
        Step::new("Writing the settings", move |_| {
            let his = fs::read_to_string(o3.join(".env")).unwrap_or_default();
            let made = fs::create_dir_all(&p3.logs).and_then(|()| write_env(&p3, &adopt_env(&his, rehearse, &crate::settings::is_port_free)));
            match made {
                Ok(()) => {
                    let e = env(&p3);
                    done(format!("server {}, web page {}", env_port(&e, "PORT", 3000), env_port(&e, "WEB_PORT", 8080)))
                }
                Err(e) => StepResult::Failed(format!("Couldn't write the settings: {e}")),
            }
        }),
    ]);
    if rehearse {
        steps.push(Step::new("Setting it to start by itself", |_| done("Rehearsal: skipped")));
        steps.push(Step::new("Starting the server", move |_| result(autostart::ensure_running(&p4).map(|()| None))));
    } else {
        steps.extend([autostart_step(p, false), restart_step("Starting the server", p)]);
    }
    steps.extend([
        wait_step(p),
        Step::new("Checking your data came across", move |_| {
            let (want, got) = (users(&o4.join("data").join("db.json")), users(&p5.data().join("db.json")));
            if want != got {
                return StepResult::Failed(format!("The app sees {} accounts, your old server had {}.", got.unwrap_or(0), want.unwrap_or(0)));
            }
            if !rehearse {
                let o = env_value(&env(&p5), "ORIGIN").unwrap_or_default();
                if !wait_up(&format!("{}/api/health", o.trim_end_matches('/')), 60, false) {
                    return StepResult::Failed(format!("{o} doesn't answer."));
                }
            }
            done(format!("{} account{} · openGym answers", got.unwrap_or(0), if got == Some(1) { "" } else { "s" }))
        }),
        media_step(p),
    ]);
    steps
}

/// Why `adopt` can't run here: Mac only; a rehearsal never in the real data folder, the real move never in a test one.
pub fn adopt_refusal(rehearse: bool) -> Option<&'static str> {
    if Os::current() != Os::Mac {
        Some("adopt is for macOS only.")
    } else if rehearse && !test_home() {
        Some("A rehearsal needs OPENGYM_SERVER_HOME set to a test folder.")
    } else if !rehearse && test_home() {
        Some("The real move can't use OPENGYM_SERVER_HOME.")
    } else {
        None
    }
}

/// Moves the owner's own install (a checkout run by launchd) into this app, by copying. Mac only.
pub fn adopt(p: &Paths, checkout: &Path, rehearse: bool) -> Flow {
    let q = p.clone();
    Flow::new("Move your server", adopt_steps(p, checkout, rehearse), &p.root).with_next(move || {
        let e = env(&q);
        if rehearse {
            return format!("Rehearsal done: the copy runs at http://localhost:{}. Your old server wasn't touched.\nStop the copy with `opengym-server stop`.", env_port(&e, "WEB_PORT", 8080));
        }
        let (u, o, l) = (uid(), env_value(&e, "ORIGIN").unwrap_or_default(), autostart::LABEL);
        format!(
            "openGym now runs in this app at {o}. Sign in on your phone to check.\nTo go back:\n  launchctl bootout gui/{u}/{l}; rm ~/Library/LaunchAgents/{l}.plist\n{}",
            undo_old_jobs(u)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_login_item_follows_a_newer_copy() {
        let (apps, home) = (Path::new("/Applications/openGym Server.app"), Path::new("/Users/u/Applications/openGym Server.app"));
        // Opened a newer copy than the one the login item starts: point the item at it.
        assert!(repoint(apps, home, Some("2.0.0-27"), Some("1.4.6-14")));
        assert!(repoint(apps, home, Some("2.0.0-27"), None), "the old copy has no build.txt");
        // The same copy, an older one, or a run from source: leave the item alone.
        assert!(!repoint(apps, apps, Some("2.0.0-27"), Some("1.4.6-14")));
        assert!(!repoint(apps, home, Some("1.4.6-14"), Some("2.0.0-27")));
        assert!(!repoint(apps, home, None, Some("2.0.0-27")));
    }
    use crate::paths::temp;
    #[cfg(unix)]
    use crate::steps::run_in_terminal;
    use crate::steps::StepState;

    fn titles(steps: &[Step]) -> Vec<&str> {
        steps.iter().map(|s| s.title.as_str()).collect()
    }

    fn no_tailscale() -> Find {
        Box::new(|| None)
    }

    #[test]
    fn nutrition_flow_titles() {
        let p = temp("nutrition-titles");
        assert_eq!(titles(&nutrition_steps(&p, no_tailscale())), ["Writing openNutrition's settings", "Setting up the food database", "Starting openNutrition"]);
        fs::write(p.env_file(), crate::settings::with_origin(&crate::settings::default_env(3000, 8080), "m.t.ts.net", 443)).unwrap();
        assert_eq!(
            titles(&nutrition_steps(&p, no_tailscale())),
            [
                "Writing openNutrition's settings",
                "Finding Tailscale",
                "Checking Tailscale is signed in with HTTPS on",
                "Publishing openNutrition on your Tailscale network",
                "Saving openNutrition's address",
                "Setting up the food database",
                "Starting openNutrition",
                "Checking openNutrition's address answers"
            ],
            "published before it first starts"
        );
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn nutrition_port_never_opengyms() {
        use serde_json::json;
        let proxy = |to: u16| json!({"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{to}")}}});
        let opengym = json!({"TCP": {"443": {}}, "Web": {"m:443": proxy(8080)}});
        assert_eq!(plan_nutrition_port(&opengym, 3100), Some((8443, false)));
        let both = json!({"TCP": {"443": {}, "8443": {}}, "Web": {"m:443": proxy(8080), "m:8443": proxy(3100)}});
        assert_eq!(plan_nutrition_port(&both, 3100), Some((8443, true)), "already ours");
        let full = json!({"TCP": {"443": {}, "8443": {}, "10000": {}}, "Web": {"m:443": proxy(8080)}});
        assert_eq!(plan_nutrition_port(&full, 3100), None, "openGym keeps 443; openNutrition gets none");
    }

    #[test]
    fn phone_flow_publishes_nutrition_when_set_up() {
        let p = temp("phone-nutrition");
        assert!(!titles(&phone_steps(&p, true, no_tailscale())).contains(&"Publishing openNutrition on your Tailscale network"));
        fs::write(p.nutrition_env(), "PORT=3100\n").unwrap();
        let t = phone_steps(&p, true, no_tailscale());
        let t = titles(&t);
        let at = t.iter().position(|s| *s == "Publishing openNutrition on your Tailscale network").unwrap();
        assert!(at < t.iter().position(|s| *s == "Restarting the server").unwrap(), "saved before the restart reads it");
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn nutrition_needed_until_loaded() {
        let p = temp("nutrition-needed");
        assert!(!nutrition_needed(&p), "this copy has no openNutrition");
        let q = installed(&p);
        fs::create_dir_all(&q.resources).unwrap();
        fs::write(q.resources.join("NUTRITION_VERSION"), "0.3.0").unwrap();
        assert!(nutrition_needed(&p));
        fs::create_dir_all(q.nutrition()).unwrap();
        fs::write(q.nutrition().join("catalogue-loaded"), "").unwrap();
        assert!(!nutrition_needed(&p));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn nutrition_env_written_once() {
        let p = temp("nutrition-env");
        fs::write(p.env_file(), crate::settings::default_env(3000, 8080)).unwrap();
        let first = ensure_nutrition_env(&p).unwrap();
        assert_eq!(ensure_nutrition_env(&p).unwrap(), first, "the password stays");
        assert!(!nutrition_password(&first).is_empty());
        assert!(p.nutrition().join("uploads").is_dir());
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(p.nutrition_env()).unwrap().permissions()) & 0o777, 0o600);
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn catalogue_marker_only_after_restore() {
        let p = temp("catalogue");
        fs::create_dir_all(&p.resources).unwrap();
        fs::create_dir_all(p.nutrition()).unwrap();
        fs::write(p.resources.join("NUTRITION_VERSION"), "0.3.0\n").unwrap();
        let fails = |tool: &str, _: &[&str]| if tool == "pg_restore" { Err("pg_restore: broken".to_string()) } else { Ok(String::new()) };
        assert_eq!(load_catalogue(&p, &fails), Err("pg_restore: broken".into()));
        assert!(!p.nutrition().join("catalogue-loaded").exists());
        let calls = Mutex::new(vec![]);
        let works = |tool: &str, args: &[&str]| {
            calls.lock().unwrap().push(format!("{tool} {}", args.join(" ")));
            Ok(String::new())
        };
        load_catalogue(&p, &works).unwrap();
        assert!(p.nutrition().join("catalogue-loaded").exists());
        assert_eq!(fs::read_to_string(p.nutrition().join("version")).unwrap(), "0.3.0");
        let c = calls.lock().unwrap();
        assert!(c[2].starts_with("pg_restore --no-owner -d opennutrition "), "{c:?}");
        drop(c);
        load_catalogue(&p, &|_, _| Err("not again".into())).unwrap();
        fs::remove_dir_all(&p.root).unwrap();
    }

    /// Swaps the bodies that would touch this computer (start entries, the server, the network) for "done".
    fn fake(mut steps: Vec<Step>, titles: &[&str]) -> Vec<Step> {
        for s in steps.iter_mut().filter(|s| titles.contains(&s.title.as_str())) {
            *s = Step::new(s.title.clone(), |_| StepResult::Done(Some("fake".into())));
        }
        steps
    }

    fn kinds(f: &Flow) -> Vec<&'static str> {
        f.state()
            .steps
            .iter()
            .map(|s| match s.state {
                StepState::Waiting => "waiting",
                StepState::Working { .. } => "working",
                StepState::Done(_) => "done",
                StepState::NeedsUser { .. } => "needs_user",
                StepState::Failed(_) => "failed",
            })
            .collect()
    }

    #[test]
    fn setup_marks_news_seen_before_it_runs() {
        // An unfinished set-up must not show "What's new" on a first install.
        let p = temp("flow-news");
        let _flow = setup(&p, Mode::Local);
        assert_eq!(crate::news::seen(&p.root).as_deref(), Some(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn setup_local_titles() {
        let p = temp("flow-local");
        assert_eq!(
            titles(&setup_steps(&p, Mode::Local, no_tailscale())),
            [
                "Installing the app files",
                "Creating your settings",
                "Setting it to start by itself",
                "Starting the server",
                "Waiting for openGym to answer",
                "Downloading the exercise pictures from openGym",
            ]
        );
        let none = |_: &str| None;
        let x11 = |k: &str| (k == "DISPLAY").then(|| ":0".to_string());
        assert_eq!(Mode::default_for(Os::Linux, &none), Mode::Headless);
        assert_eq!(Mode::default_for(Os::Linux, &x11), Mode::Local);
        assert_eq!(Mode::default_for(Os::Mac, &none), Mode::Local);
        assert_eq!(Mode::default_for(Os::Windows, &none), Mode::Local);
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn setup_headless_has_tailscale_steps() {
        let p = temp("flow-headless");
        assert_eq!(
            titles(&setup_steps(&p, Mode::Headless, no_tailscale())),
            [
                "Installing the app files",
                "Creating your settings",
                "Finding Tailscale",
                "Checking Tailscale is signed in with HTTPS on",
                "Publishing openGym on your Tailscale network",
                "Saving the new address",
                "Setting it to start by itself",
                "Starting the server",
                "Waiting for openGym to answer",
                "Downloading the exercise pictures from openGym",
                "Checking the address answers",
            ]
        );
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn headless_without_tailscale_fails_at_finding() {
        let p = temp("flow-no-ts");
        let steps = fake(setup_steps(&p, Mode::Headless, no_tailscale()), &["Installing the app files"]);
        let f = Flow::new("Set-up", steps, &p.root);
        f.run_from(0);
        assert_eq!(&kinds(&f)[..4], ["done", "done", "failed", "waiting"]);
        assert!(matches!(&f.state().steps[2].state, StepState::Failed(m) if m.contains("tailscale.com/download")));
        // The settings were written before it stopped; nothing was started.
        assert!(p.env_file().exists());
        assert!(!autostart::is_running(&p));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn install_files_swaps_in_a_copy() {
        let p = temp("flow-install");
        fs::create_dir_all(p.resources.join("server")).unwrap();
        fs::write(p.resources.join("server").join("web.mjs"), "new").unwrap();
        fs::create_dir_all(&p.install).unwrap();
        fs::write(p.install.join("old-only"), "old").unwrap();
        let said = install_files(&p).unwrap().unwrap();
        assert!(said.starts_with(&p.install.display().to_string()), "{said}");
        assert_eq!(fs::read_to_string(p.install.join("server").join("web.mjs")).unwrap(), "new");
        assert!(!p.install.join("old-only").exists());
        assert!(!p.install.with_extension("new").exists() && !p.install.with_extension("old").exists());
        assert_eq!(install_files(&Paths { resources: p.install.clone(), ..p.clone() }).unwrap().as_deref(), Some("Already in place"));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn install_files_takes_the_whole_app() {
        let p = temp("flow-install-app");
        let contents = p.root.join("update").join("b").join("X.app").join("Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        fs::create_dir_all(contents.join("Resources")).unwrap();
        fs::write(contents.join("Info.plist"), "plist").unwrap();
        fs::write(contents.join("MacOS").join("bin"), "bin").unwrap();
        fs::write(contents.join("Resources").join("build.txt"), "9.9.9-1").unwrap();
        let q = Paths { resources: contents.join("Resources"), ..p.clone() };
        install_files(&q).unwrap();
        assert!(p.install.join("Contents").join("Info.plist").is_file());
        assert!(p.install.join("Contents").join("MacOS").join("bin").is_file());
        assert!(p.install.join("Contents").join("Resources").join("build.txt").is_file());
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn swap_in_keeps_old_when_stopped_short() {
        let d = std::env::temp_dir().join(format!("ogs-swap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let (from, to) = (d.join("from"), d.join("to"));
        fs::create_dir_all(&from).unwrap();
        fs::write(from.join("new-only"), "new").unwrap();
        fs::create_dir_all(&to).unwrap();
        fs::write(to.join("old-only"), "old").unwrap();
        assert_eq!(swap_in(&from, &to, || Err("stopped".into())), Err("stopped".into()));
        assert!(to.join("old-only").is_file() && !to.join("new-only").exists());
        swap_in(&from, &to, || Ok(())).unwrap();
        assert!(to.join("new-only").is_file() && !to.join("old-only").exists());
        assert!(!to.with_extension("new").exists() && !to.with_extension("old").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn upgrade_from_staged_copy_targets_install() {
        let p = temp("flow-staged");
        let q = Paths { resources: p.root.join("update").join("9.9.9-1").join("opengym-server"), ..p.clone() };
        let f = upgrade(&q);
        assert_eq!(f.state().steps[0].title, "Installing the new app files");
        // The installed copy itself has nothing to install.
        let i = Paths { resources: installed_resources(&p), ..p.clone() };
        assert_ne!(upgrade(&i).state().steps[0].title, "Installing the new app files");
        fs::remove_dir_all(&p.root).unwrap();
    }

    // A stand-in for the Tailscale CLI: answers from files in `dir`, logs every call to `dir/calls`.
    #[cfg(unix)]
    fn fake_cli(dir: &Path, serve: &str, serve_after_off: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let status = r#"{"BackendState":"Running","CertDomains":["m.t.ts.net"],"Self":{"DNSName":"m.t.ts.net."}}"#;
        fs::write(dir.join("status.json"), status).unwrap();
        fs::write(dir.join("serve.json"), serve).unwrap();
        fs::write(dir.join("serve-after.json"), serve_after_off).unwrap();
        let d = dir.display();
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{d}/calls'\ncase \"$*\" in\n\"status --json\") cat '{d}/status.json' ;;\n\"serve status --json\") if [ -e '{d}/changed' ]; then cat '{d}/serve-after.json'; else cat '{d}/serve.json'; fi ;;\nserve*) touch '{d}/changed' ;;\nesac\n"
        );
        let cli = dir.join("tailscale");
        fs::write(&cli, script).unwrap();
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
        cli
    }

    #[cfg(unix)]
    fn calls(dir: &Path) -> String {
        fs::read_to_string(dir.join("calls")).unwrap_or_default()
    }

    // Someone else's entry on 443 → 8080, and (optionally) ours on 8443 → 8081.
    #[cfg(unix)]
    fn serve_json(ours: bool) -> String {
        let mine = if ours { r#","m.t.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:8081"}}}"# } else { "" };
        let tcp = if ours { r#","8443":{"HTTPS":true}"# } else { "" };
        format!(r#"{{"TCP":{{"443":{{"HTTPS":true}}{tcp}}},"Web":{{"m.t.ts.net:443":{{"Handlers":{{"/":{{"Proxy":"http://127.0.0.1:8080"}}}}}}{mine}}}}}"#)
    }

    #[cfg(unix)]
    #[test]
    fn phone_refuses_with_accounts_unless_yes() {
        let p = temp("flow-phone");
        fs::write(p.env_file(), crate::settings::default_env(3001, 8081)).unwrap();
        fs::create_dir_all(p.data()).unwrap();
        fs::write(p.data().join("db.json"), r#"{"users":[{"id":"a"}]}"#).unwrap();
        let cli = fake_cli(&p.root, &serve_json(false), &serve_json(true));
        let system = ["Restarting the server", "Checking the address answers"];
        let flow = |yes| {
            let c = cli.clone();
            Flow::new("Phone access", fake(phone_steps(&p, yes, Box::new(move || Some(c.clone()))), &system), &p.root)
        };
        let no = flow(false);
        assert_eq!(run_in_terminal(&no, false), 1);
        assert_eq!(kinds(&no)[..4], ["done", "done", "needs_user", "waiting"]);
        assert!(!calls(&p.root).contains("--bg"), "nothing may change before the yes:\n{}", calls(&p.root));
        assert!(env(&p).contains("ORIGIN=http://localhost:8081"));
        let yes = flow(true);
        assert_eq!(run_in_terminal(&yes, false), 0);
        // 443 is someone else's: ours goes on the next free port, and the address follows.
        assert!(calls(&p.root).contains("serve --bg --https=8443 http://127.0.0.1:8081\n"), "{}", calls(&p.root));
        assert_eq!(env_value(&env(&p), "ORIGIN").as_deref(), Some("https://m.t.ts.net:8443"));
        assert_eq!(env_value(&env(&p), "RP_ID").as_deref(), Some("m.t.ts.net"));
        // Again with the same address: no warning, and our entry is reused, not added twice.
        fs::remove_file(p.root.join("calls")).unwrap();
        assert_eq!(run_in_terminal(&flow(false), false), 0);
        assert!(!calls(&p.root).contains("--bg"), "{}", calls(&p.root));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn env_drops_data_dir() {
        let his = "RP_ID=m.t.ts.net\nORIGIN=https://m.t.ts.net\nDATA_DIR=/old/data\nWEB_PORT=8080\n";
        let e = adopt_env(his, false, &|_| true);
        assert!(!e.contains("DATA_DIR"), "{e}");
        // The old start entry set PORT and TRUST_PROXY outside the file: now they are in it.
        assert_eq!(env_value(&e, "PORT").as_deref(), Some("3000"));
        assert_eq!(env_value(&e, "WEB_PORT").as_deref(), Some("8080"));
        assert_eq!(env_value(&e, "TRUST_PROXY").as_deref(), Some("1"));
        assert_eq!(env_value(&e, "ORIGIN").as_deref(), Some("https://m.t.ts.net"));
    }

    #[test]
    fn rehearse_changes_ports_only() {
        let his = "# mine\nRP_ID=m.t.ts.net\nORIGIN=https://m.t.ts.net\nPORT=3000\nWEB_PORT=8080\nINVITE_ONLY=1\n";
        let real = adopt_env(his, false, &|_| true);
        let rehearsal = adopt_env(his, true, &|p| p != 3100);
        assert_eq!(env_value(&rehearsal, "PORT").as_deref(), Some("3101"));
        assert_eq!(env_value(&rehearsal, "WEB_PORT").as_deref(), Some("8180"));
        let strip = |t: &str| t.lines().filter(|l| !l.starts_with("PORT=") && !l.starts_with("WEB_PORT=")).collect::<Vec<_>>().join("\n");
        assert_eq!(strip(&rehearsal), strip(&real));
        assert_eq!(strip(&real), strip(&format!("{his}TRUST_PROXY=1\n")));
    }

    #[test]
    fn undo_restores_both_old_jobs() {
        let t = undo_old_jobs(501);
        for job in OLD_JOBS {
            assert!(t.contains(&format!("launchctl enable gui/501/{job}; launchctl bootstrap gui/501 ~/Library/LaunchAgents/{job}.plist")), "{t}");
        }
    }

    #[test]
    fn refuses_when_target_has_users() {
        let p = temp("flow-adopt");
        let old = p.root.join("checkout");
        fs::create_dir_all(old.join("data")).unwrap();
        fs::write(old.join(".env"), "ORIGIN=https://m.t.ts.net\n").unwrap();
        fs::write(old.join("data").join("db.json"), r#"{"users":[{"id":"old"}]}"#).unwrap();
        fs::create_dir_all(p.data()).unwrap();
        fs::write(p.data().join("db.json"), r#"{"users":[{"id":"new"}]}"#).unwrap();
        let f = Flow::new("Move", adopt_steps(&p, &old, true), &p.root);
        f.run_from(0);
        assert_eq!(&kinds(&f)[..3], ["done", "failed", "waiting"]);
        assert!(matches!(&f.state().steps[0].state, StepState::Done(Some(m)) if m.contains("1 account")));
        // The app's own data is left as it was, and no settings were written.
        assert!(fs::read_to_string(p.data().join("db.json")).unwrap().contains("new"));
        assert!(!p.env_file().exists());
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn copy_counts_match() {
        let p = temp("flow-adopt-copy");
        let old = p.root.join("old-data");
        fs::create_dir_all(old.join("sub")).unwrap();
        fs::write(old.join("db.json"), "{}").unwrap();
        fs::write(old.join("sub").join("x"), "12345").unwrap();
        fs::create_dir_all(p.data()).unwrap();
        fs::write(p.data().join("db.json"), r#"{"users":[]}"#).unwrap();
        assert_eq!(copy_data(&old, &p.data()).unwrap(), (2, 7));
        assert_eq!(fs::read_to_string(p.data().join("sub").join("x")).unwrap(), "12345");
        // The empty data folder a first start made is kept aside, not deleted.
        assert!(p.root.join("data.before-move").join("db.json").exists());
        assert!(!p.root.join("data.partial").exists());
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_only_removes_our_serve_entry() {
        let p = temp("flow-uninstall");
        fs::write(p.env_file(), crate::settings::default_env(3001, 8081)).unwrap();
        let system = ["Stopping the server", "Removing the start entries", "Removing the app"];
        let run = |cli: PathBuf| {
            let f = Flow::new("Uninstall", fake(uninstall_steps(&p, Box::new(move || Some(cli.clone()))), &system), &p.root);
            run_in_terminal(&f, true)
        };
        assert_eq!(run(fake_cli(&p.root, &serve_json(true), &serve_json(false))), 0);
        let c = calls(&p.root);
        assert!(c.contains("serve --https=8443 off\n"), "{c}");
        assert!(!c.contains("--https=443"), "someone else's entry was touched:\n{c}");
        // Only someone else's entry: nothing is turned off.
        fs::remove_file(p.root.join("calls")).unwrap();
        fs::remove_file(p.root.join("changed")).unwrap();
        assert_eq!(run(fake_cli(&p.root, &serve_json(false), &serve_json(false))), 0);
        assert!(!calls(&p.root).contains("off"), "{}", calls(&p.root));
        // Tailscale says ours is still there after "off": the step fails with the command to run.
        fs::remove_file(p.root.join("calls")).unwrap();
        assert_eq!(run(fake_cli(&p.root, &serve_json(true), &serve_json(true))), 1);
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn phone_warns_once_for_nutrition_before_changing_opengym() {
        let p = temp("flow-phone-nutrition");
        fs::write(p.env_file(), crate::settings::default_env(3001, 8081)).unwrap();
        fs::create_dir_all(p.data()).unwrap();
        fs::create_dir_all(p.nutrition()).unwrap();
        fs::write(p.nutrition().join("catalogue-loaded"), "").unwrap();
        fs::write(p.nutrition_env(), crate::settings::nutrition_env(3100, 5433, "pw", "http://127.0.0.1:3100", "http://127.0.0.1:8081", "", &p.nutrition().join("uploads"), "3.0.0")).unwrap();
        let after = r#"{"TCP":{"443":{"HTTPS":true},"8443":{"HTTPS":true},"10000":{"HTTPS":true}},"Web":{"m.t.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:8080"}}},"m.t.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:8081"}}},"m.t.ts.net:10000":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3100"}}}}}"#;
        let cli = fake_cli(&p.root, &serve_json(false), after);
        let system = ["Restarting the server", "Checking the address answers"];
        let make = || {
            let c = cli.clone();
            Flow::new("Phone access", fake(phone_steps(&p, false, Box::new(move || Some(c.clone()))), &system), &p.root)
        };
        // Only openNutrition has accounts: warns before changing openGym.
        let only_nut = make();
        assert_eq!(run_in_terminal(&only_nut, false), 1);
        assert_eq!(kinds(&only_nut)[..4], ["done", "done", "needs_user", "waiting"]);
        assert!(matches!(&only_nut.state().steps[2].state, StepState::NeedsUser { message, .. } if message.contains("openNutrition's passkeys")));
        assert!(!calls(&p.root).contains("--bg"), "nothing may change before confirmation:\n{}", calls(&p.root));
        assert!(env(&p).contains("ORIGIN=http://localhost:8081"));
        // Both have accounts: one confirmation at accounts_step publishes both with no second prompt.
        fs::write(p.data().join("db.json"), r#"{"users":[{"id":"a"}]}"#).unwrap();
        let both = make();
        both.run_from(0);
        assert!(matches!(&both.state().steps[2].state, StepState::NeedsUser { message, .. } if message.contains("openGym and openNutrition")));
        both.confirm();
        assert!(both.state().finished, "{:?}", both.state().steps);
        assert_eq!(env_value(&env(&p), "ORIGIN").as_deref(), Some("https://m.t.ts.net:8443"));
        assert_eq!(env_value(&fs::read_to_string(p.nutrition_env()).unwrap(), "APP_URL").as_deref(), Some("https://m.t.ts.net:10000"));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn uninstall_removes_both_serve_entries() {
        let p = temp("flow-uninstall-both");
        fs::write(p.env_file(), crate::settings::default_env(3001, 8081)).unwrap();
        fs::create_dir_all(p.nutrition()).unwrap();
        fs::write(p.nutrition_env(), crate::settings::nutrition_env(3100, 5433, "pw", "https://m.t.ts.net:10000", "http://127.0.0.1:8081", "https://m.t.ts.net:8443", &p.nutrition().join("uploads"), "3.0.0")).unwrap();
        let both = r#"{"TCP":{"443":{"HTTPS":true},"8443":{"HTTPS":true},"10000":{"HTTPS":true}},"Web":{"m.t.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:8080"}}},"m.t.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:8081"}}},"m.t.ts.net:10000":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3100"}}}}}"#;
        let cli = fake_cli(&p.root, both, &serve_json(false));
        let system = ["Stopping the server", "Removing the start entries", "Removing the app"];
        let f = Flow::new("Uninstall", fake(uninstall_steps(&p, Box::new(move || Some(cli.clone()))), &system), &p.root);
        assert_eq!(run_in_terminal(&f, true), 0);
        let c = calls(&p.root);
        assert!(c.contains("serve --https=8443 off\n"), "{c}");
        assert!(c.contains("serve --https=10000 off\n"), "{c}");
        assert!(!c.contains("--https=443"), "someone else's entry was touched:\n{c}");
        fs::remove_dir_all(&p.root).unwrap();
    }
}
