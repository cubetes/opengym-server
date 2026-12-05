// This app's own releases: find the newest, check its signature, download, stage, install.
use crate::settings::is_newer;
use crate::cmd;
use crate::paths::Paths;
use serde_json::Value;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const LATEST: &str = "https://api.github.com/repos/cubetes/opengym-server/releases/latest";

pub const RELEASES: &str = "https://github.com/cubetes/opengym-server/releases";
/// The Ed25519 public key every release's SHA256SUMS is signed with. CI greps this line.
pub const RELEASE_KEY_HEX: &str = "e72bc7f0ae71ba214bf3005f88ffa7ff159e081e50d14feb12baa670a46eddc1";

/// This build's name in the release's package names.
pub fn target() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos-arm64"
    } else if cfg!(windows) {
        "windows-x64"
    } else if cfg!(target_arch = "aarch64") {
        "linux-arm64"
    } else {
        "linux-x64"
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// "1.4.7-15"
    pub build: String,
    pub target: String,
    /// The package's asset name.
    pub file: String,
    /// Download addresses.
    pub package: String,
    pub sums: String,
    pub sig: String,
}

/// A GitHub release (the API's JSON) with this target's package and the signed checksum list.
pub fn parse_release(json: &Value, target: &str) -> Option<Release> {
    let build = json["tag_name"].as_str()?.strip_prefix('v')?;
    let (version, run) = build.split_once('-')?;
    let made_of = |s: &str, ok: fn(char) -> bool| !s.is_empty() && s.chars().all(ok);
    if !made_of(version, |c| c.is_ascii_digit() || c == '.') || !made_of(run, |c| c.is_ascii_digit()) {
        return None;
    }
    let ext = match target {
        "macos-arm64" => "dmg",
        "windows-x64" => "zip",
        _ => "tar.gz",
    };
    let file = format!("openGym-Server-{build}-{target}.{ext}");
    let url = |name: &str| {
        let assets = json["assets"].as_array()?;
        assets.iter().find(|a| a["name"] == name)?["browser_download_url"].as_str().map(String::from)
    };
    Some(Release { package: url(&file)?, sums: url("SHA256SUMS")?, sig: url("SHA256SUMS.sig")?, build: build.into(), target: target.into(), file })
}

/// The newest release, when it has a package for this computer.
pub fn latest() -> Option<Release> {
    let text = crate::status::agent().get(LATEST).call().ok()?.body_mut().read_to_string().ok()?;
    parse_release(&serde_json::from_str(&text).ok()?, target())
}

/// The build that is downloaded, checked and waiting in `<root>/update/`.
pub fn ready(root: &Path) -> Option<String> {
    std::fs::read_to_string(root.join("update").join("ready")).ok().map(|b| b.trim().to_string()).filter(|b| !b.is_empty())
}

/// Download when there is an update not yet waiting, at most one try a day.
pub fn should_download(update: Option<&str>, ready: bool, tried_at: Option<u64>, now: u64) -> bool {
    update.is_some() && !ready && tried_at.is_none_or(|t| now.saturating_sub(t) >= crate::status::DAY)
}

/// "1.4.7-15" against "1.4.6-14": openGym's version, then the run number.
pub fn newer_build(a: &str, b: &str) -> bool {
    a.contains('-') && is_newer(&a.replace('-', "."), &b.replace('-', "."))
}

/// The signature over the checksum list first, then the package's line in it.
pub fn verify(key: &[u8], sums: &[u8], sig: &[u8], file: &str, sha256: &[u8]) -> Result<(), String> {
    use ring::signature::{ED25519, UnparsedPublicKey};
    UnparsedPublicKey::new(&ED25519, key).verify(sums, sig).map_err(|_| "The update's signature doesn't match, so it wasn't used.".to_string())?;
    let text = std::str::from_utf8(sums).unwrap_or_default();
    let line = text.lines().filter_map(|l| l.split_once(char::is_whitespace)).find(|(_, name)| name.trim_start().trim_start_matches('*') == file);
    let (hex, _) = line.ok_or("The update isn't in its checksum list, so it wasn't used.")?;
    match unhex(&hex.to_ascii_lowercase()) {
        Some(h) if h == sha256 => Ok(()),
        _ => Err("The update's download is damaged, so it wasn't used.".into()),
    }
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

pub(crate) fn sha256_file(f: &Path) -> io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(f)?;
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match io::Read::read(&mut file, &mut buf)? {
            0 => return Ok(ctx.finish().as_ref().to_vec()),
            n => ctx.update(&buf[..n]),
        }
    }
}

