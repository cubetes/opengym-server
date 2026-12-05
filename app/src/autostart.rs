// Start entries: what makes the OS start `opengym-server run` (and the tray) by itself.
use crate::cmd::{capture, kill_tree, spawn_detached};
use crate::paths::Paths;
use crate::supervisor;
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

pub const LABEL: &str = "io.github.cubetes.opengym-server";
pub const TRAY_LABEL: &str = "io.github.cubetes.opengym-server.tray";
// Over 10 s: launchd holds a restart up to 10 s after the job last started, and `kickstart -k` waits for it.
const TOOL_WAIT: Duration = Duration::from_secs(30);
const START_WAIT: Duration = Duration::from_secs(15);
const TEST_NOTE: &str = "Test mode (OPENGYM_SERVER_NO_AUTOSTART=1): no start entry was made.";

fn test_mode() -> bool {
    std::env::var_os("OPENGYM_SERVER_NO_AUTOSTART").is_some_and(|v| v == "1")
}

// A start entry runs with the OS's own environment, so it can't serve a folder chosen by OPENGYM_SERVER_HOME.
fn home_override() -> bool {
    std::env::var_os("OPENGYM_SERVER_HOME").is_some_and(|v| !v.is_empty())
}

// Windows has no per-user start entry for `run` without admin rights: the tray starts it at sign-in.
fn by_pid() -> bool {
    test_mode() || home_override() || cfg!(windows)
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Mac: the icon has a login item of its own (set-up wasn't headless).
pub fn has_tray_entry() -> bool {
    std::env::home_dir().is_some_and(|h| h.join("Library").join("LaunchAgents").join(format!("{TRAY_LABEL}.plist")).exists())
}

/// The Mac app a server login item starts (where set-up found it), from the item's plist.
pub fn bundle_from_plist(plist: &str) -> Option<std::path::PathBuf> {
    let unxml = |s: &str| s.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    let exe = plist.split("<string>").filter_map(|s| s.split_once("</string>")).map(|(v, _)| unxml(v)).find(|v| v.ends_with(".app/Contents/MacOS/opengym-server"))?;
    Path::new(&exe).ancestors().nth(3).map(Path::to_path_buf)
}

pub fn launchd_plist(label: &str, args: &[&str], keep_alive: bool) -> String {
    let args: String = args.iter().map(|a| format!("\t\t<string>{}</string>\n", xml(a))).collect();
    let keep = if keep_alive { "\t<key>KeepAlive</key>\n\t<true/>\n" } else { "" };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">
<plist version=\"1.0\">
<dict>
\t<key>Label</key>
\t<string>{}</string>
\t<key>ProgramArguments</key>
\t<array>
{args}\t</array>
\t<key>RunAtLoad</key>
\t<true/>
{keep}</dict>
</plist>
",
        xml(label)
    )
}

pub fn systemd_unit(exe: &Path) -> String {
    // Inside systemd's quotes: `\` and `"` are escaped, `%` starts a specifier, `$` a variable.
    let q = exe.to_string_lossy().replace('\\', r"\\").replace('"', "\\\"").replace('%', "%%").replace('$', "$$");
    format!(
        "[Unit]
Description=openGym Server (unofficial)

[Service]
ExecStart=\"{q}\" run
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
"
    )
}

pub fn desktop_entry(tray: &Path) -> String {
    let mut q = String::new();
    for c in tray.to_string_lossy().chars() {
        match c {
            '"' | '`' | '$' | '\\' => q.extend(['\\', c]),
            '%' => q.push_str("%%"),
            _ => q.push(c),
        }
    }
    // A desktop file unescapes `\\` once more before it reads the quotes.
    let q = q.replace('\\', r"\\");
    format!("[Desktop Entry]\nType=Application\nName=openGym Server\nComment=Unofficial openGym server status\nExec=\"{q}\"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n")
}

/// The Run key value: a quoted path, so Windows doesn't split it at the spaces.
pub fn run_key_value(tray: &Path) -> String {
    format!("\"{}\"", tray.display())
}

fn tool(program: &str, args: &[&str]) -> Result<(), String> {
    match capture(program, args, TOOL_WAIT) {
        Some((true, _)) => Ok(()),
        Some((false, _)) => Err(format!("`{program} {}` failed.", args.join(" "))),
        None => Err(format!("`{program} {}` didn't answer.", args.join(" "))),
    }
}

#[cfg(unix)]
fn home() -> Result<PathBuf, String> {
    std::env::home_dir().filter(|h| h.is_absolute()).ok_or_else(|| "Couldn't find your home folder.".to_string())
}

#[cfg(unix)]
fn write(path: &Path, text: &str) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("Couldn't write {}: {e}", path.display());
    fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(fail)?;
    fs::write(path, text).map_err(fail)
}

