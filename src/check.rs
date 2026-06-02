use anyhow::Result;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};
use ufs2_rs::reader::Ufs2Reader;

use crate::format_size;

// ShadowMountPlus constant: sm_limits.h
const MAX_PARAM_JSON_SIZE: u64 = 1024 * 1024;

// ---------------------------------------------------------------------------
// Stability (mirrors sm_stability.c::is_path_stable_now)
// ---------------------------------------------------------------------------

fn path_age(path: &Path) -> Option<Duration> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;

    #[cfg(unix)]
    let most_recent = {
        use std::os::unix::fs::MetadataExt;
        let ctime_secs = meta.ctime();
        let ctime = if ctime_secs >= 0 {
            SystemTime::UNIX_EPOCH + Duration::from_secs(ctime_secs as u64)
        } else {
            SystemTime::UNIX_EPOCH
        };
        if mtime > ctime { mtime } else { ctime }
    };
    #[cfg(not(unix))]
    let most_recent = mtime;

    SystemTime::now().duration_since(most_recent).ok()
}

fn is_stable(path: &Path, threshold_secs: u64) -> (bool, String) {
    match path_age(path) {
        None => (false, "could not stat".to_string()),
        Some(age) => {
            let secs = age.as_secs();
            let desc = format_age(age);
            (secs >= threshold_secs, desc)
        }
    }
}

fn format_age(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{}s ago", s)
    } else if s < 3600 {
        format!("{}m ago", s / 60)
    } else if s < 86400 {
        format!("{}h {}m ago", s / 3600, (s % 3600) / 60)
    } else {
        format!("{}d ago", s / 86400)
    }
}

// ---------------------------------------------------------------------------
// Image type detection (mirrors sm_image.c::detect_image_fs_type)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum ImageType {
    Ufs,
    Exfat,
    Pfs,
}

impl ImageType {
    fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        match ext.to_ascii_lowercase().as_str() {
            "ffpkg" => Some(Self::Ufs),
            "exfat" => Some(Self::Exfat),
            "ffpfs" => Some(Self::Pfs),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Ufs => "UFS2 image (.ffpkg)",
            Self::Exfat => "exFAT image (.exfat)",
            Self::Pfs => "PFS image (.ffpfs)",
        }
    }
}

// ---------------------------------------------------------------------------
// Output helpers
// ---------------------------------------------------------------------------

const OK: &str = "✓";
const FAIL: &str = "✗";

fn print_check(label: &str, ok: bool, detail: &str) -> bool {
    let mark = if ok { OK } else { FAIL };
    if detail.is_empty() {
        eprintln!("    {:.<32} {}", format!("{} ", label), mark);
    } else {
        eprintln!("    {:.<32} {}  {}", format!("{} ", label), mark, detail);
    }
    ok
}

// ---------------------------------------------------------------------------
// param.json parsing — mirrors sm_gameinfo.c::get_game_info
// Tries "titleId" first, then "title_id" as fallback (as SMP does).
// For titleName, prefers en-US section, falls back to global key.
// ---------------------------------------------------------------------------

struct GameInfo {
    title_id: String,
    title_name: String,
}

fn parse_param_json_bytes(data: &[u8]) -> Option<GameInfo> {
    let s = String::from_utf8_lossy(data);
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;

    // titleId / title_id (SMP tries both)
    let title_id = v["titleId"]
        .as_str()
        .or_else(|| v["title_id"].as_str())
        .unwrap_or("")
        .to_string();
    if title_id.is_empty() {
        return None;
    }

    // titleName: prefer localizedParameters.en-US, then any locale, then global
    let default_lang = v["localizedParameters"]["defaultLanguage"]
        .as_str()
        .unwrap_or("en-US");
    let title_name = v["localizedParameters"][default_lang]["titleName"]
        .as_str()
        .or_else(|| {
            // walk localizedParameters for any locale with a titleName
            v["localizedParameters"]
                .as_object()
                .and_then(|lp| {
                    lp.values()
                        .find_map(|lv| lv["titleName"].as_str())
                })
        })
        .or_else(|| v["titleName"].as_str())
        .unwrap_or(&title_id)
        .to_string();

    Some(GameInfo { title_id, title_name })
}

