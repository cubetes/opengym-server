// On-demand download, SHA-512 verification, and removal of the optional Claude Code runtime
// (@anthropic-ai/claude-agent-sdk), kept outside data/ so daily backups never copy it.
use crate::paths::Paths;
use flate2::read::GzDecoder;
use ring::digest::{Context, SHA512};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PkgSpec {
    pub name: String,
    pub url: String,
    pub integrity: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub version: String,
    pub sdk: PkgSpec,
    pub platforms: HashMap<String, PkgSpec>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum RuntimeState {
    Unsupported { reason: String },
    Unavailable,
    NotInstalled { wanted: String },
    Installed { version: String },
    UpdateAvailable { installed: String, wanted: String },
}

pub fn platform_key() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("darwin-arm64")
    } else if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        Some("win32-x64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux-x64")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("linux-arm64")
    } else {
        None
    }
}

pub fn unsupported_reason() -> Option<&'static str> {
    if cfg!(target_os = "linux") {
        Some("On Linux, openGym only runs the Claude Code runtime as root with a separate coach user, so this user service cannot use it.")
    } else if platform_key().is_none() {
        Some("The Claude Code runtime is not available for this system architecture.")
    } else {
        None
    }
}

pub fn status(p: &Paths) -> RuntimeState {
    status_for(p, unsupported_reason(), platform_key())
}

fn status_for(p: &Paths, unsupported: Option<&str>, plat: Option<&str>) -> RuntimeState {
    if let Some(reason) = unsupported {
        return RuntimeState::Unsupported { reason: reason.to_string() };
    }
    let Some(plat) = plat else {
        return RuntimeState::Unsupported { reason: "The Claude Code runtime is not available for this system architecture.".into() };
    };
    let Ok(manifest) = read_manifest(p) else {
        return RuntimeState::Unavailable;
    };
    if !manifest.platforms.contains_key(plat) {
        return RuntimeState::Unavailable;
    }
    let dir = p.coach_runtime();
    let sdk_pkg = dir.join("node_modules").join("@anthropic-ai").join("claude-agent-sdk").join("package.json");
    let installed = fs::read_to_string(dir.join(".version")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    match installed {
        Some(v) if sdk_pkg.is_file() && v == manifest.version => RuntimeState::Installed { version: v },
        Some(v) if sdk_pkg.is_file() => RuntimeState::UpdateAvailable { installed: v, wanted: manifest.version },
        _ => RuntimeState::NotInstalled { wanted: manifest.version },
    }
}

pub fn read_manifest(p: &Paths) -> Result<Manifest, String> {
    let path = p.claude_runtime_manifest();
    let text = fs::read_to_string(&path).map_err(|_| "This build has no Claude Code runtime manifest.".to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("Couldn't read {}: {e}", path.display()))
}

pub fn install(p: &Paths, report: &mut dyn FnMut(String)) -> Result<String, String> {
    if let Some(reason) = unsupported_reason() {
        return Err(reason.to_string());
    }
    let plat = platform_key().ok_or_else(|| "The Claude Code runtime is not available for this system architecture.".to_string())?;
    let manifest = read_manifest(p)?;
    install_from(p, &manifest, plat, false, report)
}

fn install_from(p: &Paths, manifest: &Manifest, plat: &str, allow_loopback: bool, report: &mut dyn FnMut(String)) -> Result<String, String> {
    let plat_pkg = manifest.platforms.get(plat).ok_or_else(|| format!("No Claude Code runtime package for {plat}."))?;
    for pkg in [&manifest.sdk, plat_pkg] {
        let ok_url = pkg.url.starts_with("https://") || (allow_loopback && pkg.url.starts_with("http://127.0.0.1:"));
        if !ok_url {
            return Err(format!("Refusing non-HTTPS package URL for {}.", pkg.name));
        }
        pkg_rel_path(&pkg.name)?;
    }

    fs::create_dir_all(&p.root).map_err(|e| format!("Couldn't prepare {}: {e}", p.root.display()))?;
    let stage = p.root.join(".coach-runtime-staging");
    let _ = fs::remove_dir_all(&stage);
    let res = (|| -> Result<String, String> {
        let nm = stage.join("node_modules");
        fs::create_dir_all(&nm).map_err(saving)?;
        for (i, pkg) in [&manifest.sdk, plat_pkg].iter().enumerate() {
            report(format!("Downloading {} ({}/2)…", pkg.name, i + 1));
            let tgz_path = stage.join(format!("pkg-{i}.tgz"));
            let got = download_and_hash(&pkg.url, &tgz_path, report)?;
            if got != pkg.integrity {
                return Err(format!("{} failed the SHA-512 check.", pkg.name));
            }
            report(format!("Unpacking {}…", pkg.name));
            let dest = nm.join(pkg_rel_path(&pkg.name)?);
            let f = fs::File::open(&tgz_path).map_err(saving)?;
            unpack_tgz(f, &dest)?;
            let _ = fs::remove_file(&tgz_path);
        }
        fs::write(stage.join(".version"), format!("{}\n", manifest.version)).map_err(saving)?;
        swap_in(p, &stage)?;
        Ok(manifest.version.clone())
    })();
    let _ = fs::remove_dir_all(&stage);
    res
}

pub fn remove(p: &Paths) -> Result<(), String> {
    let dir = p.coach_runtime();
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("Couldn't remove {}: {e}", dir.display()))?;
    }
    Ok(())
}