/// Downloads a release into `<root>/update/`, checks it (signature, then checksum), unpacks it into
/// `update/<build>/` and writes `update/ready` last. Any failure leaves no `update/` at all.
pub const BUSY: &str = "The update is already downloading. Try again in a few minutes.";

/// Held while an update downloads (from the icon or the command line), so the other neither
/// downloads it too nor clears the half-made copy. The system lets go if the process dies.
pub fn download_lock(root: &Path) -> Result<fs::File, String> {
    let f = fs::OpenOptions::new().create(true).truncate(false).write(true).open(root.join("update.lock")).map_err(|e| format!("Couldn't save the update: {e}"))?;
    f.try_lock().map_err(|_| BUSY.to_string())?;
    Ok(f)
}

pub fn stage(p: &Paths, r: &Release, key: &[u8]) -> Result<(), String> {
    let _lock = download_lock(&p.root)?;
    let dir = p.root.join("update");
    let _ = fs::remove_dir_all(&dir);
    let result = stage_into(&dir, r, key);
    if result.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    result
}

const NET: &str = "Couldn't download the update. It tries again within a day.";

fn stage_into(dir: &Path, r: &Release, key: &[u8]) -> Result<(), String> {
    let saving = |e: io::Error| format!("Couldn't save the update: {e}");
    fs::create_dir_all(dir).map_err(saving)?;
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(20))).timeout_global(Some(Duration::from_secs(3600))).build().into();
    let small = |url: &str| agent.get(url).call().ok().and_then(|mut a| a.body_mut().read_to_vec().ok()).ok_or(NET.to_string());
    let (sums, sig) = (small(&r.sums)?, small(&r.sig)?);
    let pkg = dir.join(&r.file);
    // Streamed: ureq's read_to_vec stops at 10 MB.
    let mut body = agent.get(&r.package).call().map_err(|_| NET.to_string())?.into_body().into_reader();
    io::copy(&mut body, &mut fs::File::create(&pkg).map_err(saving)?).map_err(|_| NET.to_string())?;
    verify(key, &sums, &sig, &r.file, &sha256_file(&pkg).map_err(saving)?)?;
    let into = dir.join(&r.build);
    unpack(&pkg, &into)?;
    let found = fs::read_to_string(staged_resources(&into, &r.target).join("build.txt")).unwrap_or_default();
    if found.trim() != r.build {
        return Err(format!("The update's files aren't {}, so they weren't used.", crate::status::build_label(&r.build)));
    }
    fs::remove_file(&pkg).map_err(saving)?;
    fs::write(dir.join("ready"), &r.build).map_err(saving)
}

fn unpack(pkg: &Path, into: &Path) -> Result<(), String> {
    let bad = || "Couldn't unpack the update.".to_string();
    fs::create_dir_all(into).map_err(|_| bad())?;
    let name = pkg.to_string_lossy();
    let run = |prog: &Path, args: &[&str]| cmd::capture(prog, args, Duration::from_secs(300)).is_some_and(|(ok, _)| ok);
    let (pkg_s, into_s) = (pkg.to_string_lossy(), into.to_string_lossy());
    if name.ends_with(".tar.gz") {
        let f = fs::File::open(pkg).map_err(|_| bad())?;
        // tar's unpack keeps every entry inside `into` (no "..", no absolute paths).
        tar::Archive::new(flate2::read::GzDecoder::new(f)).unpack(into).map_err(|_| bad())
    } else if name.ends_with(".zip") {
        // Windows' own tar reads zip files; Git's tar on PATH can't.
        let tar = PathBuf::from(std::env::var("SystemRoot").unwrap_or(r"C:\Windows".into())).join("System32").join("tar.exe");
        run(&tar, &["-xf", &pkg_s, "-C", &into_s]).then_some(()).ok_or_else(bad)
    } else if name.ends_with(".dmg") {
        let mnt = into.join(".mnt");
        let mnt_s = mnt.to_string_lossy();
        // `diskutil image` is the current tool; hdiutil, deprecated since macOS 27, is for older
        // systems. Disk images now and then fail with "Resource busy" on a busy Mac: three tries.
        let attach = || {
            run(Path::new("diskutil"), &["image", "attach", "--readOnly", "--nobrowse", "--mountPoint", &mnt_s, &pkg_s])
                || run(Path::new("hdiutil"), &["attach", "-readonly", "-nobrowse", "-mountpoint", &mnt_s, &pkg_s])
        };
        let tries = |f: &dyn Fn() -> bool| {
            (0..3).any(|i| {
                if i > 0 {
                    std::thread::sleep(Duration::from_secs(5));
                }
                f()
            })
        };
        // Left mounted inside update/, the image would keep that folder from being cleared.
        let detach = || {
            tries(&|| run(Path::new("diskutil"), &["eject", &mnt_s]) || run(Path::new("hdiutil"), &["detach", &mnt_s]))
                || run(Path::new("hdiutil"), &["detach", "-force", &mnt_s])
        };
        if !tries(&attach) {
            // An attach stopped by its time limit may still have mounted.
            if fs::read_dir(&mnt).is_ok_and(|mut d| d.next().is_some()) {
                detach();
            }
            return Err(bad());
        }
        let app = format!("{mnt_s}/openGym Server.app");
        let copied = run(Path::new("ditto"), &[&app, &format!("{into_s}/openGym Server.app")]);
        detach();
        let _ = fs::remove_dir(&mnt);
        copied.then_some(()).ok_or_else(bad)
    } else {
        Err(bad())
    }
}

