use std::cmp::Ordering;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use sha2::{Digest, Sha256};

const LATEST_RELEASE: &str = "https://github.com/OliseNS/huh/releases/latest/download";
const REPO_URL: &str = "https://github.com/OliseNS/huh";

pub(crate) fn run() -> Result<(), String> {
    let target = target_triple()
        .ok_or_else(|| format!("no release binary for this platform; see {REPO_URL}/releases"))?;
    let asset = asset_for_target(target);
    let current = env::current_exe()
        .map_err(|error| format!("failed to find the current executable: {error}"))?;
    let current_version = env!("CARGO_PKG_VERSION");
    let tag = latest_tag()?;
    match compare_versions(current_version, &tag) {
        Some(Ordering::Greater) => {
            println!(
                "huh {current_version} is newer than the latest release ({tag}); nothing to do"
            );
            return Ok(());
        }
        Some(Ordering::Equal) => {
            println!("huh {current_version} is already the latest version ({tag})");
            return Ok(());
        }
        _ => {}
    }

    println!("Downloading {asset} ({tag}) from the latest release...");
    let archive = download(&format!("{LATEST_RELEASE}/{asset}"))?;
    let sums = download(&format!("{LATEST_RELEASE}/sha256sums.txt"))?;
    let sums = String::from_utf8(sums)
        .map_err(|_| "latest release returned a malformed sha256sums.txt".to_string())?;
    let expected = checksum_for(&sums, &asset)
        .ok_or_else(|| format!("no checksum for {asset} in the latest release"))?;
    if sha256_hex(&archive) != expected {
        return Err(format!("checksum verification failed for {asset}"));
    }

    let work = env::temp_dir().join(format!("huh-update-{}", std::process::id()));
    let result = install_archive(&archive, &asset, target, &work, &current);
    let _ = fs::remove_dir_all(&work);
    result?;

    println!(
        "Updated {} from {} to {}",
        current.display(),
        current_version,
        tag
    );
    print_release_notes(current_version, &tag);
    Ok(())
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let agent = crate::api::agent();
    let mut response = agent
        .get(url)
        .call()
        .map_err(|error| format!("failed to download {url}: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "failed to download {url}: HTTP {}",
            response.status()
        ));
    }
    response
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_vec()
        .map_err(|error| format!("failed to download {url}: {error}"))
}

fn print_release_notes(previous_version: &str, tag: &str) {
    let notes = fetch_changelog_section(tag).unwrap_or_else(|_| {
        format!(
            "Full Changelog: https://github.com/OliseNS/huh/compare/v{}...{}",
            previous_version, tag
        )
    });
    println!("\nWhat's new in {tag}:\n{notes}");
}

fn fetch_changelog_section(tag: &str) -> Result<String, String> {
    let url = format!("https://raw.githubusercontent.com/OliseNS/huh/{tag}/CHANGELOG.md");
    let bytes = download(&url)?;
    let text = String::from_utf8(bytes).map_err(|_| "changelog is not valid UTF-8".to_string())?;
    extract_changelog_section(&text, tag).ok_or_else(|| format!("no changelog section for {tag}"))
}

fn extract_changelog_section(text: &str, tag: &str) -> Option<String> {
    let version = tag.strip_prefix('v').unwrap_or(tag);
    let start = text.find(&format!("## [{version}]"))?;
    let section = &text[start..];
    let end = section[1..]
        .find("\n## [")
        .map(|index| index + 1)
        .unwrap_or(section.len());
    let body = section[..end]
        .lines()
        .skip(1)
        .collect::<Vec<_>>()
        .join("\n");
    let body = body.trim();
    (!body.is_empty()).then(|| body.to_string())
}

fn latest_tag() -> Result<String, String> {
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let url = format!("{REPO_URL}/releases/latest");
    let response = agent
        .head(&url)
        .call()
        .map_err(|error| format!("failed to determine the latest version: {error}"))?;
    if !response.status().is_redirection() {
        return Err(format!(
            "failed to determine the latest version: HTTP {}",
            response.status()
        ));
    }
    let location = response
        .headers()
        .get(ureq::http::header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| "failed to determine the latest version: no redirect".to_string())?;
    tag_from_location(location)
        .ok_or_else(|| "failed to determine the latest version: malformed redirect".to_string())
}

