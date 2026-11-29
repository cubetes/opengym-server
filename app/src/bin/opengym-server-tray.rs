// The tray icon: the server's state in a plain system menu, and the set-up, phone, update and
// uninstall flows in the browser page. Quitting it leaves the server running.
#![cfg_attr(windows, windows_subsystem = "windows")]
use opengym_server::paths::Paths;
use opengym_server::status::{self, State, Status};
use opengym_server::steps::{Flow, FlowState, StepState};
use opengym_server::tailscale::{self, PhoneStatus};
use opengym_server::{autostart, cmd, flows, media, page, settings};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tray_icon::menu::{IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

const RELEASES: &str = "https://github.com/cubetes/opengym-server/releases";
const PHONE_HELP: &str = "https://github.com/cubetes/opengym-server#phone-access";
const REFRESH: Duration = Duration::from_secs(30);
// A restart or a wake from sleep takes a few seconds; don't alert on those.
const ALERT_AFTER: u64 = 60;
// A copy still in progress could show the new build.txt early: wait for a second look.
const HANDOVER_AFTER: u64 = 25;
// The logo's dumbbell is lime green on near-black.
const GREEN_MIN: u8 = 150;
const ICON_SIZE: u32 = if cfg!(target_os = "macos") { 64 } else { 32 };

#[derive(Debug, PartialEq)]
struct Texts {
    status: String,
    version: String,
    activity: String,
    phone: String,
    update: Option<String>,
}

fn state_text(s: State) -> &'static str {
    match s {
        State::Up => "openGym is running",
        State::Partial => "openGym is partly running",
        State::Down => "openGym is not running",
    }
}

fn menu_texts(s: &Status, phone: &PhoneStatus, today: &str, now: u64) -> Texts {
    let mark = match s.state {
        State::Up => "●",
        State::Partial => "◐",
        State::Down => "○",
    };
    let sync = s.last_sync.map_or("No sync yet".into(), |t| format!("Last sync {}", status::ago(t, now)));
    let backup = match s.last_backup.as_deref() {
        None => "No backup yet".into(),
        Some(d) if d == today => "Last backup today".into(),
        Some(d) => format!("Last backup {d}"),
    };
    let phone = match phone {
        PhoneStatus::NoTailscale => "Phone access needs Tailscale…".into(),
        PhoneStatus::NotReady(m) => format!("Phone access: {m} …"),
        PhoneStatus::Ready => "Turn on phone access…".into(),
        PhoneStatus::On(a) => format!("Phone: {}", a.trim_start_matches("https://")),
    };
    Texts {
        status: format!("{mark} {}", state_text(s.state)),
        version: format!("Version {} · Unofficial server", s.version),
        activity: format!("{sync} · {backup}"),
        phone,
        update: s.update.as_ref().map(|u| format!("Update available: {u} …")),
    }
}

/// RGBA, `size`×`size`: the logo's green pixels (the dumbbell) fitted in, the rest transparent, and
/// a status mark bottom right — filled (up), half (partial) or a ring (down), so it still reads as a
/// macOS template image, which keeps only the shape. None = no mark (still checking).
fn icon_rgba(logo: Option<(&[u8], u32, u32)>, size: u32, state: Option<State>) -> Vec<u8> {
    let n = size as usize;
    let mut out = vec![0u8; n * n * 4];
    if let Some((px, w, h)) = logo {
        let kept = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            (px[i + 1] > GREEN_MIN && px[i + 3] > 0).then(|| &px[i..i + 3])
        };
        let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
        for y in 0..h {
            for x in 0..w {
                if kept(x, y).is_some() {
                    (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1));
                }
            }
        }
        if x1 > x0 {
            let scale = size as f64 / (x1 - x0).max(y1 - y0) as f64;
            // Centred across, in the top 60 % down, clear of the status mark.
            let (ox, oy) = ((size as f64 - (x1 - x0) as f64 * scale) / 2.0, ((size as f64 * 0.6 - (y1 - y0) as f64 * scale) / 2.0).max(0.0));
            // The source pixels under output pixel `o` along one axis, within the dumbbell's box.
            let span = |o: u32, off: f64, lo: u32, hi: u32| {
                let a = (lo as f64 + (o as f64 - off) / scale).floor().max(lo as f64) as u32;
                let b = (lo as f64 + (o as f64 + 1.0 - off) / scale).ceil().min(hi as f64) as u32;
                (a < hi && b > lo).then(|| a..b.max(a + 1))
            };
            for y in 0..size {
                for x in 0..size {
                    let (Some(xs), Some(ys)) = (span(x, ox, x0, x1), span(y, oy, y0, y1)) else { continue };
                    let (mut total, mut hits, mut sum) = (0u32, 0u32, [0u32; 3]);
                    for sy in ys {
                        for sx in xs.clone() {
                            total += 1;
                            if let Some(c) = kept(sx, sy) {
                                hits += 1;
                                (0..3).for_each(|k| sum[k] += c[k] as u32);
                            }
                        }
                    }
                    if hits > 0 {
                        let i = ((y * size + x) * 4) as usize;
                        (0..3).for_each(|k| out[i + k] = (sum[k] / hits) as u8);
                        out[i + 3] = (hits * 255 / total) as u8;
                    }
                }
            }
        }
    }
    if let Some(state) = state {
        mark(&mut out, size, state);
    }
    out
}

