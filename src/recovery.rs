use crate::model::{DataLocation, RecoveredFile};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub struct RecoveryReport {
    pub succeeded: usize,
    pub failed: Vec<(String, String)>,
    pub total_bytes: u64,
}

/// Read `len` bytes from `offset` using 4096-byte aligned seek & read so raw block/char devices
/// (/dev/rdisk*, /dev/sd*, \\.\PhysicalDrive*) never fail with EINVAL.
fn read_aligned_range(file: &mut File, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let aligned_off = offset & !4095;
    let skip = (offset - aligned_off) as usize;
    let aligned_len = (skip + len + 4095) & !4095;
    file.seek(SeekFrom::Start(aligned_off))?;
    let mut buf = vec![0u8; aligned_len];
    let mut total_read = 0usize;
    while total_read < aligned_len {
        let n = file.read(&mut buf[total_read..])?;
        if n == 0 {
            break;
        }
        total_read += n;
    }
    if total_read <= skip {
        return Ok(Vec::new());
    }
    let avail = (total_read - skip).min(len);
    Ok(buf[skip..skip + avail].to_vec())
}

/// Read up to `max_bytes` from a `RecoveredFile` for live preview (image, text, hex).
pub fn read_preview_bytes(item: &RecoveredFile, max_bytes: usize) -> std::io::Result<Vec<u8>> {
    match &item.location {
        DataLocation::ResidentBytes(bytes) => {
            let len = bytes.len().min(max_bytes);
            Ok(bytes[..len].to_vec())
        }
        DataLocation::FilePath(path) => {
            let mut f = File::open(path)?;
            let to_read = (item.size as usize).min(max_bytes);
            let mut buf = vec![0u8; to_read];
            let n = f.read(&mut buf)?;
            buf.truncate(n);
            Ok(buf)
        }
        DataLocation::RawOffset {
            source_path,
            offset,
            length,
        } => {
            let mut f = File::open(source_path)?;
            let to_read = (*length as usize).min(max_bytes);
            read_aligned_range(&mut f, *offset, to_read)
        }
        DataLocation::FatClusters {
            source_path,
            clusters,
            exact_size,
        } => {
            let mut f = File::open(source_path)?;
            let target = (*exact_size as usize).min(max_bytes);
            let mut out = Vec::with_capacity(target);
            for &(off, len) in clusters {
                if out.len() >= target {
                    break;
                }
                let remaining = target - out.len();
                let to_read = (len as usize).min(remaining);
                let chunk = read_aligned_range(&mut f, off, to_read)?;
                out.extend_from_slice(&chunk);
            }
            Ok(out)
        }
        DataLocation::BtrfsExtents {
            source_path,
            segments,
            exact_size,
        } => read_btrfs_extents_bytes(source_path, segments, *exact_size, max_bytes),
    }
}

fn decompress_btrfs_bytes(raw: &[u8], compression: u8) -> std::io::Result<Vec<u8>> {
    match compression {
        0 => Ok(raw.to_vec()),
        1 => {
            let mut decoder = flate2::read::ZlibDecoder::new(raw);
            let mut out = Vec::new();
            decoder.read_to_end(&mut out)?;
            Ok(out)
        }
        3 => {
            let mut decoder = ruzstd::StreamingDecoder::new(raw)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{e}")))?;
            let mut out = Vec::new();
            decoder.read_to_end(&mut out)?;
            Ok(out)
        }
        _ => Ok(raw.to_vec()),
    }
}

