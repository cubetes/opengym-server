// `opengym-server run`: keeps openGym's API and web.mjs running on the bundled Node, and once set up,
// PostgreSQL and openNutrition; makes the daily backup.
use crate::backup;
use crate::paths::Paths;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

const ROTATE_AT: u64 = 10_000_000;
const BACKUP_EVERY: Duration = Duration::from_secs(600);

/// Held while this process is the supervisor; `run.pid` names it for `stop` and the Windows start.
pub struct PidLock {
    _file: File,
    pid_file: PathBuf,
}

impl Drop for PidLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.pid_file);
    }
}

/// One supervisor per data folder. The OS drops the lock when its holder dies, so a pid left by a
/// crash is taken over, and a recycled pid can't block a start.
pub fn lock(root: &Path) -> Result<PidLock, String> {
    let fail = |e: std::io::Error| format!("Couldn't lock {}: {e}", root.display());
    fs::create_dir_all(root).map_err(fail)?;
    let pid_file = root.join("run.pid");
    // A separate lock file: Windows locks are mandatory, and others must still read run.pid.
    let file = OpenOptions::new().create(true).truncate(false).write(true).open(root.join("run.lock")).map_err(fail)?;
    match file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            let pid = fs::read_to_string(&pid_file).unwrap_or_default();
            return Err(format!("openGym Server is already running (process {}).", pid.trim()));
        }
        Err(TryLockError::Error(e)) => return Err(fail(e)),
    }
    fs::write(&pid_file, std::process::id().to_string()).map_err(fail)?;
    Ok(PidLock { _file: file, pid_file })
}

/// The supervisor's pid while one holds the lock. A pid left by a crash doesn't count: after a
/// reboot it may well name someone else's process.
pub fn running(root: &Path) -> Option<u32> {
    let file = File::open(root.join("run.lock")).ok()?;
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => fs::read_to_string(root.join("run.pid")).ok()?.trim().parse().ok(),
        _ => None, // free: dropping `file` releases it at once
    }
}

/// The wait before starting a child again: 1 s, doubling to 60 s; back to 1 s after 5 min up.
fn next_delay(prev: Duration, up: Duration) -> Duration {
    if prev.is_zero() || up >= Duration::from_secs(300) { Duration::from_secs(1) } else { (prev * 2).min(Duration::from_secs(60)) }
}

fn note(log: &Path, msg: &str) {
    let line = format!("{} openGym Server: {msg}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
    eprint!("{line}");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(log) {
        let _ = f.write_all(line.as_bytes());
    }
}

struct Kid {
    name: &'static str,
    log: PathBuf,
    program: PathBuf,
    cwd: PathBuf,
    args: Vec<OsString>,
    env: Vec<(&'static str, PathBuf)>,
    port: u16,
    /// Started only once something answers on this port (openNutrition waits for its database).
    after_port: Option<u16>,
    /// Started only once this file exists (set-up has made what the child needs).
    gate: Option<PathBuf>,
    /// openNutrition: started only once the database runs its version (backed up before a new one).
    version_gate: Option<Paths>,
    proc: Option<Child>,
    since: Instant,
    delay: Duration,
    due: Instant,
}

#[allow(clippy::too_many_arguments)]
fn new_kid(name: &'static str, log: PathBuf, program: PathBuf, cwd: PathBuf, args: Vec<OsString>, env: Vec<(&'static str, PathBuf)>, port: u16, now: Instant) -> Kid {
    Kid { name, log, program, cwd, args, env, port, after_port: None, gate: None, version_gate: None, proc: None, since: now, delay: Duration::ZERO, due: now }
}

pub(crate) fn port_answers(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], port)), Duration::from_millis(300)).is_ok()
}

