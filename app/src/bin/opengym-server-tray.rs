// The tray icon: a click opens the panel (a small web view: the server's state and its buttons); the
// right-click menu says the same; the set-up, phone, update and uninstall flows run in the browser
// page. Quitting it leaves the server running.
#![cfg_attr(windows, windows_subsystem = "windows")]
use opengym_server::paths::Paths;
use opengym_server::status::{self, State, Status};
use opengym_server::steps::{Flow, FlowState, StepState};
use opengym_server::tailscale::{self, PhoneStatus};
use opengym_server::{autostart, cmd, flows, media, page, panel, settings, update};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Window, WindowBuilder};
use tray_icon::menu::{IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const PANEL_HTML: &str = include_str!("../../assets/panel.html");
const PANEL_W: f64 = 320.0;
const SETTINGS_HTML: &str = include_str!("../../assets/settings.html");
const SETTINGS_W: f64 = 480.0;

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
        version: format!("Version {} · Unofficial server", status::version_label(s)),
        activity: format!("{sync} · {backup}"),
        phone,
        update: s.update.as_deref().filter(|_| s.update_ready).map(|u| format!("Install update {}…", u.split('-').next().unwrap_or(u))),
    }
}

/// RGBA, `size`×`size`: the logo's green pixels (the dumbbell) fitted in, the rest transparent, and
/// a status mark bottom right — filled (up), half (partial) or a ring (down), so it still reads as a
/// macOS template image, which keeps only the shape. None = no mark (still checking). `update`: an
/// update is ready to install, shown as an up arrow bottom left.
fn icon_rgba(logo: Option<(&[u8], u32, u32)>, size: u32, state: Option<State>, update: bool) -> Vec<u8> {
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
    if update {
        update_mark(&mut out, size);
    }
    out
}

