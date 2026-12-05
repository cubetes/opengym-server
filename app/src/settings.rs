// openGym's own .env file: first-run defaults, reading and rewriting values, ports.
use std::fs;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::Duration;

pub fn default_env(api: u16, web: u16) -> String {
    format!(
        "# openGym Server settings (openGym's own .env; see its README for every option).
# The tray menu or `opengym-server phone on` rewrites ORIGIN and RP_ID.
RP_ID=localhost
ORIGIN=http://localhost:{web}
RP_NAME=openGym
PORT={api}
WEB_PORT={web}
TRUST_PROXY=1
COACH_DISABLED=1
FIRST_USER_ADMIN=1
"
    )
}

/// openNutrition's own settings file (it reads PORT, SESSION_DAYS, TRUST_PROXY too, so never openGym's).
#[allow(clippy::too_many_arguments)]
pub fn nutrition_env(port: u16, pg_port: u16, password: &str, app_url: &str, opengym_url: &str, opengym_origin: &str, uploads: &Path, version: &str) -> String {
    format!(
        "# openNutrition settings, written by openGym Server (see openNutrition's docs/CONFIGURATION.md).
# The phone step rewrites APP_URL. The password is this computer's own; the database only listens here.
PORT={port}
HOSTNAME=127.0.0.1
NODE_ENV=production
DATABASE_URL=postgres://opennutrition:{password}@127.0.0.1:{pg_port}/opennutrition
AUTO_MIGRATE=true
UPLOAD_DIR={}
APP_URL={app_url}
OPENGYM_URL={opengym_url}
INTEGRATION_ORIGINS={opengym_origin}
REGISTRATION_OPEN=false
LOGIN_REQUIRED=true
TRUST_PROXY=true
NEXT_TELEMETRY_DISABLED=1
OFF_USER_AGENT=openGym Server/{version} (https://github.com/cubetes/opengym-server)
",
        uploads.display()
    )
}

/// openNutrition's port and its database's, from `nutrition.env`.
pub fn nutrition_ports(text: &str) -> Option<(u16, u16)> {
    let app = env_value(text, "PORT")?.parse().ok()?;
    let url = env_value(text, "DATABASE_URL")?;
    let pg = url.rsplit_once('@')?.1.split_once('/')?.0.rsplit_once(':')?.1.parse().ok()?;
    Some((app, pg))
}

/// PostgreSQL's port (from 5433) and openNutrition's (from 3100), never one of `taken` (openGym's).
pub fn choose_nutrition_ports(free: &dyn Fn(u16) -> bool, taken: &[u16]) -> (u16, u16) {
    let ok = |p: u16| free(p) && !taken.contains(&p);
    let pg = (5433..).find(|p| ok(*p)).expect("a free port");
    let app = (3100..).find(|p| ok(*p) && *p != pg).expect("a free port");
    (pg, app)
}

/// 32 hex characters from the system's random source: the database password.
pub fn new_password() -> String {
    let mut b = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("system random source");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn key_rest<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.trim_start_matches('\u{feff}').strip_prefix(key)?.strip_prefix('=')
}

pub fn env_value(text: &str, key: &str) -> Option<String> {
    let v = text.lines().find_map(|l| key_rest(l, key))?;
    Some(v.trim_matches(|c| matches!(c, '"' | '\'' | ' ' | '\t' | '\r')).to_string())
}

/// openGym's address: ORIGIN, else the local web page.
pub fn address(env: &str) -> String {
    env_value(env, "ORIGIN").unwrap_or_else(|| format!("http://localhost:{}", env_port(env, "WEB_PORT", 8080)))
}

pub fn env_port(text: &str, key: &str, fallback: u16) -> u16 {
    env_value(text, key).and_then(|v| v.parse().ok()).unwrap_or(fallback)
}

/// Replaces `KEY=` lines in place (or appends them), keeping every other line and the line endings.
pub fn set_values(text: &str, pairs: &[(&str, &str)]) -> String {
    for (_, v) in pairs {
        assert!(!v.contains(['\r', '\n']), "a .env value can't hold a line break");
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut seen = vec![false; pairs.len()];
    let mut out: String = text
        .split_inclusive('\n')
        .map(|line| {
            let body = line.trim_end_matches(['\r', '\n']);
            match pairs.iter().position(|(k, _)| key_rest(body, k).is_some()) {
                Some(i) => {
                    seen[i] = true;
                    format!("{}={}{}", pairs[i].0, pairs[i].1, &line[body.len()..])
                }
                None => line.to_string(),
            }
        })
        .collect();
    for ((k, v), _) in pairs.iter().zip(&seen).filter(|(_, s)| !**s) {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push_str(eol);
        }
        out.push_str(&format!("{k}={v}{eol}"));
    }
    out
}

/// RP_ID and ORIGIN for the Tailscale address. Passkeys are tied to RP_ID.
pub fn with_origin(text: &str, host: &str, port: u16) -> String {
    set_values(text, &[("RP_ID", host), ("ORIGIN", &https_origin(host, port))])
}

pub fn https_origin(host: &str, port: u16) -> String {
    if port == 443 { format!("https://{host}") } else { format!("https://{host}:{port}") }
}

/// How openGym 1.4.6 / openNutrition read an option the settings window changes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// On only for 1, true, yes or on.
    Switch,
    /// Off only for 0, false, no or off.
    SwitchOnByDefault,
    /// Inverted on/off (COACH_DISABLED=1 means AI Coach is off; unset or 0 means allowed).
    SwitchInverted,
    /// Days, `min..=max` when saved. openGym uses `unset` for an empty value, `bad` for 0 or a non-number.
    Days { min: u32, max: u32, unset: u32, bad: u32 },
    /// Text up to `max` characters; `unset` when empty.
    Text { max: usize, unset: &'static str },
    /// Optional text up to `max` characters; empty string clears the setting.
    OptionalText { max: usize },
    /// off, net or full.
    Addresses,
    /// none, anthropic, ollama, or openai-compatible.
    AiProvider,
}

/// The options the settings window shows for openGym, in its order.
pub const FORM: &[(&str, Kind)] = &[
    ("RP_NAME", Kind::Text { max: 40, unset: "openGym" }),
    ("INVITE_ONLY", Kind::Switch),
    ("ALLOW_GUEST", Kind::SwitchOnByDefault),
    ("PASSWORD_LOGIN", Kind::Switch),
    ("SESSION_DAYS", Kind::Days { min: 1, max: 3650, unset: 90, bad: 90 }),
    ("ADMIN_DATA_VIEW", Kind::Switch),
    ("COACH_DISABLED", Kind::SwitchInverted),
    ("AUDIT_LOG", Kind::SwitchOnByDefault),
    ("AUDIT_DAYS", Kind::Days { min: 0, max: 3650, unset: 90, bad: 0 }),
    ("AUDIT_IP", Kind::Addresses),
];

/// The options the settings window shows for openNutrition, in its order.
pub const NUTRITION_FORM: &[(&str, Kind)] = &[
    ("REGISTRATION_OPEN", Kind::Switch),
    ("LOGIN_REQUIRED", Kind::SwitchOnByDefault),
    ("SESSION_DAYS", Kind::Days { min: 1, max: 3650, unset: 30, bad: 30 }),
    ("OFF_ENABLED", Kind::SwitchOnByDefault),
    ("DSLD_ENABLED", Kind::SwitchOnByDefault),
    ("AI_PROVIDER", Kind::AiProvider),
    ("ANTHROPIC_API_KEY", Kind::OptionalText { max: 256 }),
    ("ANTHROPIC_MODEL", Kind::OptionalText { max: 80 }),
    ("OLLAMA_BASE_URL", Kind::OptionalText { max: 200 }),
    ("OLLAMA_MODEL", Kind::OptionalText { max: 80 }),
    ("OPENAI_COMPAT_BASE_URL", Kind::OptionalText { max: 200 }),
    ("OPENAI_COMPAT_API_KEY", Kind::OptionalText { max: 256 }),
    ("OPENAI_COMPAT_MODEL", Kind::OptionalText { max: 80 }),
];

fn is_word(v: &str, words: &[&str]) -> bool {
    words.iter().any(|w| v.eq_ignore_ascii_case(w))
}

/// The value in force for `kind`, given the .env text (`None` = not set).
fn in_force(raw: Option<&str>, kind: Kind) -> serde_json::Value {
    use serde_json::json;
    let v = raw.unwrap_or("");
    match kind {
        Kind::Switch => json!(is_word(v, &["1", "true", "yes", "on"])),
        Kind::SwitchOnByDefault => json!(!is_word(v, &["0", "false", "no", "off"])),
        Kind::SwitchInverted => json!(!is_word(v, &["1", "true", "yes", "on"])),
        Kind::Days { min, bad, .. } if !v.is_empty() => {
            // JavaScript's `+(v) || bad`: 0 and non-numbers fall back; then at least `min`.
            let n = v.trim().parse::<f64>().ok().filter(|n| n.is_finite() && *n != 0.0).unwrap_or(bad as f64);
            let n = n.max(min as f64);
            if n.fract() == 0.0 { json!(n as u64) } else { json!(n) }
        }
        Kind::Days { unset, .. } => json!(unset),
        Kind::Text { unset, .. } => json!(if v.is_empty() { unset } else { v }),
        Kind::OptionalText { .. } => json!(v),
        Kind::Addresses if v.eq_ignore_ascii_case("full") => json!("full"),
        Kind::Addresses => json!(if is_word(v, &["1", "true", "yes", "on", "net"]) { "net" } else { "off" }),
        Kind::AiProvider => {
            let p = v.trim().to_ascii_lowercase();
            json!(if matches!(p.as_str(), "anthropic" | "ollama" | "openai-compatible") { p } else { "none".into() })
        }
    }
}

/// What the settings window draws for openGym: each option in force, and the address.
pub fn form_state(env: &str) -> serde_json::Value {
    let values: serde_json::Map<String, serde_json::Value> = FORM.iter().map(|(k, kind)| (k.to_string(), in_force(env_value(env, k).as_deref(), *kind))).collect();
    serde_json::json!({ "values": values, "address": address(env) })
}

/// What the settings window draws for openNutrition: each option in force, and APP_URL.
pub fn nutrition_form_state(env: &str) -> serde_json::Value {
    let values: serde_json::Map<String, serde_json::Value> = NUTRITION_FORM.iter().map(|(k, kind)| (k.to_string(), in_force(env_value(env, k).as_deref(), *kind))).collect();
    serde_json::json!({ "values": values, "address": env_value(env, "APP_URL").unwrap_or_default() })
}

fn clean_env_text(key: &str, t: &str, max: usize, allow_empty: bool) -> Result<String, String> {
    let n = t.chars().count();
    if (!allow_empty && n == 0) || n > max {
        return Err(format!("{key} must be {} to {max} characters.", if allow_empty { 0 } else { 1 }));
    }
    if n == 0 {
        return Ok(String::new());
    }
    // These would change how the .env line is read (an apostrophe inside a name is fine).
    if t.chars().any(|c| c.is_control() || matches!(c, '"' | '`' | '\\')) || t.starts_with('\'') || t.ends_with('\'') {
        return Err(format!("{key} can't hold double quotes, backslashes or line breaks, or start or end with '."));
    }
    Ok(if t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) { t.into() } else { format!("\"{t}\"") })
}

