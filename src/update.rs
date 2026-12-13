//! Checks GitHub for a newer release of Trueglow and swaps the running executable for it.
//! The same way as VI Tools (github.com/jcnnik/vi-tools, src/update.rs).
use std::fs;
use std::io::Read;
use std::path::PathBuf;

use sha2::{Digest, Sha256};

pub const REPO: &str = "jcnnik/trueglow";
const ASSET_NAME: &str = "trueglow.exe";
const USER_AGENT: &str = concat!("trueglow/", env!("CARGO_PKG_VERSION"));
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct Release {
    pub version: String,
    pub notes: String,
    download: String,
    size: u64,
    sha256: String,
}

fn agent() -> &'static ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    // Mozilla's roots plus the Windows certificate store (proxies, antivirus TLS inspection).
    // ring, as ureq itself uses; aws-lc-rs would need a C toolchain to build.
    #[allow(deprecated)]
    AGENT.get_or_init(|| {
        let mut roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        let tls = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        ureq::AgentBuilder::new()
            .tls_config(std::sync::Arc::new(tls))
            .timeout_connect(std::time::Duration::from_secs(10))
            .build()
    })
}

/// The latest release if it is newer than this build and has an executable to install.
pub fn check() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let json = agent()
        .get(&url)
        .set("User-Agent", USER_AGENT)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())?;
    parse_release(&json, CURRENT_VERSION)
}

fn parse_release(json: &str, current: &str) -> Result<Option<Release>, String> {
    let v: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let tag = v["tag_name"].as_str().ok_or("release has no tag")?;
    if !is_newer(tag, current) {
        return Ok(None);
    }
    let Some(asset) = v["assets"].as_array().and_then(|a| a.iter().find(|a| a["name"] == ASSET_NAME)) else {
        return Ok(None);
    };
    // Without a checksum the download cannot be verified, so it is not offered.
    let Some(sha256) = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")) else {
        return Ok(None);
    };
    Ok(Some(Release {
        version: tag.trim_start_matches('v').to_owned(),
        notes: v["body"].as_str().unwrap_or_default().to_owned(),
        download: asset["browser_download_url"].as_str().ok_or("asset has no download URL")?.to_owned(),
        size: asset["size"].as_u64().ok_or("asset has no size")?,
        sha256: sha256.to_ascii_lowercase(),
    }))
}

/// Compares `major.minor.patch`; a leading `v` and suffixes like `-beta` are ignored.
fn is_newer(tag: &str, current: &str) -> bool {
    fn parse(v: &str) -> Option<[u64; 3]> {
        let core = v.trim().trim_start_matches('v').split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|p| p.parse::<u64>());
        let mut out = [0; 3];
        for slot in &mut out {
            *slot = parts.next().unwrap_or(Ok(0)).ok()?;
        }
        Some(out)
    }
    matches!((parse(tag), parse(current)), (Some(a), Some(b)) if a > b)
}

/// Downloads the release, checks size, file type and SHA-256, then puts it in place of the running
/// executable. Returns the path to start. `progress` gets values from 0 to 1.
pub fn install(release: &Release, progress: impl Fn(f32)) -> Result<PathBuf, String> {
    let response = agent().get(&release.download).set("User-Agent", USER_AGENT).call().map_err(|e| format!("download failed: {e}"))?;
    let mut reader = response.into_reader();
    let mut bytes = Vec::with_capacity(release.size as usize);
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk).map_err(|e| format!("download failed: {e}"))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() as u64 > release.size {
            return Err("download is larger than announced".into());
        }
        progress(bytes.len() as f32 / release.size as f32);
    }
    if bytes.len() as u64 != release.size || !bytes.starts_with(b"MZ") {
        return Err("download is incomplete or not a Windows program".into());
    }
    let hash: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if hash != release.sha256 {
        return Err("checksum mismatch, the download was not installed".into());
    }

    // Windows cannot overwrite a running .exe, but it can rename it.
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (new, old) = (exe.with_extension("new"), exe.with_extension("old"));
    fs::write(&new, &bytes).map_err(|e| format!("could not save the update: {e}"))?;
    let _ = fs::remove_file(&old);
    fs::rename(&exe, &old).map_err(|e| format!("could not replace the program: {e}"))?;
    if let Err(e) = fs::rename(&new, &exe) {
        let _ = fs::rename(&old, &exe); // put the working version back
        return Err(format!("could not replace the program: {e}"));
    }
    Ok(exe)
}

/// Removes the executable left behind by the previous update.
pub fn remove_old_version() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = fs::remove_file(exe.with_extension("old"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(is_newer("v1.0", "0.9.9"));
        assert!(is_newer("v0.10.0", "0.9.0"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("v0.0.9", "0.1.0"));
        assert!(!is_newer("nightly", "0.1.0"));
    }

    #[test]
    fn parses_release_json() {
        let json = r#"{"tag_name":"v0.2.0","body":"- New","html_url":"https://x/r",
            "assets":[{"name":"trueglow.zip","size":1},
                      {"name":"trueglow.exe","size":42,"digest":"sha256:ABC","browser_download_url":"https://x/trueglow.exe"}]}"#;
        let r = parse_release(json, "0.1.0").unwrap().unwrap();
        assert_eq!((r.version.as_str(), r.size, r.sha256.as_str()), ("0.2.0", 42, "abc"));
        assert!(parse_release(json, "0.2.0").unwrap().is_none());
        let no_digest = json.replace(r#","digest":"sha256:ABC""#, "");
        assert!(parse_release(&no_digest, "0.1.0").unwrap().is_none());
    }
}
