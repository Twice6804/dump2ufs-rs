use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

mod check;
mod extract;
mod ffpkg;
mod metadata;
mod native;

// ---------------------------------------------------------------------------
// CLI definition
// ---------------------------------------------------------------------------

#[derive(Parser)]
#[command(name = "dump2ufs", version, about = "PS5 UFS2 .ffpkg toolkit")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Convert a PS5 game directory to a UFS2 .ffpkg image
    Pack(PackArgs),
    /// Extract a UFS2 .ffpkg image to a directory
    Extract(ExtractArgs),
    /// Pre-flight check a game directory or .ffpkg image (mirrors ShadowMountPlus validation)
    Check(CheckArgs),
}

#[derive(Args)]
struct CheckArgs {
    /// Path to a game directory or .ffpkg / .exfat / .ffpfs image
    path: PathBuf,
    /// Minimum age in seconds to consider a file/directory stable [default: 10]
    #[arg(long, default_value = "10")]
    stability: u64,
}

#[derive(Args)]
struct ExtractArgs {
    /// UFS2 image to extract (.ffpkg or .img)
    image: PathBuf,
    /// Destination directory (created if it does not exist)
    output_dir: PathBuf,
}

#[derive(Args)]
struct PackArgs {
    /// Input game directory (must contain eboot.bin)
    input: PathBuf,

    /// Output image file (.ffpkg or .img)
    output: PathBuf,

    /// UFS filesystem label (max 16 chars; auto-generated from sce_sys/param.json)
    #[arg(short = 'L', long)]
    label: Option<String>,

    /// Title ID override, e.g. PPSA12345 (auto-detected from sce_sys/param.json)
    #[arg(short = 't', long)]
    title_id: Option<String>,

    /// Append ffpkg compatibility trailer (embeds sce_sys files after the image)
    #[arg(long)]
    ffpkg: bool,

    /// Block size in bytes [default: 65536]
    #[arg(short = 'b', long, default_value = "65536")]
    block_size: u32,

    /// Fragment size in bytes [default: 65536]
    #[arg(short = 'f', long, default_value = "65536")]
    frag_size: u32,

    /// Override bytes-per-inode (auto-calculated if unset)
    #[arg(short = 'i', long)]
    inode_bytes: Option<u32>,

    /// PS5-optimised mode: sets b=32768 f=4096 and calculates inode density tightly
    /// from the actual file count. Overrides -b, -f, -i. Add --ffpkg separately if needed.
    #[arg(long)]
    ps5: bool,

    /// Skip confirmation prompt
    #[arg(short = 'y', long)]
    yes: bool,
}

// ---------------------------------------------------------------------------
// Directory scan
// ---------------------------------------------------------------------------

struct DirStats {
    file_count: u64,
    dir_count: u64,
    total_bytes: u64,
}

fn scan_directory(dir: &Path) -> Result<DirStats> {
    let mut stats = DirStats {
        file_count: 0,
        dir_count: 0,
        total_bytes: 0,
    };

    for entry in WalkDir::new(dir) {
        let entry = entry.context("failed to walk input directory")?;
        let ft = entry.file_type();
        if ft.is_file() {
            stats.file_count += 1;
            stats.total_bytes += entry
                .metadata()
                .context("failed to stat file")?
                .len();
        } else if ft.is_dir() && entry.path() != dir {
            stats.dir_count += 1;
        }
    }

    Ok(stats)
}

// ---------------------------------------------------------------------------
// Inode / image size math
// ---------------------------------------------------------------------------

fn estimate_image_size(total_bytes: u64, file_count: u64, block_size: u32) -> u64 {
    // Average half-block wasted per file due to block rounding
    let block_waste = file_count * (block_size as u64) / 2;
    // General metadata overhead: 15% or at least 200 MiB
    let metadata = (total_bytes * 15 / 100).max(200 * 1024 * 1024);
    let size = total_bytes + block_waste + metadata;
    let bs = block_size as u64;
    (size + bs - 1) / bs * bs
}

