use anyhow::{Context, Result};
use std::fs;
use std::io::{self, Seek, Write};
use std::path::Path;
use ufs2_rs::progress::ProgressWriter;
use ufs2_rs::{DataSource, Metadata, NodeId, Ufs2Builder, Ufs2Config};

pub fn build_image(
    input: &Path,
    output: &Path,
    block_size: u32,
    frag_size: u32,
    density: Option<u32>,
    label: &str,
    min_size: u64,
    total_bytes: u64,
    max_inodes_per_cg: Option<u32>,
) -> Result<()> {
    let mut cfg = Ufs2Config {
        block_size,
        frag_size,
        // FreeBSD always computes fs_fsbtodb as ilog2(fsize / DEV_BSIZE) where
        // DEV_BSIZE = 512, regardless of the physical sector size. Setting
        // sector_size = 512 here reproduces that behaviour so our superblock
        // matches real UFS2 images (fsbtodb = ilog2(fsize/512)).
        sector_size: 512,
        density: density.map(|d| d as i32),
        min_size,
        ..Ufs2Config::default()
    }
    .with_label(label);
    if let Some(max_ipg) = max_inodes_per_cg {
        cfg = cfg.with_max_inodes_per_cg(max_ipg);
    }

    let out_file =
        fs::File::create(output).with_context(|| format!("failed to create {}", output.display()))?;

    // Wrap with ProgressWriter — callback fires after each write with cumulative bytes.
    // Phase 1 (written ≤ total_bytes): file data — show percentage.
    // Phase 2 (written > total_bytes): superblock backups + CG headers — show "Finalizing".
    let estimate = total_bytes.max(1);
    let mut last_pct: u8 = 255;
    let mut finalizing = false;
    let pw = ProgressWriter::new(out_file, move |written| {
        if written > estimate {
            if !finalizing {
                finalizing = true;
                eprint!("\r  Finalizing...      ");
                let _ = io::stderr().flush();
            }
        } else {
            let pct = ((written * 100) / estimate).min(99) as u8;
            if pct != last_pct {
                last_pct = pct;
                eprint!("\r  Writing... {:>3}%", pct);
                let _ = io::stderr().flush();
            }
        }
    });

    let mut builder = Ufs2Builder::new(cfg, pw).context("failed to initialize UFS2 builder")?;

    let root = builder.root();
    let root_meta = dir_metadata(
        &fs::metadata(input).with_context(|| format!("failed to stat {}", input.display()))?,
    );
    populate_dir(&mut builder, root, input, &root_meta)?;

    let pw = builder.finish().context("failed to write UFS2 image")?;
    eprintln!("\r  Done ({} written)  ", crate::format_size(pw.bytes_written()));

    Ok(())
}

fn populate_dir<W: Write + Seek>(
    builder: &mut Ufs2Builder<W>,
    parent: NodeId,
    dir: &Path,
    _parent_meta: &Metadata,
) -> Result<()> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)
        .with_context(|| format!("failed to read {}", dir.display()))?
        .collect::<std::io::Result<Vec<_>>>()
        .context("failed to iterate directory")?;

    // Deterministic ordering — matches makefs behaviour
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let path = entry.path();
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy();

        // entry.metadata() is lstat (does NOT follow symlinks)
        let file_type = entry
            .file_type()
            .with_context(|| format!("failed to get type of {}", path.display()))?;
        let meta = entry
            .metadata()
            .with_context(|| format!("failed to stat {}", path.display()))?;

        if file_type.is_symlink() {
            let target = fs::read_link(&path)
                .with_context(|| format!("failed to read symlink {}", path.display()))?;
            builder
                .add_symlink(parent, &name, symlink_metadata(&meta), &target.to_string_lossy())
                .with_context(|| format!("failed to add symlink {}", path.display()))?;
        } else if file_type.is_dir() {
            let dmeta = dir_metadata(&meta);
            let dir_id = builder
                .add_dir(parent, &name, dmeta.clone())
                .with_context(|| format!("failed to add dir {}", path.display()))?;
            populate_dir(builder, dir_id, &path, &dmeta)?;
        } else if file_type.is_file() {
            builder
                .add_file(parent, &name, file_metadata(&meta), DataSource::path(&path))
                .with_context(|| format!("failed to add file {}", path.display()))?;
        }
        // Other file types (block/char devices, FIFOs) in a PS5 game dump are rare;
        // silently skip them rather than aborting the whole conversion.
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Platform-specific metadata helpers
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn raw_mode(meta: &fs::Metadata) -> u16 {
    use std::os::unix::fs::MetadataExt;
    (meta.mode() & 0xFFFF) as u16
}

#[cfg(not(unix))]
fn raw_mode_file(meta: &fs::Metadata) -> u16 {
    if meta.permissions().readonly() { 0o100444 } else { 0o100644 }
}

#[cfg(not(unix))]
fn raw_mode_dir(_meta: &fs::Metadata) -> u16 { 0o040755 }

#[cfg(not(unix))]
fn raw_mode_symlink(_meta: &fs::Metadata) -> u16 { 0o120777 }

fn apply_times(ufs: &mut Metadata, meta: &fs::Metadata) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ufs.atime = Some(meta.atime());
        ufs.mtime = Some(meta.mtime());
        ufs.ctime = Some(meta.ctime());
        ufs.birthtime = ufs.mtime;
    }
    #[cfg(not(unix))]
    if let Ok(t) = meta.modified() {
        if let Ok(d) = t.duration_since(std::time::UNIX_EPOCH) {
            let ts = d.as_secs() as i64;
            ufs.atime = Some(ts);
            ufs.mtime = Some(ts);
            ufs.ctime = Some(ts);
            ufs.birthtime = Some(ts);
        }
    }
}

fn apply_owner(ufs: &mut Metadata, meta: &fs::Metadata) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ufs.uid = meta.uid();
        ufs.gid = meta.gid();
    }
    #[cfg(not(unix))]
    let _ = (ufs, meta);
}

fn file_metadata(meta: &fs::Metadata) -> Metadata {
    #[cfg(unix)]
    let mode = raw_mode(meta);
    #[cfg(not(unix))]
    let mode = raw_mode_file(meta);
    let mut ufs = Metadata::file(mode & 0o7777);
    ufs.mode = mode; // preserve setuid/setgid bits
    apply_times(&mut ufs, meta);
    apply_owner(&mut ufs, meta);
    ufs
}

fn dir_metadata(meta: &fs::Metadata) -> Metadata {
    #[cfg(unix)]
    let mode = raw_mode(meta);
    #[cfg(not(unix))]
    let mode = raw_mode_dir(meta);
    let mut ufs = Metadata::dir(mode & 0o7777);
    ufs.mode = mode;
    apply_times(&mut ufs, meta);
    apply_owner(&mut ufs, meta);
    ufs
}

fn symlink_metadata(meta: &fs::Metadata) -> Metadata {
    #[cfg(unix)]
    let mode = raw_mode(meta);
    #[cfg(not(unix))]
    let mode = raw_mode_symlink(meta);
    let mut ufs = Metadata::symlink();
    ufs.mode = mode;
    apply_times(&mut ufs, meta);
    apply_owner(&mut ufs, meta);
    ufs
}
