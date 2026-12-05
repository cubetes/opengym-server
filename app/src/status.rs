// What `status`, the tray and scripts show: is it up, which version, last sync, last backup, and a
// newer build of this app.
use crate::backup;
use crate::paths::Paths;
use crate::settings::env_value;
use crate::update;
use crate::steps::{FlowState, StepState};
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Up,
    Partial,
    Down,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Status {
    pub state: State,
    pub version: String,
    pub build: Option<String>,
    /// Unix seconds.
    pub last_sync: Option<u64>,
    /// The newest backup's day, YYYY-MM-DD.
    pub last_backup: Option<String>,
    /// The phone address (an https ORIGIN).
    pub phone: Option<String>,
    /// This app's newer build ("1.4.7-15"), when there is one.
    pub update: Option<String>,
    /// That build is downloaded, checked and waiting to be installed.
    pub update_ready: bool,
    /// Where the last set-up / phone / upgrade flow stopped, when it did not finish.
    pub flow_problem: Option<String>,
    /// When partly running: which part stopped answering.
    pub problem: Option<String>,
    /// openNutrition; None when this copy doesn't ship it.
    pub nutrition: Option<Nutrition>,
    /// The openNutrition version this copy ships.
    pub nutrition_version: Option<String>,
    /// openNutrition's address (APP_URL): https once it's on the phone.
    pub nutrition_address: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Nutrition {
    NotSetUp,
    Up,
    Down,
    /// A new version waits for the backup before it (the reason).
    Held(String),
}

/// openNutrition down makes a running server partly running; set-up not done yet isn't a problem.
fn with_nutrition(state: State, problem: Option<String>, n: Option<&Nutrition>) -> (State, Option<String>) {
    match (state, n) {
        (State::Up, Some(Nutrition::Down)) => (State::Partial, Some("openNutrition stopped answering".into())),
        (State::Up, Some(Nutrition::Held(why))) => (State::Partial, Some(why.clone())),
        _ => (state, problem),
    }
}

fn nutrition(p: &Paths) -> (Option<Nutrition>, Option<String>) {
    let text = fs::read_to_string(p.nutrition_env()).ok();
    let address = text.as_deref().and_then(|t| env_value(t, "APP_URL"));
    if !p.resources.join("NUTRITION_VERSION").exists() {
        return (None, address);
    }
    if !p.nutrition().join("catalogue-loaded").exists() {
        return (Some(Nutrition::NotSetUp), address);
    }
    if !backup::nutrition_version(p).1
        && let Ok(why) = fs::read_to_string(p.nutrition().join("held"))
    {
        return (Some(Nutrition::Held(why.trim().to_string())), address);
    }
    let port = text.as_deref().and_then(crate::settings::nutrition_ports).map_or(0, |(app, _)| app);
    let up = answers(&local_agent(), &format!("http://127.0.0.1:{port}/api/v1/health"));
    (Some(if up { Nutrition::Up } else { Nutrition::Down }), address)
}

/// The state from the three checks, and, when partly running, which part failed first.
fn judge(api: bool, web: bool, remote: bool) -> (State, Option<String>) {
    let problem = |t: &str| Some(t.to_string());
    match (api, web, remote) {
        (true, true, true) => (State::Up, None),
        (false, false, _) => (State::Down, None),
        (false, _, _) => (State::Partial, problem("openGym stopped answering")),
        (_, false, _) => (State::Partial, problem("The web page stopped answering")),
        _ => (State::Partial, problem("Your phone can't reach it through Tailscale")),
    }
}

pub(crate) const DAY: u64 = 86_400;

pub(crate) fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).build().into()
}

/// For 127.0.0.1: a proxy from the environment must not stand between us and it.
pub(crate) fn local_agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).proxy(None).build().into()
}

pub(crate) fn answers(a: &ureq::Agent, url: &str) -> bool {
    a.get(url).call().is_ok_and(|r| r.status() == 200)
}

fn json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