/// How PostgreSQL runs: on this computer only. No socket file on Unix (its path would be too long
/// here); Windows makes none.
pub(crate) fn pg_options(port: u16) -> String {
    let o = format!("-p {port} -c listen_addresses=127.0.0.1 -c jit=off -c shared_buffers=32MB -c max_connections=20");
    if cfg!(windows) { o } else { o + " -c unix_socket_directories=''" }
}

pub(crate) fn pg_ctl(pg_ctl: &Path, data: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(pg_ctl);
    c.arg("-D").arg(data).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c
}

/// A supervisor killed outright leaves PostgreSQL running, or its pid file behind: stop the first,
/// remove the second once nothing answers on its port, so the next start isn't refused.
fn clear_stale_pid(data: &Path, ctl: &Path, port: u16) {
    let pid = data.join("postmaster.pid");
    if !pid.exists() {
        return;
    }
    let _ = pg_ctl(ctl, data, &["stop", "-m", "fast", "-w", "-t", "20"]).status();
    if pid.exists() && !port_answers(port) {
        let _ = fs::remove_file(&pid);
    }
}

/// PostgreSQL, run through pg_ctl on every system: on Windows only pg_ctl may start it from an
/// administrator's account (it drops those rights), and so one way of running it is tested everywhere.
/// pg_ctl returns once it answers; from then on a check every few seconds notices a stop.
struct Db {
    data: PathBuf,
    ctl: PathBuf,
    log: PathBuf,
    port: u16,
    starting: Option<Child>,
    up: bool,
    checked: Instant,
    since: Instant,
    delay: Duration,
    due: Instant,
}

impl Db {
    fn tick(&mut self, root: &Path) {
        // Set-up makes the data folder (initdb) after writing nutrition.env.
        if !self.data.join("PG_VERSION").exists() {
            return;
        }
        if let Some(c) = &mut self.starting {
            match c.try_wait() {
                Ok(None) => {}
                Ok(Some(s)) if s.success() && port_answers(self.port) => {
                    self.starting = None;
                    self.up = true;
                    self.checked = Instant::now();
                }
                Ok(Some(s)) => self.failed(&format!("didn't start ({s})")),
                Err(e) => self.failed(&format!("didn't start ({e})")),
            }
        } else if self.up {
            if self.checked.elapsed() >= Duration::from_secs(5) {
                self.checked = Instant::now();
                if !port_answers(self.port) {
                    self.up = false;
                    self.failed("stopped answering");
                }
            }
        } else if Instant::now() >= self.due {
            self.start(root);
        }
    }

    fn start(&mut self, root: &Path) {
        self.since = Instant::now();
        // Still running from before (this supervisor was restarted): keep it.
        if pg_ctl(&self.ctl, &self.data, &["status"]).status().is_ok_and(|s| s.success()) && port_answers(self.port) {
            self.up = true;
            self.checked = Instant::now();
            return;
        }
        clear_stale_pid(&self.data, &self.ctl, self.port);
        let taken = root.join("port-taken");
        if !crate::settings::is_port_free(self.port) {
            let _ = fs::write(&taken, self.port.to_string());
            return self.failed(&format!("can't start: another program is using port {}", self.port));
        }
        if fs::read_to_string(&taken).is_ok_and(|t| t == self.port.to_string()) {
            let _ = fs::remove_file(&taken);
        }
        if fs::metadata(&self.log).is_ok_and(|m| m.len() > ROTATE_AT) {
            let _ = fs::rename(&self.log, self.log.with_extension("log.1"));
        }
        let mut c = pg_ctl(&self.ctl, &self.data, &["start", "-w", "-t", "120", "-o", &pg_options(self.port)]);
        c.arg("-l").arg(&self.log);
        match c.spawn() {
            Ok(child) => self.starting = Some(child),
            Err(e) => self.failed(&format!("couldn't start ({e})")),
        }
    }

    fn failed(&mut self, how: &str) {
        self.starting = None;
        self.delay = next_delay(self.delay, self.since.elapsed());
        self.due = Instant::now() + self.delay;
        note(&self.log, &format!("the database {how}; starting it again in {} s", self.delay.as_secs()));
    }