/// An update is ready: an up arrow bottom left, opposite the status mark, blue where colour shows.
fn update_mark(out: &mut [u8], size: u32) {
    let s = size as f64;
    let (r, gap) = (s / 5.0, s / 16.0);
    let (cx, cy) = (r, s - r);
    let cover = |inside: f64| (inside + 0.5).clamp(0.0, 1.0);
    // How far a point is inside the head: the least of its distances to the three sides.
    let (hw, top, base) = (r * 0.95, cy - r, cy);
    let slant = ((base - top).powi(2) + hw * hw).sqrt();
    for y in 0..size {
        for x in 0..size {
            let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
            let i = ((y * size + x) * 4) as usize;
            let (dx, dy) = (px - cx, py - cy);
            out[i + 3] = (out[i + 3] as f64 * (1.0 - cover(r + gap - (dx * dx + dy * dy).sqrt()))) as u8;
            // Head: inside below the two slanted sides and above the base.
            let side = ((py - top) * hw - dx.abs() * (base - top)) / slant;
            let head = cover((base - py).min(side));
            let shaft = cover((s / 11.0 - dx.abs()).min(cy + r - py).min(py - (base - 1.0)));
            let a = head.max(shaft);
            if a > 0.0 {
                out[i..i + 3].copy_from_slice(&[10, 132, 255]);
                out[i + 3] = (a * 255.0).round() as u8;
            }
        }
    }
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

/// Starts the installed copy's tray; this one then quits. False when the new one didn't stay up:
/// then this one keeps the icon.
fn hand_over(p: &Paths) -> bool {
    flows::start_icon(p)
}

struct Seen {
    status: Status,
    phone: PhoneStatus,
    /// When the checks started failing (for "… at 12:31").
    bad_since: Option<u64>,
}

enum Ev {
    Menu(MenuEvent),
    Tray(TrayIconEvent),
    /// A message from the panel page: an action id, "ready", "size:<px>" or "close".
    Panel(String),
    /// The panel's fade-out is over (or the page didn't answer): drop it.
    PanelGone,
    /// A message from the settings page: "ready", "size:<px>", "save:<changes>", "admin", "file" or "close".
    Settings(String),
    /// A while after a panel or settings window opened: if its page never drew, the web view is broken.
    NoReady(tao::window::WindowId),
    /// A start or restart the panel, menu or settings asked for has returned (with what went wrong).
    Done(Option<String>),
    Seen(Box<Seen>),
    Quit,
}

/// A rectangle in logical px.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// Where the panel goes: under an icon in the top half of its screen, else above it; right edges
/// lined up, 6 px from the icon, at least 8 px inside the screen. Returns (x, y, opens upwards).
fn panel_origin(icon: Rect, size: (f64, f64), m: Rect) -> (f64, f64, bool) {
    let up = icon.y + icon.h / 2.0 > m.y + m.h / 2.0;
    let x = icon.x + icon.w - size.0;
    let y = if up { icon.y - 6.0 - size.1 } else { icon.y + icon.h + 6.0 };
    let clamp = |v: f64, lo: f64, hi: f64| v.min(hi).max(lo);
    (clamp(x, m.x + 8.0, m.x + m.w - 8.0 - size.0), clamp(y, m.y + 8.0, m.y + m.h - 8.0 - size.1), up)
}

/// The open panel: its window and web view exist only while it is shown.
struct PanelWin {
    // Dropped in this order: the web view before the window it lives in.
    view: wry::WebView,
    window: Window,
    icon: Rect,
    monitor: Rect,
    leaving: bool,
    /// Made visible on the page's first size, so it never shows at a guessed height.
    shown: bool,
}

impl PanelWin {
    fn place(&self, height: f64) {
        let height = height.min(self.monitor.h - 16.0);
        let (x, y, _) = panel_origin(self.icon, (PANEL_W, height), self.monitor);
        self.window.set_inner_size(LogicalSize::new(PANEL_W, height));
        self.window.set_outer_position(LogicalPosition::new(x, y));
    }
}

/// Which screen holds `pt`; screens are (area in physical px, scale). macOS gives each screen's
/// physical area at its own scale, so there the point is in points and compared in points.
fn screen_index(screens: &[(Rect, f64)], pt: (f64, f64), in_points: bool) -> Option<usize> {
    screens.iter().position(|(r, s)| {
        let k = if in_points { *s } else { 1.0 };
        pt.0 >= r.x / k && pt.1 >= r.y / k && pt.0 < (r.x + r.w) / k && pt.1 < (r.y + r.h) / k
    })
}

/// The screen holding `pt` (see screen_index), and its area in logical px.
fn monitor_at(target: &EventLoopWindowTarget<Ev>, pt: (f64, f64), in_points: bool) -> Option<(Rect, f64)> {
    let all: Vec<_> = target.available_monitors().collect();
    let screens: Vec<(Rect, f64)> = all
        .iter()
        .map(|m| {
            let (p, s) = (m.position(), m.size());
            (Rect { x: p.x as f64, y: p.y as f64, w: s.width as f64, h: s.height as f64 }, m.scale_factor())
        })
        .collect();
    let m = screen_index(&screens, pt, in_points).map(|i| all[i].clone()).or_else(|| target.primary_monitor())?;
    let scale = m.scale_factor();
    let (p, s) = (m.position().to_logical::<f64>(scale), m.size().to_logical::<f64>(scale));
    Some((Rect { x: p.x, y: p.y, w: s.width, h: s.height }, scale))
}

fn open_panel(target: &EventLoopWindowTarget<Ev>, icon: Rect, monitor: Rect, proxy: EventLoopProxy<Ev>) -> Result<PanelWin, String> {
    let height = 360.0;
    let (x, y, up) = panel_origin(icon, (PANEL_W, height), monitor);
    let b = WindowBuilder::new()
        .with_title("openGym Server")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top(true)
        .with_resizable(false)
        .with_visible(false)
        .with_inner_size(LogicalSize::new(PANEL_W, height))
        .with_position(LogicalPosition::new(x, y));
    #[cfg(target_os = "macos")]
    let b = {
        use tao::platform::macos::WindowBuilderExtMacOS;
        b.with_has_shadow(true)
    };
    #[cfg(windows)]
    let b = {
        use tao::platform::windows::WindowBuilderExtWindows;
        b.with_skip_taskbar(true).with_undecorated_shadow(true)
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let b = {
        use tao::platform::unix::WindowBuilderExtUnix;
        b.with_skip_taskbar(true)
    };
    let window = b.build(target).map_err(|e| e.to_string())?;
    // The system's blur behind the panel; without it (Linux, older Windows) the panel is near-opaque anyway.
    #[cfg(target_os = "macos")]
    let _ = window_vibrancy::apply_vibrancy(&window, window_vibrancy::NSVisualEffectMaterial::Popover, Some(window_vibrancy::NSVisualEffectState::Active), Some(14.0));
    #[cfg(windows)]
    let _ = window_vibrancy::apply_acrylic(&window, Some((0, 0, 0, 0)));
    let from = if up { "bottom" } else { "top" };
    let os = if cfg!(windows) { "windows" } else if cfg!(target_os = "macos") { "mac" } else { "linux" };
    let init = format!("window.addEventListener('DOMContentLoaded', () => window.setup({{os: '{os}', from: '{from}'}}))");
    let view = web_view(&window, PANEL_HTML, true, Some(init), move |m| {
        let _ = proxy.send_event(Ev::Panel(m));
    })?;
    Ok(PanelWin { view, window, icon, monitor, leaving: false, shown: false })
}

/// One of our pages in `window`; its messages go to `to_loop`.
fn web_view(window: &Window, html: &str, transparent: bool, init: Option<String>, to_loop: impl Fn(String) + 'static) -> Result<wry::WebView, String> {
    let builder = wry::WebViewBuilder::new()
        .with_html(html)
        .with_transparent(transparent)
        // Only our own page (WebKit names it about:blank, WebView2 a data: URL): a dropped link
        // must not load another page that could then send the tray actions.
        .with_navigation_handler(|url| url == "about:blank" || url.starts_with("data:"))
        .with_drag_drop_handler(|_| true)
        .with_ipc_handler(move |req| to_loop(req.body().clone()));
    let builder = match init {
        Some(js) => builder.with_initialization_script(js),
        None => builder,
    };
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let view = builder.build(window);
    #[cfg(all(unix, not(target_os = "macos")))]
    let view = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().ok_or("no window box")?)
    };
    view.map_err(|e| e.to_string())
}