fn mark(out: &mut [u8], size: u32, state: State) {
    let s = size as f64;
    let (r, gap, ring) = (s / 5.0, s / 16.0, s / 12.0);
    let c = s - r;
    let rgb = match state {
        State::Up => [52, 199, 89],
        State::Partial => [255, 149, 0],
        State::Down => [255, 59, 48],
    };
    // How much of a pixel lies inside an edge `inside` pixels away (soft over one pixel).
    let cover = |inside: f64| (inside + 0.5).clamp(0.0, 1.0);
    for y in 0..size {
        for x in 0..size {
            let (dx, dy) = (x as f64 + 0.5 - c, y as f64 + 0.5 - c);
            let d = (dx * dx + dy * dy).sqrt();
            let i = ((y * size + x) * 4) as usize;
            // A clear gap around the mark, so it stands apart from the dumbbell.
            out[i + 3] = (out[i + 3] as f64 * (1.0 - cover(r + gap - d))) as u8;
            let filled = match state {
                State::Up => true,
                State::Partial => dx < 0.0,
                State::Down => false,
            };
            let a = if filled { cover(r - d) } else { cover(r - d).min(cover(d - (r - ring))) };
            if a > 0.0 {
                out[i..i + 3].copy_from_slice(&rgb);
                out[i + 3] = (a * 255.0).round() as u8;
            }
        }
    }
}

/// openGym's logo from the web build, as RGBA.
fn load_logo(file: &Path) -> Option<(Vec<u8>, u32, u32)> {
    let mut d = png::Decoder::new(std::io::BufReader::new(fs::File::open(file).ok()?));
    d.set_transformations(png::Transformations::normalize_to_color8());
    let mut r = d.read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    let px = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => px.to_vec(),
        png::ColorType::Rgb => px.as_chunks::<3>().0.iter().flat_map(|[r, g, b]| [*r, *g, *b, 255]).collect(),
        _ => return None,
    };
    Some((rgba, info.width, info.height))
}

/// Alert once when it has been bad for ALERT_AFTER seconds, and once when it is back.
/// Returns (bad since, alerted, alert now).
fn next_alert(bad_since: Option<u64>, alerted: bool, ok: bool, now: u64) -> (Option<u64>, bool, bool) {
    if ok {
        return (None, false, alerted);
    }
    let since = bad_since.unwrap_or(now);
    let fire = !alerted && now.saturating_sub(since) >= ALERT_AFTER;
    (Some(since), alerted || fire, fire)
}

/// A different build at the install place, seen twice HANDOVER_AFTER apart: hand over to it.
/// Returns (first seen, hand over now).
fn handover(ours: Option<&str>, disk: Option<&str>, since: Option<u64>, now: u64) -> (Option<u64>, bool) {
    match disk {
        Some(d) if Some(d) != ours => {
            let s = since.unwrap_or(now);
            (Some(s), now.saturating_sub(s) >= HANDOVER_AFTER)
        }
        _ => (None, false),
    }
}

#[derive(Debug, PartialEq)]
enum Start {
    Setup,
    Upgrade,
    Media,
}

/// The flow the tray opens by itself at start, if any.
fn first_flow(env: bool, setup_unfinished: bool, installed: Option<&str>, build: Option<&str>, media: bool) -> Option<Start> {
    // Set-up writes the installed build last, so a build.txt without it means set-up never finished.
    if !env || setup_unfinished || (build.is_some() && installed.is_none()) {
        Some(Start::Setup)
    } else if build.is_some() && installed != build {
        Some(Start::Upgrade)
    } else {
        media.then_some(Start::Media)
    }
}