/// One changed value from the settings page, checked, as it goes in .env.
fn env_text(key: &str, kind: Kind, v: &serde_json::Value, bools: (&str, &str)) -> Result<String, String> {
    let bad = || Err(format!("{key} can't be set to {v}."));
    match kind {
        Kind::Switch | Kind::SwitchOnByDefault => v.as_bool().map_or_else(bad, |on| Ok(if on { bools.0 } else { bools.1 }.into())),
        Kind::SwitchInverted => v.as_bool().map_or_else(bad, |on| Ok(if on { bools.1 } else { bools.0 }.into())),
        Kind::Days { min, max, .. } => match v.as_u64() {
            Some(n) if (min as u64..=max as u64).contains(&n) => Ok(n.to_string()),
            _ => Err(format!("{key} must be a whole number from {min} to {max}.")),
        },
        Kind::Text { max, .. } => {
            let t = v.as_str().map(str::trim).ok_or_else(|| format!("{key} must be 1 to {max} characters."))?;
            clean_env_text(key, t, max, false)
        }
        Kind::OptionalText { max } => {
            let t = v.as_str().map(str::trim).ok_or_else(|| format!("{key} can't be set to {v}."))?;
            clean_env_text(key, t, max, true)
        }
        Kind::Addresses => match v.as_str() {
            Some(s @ ("off" | "net" | "full")) => Ok(s.into()),
            _ => bad(),
        },
        Kind::AiProvider => match v.as_str() {
            Some(s @ ("none" | "anthropic" | "ollama" | "openai-compatible")) => Ok(s.into()),
            _ => bad(),
        },
    }
}