fn read_btrfs_extents_bytes(
    source_path: &Path,
    segments: &[crate::model::BtrfsExtentSegment],
    exact_size: u64,
    max_bytes: usize,
) -> std::io::Result<Vec<u8>> {
    let target = (exact_size as usize).min(max_bytes);
    let mut out = vec![0u8; target];
    let mut file_opt: Option<File> = None;

    for seg in segments {
        if seg.file_offset as usize >= target {
            break;
        }
        let (decoded, slice_start) = if let Some(inline) = &seg.inline_data {
            let dec = decompress_btrfs_bytes(inline, seg.compression).unwrap_or_else(|_| inline.clone());
            (dec, seg.extent_offset as usize)
        } else if seg.disk_offset == 0 {
            // Sparse hole — already zero-filled in `out`
            continue;
        } else {
            if file_opt.is_none() {
                file_opt = Some(File::open(source_path)?);
            }
            let f = file_opt.as_mut().unwrap();
            if seg.compression == 0 {
                // Uncompressed regular extent: seek directly to `disk_offset + extent_offset`
                let read_off = seg.disk_offset.saturating_add(seg.extent_offset);
                let to_read = (seg.num_bytes as usize).min(target.saturating_sub(seg.file_offset as usize));
                let raw = read_aligned_range(f, read_off, to_read)?;
                (raw, 0usize)
            } else {
                let to_read = (seg.disk_len as usize).min(64 * 1024 * 1024);
                let raw = read_aligned_range(f, seg.disk_offset, to_read)?;
                let dec = decompress_btrfs_bytes(&raw, seg.compression).unwrap_or(raw);
                (dec, seg.extent_offset as usize)
            }
        };

        let start_in_dec = slice_start.min(decoded.len());
        let avail_in_dec = decoded.len().saturating_sub(start_in_dec);
        let seg_len = (seg.num_bytes as usize).min(avail_in_dec);
        let dst_start = seg.file_offset as usize;
        let copy_len = seg_len.min(target.saturating_sub(dst_start));
        if copy_len > 0 {
            out[dst_start..dst_start + copy_len]
                .copy_from_slice(&decoded[start_in_dec..start_in_dec + copy_len]);
        }
    }

    Ok(out)
}

/// Recover all selected files to `dest_dir`, avoiding collisions and source overwrites.
pub fn recover_files(
    items: &[&RecoveredFile],
    dest_dir: &Path,
    source_path: Option<&Path>,
) -> RecoveryReport {
    recover_files_with_options(items, dest_dir, source_path, false)
}

/// Recover selected files to `dest_dir`, optionally preserving their reconstructed directory tree.
pub fn recover_files_with_options(
    items: &[&RecoveredFile],
    dest_dir: &Path,
    source_path: Option<&Path>,
    preserve_structure: bool,
) -> RecoveryReport {
    let mut report = RecoveryReport {
        succeeded: 0,
        failed: Vec::new(),
        total_bytes: 0,
    };

    if let Err(e) = fs::create_dir_all(dest_dir) {
        report.failed.push((
            dest_dir.display().to_string(),
            format!("Cannot create destination directory: {}", e),
        ));
        return report;
    }

    // Safety check: don't recover into the exact same source directory if scanning a directory
    if let Some(src) = source_path {
        if src.is_dir() && dest_dir == src {
            report.failed.push((
                dest_dir.display().to_string(),
                "Destination cannot be the exact same folder as the scan source.".to_string(),
            ));
            return report;
        }
    }

    for item in items {
        let target_dir = if preserve_structure {
            let sub = relative_parent_from_original(&item.original_path, &item.name);
            let joined = if sub.as_os_str().is_empty() {
                dest_dir.to_path_buf()
            } else {
                dest_dir.join(sub)
            };
            if let Err(e) = fs::create_dir_all(&joined) {
                report.failed.push((item.name.clone(), e.to_string()));
                continue;
            }
            joined
        } else {
            dest_dir.to_path_buf()
        };

        let target_path = unique_dest_path(&target_dir, &item.name);
        match write_recovered_item(item, &target_path) {
            Ok(written) => {
                report.succeeded += 1;
                report.total_bytes += written;
            }
            Err(e) => {
                report.failed.push((item.name.clone(), e.to_string()));
            }
        }
    }

    report
}

fn relative_parent_from_original(original_path: &str, leaf_name: &str) -> PathBuf {
    let norm = original_path.replace('\\', "/");
    if !norm.contains('/') {
        return PathBuf::new();
    }
    let mut parts: Vec<String> = norm
        .split('/')
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .filter(|s| !(s.len() == 2 && s.ends_with(':')))
        .map(|s| s.replace([':', '*', '?', '"', '<', '>', '|'], "_"))
        .collect();
    if parts.last().map(|s| s.as_str()) == Some(leaf_name) {
        parts.pop();
    }
    let mut rel = PathBuf::new();
    for p in parts {
        rel.push(p);
    }
    rel
}