/// The settings window: a normal window, so it stays while you type (the panel closes on focus loss).
struct SettingsWin {
    // Dropped in this order: the web view before the window it lives in.
    view: wry::WebView,
    window: Window,
    monitor: Rect,
    /// Made visible on the page's first size, so it never shows empty or at a guessed height.
    shown: bool,
}

/// The settings window's (x, y, height) on screen `m` for a page `content` px tall: centred, never
/// taller than the screen less 80 px (the page scrolls then), at least 40 px from the top.
fn settings_frame(content: f64, m: Rect) -> (f64, f64, f64) {
    let h = content.min(m.h - 80.0).max(200.0);
    (m.x + ((m.w - SETTINGS_W) / 2.0).max(0.0), m.y + ((m.h - h) / 2.0).max(40.0), h)
}

impl SettingsWin {
    fn place(&mut self, content: f64) {
        let (x, y, h) = settings_frame(content, self.monitor);
        self.window.set_inner_size(LogicalSize::new(SETTINGS_W, h));
        // Centred once; later sizes (a message under a field) keep it where it is.
        if !self.shown {
            self.shown = true;
            self.window.set_outer_position(LogicalPosition::new(x, y));
            self.window.set_visible(true);
            self.window.set_focus();
        }
    }
}

fn open_settings(target: &EventLoopWindowTarget<Ev>, monitor: Rect, proxy: &EventLoopProxy<Ev>) -> Result<SettingsWin, String> {
    let (x, y, h) = settings_frame(600.0, monitor);
    let window = WindowBuilder::new()
        .with_title("openGym Server Settings")
        .with_resizable(false)
        .with_visible(false)
        .with_inner_size(LogicalSize::new(SETTINGS_W, h))
        .with_position(LogicalPosition::new(x, y))
        .build(target)
        .map_err(|e| e.to_string())?;
    let to_loop = proxy.clone();
    let view = web_view(&window, SETTINGS_HTML, false, None, move |m| {
        let _ = to_loop.send_event(Ev::Settings(m));
    })?;
    let (id, proxy) = (window.id(), proxy.clone());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        let _ = proxy.send_event(Ev::NoReady(id));
    });
    Ok(SettingsWin { view, window, monitor, shown: false })
}

/// The settings page's render call: what openGym uses now.
fn settings_script(q: &Paths) -> String {
    format!("render({})", settings::form_state(&fs::read_to_string(q.env_file()).unwrap_or_default()))
}

/// Writes the page's changes into .env (checked again, other lines kept). Err says why nothing changed.
fn save_settings(q: &Paths, changes: &str) -> Result<(), String> {
    let file = q.env_file();
    let text = fs::read_to_string(&file).map_err(|e| format!("couldn't read {}: {e}", file.display()))?;
    let text = settings::apply_form(&text, changes)?;
    flows::write_env(q, &text).map_err(|e| format!("couldn't write {}: {e}", file.display()))
}

/// The panel's render call for what the tray last saw.
fn panel_script(seen: Option<&Seen>, busy: Option<&str>) -> String {
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let phone = seen.map_or(PhoneStatus::NoTailscale, |s| s.phone.clone());
    let p = panel::panel_state(seen.map(|s| &s.status), &phone, seen.and_then(|s| s.bad_since), &today, unix_now());
    let extra = serde_json::json!({ "busy": busy });
    format!("render({}, {extra})", serde_json::to_string(&p).expect("panel state is JSON"))
}

/// Downloads and checks the newest release in the background; the next look shows it ready.
fn download_update(p: &Paths, downloading: &Arc<AtomicBool>) {
    downloading.store(true, Ordering::SeqCst);
    let (p, downloading) = (p.clone(), downloading.clone());
    std::thread::spawn(move || {
        let key = update::unhex(update::RELEASE_KEY_HEX).expect("the release key is hex");
        match update::latest() {
            Some(r) => match update::stage(&p, &r, &key) {
                Ok(()) => eprintln!("Update {} downloaded and checked.", r.build),
                Err(e) => eprintln!("{e}"),
            },
            None => eprintln!("Couldn't look up the newest release."),
        }
        downloading.store(false, Ordering::SeqCst);
    });
}

