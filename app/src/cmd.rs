// External commands: always an argument list (never a shell string) and always a time limit.
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Runs a tool and returns (exited 0, its output). None = it couldn't start, or it was still
/// running after `timeout` (it is killed then).
pub fn capture(program: impl AsRef<OsStr>, args: &[&str], timeout: Duration) -> Option<(bool, String)> {
    let mut child = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let mut pipe = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    // Read while it runs, so a big output can't fill the pipe and stall the tool.
    thread::spawn(move || {
        let mut out = Vec::new();
        let _ = pipe.read_to_end(&mut out);
        let _ = tx.send(out);
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // A leftover grandchild holding the pipe open counts as hanging.
                let out = rx.recv_timeout(Duration::from_secs(2)).ok()?;
                return Some((status.success(), String::from_utf8_lossy(&out).into_owned()));
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Opens a web address in the default browser.
pub fn open_url(url: &str) -> io::Result<()> {
    let mut c = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        // Not `cmd /C start`: cmd would read `&` and `%` in the address as its own syntax.
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        Command::new("xdg-open")
    };
    let mut child = c.arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    thread::spawn(move || child.wait()); // reaped, so the long-running tray collects no zombies
    Ok(())
}

/// Opens a file in the system's text editor (`.env` has no app of its own).
pub fn open_text(file: &Path) -> io::Result<()> {
    let mut c = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg("-t");
        c
    } else if cfg!(windows) {
        Command::new("notepad")
    } else {
        Command::new("xdg-open")
    };
    let mut child = c.arg(file).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    thread::spawn(move || child.wait());
    Ok(())
}

/// Starts a program that outlives us, its output appended to `log`; returns its pid.
pub fn spawn_detached(program: &Path, args: &[&str], log: &Path) -> io::Result<u32> {
    let out = OpenOptions::new().create(true).append(true).open(log)?;
    let mut c = Command::new(program);
    c.args(args).stdin(Stdio::null()).stdout(out.try_clone()?).stderr(out);
    // Never in the app's folder: Windows can't replace a folder a program has as its current one.
    if let Some(dir) = log.parent() {
        c.current_dir(dir);
    }
    // Its own process group, so kill_tree reaches its children too.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut c, 0);
    // DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0000_0008 | 0x0800_0000 | 0x0000_0200);
    let mut child = c.spawn()?;
    let pid = child.id();
    thread::spawn(move || child.wait()); // while we live, reap it so pid_alive sees it end
    Ok(pid)
}

#[cfg(unix)]
pub fn pid_alive(pid: u32) -> bool {
    let Ok(p) = i32::try_from(pid) else { return false };
    // kill(0, …) would mean "our own process group".
    p > 0 && (unsafe { libc::kill(p, 0) } == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

#[cfg(windows)]
pub fn pid_alive(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    capture("tasklist", &["/FI", &filter, "/FO", "CSV", "/NH"], Duration::from_secs(10))
        .is_some_and(|(_, out)| out.contains(&format!("\",\"{pid}\",")))
}

/// A copy of the program at `exe` is running (us included).
pub fn is_running(exe: &Path) -> bool {
    !running_copies(exe).is_empty()
}

/// Stops every running copy of the program at `exe` (but not us); returns how many.
pub fn kill_program(exe: &Path) -> usize {
    let me = std::process::id();
    let pids: Vec<u32> = running_copies(exe).into_iter().filter(|&p| p != me).collect();
    pids.iter().for_each(|&p| kill(p));
    pids.len()
}

/// The processes running the program at `exe`, matched by its real path.
#[cfg(target_os = "macos")]
fn running_copies(exe: &Path) -> Vec<u32> {
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let exe = real(exe);
    // `comm` is the program's full path here, spaces and all.
    let Some((_, out)) = capture("ps", &["-axo", "pid=,comm="], Duration::from_secs(10)) else { return Vec::new() };
    out.lines().filter_map(|l| l.trim_start().split_once(' ')).filter(|(_, comm)| real(Path::new(comm.trim_start())) == exe).filter_map(|(pid, _)| pid.parse().ok()).collect()
}

#[cfg(all(unix, not(target_os = "macos")))]
fn running_copies(exe: &Path) -> Vec<u32> {
    let exe = std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
    let Ok(procs) = std::fs::read_dir("/proc") else { return Vec::new() };
    procs.flatten().filter_map(|e| Some((e.file_name().to_str()?.parse().ok()?, std::fs::read_link(e.path().join("exe")).ok()?))).filter(|(_, p)| *p == exe).map(|(pid, _)| pid).collect()
}

#[cfg(windows)]
fn running_copies(exe: &Path) -> Vec<u32> {
    // tasklist gives names only; the full path comes from the process list (-eq ignores case).
    // Windows reports full paths with backslashes; ours can mix in forward ones (from settings).
    let exe = std::path::absolute(exe).unwrap_or_else(|_| exe.to_path_buf());
    let path = exe.to_string_lossy().replace('/', "\\").replace('\'', "''");
    let script = format!("Get-CimInstance Win32_Process | Where-Object {{ $_.ExecutablePath -eq '{path}' }} | ForEach-Object {{ $_.ProcessId }}");
    capture("powershell", &["-NoProfile", "-Command", &script], Duration::from_secs(30)).map(|(_, out)| out.lines().filter_map(|l| l.trim().parse().ok()).collect()).unwrap_or_default()
}

/// Stops one process at once, leaving anything it started running.
pub fn kill(pid: u32) {
    #[cfg(unix)]
    if let Ok(p) = i32::try_from(pid)
        && p > 0
    {
        unsafe { libc::kill(p, libc::SIGKILL) };
    }
    #[cfg(windows)]
    let _ = capture("taskkill", &["/PID", &pid.to_string(), "/F"], Duration::from_secs(10));
}

/// Stops a process and everything it started: politely first on Unix, then by force after 5 s.
pub fn kill_tree(pid: u32) {
    #[cfg(unix)]
    let Ok(p) = i32::try_from(pid) else { return };
    #[cfg(unix)]
    unsafe {
        if p <= 0 {
            return;
        }
        if libc::kill(-p, libc::SIGTERM) != 0 {
            libc::kill(p, libc::SIGTERM); // not a group leader: only the process itself
        }
    }
    // Windows has no polite stop for a windowless process.
    #[cfg(windows)]
    let _ = capture("taskkill", &["/PID", &pid.to_string(), "/T", "/F"], Duration::from_secs(10));
    let deadline = Instant::now() + Duration::from_secs(5);
    while pid_alive(pid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
    #[cfg(unix)]
    unsafe {
        libc::kill(-p, libc::SIGKILL); // leftovers in its group
        if pid_alive(pid) {
            libc::kill(p, libc::SIGKILL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    #[ignore = "a program for kill_program_stops_only_that_program to stop"]
    fn sleeps_to_be_stopped() {
        thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn kill_program_stops_only_that_program() {
        // Forward slashes, as a settings path can have on Windows; the match must not care.
        let d = std::path::PathBuf::from(std::env::temp_dir().join(format!("ogs-killprog-{}", std::process::id())).to_string_lossy().replace('\\', "/"));
        fs::create_dir_all(&d).unwrap();
        // Copies of this test program, running only `sleeps_to_be_stopped` (macOS won't run a copy of /bin/sleep).
        let exe = |n: &str| d.join(format!("{n}{}", std::env::consts::EXE_SUFFIX));
        let (mine, other) = (exe("my sleep"), exe("my sleep 2"));
        for f in [&mine, &other] {
            fs::copy(std::env::current_exe().unwrap(), f).unwrap();
        }
        let args = ["--ignored", "--exact", "cmd::tests::sleeps_to_be_stopped"];
        let a = spawn_detached(&mine, &args, &d.join("a.log")).unwrap();
        let b = spawn_detached(&other, &args, &d.join("b.log")).unwrap();
        thread::sleep(Duration::from_millis(500));
        assert!(pid_alive(a) && pid_alive(b));
        assert!(is_running(&mine));
        assert_eq!(kill_program(&mine), 1);
        let gone = Instant::now();
        while pid_alive(a) && gone.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(!pid_alive(a));
        assert!(pid_alive(b), "a program whose path only starts the same is left alone");
        kill(b);
        assert_eq!(kill_program(&d.join("nothing")), 0);
        assert!(!is_running(&d.join("nothing")));
        let _ = fs::remove_dir_all(&d);
    }
    use std::time::Instant;

    fn gone_within(pid: u32, d: Duration) -> bool {
        let t = Instant::now();
        while t.elapsed() < d {
            if !pid_alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    fn sleeper() -> (&'static str, Vec<&'static str>) {
        if cfg!(windows) { ("ping", vec!["-n", "31", "127.0.0.1"]) } else { ("sleep", vec!["30"]) }
    }

    #[test]
    fn capture_ok() {
        let r = if cfg!(windows) { capture("cmd", &["/C", "echo hi"], Duration::from_secs(10)) } else { capture("echo", &["hi"], Duration::from_secs(10)) };
        let (ok, out) = r.unwrap();
        assert!(ok);
        assert_eq!(out.trim_end(), "hi");
        #[cfg(unix)]
        assert_eq!(capture("false", &[], Duration::from_secs(10)).map(|r| r.0), Some(false));
        assert_eq!(capture("no-such-program-ogs", &[], Duration::from_secs(1)), None);
    }

    #[test]
    fn capture_times_out() {
        let (prog, args) = sleeper();
        let t = Instant::now();
        assert_eq!(capture(prog, &args, Duration::from_secs(1)), None);
        assert!(t.elapsed() < Duration::from_secs(3), "took {:?}", t.elapsed());
    }

    #[test]
    fn spawn_detached_and_kill() {
        let log = std::env::temp_dir().join(format!("ogs-cmd-{}.log", std::process::id()));
        let (prog, args) = sleeper();
        let pid = spawn_detached(Path::new(prog), &args, &log).unwrap();
        assert!(pid_alive(pid));
        kill_tree(pid);
        assert!(gone_within(pid, Duration::from_secs(2)));
        let _ = std::fs::remove_file(log);
    }

    #[cfg(unix)]
    #[test]
    fn kill_tree_takes_children() {
        let dir = std::env::temp_dir().join(format!("ogs-tree-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("child.pid");
        let script = format!("sleep 30 & echo $! > '{}'; wait", pidfile.display());
        let pid = spawn_detached(Path::new("sh"), &["-c", &script], &dir.join("log")).unwrap();
        let t = Instant::now();
        let child = loop {
            if let Some(p) = std::fs::read_to_string(&pidfile).ok().and_then(|s| s.trim().parse::<u32>().ok()) {
                break p;
            }
            assert!(t.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(pid_alive(child));
        kill_tree(pid);
        assert!(gone_within(pid, Duration::from_secs(2)));
        assert!(gone_within(child, Duration::from_secs(2)), "the grandchild survived");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