fn pkg_rel_path(name: &str) -> Result<PathBuf, String> {
    let rel = Path::new(name);
    if name.is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(format!("Invalid package name: {name}"));
    }
    Ok(rel.to_path_buf())
}

fn saving(e: io::Error) -> String {
    format!("Couldn't save the Claude Code runtime: {e}")
}

fn download_and_hash(url: &str, dest: &Path, report: &mut dyn FnMut(String)) -> Result<String, String> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(20))).timeout_global(Some(Duration::from_secs(3600))).build().into();
    let resp = agent.get(url).call().map_err(|e| format!("Download failed: {e}"))?;
    let mut reader = resp.into_body().into_reader();
    let mut file = fs::File::create(dest).map_err(saving)?;
    let mut ctx = Context::new(&SHA512);
    let mut buf = [0u8; 64 * 1024];
    let mut bytes = 0u64;
    let mut said: Option<Instant> = None;
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Download failed: {e}"))?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(saving)?;
        bytes += n as u64;
        if said.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            said = Some(Instant::now());
            if bytes >= 1_000_000 {
                report(format!("{} MB downloaded", bytes / 1_000_000));
            }
        }
    }
    file.flush().map_err(saving)?;
    file.seek(SeekFrom::Start(0)).map_err(saving)?;
    let digest = ctx.finish();
    Ok(format!("sha512-{}", base64_encode(digest.as_ref())))
}

fn unpack_tgz<R: Read>(reader: R, dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(saving)?;
    let mut gz = GzDecoder::new(reader);
    let mut archive = tar::Archive::new(&mut gz);
    for entry in archive.entries().map_err(|e| format!("Couldn't read package archive: {e}"))? {
        let mut e = entry.map_err(|e| format!("Couldn't read package archive: {e}"))?;
        let path = e.path().map_err(|e| format!("Couldn't read package archive: {e}"))?.into_owned();
        if path.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err("Package archive contains an unsafe path.".into());
        }
        let mut comps = path.components();
        let Some(first) = comps.next() else { continue };
        let _ = first; // npm tarballs pack everything under a top-level folder (usually `package/`).
        let rest: PathBuf = comps.collect();
        if rest.as_os_str().is_empty() {
            continue;
        }
        let out = dest.join(&rest);
        match e.header().entry_type() {
            tar::EntryType::Directory => fs::create_dir_all(&out).map_err(saving)?,
            tar::EntryType::Regular => {
                fs::create_dir_all(out.parent().unwrap_or(dest)).map_err(saving)?;
                let mode = e.header().mode().unwrap_or(0o644);
                let mut f = fs::File::create(&out).map_err(saving)?;
                io::copy(&mut e, &mut f).map_err(saving)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let perm = if (mode & 0o111) != 0 { 0o755 } else { 0o644 };
                    fs::set_permissions(&out, fs::Permissions::from_mode(perm)).map_err(saving)?;
                }
                #[cfg(not(unix))]
                let _ = mode;
            }
            _ => {}
        }
    }
    io::copy(&mut gz, &mut io::sink()).map_err(|e| format!("Couldn't read package archive: {e}"))?;
    Ok(())
}