pub fn read(p: &Paths) -> Status {
    let env = fs::read_to_string(p.env_file()).ok();
    let origin = env.as_deref().and_then(|e| env_value(e, "ORIGIN"));
    let phone = origin.filter(|o| o.starts_with("https://"));
    // No settings = never set up: nothing to ask (and the ports would only be guesses).
    let (state, problem) = env.as_deref().map_or((State::Down, None), |e| {
        let local = local_agent();
        let port = |k, d: u16| env_value(e, k).and_then(|v| v.parse().ok()).unwrap_or(d);
        let api = answers(&local, &format!("http://127.0.0.1:{}/api/health", port("PORT", 3000)));
        let web = answers(&local, &format!("http://127.0.0.1:{}/", port("WEB_PORT", 8080)));
        let remote = phone.as_ref().is_none_or(|o| answers(&agent(), &format!("{}/api/health", o.trim_end_matches('/'))));
        // Whoever answers on a port the runner couldn't take isn't openGym Server; only a live runner's note counts.
        match crate::supervisor::running(&p.root).and_then(|_| fs::read_to_string(p.root.join("port-taken")).ok()) {
            Some(port) if api || web => (State::Partial, Some(format!("Another program is using port {}", port.trim()))),
            _ => judge(api, web, remote),
        }
    });
    let (nutrition, nutrition_address) = if env.is_some() { nutrition(p) } else { (None, None) };
    let (state, problem) = with_nutrition(state, problem, nutrition.as_ref());
    // shortcut: the version of the files on disk, not of the running process; they differ only
    // between an upgrade and the restart. The server has no version route.
    let version = version(p);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let build = fs::read_to_string(p.resources.join("build.txt")).ok().map(|b| b.trim().to_string());
    // No build.txt = run from source: nothing to update, and GitHub isn't asked.
    let cached = build.as_deref().and_then(|b| upstream(&p.root, now, &|| update::latest().map(|r| r.build)).filter(|u| update::newer_build(u, b)));
    // A waiting build counts only with its program there (what Install starts). The command line
    // downloads GitHub's newest past the day-old answer, so a waiting build can be the newer one.
    let staged = build.as_deref().and_then(|b| update::ready(&p.root).filter(|r| update::newer_build(r, b))).filter(|_| update::staged(p).is_some());
    let newer = match (cached, staged.clone()) {
        (Some(c), Some(s)) if update::newer_build(&c, &s) => Some(c),
        (c, s) => s.or(c),
    };
    Status {
        state,
        update_ready: newer.is_some() && staged == newer,
        update: newer,
        version,
        build,
        last_sync: last_sync(&p.data()),
        last_backup: backup::last_backup(p),
        phone,
        flow_problem: flow_problem(&p.root),
        problem,
        nutrition,
        nutrition_version: fs::read_to_string(p.resources.join("NUTRITION_VERSION")).ok().map(|v| v.trim().to_string()),
        nutrition_address,
    }
}

/// "5 minutes ago" etc.; `then` and `now` in unix seconds.
pub fn ago(then: u64, now: u64) -> String {
    match now.saturating_sub(then) {
        s if s < 120 => "just now".into(),
        s if s < 7200 => format!("{} minutes ago", s / 60),
        s if s < 172_800 => format!("{} hours ago", s / 3600),
        s => format!("{} days ago", s / 86_400),
    }
}

/// "3.0.0 · openGym 1.4.6 · openNutrition 0.3.0": this app's version, then what it runs.
pub fn version_label(s: &Status) -> String {
    // The copy whose files are read; run from source (no build.txt), this program's own version.
    let app = s.build.as_deref().map_or(env!("CARGO_PKG_VERSION"), |b| b.split_once('-').map_or(b, |(v, _)| v));
    let nutrition = s.nutrition_version.as_deref().map_or(String::new(), |v| format!(" · openNutrition {v}"));
    format!("{app} · openGym {}{nutrition}", s.version)
}

