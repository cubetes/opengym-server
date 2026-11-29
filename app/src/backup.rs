// One copy of the data folder per day, named YYYY-MM-DD; the newest 14 are kept.
use crate::paths::Paths;
use chrono::NaiveDate;
use std::fs;
use std::io;
use std::path::Path;

const KEEP: usize = 14;

// A half-done copy is named "<day>.partial", so it never counts.
fn is_day(name: &str) -> bool {
    name.len() == 10 && name.starts_with(|c: char| c.is_ascii_digit())
}

fn names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default()
}

/// Day names sort as dates: all but the newest 14.
pub fn to_prune(names: &[String]) -> Vec<String> {
    let mut days: Vec<String> = names.iter().filter(|n| is_day(n)).cloned().collect();
    days.sort();
    days.truncate(days.len().saturating_sub(KEEP));
    days
}

pub fn last_backup(p: &Paths) -> Option<String> {
    names(&p.backups).into_iter().filter(|n| is_day(n)).max()
}

// Owner-only on Unix: the copies hold everyone's workouts.
fn make_dir(d: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(d)
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    make_dir(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &to.join(e.file_name()))?;
        } else {
            fs::copy(e.path(), to.join(e.file_name()))?;
        }
    }
    Ok(())
}

/// Copies `data/` to `<backups>/<today>` once a day and keeps the newest 14.
// shortcut: a full copy each day (~1.5 MB today); switch to hard links if data/ grows past ~200 MB.
pub fn daily_backup(p: &Paths, today: NaiveDate) -> Result<(), String> {
    let day = today.format("%Y-%m-%d").to_string();
    let dest = p.backups.join(&day);
    if dest.exists() || !p.data().is_dir() {
        return Ok(()); // done today, or nothing to copy before the first start
    }
    let partial = p.backups.join(format!("{day}.partial"));
    let copy = || -> io::Result<()> {
        make_dir(&p.backups)?;
        if partial.exists() {
            fs::remove_dir_all(&partial)?;
        }
        copy_dir(&p.data(), &partial)?;
        fs::rename(&partial, &dest)?;
        for old in to_prune(&names(&p.backups)) {
            fs::remove_dir_all(p.backups.join(old))?;
        }
        Ok(())
    };
    copy().map_err(|e| format!("The backup failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::temp;
    use std::fs;

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn prune_keeps_14_newest() {
        let mut names: Vec<String> = (1..=20).rev().map(|d| format!("2026-11-{d:02}")).collect();
        names.extend(["notes.txt".into(), "2026-10-01.partial".into(), ".DS_Store".into()]);
        let want: Vec<String> = (1..=6).map(|d| format!("2026-11-{d:02}")).collect();
        assert_eq!(to_prune(&names), want);
        assert!(to_prune(&names[..14]).is_empty());
    }

    #[test]
    fn backup_once_a_day() {
        let p = temp("backup-day");
        fs::create_dir_all(p.data().join("photos")).unwrap();
        fs::write(p.data().join("db.json"), "v1").unwrap();
        fs::write(p.data().join("photos").join("a.jpg"), "pic").unwrap();
        // 15 older copies: after today's, 14 remain.
        for d in 1..=15 {
            fs::create_dir_all(p.backups.join(format!("2026-10-{d:02}"))).unwrap();
        }
        daily_backup(&p, day("2026-11-28")).unwrap();
        let today = p.backups.join("2026-11-28");
        assert_eq!(fs::read_to_string(today.join("db.json")).unwrap(), "v1");
        assert_eq!(fs::read_to_string(today.join("photos").join("a.jpg")).unwrap(), "pic");
        fs::write(p.data().join("db.json"), "v2").unwrap();
        daily_backup(&p, day("2026-11-28")).unwrap();
        assert_eq!(fs::read_to_string(today.join("db.json")).unwrap(), "v1", "one copy a day");
        daily_backup(&p, day("2026-11-29")).unwrap();
        assert_eq!(fs::read_to_string(p.backups.join("2026-11-29").join("db.json")).unwrap(), "v2");
        let mut left: Vec<String> = fs::read_dir(&p.backups).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        left.sort();
        assert_eq!(left.len(), 14);
        assert_eq!(left[0], "2026-10-04");
        assert_eq!(last_backup(&p).as_deref(), Some("2026-11-29"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&today).unwrap().permissions().mode() & 0o777, 0o700);
        }
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn backup_partial_never_counts() {
        let p = temp("backup-partial");
        assert_eq!(last_backup(&p), None);
        // No data yet (first start, before the API made it): nothing to copy, not an error.
        daily_backup(&p, day("2026-11-28")).unwrap();
        assert_eq!(last_backup(&p), None);
        fs::create_dir_all(p.data()).unwrap();
        fs::write(p.data().join("db.json"), "new").unwrap();
        // A copy cut off half-way (power cut) is neither a backup nor in the way of today's.
        let partial = p.backups.join("2026-11-28.partial");
        fs::create_dir_all(&partial).unwrap();
        fs::write(partial.join("db.json"), "half").unwrap();
        assert_eq!(last_backup(&p), None);
        daily_backup(&p, day("2026-11-28")).unwrap();
        assert!(!partial.exists());
        assert_eq!(fs::read_to_string(p.backups.join("2026-11-28").join("db.json")).unwrap(), "new");
        assert_eq!(last_backup(&p).as_deref(), Some("2026-11-28"));
        fs::remove_dir_all(&p.root).unwrap();
    }
}