fn calc_inode_bytes(image_size: u64, file_count: u64, dir_count: u64) -> u32 {
    let target_inodes = file_count + dir_count + 2048;
    let raw = image_size / target_inodes;
    let rounded = (raw / 4096) * 4096;
    rounded.clamp(65536, 262144) as u32
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub fn format_size(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.2} GiB", bytes as f64 / (1u64 << 30) as f64)
    } else if bytes >= 1 << 20 {
        format!("{:.1} MiB", bytes as f64 / (1u64 << 20) as f64)
    } else {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    }
}

fn validate_label(label: &str) -> Result<()> {
    if label.len() > 16 {
        bail!(
            "UFS label cannot exceed 16 characters (got {}): {:?}",
            label.len(),
            label
        );
    }
    if !label
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        bail!(
            "UFS label may only contain letters, digits, dots, underscores, hyphens: {:?}",
            label
        );
    }
    Ok(())
}

fn auto_label(title_id: &str, title_name: &str) -> String {
    let id_clean: String = title_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    let name_clean: String = title_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();

    let id_part: String = id_clean.chars().rev().take(5).collect::<String>()
        .chars().rev().collect();
    let name_part: String = name_clean.chars().take(11).collect();

    let combined = format!("{}{}", id_part, name_part);
    combined.chars().take(16).collect()
}

fn confirm(prompt: &str) -> Result<bool> {
    eprint!("{} [y/N] ", prompt);
    io::stderr().flush().ok();
    let stdin = io::stdin();
    let mut line = String::new();
    stdin.lock().read_line(&mut line)?;
    Ok(line.trim().eq_ignore_ascii_case("y"))
}

