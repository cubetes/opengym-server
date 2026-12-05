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
// All 13 ship everywhere (about 7 KB): each system picks its own at run time.
strips!("macos" 44, "windows-light" 16, "windows-light" 20, "windows-light" 24, "windows-light" 32,
    "windows-dark" 16, "windows-dark" 20, "windows-dark" 24, "windows-dark" 32,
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
    // The next size up that we have (Windows shrinks it); 40/48/64 are 20/24/32 doubled.
    match [16, 20, 24, 32, 40, 48, 64].into_iter().find(|&p| p >= small).unwrap_or(64) {
        p @ (40 | 48 | 64) => (p / 2, 2),
        p => (p, 1),
    }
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
    let section = kdeglobals.split("\n[").find(|s| s.trim_start_matches('[').starts_with("Colors:Window]"))?;
    let rgb = section.lines().find_map(|l| l.strip_prefix("BackgroundNormal="))?;
    let c: Vec<f64> = rgb.trim().split(',').map(|v| v.trim().parse()).collect::<Result<_, _>>().ok()?;
    let [r, g, b] = c[..] else { return None };
    Some(0.299 * r + 0.587 * g + 0.114 * b < 128.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIPPED: [(&str, u32); 13] = [
        ("macos", 44),
        ("windows-light", 16), ("windows-light", 20), ("windows-light", 24), ("windows-light", 32),
        ("windows-dark", 16), ("windows-dark", 20), ("windows-dark", 24), ("windows-dark", 32),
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
        assert!(icon("windows-light", 18, Some(State::Up), false).is_none());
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
        let got: Vec<_> = [16, 20, 24, 28, 32, 36, 40, 48, 64, 80].map(windows_size).into();
        assert_eq!(got, [(16, 1), (20, 1), (24, 1), (32, 1), (32, 1), (20, 2), (20, 2), (24, 2), (32, 2), (32, 2)]);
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
    fn kde_colour_scheme() {
        let dark = "[General]\nColorScheme=BreezeDark\n\n[Colors:View]\nBackgroundNormal=20,22,24\n[Colors:Window]\nBackgroundNormal=32,35,38\nForegroundNormal=252,252,252\n";
        assert_eq!(kde_dark(dark), Some(true));
        assert_eq!(kde_dark("[Colors:Window]\nBackgroundNormal=239,240,241\n"), Some(false));
        assert_eq!(kde_dark("[Colors:View]\nBackgroundNormal=20,22,24\n"), None);
        assert_eq!(kde_dark("[Colors:Window]\nBackgroundNormal=oops\n"), None);
    }
}
