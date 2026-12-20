//! Silent auto-update from GitHub Releases, for the macOS app bundle.
//!
//! A plain thread (never the UI thread) checks the latest release at launch, after the Mac
//! wakes and every 10 minutes. Checks send the last ETag, so an unchanged release costs a
//! 304 that GitHub does not count against its rate limit. A newer release is downloaded,
//! its minisign signature is checked against the public key compiled in, and the bundle is
//! swapped in place: the next launch runs the new version.
//!
//! Network and unpacking go through macOS's own `/usr/bin/curl` and `/usr/bin/tar`, so the
//! app compiles no TLS or compression code.
//!
//! Off unless the build sets `DEVSPACE_UPDATE_PUBKEY` (the release workflow does), and off
//! outside an `.app` bundle (`cargo run`), so nothing unsigned is ever installed.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result, anyhow, ensure};

const REPO: &str = match option_env!("DEVSPACE_UPDATE_REPO") {
    Some(repo) => repo,
    None => "saihanhtet/devspace",
};
const PUBLIC_KEY: Option<&str> = option_env!("DEVSPACE_UPDATE_PUBKEY");
const CHECK_EVERY: Duration = Duration::from_secs(10 * 60);
/// Wall-clock time keeps running while the Mac sleeps, so ticking every minute and
/// comparing wall-clock time catches a wake within a minute.
const TICK: Duration = Duration::from_secs(60);
const APP_NAME: &str = "Devspace.app";

/// The Settings switch. Checks are skipped while it is off.
static ENABLED: AtomicBool = AtomicBool::new(true);

pub fn set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}

/// Whether this build can update itself at all (signed release build, running from a bundle).
pub fn available() -> bool {
    PUBLIC_KEY.is_some() && running_bundle().is_some()
}

pub fn start() {
    let Some(key) = PUBLIC_KEY else { return };
    let Some(bundle) = running_bundle() else { return };
    let asset = format!("Devspace-macos-{}.tar.gz", std::env::consts::ARCH);

    let spawned = std::thread::Builder::new().name("updater".into()).spawn(move || {
        let mut last_check: Option<SystemTime> = None;
        loop {
            let due = last_check.is_none_or(|t| t.elapsed().is_ok_and(|e| e >= CHECK_EVERY));
            if due && ENABLED.load(Ordering::Relaxed) {
                last_check = Some(SystemTime::now());
                match check_and_install(key, &asset, &bundle) {
                    Ok(Some(version)) => {
                        eprintln!("devspace: updated to {version}, runs on next launch");
                        return;
                    }
                    Ok(None) => {}
                    Err(err) => eprintln!("devspace: update check failed: {err:#}"),
                }
            }
            std::thread::sleep(TICK);
        }
    });
    if let Err(err) = spawned {
        eprintln!("devspace: updater did not start: {err}");
    }
}

/// `…/Devspace.app` when running from a bundle (`Contents/MacOS/devspace`).
fn running_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    let bundle = exe.parent()?.parent()?.parent()?;
    (bundle.extension()? == "app").then(|| bundle.to_path_buf())
}

fn check_and_install(key: &str, asset: &str, bundle: &Path) -> Result<Option<String>> {
    let work = std::env::temp_dir().join("devspace-update");
    fs::create_dir_all(&work)?;
    let etag = work.join("etag");
    let body = work.join("release.json");

    // `--etag-compare` sends If-None-Match; an unchanged release answers 304 with no body.
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let status = curl(&[
        "-sS",
        "-H", "Accept: application/vnd.github+json",
        "--etag-compare", path_str(&etag)?,
        "--etag-save", path_str(&etag)?,
        "-o", path_str(&body)?,
        "-w", "%{http_code}",
        &url,
    ])?;
    match status.trim() {
        "304" => return Ok(None),
        "200" => {}
        other => anyhow::bail!("GitHub answered {other}"),
    }
    // The ETag is saved before anything below can fail. Forget it on failure, or every later
    // check would answer 304 and this copy would never retry until the next release.
    let result = update_from(&body, key, asset, bundle, &work);
    if result.is_err() {
        _ = fs::remove_file(&etag);
    }
    result
}

