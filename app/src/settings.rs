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
    fn newer() {
        assert!(is_newer("1.10.0", "1.9.9"));
        assert!(!is_newer("1.4.5", "1.4.5"));
        assert!(is_newer("1.4.5.1", "1.4.5"));
        assert!(is_newer("1.5", "1.4.9"));
        assert!(!is_newer("1.4.5", "1.4.5.0"));
        assert!(!is_newer("1.4.4", "1.4.5"));
    }
}