fn tag_from_location(location: &str) -> Option<String> {
    let tag = location.rsplit("/tag/").next()?;
    let tag = tag.trim().trim_end_matches('/');
    (!tag.is_empty() && !tag.contains('/')).then(|| tag.to_string())
}

fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let version = version.strip_prefix('v').unwrap_or(version);
    let mut parts = version.split('.');
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

fn compare_versions(current: &str, latest_tag: &str) -> Option<Ordering> {
    Some(parse_version(current)?.cmp(&parse_version(latest_tag)?))
}

fn install_archive(
    archive: &[u8],
    asset: &str,
    target: &str,
    work: &Path,
    current: &Path,
) -> Result<(), String> {
    let _ = fs::remove_dir_all(work);
    fs::create_dir_all(work)
        .map_err(|error| format!("failed to create {}: {error}", work.display()))?;
    let archive_path = work.join(asset);
    fs::write(&archive_path, archive)
        .map_err(|error| format!("failed to write {}: {error}", archive_path.display()))?;

    extract(&archive_path, work)?;

    let built = extracted_binary(work, target);
    if !built.is_file() {
        return Err("downloaded release archive did not contain a huh binary".to_string());
    }
    replace(&built, current)
}

#[cfg(windows)]
fn extract(archive: &Path, work: &Path) -> Result<(), String> {
    let archive = archive
        .to_str()
        .ok_or_else(|| "archive path is not valid UTF-8".to_string())?;
    let work = work
        .to_str()
        .ok_or_else(|| "extraction path is not valid UTF-8".to_string())?;
    let tar = Command::new("tar")
        .args(["-xf", archive, "-C", work])
        .status();
    if matches!(tar, Ok(status) if status.success()) {
        return Ok(());
    }
    let script =
        format!("Expand-Archive -LiteralPath '{archive}' -DestinationPath '{work}' -Force");
    let powershell = Command::new("powershell")
        .arg("-NoProfile")
        .arg("-Command")
        .arg(&script)
        .status()
        .map_err(|error| format!("failed to extract release archive: {error}"))?;
    if powershell.success() {
        Ok(())
    } else {
        Err("failed to extract release archive".to_string())
    }
}

#[cfg(not(windows))]
fn extract(archive: &Path, work: &Path) -> Result<(), String> {
    let archive = archive
        .to_str()
        .ok_or_else(|| "archive path is not valid UTF-8".to_string())?;
    let work = work
        .to_str()
        .ok_or_else(|| "extraction path is not valid UTF-8".to_string())?;
    let status = Command::new("tar")
        .args(["-xzf", archive, "-C", work])
        .status()
        .map_err(|error| format!("failed to run tar: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("failed to extract release archive".to_string())
    }
}

fn extracted_binary(work: &Path, target: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let _ = target;
        work.join(exe_name())
    }
    #[cfg(not(windows))]
    {
        work.join(format!("huh-{target}")).join(exe_name())
    }
}

fn target_triple() -> Option<&'static str> {
    Some(match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("linux", "arm") if cfg!(target_feature = "v7") => "armv7-unknown-linux-musleabihf",
        ("linux", "x86") if cfg!(target_pointer_width = "32") => "i686-unknown-linux-musl",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", "x86") if cfg!(target_pointer_width = "32") => "i686-pc-windows-msvc",
        _ => return None,
    })
}

fn asset_for_target(target: &str) -> String {
    if cfg!(windows) {
        format!("huh-{target}.zip")
    } else {
        format!("huh-{target}.tar.gz")
    }
}