/// A build name ("2.0.1-27", as in build.txt and release tags) as "2.0.1 (build 27)".
pub fn build_label(build: &str) -> String {
    build.split_once('-').map_or(build.into(), |(v, n)| format!("{v} (build {n})"))
}

/// openGym's version in the app files.
pub fn version(p: &Paths) -> String {
    json(&p.server().join("api").join("package.json")).and_then(|j| j["version"].as_str().map(String::from)).unwrap_or_else(|| "unknown".into())
}

fn flow_problem(root: &Path) -> Option<String> {
    let f: FlowState = serde_json::from_slice(&fs::read(root.join("last-flow.json")).ok()?).ok()?;
    let at = f.steps.iter().find(|s| !matches!(s.state, StepState::Done(_))).filter(|_| !f.finished)?;
    Some(format!("{} stopped at: {}", f.flow, at.title))
}

/// Same rule as the server's lastSyncOf: the later of the last push (state file) and the last pull.
// shortcut: counts every device, the Mac's own scripts included; pulls are noted at most every 10 min.
fn last_sync(data: &Path) -> Option<u64> {
    let pushes = fs::read_dir(data).into_iter().flatten().flatten().filter(|e| {
        let n = e.file_name().to_string_lossy().into_owned();
        n.starts_with("state-") && n.ends_with(".json")
    });
    let pushes = pushes.filter_map(|e| e.metadata().ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs()));
    let db = json(&data.join("db.json"));
    let users = db.as_ref().and_then(|d| d["users"].as_array()).into_iter().flatten();
    let pulls = users.filter_map(|u| u["lastPull"].as_f64()).map(|ms| (ms / 1000.0) as u64);
    pushes.chain(pulls).max()
}

