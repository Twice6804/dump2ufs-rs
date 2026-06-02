# dump2ufs

A fast, cross-platform CLI for packing and extracting PS5 UFS2 `.ffpkg` game images — no external tools required.

Built on [`ufs2-rs`](https://github.com/Twice6804/ufs2-rs), a pure-Rust UFS2 writer/reader.

## Installation

**1. Install Rust** (if not already installed):

```sh
# Linux / macOS
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

On Windows, download and run the installer from [rustup.rs](https://rustup.rs).

**2. Install directly from GitHub:**

```sh
cargo install --git https://github.com/Twice6804/dump2ufs-rs
```

This compiles and places the binary in `~/.cargo/bin/`, which is already on your PATH if you installed Rust via rustup.

**Or build manually:**

```sh
cargo build --release
# binary at target/release/dump2ufs

# (Optional) add to PATH:
# Linux / macOS
sudo cp target/release/dump2ufs /usr/local/bin/
# Windows — copy dump2ufs.exe to any directory already on your PATH
```

## Usage

### Pack — directory → .ffpkg

```sh
# PS5-optimised (recommended)
dump2ufs pack <game_dir> <output.ffpkg> --ps5 -y

# With ffpkg compatibility trailer (embeds sce_sys files)
dump2ufs pack <game_dir> <output.ffpkg> --ps5 --ffpkg -y

# Custom block/fragment sizes
dump2ufs pack <game_dir> <output.ffpkg> -b 32768 -f 4096 -y
```

`--ps5` sets the optimal configuration for PS5 images:
- `bsize=32768`, `fsize=4096` — matches real PS5 ffpkg geometry
- Inode density calculated tightly from actual file count

### Extract — .ffpkg → directory

```sh
dump2ufs extract <image.ffpkg> <output_dir>
```

Reconstructs the full directory tree with correct permissions and timestamps. Validated against real PS5 ffpkg images (byte-exact round-trip).

### Check — pre-flight validation

```sh
# Check a game directory before packing
dump2ufs check <game_dir>

# Check a packed .ffpkg image
dump2ufs check <image.ffpkg>

# Custom stability threshold (default: 10s)
dump2ufs check <game_dir> --stability 30
```

Mirrors the validation logic of ShadowMountPlus before it attempts a mount. Exits with code `1` if any check fails.

**For a game directory**, verifies:
- `eboot.bin` exists
- `sce_sys/` is a directory
- `sce_sys/param.json` is a regular file ≤ 1 MiB
- `param.json` parses correctly and contains a 9-character Title ID
- `sce_sys/` and the root directory are stable (not recently modified)

**For a `.ffpkg` image**, verifies:
- File is stable (not recently written)
- UFS2 superblock magic and fields are valid
- Block size ≥ 512 bytes (PS5 sector requirement)
- `sce_sys/param.json` is readable inside the image and parses correctly

**Supported image types:** `.ffpkg` (UFS2, full inspection), `.exfat`, `.ffpfs` (stability check only).

## Options (pack)

```
-b, --block-size <N>     Block size in bytes [default: 65536]
-f, --frag-size <N>      Fragment size in bytes [default: 65536]
-i, --inode-bytes <N>    Bytes per inode (auto-calculated if unset)
-L, --label <LABEL>      UFS label (auto-generated from sce_sys/param.json)
-t, --title-id <ID>      Title ID override (e.g. PPSA12345)
    --ffpkg              Append ffpkg compatibility trailer
    --ps5                PS5-optimised mode (recommended)
-y, --yes                Skip confirmation prompt
```

## Platform support

| Platform | Pack | Extract |
|---|---|---|
| Linux / WSL2 | ✅ | ✅ |
| macOS | ✅ | ✅ |
| Windows | ✅ | ✅ (symlinks require Developer Mode) |
| FreeBSD | ✅ | ✅ |
