//! The tray / menu bar icon: pixel art per system and size, drawn by build/tray-icons.py into
//! assets/tray/<set>-<px>.png. Each file is a strip of 8 icons side by side, in `combo` order.

use crate::status::State;

/// Where an icon sits in its strip: checking, running, partly, stopped, then the same four with
/// an update ready.
pub fn combo(state: Option<State>, update: bool) -> usize {
    let i = match state {
        None => 0,
        Some(State::Up) => 1,
        Some(State::Partial) => 2,
        Some(State::Down) => 3,
    };
    i + 4 * usize::from(update)
}

macro_rules! strips {
    ($($set:literal $px:literal),*) => {
        fn strip(set: &str, px: u32) -> Option<&'static [u8]> {
            match (set, px) {
                $(($set, $px) => Some(include_bytes!(concat!("../assets/tray/", $set, "-", $px, ".png")))),*,
                _ => None,
            }
        }
    };
}
// All 17 ship everywhere (about 9 KB): each system picks its own at run time.
strips!("macos" 44, "windows-light" 16, "windows-light" 18, "windows-light" 20, "windows-light" 24, "windows-light" 28, "windows-light" 32,
    "windows-dark" 16, "windows-dark" 18, "windows-dark" 20, "windows-dark" 24, "windows-dark" 28, "windows-dark" 32,
    "linux-light" 32, "linux-light" 44, "linux-dark" 32, "linux-dark" 44);

/// One icon as RGBA, `px` × `px`. None for a set or size that isn't shipped.
pub fn icon(set: &str, px: u32, state: Option<State>, update: bool) -> Option<Vec<u8>> {
    let mut r = png::Decoder::new(std::io::Cursor::new(strip(set, px)?)).read_info().ok()?;
    let mut buf = vec![0; r.output_buffer_size()?];
    let info = r.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight || (info.width, info.height) != (px * 8, px) {
        return None;
    }
    let (n, at) = (px as usize, combo(state, update) * px as usize);
    Some((0..n).flat_map(|y| &buf[(y * n * 8 + at) * 4..(y * n * 8 + at + n) * 4]).copied().collect())
}

/// Windows: which shipped size to use for its small-icon size, and how many times to blow it up.
pub fn windows_size(small: u32) -> (u32, u32) {
    // Windows' scales (100-500 %) give these sizes, each a shipped one times 1, 2 or 4; anything
    // else gets the next one up, which Windows shrinks.
    const FITS: [(u32, u32, u32); 12] =
        [(16, 16, 1), (20, 20, 1), (24, 24, 1), (28, 28, 1), (32, 32, 1), (36, 18, 2), (40, 20, 2), (48, 24, 2), (56, 28, 2), (64, 32, 2), (72, 18, 4), (80, 20, 4)];
    FITS.into_iter().find(|&(s, _, _)| s >= small).map_or((20, 4), |(_, px, times)| (px, times))
}

/// Nearest-neighbour 2x: pixel art stays sharp.
pub fn double(rgba: &[u8], px: u32) -> Vec<u8> {
    let row = |y: usize| rgba[y * px as usize * 4..(y + 1) * px as usize * 4].chunks(4).flat_map(|p| [p, p]).flatten().copied();
    (0..px as usize).flat_map(|y| row(y).chain(row(y))).collect()
}

/// High contrast: dimmed pixels drawn at full ink (the art has only clear, dim and full pixels).
pub fn full_ink(rgba: &mut [u8]) {
    rgba.chunks_mut(4).filter(|p| p[3] > 0).for_each(|p| p[3] = 255);
}

/// KDE: whether the colour scheme in kdeglobals is dark, from its window background.
pub fn kde_dark(kdeglobals: &str) -> Option<bool> {
    let rgb = ini_value(kdeglobals, "Colors:Window", "BackgroundNormal")?;
    let c: Vec<f64> = rgb.split(',').map(|v| v.trim().parse()).collect::<Result<_, _>>().ok()?;
    let [r, g, b] = c[..] else { return None };
    Some(0.299 * r + 0.587 * g + 0.114 * b < 128.0)
}

/// GNOME: whether the top bar is light (from gnome-shell's and Yaru's own styles). High contrast:
/// dark. Classic: light (it forces the light style). Ubuntu: dark (Yaru keeps it dark). GNOME 45+:
/// light with the light style (portal color-scheme 2). Other desktops: dark, their default.
pub fn gnome_bar_light(desktop: &str, shell: Option<u32>, scheme: Option<u32>, high: bool) -> bool {
    let d = desktop.to_uppercase();
    let parts: Vec<&str> = d.split(':').collect();
    if high {
        false
    } else if parts.contains(&"GNOME-CLASSIC") {
        true
    } else {
        !parts.contains(&"UBUNTU") && parts.contains(&"GNOME") && shell.is_some_and(|v| v >= 45) && scheme == Some(2)
    }
}