fn swap_in(p: &Paths, stage: &Path) -> Result<(), String> {
    let (live, old) = (p.coach_runtime(), p.root.join("coach-runtime.old"));
    let _ = fs::remove_dir_all(&old);
    if live.exists() {
        fs::rename(&live, &old).map_err(saving)?;
    }
    if let Err(e) = fs::rename(stage, &live) {
        if old.exists() {
            let _ = fs::rename(&old, &live);
        }
        return Err(saving(e));
    }
    let _ = fs::remove_dir_all(&old);
    Ok(())
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as usize;
        let b1 = chunk.get(1).copied().unwrap_or(0) as usize;
        let b2 = chunk.get(2).copied().unwrap_or(0) as usize;
        out.push(TABLE[b0 >> 2] as char);
        out.push(TABLE[((b0 & 0x03) << 4) | (b1 >> 4)] as char);
        out.push(if chunk.len() > 1 { TABLE[((b1 & 0x0f) << 2) | (b2 >> 6)] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[b2 & 0x3f] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::temp;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn make_tgz(files: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut b = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
        for (path, data, mode) in files {
            let mut h = tar::Header::new_gnu();
            h.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            h.set_size(data.len() as u64);
            h.set_mode(*mode);
            h.set_entry_type(tar::EntryType::Regular);
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    fn sri_sha512(bytes: &[u8]) -> String {
        let d = ring::digest::digest(&SHA512, bytes);
        format!("sha512-{}", base64_encode(d.as_ref()))
    }

    #[test]
    fn base64_and_sha512_match_known_vector() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        // SHA-512("abc") in standard SRI base64
        assert_eq!(
            sri_sha512(b"abc"),
            "sha512-3a81oZNherrMQXNJriBBMRLm+k6JqX6iCp7u5ktV05ohkpkqJ0/BqDa6PCOj/uu9RU1EI2Q86A4qmslPpUyknw=="
        );
    }

    #[test]
    fn unpack_strips_top_dir_rejects_traversal_and_keeps_exec_bit() {
        let p = temp("crt-unpack");
        let good = make_tgz(&[
            ("package/package.json", b"{}", 0o644),
            ("package/claude", b"#!/bin/sh\necho ok\n", 0o755),
        ]);
        let dest = p.root.join("out");
        unpack_tgz(&good[..], &dest).unwrap();
        assert_eq!(fs::read(dest.join("package.json")).unwrap(), b"{}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let exec_mode = fs::metadata(dest.join("claude")).unwrap().permissions().mode() & 0o777;
            let json_mode = fs::metadata(dest.join("package.json")).unwrap().permissions().mode() & 0o777;
            assert_eq!(exec_mode, 0o755);
            assert_eq!(json_mode, 0o644);
        }

        let bad = make_tgz(&[("package/../escape", b"nope", 0o644)]);
        let err = unpack_tgz(&bad[..], &p.root.join("bad")).unwrap_err();
        assert!(err.contains("unsafe path"), "{err}");
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn install_status_update_and_remove_via_http() {
        let p = temp("crt-e2e");
        fs::create_dir_all(&p.resources).unwrap();
        assert_eq!(status_for(&p, None, Some("darwin-arm64")), RuntimeState::Unavailable);

        let sdk_tgz = make_tgz(&[
            ("package/package.json", br#"{"name":"@anthropic-ai/claude-agent-sdk","version":"0.3.302"}"#, 0o644),
            ("package/sdk.mjs", b"export const ok = true;\n", 0o644),
        ]);
        let plat_tgz = make_tgz(&[
            ("package/package.json", br#"{"name":"@anthropic-ai/claude-agent-sdk-darwin-arm64","version":"0.3.302"}"#, 0o644),
            ("package/claude", b"bin", 0o755),
        ]);

        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let (sdk_clone, plat_clone) = (sdk_tgz.clone(), plat_tgz.clone());
        let handle = std::thread::spawn(move || {
            for _ in 0..4 {
                let Ok(req) = server.recv() else { break };
                let body = match req.url() {
                    "/sdk.tgz" => sdk_clone.clone(),
                    "/plat.tgz" => plat_clone.clone(),
                    "/bad.tgz" => b"not-valid-tampered".to_vec(),
                    _ => Vec::new(),
                };
                let _ = req.respond(tiny_http::Response::from_data(body));
            }
        });

        let base = format!("http://{addr}");
        let mut manifest = Manifest {
            version: "0.3.302".into(),
            sdk: PkgSpec { name: "@anthropic-ai/claude-agent-sdk".into(), url: format!("{base}/sdk.tgz"), integrity: sri_sha512(&sdk_tgz) },
            platforms: HashMap::from([(
                "darwin-arm64".into(),
                PkgSpec { name: "@anthropic-ai/claude-agent-sdk-darwin-arm64".into(), url: format!("{base}/plat.tgz"), integrity: sri_sha512(&plat_tgz) },
            )]),
        };
        fs::write(p.claude_runtime_manifest(), serde_json::to_string(&manifest).unwrap()).unwrap();
        assert_eq!(status_for(&p, None, Some("darwin-arm64")), RuntimeState::NotInstalled { wanted: "0.3.302".into() });

        let mut msgs = Vec::new();
        let installed = install_from(&p, &manifest, "darwin-arm64", true, &mut |m| msgs.push(m)).unwrap();
        assert_eq!(installed, "0.3.302");
        assert!(!msgs.is_empty());
        assert_eq!(status_for(&p, None, Some("darwin-arm64")), RuntimeState::Installed { version: "0.3.302".into() });
        assert!(p.coach_runtime().join("node_modules/@anthropic-ai/claude-agent-sdk-darwin-arm64/claude").is_file());

        // Bumping the manifest version reports UpdateAvailable.
        manifest.version = "0.3.303".into();
        fs::write(p.claude_runtime_manifest(), serde_json::to_string(&manifest).unwrap()).unwrap();
        assert_eq!(
            status_for(&p, None, Some("darwin-arm64")),
            RuntimeState::UpdateAvailable { installed: "0.3.302".into(), wanted: "0.3.303".into() }
        );

        // Tampered tarball fails integrity check before touching the live runtime.
        let bad_manifest = Manifest {
            sdk: PkgSpec { url: format!("{base}/bad.tgz"), ..manifest.sdk.clone() },
            ..manifest.clone()
        };
        let err = install_from(&p, &bad_manifest, "darwin-arm64", true, &mut |_| {}).unwrap_err();
        assert!(err.contains("SHA-512"), "{err}");
        assert!(p.coach_runtime().join(".version").is_file());

        // Unsupported OS reports Unsupported.
        assert!(matches!(status_for(&p, Some("linux no"), Some("linux-x64")), RuntimeState::Unsupported { .. }));

        // Remove cleans up.
        remove(&p).unwrap();
        assert!(!p.coach_runtime().exists());
        assert_eq!(status_for(&p, None, Some("darwin-arm64")), RuntimeState::NotInstalled { wanted: "0.3.303".into() });
        // Idempotent second remove.
        remove(&p).unwrap();

        drop(handle);
        fs::remove_dir_all(&p.root).unwrap();
    }
}
