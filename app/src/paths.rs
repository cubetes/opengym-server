// Where the app keeps its files on each OS (the spec's path table).
use std::path::{Path, PathBuf};

const NAME: &str = "openGym Server";
const LINUX_NAME: &str = "opengym-server";
const ICLOUD: &str = "Library/Mobile Documents/com~apple~CloudDocs";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::Mac
        } else if cfg!(windows) {
            Os::Windows
        } else {
            Os::Linux
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub resources: PathBuf,
    pub root: PathBuf,
    pub logs: PathBuf,
    pub backups: PathBuf,
    pub install: PathBuf,
}

impl Paths {
    pub fn env_file(&self) -> PathBuf {
        self.root.join(".env")
    }
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    pub fn media(&self) -> PathBuf {
        self.root.join("exercise-media")
    }
    /// Optional Claude Code runtime (sibling of `data/`, so daily backups never copy it).
    pub fn coach_runtime(&self) -> PathBuf {
        self.root.join("coach-runtime")
    }
    /// Manifest of the Claude Code runtime matching this openGym build.
    pub fn claude_runtime_manifest(&self) -> PathBuf {
        self.resources.join("claude-runtime.json")
    }
    pub fn node(&self) -> PathBuf {
        if cfg!(windows) { self.resources.join("node").join("node.exe") } else { self.resources.join("node").join("bin").join("node") }
    }
    pub fn server(&self) -> PathBuf {
        self.resources.join("server")
    }
    /// openNutrition's data: PostgreSQL's folder (`pg`), uploads and markers.
    pub fn nutrition(&self) -> PathBuf {
        self.root.join("nutrition")
    }
    pub fn nutrition_env(&self) -> PathBuf {
        self.root.join("nutrition.env")
    }
    pub fn nutrition_server(&self) -> PathBuf {
        self.server().join("nutrition")
    }
    /// The food catalogue, restored into a new database.
    pub fn catalogue(&self) -> PathBuf {
        self.resources.join("nutrition-catalogue.dump")
    }
    /// A PostgreSQL tool shipped with the app (postgres, initdb, pg_ctl, pg_dump, pg_restore, psql).
    pub fn postgres(&self, tool: &str) -> PathBuf {
        self.resources.join("postgres").join("bin").join(format!("{tool}{}", std::env::consts::EXE_SUFFIX))
    }
    /// A binary of ours: in `Contents/MacOS` inside the Mac app, else beside the resources.
    pub fn exe(&self, name: &str) -> PathBuf {
        let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        match self.resources.file_name() {
            Some(n) if n == "Resources" => self.resources.with_file_name("MacOS").join(file),
            _ => self.resources.join(file),
        }
    }
    pub fn current() -> Paths {
        let os = Os::current();
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let home = std::env::home_dir().unwrap_or_default();
        let exe = std::env::current_exe().unwrap_or_default();
        let icloud = os == Os::Mac && home.join(ICLOUD).is_dir();
        let mut p = paths_for(os, &home, &var, resources_dir(&exe), icloud);
        // The Mac app lives wherever set-up found it (~/Applications, or a copy Finder renamed): its
        // login item says where, and updates replace that copy. Before set-up: /Applications.
        if os == Os::Mac
            && var("OPENGYM_SERVER_HOME").is_none()
            && let Some(app) = std::fs::read_to_string(home.join("Library").join("LaunchAgents").join(format!("{}.plist", crate::autostart::LABEL)))
                .ok()
                .and_then(|t| crate::autostart::bundle_from_plist(&t))
                .filter(|a| a.is_dir())
        {
            p.install = app;
        }
        p
    }
}

