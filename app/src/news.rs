// "What's new" after an update: the CHANGELOG.md sections the user hasn't seen yet.
use serde::Serialize;
use std::{fs, io, path::Path};

pub const CHANGELOG: &str = include_str!("../../CHANGELOG.md");
/// In the data folder: the app version whose news the user last saw (or closed).
const SEEN: &str = ".news-seen";

#[derive(Serialize, Debug, PartialEq, Clone)]
pub struct News {
    pub version: String,
    /// "New: …", "Fixed: …" or "Better: …".
    pub lines: Vec<String>,
}

/// A version as numbers, so 2.0.10 sorts after 2.0.9; anything but x.y.z is None.
fn ver(s: &str) -> Option<(u32, u32, u32)> {
    let mut p = s.trim().split('.').map(|n| n.parse().ok());
    let v = (p.next()??, p.next()??, p.next()??);
    p.next().is_none().then_some(v)
}

/// Every "## " heading with its "- " lines, newest first as the file is.
fn sections(log: &str) -> Vec<(&str, Vec<String>)> {
    let mut out: Vec<(&str, Vec<String>)> = vec![];
    for l in log.lines().map(str::trim_end) {
        if let Some(h) = l.strip_prefix("## ") {
            out.push((h.trim(), vec![]));
        } else if let (Some(item), Some(last)) = (l.strip_prefix("- "), out.last_mut()) {
            last.1.push(item.trim().to_string());
        }
    }
    out
}

pub fn section(log: &str, version: &str) -> Option<Vec<String>> {
    sections(log).into_iter().find(|(h, _)| *h == version).map(|(_, l)| l).filter(|l| !l.is_empty())
}

/// `asked`: the user pressed What's new, so the current section shows even when already seen.
pub fn to_show(log: &str, seen: Option<&str>, current: &str, asked: bool) -> Vec<News> {
    let Some(now) = ver(current) else { return vec![] };
    let current_only = || section(log, current).map(|lines| vec![News { version: current.into(), lines }]).unwrap_or_default();
    match seen.and_then(ver) {
        // No marker on an update (or a broken one): this version's news only.
        None => current_only(),
        Some(s) if s >= now => if asked { current_only() } else { vec![] },
        // shortcut: at most 3 sections so the panel fits the screen; a "see all" link if users skip more.
        Some(s) => sections(log)
            .into_iter()
            .filter(|(h, l)| !l.is_empty() && ver(h).is_some_and(|v| v > s && v <= now))
            .take(3)
            .map(|(h, lines)| News { version: h.into(), lines })
            .collect(),
    }
}

pub fn seen(root: &Path) -> Option<String> {
    fs::read_to_string(root.join(SEEN)).ok().map(|s| s.trim().to_string())
}

pub fn mark_seen(root: &Path, version: &str) -> io::Result<()> {
    fs::write(root.join(SEEN), format!("{version}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "# Changelog\n\nIntro.\n\n## 2.0.3\n- New: d\n\n## 2.0.2\n- Fixed: c\n\n## 2.0.1\n- New: a\n- Fixed: b\n\n## 1.4.6 (build 26)\n- Better: old\n";

    fn versions(n: &[News]) -> Vec<&str> {
        n.iter().map(|n| n.version.as_str()).collect()
    }

    #[test]
    fn section_is_exact() {
        assert_eq!(section(LOG, "2.0.1"), Some(vec!["New: a".to_string(), "Fixed: b".into()]));
        assert_eq!(section(LOG, "2.0.10"), None);
        assert_eq!(section(LOG, "1.4.6"), None);
        assert_eq!(section("## 2.0.1\r\n- New: a\r\n", "2.0.1"), Some(vec!["New: a".to_string()]));
    }

    #[test]
    fn first_update_shows_current_only() {
        assert_eq!(versions(&to_show(LOG, None, "2.0.3", false)), ["2.0.3"]);
    }

    #[test]
    fn skipped_versions_newest_first() {
        assert_eq!(versions(&to_show(LOG, Some("2.0.0"), "2.0.3", false)), ["2.0.3", "2.0.2", "2.0.1"]);
        assert_eq!(versions(&to_show(LOG, Some("2.0.1"), "2.0.2", false)), ["2.0.2"], "nothing newer than the app");
    }

    #[test]
    fn seen_current_shows_nothing() {
        assert!(to_show(LOG, Some("2.0.3"), "2.0.3", false).is_empty());
    }

    #[test]
    fn asked_shows_current_again() {
        assert_eq!(to_show(LOG, Some("2.0.3"), "2.0.3", true), [News { version: "2.0.3".into(), lines: vec!["New: d".into()] }]);
    }

    #[test]
    fn newer_marker_shows_nothing() {
        assert!(to_show(LOG, Some("2.1.0"), "2.0.3", false).is_empty());
    }

    #[test]
    fn junk_marker_is_missing() {
        assert_eq!(versions(&to_show(LOG, Some("abc"), "2.0.3", false)), ["2.0.3"]);
        assert_eq!(versions(&to_show(LOG, Some(""), "2.0.3", false)), ["2.0.3"]);
    }

    #[test]
    fn at_most_three_sections() {
        let log = "## 2.0.5\n- New: e\n## 2.0.4\n- New: d\n## 2.0.3\n- New: c\n## 2.0.2\n- New: b\n## 2.0.1\n- New: a\n";
        assert_eq!(versions(&to_show(log, Some("1.9.0"), "2.0.5", false)), ["2.0.5", "2.0.4", "2.0.3"]);
    }

    #[test]
    fn missing_section_shows_nothing() {
        assert!(to_show(LOG, None, "2.0.9", false).is_empty());
        assert!(to_show(LOG, Some("2.0.9"), "2.0.9", true).is_empty());
    }

    #[test]
    fn marker_round_trip() {
        let d = std::env::temp_dir().join(format!("ogs-news-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        assert_eq!(seen(&d), None);
        mark_seen(&d, "2.0.1").unwrap();
        assert_eq!(seen(&d).as_deref(), Some("2.0.1"));
        fs::write(d.join(SEEN), "2.0.2\r\n").unwrap();
        assert_eq!(seen(&d).as_deref(), Some("2.0.2"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn changelog_has_this_version() {
        let v = env!("CARGO_PKG_VERSION");
        assert!(section(CHANGELOG, v).is_some_and(|l| !l.is_empty()), "CHANGELOG.md needs a '## {v}' section");
    }
}
