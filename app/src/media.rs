// openGym's exercise pictures: not shipped (their licence is for openGym only), downloaded from
// openGym's GitHub on first run and again only when the media folder changed upstream.
use crate::paths::Paths;
use flate2::read::GzDecoder;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path};
use std::time::{Duration, Instant};

const MARK: &str = ".openGym-tree";
const NET: &str = "The download from GitHub failed. Check the internet connection and try again.";

/// The package's `media-source.txt`: "commit=<sha>\ntree=<sha>". Hex only: it goes into a URL.
pub fn media_source(text: &str) -> Option<(String, String)> {
    let hex = |key: &str| {
        let v = text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))?;
        (v.len() >= 7 && v.chars().all(|c| c.is_ascii_hexdigit())).then(|| v.to_string())
    };
    Some((hex("commit")?, hex("tree")?))
}

pub fn media_needed(installed: Option<&str>, wanted: Option<&str>) -> bool {
    wanted.is_some() && installed != wanted
}

/// The media folder's git tree, written after the last picture.
pub fn installed_media(p: &Paths) -> Option<String> {
    fs::read_to_string(p.media().join(MARK)).ok().map(|t| t.trim().to_string())
}

/// Streams openGym's archive at `commit` from `<url_base>/DuarteSantos8/openGym/tar.gz/<commit>`
/// (real base: https://codeload.github.com), keeps only catalogue/media and swaps it in. Any
/// failure keeps the old pictures and the old marker, so the next start tries again.
// shortcut: GitHub has no single-folder download, so the whole archive comes down once.
pub fn download_media(p: &Paths, commit: &str, tree: &str, url_base: &str, report: &mut dyn FnMut(String)) -> Result<(), String> {
    let tmp = p.root.join(".media-download");
    let out = tmp.join("media");
    let _ = fs::remove_dir_all(&tmp);
    let result = unpack(&out, &format!("{url_base}/DuarteSantos8/openGym/tar.gz/{commit}"), report).and_then(|()| swap_in(p, &out, tree));
    let _ = fs::remove_dir_all(&tmp);
    result
}

fn saving(e: io::Error) -> String {
    format!("Couldn't save the pictures: {e}")
}

fn unpack(out: &Path, url: &str, report: &mut dyn FnMut(String)) -> Result<(), String> {
    fs::create_dir_all(out).map_err(saving)?;
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(20))).timeout_global(Some(Duration::from_secs(3600))).build().into();
    let body = agent.get(url).call().map_err(|_| NET.to_string())?.into_body().into_reader();
    let mut gz = GzDecoder::new(Counted { inner: body, bytes: 0, said: None, report });
    let mut tar = tar::Archive::new(&mut gz);
    for entry in tar.entries().map_err(|_| NET.to_string())? {
        let mut e = entry.map_err(|_| NET.to_string())?;
        let path = e.path().map_err(|_| NET.to_string())?.into_owned();
        if path.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err("The download had a file outside the pictures folder, so it was not used.".into());
        }
        // openGym-<commit>/catalogue/media/<rest>
        let Ok(rest) = path.components().skip(1).collect::<std::path::PathBuf>().strip_prefix("catalogue/media").map(Path::to_path_buf) else { continue };
        let dest = out.join(rest);
        match e.header().entry_type() {
            tar::EntryType::Directory => fs::create_dir_all(&dest).map_err(saving)?,
            tar::EntryType::Regular => {
                fs::create_dir_all(dest.parent().unwrap_or(out)).map_err(saving)?;
                let mut f = fs::File::create(&dest).map_err(saving)?;
                // A read error here is the network; a write error the disk. Both stop the download.
                io::copy(&mut e, &mut f).map_err(|_| NET.to_string())?;
            }
            _ => {} // links: never needed for pictures, and they could point anywhere
        }
    }
    // Read to the end, so a cut-off download fails the gzip length and checksum check.
    io::copy(&mut gz, &mut io::sink()).map_err(|_| NET.to_string())?;
    if !out.join("still").is_dir() || !out.join("clip").is_dir() {
        return Err("The download didn't contain the exercise pictures.".into());
    }
    Ok(())
}

