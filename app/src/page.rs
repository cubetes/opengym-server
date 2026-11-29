// The progress page: a flow shown in the default browser, served on 127.0.0.1 by the command that runs it.
use crate::settings::address;
use crate::steps::Flow;
use std::io;
use std::path::{Path, PathBuf};
use tiny_http::{Header, Method, Response, ResponseBox, Server};

const HTML: &str = include_str!("../assets/progress.html");

/// Serves `flow` on a free local port and returns the page's address. `open_from` is the `.env`
/// whose ORIGIN the finished page links to ("Open openGym"); None = no link (uninstall).
pub fn serve_page(flow: Flow, open_from: Option<PathBuf>) -> io::Result<String> {
    let server = Server::http("127.0.0.1:0").map_err(io::Error::other)?;
    let port = server.server_addr().to_ip().map(|a| a.port()).ok_or_else(|| io::Error::other("no local port"))?;
    let (host, origin) = (format!("127.0.0.1:{port}"), format!("http://127.0.0.1:{port}"));
    let url = format!("{origin}/");
    std::thread::spawn(move || {
        for req in server.incoming_requests() {
            let header = |name: &'static str| req.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str().to_string());
            // Another site's name pointed at 127.0.0.1 (DNS rebinding) gets nothing.
            if header("Host").as_deref() != Some(host.as_str()) {
                let _ = req.respond(Response::empty(403));
                continue;
            }
            let post = *req.method() == Method::Post;
            // Browsers send Origin on every POST; another site's form must not answer a question for the user.
            if post && header("Origin").as_deref() != Some(origin.as_str()) {
                let _ = req.respond(Response::empty(403));
                continue;
            }
            let f = flow.clone();
            let reply = match (req.url(), post) {
                ("/", false) => text(HTML, "text/html; charset=utf-8"),
                ("/state", false) => text(&state_json(&flow, open_from.as_deref()), "application/json"),
                // The step may take minutes: answer now, the page sees the progress through /state.
                ("/confirm", true) => go(move || f.confirm()),
                ("/retry", true) => go(move || f.retry()),
                ("/" | "/state" | "/confirm" | "/retry", _) => Response::empty(405).boxed(),
                _ => Response::empty(404).boxed(),
            };
            let _ = req.respond(reply);
        }
    });
    Ok(url)
}

fn go(job: impl FnOnce() + Send + 'static) -> ResponseBox {
    std::thread::spawn(job);
    Response::empty(204).boxed()
}

fn text(body: &str, kind: &str) -> ResponseBox {
    let h = |k: &str, v: &str| Header::from_bytes(k, v).expect("valid header");
    Response::from_string(body).with_header(h("Content-Type", kind)).with_header(h("Cache-Control", "no-store")).boxed()
}

fn state_json(flow: &Flow, env_file: Option<&Path>) -> String {
    let mut v = serde_json::to_value(flow.state()).expect("flow state is JSON");
    // Read at each request: the phone flow changes ORIGIN on its way.
    let open = env_file.map(|f| address(&std::fs::read_to_string(f).unwrap_or_default()));
    v["open"] = open.into();
    v.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steps::{Step, StepResult, StepState};
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::{Duration, Instant};

    fn root(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ogs-page-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn port(url: &str) -> u16 {
        url.trim_start_matches("http://127.0.0.1:").trim_end_matches('/').parse().unwrap()
    }

    fn http(port: u16, method: &str, path: &str, extra: &str) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "{method} {path} HTTP/1.1\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let status = out[9..12].parse().unwrap();
        (status, out.split_once("\r\n\r\n").map(|x| x.1.to_string()).unwrap_or_default())
    }

    fn ask() -> Step {
        Step::new("Checking for accounts", |c| {
            if c.confirmed() { StepResult::Done(None) } else { StepResult::NeedsUser { message: "Passkeys stop working.".into(), action: "Continue anyway".into() } }
        })
    }

    #[test]
    fn state_json_served() {
        let r = root("state");
        std::fs::write(r.join(".env"), "ORIGIN=https://h.ts.net\n").unwrap();
        let f = Flow::new("Phone access", vec![Step::new("Finding Tailscale", |_| StepResult::Done(None))], &r);
        f.run_from(0);
        let url = serve_page(f, Some(r.join(".env"))).unwrap();
        assert!(url.starts_with("http://127.0.0.1:") && url.ends_with('/'));
        let p = port(&url);
        let host = format!("Host: 127.0.0.1:{p}\r\n");
        let (code, body) = http(p, "GET", "/state", &host);
        assert_eq!(code, 200);
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(v["flow"], "Phone access");
        assert_eq!(v["finished"], true);
        assert_eq!(v["steps"][0]["state"]["kind"], "done");
        assert_eq!(v["open"], "https://h.ts.net");
        let (code, body) = http(p, "GET", "/", &host);
        assert_eq!(code, 200);
        assert!(body.contains("<title>openGym Server</title>"));
        assert_eq!(http(p, "GET", "/nope", &host).0, 404);
    }

    #[test]
    fn confirm_posts_reach_flow() {
        let r = root("confirm");
        let tries = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let t = tries.clone();
        let flaky = Step::new("Publishing", move |_| {
            if t.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 { StepResult::Failed("No internet".into()) } else { StepResult::Done(None) }
        });
        let f = Flow::new("Phone access", vec![ask(), flaky], &r);
        f.run_from(0);
        let p = port(&serve_page(f.clone(), None).unwrap());
        let ok = format!("Host: 127.0.0.1:{p}\r\nOrigin: http://127.0.0.1:{p}\r\n");
        let wait_for = |want: &dyn Fn(&StepState) -> bool| {
            let t = Instant::now();
            while !want(&f.state().steps[1].state) {
                assert!(t.elapsed() < Duration::from_secs(5), "state: {:?}", f.state());
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        // Another site's form can't answer for the user: its Origin is not ours.
        let evil = format!("Host: 127.0.0.1:{p}\r\nOrigin: https://evil.example\r\n");
        assert_eq!(http(p, "POST", "/confirm", &evil).0, 403);
        assert_eq!(http(p, "POST", "/confirm", &format!("Host: 127.0.0.1:{p}\r\n")).0, 403);
        assert!(matches!(f.state().steps[0].state, StepState::NeedsUser { .. }));
        assert_eq!(http(p, "POST", "/confirm", &ok).0, 204);
        wait_for(&|s| matches!(s, StepState::Failed(_)));
        assert_eq!(http(p, "POST", "/retry", &ok).0, 204);
        wait_for(&|s| matches!(s, StepState::Done(_)));
        assert!(f.state().finished);
        assert_eq!(http(p, "GET", "/confirm", &ok).0, 405);
    }

    #[test]
    fn wrong_host_refused() {
        let r = root("host");
        let p = port(&serve_page(Flow::new("t", vec![ask()], &r), None).unwrap());
        // DNS rebinding: another site's name pointed at 127.0.0.1 must get nothing.
        assert_eq!(http(p, "GET", "/state", "Host: evil.example\r\n").0, 403);
        assert_eq!(http(p, "GET", "/", &format!("Host: evil.example:{p}\r\n")).0, 403);
        assert_eq!(http(p, "GET", "/state", "").0, 403);
        let (code, body) = http(p, "GET", "/state", &format!("Host: 127.0.0.1:{p}\r\n"));
        assert_eq!(code, 200);
        assert!(body.contains("\"open\":null"));
    }
}