/// Every 30 s (or when poked): status, alerts, hand-over, phone, updates; sent to the event loop.
fn watch(p: Paths, q: Paths, proxy: EventLoopProxy<Ev>, poke: mpsc::Receiver<()>) {
    let ours = read_trim(&p.resources.join("build.txt"));
    let (mut bad_since, mut alerted, mut new_since, mut handover_failed) = (None, false, None, false);
    let (downloading, mut tried_at) = (Arc::new(AtomicBool::new(false)), None);
    loop {
        let now = unix_now();
        let (since, go) = handover(ours.as_deref(), read_trim(&flows::installed_resources(&p).join("build.txt")).as_deref(), new_since, now);
        new_since = since;
        if go && !handover_failed {
            if hand_over(&p) {
                let _ = proxy.send_event(Ev::Quit);
                return;
            }
            handover_failed = true;
            notify("The updated openGym icon didn't start, so this one stays. Its reason is in tray.log.");
        }
        if !downloading.load(Ordering::SeqCst) && update::stale(&p.root, ours.as_deref()) {
            let _ = fs::remove_dir_all(p.root.join("update")); // Windows: a file in use is retried next round
        }
        let status = status::read(&q);
        if !downloading.load(Ordering::SeqCst) && update::should_download(status.update.as_deref(), status.update_ready, tried_at, now) {
            tried_at = Some(now);
            download_update(&p, &downloading);
        }
        let ok = status.state == State::Up;
        let (b, a, fire) = next_alert(bad_since, alerted, ok, now);
        (bad_since, alerted) = (b, a);
        if fire {
            notify(&if ok { "openGym is running again.".to_string() } else { format!("{}.", state_text(status.state)) });
        }
        let phone = tailscale::phone(&q);
        if proxy.send_event(Ev::Seen(Box::new(Seen { status, phone, bad_since }))).is_err() {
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
    let to_loop = std::sync::Mutex::new(proxy.clone());
    TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = to_loop.lock().unwrap().send_event(Ev::Tray(e));
    }));

    let item = |text: &str, enabled: bool| MenuItem::new(text, enabled, None);
    let (status_i, version_i, activity_i) = (item("Checking…", false), item("", false), item("", false));
    let (phone_i, update_i) = (item("Phone access…", true), item("", true));
    let (open_i, settings_i, restart_i, log_i, uninstall_i, quit_i) =
        (item("Open openGym", true), item("Settings…", true), item("Restart server", true), item("Show log", true), item("Uninstall…", true), item("Quit icon", true));
    // Linux trays give no click, only the menu: its first item opens the panel.
    let linux = cfg!(all(unix, not(target_os = "macos")));
    let (panel_i, sep_top, sep) = (item("Open panel…", true), PredefinedMenuItem::separator(), PredefinedMenuItem::separator());
    let menu = Menu::new();
    let mut items: Vec<&dyn IsMenuItem> = if linux { vec![&panel_i, &sep_top] } else { vec![] };
    items.extend([&status_i as &dyn IsMenuItem, &version_i, &activity_i, &phone_i, &sep, &open_i, &settings_i, &restart_i, &log_i, &uninstall_i, &quit_i]);
    menu.append_items(&items).expect("menu");
    let update_at = if linux { 6 } else { 4 };

    let logo = load_logo(&q.server().join("dist").join("icon-180.png"));
    let icon = move |state, update| {
        let rgba = icon_rgba(logo.as_ref().map(|(px, w, h)| (px.as_slice(), *w, *h)), ICON_SIZE, state, update);
        Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE).expect("icon")
    };

    let (poke, poked) = mpsc::channel::<()>();
    let mut poked = Some(poked);
    let mut tray: Option<TrayIcon> = None;
    let (mut shown_state, mut update_shown) = (None, false);
    let mut current: Option<(Flow, String)> = None;
    let mut last: Option<Box<Seen>> = None;
    let mut panel_win: Option<PanelWin> = None;
    let mut settings_win: Option<SettingsWin> = None;
    // A save's restart is running: its end goes to the settings page.
    let mut saving = false;
    // The icon has no menu bar, but a Mac text field only copies and pastes through one (Cmd+C/V),
    // and Cmd+W closes the settings window through it. Set once the app exists (Init).
    #[cfg(target_os = "macos")]
    let app_menu = {
        use tray_icon::menu::Submenu;
        type P = PredefinedMenuItem;
        let window = Submenu::with_items("openGym Server", true, &[&P::close_window(None)]).expect("menu");
        let edit = [P::undo(None), P::redo(None), P::separator(), P::cut(None), P::copy(None), P::paste(None), P::select_all(None)];
        let edit = Submenu::with_items("Edit", true, &edit.iter().map(|i| i as &dyn IsMenuItem).collect::<Vec<_>>()).expect("menu");
        Menu::with_items(&[&window as &dyn IsMenuItem, &edit]).expect("menu")
    };
    // When the panel last closed: the click on the icon that took its focus away must not reopen it.
    let mut closed_at: Option<Instant> = None;
    let mut busy: Option<&'static str> = None;
    let mut panel_failed = false;
    // CI photographs the panel (build.yml): it opens at start and stays open without focus.
    let ci_panel = std::env::var_os("OPENGYM_TRAY_OPEN_PANEL").is_some();

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        let mut action: Option<String> = None;
        match event {
            // macOS: the icon may only be made once the loop runs.
            Event::NewEvents(StartCause::Init) => {
                let b = TrayIconBuilder::new().with_menu(Box::new(menu.clone())).with_menu_on_left_click(false).with_tooltip("openGym Server");
                #[cfg(target_os = "macos")]
                let t = b.with_icon_templated(icon(None, false)).build();
                #[cfg(not(target_os = "macos"))]
                let t = b.with_icon(icon(None, false)).build();
                match t {
                    Ok(t) => tray = Some(t),
                    Err(e) => {
                        notify(&format!("Couldn't show the openGym icon: {e}"));
                        *control_flow = ControlFlow::Exit;
                        return;
                    }
                }
                #[cfg(target_os = "macos")]
                app_menu.init_for_nsapp();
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
                {
                    let (p, q, proxy, poked) = (p.clone(), q.clone(), proxy.clone(), poked.take().expect("started once"));
                    std::thread::spawn(move || watch(p, q, proxy, poked));
                }
                if ci_panel {
                    match show_panel(target, None, &proxy) {
                        Ok(w) => panel_win = Some(w),
                        Err(e) => fail_panel(&mut panel_failed, tray.as_ref(), &e),
                    }
                }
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
                            update_shown = menu.insert(&update_i, update_at).is_ok();
                        }
                    }
                    (None, true) => update_shown = menu.remove(&update_i).is_err(),
                    (None, false) => {}
                }
                let shown = (seen.status.state, seen.status.update_ready);
                if let Some(tray) = tray.as_ref().filter(|_| shown_state != Some(shown)) {
                    shown_state = Some(shown);
                    #[cfg(target_os = "macos")]
                    let _ = tray.set_icon_templated(Some(icon(Some(shown.0), shown.1)));
                    #[cfg(not(target_os = "macos"))]
                    let _ = tray.set_icon(Some(icon(Some(shown.0), shown.1)));
                    let ready = if shown.1 { " · update ready to install" } else { "" };
                    let _ = tray.set_tooltip(Some(format!("openGym Server: {}{ready}", state_text(shown.0))));
                }
                last = Some(seen);
                if let Some(w) = &panel_win {
                    let _ = w.view.evaluate_script(&panel_script(last.as_deref(), busy));
                }
            }
            // After a panel failure the icon's left click opens the menu (fail_panel), so no panel then.
            Event::UserEvent(Ev::Tray(TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, rect, .. })) if !panel_failed => match panel_win.as_mut() {
                Some(w) => leave(w, &proxy),
                None if closed_at.is_some_and(|t| t.elapsed() < Duration::from_millis(400)) => {}
                None => match show_panel(target, Some(rect), &proxy) {
                    Ok(w) => panel_win = Some(w),
                    Err(e) => fail_panel(&mut panel_failed, tray.as_ref(), &e),
                },
            },
            Event::UserEvent(Ev::Panel(m)) => match m.as_str() {
                "ready" => {
                    if let Some(w) = &panel_win {
                        let _ = w.view.evaluate_script(&panel_script(last.as_deref(), busy));
                    }
                }
                "close" => {
                    if panel_win.take().is_some() {
                        closed_at = Some(Instant::now());
                    }
                }
                s if s.starts_with("size:") => {
                    let h = s["size:".len()..].parse::<f64>().ok().filter(|h| h.is_finite() && *h > 0.0);
                    if let (Some(w), Some(h)) = (panel_win.as_mut(), h) {
                        w.place(h);
                        if !w.shown {
                            w.shown = true;
                            w.window.set_visible(true);
                            w.window.set_focus();
                        }
                    }
                }
                _ => action = Some(m.clone()),
            },
            Event::UserEvent(Ev::NoReady(id)) => {
                if panel_win.as_ref().is_some_and(|w| w.window.id() == id && !w.shown) {
                    panel_win = None;
                    fail_panel(&mut panel_failed, tray.as_ref(), "its page didn't load");
                }
                if settings_win.as_ref().is_some_and(|s| s.window.id() == id && !s.shown) {
                    settings_win = None;
                    notify("Couldn't open the settings: the page didn't load.");
                }
            }
            Event::UserEvent(Ev::Settings(m)) => match m.as_str() {
                "ready" => {
                    if let Some(s) = &settings_win {
                        let _ = s.view.evaluate_script(&settings_script(&q));
                    }
                }
                "close" => settings_win = None,
                "admin" => open(&format!("{}/#/admin", settings::address(&fs::read_to_string(q.env_file()).unwrap_or_default()).trim_end_matches('/'))),
                "file" => {
                    if let Err(e) = cmd::open_text(&q.env_file()) {
                        notify(&format!("Couldn't open the settings file: {e}"));
                    }
                }
                s if s.starts_with("size:") => {
                    let h = s["size:".len()..].parse::<f64>().ok().filter(|h| h.is_finite() && *h > 0.0);
                    if let (Some(w), Some(h)) = (settings_win.as_mut(), h) {
                        w.place(h);
                    }
                }
                s if s.starts_with("save:") && !saving => match save_settings(&q, &s["save:".len()..]) {
                    Ok(()) => {
                        saving = true;
                        action = Some("restart".into());
                    }
                    Err(e) => {
                        if let Some(w) = &settings_win {
                            let _ = w.view.evaluate_script(&format!("saved({})", serde_json::json!({ "ok": false, "error": e })));
                        }
                    }
                },
                _ => {}
            },
            Event::WindowEvent { window_id, event: WindowEvent::CloseRequested, .. } => {
                // The page asks first if there are unsaved changes, then says "close".
                if let Some(s) = settings_win.as_ref().filter(|s| s.window.id() == window_id) {
                    let _ = s.view.evaluate_script("requestClose()");
                }
            }
            Event::UserEvent(Ev::PanelGone) => {
                if panel_win.as_ref().is_some_and(|w| w.leaving) {
                    panel_win = None;
                    closed_at = Some(Instant::now());
                }
            }
            Event::WindowEvent { window_id, event: WindowEvent::Focused(false), .. } if !ci_panel => {
                if let Some(w) = panel_win.as_mut().filter(|w| w.window.id() == window_id) {
                    leave(w, &proxy);
                }
            }
            Event::UserEvent(Ev::Done(error)) => {
                busy = None;
                if std::mem::take(&mut saving)
                    && let Some(w) = &settings_win
                {
                    let state = settings::form_state(&fs::read_to_string(q.env_file()).unwrap_or_default());
                    let _ = w.view.evaluate_script(&format!("saved({})", serde_json::json!({ "ok": true, "error": error, "state": state })));
                }
            }
            Event::UserEvent(Ev::Menu(e)) => {
                let named = [(&panel_i, "panel"), (&open_i, "open"), (&settings_i, "settings"), (&phone_i, "phone"), (&update_i, "update"), (&restart_i, "restart"), (&log_i, "log"), (&uninstall_i, "uninstall"), (&quit_i, "quit")];
                action = named.iter().find(|(i, _)| i.id() == &e.id).map(|(_, a)| a.to_string());
            }
            Event::UserEvent(Ev::Quit) => *control_flow = ControlFlow::Exit,
            _ => {}
        }
        // The menu's items and the panel's buttons: the same actions.
        let Some(a) = action else { return };
        match a.as_str() {
            // The menu's "Install update…" opens the panel, where the question is asked.
            "panel" | "update" => match panel_win.as_mut() {
                Some(w) => leave(w, &proxy),
                None => match show_panel(target, None, &proxy) {
                    Ok(w) => panel_win = Some(w),
                    Err(e) => fail_panel(&mut panel_failed, tray.as_ref(), &e),
                },
            },
            "open" => open(&settings::address(&fs::read_to_string(q.env_file()).unwrap_or_default())),
            "phone" => match last.as_ref().map(|s| &s.phone) {
                Some(PhoneStatus::Ready) => {
                    show_flow(&mut current, flows::phone(&q, false), Some(q.env_file()));
                }
                Some(PhoneStatus::On(address)) => open(address),
                _ => open(PHONE_HELP),
            },
            "install" => match update::start_install(&p) {
                // The downloaded copy waits for this icon to quit, installs, then starts the new icon.
                Ok(()) => *control_flow = ControlFlow::Exit,
                Err(e) => {
                    notify(&e);
                    open(update::RELEASES);
                }
            },
            "restart" | "start" => {
                let start = a == "start";
                busy = Some(if start { "Starting…" } else { "Restarting…" });
                if let Some(w) = &panel_win {
                    let _ = w.view.evaluate_script(&panel_script(last.as_deref(), busy));
                }
                let (q, poke, proxy) = (q.clone(), poke.clone(), proxy.clone());
                std::thread::spawn(move || {
                    let error = (if start { autostart::start(&q) } else { autostart::restart(&q) }).err();
                    if let Some(e) = &error {
                        notify(e);
                    }
                    let _ = proxy.send_event(Ev::Done(error));
                    let _ = poke.send(());
                });
            }
            "settings" => {
                if let Some(w) = panel_win.as_mut() {
                    leave(w, &proxy);
                }
                match &settings_win {
                    Some(s) => s.window.set_focus(),
                    None => {
                        // On the panel's screen; from the menu, the main one.
                        let monitor = panel_win.as_ref().map(|w| w.monitor).or_else(|| monitor_at(target, (0.0, 0.0), false).map(|(m, _)| m));
                        match monitor.ok_or_else(|| "no screen found".to_string()).and_then(|m| open_settings(target, m, &proxy)) {
                            Ok(s) => settings_win = Some(s),
                            Err(e) => notify(&format!("Couldn't open the settings: {e}")),
                        }
                    }
                }
            }
            "log" => {
                let log = q.logs.join("api.log");
                open(&if log.exists() { log } else { q.logs.clone() }.to_string_lossy());
            }
            "uninstall" => {
                if let Some(w) = panel_win.as_mut() {
                    leave(w, &proxy);
                }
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
            }
            "quit" => *control_flow = ControlFlow::Exit,
            _ => {}
        }
    });
}

