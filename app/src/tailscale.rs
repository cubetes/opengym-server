// Phone access: Tailscale's CLI, its Serve settings, and whether openGym is published there.
use crate::cmd::capture;
use crate::paths::{Os, Paths};
use crate::settings::env_value;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PhoneStatus {
    NoTailscale,
    /// Installed, but not usable yet; what the user must do.
    NotReady(String),
    Ready,
    /// The https address openGym is published at.
    On(String),
}

/// The Tailscale CLI: its usual install places first (an app started from Finder or at login gets
/// a bare PATH), then PATH.
pub fn cli(os: Os, path_lookup: &dyn Fn(&str) -> Option<PathBuf>, exists: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let places: &[&str] = match os {
        Os::Mac => &["/Applications/Tailscale.app/Contents/MacOS/Tailscale", "/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale"],
        Os::Windows => &[r"C:\Program Files\Tailscale\tailscale.exe"],
        Os::Linux => &[],
    };
    places.iter().map(PathBuf::from).find(|p| exists(p)).or_else(|| path_lookup("tailscale"))
}

fn on_path(name: &str) -> Option<PathBuf> {
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&file)).find(|p| p.is_file())
}

pub fn current_cli() -> Option<PathBuf> {
    cli(Os::current(), &on_path, &|p| p.is_file())
}

/// A CLI call's JSON answer; None when it fails, hangs (10 s) or isn't JSON.
pub fn json(cli: &Path, args: &[&str]) -> Option<Value> {
    match capture(cli, args, Duration::from_secs(10))? {
        (true, out) => serde_json::from_str(&out).ok(),
        _ => None,
    }
}

/// The HTTPS port of the Serve entry that points at our web page, if any: the only one we ever change.
pub fn our_serve_port(status: &Value, web: u16) -> Option<u16> {
    let ours = format!("http://127.0.0.1:{web}");
    status["Web"].as_object()?.iter().filter(|(_, cfg)| cfg["Handlers"]["/"]["Proxy"] == ours.as_str()).find_map(|(host_port, _)| host_port.rsplit(':').next()?.parse().ok())
}

/// The first HTTPS port Serve doesn't use yet. Someone else's entry is never replaced.
pub fn serve_port(status: &Value) -> Option<u16> {
    [443, 8443, 10000].into_iter().find(|p| status["TCP"].get(p.to_string()).is_none())
}

/// This machine's Tailscale name, without the trailing dot.
pub fn dns_name(status: &Value) -> Option<String> {
    Some(status["Self"]["DNSName"].as_str()?.trim_end_matches('.').to_string()).filter(|h| !h.is_empty())
}

pub fn phone_status(cli: Option<&Path>, status: Option<&Value>, serve: Option<&Value>, web: u16) -> PhoneStatus {
    if cli.is_none() {
        return PhoneStatus::NoTailscale;
    }
    let signed_in = status.filter(|s| s["BackendState"] == "Running");
    let Some((s, host)) = signed_in.and_then(|s| Some((s, dns_name(s)?))) else {
        return PhoneStatus::NotReady("Sign in to Tailscale.".into());
    };
    if s["CertDomains"].as_array().is_none_or(|d| d.is_empty()) {
        return PhoneStatus::NotReady("Turn on HTTPS in your Tailscale admin console.".into());
    }
    match serve.and_then(|v| our_serve_port(v, web)) {
        Some(443) => PhoneStatus::On(format!("https://{host}")),
        Some(port) => PhoneStatus::On(format!("https://{host}:{port}")),
        None => PhoneStatus::Ready,
    }
}

/// Phone access on this machine, asking the CLI (each call at most 10 s).
pub fn phone(p: &Paths) -> PhoneStatus {
    let Some(c) = current_cli() else { return PhoneStatus::NoTailscale };
    let status = json(&c, &["status", "--json"]);
    // No settings = no web port of ours yet; a guessed one could match someone else's entry.
    let web = fs::read_to_string(p.env_file()).ok().and_then(|t| env_value(&t, "WEB_PORT")).and_then(|v| v.parse().ok());
    let serve = web.and_then(|_| json(&c, &["serve", "status", "--json"]));
    phone_status(Some(&c), status.as_ref(), serve.as_ref(), web.unwrap_or(0))
}