pub fn paths_for(os: Os, home: &Path, var: &dyn Fn(&str) -> Option<String>, resources: PathBuf, icloud: bool) -> Paths {
    if let Some(h) = var("OPENGYM_SERVER_HOME") {
        let h = PathBuf::from(h);
        return Paths { resources, logs: h.join("logs"), backups: h.join("backups"), install: h.join("app"), root: h };
    }
    let under_home = |parts: &[&str]| parts.iter().fold(home.to_path_buf(), |p, s| p.join(s));
    match os {
        Os::Mac => {
            let root = under_home(&["Library", "Application Support", NAME]);
            // In iCloud Drive when there is one, so a copy survives losing the Mac.
            let backups = if icloud { home.join(ICLOUD).join("Backups").join(NAME) } else { root.join("backups") };
            Paths { resources, logs: under_home(&["Library", "Logs", NAME]), backups, install: PathBuf::from(format!("/Applications/{NAME}.app")), root }
        }
        Os::Windows => {
            let dir = |v: &str, parts: &[&str]| var(v).map(PathBuf::from).unwrap_or_else(|| under_home(parts));
            let (roaming, local) = (dir("APPDATA", &["AppData", "Roaming"]), dir("LOCALAPPDATA", &["AppData", "Local"]));
            let root = roaming.join(NAME);
            Paths { resources, logs: local.join(NAME).join("logs"), backups: root.join("backups"), install: local.join("Programs").join(NAME), root }
        }
        Os::Linux => {
            // The XDG spec says to ignore relative values. Not is_absolute(): the tests run this on Windows too.
            let dir = |v: &str, parts: &[&str]| var(v).filter(|p| p.starts_with('/')).map(PathBuf::from).unwrap_or_else(|| under_home(parts));
            let root = dir("XDG_DATA_HOME", &[".local", "share"]).join(LINUX_NAME);
            Paths { resources, logs: dir("XDG_STATE_HOME", &[".local", "state"]).join(LINUX_NAME), backups: root.join("backups"), install: root.join("app"), root }
        }
    }
}