/// "46.2" → 46.
pub fn shell_major(version: &str) -> Option<u32> {
    version.split('.').next()?.trim().parse().ok()
}

/// KDE: whether the panel is dark, from its settings files, most important first (the user's,
/// then kdedefaults, then the system's), else the portal's answer, else Plasma's default: light.
pub fn kde_panel_dark(plasmarcs: &[String], kdeglobals: &[String], scheme: Option<u32>) -> bool {
    // The first layer that names a setting decides it ("default" there follows the colours).
    let style = plasmarcs.iter().find(|t| ini_value(t, "Theme", "name").is_some()).and_then(|t| plasma_style_dark(t));
    let colours = || kdeglobals.iter().find(|t| ini_value(t, "Colors:Window", "BackgroundNormal").is_some()).and_then(|t| kde_dark(t));
    let portal = || match scheme {
        Some(1) => Some(true),
        Some(2) => Some(false),
        _ => None,
    };
    style.or_else(colours).or_else(portal).unwrap_or(false)
}

/// KDE: whether the Plasma style (the panel) is dark; None when it follows the colour scheme.
pub fn plasma_style_dark(plasmarc: &str) -> Option<bool> {
    match ini_value(plasmarc, "Theme", "name")? {
        "breeze-dark" => Some(true),
        "breeze-light" => Some(false),
        _ => None,
    }
}

/// `key`'s value in `[section]` of a KDE settings file.
fn ini_value<'a>(text: &'a str, section: &str, key: &str) -> Option<&'a str> {
    let head = format!("[{section}]");
    let lines = text.lines().skip_while(|l| l.trim() != head).skip(1);
    lines.take_while(|l| !l.trim_start().starts_with('[')).find_map(|l| l.strip_prefix(key)?.trim_start().strip_prefix('=')).map(str::trim)
}

/// What the Linux settings portal answered for a u32 key, under its variant wrappers.
#[cfg(target_os = "linux")]
pub fn portal_u32(v: &gio::glib::Variant) -> Option<u32> {
    innermost(v)
}

/// A D-Bus answer's value under its wrappers: (v), (v) holding v, and so on.
#[cfg(target_os = "linux")]
fn innermost<T: gio::prelude::FromVariant>(v: &gio::glib::Variant) -> Option<T> {
    let mut v = v.clone();
    // A few layers at most; 8 is plenty.
    for _ in 0..8 {
        if let Some(x) = v.get::<T>() {
            return Some(x);
        }
        v = v.as_variant().or_else(|| (v.is_container() && v.n_children() > 0).then(|| v.child_value(0)))?;
    }
    v.get::<T>()
}

/// GNOME Shell's major version, from the shell itself. None: not GNOME, or no answer.
#[cfg(target_os = "linux")]
pub fn gnome_shell_major() -> Option<u32> {
    use gio::prelude::*;
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).ok()?;
    let args = ("org.gnome.Shell", "ShellVersion").to_variant();
    let v = bus
        .call_sync(Some("org.gnome.Shell"), "/org/gnome/Shell", "org.freedesktop.DBus.Properties", "Get", Some(&args), None, gio::DBusCallFlags::NONE, 500, gio::Cancellable::NONE)
        .ok()?;
    shell_major(&innermost::<String>(&v)?)
}