/// Where a package's resources are once unpacked into `dir`.
pub fn staged_resources(dir: &Path, target: &str) -> PathBuf {
    match target {
        "macos-arm64" => dir.join("openGym Server.app").join("Contents").join("Resources"),
        "windows-x64" => dir.join("openGym Server"),
        _ => dir.join("opengym-server"),
    }
}

/// The waiting copy's paths: same data folder, its own resources.
pub fn staged(p: &Paths) -> Option<Paths> {
    let b = ready(&p.root)?;
    let q = Paths { resources: staged_resources(&p.root.join("update").join(b), target()), ..p.clone() };
    q.exe("opengym-server").is_file().then_some(q)
}

/// Running from a downloaded update, not from the installed app.
pub fn is_staged(p: &Paths) -> bool {
    p.resources.starts_with(p.root.join("update"))
}

/// `update/` holds nothing worth keeping: a broken download, or a build that isn't newer than ours.
pub fn stale(root: &Path, ours: Option<&str>) -> bool {
    root.join("update").exists() && ready(root).is_none_or(|r| !ours.is_some_and(|o| newer_build(&r, o)))
}

/// Clears a stale update/ while holding the download lock, so a download or install that starts
/// meanwhile can't lose its files. True when it was cleared.
pub fn clear_stale(root: &Path, ours: Option<&str>) -> bool {
    let Ok(_lock) = download_lock(root) else { return false };
    stale(root, ours) && fs::remove_dir_all(root.join("update")).is_ok()
}

/// The download lock, waiting up to `limit` for whoever holds it (the copy that started us).
pub fn wait_for_lock(root: &Path, limit: Duration) -> Result<fs::File, String> {
    let t = Instant::now();
    loop {
        match download_lock(root) {
            Err(e) if t.elapsed() >= limit => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
            ok => return ok,
        }
    }
}

/// The install's folder can be swapped (its parent is writable).
pub fn can_replace(install: &Path) -> bool {
    let t = install.with_extension("new");
    let _ = fs::remove_dir_all(&t);
    fs::create_dir(&t).is_ok() && fs::remove_dir(&t).is_ok()
}

/// Starts the waiting copy's `update`, which waits for us to quit, installs and starts the new icon.
pub fn start_install(p: &Paths) -> Result<(), String> {
    let s = staged(p).ok_or("The downloaded update is gone. It downloads again within a day.")?;
    if !can_replace(&p.install) {
        let parent = p.install.parent().unwrap_or(&p.install);
        return Err(format!("Can't replace the app in {}. Download the update from the releases page instead.", parent.display()));
    }
    let _ = fs::create_dir_all(&p.logs);
    let pid = std::process::id().to_string();
    cmd::spawn_detached(&s.exe("opengym-server"), &["update", "--then-icon", "--after", &pid], &p.logs.join("update.log"))
        .map(|_| ())
        .map_err(|e| format!("Couldn't start the update: {e}"))
}