fn cleanup_file(path: &Path) {
    if path.exists() {
        eprintln!("Cleaning up incomplete output file...");
        for _ in 0..3 {
            if fs::remove_file(path).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() -> Result<()> {
    match Cli::parse().command {
        Cmd::Pack(args) => run_pack(args),
        Cmd::Extract(args) => extract::extract_image(&args.image, &args.output_dir),
        Cmd::Check(args) => check::run_check(&args.path, args.stability),
    }
}

fn run_pack(cli: PackArgs) -> Result<()> {

    // Validate input
    if !cli.input.is_dir() {
        bail!("Input path is not a directory: {}", cli.input.display());
    }

    if !cli.input.join("eboot.bin").exists() {
        eprintln!(
            "Warning: eboot.bin not found in {} — is this a valid PS5 game directory?",
            cli.input.display()
        );
    }

    // Parse param.json
    let param_path = cli.input.join("sce_sys").join("param.json");
    let (mut title_id, mut title_name) = (String::new(), String::new());
    if param_path.exists() {
        match metadata::read_param_json(&param_path) {
            Ok(meta) => {
                title_id = meta.title_id;
                title_name = meta.title_name;
                eprintln!("Detected: {} ({})", title_name, title_id);
            }
            Err(e) => eprintln!("Warning: could not parse param.json: {:#}", e),
        }
    }

    if let Some(tid) = cli.title_id {
        title_id = tid;
    }

    // Resolve label
    let label = if let Some(l) = cli.label {
        validate_label(&l)?;
        l
    } else if !title_id.is_empty() && !title_name.is_empty() {
        let l = auto_label(&title_id, &title_name);
        eprintln!("Auto-generated label: {}", l);
        l
    } else {
        String::new()
    };

    // Scan input directory
    eprint!("Scanning input directory... ");
    io::stderr().flush().ok();
    let stats = scan_directory(&cli.input)?;
    eprintln!(
        "{} files, {} dirs, {}",
        stats.file_count,
        stats.dir_count,
        format_size(stats.total_bytes)
    );

    // Safety: output must not be inside input
    if let (Ok(abs_in), Ok(abs_out_parent)) = (
        cli.input.canonicalize(),
        cli.output
            .parent()
            .unwrap_or(Path::new("."))
            .canonicalize(),
    ) {
        if abs_out_parent.starts_with(&abs_in) {
            bail!(
                "Output file must not be located inside the input directory"
            );
        }
    }

    // Resolve block/frag sizes
    let (block_size, frag_size) = if cli.ps5 {
        (32768u32, 4096u32)
    } else {
        (cli.block_size, cli.frag_size)
    };

    let est_image_size =
        estimate_image_size(stats.total_bytes, stats.file_count, block_size);

    let inode_bytes = if let Some(ib) = cli.inode_bytes {
        ib
    } else if cli.ps5 {
        let target_inodes = stats.file_count + stats.dir_count + 64;
        let density = (est_image_size / target_inodes).min(u32::MAX as u64) as u32;
        eprintln!(
            "PS5 density: {} bytes/inode ({} inodes allocated)",
            format_size(density as u64),
            target_inodes
        );
        density
    } else {
        let ib = calc_inode_bytes(est_image_size, stats.file_count, stats.dir_count);
        eprintln!("Calculated bytes-per-inode: {}", ib);
        ib
    };

    // Summary
    eprintln!();
    eprintln!("=== Conversion Summary ===");
    if cli.ps5 {
        eprintln!("Mode:          PS5 optimised");
    }
    eprintln!("Backend:       built-in ufs2-rs");
    eprintln!("Input:         {}", cli.input.display());
    eprintln!("Output:        {}", cli.output.display());
    if !title_id.is_empty() {
        eprintln!("Title ID:      {}", title_id);
    }
    if !title_name.is_empty() {
        eprintln!("Title:         {}", title_name);
    }
    if !label.is_empty() {
        eprintln!("Label:         {}", label);
    }
    eprintln!("Block size:    {}", block_size);
    eprintln!("Frag size:     {}", frag_size);
    eprintln!("Inode bytes:   {}", inode_bytes);
    eprintln!("ffpkg trailer: {}", if cli.ffpkg { "yes" } else { "no" });
    eprintln!();

    if !cli.yes && !confirm("Continue?")? {
        bail!("Aborted by user.");
    }

    // Remove existing output
    if cli.output.exists() {
        fs::remove_file(&cli.output)
            .context("failed to remove existing output file")?;
    }

    // In PS5 mode cap ipg=128 to match UFS2Tool geometry (prevents PS5 mount
    // failures on large images).
    let density = cli.inode_bytes.or(if cli.ps5 { Some(inode_bytes) } else { None });
    let max_ipg = if cli.ps5 { Some(128u32) } else { None };

    let result = native::build_image(
        &cli.input, &cli.output,
        block_size, frag_size,
        density,
        &label,
        est_image_size,
        stats.total_bytes,
        max_ipg,
    );

    if let Err(e) = result {
        cleanup_file(&cli.output);
        return Err(e);
    }

    if !cli.output.exists() {
        bail!("Build completed but output file was not created");
    }

    let image_size = fs::metadata(&cli.output)?.len();
    eprintln!(
        "\nImage created: {} ({})",
        cli.output.display(),
        format_size(image_size)
    );

    // Append ffpkg trailer
    if cli.ffpkg {
        if title_id.is_empty() {
            cleanup_file(&cli.output);
            bail!(
                "--ffpkg requires a title ID; pass --title-id PPSA12345 \
                 or ensure sce_sys/param.json exists"
            );
        }
        eprintln!("Appending ffpkg compatibility trailer...");
        if let Err(e) = ffpkg::append_trailer(&cli.output, &title_id, &cli.input) {
            cleanup_file(&cli.output);
            return Err(e);
        }
        let new_size = fs::metadata(&cli.output)?.len();
        eprintln!("Trailer applied. Final size: {}", format_size(new_size));
    }

    eprintln!("\nDone! → {}", cli.output.display());
    Ok(())
}
