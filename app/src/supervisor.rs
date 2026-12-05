// `opengym-server run`: keeps openGym's API and web.mjs running on the bundled Node, makes the daily backup.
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
    cwd: PathBuf,
    args: Vec<OsString>,
    env: Vec<(&'static str, PathBuf)>,
    port: u16,
    proc: Option<Child>,
    since: Instant,
    delay: Duration,
    due: Instant,
}

impl Kid {
    /// A port held by someone else is named (log + `port-taken` for the status), not fought over.
    fn start(&mut self, node: &Path, root: &Path) {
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
            let mut c = Command::new(node);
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
    let kid = |name, log: &str, cwd: PathBuf, args, env, port| Kid { name, log: p.logs.join(log), cwd, args, env, port, proc: None, since: now, delay: Duration::ZERO, due: now };
    let text = fs::read_to_string(&env).unwrap_or_default();
    let mut kids = [
        kid(
            "API",
            "api.log",
            server.join("api"),
            env_arg(&[Path::new("--require"), &server.join("bind-local.cjs"), Path::new("server.js")]),
            vec![("DATA_DIR", p.data()), ("NODE_ENV", "production".into())],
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
    note(&api_log, &format!("starting (process {})", std::process::id()));
    let mut backup_at: Option<Instant> = None;
    while !STOP.load(Ordering::SeqCst) {
        for k in &mut kids {
            match k.proc.as_mut().map(|c| c.try_wait()) {
                Some(Ok(Some(status))) => k.stopped(&format!("stopped ({status})")),
                Some(_) => {}
                None if Instant::now() >= k.due => k.start(&p.node(), &p.root),
                None => {}
            }
        }
        if backup_at.is_none_or(|t| t.elapsed() >= BACKUP_EVERY) {
            backup_at = Some(Instant::now());
            if let Err(e) = backup::daily_backup(p, chrono::Local::now().date_naive()) {
                note(&api_log, &e);
            }
        }
        sleep(Duration::from_millis(200));
    }
    for k in &mut kids {
        k.stop();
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
        let mut k = Kid { name: "API", log: p.logs.join("api.log"), cwd: p.root.clone(), args: vec![], env: vec![], port, proc: None, since: now, delay: Duration::ZERO, due: now };
        let node = p.root.join("no-node-here");
        k.start(&node, &p.root);
        assert!(k.proc.is_none());
        assert_eq!(fs::read_to_string(p.root.join("port-taken")).unwrap(), port.to_string());
        let log = fs::read_to_string(p.logs.join("api.log")).unwrap();
        assert!(log.contains(&format!("another program is using port {port}")), "{log}");
        // Free again: the note goes, whatever happens to the start itself.
        drop(held);
        k.start(&node, &p.root);
        assert!(!p.root.join("port-taken").exists());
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
