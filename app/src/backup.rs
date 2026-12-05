// One copy of the data folder per day, named YYYY-MM-DD, with openNutrition's database dumped into it;
// the newest 14 are kept. Before a new openNutrition version first runs, its database is dumped too.
use crate::paths::Paths;
use chrono::NaiveDate;
use std::fs;
use std::io;
use std::path::Path;

/// Writes a `pg_dump -Fc` of openNutrition's database to the given file.
pub type Dump<'a> = &'a dyn Fn(&Path) -> Result<(), String>;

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

/// openNutrition is set up: its database is part of every backup.
fn has_nutrition(p: &Paths) -> bool {
    p.nutrition().join("catalogue-loaded").exists()
}

/// `pg_dump -Fc` of openNutrition's database: consistent while it runs.
pub fn nutrition_dump(p: &Paths, to: &Path) -> Result<(), String> {
    let text = fs::read_to_string(p.nutrition_env()).map_err(|e| format!("openNutrition's settings: {e}"))?;
    crate::flows::pg_tool(p, &text, "pg_dump", &["-Fc", "-f", &to.to_string_lossy(), "opennutrition"]).map(|_| ())
}

pub fn daily_backup(p: &Paths, today: NaiveDate) -> Result<(), String> {
    daily_backup_with(p, today, &|to| nutrition_dump(p, to))
}

/// Copies `data/` to `<backups>/<today>` once a day, with `nutrition.dump` once openNutrition is set
/// up, and keeps the newest 14. A day counts only when both are there; a failed dump is tried again
/// at the next check.
// shortcut: a full copy each day (~1.5 MB today); switch to hard links if data/ grows past ~200 MB.
pub fn daily_backup_with(p: &Paths, today: NaiveDate, dump: Dump) -> Result<(), String> {
    let day = today.format("%Y-%m-%d").to_string();
    let dest = p.backups.join(&day);
    // openNutrition set up after today's copy: its dump joins that day.
    if dest.exists() && has_nutrition(p) && !dest.join("nutrition.dump").exists() {
        let part = dest.join("nutrition.dump.partial");
        return dump(&part).and_then(|()| fs::rename(&part, dest.join("nutrition.dump")).map_err(|e| e.to_string())).map_err(|e| format!("The backup failed: {e}"));
    }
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
        if has_nutrition(p) {
            dump(&partial.join("nutrition.dump")).map_err(io::Error::other)?;
        }
        fs::rename(&partial, &dest)?;
        for old in to_prune(&names(&p.backups)) {
            fs::remove_dir_all(p.backups.join(old))?;
        }
        Ok(())
    };
    copy().map_err(|e| format!("The backup failed: {e}"))
}

/// The newest version's dumps before a new openNutrition first ran; the last 3 are kept.
const KEEP_BEFORE: usize = 3;

/// Dumps openNutrition's database to `backups/nutrition-before-<new>.dump` before version `new` first
/// runs (it changes the database as it starts), then notes `new` as the version in use.
pub fn before_version(p: &Paths, new: &str, dump: Dump) -> Result<(), String> {
    make_dir(&p.backups).map_err(|e| format!("Couldn't make {}: {e}", p.backups.display()))?;
    let file = p.backups.join(format!("nutrition-before-{new}.dump"));
    let part = p.backups.join(format!("nutrition-before-{new}.dump.partial"));
    dump(&part)?;
    fs::rename(&part, &file).map_err(|e| e.to_string())?;
    let mut old: Vec<(std::time::SystemTime, String)> = names(&p.backups)
        .into_iter()
        .filter(|n| n.starts_with("nutrition-before-") && n.ends_with(".dump"))
        .filter_map(|n| Some((fs::metadata(p.backups.join(&n)).ok()?.modified().ok()?, n)))
        .collect();
    old.sort();
    for (_, n) in old.iter().take(old.len().saturating_sub(KEEP_BEFORE)) {
        let _ = fs::remove_file(p.backups.join(n));
    }
    fs::write(p.nutrition().join("version"), new).map_err(|e| e.to_string())
}

/// Puts openNutrition's database back from a `pg_dump -Fc` file: stops the server, restores into a
/// fresh database with PostgreSQL alone, then starts the server again, also when the restore failed.
pub fn restore_nutrition(p: &Paths, file: &Path) -> Result<(), String> {
    let text = fs::read_to_string(p.nutrition_env()).map_err(|_| "openNutrition isn't set up here.".to_string())?;
    let (_, port) = crate::settings::nutrition_ports(&text).ok_or("openNutrition's settings have no database address.")?;
    let readable = std::process::Command::new(p.postgres("pg_restore")).arg("--list").arg(file).output().map_err(|e| format!("Couldn't run pg_restore: {e}"))?;
    if !readable.status.success() {
        return Err(format!("{} isn't a backup of openNutrition's database.", file.display()));
    }
    crate::autostart::stop(p)?;
    let (data, ctl) = (p.nutrition().join("pg"), p.postgres("pg_ctl"));
    let restored = (|| {
        let mut start = crate::supervisor::pg_ctl(&ctl, &data, &["start", "-w", "-t", "120", "-o", &crate::supervisor::pg_options(port)]);
        start.arg("-l").arg(p.logs.join("postgres.log"));
        if !start.status().is_ok_and(|s| s.success()) {
            return Err(format!("The database didn't start. The log in {} may say why.", p.logs.join("postgres.log").display()));
        }
        let run = |tool: &str, args: &[&str]| crate::flows::pg_tool(p, &text, tool, args);
        run("psql", &["-d", "postgres", "-qAt", "-c", "drop database if exists opennutrition with (force)"])?;
        run("psql", &["-d", "postgres", "-qAt", "-c", "create database opennutrition"])?;
        run("pg_restore", &["--no-owner", "-d", "opennutrition", &file.to_string_lossy()]).map(|_| ())
    })();
    let _ = crate::supervisor::pg_ctl(&ctl, &data, &["stop", "-m", "fast", "-w", "-t", "30"]).status();
    let started = crate::autostart::start(p);
    restored.and(started)
}

