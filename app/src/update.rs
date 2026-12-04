// This app's own releases: find the newest, check its signature, download, stage, install.
use crate::settings::is_newer;
use serde_json::Value;
use std::io;
use std::path::Path;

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

pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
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
}