    /// A fast shutdown: it ends the connections and closes cleanly.
    fn stop(&mut self) {
        if let Some(mut c) = self.starting.take() {
            let _ = c.wait();
        }
        if self.data.join("postmaster.pid").exists() {
            let _ = pg_ctl(&self.ctl, &self.data, &["stop", "-m", "fast", "-w", "-t", "30"]).status();
        }
        self.up = false;
    }
}

/// After the server stops: a database it couldn't stop itself (Windows stops it outright) is stopped
/// cleanly, so nothing keeps running and the next start is clean.
pub fn stop_database(p: &Paths) {
    let data = p.nutrition().join("pg");
    if data.join("postmaster.pid").exists() {
        let _ = pg_ctl(&p.postgres("pg_ctl"), &data, &["stop", "-m", "fast", "-w", "-t", "30"]).status();
    }
}

/// PostgreSQL and openNutrition, once set-up has written `nutrition.env`.
fn nutrition_parts(p: &Paths, now: Instant) -> Option<(Db, Kid)> {
    let (app, pg) = fs::read_to_string(p.nutrition_env()).ok().and_then(|t| crate::settings::nutrition_ports(&t))?;
    let data = p.nutrition().join("pg");
    let db = Db { data, ctl: p.postgres("pg_ctl"), log: p.logs.join("postgres.log"), port: pg, starting: None, up: false, checked: now, since: now, delay: Duration::ZERO, due: now };
    let mut env_flag = OsString::from("--env-file=");
    env_flag.push(p.nutrition_env());
    let kid = Kid {
        after_port: Some(pg),
        gate: Some(p.nutrition().join("catalogue-loaded")),
        version_gate: Some(p.clone()),
        ..new_kid("openNutrition", p.logs.join("nutrition.log"), p.node(), p.nutrition_server(), vec![env_flag, "server.js".into()], vec![], app, now)
    };
    Some((db, kid))
}

impl Kid {
    fn may_start(&self, up: &dyn Fn(u16) -> bool) -> bool {
        self.gate.as_ref().is_none_or(|g| g.exists()) && self.version_gate.as_ref().is_none_or(|p| backup::nutrition_version(p).1) && self.after_port.is_none_or(up)
    }

    /// A port held by someone else is named (log + `port-taken` for the status), not fought over.
    fn start(&mut self, root: &Path) {
        let taken = root.join("port-taken");
        if !crate::settings::is_port_free(self.port) {
            let _ = fs::write(&taken, self.port.to_string());
            return self.stopped(&format!("can't start: another program is using port {}", self.port));
        }
        if fs::read_to_string(&taken).is_ok_and(|t| t == self.port.to_string()) {
            let _ = fs::remove_file(&taken);
        }
        if fs::metadata(&self.log).is_ok_and(|m| m.len() > ROTATE_AT) {
            let _ = fs::rename(&self.log, self.log.with_extension("log.1"));
        }
        let spawned = OpenOptions::new().create(true).append(true).open(&self.log).and_then(|out| {
            let mut c = Command::new(&self.program);
            c.args(&self.args).current_dir(&self.cwd).envs(self.env.iter().map(|(k, v)| (k, v))).stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
            // CREATE_NO_WINDOW: no console window pops up for Node.
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
            c.spawn()
        });
        self.since = Instant::now();
        match spawned {
            Ok(child) => self.proc = Some(child),
            Err(e) => self.stopped(&format!("couldn't start ({e})")),
        }
    }

    fn stopped(&mut self, how: &str) {
        self.delay = next_delay(self.delay, self.since.elapsed());
        self.due = Instant::now() + self.delay;
        self.proc = None;
        note(&self.log, &format!("the {} {how}; starting it again in {} s", self.name, self.delay.as_secs()));
    }