/// Fresh test folders: OPENGYM_SERVER_HOME = a new temp dir, resources = its `res/`.
#[cfg(test)]
pub(crate) fn temp(name: &str) -> Paths {
    let h = std::env::temp_dir().join(format!("ogs-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&h);
    std::fs::create_dir_all(&h).unwrap();
    let home = h.to_string_lossy().into_owned();
    paths_for(Os::current(), &h, &|k| (k == "OPENGYM_SERVER_HOME").then(|| home.clone()), h.join("res"), false)
}

/// `<exe dir>/../Resources` inside the Mac app, else the binary's own folder.
pub fn resources_dir(exe: &Path) -> PathBuf {
    let dir = exe.parent().unwrap_or(Path::new(".")).to_path_buf();
    match dir.parent().map(|c| c.join("Resources")) {
        Some(r) if r.is_dir() => r,
        _ => dir,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn nutrition_paths() {
        let p = temp("nutrition-paths");
        assert_eq!(p.nutrition(), p.root.join("nutrition"));
        assert_eq!(p.nutrition_env(), p.root.join("nutrition.env"));
        assert_eq!(p.nutrition_server(), p.resources.join("server").join("nutrition"));
        assert_eq!(p.catalogue(), p.resources.join("nutrition-catalogue.dump"));
        assert_eq!(p.coach_runtime(), p.root.join("coach-runtime"));
        assert_eq!(p.claude_runtime_manifest(), p.resources.join("claude-runtime.json"));
        assert_eq!(p.postgres("pg_dump"), p.resources.join("postgres").join("bin").join(format!("pg_dump{}", std::env::consts::EXE_SUFFIX)));
    }

    // Compare with "/" whatever the host OS, so the Windows table can be tested on a Mac and back.
    fn s(p: &Path) -> String {
        p.to_string_lossy().replace('\\', "/")
    }

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| m.get(k).cloned()
    }

    fn res() -> PathBuf {
        PathBuf::from("/r")
    }

    #[test]
    fn mac_paths() {
        let p = paths_for(Os::Mac, Path::new("/Users/u"), &vars(&[]), res(), false);
        assert_eq!(s(&p.root), "/Users/u/Library/Application Support/openGym Server");
        assert_eq!(s(&p.logs), "/Users/u/Library/Logs/openGym Server");
        assert_eq!(s(&p.backups), "/Users/u/Library/Application Support/openGym Server/backups");
        assert_eq!(s(&p.install), "/Applications/openGym Server.app");
        let p = paths_for(Os::Mac, Path::new("/Users/u"), &vars(&[]), res(), true);
        assert_eq!(s(&p.backups), "/Users/u/Library/Mobile Documents/com~apple~CloudDocs/Backups/openGym Server");
    }

    #[test]
    fn windows_paths() {
        let v = vars(&[("APPDATA", r"C:\Users\u\AppData\Roaming"), ("LOCALAPPDATA", r"C:\Users\u\AppData\Local")]);
        let p = paths_for(Os::Windows, Path::new(r"C:\Users\u"), &v, res(), false);
        assert_eq!(s(&p.root), "C:/Users/u/AppData/Roaming/openGym Server");
        assert_eq!(s(&p.logs), "C:/Users/u/AppData/Local/openGym Server/logs");
        assert_eq!(s(&p.install), "C:/Users/u/AppData/Local/Programs/openGym Server");
        assert_eq!(s(&p.backups), "C:/Users/u/AppData/Roaming/openGym Server/backups");
    }

    #[test]
    fn linux_paths_xdg() {
        let p = paths_for(Os::Linux, Path::new("/home/u"), &vars(&[]), res(), false);
        assert_eq!(s(&p.root), "/home/u/.local/share/opengym-server");
        assert_eq!(s(&p.logs), "/home/u/.local/state/opengym-server");
        assert_eq!(s(&p.install), "/home/u/.local/share/opengym-server/app");
        assert_eq!(s(&p.backups), "/home/u/.local/share/opengym-server/backups");
        let p = paths_for(Os::Linux, Path::new("/home/u"), &vars(&[("XDG_DATA_HOME", "/d"), ("XDG_STATE_HOME", "/s")]), res(), false);
        assert_eq!(s(&p.root), "/d/opengym-server");
        assert_eq!(s(&p.logs), "/s/opengym-server");
        // The XDG spec says relative values are ignored.
        let p = paths_for(Os::Linux, Path::new("/home/u"), &vars(&[("XDG_DATA_HOME", "rel")]), res(), false);
        assert_eq!(s(&p.root), "/home/u/.local/share/opengym-server");
    }

    #[test]
    fn home_override() {
        for os in [Os::Mac, Os::Windows, Os::Linux] {
            let v = vars(&[("OPENGYM_SERVER_HOME", "/t"), ("APPDATA", "/a"), ("XDG_DATA_HOME", "/d")]);
            let p = paths_for(os, Path::new("/h"), &v, res(), true);
            assert_eq!((s(&p.root), s(&p.logs), s(&p.backups), s(&p.install)), ("/t".into(), "/t/logs".into(), "/t/backups".into(), "/t/app".into()));
            assert_eq!(s(&p.env_file()), "/t/.env");
            assert_eq!(s(&p.data()), "/t/data");
            assert_eq!(s(&p.media()), "/t/exercise-media");
        }
    }

    #[test]
    fn paths_with_spaces_and_accents() {
        let v = vars(&[("APPDATA", r"C:\Users\José María\AppData\Roaming")]);
        let p = paths_for(Os::Windows, Path::new(r"C:\Users\José María"), &v, res(), false);
        assert_eq!(s(&p.root), "C:/Users/José María/AppData/Roaming/openGym Server");
        // LOCALAPPDATA missing: falls back under the home folder.
        assert_eq!(s(&p.logs), "C:/Users/José María/AppData/Local/openGym Server/logs");
    }

    #[test]
    fn resources_in_bundle() {
        let tmp = std::env::temp_dir().join(format!("ogs-paths-{}", std::process::id()));
        let contents = tmp.join("X.app").join("Contents");
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        std::fs::create_dir_all(contents.join("Resources")).unwrap();
        let r = resources_dir(&contents.join("MacOS").join("opengym-server"));
        assert_eq!(r, contents.join("Resources"));
        let p = paths_for(Os::Mac, Path::new("/Users/u"), &vars(&[]), r, false);
        assert_eq!(p.exe("opengym-server-tray"), contents.join("MacOS").join(format!("opengym-server-tray{}", std::env::consts::EXE_SUFFIX)));
        assert_eq!(p.server(), contents.join("Resources").join("server"));
        // A plain folder (Windows zip, Linux tar): resources are beside the binary.
        let plain = tmp.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(resources_dir(&plain.join("opengym-server")), plain);
        std::fs::remove_dir_all(&tmp).unwrap();
    }
}