fn update_from(body: &Path, key: &str, asset: &str, bundle: &Path, work: &Path) -> Result<Option<String>> {
    let release: serde_json::Value = serde_json::from_slice(&fs::read(body)?)?;

    let tag = release["tag_name"].as_str().context("release has no tag")?;
    let latest = semver::Version::parse(tag.trim_start_matches('v'))?;
    let current = semver::Version::parse(env!("CARGO_PKG_VERSION"))?;
    if latest <= current {
        return Ok(None);
    }

    let assets = release["assets"].as_array().context("release has no files")?;
    let url_of = |name: &str| {
        assets
            .iter()
            .find(|a| a["name"].as_str() == Some(name))
            .and_then(|a| a["browser_download_url"].as_str())
            .map(str::to_string)
    };
    let archive_url = url_of(asset).with_context(|| format!("release {tag} has no {asset}"))?;
    let signature_url = url_of(&format!("{asset}.minisig")).context("release is not signed")?;

    let archive = work.join(asset);
    curl(&["-fsSL", "-o", path_str(&archive)?, &archive_url])?;
    let signature = curl(&["-fsSL", &signature_url])?;
    verify(key, &fs::read(&archive)?, &signature)?;
    install(&archive, bundle, &latest)?;
    _ = fs::remove_file(&archive);
    Ok(Some(latest.to_string()))
}

/// Runs `/usr/bin/curl` with a 5-minute cap and returns what it printed.
fn curl(args: &[&str]) -> Result<String> {
    let output = Command::new("/usr/bin/curl")
        .args(["--max-time", "300", "-H", "User-Agent: devspace-updater"])
        .args(args)
        .output()?;
    ensure!(
        output.status.success(),
        "curl failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str().context("temp path is not UTF-8")
}

fn verify(key: &str, data: &[u8], signature: &str) -> Result<()> {
    let key = minisign_verify::PublicKey::from_base64(key).map_err(|e| anyhow!("bad public key: {e}"))?;
    let signature = minisign_verify::Signature::decode(signature).map_err(|e| anyhow!("bad signature file: {e}"))?;
    key.verify(data, &signature, false)
        .map_err(|e| anyhow!("signature does not match: {e}"))
}

/// Unpacks next to the bundle (same volume, so the renames are atomic), then swaps.
/// The running process keeps its mapped binary; the new bundle runs on the next launch.
fn install(archive: &Path, bundle: &Path, version: &semver::Version) -> Result<()> {
    let dir = bundle.parent().context("bundle has no folder")?;
    let staging = dir.join(format!(".devspace-update-{version}"));
    let old = dir.join(".devspace-old");
    _ = fs::remove_dir_all(&staging);
    _ = fs::remove_dir_all(&old);
    fs::create_dir_all(&staging)?;

    let result = (|| {
        // bsdtar refuses absolute paths and `..` by default.
        let status = Command::new("/usr/bin/tar")
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(&staging)
            .status()?;
        ensure!(status.success(), "could not unpack the update");
        let new_app = staging.join(APP_NAME);
        ensure!(new_app.join("Contents/MacOS/devspace").is_file(), "archive has no {APP_NAME}");
        fs::rename(bundle, &old)?;
        if let Err(err) = fs::rename(&new_app, bundle) {
            _ = fs::rename(&old, bundle);
            return Err(err.into());
        }
        Ok(())
    })();

    _ = fs::remove_dir_all(&staging);
    _ = fs::remove_dir_all(&old);
    result
}

#[cfg(test)]
mod tests {
    /// A real signature from the release key verifies, and tampered data does not.
    /// Run with `DEVSPACE_TEST_FILE=<file signed with minisign -S> cargo test -- --ignored`.
    #[test]
    #[ignore = "needs a file signed with the release key"]
    fn verifies_release_signature() {
        let key = include_str!("../devspace.pub").lines().last().unwrap();
        let file = std::env::var("DEVSPACE_TEST_FILE").unwrap();
        let data = std::fs::read(&file).unwrap();
        let signature = std::fs::read_to_string(format!("{file}.minisig")).unwrap();
        super::verify(key, &data, &signature).unwrap();
        let mut tampered = data.clone();
        tampered.push(0);
        assert!(super::verify(key, &tampered, &signature).is_err());
    }
}