/// Accounts in openGym's database. A database that can't be read counts as having some, so the
/// passkey warning is shown rather than skipped.
pub fn accounts_exist(p: &Paths) -> bool {
    match fs::read(p.data().join("db.json")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes).ok().and_then(|db| db["users"].as_array().map(|u| !u.is_empty())).unwrap_or(true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn proxy(to: u16) -> Value {
        json!({"Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{to}")}}})
    }

    // Someone else's server (the owner's, say) on 443 → 8080.
    fn owners() -> Value {
        json!({"TCP": {"443": {"HTTPS": true}}, "Web": {"m.t.ts.net:443": proxy(8080)}})
    }

    fn running(certs: Value) -> Value {
        json!({"BackendState": "Running", "CertDomains": certs, "Self": {"DNSName": "m.t.ts.net."}})
    }

    #[test]
    fn serve_port_skips_used() {
        assert_eq!(serve_port(&json!({})), Some(443));
        assert_eq!(serve_port(&owners()), Some(8443));
        assert_eq!(serve_port(&json!({"TCP": {"443": {}, "8443": {}}})), Some(10000));
    }

    #[test]
    fn none_left_is_none() {
        assert_eq!(serve_port(&json!({"TCP": {"443": {}, "8443": {}, "10000": {}}})), None);
    }

    #[test]
    fn ours_found_by_proxy() {
        let mut both = owners();
        both["Web"]["m.t.ts.net:8443"] = proxy(8081);
        assert_eq!(our_serve_port(&both, 8081), Some(8443));
        assert_eq!(our_serve_port(&both, 8080), Some(443));
    }

    #[test]
    fn others_entry_not_ours() {
        assert_eq!(our_serve_port(&owners(), 8081), None);
        assert_eq!(our_serve_port(&json!({}), 8081), None);
    }

    #[test]
    fn status_on_address_strips_dot() {
        let cli = Some(Path::new("/x/tailscale"));
        let s = running(json!(["m.t.ts.net"]));
        let ours = json!({"TCP": {"8443": {"HTTPS": true}}, "Web": {"m.t.ts.net:8443": proxy(8081)}});
        assert_eq!(phone_status(cli, Some(&s), Some(&ours), 8081), PhoneStatus::On("https://m.t.ts.net:8443".into()));
        assert_eq!(phone_status(cli, Some(&s), Some(&owners()), 8080), PhoneStatus::On("https://m.t.ts.net".into()));
        assert_eq!(phone_status(cli, Some(&s), Some(&owners()), 8081), PhoneStatus::Ready);
        assert_eq!(phone_status(cli, Some(&s), None, 8081), PhoneStatus::Ready);
    }

    #[test]
    fn not_ready_without_certs() {
        let cli = Some(Path::new("/x/tailscale"));
        assert_eq!(phone_status(None, None, None, 8081), PhoneStatus::NoTailscale);
        assert!(matches!(phone_status(cli, None, None, 8081), PhoneStatus::NotReady(_)), "no answer from the CLI");
        let signed_out = json!({"BackendState": "NeedsLogin", "CertDomains": null});
        assert!(matches!(phone_status(cli, Some(&signed_out), None, 8081), PhoneStatus::NotReady(m) if m.contains("Sign in")));
        for certs in [json!([]), json!(null)] {
            assert!(matches!(phone_status(cli, Some(&running(certs)), None, 8081), PhoneStatus::NotReady(m) if m.contains("HTTPS")));
        }
    }

    #[test]
    fn cli_lookup_order() {
        let has = |set: &[&str]| {
            let set: Vec<PathBuf> = set.iter().map(PathBuf::from).collect();
            move |p: &Path| set.iter().any(|s| s == p)
        };
        let on_path = |_: &str| Some(PathBuf::from("/p/tailscale"));
        let no_path = |_: &str| None;
        let app = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";
        assert_eq!(cli(Os::Mac, &on_path, &has(&[app, "/opt/homebrew/bin/tailscale"])), Some(PathBuf::from(app)));
        assert_eq!(cli(Os::Mac, &on_path, &has(&["/usr/local/bin/tailscale", "/opt/homebrew/bin/tailscale"])), Some(PathBuf::from("/opt/homebrew/bin/tailscale")));
        assert_eq!(cli(Os::Mac, &no_path, &has(&["/usr/local/bin/tailscale"])), Some(PathBuf::from("/usr/local/bin/tailscale")));
        assert_eq!(cli(Os::Mac, &on_path, &has(&[])), Some(PathBuf::from("/p/tailscale")));
        assert_eq!(cli(Os::Mac, &no_path, &has(&[])), None);
        let win = r"C:\Program Files\Tailscale\tailscale.exe";
        assert_eq!(cli(Os::Windows, &on_path, &has(&[win])), Some(PathBuf::from(win)));
        assert_eq!(cli(Os::Windows, &on_path, &has(&[])), Some(PathBuf::from("/p/tailscale")));
        assert_eq!(cli(Os::Linux, &on_path, &has(&[app])), Some(PathBuf::from("/p/tailscale")));
    }

    #[test]
    fn accounts_from_db() {
        let p = crate::paths::temp("accounts");
        assert!(!accounts_exist(&p), "no database yet");
        std::fs::create_dir_all(p.data()).unwrap();
        let db = p.data().join("db.json");
        std::fs::write(&db, r#"{"users": []}"#).unwrap();
        assert!(!accounts_exist(&p));
        std::fs::write(&db, r#"{"users": [{"id": "a"}]}"#).unwrap();
        assert!(accounts_exist(&p));
        // Can't read it: assume accounts, so the passkey warning is shown rather than skipped.
        std::fs::write(&db, "{not json").unwrap();
        assert!(accounts_exist(&p));
        std::fs::remove_dir_all(&p.root).unwrap();
    }
}