fn checksum_for(sums: &str, asset: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let mut fields = line.split_whitespace();
        let hash = fields.next()?;
        (fields.next() == Some(asset)).then(|| hash.to_ascii_lowercase())
    })
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn replace(built: &Path, current: &Path) -> Result<(), String> {
    let dir = current.parent().ok_or_else(|| {
        format!(
            "cannot find the install directory for {}",
            current.display()
        )
    })?;
    let temp = dir.join(format!(".{}.{}.tmp", exe_name(), std::process::id()));

    fs::copy(built, &temp)
        .map_err(|error| format!("failed to copy {}: {error}", built.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o755))
            .map_err(|error| format!("failed to set permissions on {}: {error}", temp.display()))?;
    }

    #[cfg(windows)]
    {
        // A running executable cannot be overwritten in place, so move it
        // aside first and restore it if installing the new binary fails.
        let backup = dir.join(format!(".{}.old-{}.tmp", exe_name(), std::process::id()));
        if let Err(error) = fs::rename(current, &backup) {
            let _ = fs::remove_file(&temp);
            return Err(format!(
                "failed to move {} aside: {error}",
                current.display()
            ));
        }
        if let Err(error) = fs::rename(&temp, current) {
            let _ = fs::rename(&backup, current);
            let _ = fs::remove_file(&temp);
            return Err(format!("failed to replace {}: {error}", current.display()));
        }
        let _ = fs::remove_file(&backup);
        return Ok(());
    }

    #[cfg(not(windows))]
    fs::rename(&temp, current).map_err(|error| {
        let _ = fs::remove_file(&temp);
        format!("failed to replace {}: {error}", current.display())
    })
}

fn exe_name() -> &'static str {
    if cfg!(windows) { "huh.exe" } else { "huh" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_match_release_assets() {
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        {
            assert_eq!(target_triple(), Some("x86_64-unknown-linux-musl"));
            assert_eq!(
                asset_for_target(target_triple().unwrap()),
                "huh-x86_64-unknown-linux-musl.tar.gz"
            );
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            assert_eq!(target_triple(), Some("x86_64-pc-windows-msvc"));
            assert_eq!(
                asset_for_target(target_triple().unwrap()),
                "huh-x86_64-pc-windows-msvc.zip"
            );
        }
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            assert_eq!(target_triple(), Some("aarch64-apple-darwin"));
            assert_eq!(
                asset_for_target(target_triple().unwrap()),
                "huh-aarch64-apple-darwin.tar.gz"
            );
        }
    }

    #[test]
    fn archive_extension_matches_the_os() {
        let asset = asset_for_target("x86_64-unknown-linux-musl");
        if cfg!(windows) {
            assert!(asset.ends_with(".zip"), "{asset}");
        } else {
            assert!(asset.ends_with(".tar.gz"), "{asset}");
        }
    }

    #[test]
    fn checksum_lookup_picks_the_matching_asset() {
        let sums = "AAAA  huh-aarch64-unknown-linux-musl.tar.gz\nBBbb  huh-x86_64-unknown-linux-musl.tar.gz\n";
        assert_eq!(
            checksum_for(sums, "huh-x86_64-unknown-linux-musl.tar.gz").as_deref(),
            Some("bbbb")
        );
        assert_eq!(checksum_for(sums, "huh-missing.tar.gz"), None);
    }

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn tag_extraction_from_release_redirect() {
        assert_eq!(
            tag_from_location("https://github.com/OliseNS/huh/releases/tag/v0.2.1").as_deref(),
            Some("v0.2.1")
        );
        assert_eq!(
            tag_from_location("https://github.com/OliseNS/huh/releases"),
            None
        );
        assert_eq!(
            tag_from_location("https://github.com/OliseNS/huh/releases/tag/"),
            None
        );
    }

    #[test]
    fn version_comparison_handles_equal_newer_and_older() {
        assert_eq!(compare_versions("0.2.1", "v0.2.1"), Some(Ordering::Equal));
        assert_eq!(compare_versions("0.2.2", "v0.2.1"), Some(Ordering::Greater));
        assert_eq!(compare_versions("0.2.0", "v0.2.1"), Some(Ordering::Less));
        assert_eq!(compare_versions("0.1.9", "v0.2.0"), Some(Ordering::Less));
        assert_eq!(compare_versions("0.2", "v0.2.1"), None);
    }

    #[test]
    fn extracts_the_matching_changelog_section() {
        let text = "# Changelog\n\n## [1.2.1] - 2026-12-31\n\n### Added\n\n- New thing.\n\n## [1.2.0] - 2026-12-31\n\n### Added\n\n- Older thing.\n";
        assert_eq!(
            extract_changelog_section(text, "v1.2.1").as_deref(),
            Some("### Added\n\n- New thing.")
        );
        assert_eq!(
            extract_changelog_section(text, "1.2.0").as_deref(),
            Some("### Added\n\n- Older thing.")
        );
        assert_eq!(extract_changelog_section(text, "v9.9.9"), None);
    }
}