fn apply_form_with(env: &str, changes: &str, form: &[(&str, Kind)], bools: (&str, &str)) -> Result<String, String> {
    let changes: serde_json::Map<String, serde_json::Value> = serde_json::from_str(changes).map_err(|_| "The settings page sent something unreadable.".to_string())?;
    let mut pairs = Vec::new();
    for (k, v) in &changes {
        let (key, kind) = form.iter().find(|(f, _)| f == k).ok_or_else(|| format!("{k} isn't a setting this window changes."))?;
        pairs.push((*key, env_text(key, *kind, v, bools)?));
    }
    let pairs: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    Ok(set_values(env, &pairs))
}

/// The .env text with the settings page's changes (`{"KEY": value}`) in place; the other lines kept.
/// Nothing changes if any value is unknown or out of range.
pub fn apply_form(env: &str, changes: &str) -> Result<String, String> {
    apply_form_with(env, changes, FORM, ("1", "0"))
}

/// The nutrition.env text with openNutrition settings changes in place; the other lines kept.
pub fn apply_nutrition_form(env: &str, changes: &str) -> Result<String, String> {
    apply_form_with(env, changes, NUTRITION_FORM, ("true", "false"))
}

pub fn is_port_free(p: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], p));
    // std sets SO_REUSEADDR on Unix, so a bind alone may succeed beside a server on 0.0.0.0; a connect catches it.
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_err() && TcpListener::bind(addr).is_ok()
}

