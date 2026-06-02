use anyhow::{Context, Result};
use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::Path;
use walkdir::WalkDir;

pub fn append_trailer(image_path: &Path, title_id: &str, input_dir: &Path) -> Result<()> {
    let sce_sys = input_dir.join("sce_sys");
    if !sce_sys.is_dir() {
        anyhow::bail!(
            "sce_sys directory not found in {}",
            input_dir.display()
        );
    }

    // Collect all files under sce_sys, sorted for deterministic output.
    // Paths are relative to input_dir (e.g. "sce_sys/param.json").
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();

    let mut walker: Vec<_> = WalkDir::new(&sce_sys)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .collect();
    walker.sort_by(|a, b| a.path().cmp(b.path()));

    for entry in walker {
        let path = entry.path();
        let rel = path
            .strip_prefix(input_dir)
            .context("path outside input dir")?
            .to_string_lossy()
            .replace('\\', "/");

        let data = fs::read(path)
            .with_context(|| format!("failed to read {}", path.display()))?;

        eprintln!("  + {} ({} bytes)", rel, data.len());
        entries.push((rel, data));
    }

    let file_count = entries.len() as u32;

    let file = OpenOptions::new()
        .append(true)
        .open(image_path)
        .context("failed to open image for appending")?;

    let mut w = BufWriter::new(file);

    // Write entries: file_data | uint64 LE size | path+null | uint16 LE path_len
    for (rel_path, data) in &entries {
        let path_bytes = rel_path.as_bytes();
        let path_len = (path_bytes.len() + 1) as u16; // +1 for null terminator

        w.write_all(data)?;
        w.write_all(&(data.len() as u64).to_le_bytes())?;
        w.write_all(path_bytes)?;
        w.write_all(&[0u8])?;
        w.write_all(&path_len.to_le_bytes())?;
    }

    // Trailer footer: file_count(u32) | title_id(9 bytes) | version(u16=1) | magic
    w.write_all(&file_count.to_le_bytes())?;

    let mut title_bytes = [0u8; 9];
    let tb = title_id.as_bytes();
    let len = tb.len().min(9);
    title_bytes[..len].copy_from_slice(&tb[..len]);
    w.write_all(&title_bytes)?;

    w.write_all(&1u16.to_le_bytes())?;
    w.write_all(b"ffpkg")?;
    w.flush()?;

    Ok(())
}