/// This app's latest release build, asked at most once a day; `fetch` asks GitHub. A failed ask
/// keeps the last answer and still waits a day, so an offline tray doesn't wait on GitHub every 30 s.
/// Not `.upstream-check`: that older file holds openGym's version, not a build.
fn upstream(root: &Path, now: u64, fetch: &dyn Fn() -> Option<String>) -> Option<String> {
    let file = root.join(".release-check");
    let cached = fs::read_to_string(&file).unwrap_or_default();
    let mut lines = cached.lines();
    let checked: u64 = lines.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    let known = lines.next().filter(|v| !v.is_empty()).map(String::from);
    if now.saturating_sub(checked) < DAY {
        return known;
    }
    let version = fetch().or(known);
    let _ = fs::write(&file, format!("{now}\n{}\n", version.as_deref().unwrap_or_default()));
    version
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nutrition_down_is_partial() {
        assert_eq!(with_nutrition(State::Up, None, Some(&Nutrition::Down)), (State::Partial, Some("openNutrition stopped answering".into())));
        assert_eq!(with_nutrition(State::Up, None, Some(&Nutrition::Held("Waiting for a backup".into()))), (State::Partial, Some("Waiting for a backup".into())));
        // openGym's own trouble is named first.
        assert_eq!(with_nutrition(State::Down, None, Some(&Nutrition::Down)), (State::Down, None));
    }

    #[test]
    fn stale_held_ignored_when_version_matches() {
        let p = temp("stale-held");
        fs::create_dir_all(&p.resources).unwrap();
        fs::create_dir_all(p.nutrition()).unwrap();
        fs::write(p.resources.join("NUTRITION_VERSION"), "0.3.0\n").unwrap();
        fs::write(p.nutrition().join("catalogue-loaded"), "").unwrap();
        fs::write(p.nutrition().join("held"), "Waiting for a backup\n").unwrap();
        fs::write(p.nutrition().join("version"), "0.2.0\n").unwrap();
        assert_eq!(nutrition(&p).0, Some(Nutrition::Held("Waiting for a backup".into())));
        // Rolled back to the matching version: stale held marker no longer hides status.
        fs::write(p.nutrition().join("version"), "0.3.0\n").unwrap();
        assert!(!matches!(nutrition(&p).0, Some(Nutrition::Held(_))));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn not_set_up_is_not_a_problem() {
        assert_eq!(with_nutrition(State::Up, None, Some(&Nutrition::NotSetUp)), (State::Up, None));
        assert_eq!(with_nutrition(State::Up, None, None), (State::Up, None));
    }
    use crate::paths::temp;
    use std::cell::Cell;
    use std::fs;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn now() -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
    }

    #[test]
    fn last_sync_takes_latest() {
        let p = temp("sync");
        let d = p.data();
        assert_eq!(last_sync(&d), None);
        fs::create_dir_all(&d).unwrap();
        let t1 = 1_790_000_000u64;
        for (name, secs) in [("state-a.json", t1), ("state-b.json", t1 - 500), ("other.json", t1 + 9_000)] {
            let f = fs::File::create(d.join(name)).unwrap();
            f.set_modified(UNIX_EPOCH + Duration::from_secs(secs)).unwrap();
        }
        assert_eq!(last_sync(&d), Some(t1));
        fs::write(d.join("db.json"), format!(r#"{{"users":[{{"lastPull":{}}},{{"name":"x"}},{{"lastPull":{}}}]}}"#, (t1 + 60) * 1000, (t1 - 60) * 1000)).unwrap();
        assert_eq!(last_sync(&d), Some(t1 + 60));
        fs::write(d.join("db.json"), r#"{"users":[{"lastPull":1000}]}"#).unwrap();
        assert_eq!(last_sync(&d), Some(t1));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn status_down_without_env() {
        let p = temp("status-down");
        // A fresh check is cached, so this test never asks GitHub.
        fs::write(p.root.join(".release-check"), format!("{}\n1.4.6-3\n", now())).unwrap();
        fs::create_dir_all(p.server().join("api")).unwrap();
        fs::write(p.server().join("api").join("package.json"), r#"{"name":"gym-api","version":"1.4.5"}"#).unwrap();
        fs::write(p.resources.join("build.txt"), "1.4.5-2\n").unwrap();
        fs::write(
            p.root.join("last-flow.json"),
            r#"{"flow":"Set-up","finished":false,"next":null,"steps":[
                {"title":"Creating your settings","state":{"kind":"done","data":null},"detail":null},
                {"title":"Downloading the exercise pictures from openGym","state":{"kind":"failed","data":"No internet"},"detail":null},
                {"title":"Last","state":{"kind":"waiting"},"detail":null}]}"#,
        )
        .unwrap();
        let s = read(&p);
        assert_eq!(s.state, State::Down);
        assert_eq!(s.version, "1.4.5");
        assert_eq!(s.build.as_deref(), Some("1.4.5-2"));
        assert_eq!(s.update.as_deref(), Some("1.4.6-3"));
        assert!(!s.update_ready);
        fs::create_dir_all(p.root.join("update")).unwrap();
        fs::write(p.root.join("update").join("ready"), "1.4.6-3\n").unwrap();
        // The marker alone isn't enough: Install needs the downloaded program, so download again.
        assert!(!read(&p).update_ready);
        assert!(crate::update::should_download(Some("1.4.6-3"), false, None, now()));
        stage_program(&p, "1.4.6-3");
        assert!(read(&p).update_ready);
        assert_eq!(s.phone, None);
        assert_eq!(s.last_backup, None);
        assert_eq!(s.flow_problem.as_deref(), Some("Set-up stopped at: Downloading the exercise pictures from openGym"));
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["state"], "down");
        // A finished flow is no problem; nothing installed reads as "unknown".
        fs::write(p.root.join("last-flow.json"), r#"{"flow":"Set-up","finished":true,"next":null,"steps":[]}"#).unwrap();
        fs::remove_dir_all(p.server()).unwrap();
        let s = read(&p);
        assert_eq!((s.flow_problem, s.version.as_str()), (None, "unknown"));
        fs::remove_dir_all(&p.root).unwrap();
    }

    /// A stand-in for the API or web.mjs on a free port.
    fn serve() -> u16 {
        let s = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = s.server_addr().to_ip().unwrap().port();
        std::thread::spawn(move || {
            for r in s.incoming_requests() {
                let _ = r.respond(tiny_http::Response::from_string("ok"));
            }
        });
        port
    }

    #[test]
    fn stranger_on_our_port_is_not_online() {
        let p = temp("status-stranger");
        fs::write(p.root.join(".release-check"), format!("{}\n\n", now())).unwrap();
        let (api, web) = (serve(), serve());
        fs::write(p.env_file(), format!("PORT={api}\nWEB_PORT={web}\n")).unwrap();
        fs::write(p.root.join("port-taken"), api.to_string()).unwrap();
        assert_eq!(read(&p).state, State::Up, "a note left by a runner that is gone means nothing");
        let _runner = crate::supervisor::lock(&p.root).unwrap();
        let s = read(&p);
        assert_eq!((s.state, s.problem), (State::Partial, Some(format!("Another program is using port {api}"))));
        drop(_runner);
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn status_up_and_partial() {
        let p = temp("status-up");
        fs::write(p.root.join(".release-check"), format!("{}\n\n", now())).unwrap();
        let (api, web) = (serve(), serve());
        fs::write(p.env_file(), format!("PORT={api}\nWEB_PORT={web}\nORIGIN=http://localhost:{web}\n")).unwrap();
        assert_eq!(read(&p).state, State::Up);
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        fs::write(p.env_file(), format!("PORT={closed}\nWEB_PORT={web}\n")).unwrap();
        assert_eq!(read(&p).state, State::Partial);
        // Up here but the phone address fails: partial, never down.
        fs::write(p.env_file(), format!("PORT={api}\nWEB_PORT={web}\nORIGIN=https://127.0.0.1:{closed}\n")).unwrap();
        let s = read(&p);
        assert_eq!((s.state, s.phone.as_deref()), (State::Partial, Some(format!("https://127.0.0.1:{closed}").as_str())));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn version_label_names_both_versions() {
        let p = temp("version-label");
        let mut s = read(&p);
        // The installed copy's version, even when another program (a newer download) reads it.
        (s.version, s.build) = ("1.4.5".into(), Some("2.0.0-7".into()));
        assert_eq!(version_label(&s), "2.0.0 · openGym 1.4.5");
        s.build = None; // run from source: no build.txt, this program's own version
        assert_eq!(version_label(&s), format!("{} · openGym 1.4.5", env!("CARGO_PKG_VERSION")));
        s.nutrition_version = Some("0.3.0".into());
        assert_eq!(version_label(&s), format!("{} · openGym 1.4.5 · openNutrition 0.3.0", env!("CARGO_PKG_VERSION")));
        assert_eq!(build_label("2.0.1-27"), "2.0.1 (build 27)");
        assert_eq!(build_label("odd"), "odd");
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn problem_names_first_failing_part() {
        assert_eq!(judge(false, true, true), (State::Partial, Some("openGym stopped answering".into())));
        assert_eq!(judge(true, false, true), (State::Partial, Some("The web page stopped answering".into())));
        assert_eq!(judge(true, true, false), (State::Partial, Some("Your phone can't reach it through Tailscale".into())));
        assert_eq!(judge(true, true, true), (State::Up, None));
        assert_eq!(judge(false, false, true), (State::Down, None));
    }

    #[test]
    fn only_this_apps_newer_build_is_an_update() {
        let p = temp("status-release");
        fs::create_dir_all(&p.resources).unwrap();
        // The old check's file (openGym's version) means something else now.
        fs::write(p.root.join(".upstream-check"), format!("{}\n1.4.7\n", now())).unwrap();
        fs::write(p.root.join(".release-check"), format!("{}\n\n", now())).unwrap();
        fs::write(p.resources.join("build.txt"), "1.4.6-14\n").unwrap();
        assert_eq!(read(&p).update, None);
        fs::write(p.root.join(".release-check"), format!("{}\n1.4.6-14\n", now())).unwrap();
        assert_eq!(read(&p).update, None, "the same build is no update");
        // Run from source (no build.txt): never an update.
        fs::write(p.root.join(".release-check"), format!("{}\n1.4.7-15\n", now())).unwrap();
        fs::remove_file(p.resources.join("build.txt")).unwrap();
        assert_eq!(read(&p).update, None);
        fs::remove_dir_all(&p.root).unwrap();
    }

    /// A downloaded build's program, where Install looks for it.
    fn stage_program(p: &Paths, build: &str) {
        let q = Paths { resources: crate::update::staged_resources(&p.root.join("update").join(build), crate::update::target()), ..p.clone() };
        let exe = q.exe("opengym-server");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(exe, "bin").unwrap();
    }

    #[test]
    fn staged_build_newer_than_the_cached_check_is_ready() {
        // `opengym-server update` downloads GitHub's newest, past the icon's day-old answer.
        let p = temp("status-cli-staged");
        fs::create_dir_all(&p.resources).unwrap();
        fs::write(p.resources.join("build.txt"), "2.0.0-27\n").unwrap();
        fs::write(p.root.join(".release-check"), format!("{}\n2.0.1-30\n", now())).unwrap();
        fs::create_dir_all(p.root.join("update")).unwrap();
        fs::write(p.root.join("update").join("ready"), "2.0.2-33\n").unwrap();
        stage_program(&p, "2.0.2-33");
        let s = read(&p);
        assert_eq!((s.update.as_deref(), s.update_ready), (Some("2.0.2-33"), true));
        assert!(!crate::update::should_download(s.update.as_deref(), s.update_ready, None, now()), "not downloaded again");
        // A waiting build older than ours is no update.
        fs::write(p.resources.join("build.txt"), "2.0.3-40\n").unwrap();
        fs::write(p.root.join(".release-check"), format!("{}\n2.0.3-40\n", now())).unwrap();
        assert_eq!(read(&p).update, None);
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn newer_release_replaces_staged() {
        let p = temp("status-restage");
        fs::create_dir_all(p.root.join("update")).unwrap();
        fs::create_dir_all(&p.resources).unwrap();
        fs::write(p.resources.join("build.txt"), "1.4.6-14\n").unwrap();
        fs::write(p.root.join("update").join("ready"), "1.4.7-15\n").unwrap();
        stage_program(&p, "1.4.7-15");
        fs::write(p.root.join(".release-check"), format!("{}\n1.4.7-16\n", now())).unwrap();
        let s = read(&p);
        assert_eq!((s.update.as_deref(), s.update_ready), (Some("1.4.7-16"), false));
        assert!(crate::update::should_download(s.update.as_deref(), s.update_ready, None, now()));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn upstream_cached_for_a_day() {
        let p = temp("upstream");
        let calls = Cell::new(0);
        let answer = Cell::new(Some("1.4.6"));
        let fetch = || {
            calls.set(calls.get() + 1);
            answer.get().map(String::from)
        };
        let t = 1_790_000_000;
        assert_eq!(upstream(&p.root, t, &fetch).as_deref(), Some("1.4.6"));
        assert_eq!(upstream(&p.root, t + 3600, &fetch).as_deref(), Some("1.4.6"));
        assert_eq!(calls.get(), 1, "asked once a day");
        // Offline the next day: keep the last answer, and don't ask again for a day.
        answer.set(None);
        assert_eq!(upstream(&p.root, t + 86_400, &fetch).as_deref(), Some("1.4.6"));
        assert_eq!(upstream(&p.root, t + 86_400 + 60, &fetch).as_deref(), Some("1.4.6"));
        assert_eq!(calls.get(), 2);
        answer.set(Some("1.4.7"));
        assert_eq!(upstream(&p.root, t + 2 * 86_400 + 1, &fetch).as_deref(), Some("1.4.7"));
        fs::remove_dir_all(&p.root).unwrap();
    }
}