/// The Linux desktop's style and contrast from the settings portal (GNOME, KDE and others):
/// color-scheme 0 none / 1 dark / 2 light, contrast 0 normal / 1 high. None: not answered.
/// The style describes apps; whether it reaches the panel is `gnome_bar_light`'s call.
#[cfg(target_os = "linux")]
pub fn portal_appearance() -> (Option<u32>, Option<u32>) {
    use gio::prelude::*;
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return (None, None);
    };
    let read = |key: &str| {
        // ReadOne is the current call; portals before 2023 only have Read.
        ["ReadOne", "Read"].into_iter().find_map(|method| {
            let args = ("org.freedesktop.appearance", key).to_variant();
            let flags = gio::DBusCallFlags::NONE;
            bus.call_sync(Some("org.freedesktop.portal.Desktop"), "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Settings", method, Some(&args), None, flags, 500, gio::Cancellable::NONE).ok()
        })
    };
    (read("color-scheme").and_then(|v| portal_u32(&v)), read("contrast").and_then(|v| portal_u32(&v)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIPPED: [(&str, u32); 17] = [
        ("macos", 44),
        ("windows-light", 16), ("windows-light", 18), ("windows-light", 20), ("windows-light", 24), ("windows-light", 28), ("windows-light", 32),
        ("windows-dark", 16), ("windows-dark", 18), ("windows-dark", 20), ("windows-dark", 24), ("windows-dark", 28), ("windows-dark", 32),
        ("linux-light", 32), ("linux-light", 44), ("linux-dark", 32), ("linux-dark", 44),
    ];
    const ALL: [Option<State>; 4] = [None, Some(State::Up), Some(State::Partial), Some(State::Down)];

    fn opaque(img: &[u8]) -> impl Iterator<Item = &[u8]> {
        img.chunks(4).filter(|p| p[3] > 0)
    }

    #[test]
    fn strip_order() {
        let got: Vec<usize> = [false, true].into_iter().flat_map(|u| ALL.map(|s| combo(s, u))).collect();
        assert_eq!(got, [0, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn every_shipped_icon_loads() {
        for (set, px) in SHIPPED {
            let mut seen = Vec::new();
            for u in [false, true] {
                for s in ALL {
                    let img = icon(set, px, s, u).unwrap_or_else(|| panic!("{set}-{px} {s:?} {u}"));
                    assert_eq!(img.len(), (px * px * 4) as usize);
                    assert!(opaque(&img).count() > 0, "{set}-{px} {s:?} {u} is empty");
                    seen.push(img);
                }
            }
            // Each state looks different, except where a badge leaves no room for the update dot.
            let distinct: std::collections::HashSet<_> = seen.iter().collect();
            assert_eq!(distinct.len(), if set == "macos" { 8 } else { 6 }, "{set}-{px}");
        }
        assert!(icon("windows-light", 17, Some(State::Up), false).is_none());
        assert!(icon("beos", 16, Some(State::Up), false).is_none());
    }

    #[test]
    fn running_is_plain_ink_and_problems_have_colour() {
        let ink = |img: &[u8]| opaque(img).all(|p| p[..3] == [0x1B, 0x1B, 0x1B]);
        assert!(ink(&icon("windows-light", 16, Some(State::Up), false).unwrap()));
        assert!(!ink(&icon("windows-light", 16, Some(State::Down), false).unwrap()));
        assert!(!ink(&icon("windows-light", 16, Some(State::Up), true).unwrap()), "the update dot is blue");
        // The Mac icon is a template: black, the shape in the alpha only.
        for s in ALL {
            assert!(opaque(&icon("macos", 44, s, true).unwrap()).all(|p| p[..3] == [0, 0, 0]));
        }
    }

    #[test]
    fn windows_sizes() {
        // Every Windows scale, 100 % to 500 %: a shipped size, or one blown up 2 or 4 times.
        let scales = [16, 20, 24, 28, 32, 36, 40, 48, 56, 64, 72, 80];
        let got: Vec<_> = scales.map(windows_size).into();
        assert_eq!(got, [(16, 1), (20, 1), (24, 1), (28, 1), (32, 1), (18, 2), (20, 2), (24, 2), (28, 2), (32, 2), (18, 4), (20, 4)]);
        for (s, (px, times)) in scales.into_iter().zip(got) {
            assert_eq!(px * times, s, "{s} px is exact");
            assert!(icon("windows-light", px, Some(State::Up), false).is_some(), "{px} px ships");
        }
        assert_eq!(windows_size(30), (32, 1), "anything else: the next size up");
        assert_eq!(windows_size(200), (20, 4));
    }

    #[test]
    fn gnome_top_bar() {
        let light = |d: &str, v: u32, scheme: u32, high: bool| gnome_bar_light(d, Some(v), Some(scheme), high);
        // GNOME 45+ turns its top bar light with the light style (portal color-scheme 2).
        assert!(light("GNOME", 45, 2, false));
        assert!(light("GNOME", 48, 2, false));
        assert!(!light("GNOME", 48, 0, false), "default style: dark bar");
        assert!(!light("GNOME", 48, 1, false));
        assert!(!light("GNOME", 44, 2, false), "before 45 the bar stays dark");
        assert!(!gnome_bar_light("GNOME", None, Some(2), false), "unknown version: dark");
        // Ubuntu's Yaru keeps the bar dark in the light style too.
        assert!(!light("ubuntu:GNOME", 48, 2, false));
        // Classic forces the light style; its bar is light whatever the user's style.
        assert!(light("GNOME-Classic:GNOME", 42, 0, false));
        assert!(light("GNOME-Classic:GNOME", 48, 1, false));
        // High contrast loads the shell's high-contrast style first, whose bar is dark, Classic too.
        assert!(!light("GNOME", 48, 2, true));
        assert!(!light("GNOME-Classic:GNOME", 48, 0, true));
        // Other desktops: their panels are dark by default and the portal speaks for apps only.
        assert!(!light("XFCE", 48, 2, false));
        assert_eq!(shell_major("46.2"), Some(46));
        assert_eq!(shell_major("49.beta"), Some(49));
        assert_eq!(shell_major("x"), None);
    }

    #[test]
    fn kde_layers() {
        let dark_style = "[Theme]\nname=breeze-dark\n".to_string();
        let light_colours = "[Colors:Window]\nBackgroundNormal=239,240,241\n".to_string();
        let dark_colours = "[Colors:Window]\nBackgroundNormal=32,35,38\n".to_string();
        // A distro default (kdedefaults or /etc/xdg) counts when the user's file doesn't say.
        assert!(kde_panel_dark(&["[General]\n".into(), dark_style.clone()], &[], None));
        assert!(kde_panel_dark(&[], &[String::new(), dark_colours.clone()], None));
        // The first layer that names it wins: the user's "default" follows the colours, not /etc/xdg's dark.
        assert!(!kde_panel_dark(&["[Theme]\nname=default\n".into(), dark_style.clone()], std::slice::from_ref(&light_colours), None));
        assert!(!kde_panel_dark(&[], &[light_colours, dark_colours], None));
        // Nothing written anywhere: the portal's answer, else Plasma's default (light).
        assert!(kde_panel_dark(&[], &[], Some(1)));
        assert!(!kde_panel_dark(&[], &[], Some(2)));
        assert!(!kde_panel_dark(&[], &[], None));
    }

    #[test]
    fn double_and_full_ink() {
        let px = [1, 2, 3, 4, 5, 6, 7, 128, 9, 9, 9, 0, 0, 0, 0, 255];
        let d = double(&px, 2);
        assert_eq!(d.len(), 4 * 4 * 4);
        assert_eq!(&d[..16], &[1, 2, 3, 4, 1, 2, 3, 4, 5, 6, 7, 128, 5, 6, 7, 128]);
        assert_eq!(&d[16..32], &d[..16], "each row twice");
        let mut img = px;
        full_ink(&mut img);
        assert_eq!(img.map(|v| v), [1, 2, 3, 255, 5, 6, 7, 255, 9, 9, 9, 0, 0, 0, 0, 255]);
    }

    #[test]
    fn kde_panel_style() {
        // Breeze Twilight: light apps (kdeglobals) but a dark panel (the Plasma style).
        assert_eq!(plasma_style_dark("[Theme]\nname=breeze-dark\n"), Some(true));
        assert_eq!(plasma_style_dark("[Other]\nx=1\n\n[Theme]\nname=breeze-light\n"), Some(false));
        // "default" (Breeze) follows the colour scheme; so does a style we don't know.
        assert_eq!(plasma_style_dark("[Theme]\nname=default\n"), None);
        assert_eq!(plasma_style_dark("[Theme]\nname=some-third-party\n"), None);
        assert_eq!(plasma_style_dark(""), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn portal_answers_unwrapped() {
        use gio::glib::Variant;
        use gio::prelude::*;
        let v = |n: u32| Variant::from_variant(&n.to_variant());
        assert_eq!(portal_u32(&(v(2),).to_variant()), Some(2), "ReadOne: (v)");
        assert_eq!(portal_u32(&(Variant::from_variant(&v(1)),).to_variant()), Some(1), "Read: (v) holding v");
        assert_eq!(portal_u32(&("dark",).to_variant()), None);
        assert_eq!(innermost::<String>(&(Variant::from_variant(&"48.2".to_variant()),).to_variant()).as_deref(), Some("48.2"));
    }

    #[test]
    fn kde_colour_scheme() {
        let dark = "[General]\nColorScheme=BreezeDark\n\n[Colors:View]\nBackgroundNormal=20,22,24\n[Colors:Window]\nBackgroundNormal=32,35,38\nForegroundNormal=252,252,252\n";
        assert_eq!(kde_dark(dark), Some(true));
        assert_eq!(kde_dark("[Colors:Window]\nBackgroundNormal=239,240,241\n"), Some(false));
        assert_eq!(kde_dark("[Colors:View]\nBackgroundNormal=20,22,24\n"), None);
        assert_eq!(kde_dark("[Colors:Window]\nBackgroundNormal=oops\n"), None);
    }
}