/// Waits until a process has ended, at most `limit`.
pub fn wait_gone(pid: u32, limit: Duration) -> bool {
    let t = Instant::now();
    while cmd::pid_alive(pid) {
        if t.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    const NAMES: [&str; 6] = [
        "openGym-Server-1.4.7-15-macos-arm64.dmg",
        "openGym-Server-1.4.7-15-windows-x64.zip",
        "openGym-Server-1.4.7-15-linux-x64.tar.gz",
        "openGym-Server-1.4.7-15-linux-arm64.tar.gz",
        "SHA256SUMS",
        "SHA256SUMS.sig",
    ];

    fn release_json_with(tag: &str, names: &[&str]) -> Value {
        let assets: Vec<Value> = names.iter().map(|n| serde_json::json!({ "name": n, "browser_download_url": format!("https://x/{n}") })).collect();
        serde_json::json!({ "tag_name": tag, "assets": assets })
    }

    fn release_json() -> Value {
        release_json_with("v1.4.7-15", &NAMES)
    }

    #[test]
    fn release_for_each_target() {
        let j = release_json();
        let r = parse_release(&j, "linux-arm64").unwrap();
        assert_eq!((r.build.as_str(), r.file.as_str()), ("1.4.7-15", "openGym-Server-1.4.7-15-linux-arm64.tar.gz"));
        assert_eq!(
            (r.package.as_str(), r.sums.as_str(), r.sig.as_str()),
            ("https://x/openGym-Server-1.4.7-15-linux-arm64.tar.gz", "https://x/SHA256SUMS", "https://x/SHA256SUMS.sig")
        );
        assert_eq!(r.target, "linux-arm64");
        assert_eq!(parse_release(&j, "macos-arm64").unwrap().file, "openGym-Server-1.4.7-15-macos-arm64.dmg");
        assert_eq!(parse_release(&j, "windows-x64").unwrap().file, "openGym-Server-1.4.7-15-windows-x64.zip");
    }

    #[test]
    fn release_refused_without_its_files() {
        let without = |gone: &str| NAMES.iter().copied().filter(|n| *n != gone).collect::<Vec<_>>();
        assert_eq!(parse_release(&release_json_with("v1.4.7-15", &without("openGym-Server-1.4.7-15-linux-x64.tar.gz")), "linux-x64"), None);
        assert!(parse_release(&release_json_with("v1.4.7-15", &without("openGym-Server-1.4.7-15-linux-x64.tar.gz")), "linux-arm64").is_some());
        assert_eq!(parse_release(&release_json_with("v1.4.7-15", &without("SHA256SUMS.sig")), "linux-x64"), None);
        assert_eq!(parse_release(&release_json_with("v1.4.7-15", &without("SHA256SUMS")), "linux-x64"), None);
        assert_eq!(parse_release(&release_json_with("v1.4.7", &NAMES), "linux-x64"), None);
        assert_eq!(parse_release(&release_json_with("latest", &NAMES), "linux-x64"), None);
        assert_eq!(parse_release(&serde_json::json!({}), "linux-x64"), None);
    }

    #[test]
    fn builds_compare_by_run() {
        assert!(newer_build("1.4.7-15", "1.4.6-14") && newer_build("1.4.6-15", "1.4.6-14"));
        assert!(!newer_build("1.4.6-14", "1.4.6-14") && !newer_build("1.4.6-13", "1.4.6-14"));
        assert!(!newer_build("1.4.6", "1.4.6-14"), "an old openGym-version cache line is never newer");
    }

    pub(crate) fn sha(data: &[u8]) -> Vec<u8> {
        ring::digest::digest(&ring::digest::SHA256, data).as_ref().to_vec()
    }

    pub(crate) fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    pub(crate) fn key() -> Ed25519KeyPair {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap()
    }

    fn signed() -> (Ed25519KeyPair, Vec<u8>, Vec<u8>) {
        let k = key();
        let sums = format!("{}  a.tar.gz\n", hex(&sha(b"pkg"))).into_bytes();
        let sig = k.sign(&sums).as_ref().to_vec();
        (k, sums, sig)
    }

    #[test]
    fn signature_and_checksum_accepted() {
        let (k, sums, sig) = signed();
        assert_eq!(verify(k.public_key().as_ref(), &sums, &sig, "a.tar.gz", &sha(b"pkg")), Ok(()));
        // sha256sum's binary-mode marker.
        let sums = format!("{} *a.tar.gz\n", hex(&sha(b"pkg"))).into_bytes();
        let sig = k.sign(&sums).as_ref().to_vec();
        assert_eq!(verify(k.public_key().as_ref(), &sums, &sig, "a.tar.gz", &sha(b"pkg")), Ok(()));
    }

    #[test]
    fn bad_signature_refused() {
        let (k, sums, mut sig) = signed();
        sig[0] ^= 1;
        assert_eq!(verify(k.public_key().as_ref(), &sums, &sig, "a.tar.gz", &sha(b"pkg")), Err("The update's signature doesn't match, so it wasn't used.".into()));
    }

    #[test]
    fn other_key_refused() {
        let (_, sums, sig) = signed();
        assert!(verify(key().public_key().as_ref(), &sums, &sig, "a.tar.gz", &sha(b"pkg")).is_err());
    }

    #[test]
    fn changed_list_refused() {
        let (k, mut sums, sig) = signed();
        sums[0] = if sums[0] == b'0' { b'1' } else { b'0' };
        assert!(verify(k.public_key().as_ref(), &sums, &sig, "a.tar.gz", &sha(b"pkg")).is_err());
    }

    #[test]
    fn checksum_mismatch_refused() {
        let (k, sums, sig) = signed();
        assert_eq!(verify(k.public_key().as_ref(), &sums, &sig, "a.tar.gz", &sha(b"other")), Err("The update's download is damaged, so it wasn't used.".into()));
    }

    #[test]
    fn missing_line_refused() {
        let (k, sums, sig) = signed();
        assert_eq!(verify(k.public_key().as_ref(), &sums, &sig, "b.tar.gz", &sha(b"pkg")), Err("The update isn't in its checksum list, so it wasn't used.".into()));
        assert!(verify(k.public_key().as_ref(), &sums, &sig, "tar.gz", &sha(b"pkg")).is_err(), "a name must match whole");
    }

    #[test]
    fn openssl_signature_accepted() {
        // Made once with `openssl pkeyutl -sign -rawin`, as the release job signs (a throwaway key).
        let key = unhex("ca2e4803d5d8550fe8988b44c56e1975dae91d2eb6f158d6e46cec565ef506d6").unwrap();
        let sig = unhex("ec55beb74f11abacc3be8da412693da3e67c68d83af5f9992762227819b1d6c78b3571546954f5c7f573fff6fb39f6b51f3591a90eaf0d59129478fa5c4f8c0a").unwrap();
        let sums = b"e0ce1a7f3f76d7bfda0ffdae6e0226aa63b3009c4c4a770c321876aecad0a6c1  openGym-Server-1.4.7-15-linux-x64.tar.gz\n";
        assert_eq!(verify(&key, sums, &sig, "openGym-Server-1.4.7-15-linux-x64.tar.gz", &sha(b"pkg")), Ok(()));
    }

    #[test]
    fn shipped_key_is_32_bytes() {
        assert_eq!(unhex(RELEASE_KEY_HEX).unwrap().len(), 32);
        assert_eq!(unhex("0g"), None);
        assert_eq!(unhex("abc"), None);
    }

    #[test]
    fn file_checksum() {
        let f = std::env::temp_dir().join(format!("ogs-sha-{}", std::process::id()));
        let data = vec![7u8; 200_000];
        std::fs::write(&f, &data).unwrap();
        assert_eq!(sha256_file(&f).unwrap(), sha(&data));
        std::fs::remove_file(&f).unwrap();
    }

    const T: u64 = 1_790_000_000;

    #[test]
    fn download_once_a_day() {
        assert!(should_download(Some("1.4.7-15"), false, None, T));
        assert!(!should_download(Some("1.4.7-15"), true, None, T));
        assert!(!should_download(None, false, None, T));
        assert!(!should_download(Some("1.4.7-15"), false, Some(T), T + 3600));
        assert!(should_download(Some("1.4.7-15"), false, Some(T), T + 86_400));
    }

    #[test]
    fn ready_marker() {
        let d = std::env::temp_dir().join(format!("ogs-ready-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(ready(&d), None);
        std::fs::create_dir_all(d.join("update")).unwrap();
        std::fs::write(d.join("update").join("ready"), "1.4.7-15\n").unwrap();
        assert_eq!(ready(&d).as_deref(), Some("1.4.7-15"));
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn target_is_a_release_name() {
        assert!(["macos-arm64", "windows-x64", "linux-x64", "linux-arm64"].contains(&target()));
    }

    // --- staging -------------------------------------------------------------------------------

    use crate::paths::temp;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn package(build: &str) -> Vec<u8> {
        let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
        let exe = format!("opengym-server/opengym-server{}", std::env::consts::EXE_SUFFIX);
        for (path, data, mode) in [("opengym-server/build.txt", format!("{build}\n").into_bytes(), 0o644), (exe.as_str(), b"bin".to_vec(), 0o755)] {
            let mut h = tar::Header::new_gnu();
            h.set_path(path).unwrap();
            h.set_size(data.len() as u64);
            h.set_mode(mode);
            h.set_cksum();
            b.append(&h, data.as_slice()).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    /// Serves /pkg (cut to `send` bytes), /SHA256SUMS and /SHA256SUMS.sig; returns the release.
    fn serve(pkg: Vec<u8>, send: usize, signer: &Ed25519KeyPair) -> Release {
        let file = "openGym-Server-9.9.9-1-linux-x64.tar.gz".to_string();
        let sums = format!("{}  {file}\n", hex(&sha(&pkg))).into_bytes();
        let sig = signer.sign(&sums).as_ref().to_vec();
        let s = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", s.server_addr().to_ip().unwrap().port());
        std::thread::spawn(move || {
            for r in s.incoming_requests() {
                let body = match r.url() {
                    "/pkg" => pkg[..send].to_vec(),
                    "/SHA256SUMS" => sums.clone(),
                    "/SHA256SUMS.sig" => sig.clone(),
                    _ => vec![],
                };
                let _ = r.respond(tiny_http::Response::from_data(body));
            }
        });
        Release { build: "9.9.9-1".into(), target: "linux-x64".into(), file, package: format!("{base}/pkg"), sums: format!("{base}/SHA256SUMS"), sig: format!("{base}/SHA256SUMS.sig") }
    }

    fn staged_once(name: &str) -> (Paths, Result<(), String>) {
        let p = temp(name);
        let k = key();
        let pkg = package("9.9.9-1");
        let r = serve(pkg.clone(), pkg.len(), &k);
        let res = stage(&p, &r, k.public_key().as_ref());
        (p, res)
    }

    #[test]
    fn stage_checks_then_marks_ready() {
        let (p, res) = staged_once("stage-ok");
        assert_eq!(res, Ok(()));
        assert_eq!(ready(&p.root).as_deref(), Some("9.9.9-1"));
        assert!(p.root.join("update/9.9.9-1/opengym-server/build.txt").is_file());
        assert!(!p.root.join("update/openGym-Server-9.9.9-1-linux-x64.tar.gz").exists(), "package file left behind");
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn stage_refuses_bad_signature() {
        let p = temp("stage-badsig");
        let pkg = package("9.9.9-1");
        let r = serve(pkg.clone(), pkg.len(), &key());
        assert!(stage(&p, &r, key().public_key().as_ref()).is_err());
        assert!(!p.root.join("update").exists());
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn one_download_at_a_time() {
        let p = temp("stage-lock");
        let held = download_lock(&p.root).unwrap();
        assert_eq!(download_lock(&p.root).unwrap_err(), BUSY);
        // The icon's half-made copy stays while the command line's download waits its turn.
        fs::create_dir_all(p.root.join("update")).unwrap();
        fs::write(p.root.join("update").join("part"), "x").unwrap();
        let k = key();
        let pkg = package("9.9.9-1");
        let r = serve(pkg.clone(), pkg.len(), &k);
        assert_eq!(stage(&p, &r, k.public_key().as_ref()).unwrap_err(), BUSY);
        assert!(p.root.join("update").join("part").exists());
        assert!(!clear_stale(&p.root, Some("1.0.0-1")), "a download in progress isn't cleared");
        assert!(p.root.join("update").join("part").exists());
        assert!(wait_for_lock(&p.root, Duration::from_millis(300)).is_err());
        drop(held);
        assert!(clear_stale(&p.root, Some("1.0.0-1")));
        assert!(!p.root.join("update").exists());
        // An install waits for the copy that started it to let go.
        let held = download_lock(&p.root).unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        assert!(wait_for_lock(&p.root, Duration::from_secs(5)).is_ok(), "free again once the first is done");
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn stage_cut_download_leaves_nothing() {
        let p = temp("stage-cut");
        let k = key();
        let pkg = package("9.9.9-1");
        let r = serve(pkg.clone(), pkg.len() / 2, &k);
        assert!(stage(&p, &r, k.public_key().as_ref()).is_err());
        assert!(!p.root.join("update").exists());
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn stage_refuses_other_build() {
        let p = temp("stage-other");
        let k = key();
        let pkg = package("9.9.9-2");
        let r = serve(pkg.clone(), pkg.len(), &k);
        assert!(stage(&p, &r, k.public_key().as_ref()).is_err());
        assert_eq!(ready(&p.root), None);
        assert!(!p.root.join("update").exists());
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn staged_copy_found() {
        let (p, res) = staged_once("stage-found");
        res.unwrap();
        let dir = p.root.join("update").join("9.9.9-1");
        let q = Paths { resources: staged_resources(&dir, "linux-x64"), ..p.clone() };
        assert_eq!(q.resources, dir.join("opengym-server"));
        assert!(is_staged(&q) && !is_staged(&p));
        #[cfg(target_os = "linux")]
        assert_eq!(staged(&p), Some(q));
        assert_eq!(staged_resources(&dir, "macos-arm64"), dir.join("openGym Server.app").join("Contents").join("Resources"));
        assert_eq!(staged_resources(&dir, "windows-x64"), dir.join("openGym Server"));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn stale_rules() {
        let d = std::env::temp_dir().join(format!("ogs-stale-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        assert!(!stale(&d, Some("1.4.6-14")));
        fs::create_dir_all(d.join("update")).unwrap();
        assert!(stale(&d, Some("1.4.6-14")), "a folder without the marker is a broken download");
        fs::write(d.join("update").join("ready"), "1.4.6-14").unwrap();
        assert!(stale(&d, Some("1.4.6-14")), "already installed");
        fs::write(d.join("update").join("ready"), "1.4.7-15").unwrap();
        assert!(!stale(&d, Some("1.4.6-14")));
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn start_install_without_staged_copy() {
        let p = temp("install-gone");
        let e = start_install(&p).unwrap_err();
        assert!(e.contains("gone"), "{e}");
        assert!(!p.logs.join("update.log").exists());
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn can_replace_refuses_read_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("ogs-ro-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("app")).unwrap();
        fs::set_permissions(&d, fs::Permissions::from_mode(0o555)).unwrap();
        assert!(!can_replace(&d.join("app")));
        fs::set_permissions(&d, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(can_replace(&d.join("app")));
        assert!(!d.join("app.new").exists());
        fs::remove_dir_all(&d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn wait_gone_returns_when_done() {
        let log = std::env::temp_dir().join(format!("ogs-wait-{}.log", std::process::id()));
        let pid = crate::cmd::spawn_detached(Path::new("sleep"), &["1"], &log).unwrap();
        let t = std::time::Instant::now();
        assert!(wait_gone(pid, Duration::from_secs(30)));
        assert!(t.elapsed() < Duration::from_secs(5));
        let t = std::time::Instant::now();
        assert!(wait_gone(pid, Duration::from_secs(30)));
        assert!(t.elapsed() < Duration::from_secs(1));
        // Still running at the limit: false, so a hung icon can be stopped.
        let pid = crate::cmd::spawn_detached(Path::new("sleep"), &["30"], &log).unwrap();
        assert!(!wait_gone(pid, Duration::from_millis(300)));
        crate::cmd::kill(pid);
        assert!(wait_gone(pid, Duration::from_secs(5)), "killed");
        let _ = fs::remove_file(log);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unpack_reads_a_dmg() {
        let d = std::env::temp_dir().join(format!("ogs-dmg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        let res = d.join("src").join("openGym Server.app").join("Contents").join("Resources");
        fs::create_dir_all(&res).unwrap();
        fs::write(res.join("build.txt"), "9.9.9-1\n").unwrap();
        let dmg = d.join("p.dmg");
        let (src, dmg_s) = (d.join("src").to_string_lossy().into_owned(), dmg.to_string_lossy().into_owned());
        let made = |c: &str, a: &[&str]| cmd::capture(c, a, Duration::from_secs(120)).is_some_and(|r| r.0);
        assert!(made("diskutil", &["image", "create", "from", "--format", "ULFO", &src, &dmg_s]) || made("hdiutil", &["create", "-quiet", "-srcfolder", &src, "-format", "ULFO", &dmg_s]));
        unpack(&dmg, &d.join("out")).unwrap();
        assert!(staged_resources(&d.join("out"), "macos-arm64").join("build.txt").is_file());
        assert!(!d.join("out").join(".mnt").exists(), "still mounted");
        fs::remove_dir_all(&d).unwrap();
    }
}
