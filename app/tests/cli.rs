// The CLI as people type it: wrong input is a usage error (exit 2), --help lists the commands.
use std::path::{Path, PathBuf};
use std::process::Command;

fn home(name: &str) -> PathBuf {
    let h = std::env::temp_dir().join(format!("ogs-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&h);
    std::fs::create_dir_all(&h).unwrap();
    h
}

fn cli(home: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_opengym-server"))
        .args(args)
        .env("OPENGYM_SERVER_HOME", home)
        .env("OPENGYM_SERVER_NO_AUTOSTART", "1")
        .output()
        .unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into())
}

#[test]
fn cli_usage_exit_2() {
    let h = home("usage");
    for args in [&[][..], &["nope"], &["setup", "--headless", "--local"], &["setup", "--bogus"], &["phone"], &["phone", "off"], &["coach-runtime"], &["coach-runtime", "bogus"], &["status", "-x"], &["logs", "extra"]] {
        let (code, _, err) = cli(&h, args);
        assert_eq!(code, 2, "{args:?}");
        assert!(err.contains("opengym-server setup"), "{args:?} printed no usage: {err}");
    }
    let (code, out, _) = cli(&h, &["--help"]);
    assert_eq!(code, 0);
    for c in ["setup", "status [--json]", "start | stop | restart", "logs [-f]", "backup", "phone on", "coach-runtime install | remove | status", "update", "uninstall [--yes]", "open", "run"] {
        assert!(out.contains(c), "--help lacks {c}:\n{out}");
    }
    assert!(!out.contains("adopt"), "adopt is not advertised");
    std::fs::remove_dir_all(&h).unwrap();
}

#[test]
fn before_setup() {
    let h = home("fresh");
    // A fresh update check is cached, so this test never asks GitHub.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    std::fs::write(h.join(".upstream-check"), format!("{now}\n\n")).unwrap();
    let (code, out, _) = cli(&h, &["status", "--json"]);
    assert_eq!(code, 0);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!((v["state"].as_str(), v["running"].as_bool()), (Some("down"), Some(false)));
    let (code, out, _) = cli(&h, &["status"]);
    assert_eq!(code, 0);
    assert!(out.contains("openGym is not running"), "{out}");
    // Nothing to open or back up yet: plain errors, not panics; stopping nothing is fine.
    assert_eq!(cli(&h, &["open"]).0, 1);
    assert_eq!(cli(&h, &["backup"]).0, 0);
    assert_eq!(cli(&h, &["stop"]).0, 0);
    let (code, out, _) = cli(&h, &["coach-runtime", "status"]);
    assert_eq!(code, 0);
    assert!(!out.trim().is_empty());
    std::fs::remove_dir_all(&h).unwrap();
}