fn unique_dest_path(dir: &Path, filename: &str) -> PathBuf {
    let safe_name = filename.replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
    let candidate = dir.join(&safe_name);
    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(&safe_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("recovered");
    let ext = path.extension().and_then(|e| e.to_str());

    for i in 1..10_000 {
        let new_name = match ext {
            Some(e) if !e.is_empty() => format!("{} ({}).{}", stem, i, e),
            _ => format!("{} ({})", stem, i),
        };
        let p = dir.join(new_name);
        if !p.exists() {
            return p;
        }
    }
    dir.join(format!("{}_recovered", safe_name))
}

fn write_recovered_item(item: &RecoveredFile, dest: &Path) -> std::io::Result<u64> {
    let written = match &item.location {
        DataLocation::ResidentBytes(bytes) => {
            fs::write(dest, bytes)?;
            bytes.len() as u64
        }
        DataLocation::FilePath(src) => {
            fs::copy(src, dest)?;
            item.size
        }
        DataLocation::RawOffset {
            source_path,
            offset,
            length,
        } => {
            let mut src = File::open(source_path)?;
            let mut dst = File::create(dest)?;
            let mut cur_off = *offset;
            let mut remaining = *length;
            let mut total_written = 0u64;
            while remaining > 0 {
                let to_read = (remaining as usize).min(64 * 1024);
                let chunk = read_aligned_range(&mut src, cur_off, to_read)?;
                if chunk.is_empty() {
                    break;
                }
                dst.write_all(&chunk)?;
                cur_off += chunk.len() as u64;
                remaining -= chunk.len() as u64;
                total_written += chunk.len() as u64;
            }
            total_written
        }
        DataLocation::FatClusters {
            source_path,
            clusters,
            exact_size,
        } => {
            let mut src = File::open(source_path)?;
            let mut dst = File::create(dest)?;
            let mut remaining = *exact_size;
            let mut total_written = 0u64;
            for &(off, len) in clusters {
                if remaining == 0 {
                    break;
                }
                let mut cur_off = off;
                let mut cluster_rem = len.min(remaining);
                while cluster_rem > 0 {
                    let to_read = (cluster_rem as usize).min(64 * 1024);
                    let chunk = read_aligned_range(&mut src, cur_off, to_read)?;
                    if chunk.is_empty() {
                        break;
                    }
                    dst.write_all(&chunk)?;
                    cur_off += chunk.len() as u64;
                    cluster_rem -= chunk.len() as u64;
                    remaining -= chunk.len() as u64;
                    total_written += chunk.len() as u64;
                }
            }
            total_written
        }
        DataLocation::BtrfsExtents {
            source_path,
            segments,
            exact_size,
        } => {
            let max_cap = (*exact_size).min(512 * 1024 * 1024) as usize;
            let bytes = read_btrfs_extents_bytes(source_path, segments, *exact_size, max_cap)?;
            fs::write(dest, &bytes)?;
            bytes.len() as u64
        }
    };

    // Auto-repair truncated/corrupted JPEG files on disk so they open cleanly in image viewers.
    if matches!(item.extension.to_lowercase().as_str(), "jpg" | "jpeg") && written <= 32 * 1024 * 1024 {
        if let Ok(raw) = fs::read(dest) {
            if let Some(repaired) = repair_jpeg_bytes(&raw) {
                let new_len = repaired.len() as u64;
                fs::write(dest, repaired)?;
                return Ok(new_len);
            }
        }
    }

    Ok(written)
}

/// Attempt to repair a truncated or partially overwritten JPEG so decoders don't fail with
/// "Not enough bytes, expected 1 but found 0". Returns `Some(repaired)` if modified & decodable.
pub fn repair_jpeg_bytes(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.len() < 4 || raw[0] != 0xFF || raw[1] != 0xD8 {
        return None;
    }
    if image::load_from_memory(raw).is_ok() {
        return None; // Already valid!
    }

    // 1. Try appending FF D9 (EOI), trimming up to 256 trailing bytes if the cut fell mid-MCU/Huffman.
    let mut base_end = raw.len();
    if base_end > 2 && raw[base_end - 1] == 0xFF {
        base_end -= 1;
    }

    for trim in 0..=32usize {
        if base_end <= trim + 4 {
            break;
        }
        let end = base_end - trim;
        let mut candidate = Vec::with_capacity(end + 2);
        candidate.extend_from_slice(&raw[..end]);
        if !candidate.ends_with(&[0xFF, 0xD9]) {
            if candidate.last() == Some(&0xFF) {
                candidate.pop();
            }
            candidate.extend_from_slice(&[0xFF, 0xD9]);
        }
        if image::load_from_memory(&candidate).is_ok() {
            return Some(candidate);
        }
    }

    // 1b. If the JPEG was truncated mid-scan (e.g. "Not enough bytes, expected 1 but found 0"),
    // pad zero bytes before FF D9 so Huffman decoding completes the remaining MCU rows
    // and preserves the surviving upper portion of the image!
    for pad_len in [512usize, 2048, 8192, 32768, 131072, 524288] {
        let mut candidate = Vec::with_capacity(base_end + pad_len + 2);
        candidate.extend_from_slice(&raw[..base_end]);
        if candidate.last() == Some(&0xFF) {
            candidate.pop();
        }
        candidate.resize(candidate.len() + pad_len, 0x00);
        candidate.extend_from_slice(&[0xFF, 0xD9]);
        if image::load_from_memory(&candidate).is_ok() {
            return Some(candidate);
        }
    }

    // 2. If main scan was cut before any complete MCU, check if an embedded EXIF thumbnail exists inside APP1.
    if let Some(pos) = raw[4..].windows(3).position(|w| w == [0xFF, 0xD8, 0xFF]) {
        let thumb_start = 4 + pos;
        if let Some(eoi_rel) = raw[thumb_start + 3..]
            .windows(2)
            .position(|w| w == [0xFF, 0xD9])
        {
            let thumb = &raw[thumb_start..thumb_start + 3 + eoi_rel + 2];
            if image::load_from_memory(thumb).is_ok() {
                return Some(thumb.to_vec());
            }
        }
    }

    None
}

/// Generate a 2 MB sample FAT32 disk image with deleted PNG, BMP, TXT, JSON, and MD files
/// so users can immediately test both FAT32 deleted-entry recovery and PhotoRec raw carving.
pub fn create_sample_fat32_image(dest_path: &Path) -> std::io::Result<()> {
    let total_size = 2 * 1024 * 1024; // 2 MB
    let mut img = vec![0u8; total_size];

    let bytes_per_sec: u16 = 512;
    let sec_per_clus: u8 = 4; // 2048 bytes per cluster
    let reserved_secs: u16 = 32;
    let num_fats: u8 = 2;
    let fat_secs: u32 = 32;
    let root_cluster: u32 = 2;

    // Boot sector (BPB)
    img[0] = 0xEB;
    img[1] = 0x58;
    img[2] = 0x90;
    img[3..11].copy_from_slice(b"MSDOS5.0");
    img[11..13].copy_from_slice(&bytes_per_sec.to_le_bytes());
    img[13] = sec_per_clus;
    img[14..16].copy_from_slice(&reserved_secs.to_le_bytes());
    img[16] = num_fats;
    img[21] = 0xF8; // Media descriptor
    img[32..36].copy_from_slice(&((total_size / 512) as u32).to_le_bytes());
    img[36..40].copy_from_slice(&fat_secs.to_le_bytes());
    img[44..48].copy_from_slice(&root_cluster.to_le_bytes());
    img[82..90].copy_from_slice(b"FAT32   ");
    img[510] = 0x55;
    img[511] = 0xAA;

    let fat_start = reserved_secs as usize * 512;
    let data_start = fat_start + (num_fats as usize * fat_secs as usize * 512);
    let cluster_size = bytes_per_sec as usize * sec_per_clus as usize; // 2048

    let cluster_off = |c: u32| -> usize { data_start + (c as usize - 2) * cluster_size };

    // Build sample files
    let png_bytes = make_sample_png(96, 96);
    let txt_bytes = b"RescueDisk Studio - Recovery Log\n================================\nThis text file was deleted from a FAT32 volume.\nIf you can read this in the preview pane, both FAT32 deleted entry parsing and UTF-8 preview work!\n\nLine 5: Testing multi-line scroll.\nLine 6: Status = RECOVERABLE.\n".to_vec();
    let json_bytes = b"{\n  \"project\": \"RescueDisk Studio\",\n  \"engine\": [\"FAT32\", \"NTFS $MFT\", \"PhotoRec Carver\"],\n  \"recovered\": true,\n  \"items\": 4\n}\n".to_vec();
    let bmp_bytes = make_sample_bmp(48, 48);
    let md_bytes = b"# Lost Architecture Notes\n\n## Overview\nThis Markdown document was carved from raw unallocated sectors using **PhotoRec-style** heuristics.\n".to_vec();

    // Cluster 2 = Root directory
    let root_off = cluster_off(2);

    // Entry 0..1: Deleted PNG (LFN + 8.3 entry) at cluster 3
    let png_clus = 3u32;
    let png_off = cluster_off(png_clus);
    img[png_off..png_off + png_bytes.len()].copy_from_slice(&png_bytes);
    write_fat_deleted_entry(
        &mut img[root_off..root_off + 32],
        b"PHOTO   PNG",
        png_clus,
        png_bytes.len() as u32,
    );

    // Entry 1: Deleted TXT at cluster 10
    let txt_clus = 10u32;
    let txt_off = cluster_off(txt_clus);
    img[txt_off..txt_off + txt_bytes.len()].copy_from_slice(&txt_bytes);
    write_fat_deleted_entry(
        &mut img[root_off + 32..root_off + 64],
        b"NOTES   TXT",
        txt_clus,
        txt_bytes.len() as u32,
    );

    // Entry 2: Deleted JSON at cluster 12
    let json_clus = 12u32;
    let json_off = cluster_off(json_clus);
    img[json_off..json_off + json_bytes.len()].copy_from_slice(&json_bytes);
    write_fat_deleted_entry(
        &mut img[root_off + 64..root_off + 96],
        b"CONFIG  JSO",
        json_clus,
        json_bytes.len() as u32,
    );

    // Unallocated sectors (no directory entry, only raw carved!)
    let bmp_off = cluster_off(20);
    img[bmp_off..bmp_off + bmp_bytes.len()].copy_from_slice(&bmp_bytes);

    let md_off = cluster_off(30);
    img[md_off..md_off + md_bytes.len()].copy_from_slice(&md_bytes);

    fs::write(dest_path, &img)?;
    Ok(())
}

fn write_fat_deleted_entry(slot: &mut [u8], short_name: &[u8; 11], cluster: u32, size: u32) {
    slot[0..11].copy_from_slice(short_name);
    slot[0] = 0xE5; // Mark as deleted!
    slot[11] = 0x20; // Archive attribute
    let clus_hi = ((cluster >> 16) as u16).to_le_bytes();
    let clus_lo = ((cluster & 0xFFFF) as u16).to_le_bytes();
    slot[20..22].copy_from_slice(&clus_hi);
    slot[26..28].copy_from_slice(&clus_lo);
    slot[28..32].copy_from_slice(&size.to_le_bytes());
}

fn make_sample_png(width: u32, height: u32) -> Vec<u8> {
    let mut img = image::RgbaImage::new(width, height);
    for (x, y, pixel) in img.enumerate_pixels_mut() {
        let r = ((x * 255) / width) as u8;
        let g = ((y * 255) / height) as u8;
        let b = 180u8.saturating_sub(((x + y) / 2) as u8);
        *pixel = image::Rgba([r, g, b, 255]);
    }
    let mut cursor = std::io::Cursor::new(Vec::new());
    let dyn_img = image::DynamicImage::ImageRgba8(img);
    let _ = dyn_img.write_to(&mut cursor, image::ImageFormat::Png);
    cursor.into_inner()
}

fn make_sample_bmp(width: u32, height: u32) -> Vec<u8> {
    let mut img = image::RgbImage::new(width, height);
    for (x, y, pixel) in img.enumerate_pixels_mut() {
        let checker = ((x / 8) + (y / 8)) % 2 == 0;
        if checker {
            *pixel = image::Rgb([37, 99, 235]);
        } else {
            *pixel = image::Rgb([16, 185, 129]);
        }
    }
    let mut cursor = std::io::Cursor::new(Vec::new());
    let dyn_img = image::DynamicImage::ImageRgb8(img);
    let _ = dyn_img.write_to(&mut cursor, image::ImageFormat::Bmp);
    cursor.into_inner()
}