pub fn first_free(from: u16, skipping: Option<u16>, free: &dyn Fn(u16) -> bool) -> u16 {
    let mut p = from;
    while Some(p) == skipping || !free(p) {
        p += 1;
    }
    p
}

/// Writes .env once (owner-only on Unix); returns the ports in use.
pub fn choose_ports(env_file: &Path) -> io::Result<(u16, u16)> {
    match fs::read_to_string(env_file) {
        Ok(text) => Ok((env_port(&text, "PORT", 3000), env_port(&text, "WEB_PORT", 8080))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let api = first_free(3000, None, &is_port_free);
            let web = first_free(8080, Some(api), &is_port_free);
            let mut o = fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
            io::Write::write_all(&mut o.open(env_file)?, default_env(api, web).as_bytes())?;
            Ok((api, web))
        }
        Err(e) => Err(e),
    }
}

pub fn is_newer(a: &str, b: &str) -> bool {
    let parse = |s: &str| s.split('.').map(|x| x.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let (x, y) = (parse(a), parse(b));
    for i in 0..x.len().max(y.len()) {
        let (p, q) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
        if p != q {
            return p > q;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nutrition_env_has_every_key() {
        let e = nutrition_env(3100, 5433, "abc123", "http://127.0.0.1:3100", "http://127.0.0.1:8080", "https://m.ts.net", Path::new("/d/nutrition/uploads"), "3.0.0");
        for (k, v) in [
            ("PORT", "3100"),
            ("HOSTNAME", "127.0.0.1"),
            ("NODE_ENV", "production"),
            ("DATABASE_URL", "postgres://opennutrition:abc123@127.0.0.1:5433/opennutrition"),
            ("AUTO_MIGRATE", "true"),
            ("UPLOAD_DIR", "/d/nutrition/uploads"),
            ("APP_URL", "http://127.0.0.1:3100"),
            ("OPENGYM_URL", "http://127.0.0.1:8080"),
            ("INTEGRATION_ORIGINS", "https://m.ts.net"),
            ("REGISTRATION_OPEN", "false"),
            ("LOGIN_REQUIRED", "true"),
            ("TRUST_PROXY", "true"),
            ("NEXT_TELEMETRY_DISABLED", "1"),
            ("OFF_USER_AGENT", "openGym Server/3.0.0 (https://github.com/cubetes/opengym-server)"),
        ] {
            assert_eq!(env_value(&e, k).as_deref(), Some(v), "{k}");
        }
        assert!(env_value(&e, "AI_PROVIDER").is_none());
    }

    #[test]
    fn nutrition_ports_skip_taken() {
        let busy = [5433, 3101];
        let (pg, app) = choose_nutrition_ports(&|p| !busy.contains(&p), &[3100, 8080]);
        assert_eq!((pg, app), (5434, 3102));
    }

    #[test]
    fn password_is_long_and_random() {
        let (a, b) = (new_password(), new_password());
        assert_ne!(a, b);
        assert!(a.len() == 32 && a.chars().all(|c| c.is_ascii_hexdigit()), "{a}");
    }

    #[test]
    fn default_env_has_keys() {
        let e = default_env(3001, 8081);
        for line in ["PORT=3001", "WEB_PORT=8081", "ORIGIN=http://localhost:8081", "RP_ID=localhost", "COACH_DISABLED=1", "FIRST_USER_ADMIN=1", "TRUST_PROXY=1", "RP_NAME=openGym"] {
            assert!(e.lines().any(|l| l == line), "missing {line}");
        }
        assert!(e.contains("`opengym-server phone on` rewrites ORIGIN and RP_ID"));
        assert!(e.ends_with('\n'));
    }

    #[test]
    fn env_crlf_and_quotes() {
        let t = "A=1\r\nORIGIN=\"https://h\"\r\nB='x y'\r\n";
        assert_eq!(env_value(t, "ORIGIN").as_deref(), Some("https://h"));
        assert_eq!(env_value(t, "A").as_deref(), Some("1"));
        assert_eq!(env_value(t, "B").as_deref(), Some("x y"));
        assert_eq!(env_value(t, "C"), None);
        assert_eq!(env_value("ORIGINAL=1\n", "ORIGIN"), None);
        assert_eq!(env_value("#PORT=1\nPORT=2", "PORT").as_deref(), Some("2"));
        // Older Notepad saves a byte-order mark first.
        assert_eq!(env_value("\u{feff}PORT=5\n", "PORT").as_deref(), Some("5"));
    }

    #[test]
    fn set_values_keeps_other_lines() {
        let t = "# top\nRP_ID=localhost\nX=1\n\nORIGIN=http://localhost:8080\n# end\n";
        assert_eq!(set_values(t, &[("ORIGIN", "https://h"), ("NEW", "2")]), "# top\nRP_ID=localhost\nX=1\n\nORIGIN=https://h\n# end\nNEW=2\n");
        assert_eq!(set_values("A=1\r\nORIGIN=x\r\n", &[("ORIGIN", "y"), ("B", "2")]), "A=1\r\nORIGIN=y\r\nB=2\r\n");
        assert_eq!(set_values("A=1", &[("B", "2")]), "A=1\nB=2\n");
        assert_eq!(set_values("", &[("B", "2")]), "B=2\n");
        assert_eq!(set_values("A=1", &[("A", "3")]), "A=3");
        assert_eq!(set_values("\u{feff}A=1\n", &[("A", "3")]), "A=3\n");
    }

    #[test]
    fn with_origin_port() {
        let t = "RP_ID=localhost\nORIGIN=http://localhost:8080\nX=1";
        assert_eq!(with_origin(t, "h.ts.net", 443), "RP_ID=h.ts.net\nORIGIN=https://h.ts.net\nX=1");
        assert_eq!(with_origin(t, "h.ts.net", 8443), "RP_ID=h.ts.net\nORIGIN=https://h.ts.net:8443\nX=1");
        // Same result as the Swift app when both keys are missing.
        assert_eq!(with_origin("X=1\n", "m.t.ts.net", 443), "X=1\nRP_ID=m.t.ts.net\nORIGIN=https://m.t.ts.net\n");
    }

    #[test]
    fn first_free_skips() {
        assert_eq!(first_free(3000, None, &|p| p != 3000), 3001);
        assert_eq!(first_free(3000, Some(3001), &|p| p != 3000), 3002);
        assert_eq!(first_free(8080, Some(3000), &|_| true), 8080);
    }

    #[test]
    fn busy_port_not_free() {
        // A server on every address (Node's default) must count as busy for 127.0.0.1 too.
        let l = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        assert!(!is_port_free(l.local_addr().unwrap().port()));
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        assert!(!is_port_free(p));
        drop(l);
        assert!(is_port_free(p));
    }

    #[test]
    fn choose_ports_writes_once() {
        let dir = std::env::temp_dir().join(format!("ogs-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join(".env");
        let (api, web) = choose_ports(&f).unwrap();
        assert!(api >= 3000 && web >= 8080 && api != web);
        let text = std::fs::read_to_string(&f).unwrap();
        assert_eq!(env_value(&text, "PORT"), Some(api.to_string()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::write(&f, "PORT=4000\nX=1\n").unwrap();
        assert_eq!(choose_ports(&f).unwrap(), (4000, 8080));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn form_reads_values_as_opengym_does() {
        let v = |env: &str| form_state(env)["values"].clone();
        // Nothing set: openGym's own defaults.
        let d = v("");
        assert_eq!(d["RP_NAME"], "openGym");
        assert_eq!((d["INVITE_ONLY"].as_bool(), d["ALLOW_GUEST"].as_bool(), d["PASSWORD_LOGIN"].as_bool()), (Some(false), Some(true), Some(false)));
        assert_eq!((d["ADMIN_DATA_VIEW"].as_bool(), d["AUDIT_LOG"].as_bool()), (Some(false), Some(true)));
        assert_eq!((d["SESSION_DAYS"].as_u64(), d["AUDIT_DAYS"].as_u64(), d["AUDIT_IP"].as_str()), (Some(90), Some(90), Some("off")));
        assert_eq!(form_state("ORIGIN=https://m.ts.net\n")["address"], "https://m.ts.net");
        // The words openGym accepts, any case; anything else is the default.
        let e = v("INVITE_ONLY=Yes\nALLOW_GUEST=OFF\nPASSWORD_LOGIN=2\nAUDIT_LOG=no\nRP_NAME=\"Home gym\"\nAUDIT_IP=TRUE\n");
        assert_eq!((e["INVITE_ONLY"].as_bool(), e["ALLOW_GUEST"].as_bool(), e["PASSWORD_LOGIN"].as_bool(), e["AUDIT_LOG"].as_bool()), (Some(true), Some(false), Some(false), Some(false)));
        assert_eq!((e["RP_NAME"].as_str(), e["AUDIT_IP"].as_str()), (Some("Home gym"), Some("net")));
        assert_eq!(v("AUDIT_IP=Full")["AUDIT_IP"], "full");
        assert_eq!(v("AUDIT_IP=everything")["AUDIT_IP"], "off");
        // Days: 0 or not a number falls back (90 for sign-ins, 0 for the log); never under the minimum.
        let days = |env: &str| (v(env)["SESSION_DAYS"].clone(), v(env)["AUDIT_DAYS"].clone());
        assert_eq!(days("SESSION_DAYS=30\nAUDIT_DAYS=7"), (30.into(), 7.into()));
        assert_eq!(days("SESSION_DAYS=0\nAUDIT_DAYS=0"), (90.into(), 0.into()));
        assert_eq!(days("SESSION_DAYS=abc\nAUDIT_DAYS=abc"), (90.into(), 0.into()));
        assert_eq!(days("SESSION_DAYS=-5\nAUDIT_DAYS=-5"), (1.into(), 0.into()));
        assert_eq!(days("SESSION_DAYS=1.5\nAUDIT_DAYS="), (serde_json::json!(1.5), 90.into()));
    }

    #[test]
    fn form_changes_only_its_keys() {
        let env = "# mine\nRP_ID=m.ts.net\nINVITE_ONLY=1\nPORT=3000\n";
        let out = apply_form(env, r#"{"INVITE_ONLY": false, "SESSION_DAYS": 30, "RP_NAME": "José's gym #1", "AUDIT_IP": "net"}"#).unwrap();
        assert_eq!(out, "# mine\nRP_ID=m.ts.net\nINVITE_ONLY=0\nPORT=3000\nAUDIT_IP=net\nRP_NAME=\"José's gym #1\"\nSESSION_DAYS=30\n");
        // Read back, it is what was saved.
        let back = form_state(&out)["values"].clone();
        assert_eq!((back["RP_NAME"].as_str(), back["INVITE_ONLY"].as_bool(), back["SESSION_DAYS"].as_u64()), (Some("José's gym #1"), Some(false), Some(30)));
        // A plain name is written bare; surrounding spaces go.
        assert_eq!(apply_form("", r#"{"RP_NAME": "  my-gym.2 "}"#).unwrap(), "RP_NAME=my-gym.2\n");
        assert_eq!(apply_form("", r#"{"ALLOW_GUEST": true, "AUDIT_DAYS": 0}"#).unwrap(), "ALLOW_GUEST=1\nAUDIT_DAYS=0\n");
        assert_eq!(apply_form(env, "{}").unwrap(), env);
    }

    #[test]
    fn form_refuses_bad_values() {
        for bad in [
            r#"{"ORIGIN": "https://evil"}"#,
            r#"{"PORT": 1}"#,
            r#"{"INVITE_ONLY": "1"}"#,
            r#"{"SESSION_DAYS": 0}"#,
            r#"{"SESSION_DAYS": 3651}"#,
            r#"{"SESSION_DAYS": 1.5}"#,
            r#"{"AUDIT_DAYS": -1}"#,
            r#"{"AUDIT_IP": "all"}"#,
            r#"{"RP_NAME": ""}"#,
            r#"{"RP_NAME": "   "}"#,
            r#"{"RP_NAME": "a\nORIGIN=https://evil"}"#,
            r#"{"RP_NAME": "say \"hi\""}"#,
            r#"{"RP_NAME": "back\\slash"}"#,
            r#"{"RP_NAME": "'quoted'"}"#,
            r#"{"RP_NAME": "12345678901234567890123456789012345678901"}"#,
            r#"{"RP_NAME": 5}"#,
            "not json",
            "[]",
        ] {
            assert!(apply_form("X=1\n", bad).is_err(), "accepted {bad}");
        }
        // One bad value stops the lot.
        assert!(apply_form("X=1\n", r#"{"INVITE_ONLY": true, "SESSION_DAYS": 0}"#).is_err());
        // 40 characters, not bytes.
        assert!(apply_form("", &format!(r#"{{"RP_NAME": "{}"}}"#, "é".repeat(40))).is_ok());
    }

    #[test]
    fn coach_disabled_is_inverted() {
        assert_eq!(form_state("")["values"]["COACH_DISABLED"], serde_json::json!(true));
        assert_eq!(form_state("COACH_DISABLED=1")["values"]["COACH_DISABLED"], serde_json::json!(false));
        assert_eq!(form_state("COACH_DISABLED=0")["values"]["COACH_DISABLED"], serde_json::json!(true));
        assert_eq!(apply_form("", r#"{"COACH_DISABLED": false}"#).unwrap(), "COACH_DISABLED=1\n");
        assert_eq!(apply_form("COACH_DISABLED=1\n", r#"{"COACH_DISABLED": true}"#).unwrap(), "COACH_DISABLED=0\n");
    }

    #[test]
    fn nutrition_form_reads_and_updates_safely() {
        let base = "PORT=3100\nDATABASE_URL=postgres://opennutrition:pw@127.0.0.1:5433/opennutrition\nAPP_URL=https://m.ts.net:8443\nREGISTRATION_OPEN=false\nLOGIN_REQUIRED=true\n";
        let s = nutrition_form_state(base);
        assert_eq!(s["address"], "https://m.ts.net:8443");
        assert_eq!(s["values"]["REGISTRATION_OPEN"], serde_json::json!(false));
        assert_eq!(s["values"]["LOGIN_REQUIRED"], serde_json::json!(true));
        assert_eq!(s["values"]["SESSION_DAYS"], serde_json::json!(30));
        assert_eq!(s["values"]["OFF_ENABLED"], serde_json::json!(true));
        assert_eq!(s["values"]["AI_PROVIDER"], serde_json::json!("none"));
        let updated = apply_nutrition_form(base, r#"{"REGISTRATION_OPEN": true, "AI_PROVIDER": "anthropic", "ANTHROPIC_API_KEY": "sk-test", "ANTHROPIC_MODEL": ""}"#).unwrap();
        assert!(updated.contains("DATABASE_URL=postgres://opennutrition:pw@127.0.0.1:5433/opennutrition\n"));
        assert!(updated.contains("REGISTRATION_OPEN=true\n"));
        assert!(updated.contains("AI_PROVIDER=anthropic\n"));
        assert!(updated.contains("ANTHROPIC_API_KEY=sk-test\n"));
        assert!(updated.contains("ANTHROPIC_MODEL=\n"));
        assert!(apply_nutrition_form(base, r#"{"AI_PROVIDER": "bad"}"#).is_err());
        assert!(apply_nutrition_form(base, r#"{"SESSION_DAYS": 0}"#).is_err());
        assert!(apply_nutrition_form(base, r#"{"DATABASE_URL": "x"}"#).is_err());
    }

    #[test]
    fn newer() {
        assert!(is_newer("1.10.0", "1.9.9"));
        assert!(!is_newer("1.4.5", "1.4.5"));
        assert!(is_newer("1.4.5.1", "1.4.5"));
        assert!(is_newer("1.5", "1.4.9"));
        assert!(!is_newer("1.4.5", "1.4.5.0"));
        assert!(!is_newer("1.4.4", "1.4.5"));
    }
}
