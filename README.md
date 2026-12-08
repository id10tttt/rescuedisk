# RescueDisk

Cross-platform disk partition & data recovery tool built with Rust and `egui`.

## Features
- **Filesystem Metadata Recovery**: FAT16/FAT32, exFAT, NTFS `$MFT`, and Linux ext2/ext3/ext4 (directory slack space, chronological `jbd2` journal replay, and block-group unallocated bitmap carving).
- **Deep Raw Carving**: Multi-threaded signature-based file carving (PNG, JPEG, GIF, WebP, BMP, PDF, ZIP/OOXML, 7z, SQLite, text/code, etc.).
- **Trash & Backup Recovery**: Supports macOS `.Trash`, Windows `$RECYCLE.BIN`, and Linux Freedesktop Trash (including mount-point `.Trash-<uid>` and relative `.trashinfo` paths).
- **Disk & Partition Tools**: Partition layout inspection, lost partition search, sector hex editor, and surface bad-sector scan.
- **Live Preview**: Instant image, text/code, hex, and metadata preview before recovery.

## Build & Run

```bash
cargo build --release
cargo run --release
```

On Linux, run with root privileges to read raw block devices (for recovering `rm`-deleted files):

```bash
sudo -E ./target/release/rescuedisk
```

## Test

```bash
cargo test
```
