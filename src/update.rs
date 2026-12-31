use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};

const LATEST_RELEASE: &str = "https://github.com/OliseNS/huh/releases/latest/download";
const REPO_URL: &str = "https://github.com/OliseNS/huh";

pub(crate) fn run() -> Result<(), String> {
    let target = target_triple()
        .ok_or_else(|| format!("no release binary for this platform; see {REPO_URL}/releases"))?;
    let asset = asset_for_target(target);
    let current = env::current_exe()
        .map_err(|error| format!("failed to find the current executable: {error}"))?;

    println!("Downloading {asset} from the latest release...");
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

    println!("Updated {}", current.display());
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
}