#[cfg(unix)]
fn remove_file(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("Couldn't remove {}: {e}", path.display())),
        _ => Ok(()),
    }
}

/// Makes the OS start the server at login (and the tray too, unless `headless`). Some = a note for the user.
pub fn install(p: &Paths, headless: bool) -> Result<Option<String>, String> {
    if test_mode() {
        return Ok(Some(TEST_NOTE.into()));
    }
    if home_override() {
        return Err("Start entries can't use OPENGYM_SERVER_HOME. Set OPENGYM_SERVER_NO_AUTOSTART=1 too.".into());
    }
    os::install(p, headless)
}

/// Removes the start entries; a running tray is left to quit by itself.
pub fn remove(p: &Paths) -> Result<(), String> {
    if test_mode() || home_override() {
        return Ok(());
    }
    os::remove(p)
}

pub fn is_running(p: &Paths) -> bool {
    supervisor::running(&p.root).is_some()
}

fn wait_for(p: &Paths, done: impl Fn(Option<u32>) -> bool, fail: String) -> Result<(), String> {
    let t = Instant::now();
    while !done(supervisor::running(&p.root)) {
        if t.elapsed() > START_WAIT {
            return Err(fail);
        }
        sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn not_started(p: &Paths) -> String {
    format!("openGym Server didn't start. The logs in {} may say why.", p.logs.display())
}

/// Starts `opengym-server run` ourselves when no supervisor holds the lock (Windows, test mode).
pub fn ensure_running(p: &Paths) -> Result<(), String> {
    if is_running(p) {
        return Ok(());
    }
    if !p.env_file().exists() {
        return Err("There are no settings yet. Run `opengym-server setup` first.".into());
    }
    let exe = p.exe("opengym-server");
    fs::create_dir_all(&p.logs).map_err(|e| format!("Couldn't make {}: {e}", p.logs.display()))?;
    spawn_detached(&exe, &["run"], &p.logs.join("run.log")).map_err(|e| format!("Couldn't start {}: {e}", exe.display()))?;
    wait_for(p, |pid| pid.is_some(), not_started(p))
}

fn stop_by_pid(p: &Paths) -> Result<(), String> {
    if let Some(pid) = supervisor::running(&p.root) {
        kill_tree(pid);
    }
    let stopped = wait_for(p, |pid| pid.is_none(), "openGym Server didn't stop.".into());
    supervisor::stop_database(p);
    stopped
}

pub fn start(p: &Paths) -> Result<(), String> {
    if by_pid() {
        return ensure_running(p);
    }
    os::start(p)?;
    wait_for(p, |pid| pid.is_some(), not_started(p))
}

pub fn stop(p: &Paths) -> Result<(), String> {
    if by_pid() {
        return stop_by_pid(p);
    }
    os::stop(p)?;
    let stopped = wait_for(p, |pid| pid.is_none(), "openGym Server didn't stop.".into());
    supervisor::stop_database(p);
    stopped
}

pub fn restart(p: &Paths) -> Result<(), String> {
    if by_pid() {
        stop_by_pid(p)?;
        return ensure_running(p);
    }
    let old = supervisor::running(&p.root);
    os::restart(p)?;
    wait_for(p, |pid| pid.is_some() && pid != old, not_started(p))
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;

    fn domain() -> String {
        format!("gui/{}", unsafe { libc::getuid() })
    }
    fn agents() -> Result<PathBuf, String> {
        Ok(home()?.join("Library").join("LaunchAgents"))
    }
    fn loaded() -> bool {
        tool("launchctl", &["print", &format!("{}/{LABEL}", domain())]).is_ok()
    }
    fn load() -> Result<(), String> {
        let plist = agents()?.join(format!("{LABEL}.plist"));
        if loaded() { Ok(()) } else { tool("launchctl", &["bootstrap", &domain(), &plist.to_string_lossy()]) }
    }

    pub fn install(p: &Paths, headless: bool) -> Result<Option<String>, String> {
        let dir = agents()?;
        let run = p.exe("opengym-server");
        write(&dir.join(format!("{LABEL}.plist")), &launchd_plist(LABEL, &[&run.to_string_lossy(), "run"], true))?;
        if !headless {
            // Not loaded now: the tray is running already; launchd reads the folder at the next login.
            write(&dir.join(format!("{TRAY_LABEL}.plist")), &launchd_plist(TRAY_LABEL, &[&p.exe("opengym-server-tray").to_string_lossy()], false))?;
        }
        load()?;
        Ok(None)
    }

    pub fn remove(_p: &Paths) -> Result<(), String> {
        if loaded() {
            tool("launchctl", &["bootout", &format!("{}/{LABEL}", domain())])?;
        }
        let dir = agents()?;
        remove_file(&dir.join(format!("{LABEL}.plist")))?;
        remove_file(&dir.join(format!("{TRAY_LABEL}.plist")))
    }

    pub fn start(_p: &Paths) -> Result<(), String> {
        load()?;
        tool("launchctl", &["kickstart", &format!("{}/{LABEL}", domain())])
    }

    // Unloaded until the next login, so KeepAlive doesn't bring it straight back.
    pub fn stop(_p: &Paths) -> Result<(), String> {
        if loaded() { tool("launchctl", &["bootout", &format!("{}/{LABEL}", domain())]) } else { Ok(()) }
    }

    pub fn restart(p: &Paths) -> Result<(), String> {
        if loaded() { tool("launchctl", &["kickstart", "-k", &format!("{}/{LABEL}", domain())]) } else { start(p) }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod os {
    use super::*;
    const UNIT: &str = "opengym-server.service";

    fn config() -> Result<PathBuf, String> {
        match std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|d| d.is_absolute()) {
            Some(d) => Ok(d),
            None => Ok(home()?.join(".config")),
        }
    }
    fn unit_file() -> Result<PathBuf, String> {
        Ok(config()?.join("systemd").join("user").join(UNIT))
    }
    fn desktop_file() -> Result<PathBuf, String> {
        Ok(config()?.join("autostart").join("opengym-server-tray.desktop"))
    }
    fn systemctl(args: &[&str]) -> Result<(), String> {
        let args: Vec<&str> = std::iter::once("--user").chain(args.iter().copied()).collect();
        tool("systemctl", &args).map_err(|e| format!("{e} This computer needs systemd with a user session."))
    }
    fn user() -> Option<String> {
        std::env::var("USER").ok().filter(|u| !u.is_empty()).or_else(|| capture("id", &["-un"], TOOL_WAIT).filter(|r| r.0).map(|r| r.1.trim().to_string()))
    }

    pub fn install(p: &Paths, headless: bool) -> Result<Option<String>, String> {
        write(&unit_file()?, &systemd_unit(&p.exe("opengym-server")))?;
        systemctl(&["daemon-reload"])?;
        systemctl(&["enable", "--now", UNIT])?;
        if !headless {
            write(&desktop_file()?, &desktop_entry(&p.exe("opengym-server-tray")))?;
            return Ok(None);
        }
        // Lingering = the user's services start at boot, before anyone logs in.
        let Some(u) = user() else { return Ok(Some("Run `sudo loginctl enable-linger $USER` so openGym starts without anyone logging in.".into())) };
        if Path::new("/var/lib/systemd/linger").join(&u).exists() || tool("loginctl", &["--no-ask-password", "enable-linger", &u]).is_ok() {
            return Ok(None);
        }
        Ok(Some(format!("Run `sudo loginctl enable-linger {u}` so openGym starts without anyone logging in.")))
    }

    pub fn remove(_p: &Paths) -> Result<(), String> {
        let unit = unit_file()?;
        if unit.exists() {
            systemctl(&["disable", "--now", UNIT])?;
            remove_file(&unit)?;
            let _ = systemctl(&["daemon-reload"]);
        }
        remove_file(&desktop_file()?)
    }

    pub fn start(_p: &Paths) -> Result<(), String> {
        systemctl(&["start", UNIT])
    }
    pub fn stop(_p: &Paths) -> Result<(), String> {
        systemctl(&["stop", UNIT])
    }
    pub fn restart(_p: &Paths) -> Result<(), String> {
        systemctl(&["restart", UNIT])
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    const RUN_VALUE: &str = "openGym Server";

    pub fn install(p: &Paths, _headless: bool) -> Result<Option<String>, String> {
        let value = run_key_value(&p.exe("opengym-server-tray"));
        tool("reg", &["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &value, "/f"])?;
        Ok(None)
    }

    pub fn remove(_p: &Paths) -> Result<(), String> {
        if tool("reg", &["query", RUN_KEY, "/v", RUN_VALUE]).is_ok() { tool("reg", &["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]) } else { Ok(()) }
    }

    // Never called: Windows goes by pid (see by_pid).
    pub fn start(p: &Paths) -> Result<(), String> {
        ensure_running(p)
    }
    pub fn stop(p: &Paths) -> Result<(), String> {
        stop_by_pid(p)
    }
    pub fn restart(p: &Paths) -> Result<(), String> {
        stop_by_pid(p)?;
        ensure_running(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_app_found_from_its_login_item() {
        let at = |exe: &str| bundle_from_plist(&launchd_plist(LABEL, &[exe, "run"], true));
        assert_eq!(at("/Applications/openGym Server.app/Contents/MacOS/opengym-server"), Some(std::path::PathBuf::from("/Applications/openGym Server.app")));
        // Wherever set-up found it: ~/Applications, or a copy Finder renamed.
        assert_eq!(at("/Users/u/Applications/openGym Server 2.app/Contents/MacOS/opengym-server"), Some(std::path::PathBuf::from("/Users/u/Applications/openGym Server 2.app")));
        assert_eq!(at("/Users/u/Apps & <Tools>/openGym Server.app/Contents/MacOS/opengym-server"), Some(std::path::PathBuf::from("/Users/u/Apps & <Tools>/openGym Server.app")));
        assert_eq!(at("/opt/opengym-server"), None);
        assert_eq!(bundle_from_plist("not a plist"), None);
    }
    #[cfg(unix)]
    use crate::paths::temp;
    #[cfg(unix)]
    use std::path::PathBuf;

    #[test]
    fn launchd_plist_escapes_xml() {
        let exe = "/Applications/Tom & Jerry <Test>/openGym Server.app/Contents/MacOS/opengym-server";
        let x = launchd_plist("io.github.cubetes.opengym-server", &[exe, "run"], true);
        assert!(x.contains("<string>/Applications/Tom &amp; Jerry &lt;Test&gt;/openGym Server.app/Contents/MacOS/opengym-server</string>"), "{x}");
        assert!(x.contains("<string>run</string>"));
        assert!(x.contains("<key>KeepAlive</key>"));
        assert!(!launchd_plist("x.tray", &["/a"], false).contains("KeepAlive"));
        #[cfg(target_os = "macos")]
        {
            let f = std::env::temp_dir().join(format!("ogs-plist-{}.plist", std::process::id()));
            std::fs::write(&f, &x).unwrap();
            let ok = std::process::Command::new("plutil").arg("-lint").arg(&f).status().unwrap().success();
            let _ = std::fs::remove_file(&f);
            assert!(ok, "plutil -lint refused:\n{x}");
        }
    }

    #[test]
    fn systemd_unit_quotes_paths() {
        let u = systemd_unit(Path::new("/home/José María/my apps/50%$x\\y/opengym-server"));
        assert!(u.contains("ExecStart=\"/home/José María/my apps/50%%$$x\\\\y/opengym-server\" run\n"), "{u}");
        assert!(u.contains("Restart=on-failure\n"));
        assert!(u.contains("WantedBy=default.target\n"));
    }

    #[test]
    fn desktop_entry_exec() {
        let d = desktop_entry(Path::new("/home/u/my apps/100%/a$b/opengym-server-tray"));
        assert!(d.starts_with("[Desktop Entry]\n"));
        assert!(d.contains("\nType=Application\n"));
        // Quoted for the spaces; `$` escaped for the quotes, then its backslash for the file; `%%` = a `%`.
        assert!(d.contains("\nExec=\"/home/u/my apps/100%%/a\\\\$b/opengym-server-tray\"\n"), "{d}");
    }

    #[test]
    fn run_key_quoted() {
        assert_eq!(run_key_value(Path::new(r"C:\Users\José María\AppData\Local\Programs\openGym Server\opengym-server-tray.exe")), r#""C:\Users\José María\AppData\Local\Programs\openGym Server\opengym-server-tray.exe""#);
    }

    // A stand-in for `opengym-server run` that holds the supervisor's lock like the real one.
    #[cfg(unix)]
    fn fake_run(p: &Paths) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(&p.resources).unwrap();
        let exe = p.exe("opengym-server");
        let script = format!(
            "#!/bin/sh\n[ \"$1\" = run ] || exit 2\nexec perl -MFcntl=:flock -e 'open(L, \">>\", \"$ARGV[0]/run.lock\") or die; flock(L, LOCK_EX | LOCK_NB) or exit 1; open(P, \">\", \"$ARGV[0]/run.pid\"); print P $$; close P; sleep 30' '{}'\n",
            p.root.display()
        );
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        exe
    }

    #[cfg(unix)]
    #[test]
    fn test_mode_start_stop() {
        let p = temp("autostart-pid");
        fake_run(&p);
        assert!(!is_running(&p));
        assert!(ensure_running(&p).unwrap_err().contains("setup"), "no settings yet must refuse");
        std::fs::write(p.env_file(), "PORT=1\n").unwrap();
        ensure_running(&p).unwrap();
        assert!(is_running(&p));
        let pid: u32 = std::fs::read_to_string(p.root.join("run.pid")).unwrap().trim().parse().unwrap();
        ensure_running(&p).unwrap(); // already up: nothing new
        assert_eq!(std::fs::read_to_string(p.root.join("run.pid")).unwrap().trim(), pid.to_string());
        stop_by_pid(&p).unwrap();
        assert!(!is_running(&p));
        assert!(!crate::cmd::pid_alive(pid));
        // A pid left by a crash (here: our own, alive) is not a running server, and is never killed.
        std::fs::write(p.root.join("run.pid"), std::process::id().to_string()).unwrap();
        assert!(!is_running(&p));
        stop_by_pid(&p).unwrap();
        std::fs::remove_dir_all(&p.root).unwrap();
    }
}