/// Opens the panel at the icon (`None`: Linux, no icon position: the screen's top-right corner).
fn show_panel(target: &EventLoopWindowTarget<Ev>, rect: Option<tray_icon::Rect>, proxy: &EventLoopProxy<Ev>) -> Result<PanelWin, String> {
    let icon_px = rect.map_or((0.0, 0.0), |r| (r.position.x, r.position.y));
    // macOS gives the icon in its own screen's pixels, which can't say which screen it is on;
    // the mouse (it just clicked the icon) can, in points.
    #[cfg(target_os = "macos")]
    let (pt, in_points) = match (rect, target.cursor_position(), target.primary_monitor()) {
        (Some(_), Ok(c), Some(m)) => ((c.x / m.scale_factor(), c.y / m.scale_factor()), true),
        _ => (icon_px, false),
    };
    #[cfg(not(target_os = "macos"))]
    let (pt, in_points) = (icon_px, false);
    let (monitor, scale) = monitor_at(target, pt, in_points).ok_or("no screen found")?;
    let icon = rect.map_or(Rect { x: monitor.x + monitor.w - 8.0, y: monitor.y + 30.0, w: 0.0, h: 0.0 }, |r| Rect {
        x: r.position.x / scale,
        y: r.position.y / scale,
        w: r.size.width as f64 / scale,
        h: r.size.height as f64 / scale,
    });
    let w = open_panel(target, icon, monitor, proxy.clone())?;
    let (id, proxy) = (w.window.id(), proxy.clone());
    // Long enough for a first WebView2 start on a slow computer.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        let _ = proxy.send_event(Ev::NoReady(id));
    });
    Ok(w)
}