/// The openNutrition version this copy ships, and whether the database already runs it.
pub fn nutrition_version(p: &Paths) -> (Option<String>, bool) {
    let read = |f: &Path| fs::read_to_string(f).ok().map(|v| v.trim().to_string());
    let shipped = read(&p.resources.join("NUTRITION_VERSION"));
    let ok = shipped.is_some() && read(&p.nutrition().join("version")) == shipped;
    (shipped, ok)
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

    fn set_up_nutrition(p: &Paths) {
        fs::create_dir_all(p.nutrition()).unwrap();
        fs::write(p.nutrition().join("catalogue-loaded"), "").unwrap();
    }

    #[test]
    fn day_needs_nutrition_dump() {
        let p = temp("backup-nutrition");
        fs::create_dir_all(p.data()).unwrap();
        fs::write(p.data().join("db.json"), "v1").unwrap();
        let no_dump = |_: &Path| -> Result<(), String> { panic!("not set up: no dump") };
        daily_backup_with(&p, day("2026-12-01"), &no_dump).unwrap();
        set_up_nutrition(&p);
        let broken = |_: &Path| Err("pg_dump: connection refused".to_string());
        let e = daily_backup_with(&p, day("2026-12-02"), &broken).unwrap_err();
        assert!(e.contains("connection refused"), "{e}");
        assert_eq!(last_backup(&p).as_deref(), Some("2026-12-01"), "a day without the food database doesn't count");
        // Tried again at the next check.
        let works = |to: &Path| fs::write(to, "dump").map_err(|e| e.to_string());
        daily_backup_with(&p, day("2026-12-02"), &works).unwrap();
        // Set up after the day's copy (the first day): the dump joins that day.
        assert!(!p.backups.join("2026-12-01").join("nutrition.dump").exists());
        daily_backup_with(&p, day("2026-12-01"), &works).unwrap();
        assert_eq!(fs::read_to_string(p.backups.join("2026-12-01").join("nutrition.dump")).unwrap(), "dump");
        assert_eq!(fs::read_to_string(p.backups.join("2026-12-02").join("nutrition.dump")).unwrap(), "dump");
        assert_eq!(last_backup(&p).as_deref(), Some("2026-12-02"));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn before_version_keeps_three() {
        let p = temp("backup-before");
        set_up_nutrition(&p);
        let works = |to: &Path| fs::write(to, "dump").map_err(|e| e.to_string());
        for v in ["0.3.1", "0.3.2", "0.4.0", "0.5.0"] {
            before_version(&p, v, &works).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let mut left: Vec<String> = names(&p.backups).into_iter().filter(|n| n.starts_with("nutrition-before-")).collect();
        left.sort();
        assert_eq!(left, ["nutrition-before-0.3.2.dump", "nutrition-before-0.4.0.dump", "nutrition-before-0.5.0.dump"]);
        assert_eq!(fs::read_to_string(p.nutrition().join("version")).unwrap(), "0.5.0");
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn new_version_waits_for_backup() {
        let p = temp("backup-version");
        set_up_nutrition(&p);
        fs::create_dir_all(&p.resources).unwrap();
        fs::write(p.resources.join("NUTRITION_VERSION"), "0.4.0\n").unwrap();
        fs::write(p.nutrition().join("version"), "0.3.0").unwrap();
        assert_eq!(nutrition_version(&p), (Some("0.4.0".into()), false));
        let broken = |_: &Path| Err("pg_dump failed".to_string());
        assert!(before_version(&p, "0.4.0", &broken).is_err());
        assert!(!nutrition_version(&p).1, "never runs the new version without its backup");
        before_version(&p, "0.4.0", &|to: &Path| fs::write(to, "d").map_err(|e| e.to_string())).unwrap();
        assert_eq!(nutrition_version(&p), (Some("0.4.0".into()), true));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn restore_needs_nutrition_and_a_backup() {
        let p = temp("restore");
        assert_eq!(restore_nutrition(&p, Path::new("x.dump")), Err("openNutrition isn't set up here.".into()));
        fs::write(p.nutrition_env(), crate::settings::nutrition_env(3100, 5433, "pw", "", "", "", Path::new("u"), "3.0.0")).unwrap();
        // Nothing is stopped for a file pg_restore can't run on (here: no PostgreSQL at all).
        assert!(restore_nutrition(&p, Path::new("x.dump")).is_err());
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