// ---------------------------------------------------------------------------
// Folder check (mirrors sm_scan.c / sm_gameinfo.c logic)
// ---------------------------------------------------------------------------

fn check_folder(path: &Path, stability_secs: u64) -> Result<bool> {
    eprintln!("  Type:        Game directory");
    eprintln!();

    let mut all_ok = true;

    // 1. eboot.bin (required by mount_title_nullfs in sm_filesystem.c)
    let has_eboot = path.join("eboot.bin").exists();
    all_ok &= print_check("eboot.bin", has_eboot, "");

    // 2. sce_sys/ must be a directory (sm_gameinfo.c: fstatat + S_ISDIR)
    let sce_sys = path.join("sce_sys");
    let sce_sys_is_dir = sce_sys
        .metadata()
        .map(|m| m.is_dir())
        .unwrap_or(false);
    all_ok &= print_check("sce_sys/ (directory)", sce_sys_is_dir, "");

    // 3. sce_sys/param.json must be a regular file (sm_gameinfo.c: S_ISREG)
    let param_path = sce_sys.join("param.json");
    let param_meta = param_path.metadata().ok();
    let param_is_file = param_meta.as_ref().map(|m| m.is_file()).unwrap_or(false);
    all_ok &= print_check("sce_sys/param.json (regular file)", param_is_file, "");

    // 4. param.json size: > 0 and <= 1 MiB (sm_gameinfo.c: MAX_PARAM_JSON_SIZE)
    if param_is_file {
        let size = param_meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let size_ok = size > 0 && size <= MAX_PARAM_JSON_SIZE;
        all_ok &= print_check(
            "param.json size",
            size_ok,
            &format!("{} bytes", size),
        );
    }

    // 5. Parse param.json
    if param_is_file {
        eprintln!();
        eprintln!("  Metadata:");
        match fs::read(&param_path) {
            Ok(data) => match parse_param_json_bytes(&data) {
                Some(info) => {
                    let id_ok = info.title_id.len() == 9;
                    all_ok &= print_check("Title ID (9 chars)", id_ok, &info.title_id);
                    eprintln!("    Title .......................... {}", info.title_name);
                }
                None => {
                    all_ok &= print_check("param.json parse", false, "missing titleId/title_id");
                }
            },
            Err(e) => {
                all_ok &= print_check("param.json read", false, &e.to_string());
            }
        }
    }

    // 6. Stability of sce_sys/ (sm_scan.c: wait_for_stability_fast on sce_sys path)
    eprintln!();
    eprintln!("  Stability (threshold: {}s):", stability_secs);
    if sce_sys_is_dir {
        let (sys_stable, sys_age) = is_stable(&sce_sys, stability_secs);
        all_ok &= print_check("sce_sys/", sys_stable, &sys_age);
    }
    // Also check root directory stability
    let (root_stable, root_age) = is_stable(path, stability_secs);
    all_ok &= print_check("root directory", root_stable, &root_age);

    Ok(all_ok)
}

// ---------------------------------------------------------------------------
// Image check (mirrors sm_image.c + sm_gameinfo.c logic)
// ---------------------------------------------------------------------------