fn read_trim(f: &Path) -> Option<String> {
    fs::read_to_string(f).ok().map(|t| t.trim().to_string())
}

/// Where the installed app keeps build.txt.
fn installed_resources(p: &Paths) -> PathBuf {
    if cfg!(target_os = "macos") { p.install.join("Contents").join("Resources") } else { p.install.clone() }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn notify(text: &str) {
    #[cfg(target_os = "macos")]
    {
        let script = ["-e", "on run argv", "-e", "display notification (item 1 of argv) with title \"openGym\"", "-e", "end run", text];
        let _ = cmd::capture("osascript", &script, Duration::from_secs(10));
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = notify_rust::Notification::new().summary("openGym").body(text).show();
    }
}

fn open(target: &str) {
    if let Err(e) = cmd::open_url(target) {
        notify(&format!("Couldn't open {target}: {e}"));
    }
}

/// Starts the installed copy's tray; this one then quits.
fn hand_over(p: &Paths) {
    #[cfg(target_os = "macos")]
    let _ = cmd::capture("open", &["-n", &p.install.to_string_lossy()], Duration::from_secs(10));
    #[cfg(not(target_os = "macos"))]
    {
        let _ = fs::create_dir_all(&p.logs);
        let _ = cmd::spawn_detached(&flows::installed(p).exe("opengym-server-tray"), &[], &p.logs.join("tray.log"));
    }
}

struct Seen {
    status: Status,
    phone: PhoneStatus,
}

enum Ev {
    Menu(MenuEvent),
    Seen(Box<Seen>),
    Quit,
}

/// Every 30 s (or when poked): status, alerts, hand-over, phone; sent to the event loop.
fn watch(p: Paths, q: Paths, proxy: EventLoopProxy<Ev>, poke: mpsc::Receiver<()>) {
    let ours = read_trim(&p.resources.join("build.txt"));
    let (mut bad_since, mut alerted, mut new_since) = (None, false, None);
    loop {
        let now = unix_now();
        let (since, go) = handover(ours.as_deref(), read_trim(&installed_resources(&p).join("build.txt")).as_deref(), new_since, now);
        new_since = since;
        if go {
            hand_over(&p);
            let _ = proxy.send_event(Ev::Quit);
            return;
        }
        let status = status::read(&q);
        let ok = status.state == State::Up;
        let (b, a, fire) = next_alert(bad_since, alerted, ok, now);
        (bad_since, alerted) = (b, a);
        if fire {
            notify(&if ok { "openGym is running again.".to_string() } else { format!("{}.", state_text(status.state)) });
        }
        let phone = tailscale::phone(&q);
        if proxy.send_event(Ev::Seen(Box::new(Seen { status, phone }))).is_err() {
            return;
        }
        if let Err(mpsc::RecvTimeoutError::Disconnected) = poke.recv_timeout(REFRESH) {
            return;
        }
    }
}

/// Still going (not finished, nothing failed): a second click shows its page again.
fn busy(s: &FlowState) -> bool {
    !s.finished && !s.steps.iter().any(|x| matches!(x.state, StepState::Failed(_)))
}

/// Shows `flow` in the browser page and runs it; None when another flow is still going.
fn show_flow(current: &mut Option<(Flow, String)>, flow: Flow, open_from: Option<PathBuf>) -> Option<Flow> {
    if let Some((_, url)) = current.as_ref().filter(|(f, _)| busy(&f.state())) {
        open(url);
        return None;
    }
    match page::serve_page(flow.clone(), open_from) {
        Ok(url) => {
            open(&url);
            let f = flow.clone();
            std::thread::spawn(move || f.run_from(0));
            *current = Some((flow.clone(), url));
            Some(flow)
        }
        Err(e) => {
            notify(&format!("Couldn't show the progress page: {e}"));
            None
        }
    }
}

fn start_flow(p: &Paths, q: &Paths) -> Option<Start> {
    let last: Option<FlowState> = fs::read(p.root.join("last-flow.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let setup_unfinished = last.is_some_and(|f| f.flow == "Set-up" && !f.finished);
    let wanted = fs::read_to_string(q.resources.join("media-source.txt")).ok().and_then(|t| media::media_source(&t)).map(|(_, tree)| tree);
    let media = media::media_needed(media::installed_media(q).as_deref(), wanted.as_deref());
    let (installed, build) = (read_trim(&p.root.join(".installed-build")), read_trim(&p.resources.join("build.txt")));
    first_flow(p.env_file().exists(), setup_unfinished, installed.as_deref(), build.as_deref(), media)
}

fn main() {
    let p = Paths::current();
    // Windows, Linux: once installed, the installed copy is the one that runs (as in the CLI).
    let q = Some(flows::installed(&p)).filter(|q| q.exe("opengym-server").exists()).unwrap_or_else(|| p.clone());

    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::<Ev>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory); // no Dock icon
    }
    let proxy = event_loop.create_proxy();
    let to_loop = std::sync::Mutex::new(proxy.clone());
    MenuEvent::set_event_handler(Some(Arc::new(move |e| {
        let _ = to_loop.lock().unwrap().send_event(Ev::Menu(e));
    })));

    let item = |text: &str, enabled: bool| MenuItem::new(text, enabled, None);
    let (status_i, version_i, activity_i) = (item("Checking…", false), item("", false), item("", false));
    let (phone_i, update_i) = (item("Phone access…", true), item("", true));
    let (open_i, restart_i, log_i, uninstall_i, quit_i) =
        (item("Open openGym", true), item("Restart server", true), item("Show log", true), item("Uninstall…", true), item("Quit icon", true));
    let menu = Menu::new();
    let items: [&dyn IsMenuItem; 10] =
        [&status_i, &version_i, &activity_i, &phone_i, &PredefinedMenuItem::separator(), &open_i, &restart_i, &log_i, &uninstall_i, &quit_i];
    menu.append_items(&items).expect("menu");

    let logo = load_logo(&q.server().join("dist").join("icon-180.png"));
    let icon = move |state| {
        let rgba = icon_rgba(logo.as_ref().map(|(px, w, h)| (px.as_slice(), *w, *h)), ICON_SIZE, state);
        Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE).expect("icon")
    };

    let (poke, poked) = mpsc::channel::<()>();
    let mut poked = Some(poked);
    let mut tray: Option<TrayIcon> = None;
    let (mut phone, mut shown_state, mut update_shown) = (PhoneStatus::NoTailscale, None, false);
    let mut current: Option<(Flow, String)> = None;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            // macOS: the icon may only be made once the loop runs.
            Event::NewEvents(StartCause::Init) => {
                let b = TrayIconBuilder::new().with_menu(Box::new(menu.clone())).with_tooltip("openGym Server");
                #[cfg(target_os = "macos")]
                let t = b.with_icon_templated(icon(None)).build();
                #[cfg(not(target_os = "macos"))]
                let t = b.with_icon(icon(None)).build();
                match t {
                    Ok(t) => tray = Some(t),
                    Err(e) => {
                        notify(&format!("Couldn't show the openGym icon: {e}"));
                        *control_flow = ControlFlow::Exit;
                        return;
                    }
                }
                let opened = match start_flow(&p, &q) {
                    Some(Start::Setup) => show_flow(&mut current, flows::setup(&p, flows::Mode::Local), Some(p.env_file())),
                    Some(Start::Upgrade) => show_flow(&mut current, flows::upgrade(&p), Some(p.env_file())),
                    Some(Start::Media) => show_flow(&mut current, flows::media(&q), Some(q.env_file())),
                    None => None,
                };
                // Windows has no start entry for the server itself: the tray starts it.
                if cfg!(windows) && opened.is_none() && q.env_file().exists() {
                    let q = q.clone();
                    std::thread::spawn(move || autostart::ensure_running(&q).unwrap_or_else(|e| notify(&e)));
                }
                let (p, q, proxy, poked) = (p.clone(), q.clone(), proxy.clone(), poked.take().expect("started once"));
                std::thread::spawn(move || watch(p, q, proxy, poked));
            }
            Event::UserEvent(Ev::Seen(seen)) => {
                let today = chrono::Local::now().format("%Y-%m-%d").to_string();
                let t = menu_texts(&seen.status, &seen.phone, &today, unix_now());
                status_i.set_text(&t.status);
                version_i.set_text(&t.version);
                activity_i.set_text(&t.activity);
                phone_i.set_text(&t.phone);
                match (t.update, update_shown) {
                    (Some(u), _) => {
                        update_i.set_text(u);
                        if !update_shown {
                            update_shown = menu.insert(&update_i, 4).is_ok();
                        }
                    }
                    (None, true) => update_shown = menu.remove(&update_i).is_err(),
                    (None, false) => {}
                }
                if let Some(tray) = tray.as_ref().filter(|_| shown_state != Some(seen.status.state)) {
                    shown_state = Some(seen.status.state);
                    #[cfg(target_os = "macos")]
                    let _ = tray.set_icon_templated(Some(icon(shown_state)));
                    #[cfg(not(target_os = "macos"))]
                    let _ = tray.set_icon(Some(icon(shown_state)));
                    let _ = tray.set_tooltip(Some(format!("openGym Server: {}", state_text(seen.status.state))));
                }
                phone = seen.phone;
            }
            Event::UserEvent(Ev::Menu(e)) => {
                let id = &e.id;
                if id == open_i.id() {
                    open(&settings::address(&fs::read_to_string(q.env_file()).unwrap_or_default()));
                } else if id == phone_i.id() {
                    match &phone {
                        PhoneStatus::Ready => {
                            show_flow(&mut current, flows::phone(&q, false), Some(q.env_file()));
                        }
                        PhoneStatus::On(address) => open(address),
                        _ => open(PHONE_HELP),
                    }
                } else if id == update_i.id() {
                    open(RELEASES);
                } else if id == restart_i.id() {
                    let (q, poke) = (q.clone(), poke.clone());
                    std::thread::spawn(move || {
                        if let Err(e) = autostart::restart(&q) {
                            notify(&e);
                        }
                        let _ = poke.send(());
                    });
                } else if id == log_i.id() {
                    let log = q.logs.join("api.log");
                    open(&if log.exists() { log } else { q.logs.clone() }.to_string_lossy());
                } else if id == uninstall_i.id() {
                    if let Some(f) = show_flow(&mut current, flows::uninstall(&q), None) {
                        let proxy = proxy.clone();
                        std::thread::spawn(move || {
                            while !f.state().finished {
                                std::thread::sleep(Duration::from_millis(500));
                            }
                            // Long enough for the page to show the end; short enough to be gone
                            // before Windows deletes the app folder.
                            std::thread::sleep(Duration::from_secs(1));
                            let _ = proxy.send_event(Ev::Quit);
                        });
                    }
                } else if id == quit_i.id() {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(Ev::Quit) => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: State) -> Status {
        Status {
            state,
            version: "1.4.5".into(),
            build: Some("1.4.5-1".into()),
            last_sync: Some(1_790_000_000 - 300),
            last_backup: Some("2026-11-29".into()),
            phone: None,
            update: None,
            flow_problem: None,
        }
    }

    #[test]
    fn menu_texts_for_status() {
        let now = 1_790_000_000;
        let t = menu_texts(&status(State::Up), &PhoneStatus::Ready, "2026-11-29", now);
        assert_eq!(
            t,
            Texts {
                status: "● openGym is running".into(),
                version: "Version 1.4.5 · Unofficial server".into(),
                activity: "Last sync 5 minutes ago · Last backup today".into(),
                phone: "Turn on phone access…".into(),
                update: None,
            }
        );
        let mut s = status(State::Partial);
        (s.last_sync, s.last_backup, s.update) = (None, Some("2026-11-20".into()), Some("1.4.6".into()));
        let t = menu_texts(&s, &PhoneStatus::On("https://h.tail.ts.net".into()), "2026-11-29", now);
        assert_eq!(t.status, "◐ openGym is partly running");
        assert_eq!(t.activity, "No sync yet · Last backup 2026-11-20");
        assert_eq!(t.phone, "Phone: h.tail.ts.net");
        assert_eq!(t.update.as_deref(), Some("Update available: 1.4.6 …"));
        let mut s = status(State::Down);
        s.last_backup = None;
        let t = menu_texts(&s, &PhoneStatus::On("https://h.tail.ts.net:8443".into()), "2026-11-29", now);
        assert_eq!(t.status, "○ openGym is not running");
        assert_eq!(t.activity, "Last sync 5 minutes ago · No backup yet");
        assert_eq!(t.phone, "Phone: h.tail.ts.net:8443");
        let phone = |ps| menu_texts(&status(State::Up), &ps, "2026-11-29", now).phone;
        assert_eq!(phone(PhoneStatus::NoTailscale), "Phone access needs Tailscale…");
        assert_eq!(phone(PhoneStatus::NotReady("Sign in to Tailscale.".into())), "Phone access: Sign in to Tailscale. …");
    }

    // A 20×20 "logo": dark, with a green bar at x 2..18, y 8..12 (bounding box 16×4).
    fn logo() -> Vec<u8> {
        let mut px = Vec::new();
        for y in 0..20 {
            for x in 0..20 {
                let bar = (2..18).contains(&x) && (8..12).contains(&y);
                px.extend_from_slice(if bar { &[160, 230, 60, 255] } else { &[16, 16, 20, 255] });
            }
        }
        px
    }

    fn at(img: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        img[i..i + 4].try_into().unwrap()
    }

    #[test]
    fn icon_keeps_dumbbell_pixels() {
        let src = logo();
        let img = icon_rgba(Some((&src, 20, 20)), 32, Some(State::Up));
        assert_eq!(img.len(), 32 * 32 * 4);
        // The bar, scaled 2× to 32×8 (rows 5.6..13.6), keeps its colour; the dark rest is gone.
        assert_eq!(at(&img, 32, 2, 9), [160, 230, 60, 255]);
        assert_eq!(at(&img, 32, 2, 4)[3], 0);
        assert_eq!(at(&img, 32, 2, 24)[3], 0);
        // The status mark, bottom right (centre 25.6, radius 6.4): filled when up.
        let dot = at(&img, 32, 25, 25);
        assert_eq!(dot[3], 255);
        assert!(dot[1] > dot[0], "green dot: {dot:?}");
        // Down: a red ring, empty in the middle.
        let img = icon_rgba(Some((&src, 20, 20)), 32, Some(State::Down));
        assert_eq!(at(&img, 32, 25, 25)[3], 0);
        let ring = at(&img, 32, 25, 20);
        assert_eq!(ring[3], 255);
        assert!(ring[0] > 200 && ring[1] < 100, "red ring: {ring:?}");
        // Partial: the left half filled, the right half empty.
        let img = icon_rgba(Some((&src, 20, 20)), 32, Some(State::Partial));
        assert_eq!(at(&img, 32, 23, 25)[3], 255);
        assert_eq!(at(&img, 32, 28, 25)[3], 0);
        // No logo file: just the mark; still checking: just the dumbbell.
        let img = icon_rgba(None, 64, Some(State::Up));
        assert_eq!(at(&img, 64, 4, 32)[3], 0);
        assert_eq!(at(&img, 64, 51, 51)[3], 255);
        let img = icon_rgba(Some((&src, 20, 20)), 32, None);
        assert_eq!(at(&img, 32, 24, 9), [160, 230, 60, 255]);
    }

    #[test]
    fn start_up_and_alert_rules() {
        // Start-up flow.
        assert_eq!(first_flow(false, false, None, Some("1.4.5-1"), false), Some(Start::Setup));
        assert_eq!(first_flow(true, true, Some("1.4.5-1"), Some("1.4.5-1"), false), Some(Start::Setup));
        assert_eq!(first_flow(true, false, None, Some("1.4.5-1"), false), Some(Start::Setup));
        assert_eq!(first_flow(true, false, Some("1.4.5-1"), Some("1.4.6-1"), true), Some(Start::Upgrade));
        assert_eq!(first_flow(true, false, Some("1.4.5-1"), Some("1.4.5-1"), true), Some(Start::Media));
        assert_eq!(first_flow(true, false, Some("1.4.5-1"), Some("1.4.5-1"), false), None);
        assert_eq!(first_flow(true, false, None, None, false), None, "no build.txt (a dev build): no loop");
        // Alerts: once after a minute down, once when back, nothing for a short blip.
        let (b, a, fire) = next_alert(None, false, false, 100);
        assert_eq!((b, a, fire), (Some(100), false, false));
        assert_eq!(next_alert(b, a, false, 159), (Some(100), false, false));
        let (b, a, fire) = next_alert(b, a, false, 160);
        assert_eq!((b, a, fire), (Some(100), true, true));
        assert_eq!(next_alert(b, a, false, 400), (Some(100), true, false));
        assert_eq!(next_alert(b, a, true, 430), (None, false, true));
        assert_eq!(next_alert(Some(100), false, true, 130), (None, false, false));
        // Hand-over: a new build seen twice, 25 s apart.
        assert_eq!(handover(Some("1"), Some("1"), None, 10), (None, false));
        assert_eq!(handover(Some("1"), None, Some(5), 10), (None, false));
        assert_eq!(handover(Some("1"), Some("2"), None, 10), (Some(10), false));
        assert_eq!(handover(Some("1"), Some("2"), Some(10), 20), (Some(10), false));
        assert_eq!(handover(Some("1"), Some("2"), Some(10), 35), (Some(10), true));
    }
}