fn swap_in(p: &Paths, out: &Path, tree: &str) -> Result<(), String> {
    let (media, old) = (p.media(), p.root.join("exercise-media.old"));
    let _ = fs::remove_dir_all(&old);
    let _ = fs::remove_file(out.join(MARK));
    if media.exists() {
        fs::rename(&media, &old).map_err(saving)?;
    }
    if let Err(e) = fs::rename(out, &media) {
        let _ = fs::rename(&old, &media);
        return Err(saving(e));
    }
    let _ = fs::remove_dir_all(&old);
    fs::write(media.join(MARK), tree).map_err(saving)
}

/// Counts the bytes as they arrive and says "N MB downloaded" about once a second.
struct Counted<'a, R> {
    inner: R,
    bytes: u64,
    said: Option<Instant>,
    report: &'a mut dyn FnMut(String),
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.bytes += n as u64;
        if self.said.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            self.said = Some(Instant::now());
            (self.report)(format!("{} MB downloaded", self.bytes / 1_000_000));
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::temp;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::fs;

    const C: &str = "2d70e026effc6602f513555166a97443520f0572";

    // A tar.gz like GitHub's: a global pax header, then everything under openGym-<commit>/.
    fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
        let mut pax = tar::Header::new_ustar();
        let comment = format!("52 comment={C}\n");
        pax.set_entry_type(tar::EntryType::XGlobalHeader);
        pax.set_path("pax_global_header").unwrap();
        pax.set_size(comment.len() as u64);
        pax.set_cksum();
        b.append(&pax, comment.as_bytes()).unwrap();
        for (path, data) in files {
            let mut h = tar::Header::new_gnu();
            // Written by hand: set_path() refuses "..", and the escape test needs it.
            h.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_entry_type(tar::EntryType::Regular);
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    fn media(extra: &[(&'static str, &'static [u8])]) -> Vec<u8> {
        let mut files: Vec<(&str, &[u8])> = vec![
            ("openGym-X/README.md", b"readme"),
            ("openGym-X/catalogue/exercises.json", b"{}"),
            ("openGym-X/catalogue/media/still/bench.webp", b"still"),
            ("openGym-X/catalogue/media/clip/bench.mp4", b"clip"),
        ];
        files.extend_from_slice(extra);
        archive(&files)
    }

    /// Serves `body` (cut to `send` bytes) at GitHub's archive path; returns the base URL.
    fn github(body: Vec<u8>, send: usize) -> String {
        let s = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", s.server_addr().to_ip().unwrap().port());
        std::thread::spawn(move || {
            for r in s.incoming_requests() {
                let ok = r.url() == format!("/DuarteSantos8/openGym/tar.gz/{C}");
                let reply = if ok { tiny_http::Response::from_data(body[..send].to_vec()) } else { tiny_http::Response::from_data(vec![]).with_status_code(404) };
                let _ = r.respond(reply);
            }
        });
        base
    }

    fn old_media(p: &Paths) {
        fs::create_dir_all(p.media().join("still")).unwrap();
        fs::write(p.media().join("still").join("old.webp"), "old").unwrap();
        fs::write(p.media().join(".openGym-tree"), "0ldtree\n").unwrap();
    }

    fn assert_old_kept(p: &Paths) {
        assert_eq!(fs::read_to_string(p.media().join("still").join("old.webp")).unwrap(), "old");
        assert_eq!(installed_media(p).as_deref(), Some("0ldtree"));
        assert!(!p.root.join(".media-download").exists(), "temp folder left behind");
        assert!(!p.root.join("exercise-media.old").exists());
    }

    #[test]
    fn source_rejects_non_hex() {
        let ok = format!("commit={C}\r\ntree=e7650a1\r\n");
        assert_eq!(media_source(&ok), Some((C.to_string(), "e7650a1".to_string())));
        assert_eq!(media_source("commit=2d70e02z\ntree=e7650a1\n"), None);
        assert_eq!(media_source("commit=2d70e0\ntree=e7650a1\n"), None, "under 7 characters");
        assert_eq!(media_source(&format!("commit={C}\n")), None);
        assert_eq!(media_source("commit=../../evil\ntree=e7650a1"), None);
        assert!(media_needed(None, Some("e7650a1")));
        assert!(media_needed(Some("0ldtree"), Some("e7650a1")));
        assert!(!media_needed(Some("e7650a1"), Some("e7650a1")));
        assert!(!media_needed(Some("e7650a1"), None));
    }

    #[test]
    fn keeps_only_media() {
        let p = temp("media-keep");
        old_media(&p);
        let body = media(&[]);
        let base = github(body.clone(), body.len());
        let mut said = Vec::new();
        download_media(&p, C, "e7650a1", &base, &mut |s| said.push(s)).unwrap();
        assert_eq!(fs::read_to_string(p.media().join("still").join("bench.webp")).unwrap(), "still");
        assert_eq!(fs::read_to_string(p.media().join("clip").join("bench.mp4")).unwrap(), "clip");
        assert!(!p.media().join("still").join("old.webp").exists(), "old pictures replaced");
        assert!(!p.media().join("README.md").exists() && !p.media().join("catalogue").exists());
        assert!(!p.root.join("README.md").exists() && !p.root.join("openGym-X").exists());
        assert_eq!(installed_media(&p).as_deref(), Some("e7650a1"));
        assert!(said.iter().any(|s| s.ends_with("MB downloaded")), "{said:?}");
        assert!(!p.root.join(".media-download").exists() && !p.root.join("exercise-media.old").exists());
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn rejects_path_escape() {
        let p = temp("media-escape");
        old_media(&p);
        for bad in ["openGym-X/catalogue/media/../../../escaped.txt", "/tmp/ogs-escaped.txt"] {
            let body = media(&[(bad, b"evil")]);
            let base = github(body.clone(), body.len());
            assert!(download_media(&p, C, "e7650a1", &base, &mut |_| {}).is_err(), "{bad}");
            assert_old_kept(&p);
            assert!(!p.root.join("escaped.txt").exists() && !std::path::Path::new("/tmp/ogs-escaped.txt").exists());
        }
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn marker_written_last() {
        let p = temp("media-marker");
        // No clip folder: not the pictures; nothing installed and no marker.
        let partial = archive(&[("openGym-X/catalogue/media/still/a.webp", b"a")]);
        let base = github(partial.clone(), partial.len());
        assert_eq!(download_media(&p, C, "e7650a1", &base, &mut |_| {}), Err("The download didn't contain the exercise pictures.".into()));
        assert!(!p.media().exists());
        assert_eq!(installed_media(&p), None);
        // A marker inside the archive never stands in for ours.
        let body = media(&[("openGym-X/catalogue/media/.openGym-tree", b"fake")]);
        let base = github(body.clone(), body.len());
        download_media(&p, C, "e7650a1", &base, &mut |_| {}).unwrap();
        assert_eq!(installed_media(&p).as_deref(), Some("e7650a1"));
        // GitHub not answering: the plain-words reason.
        let err = download_media(&p, "abcdef0", "e7650a1", &base, &mut |_| {}).unwrap_err();
        assert_eq!(err, "The download from GitHub failed. Check the internet connection and try again.");
        assert_eq!(installed_media(&p).as_deref(), Some("e7650a1"));
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn truncated_download_keeps_old_media() {
        let p = temp("media-cut");
        old_media(&p);
        // Big enough that the cut lands inside the compressed pictures.
        let noise: Vec<u8> = (0..400_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        let noise: &'static [u8] = noise.leak();
        let body = media(&[("openGym-X/catalogue/media/still/big.webp", noise)]);
        for cut in [body.len() / 2, body.len() - 4] {
            let base = github(body.clone(), cut);
            assert!(download_media(&p, C, "e7650a1", &base, &mut |_| {}).is_err(), "cut at {cut} of {}", body.len());
            assert_old_kept(&p);
        }
        fs::remove_dir_all(&p.root).unwrap();
    }
}