/// The panel can't show (no web view, or its page didn't load): say so once, and from then on
/// the icon's left click opens the menu.
fn fail_panel(failed: &mut bool, tray: Option<&TrayIcon>, why: &str) {
    if !*failed {
        *failed = true;
        eprintln!("panel: {why}");
        notify(&format!("Couldn't show the panel: {why}. Click the icon for its menu."));
    }
    if let Some(t) = tray {
        t.set_show_menu_on_left_click(true);
    }
}

/// Fades the panel out; the page says "close" when done, and PanelGone is the backstop.
fn leave(w: &mut PanelWin, proxy: &EventLoopProxy<Ev>) {
    if w.leaving {
        return;
    }
    w.leaving = true;
    let _ = w.view.evaluate_script("leave()");
    let proxy = proxy.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        let _ = proxy.send_event(Ev::PanelGone);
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
            update_ready: false,
            flow_problem: None,
            problem: None,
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
                version: format!("Version {} · openGym 1.4.5 · Unofficial server", env!("CARGO_PKG_VERSION")),
                activity: "Last sync 5 minutes ago · Last backup today".into(),
                phone: "Turn on phone access…".into(),
                update: None,
            }
        );
        let mut s = status(State::Partial);
        (s.last_sync, s.last_backup, s.update) = (None, Some("2026-11-20".into()), Some("1.4.6-15".into()));
        let t = menu_texts(&s, &PhoneStatus::On("https://h.tail.ts.net".into()), "2026-11-29", now);
        assert_eq!(t.status, "◐ openGym is partly running");
        assert_eq!(t.activity, "No sync yet · Last backup 2026-11-20");
        assert_eq!(t.phone, "Phone: h.tail.ts.net");
        assert_eq!(t.update, None, "not downloaded yet");
        s.update_ready = true;
        assert_eq!(menu_texts(&s, &PhoneStatus::Ready, "2026-11-29", now).update.as_deref(), Some("Install update 1.4.6…"));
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
        let img = icon_rgba(Some((&src, 20, 20)), 32, Some(State::Up), false);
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
        let img = icon_rgba(Some((&src, 20, 20)), 32, Some(State::Down), false);
        assert_eq!(at(&img, 32, 25, 25)[3], 0);
        let ring = at(&img, 32, 25, 20);
        assert_eq!(ring[3], 255);
        assert!(ring[0] > 200 && ring[1] < 100, "red ring: {ring:?}");
        // Partial: the left half filled, the right half empty.
        let img = icon_rgba(Some((&src, 20, 20)), 32, Some(State::Partial), false);
        assert_eq!(at(&img, 32, 23, 25)[3], 255);
        assert_eq!(at(&img, 32, 28, 25)[3], 0);
        // No logo file: just the mark; still checking: just the dumbbell.
        let img = icon_rgba(None, 64, Some(State::Up), false);
        assert_eq!(at(&img, 64, 4, 32)[3], 0);
        assert_eq!(at(&img, 64, 51, 51)[3], 255);
        let img = icon_rgba(Some((&src, 20, 20)), 32, None, false);
        assert_eq!(at(&img, 32, 24, 9), [160, 230, 60, 255]);
        assert_eq!(at(&img, 32, 6, 29)[3], 0);
        // An update ready: a blue up arrow bottom left (head and shaft), the status mark kept.
        let img = icon_rgba(Some((&src, 20, 20)), 32, Some(State::Up), true);
        assert_eq!(at(&img, 32, 6, 22), [10, 132, 255, 255]);
        assert_eq!(at(&img, 32, 6, 29), [10, 132, 255, 255]);
        assert_eq!(at(&img, 32, 1, 29)[3], 0, "beside the shaft: empty");
        assert_eq!(at(&img, 32, 25, 25)[3], 255);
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

    fn r(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn panel_origin_below_top_icon() {
        // macOS menu bar: under the icon, right edges lined up, 6 px gap.
        assert_eq!(panel_origin(r(1300.0, 0.0, 30.0, 24.0), (320.0, 400.0), r(0.0, 0.0, 1512.0, 982.0)), (1010.0, 30.0, false));
    }

    #[test]
    fn panel_origin_above_bottom_icon() {
        // Windows taskbar at the bottom: above the icon.
        assert_eq!(panel_origin(r(1700.0, 1040.0, 24.0, 40.0), (320.0, 400.0), r(0.0, 0.0, 1920.0, 1080.0)), (1404.0, 634.0, true));
    }

    #[test]
    fn panel_origin_clamped_at_right_edge() {
        assert_eq!(panel_origin(r(1500.0, 0.0, 24.0, 24.0), (320.0, 400.0), r(0.0, 0.0, 1512.0, 982.0)), (1184.0, 30.0, false));
    }

    #[test]
    fn panel_origin_on_second_monitor() {
        // An icon at the left of a second screen: the panel stays on that screen.
        assert_eq!(panel_origin(r(1925.0, 2.0, 24.0, 24.0), (320.0, 400.0), r(1920.0, 0.0, 1920.0, 1080.0)), (1928.0, 32.0, false));
        // A screen above the main one (negative y).
        assert_eq!(panel_origin(r(600.0, -1080.0, 24.0, 24.0), (320.0, 400.0), r(0.0, -1080.0, 1920.0, 1080.0)), (304.0, -1050.0, false));
    }

    #[test]
    fn settings_window_centred_and_kept_on_screen() {
        // A 1512×982 MacBook screen: a 640 px page fits, centred.
        assert_eq!(settings_frame(640.0, r(0.0, 0.0, 1512.0, 982.0)), (516.0, 171.0, 640.0));
        // A short screen: capped 80 px under its height (the page scrolls), 40 px from the top.
        assert_eq!(settings_frame(900.0, r(0.0, 0.0, 1280.0, 720.0)), (400.0, 40.0, 640.0));
        // A second screen to the right.
        assert_eq!(settings_frame(640.0, r(1512.0, 0.0, 1920.0, 1080.0)), (2232.0, 220.0, 640.0));
    }

    #[test]
    fn screen_found_on_a_mac_with_mixed_scales() {
        // A 2× MacBook (1512×982 pt) and a 1× screen right of it, as tao gives them on macOS:
        // each screen's points times its own scale. The mouse at 2900 pt is on the second one.
        let mac = [(r(0.0, 0.0, 3024.0, 1964.0), 2.0), (r(1512.0, 0.0, 1920.0, 1080.0), 1.0)];
        assert_eq!(screen_index(&mac, (2900.0, 10.0), true), Some(1));
        assert_eq!(screen_index(&mac, (700.0, 10.0), true), Some(0));
        // Windows: one physical space; a 150 % screen then a 100 % one.
        let win = [(r(0.0, 0.0, 2880.0, 1800.0), 1.5), (r(2880.0, 0.0, 1920.0, 1080.0), 1.0)];
        assert_eq!(screen_index(&win, (3000.0, 1070.0), false), Some(1));
        assert_eq!(screen_index(&win, (5000.0, 10.0), false), None);
    }
}