    fn stop(&mut self) {
        let Some(mut c) = self.proc.take() else { return };
        #[cfg(unix)]
        unsafe {
            libc::kill(c.id() as i32, libc::SIGTERM);
        }
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(5) && matches!(c.try_wait(), Ok(None)) {
            sleep(Duration::from_millis(50));
        }
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// Work that may take a while (pg_dump) runs on its own thread, one at a time, so restarts never wait.
#[derive(Default, Clone)]
struct Chore(std::sync::Arc<AtomicBool>);

impl Chore {
    /// False (and nothing runs) while the previous one is still going.
    fn start(&self, f: impl FnOnce() + Send + 'static) -> bool {
        if self.0.swap(true, Ordering::SeqCst) {
            return false;
        }
        let busy = self.0.clone();
        std::thread::spawn(move || {
            f();
            busy.store(false, Ordering::SeqCst);
        });
        true
    }
}

/// Before openNutrition first runs a new version: its database is dumped, else it stays stopped and
/// `nutrition/held` says why (the status shows it); tried again every few minutes.
fn back_up_before_new_version(p: &Paths) {
    let (Some(new), false) = backup::nutrition_version(p) else { return };
    let held = p.nutrition().join("held");
    match backup::before_version(p, &new, &|to| backup::nutrition_dump(p, to)) {
        Ok(()) => {
            let _ = fs::remove_file(&held);
            note(&p.logs.join("nutrition.log"), &format!("backed up the food database before openNutrition {new}"));
        }
        Err(e) => {
            let _ = fs::write(&held, format!("Waiting for a backup before openNutrition {new}: {e}"));
            note(&p.logs.join("nutrition.log"), &format!("openNutrition {new} waits: the backup before it failed ({e})"));
        }
    }
}

const HELD_RETRY: Duration = Duration::from_secs(300);

static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

pub fn run(p: &Paths) -> i32 {
    run_with(p, Duration::from_secs(30))
}

fn run_with(p: &Paths, no_env_pause: Duration) -> i32 {
    let _ = fs::create_dir_all(&p.logs);
    let api_log = p.logs.join("api.log");
    let env = p.env_file();
    if !env.exists() {
        note(&api_log, "no settings yet: open openGym Server once");
        sleep(no_env_pause); // a start entry restarting it at once would spin
        return 1;
    }
    let _lock = match lock(&p.root) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    #[cfg(unix)]
    for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe { libc::signal(s, on_signal as *const () as libc::sighandler_t) };
    }
    let (server, now) = (p.server(), Instant::now());
    let mut env_flag = OsString::from("--env-file=");
    env_flag.push(&env);
    let env_arg = |rest: &[&Path]| -> Vec<OsString> { std::iter::once(env_flag.clone()).chain(rest.iter().map(|x| x.as_os_str().to_owned())).collect() };
    let kid = |name, log: &str, cwd: PathBuf, args, env, port| new_kid(name, p.logs.join(log), p.node(), cwd, args, env, port, now);
    let text = fs::read_to_string(&env).unwrap_or_default();
    let mut kids = vec![
        kid(
            "API",
            "api.log",
            server.join("api"),
            env_arg(&[Path::new("--require"), &server.join("bind-local.cjs"), Path::new("server.js")]),
            vec![("DATA_DIR", p.data()), ("NODE_ENV", "production".into()), ("OPENGYM_COACH_RUNTIME", p.coach_runtime())],
            crate::settings::env_port(&text, "PORT", 3000),
        ),
        // The media are downloaded into the data folder, not shipped (their licence).
        kid(
            "web server",
            "web.log",
            server.clone(),
            env_arg(&[Path::new("web.mjs")]),
            vec![("DIST", server.join("dist")), ("MEDIA", p.media())],
            crate::settings::env_port(&text, "WEB_PORT", 8080),
        ),
    ];
    let mut db: Option<Db> = None;
    note(&api_log, &format!("starting (process {})", std::process::id()));
    let mut backup_at: Option<Instant> = None;
    let (backups, versions) = (Chore::default(), Chore::default());
    let mut version_at: Option<Instant> = None;
    while !STOP.load(Ordering::SeqCst) {
        // Set-up (or the first start after an update) may write nutrition.env while this runs.
        if db.is_none()
            && let Some((d, k)) = nutrition_parts(p, Instant::now())
        {
            db = Some(d);
            kids.push(k);
        }
        if let Some(d) = &mut db {
            d.tick(&p.root);
            if d.up && !backup::nutrition_version(p).1 && p.nutrition().join("catalogue-loaded").exists() && version_at.is_none_or(|t| t.elapsed() >= HELD_RETRY) {
                version_at = Some(Instant::now());
                let p = p.clone();
                versions.start(move || back_up_before_new_version(&p));
            }
        }
        for k in &mut kids {
            match k.proc.as_mut().map(|c| c.try_wait()) {
                Some(Ok(Some(status))) => k.stopped(&format!("stopped ({status})")),
                Some(_) => {}
                None if Instant::now() >= k.due && k.may_start(&port_answers) => k.start(&p.root),
                None => {}
            }
        }
        if backup_at.is_none_or(|t| t.elapsed() >= BACKUP_EVERY) {
            backup_at = Some(Instant::now());
            let (p, log) = (p.clone(), api_log.clone());
            backups.start(move || {
                if let Err(e) = backup::daily_backup(&p, chrono::Local::now().date_naive()) {
                    note(&log, &e);
                }
            });
        }
        sleep(Duration::from_millis(200));
    }
    // openNutrition before its database.
    for k in kids.iter_mut().rev() {
        k.stop();
    }
    if let Some(d) = &mut db {
        d.stop();
    }
    note(&api_log, "stopped");
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::temp;

    #[test]
    fn second_supervisor_refuses() {
        let p = temp("lock-twice");
        let first = lock(&p.root).unwrap();
        let me = std::process::id().to_string();
        assert_eq!(std::fs::read_to_string(p.root.join("run.pid")).unwrap(), me);
        let err = lock(&p.root).err().expect("a second supervisor must not start");
        assert!(err.contains(&me), "{err}");
        drop(first);
        assert!(!p.root.join("run.pid").exists());
        // Free again once closed. A process another test is forking right then shares the lock until
        // its exec, for about a millisecond, so allow a moment.
        let t = Instant::now();
        while let Err(e) = lock(&p.root) {
            assert!(t.elapsed() < Duration::from_secs(1), "{e}");
            sleep(Duration::from_millis(5));
        }
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn stale_pid_is_taken_over() {
        let p = temp("lock-stale");
        // A supervisor that died without cleaning up: its pid is in the file, nothing holds the lock.
        let mut c = std::process::Command::new(if cfg!(windows) { "cmd" } else { "true" });
        if cfg!(windows) {
            c.args(["/C", "exit"]);
        }
        let mut child = c.spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        std::fs::write(p.root.join("run.pid"), dead.to_string()).unwrap();
        let _l = lock(&p.root).unwrap();
        assert_eq!(std::fs::read_to_string(p.root.join("run.pid")).unwrap(), std::process::id().to_string());
        std::fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn backoff_doubles_and_resets() {
        let s = Duration::from_secs;
        assert_eq!(next_delay(Duration::ZERO, s(0)), s(1));
        assert_eq!(next_delay(s(1), s(2)), s(2));
        assert_eq!(next_delay(s(32), s(2)), s(60));
        assert_eq!(next_delay(s(60), s(299)), s(60));
        assert_eq!(next_delay(s(60), s(300)), s(1));
    }

    #[test]
    fn taken_port_is_named_not_fought_over() {
        let p = temp("port-taken");
        fs::create_dir_all(&p.logs).unwrap();
        // Below the systems' automatic ports (32768 and up), so no other test or program is handed
        // this one once it is freed below.
        let held = (20_000..30_000).find_map(|p| std::net::TcpListener::bind(("127.0.0.1", p)).ok()).unwrap();
        let port = held.local_addr().unwrap().port();
        let now = Instant::now();
        let mut k = new_kid("API", p.logs.join("api.log"), p.root.join("no-node-here"), p.root.clone(), vec![], vec![], port, now);
        k.start(&p.root);
        assert!(k.proc.is_none());
        assert_eq!(fs::read_to_string(p.root.join("port-taken")).unwrap(), port.to_string());
        let log = fs::read_to_string(p.logs.join("api.log")).unwrap();
        assert!(log.contains(&format!("another program is using port {port}")), "{log}");
        // Free again: the note goes, whatever happens to the start itself.
        drop(held);
        k.start(&p.root);
        assert!(!p.root.join("port-taken").exists());
        fs::remove_dir_all(&p.root).unwrap();
    }

    fn free_port() -> u16 {
        (30_000..32_000).find(|p| crate::settings::is_port_free(*p)).unwrap() // not the range taken_port_is_named_not_fought_over uses
    }

    #[test]
    fn nutrition_parts_only_when_set_up() {
        let p = temp("nutrition-kids");
        assert!(nutrition_parts(&p, Instant::now()).is_none());
        let env = crate::settings::nutrition_env(3100, 5433, "pw", "http://127.0.0.1:3100", "http://127.0.0.1:8080", "", &p.nutrition().join("uploads"), "3.0.0");
        fs::write(p.nutrition_env(), env).unwrap();
        let (db, k) = nutrition_parts(&p, Instant::now()).unwrap();
        assert_eq!((db.port, db.ctl.clone(), db.data.clone()), (5433, p.postgres("pg_ctl"), p.nutrition().join("pg")));
        assert_eq!((k.name, k.port), ("openNutrition", 3100));
        assert_eq!(k.after_port, Some(5433), "openNutrition waits for the database");
        assert_eq!(k.gate.as_deref(), Some(p.nutrition().join("catalogue-loaded").as_path()));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn opennutrition_waits_for_postgres() {
        let p = temp("nutrition-wait");
        let gate = p.root.join("catalogue-loaded");
        let k = Kid { after_port: Some(5433), gate: Some(gate.clone()), ..new_kid("openNutrition", p.logs.join("n.log"), p.node(), p.root.clone(), vec![], vec![], 3100, Instant::now()) };
        assert!(!k.may_start(&|_| true), "no catalogue yet");
        fs::write(&gate, "").unwrap();
        assert!(!k.may_start(&|_| false), "database not answering");
        assert!(k.may_start(&|port| port == 5433));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn stale_postmaster_pid_is_cleared() {
        let p = temp("pg-stale");
        let data = p.root.join("pg");
        fs::create_dir_all(&data).unwrap();
        let pid = data.join("postmaster.pid");
        fs::write(&pid, "999999\n").unwrap();
        let held = std::net::TcpListener::bind(("127.0.0.1", free_port())).unwrap();
        clear_stale_pid(&data, &p.root.join("no-pg_ctl"), held.local_addr().unwrap().port());
        assert!(pid.exists(), "something answers on the port: not ours to remove");
        clear_stale_pid(&data, &p.root.join("no-pg_ctl"), free_port());
        assert!(!pid.exists(), "nothing on the port: a crash left it");
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn postgres_listens_here_only() {
        let o = pg_options(5433);
        assert!(o.starts_with("-p 5433 -c listen_addresses=127.0.0.1 -c jit=off -c shared_buffers=32MB -c max_connections=20"), "{o}");
        assert_eq!(o.ends_with(" -c unix_socket_directories=''"), cfg!(unix), "{o}");
    }

    /// A real PostgreSQL: `OGS_PG_BIN=<its bin folder> cargo test -- --ignored real_postgres` (CI's package
    /// step checks the same through package.sh).
    #[test]
    #[ignore]
    fn real_postgres_starts_and_stops() {
        let bin = PathBuf::from(std::env::var("OGS_PG_BIN").expect("OGS_PG_BIN"));
        let p = temp("real pg");
        let data = p.root.join("pg data");
        fs::write(p.root.join("pw"), "pw\n").unwrap();
        let ok = Command::new(bin.join("initdb")).arg("-D").arg(&data).arg("--pwfile").arg(p.root.join("pw")).args(["-U", "opennutrition", "-A", "scram-sha-256", "--locale=C"]).stdout(Stdio::null()).status().unwrap();
        assert!(ok.success());
        let now = Instant::now();
        let mut db = Db { data: data.clone(), ctl: bin.join("pg_ctl"), log: p.logs.join("postgres.log"), port: free_port(), starting: None, up: false, checked: now, since: now, delay: Duration::ZERO, due: now };
        fs::create_dir_all(&p.logs).unwrap();
        while !db.up {
            assert!(now.elapsed() < Duration::from_secs(60), "{}", fs::read_to_string(&db.log).unwrap_or_default());
            db.tick(&p.root);
            sleep(Duration::from_millis(200));
        }
        assert!(port_answers(db.port));
        // A restarted supervisor keeps the running database.
        let mut again = Db { up: false, starting: None, ..db };
        again.start(&p.root);
        assert!(again.up && again.starting.is_none());
        again.stop();
        assert!(!data.join("postmaster.pid").exists() && !port_answers(again.port));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn slow_chore_never_blocks() {
        let c = Chore::default();
        let t = Instant::now();
        assert!(c.start(|| sleep(Duration::from_millis(400))));
        assert!(t.elapsed() < Duration::from_millis(100), "returns at once");
        assert!(!c.start(|| panic!("a second one while the first runs")));
        while c.0.load(Ordering::SeqCst) {
            sleep(Duration::from_millis(20));
        }
        assert!(c.start(|| {}), "free again afterwards");
    }

    #[test]
    fn opennutrition_waits_for_its_version_backup() {
        let p = temp("nutrition-version");
        fs::create_dir_all(p.nutrition()).unwrap();
        fs::create_dir_all(&p.resources).unwrap();
        fs::write(p.nutrition().join("catalogue-loaded"), "").unwrap();
        fs::write(p.resources.join("NUTRITION_VERSION"), "0.4.0").unwrap();
        fs::write(p.nutrition().join("version"), "0.3.0").unwrap();
        let k = Kid { gate: Some(p.nutrition().join("catalogue-loaded")), version_gate: Some(p.clone()), ..new_kid("openNutrition", p.logs.join("n.log"), p.node(), p.root.clone(), vec![], vec![], 3100, Instant::now()) };
        assert!(!k.may_start(&|_| true), "a new version waits for its backup");
        fs::write(p.nutrition().join("version"), "0.4.0").unwrap();
        assert!(k.may_start(&|_| true));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn database_waits_for_initdb() {
        let p = temp("db-wait");
        let now = Instant::now();
        let mut db = Db { data: p.root.join("pg"), ctl: p.root.join("no-pg_ctl"), log: p.logs.join("postgres.log"), port: free_port(), starting: None, up: false, checked: now, since: now, delay: Duration::ZERO, due: now };
        db.tick(&p.root);
        assert!(db.starting.is_none() && !db.up, "no data folder yet: nothing started");
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn no_settings_exits_1() {
        let p = temp("run-no-env");
        // The 30 s pause keeps a start entry from restarting it in a tight loop; shortened for tests.
        assert_eq!(run_with(&p, Duration::from_millis(10)), 1);
        let log = std::fs::read_to_string(p.logs.join("api.log")).unwrap();
        assert!(log.contains("no settings yet: open openGym Server once"), "{log}");
        std::fs::remove_dir_all(&p.root).unwrap();
    }
}