fn check_image(path: &Path, img_type: ImageType, stability_secs: u64) -> Result<bool> {
    let meta = fs::metadata(path)?;
    let size = meta.len();

    eprintln!("  Type:        {}", img_type.name());
    eprintln!("  Size:        {}", format_size(size));
    eprintln!();

    let mut all_ok = true;

    // 1. File stability (sm_image.c: is_source_stable_for_mount)
    let (stable, age) = is_stable(path, stability_secs);
    eprintln!("  Stability (threshold: {}s):", stability_secs);
    all_ok &= print_check("file", stable, &age);
    eprintln!();

    // 2. UFS2-specific checks
    if img_type == ImageType::Ufs {
        eprintln!("  UFS2 superblock:");

        let f = fs::File::open(path)?;
        match Ufs2Reader::new(f) {
            Err(e) => {
                all_ok &= print_check("magic / structure", false, &e.to_string());
            }
            Ok(reader) => {
                let sb = reader.superblock();
                print_check("magic", true, &format!("0x{:08x}", sb.fs_magic.get() as u32));

                let bsize = sb.fs_bsize.get();
                let fsize = sb.fs_fsize.get();
                let ncg = sb.fs_ncg.get();
                let ipg = sb.fs_ipg.get();
                let fpg = sb.fs_fpg.get();

                let fields_ok = bsize > 0 && fsize > 0 && ncg > 0 && ipg > 0 && fpg > 0;
                eprintln!("    bsize .......................... {}", bsize);
                eprintln!("    fsize .......................... {}", fsize);
                eprintln!("    ncg ............................ {}", ncg);
                eprintln!("    ipg ............................ {}", ipg);
                eprintln!("    fpg ............................ {}", fpg);
                all_ok &= print_check("fields non-zero", fields_ok, "");

                // 3. Block size >= minimum device sector size
                // (mirrors sm_image.c::validate_mounted_image: f_bsize >= min_device_sector)
                // SMP's LVD sector for UFS is typically 512. A block size below 512 would
                // be rejected after mount. In practice this always passes for real images.
                let bsize_ok = bsize >= 512;
                all_ok &= print_check(
                    "bsize >= 512 (sector ok)",
                    bsize_ok,
                    if bsize_ok { "" } else { "image would be rejected by PS5" },
                );

                // 4. Content: read sce_sys/param.json
                eprintln!();
                eprintln!("  Content:");
                let mut buf: Vec<u8> = Vec::new();
                let f2 = fs::File::open(path)?;
                match Ufs2Reader::new(f2) {
                    Err(e) => {
                        all_ok &= print_check("sce_sys/param.json", false, &e.to_string());
                    }
                    Ok(mut r2) => {
                        match r2.read_file_by_path("sce_sys/param.json", &mut buf) {
                            Err(e) => {
                                all_ok &= print_check("sce_sys/param.json", false, &e.to_string());
                            }
                            Ok(_) => {
                                print_check("sce_sys/param.json", true, "");

                                // 5. param.json size check (sm_gameinfo.c: MAX_PARAM_JSON_SIZE)
                                let pj_size = buf.len() as u64;
                                let size_ok = pj_size > 0 && pj_size <= MAX_PARAM_JSON_SIZE;
                                all_ok &= print_check(
                                    "param.json size",
                                    size_ok,
                                    &format!("{} bytes", pj_size),
                                );

                                // 6. Parse title metadata
                                match parse_param_json_bytes(&buf) {
                                    Some(info) => {
                                        let id_ok = info.title_id.len() == 9;
                                        all_ok &= print_check(
                                            "Title ID (9 chars)",
                                            id_ok,
                                            &info.title_id,
                                        );
                                        eprintln!(
                                            "    Title .......................... {}",
                                            info.title_name
                                        );
                                    }
                                    None => {
                                        all_ok &= print_check(
                                            "param.json parse",
                                            false,
                                            "missing titleId/title_id",
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    } else {
        eprintln!("  Note: deep inspection only supported for UFS2 (.ffpkg)");
    }

    Ok(all_ok)
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn run_check(path: &Path, stability_secs: u64) -> Result<()> {
    eprintln!("Checking: {}", path.display());
    eprintln!();

    let all_ok = if path.is_dir() {
        check_folder(path, stability_secs)?
    } else if path.is_file() {
        match ImageType::from_path(path) {
            Some(img_type) => check_image(path, img_type, stability_secs)?,
            None => {
                eprintln!("  ✗  Unrecognised file type (expected .ffpkg, .exfat, .ffpfs, or a directory)");
                false
            }
        }
    } else {
        eprintln!("  ✗  Path does not exist: {}", path.display());
        false
    };

    eprintln!();
    if all_ok {
        eprintln!("Result: {}  Ready to mount", OK);
        Ok(())
    } else {
        eprintln!("Result: {}  One or more checks failed", FAIL);
        std::process::exit(1);
    }
}
