use anyhow::{Context, Result};
use std::fs;
use std::io::{self, Write as _};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ufs2_rs::reader::{InodeInfo, Ufs2Reader};

pub fn extract_image(image: &Path, output_dir: &Path) -> Result<()> {
    let f = fs::File::open(image)
        .with_context(|| format!("failed to open {}", image.display()))?;

    let mut reader =
        Ufs2Reader::new(f).context("failed to read UFS2 image — is this a valid .ffpkg?")?;

    eprintln!("Reading filesystem tree...");
    let entries = reader.walk().context("failed to walk image")?;
    let total = entries.len();
    eprintln!("Found {} entries", total);

    fs::create_dir_all(output_dir)
        .with_context(|| format!("failed to create {}", output_dir.display()))?;

    let mut n_files = 0u64;
    let mut n_dirs = 0u64;
    let mut n_links = 0u64;

    for (i, entry) in entries.iter().enumerate() {
        eprint!("\r  Extracting... {:>6}/{}", i + 1, total);
        io::stderr().flush().ok();

        let dest = output_dir.join(&entry.path);

        if entry.info.is_dir() {
            fs::create_dir_all(&dest)
                .with_context(|| format!("failed to create directory {}", dest.display()))?;
            n_dirs += 1;
        } else if entry.info.is_file() {
            ensure_parent(&dest)?;
            let mut out = fs::File::create(&dest)
                .with_context(|| format!("failed to create {}", dest.display()))?;
            reader
                .read_file_to(entry.info.ino, &mut out)
                .with_context(|| format!("failed to extract {}", entry.path))?;
            apply_times(&out, &entry.info);
            restore_permissions(&dest, &entry.info);
            n_files += 1;
        } else if entry.info.is_symlink() {
            let target = reader
                .read_symlink(entry.info.ino)
                .with_context(|| format!("failed to read symlink {}", entry.path))?;
            let target_str = String::from_utf8_lossy(&target);
            ensure_parent(&dest)?;
            create_symlink(target_str.as_ref(), &dest)
                .with_context(|| format!("failed to create symlink {}", dest.display()))?;
            n_links += 1;
        }
        // Device/FIFO/socket nodes are silently skipped — not recreatable cross-platform.
    }

    eprintln!(
        "\r  Done — {} files, {} dirs, {} symlinks extracted  ",
        n_files, n_dirs, n_links
    );
    Ok(())
}

fn ensure_parent(path: &Path) -> Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)
            .with_context(|| format!("failed to create parent directory {}", p.display()))?;
    }
    Ok(())
}

fn to_systime(secs: i64) -> SystemTime {
    if secs >= 0 {
        UNIX_EPOCH + Duration::from_secs(secs as u64)
    } else {
        UNIX_EPOCH - Duration::from_secs(secs.unsigned_abs())
    }
}

fn apply_times(file: &fs::File, info: &InodeInfo) {
    let times = fs::FileTimes::new()
        .set_accessed(to_systime(info.atime))
        .set_modified(to_systime(info.mtime));
    let _ = file.set_times(times);
}

fn restore_permissions(path: &Path, info: &InodeInfo) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perm = fs::Permissions::from_mode((info.mode & 0o7777) as u32);
        let _ = fs::set_permissions(path, perm);
    }
    #[cfg(not(unix))]
    let _ = (path, info);
}

#[cfg(unix)]
fn create_symlink(target: &str, link: &Path) -> Result<()> {
    std::os::unix::fs::symlink(target, link)?;
    Ok(())
}

#[cfg(windows)]
fn create_symlink(target: &str, link: &Path) -> Result<()> {
    // Requires Developer Mode or elevated privileges on Windows.
    // Try file symlink first; directory symlinks would need a separate call.
    std::os::windows::fs::symlink_file(target, link)?;
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn create_symlink(target: &str, link: &Path) -> Result<()> {
    eprintln!(
        "  Warning: symlinks not supported on this platform — skipping {} -> {}",
        link.display(),
        target
    );
    Ok(())
}
