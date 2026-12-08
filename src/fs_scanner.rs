use crate::model::{DataLocation, FileCategory, Integrity, RecoveredFile, RecoveryMethod};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use walkdir::WalkDir;

/// Scan a disk or disk image for deleted filesystem entries (FAT16/32, exFAT, NTFS $MFT, ext2/3/4).
pub fn scan_filesystem_deleted<F>(
    source_path: &Path,
    start_id: usize,
    stop_flag: &AtomicBool,
    mut on_found: F,
) -> std::io::Result<Vec<RecoveredFile>>
where
    F: FnMut(RecoveredFile),
{
    let mut file = File::open(source_path)?;
    let total_size = crate::disk::get_block_device_size(source_path);
    let mut results = Vec::new();
    let mut next_id = start_id;

    let partition_offsets = discover_partition_offsets(&mut file, total_size);

    for part_offset in partition_offsets {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let mut block = [0u8; 4096];
        if file.seek(SeekFrom::Start(part_offset)).is_err() {
            continue;
        }
        if file.read_exact(&mut block).is_err() {
            continue;
        }
        let boot: [u8; 512] = block[..512].try_into().unwrap();

        // Check NTFS
        if &boot[3..11] == b"NTFS    " {
            let found = scan_ntfs_mft(
                &mut file,
                source_path,
                part_offset,
                total_size,
                &boot,
                next_id,
                stop_flag,
            );
            for item in found {
                next_id = next_id.max(item.id + 1);
                on_found(item.clone());
                results.push(item);
            }
        }
        // Check exFAT
        else if &boot[3..11] == b"EXFAT   " {
            let found = scan_exfat_deleted(
                &mut file,
                source_path,
                part_offset,
                total_size,
                &boot,
                next_id,
                stop_flag,
            );
            for item in found {
                next_id = next_id.max(item.id + 1);
                on_found(item.clone());
                results.push(item);
            }
        }
        // Check FAT16 / FAT32
        else if is_fat_boot_sector(&boot) {
            let found = scan_fat_deleted(
                &mut file,
                source_path,
                part_offset,
                total_size,
                &boot,
                next_id,
                stop_flag,
            );
            for item in found {
                next_id = next_id.max(item.id + 1);
                on_found(item.clone());
                results.push(item);
            }
        }
        // Check ext2 / ext3 / ext4 superblock at part_offset + 1024
        else {
            let found = scan_ext_deleted(
                &mut file,
                source_path,
                part_offset,
                total_size,
                next_id,
                stop_flag,
            );
            for item in found {
                next_id = next_id.max(item.id + 1);
                on_found(item.clone());
                results.push(item);
            }
        }
    }

    Ok(results)
}

fn discover_partition_offsets(file: &mut File, total_size: u64) -> Vec<u64> {
    let mut offsets = vec![0u64];
    let mut mbr = [0u8; 512];
    if file.seek(SeekFrom::Start(0)).is_err() || file.read_exact(&mut mbr).is_err() {
        return offsets;
    }

    if mbr[510] == 0x55 && mbr[511] == 0xAA {
        // MBR partition table entries at 446..510 (4 entries of 16 bytes)
        for i in 0..4 {
            let base = 446 + i * 16;
            let part_type = mbr[base + 4];
            if part_type == 0 {
                continue;
            }
            let lba_start = u32::from_le_bytes([
                mbr[base + 8],
                mbr[base + 9],
                mbr[base + 10],
                mbr[base + 11],
            ]) as u64;
            let byte_off = lba_start * 512;
            if byte_off > 0 && byte_off < total_size && !offsets.contains(&byte_off) {
                offsets.push(byte_off);
            }
        }
    }

    // Check GPT header at LBA 1 (offset 512)
    let mut gpt = [0u8; 512];
    if total_size > 1024
        && file.seek(SeekFrom::Start(512)).is_ok()
        && file.read_exact(&mut gpt).is_ok()
        && &gpt[0..8] == b"EFI PART"
    {
        let part_lba = u64::from_le_bytes(gpt[72..80].try_into().unwrap_or([0; 8]));
        let num_entries = u32::from_le_bytes(gpt[80..84].try_into().unwrap_or([0; 4])).min(128);
        let entry_size = u32::from_le_bytes(gpt[84..88].try_into().unwrap_or([0; 4])) as u64;
        if entry_size >= 128 && part_lba * 512 < total_size {
            for i in 0..num_entries {
                let off = part_lba * 512 + i as u64 * entry_size;
                let mut entry = [0u8; 128];
                if file.seek(SeekFrom::Start(off)).is_ok() && file.read_exact(&mut entry).is_ok() {
                    if entry[0..16].iter().all(|&b| b == 0) {
                        continue;
                    }
                    let first_lba = u64::from_le_bytes(entry[32..40].try_into().unwrap_or([0; 8]));
                    let byte_off = first_lba * 512;
                    if byte_off > 0 && byte_off < total_size && !offsets.contains(&byte_off) {
                        offsets.push(byte_off);
                    }
                }
            }
        }
    }

    offsets
}

fn is_fat_boot_sector(boot: &[u8; 512]) -> bool {
    if boot[510] != 0x55 || boot[511] != 0xAA {
        return false;
    }
    let bytes_per_sec = u16::from_le_bytes([boot[11], boot[12]]);
    let sec_per_clus = boot[13];
    let num_fats = boot[16];
    matches!(bytes_per_sec, 512 | 1024 | 2048 | 4096)
        && sec_per_clus.is_power_of_two()
        && (1..=4).contains(&num_fats)
}

fn scan_fat_deleted(
    file: &mut File,
    source_path: &Path,
    part_offset: u64,
    total_size: u64,
    boot: &[u8; 512],
    start_id: usize,
    stop_flag: &AtomicBool,
) -> Vec<RecoveredFile> {
    let mut results = Vec::new();
    let mut next_id = start_id;

    let bytes_per_sec = u16::from_le_bytes([boot[11], boot[12]]) as u64;
    let sec_per_clus = boot[13] as u64;
    let reserved_secs = u16::from_le_bytes([boot[14], boot[15]]) as u64;
    let num_fats = boot[16] as u64;
    let root_entries = u16::from_le_bytes([boot[17], boot[18]]) as u64;
    let fat_secs_16 = u16::from_le_bytes([boot[22], boot[23]]) as u64;
    let fat_secs_32 = u32::from_le_bytes([boot[36], boot[37], boot[38], boot[39]]) as u64;
    let fat_secs = if fat_secs_16 != 0 { fat_secs_16 } else { fat_secs_32 };
    let root_cluster = if fat_secs_16 == 0 {
        u32::from_le_bytes([boot[44], boot[45], boot[46], boot[47]]) as u64
    } else {
        0
    };

    let cluster_size = bytes_per_sec * sec_per_clus;
    let fat_start = part_offset + reserved_secs * bytes_per_sec;
    let root_dir_start = fat_start + num_fats * fat_secs * bytes_per_sec;
    let root_dir_secs = (root_entries * 32).div_ceil(bytes_per_sec);
    let data_start = root_dir_start + root_dir_secs * bytes_per_sec;

    let cluster_to_offset = |cluster: u64| -> Option<u64> {
        if cluster < 2 {
            return None;
        }
        let off = data_start + (cluster - 2) * cluster_size;
        if off < total_size {
            Some(off)
        } else {
            None
        }
    };

    // Queue of (dir_byte_offset, dir_byte_len, virtual_path, depth)
    let mut dir_queue: Vec<(u64, u64, String, usize)> = Vec::new();
    if fat_secs_16 != 0 && root_entries > 0 {
        dir_queue.push((root_dir_start, root_entries * 32, "/".to_string(), 0));
    } else if root_cluster >= 2 {
        if let Some(off) = cluster_to_offset(root_cluster) {
            dir_queue.push((off, cluster_size * 4, "/".to_string(), 0));
        }
    }

    let mut visited_offsets = std::collections::HashSet::new();

    while let Some((dir_off, dir_len, dir_path, depth)) = dir_queue.pop() {
        if stop_flag.load(Ordering::Relaxed) || depth > 8 || !visited_offsets.insert(dir_off) {
            continue;
        }

        let read_len = dir_len.min(total_size.saturating_sub(dir_off)).min(512 * 1024) as usize;
        if read_len < 32 {
            continue;
        }

        let mut buf = vec![0u8; read_len];
        if file.seek(SeekFrom::Start(dir_off)).is_err() || file.read_exact(&mut buf).is_err() {
            continue;
        }

        let mut lfn_parts: Vec<(u8, String)> = Vec::new();

        for chunk in buf.chunks_exact(32) {
            let first = chunk[0];
            if first == 0x00 {
                break;
            }
            let attr = chunk[11];

            // LFN entry (may also have 0xE5 if deleted)
            if attr == 0x0F {
                let seq = first & 0x1F;
                let part = decode_lfn_entry(chunk);
                lfn_parts.push((seq, part));
                continue;
            }

            // Skip volume labels
            if attr & 0x08 != 0 {
                lfn_parts.clear();
                continue;
            }

            let is_deleted = first == 0xE5;
            let name = if !lfn_parts.is_empty() {
                lfn_parts.sort_by_key(|(seq, _)| *seq);
                let joined: String = lfn_parts.iter().map(|(_, s)| s.as_str()).collect();
                lfn_parts.clear();
                let cleaned = joined.trim_matches('\0').trim().to_string();
                if cleaned.is_empty() {
                    decode_short_name(chunk, is_deleted)
                } else {
                    cleaned
                }
            } else {
                decode_short_name(chunk, is_deleted)
            };

            if name == "." || name == ".." || name.is_empty() {
                continue;
            }

            let clus_hi = u16::from_le_bytes([chunk[20], chunk[21]]) as u64;
            let clus_lo = u16::from_le_bytes([chunk[26], chunk[27]]) as u64;
            let first_cluster = (clus_hi << 16) | clus_lo;
            let file_size = u32::from_le_bytes([chunk[28], chunk[29], chunk[30], chunk[31]]) as u64;

            // Directory: enqueue to scan subdirectories too
            if attr & 0x10 != 0 {
                if let Some(sub_off) = cluster_to_offset(first_cluster) {
                    let sub_path = if dir_path == "/" {
                        format!("/{}", name)
                    } else {
                        format!("{}/{}", dir_path, name)
                    };
                    dir_queue.push((sub_off, cluster_size * 2, sub_path, depth + 1));
                }
                continue;
            }

            if is_deleted && file_size > 0 && first_cluster >= 2 {
                if let Some(data_off) = cluster_to_offset(first_cluster) {
                    let ext = Path::new(&name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_lowercase();
                    let mod_time = decode_fat_datetime(
                        u16::from_le_bytes([chunk[24], chunk[25]]),
                        u16::from_le_bytes([chunk[22], chunk[23]]),
                    );
                    let avail = total_size.saturating_sub(data_off);
                    let rec_size = file_size.min(avail);
                    let (integrity, sig_detail) =
                        verify_cluster_integrity(file, data_off, rec_size, &ext);
                    let full_orig = if dir_path == "/" {
                        format!("/{}", name)
                    } else {
                        format!("{}/{}", dir_path, name)
                    };

                    results.push(RecoveredFile {
                        id: next_id,
                        name,
                        extension: ext.clone(),
                        category: FileCategory::from_extension(&ext),
                        size: rec_size,
                        offset: data_off,
                        method: RecoveryMethod::DeletedFat,
                        integrity,
                        modified_time: mod_time,
                        signature_info: format!("FAT Deleted (Cluster {}) • {}", first_cluster, sig_detail),
                        original_path: full_orig,
                        location: DataLocation::FatClusters {
                            source_path: source_path.to_path_buf(),
                            clusters: vec![(data_off, rec_size)],
                            exact_size: rec_size,
                        },
                        selected: false,
                    });
                    next_id += 1;
                }
            }
        }
    }

    results
}

/// Verify whether the bytes at `data_off` still match the expected file format,
/// or if the clusters were partially / completely overwritten by newer writes.
fn verify_cluster_integrity(
    file: &mut File,
    data_off: u64,
    rec_size: u64,
    ext: &str,
) -> (Integrity, &'static str) {
    if rec_size == 0 {
        return (Integrity::Unknown, "Empty");
    }
    let aligned_off = data_off & !4095;
    let skip = (data_off - aligned_off) as usize;
    let mut raw_head = vec![0u8; 4096];
    if file.seek(SeekFrom::Start(aligned_off)).is_err() || file.read(&mut raw_head).unwrap_or(0) <= skip {
        return (Integrity::Unknown, "Unreadable sector");
    }
    let head_len = (rec_size as usize).min(64).min(raw_head.len() - skip);
    let h = &raw_head[skip..skip + head_len];
    if h.iter().all(|&b| b == 0) {
        return (Integrity::Unknown, "Wiped / Zeroed (Overwritten)");
    }

    let header_ok = match ext {
        "png" => h.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]),
        "jpg" | "jpeg" => h.len() >= 3 && h[0] == 0xFF && h[1] == 0xD8 && h[2] == 0xFF,
        "gif" => h.starts_with(b"GIF87a") || h.starts_with(b"GIF89a"),
        "bmp" => h.starts_with(b"BM"),
        "webp" => h.len() >= 12 && h.starts_with(b"RIFF") && &h[8..12] == b"WEBP",
        "pdf" => h.starts_with(b"%PDF-"),
        "zip" | "docx" | "xlsx" | "pptx" => h.starts_with(&[0x50, 0x4B, 0x03, 0x04]),
        "txt" | "md" | "json" | "xml" | "csv" | "log" => {
            std::str::from_utf8(h).is_ok()
                || h.iter()
                    .filter(|&&b| b == b'\n' || b == b'\r' || b == b'\t' || (0x20..=0x7E).contains(&b))
                    .count()
                    * 100
                    >= h.len() * 80
        }
        _ => true,
    };

    if !header_ok {
        return (Integrity::Unknown, "Header overwritten (Clusters reused)");
    }

    // Check tail for formats with known EOF markers
    if rec_size >= 16 {
        let tail_off = data_off + rec_size - (rec_size as usize).min(256) as u64;
        let tail_aligned = tail_off & !4095;
        let tail_skip = (tail_off - tail_aligned) as usize;
        let tail_len = (rec_size as usize).min(256);
        let mut raw_tail = vec![0u8; (tail_skip + tail_len + 4095) & !4095];
        if file.seek(SeekFrom::Start(tail_aligned)).is_ok() {
            if let Ok(n) = file.read(&mut raw_tail) {
                if n >= tail_skip + tail_len {
                    let tail = &raw_tail[tail_skip..tail_skip + tail_len];
                    let tail_ok = match ext {
                        "png" => tail.windows(4).any(|w| w == b"IEND"),
                        "jpg" | "jpeg" => tail.windows(2).any(|w| w == [0xFF, 0xD9]),
                        "gif" => tail.ends_with(&[0x00, 0x3B]),
                        "pdf" => tail.windows(5).any(|w| w == b"%%EOF"),
                        _ => true,
                    };
                    if !tail_ok {
                        return (Integrity::Partial, "Partially overwritten (Tail damaged)");
                    }
                }
            }
        }
    }

    (Integrity::Good, "Header & tail intact")
}

fn decode_short_name(entry: &[u8], is_deleted: bool) -> String {
    let mut name_bytes = entry[0..8].to_vec();
    if is_deleted && name_bytes[0] == 0xE5 {
        name_bytes[0] = b'_';
    }
    let base = String::from_utf8_lossy(&name_bytes).trim_end().to_string();
    let ext = String::from_utf8_lossy(&entry[8..11]).trim_end().to_string();
    if ext.is_empty() {
        base
    } else {
        format!("{}.{}", base, ext)
    }
}

fn decode_lfn_entry(entry: &[u8]) -> String {
    let mut units = Vec::with_capacity(13);
    for &(start, count) in &[(1usize, 5usize), (14, 6), (28, 2)] {
        for j in 0..count {
            let off = start + j * 2;
            let u = u16::from_le_bytes([entry[off], entry[off + 1]]);
            if u == 0x0000 || u == 0xFFFF {
                break;
            }
            units.push(u);
        }
    }
    String::from_utf16_lossy(&units)
}

fn decode_fat_datetime(date: u16, time: u16) -> Option<String> {
    if date == 0 {
        return None;
    }
    let year = 1980 + ((date >> 9) & 0x7F) as u32;
    let month = ((date >> 5) & 0x0F) as u32;
    let day = (date & 0x1F) as u32;
    let hour = ((time >> 11) & 0x1F) as u32;
    let min = ((time >> 5) & 0x3F) as u32;
    let sec = ((time & 0x1F) * 2) as u32;
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        year, month, day, hour, min, sec
    ))
}

fn scan_ntfs_mft(
    file: &mut File,
    source_path: &Path,
    part_offset: u64,
    total_size: u64,
    boot: &[u8; 512],
    start_id: usize,
    stop_flag: &AtomicBool,
) -> Vec<RecoveredFile> {
    let mut results = Vec::new();
    let mut next_id = start_id;

    let bytes_per_sec = u16::from_le_bytes([boot[11], boot[12]]) as u64;
    let sec_per_clus = boot[13] as u64;
    let cluster_size = bytes_per_sec * sec_per_clus;
    if cluster_size == 0 {
        return results;
    }

    let mft_lcn = u64::from_le_bytes(boot[48..56].try_into().unwrap_or([0; 8]));
    let raw_rec_size = boot[64] as i8;
    let mft_record_size: usize = if raw_rec_size < 0 {
        1usize << ((-raw_rec_size) as u32)
    } else {
        (raw_rec_size as usize) * (cluster_size as usize)
    };

    if !(512..=4096).contains(&mft_record_size) {
        return results;
    }

    let mft_offset = part_offset + mft_lcn * cluster_size;
    if mft_offset >= total_size {
        return results;
    }

    // Scan up to 65,536 MFT records (or until EOF) and build parent-child directory map
    let max_records = 65536u64;
    let mut rec_buf = vec![0u8; mft_record_size];
    let mut mft_entries: std::collections::HashMap<u64, (String, u64)> =
        std::collections::HashMap::new();
    struct PendingNtfsFile {
        idx: u64,
        rec_off: u64,
        name: String,
        parent_ref: u64,
        loc: DataLocation,
        size: u64,
        integrity: Integrity,
    }
    let mut pending: Vec<PendingNtfsFile> = Vec::new();

    for idx in 0..max_records {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let rec_off = mft_offset + idx * mft_record_size as u64;
        if rec_off + mft_record_size as u64 > total_size {
            break;
        }
        if file.seek(SeekFrom::Start(rec_off)).is_err() || file.read_exact(&mut rec_buf).is_err() {
            break;
        }
        if &rec_buf[0..4] != b"FILE" {
            continue;
        }

        let flags = u16::from_le_bytes([rec_buf[22], rec_buf[23]]);
        // Bit 0 = In Use (1), 0 = Deleted; Bit 1 = Directory
        let is_deleted = (flags & 0x01) == 0;
        let is_dir = (flags & 0x02) != 0;

        let first_attr_off = u16::from_le_bytes([rec_buf[20], rec_buf[21]]) as usize;
        if first_attr_off >= mft_record_size {
            continue;
        }

        let mut pos = first_attr_off;
        let mut file_name: Option<(String, u8, u64)> = None;
        let mut data_loc: Option<(DataLocation, u64, Integrity)> = None;

        while pos + 16 <= mft_record_size {
            let attr_type = u32::from_le_bytes(rec_buf[pos..pos + 4].try_into().unwrap_or([0; 4]));
            if attr_type == 0xFFFFFFFF {
                break;
            }
            let attr_len = u32::from_le_bytes(rec_buf[pos + 4..pos + 8].try_into().unwrap_or([0; 4])) as usize;
            if attr_len < 16 || pos + attr_len > mft_record_size {
                break;
            }

            let non_resident = rec_buf[pos + 8];
            let name_len = rec_buf[pos + 9];

            // $FILE_NAME (0x30)
            if attr_type == 0x30 && non_resident == 0 {
                let content_off = u16::from_le_bytes([rec_buf[pos + 20], rec_buf[pos + 21]]) as usize;
                let abs_c = pos + content_off;
                if abs_c + 66 <= pos + attr_len {
                    let parent_ref = u64::from_le_bytes([
                        rec_buf[abs_c],
                        rec_buf[abs_c + 1],
                        rec_buf[abs_c + 2],
                        rec_buf[abs_c + 3],
                        rec_buf[abs_c + 4],
                        rec_buf[abs_c + 5],
                        0,
                        0,
                    ]);
                    let fn_len = rec_buf[abs_c + 64] as usize;
                    let namespace = rec_buf[abs_c + 65];
                    let fn_start = abs_c + 66;
                    if fn_start + fn_len * 2 <= pos + attr_len {
                        let utf16: Vec<u16> = rec_buf[fn_start..fn_start + fn_len * 2]
                            .chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .collect();
                        let decoded = String::from_utf16_lossy(&utf16);
                        // Prefer non-DOS (namespace != 2) and longer names
                        let replace = match &file_name {
                            None => true,
                            Some((prev, prev_ns, _)) => {
                                (*prev_ns == 2 && namespace != 2)
                                    || ((namespace != 2 || *prev_ns == 2) && decoded.len() >= prev.len())
                            }
                        };
                        if replace && !decoded.is_empty() {
                            file_name = Some((decoded, namespace, parent_ref));
                        }
                    }
                }
            }
            // $DATA (0x80) unnamed stream (only needed for deleted files)
            else if is_deleted && !is_dir && attr_type == 0x80 && name_len == 0 {
                if non_resident == 0 {
                    let content_len = u32::from_le_bytes(
                        rec_buf[pos + 16..pos + 20].try_into().unwrap_or([0; 4]),
                    ) as usize;
                    let content_off = u16::from_le_bytes([rec_buf[pos + 20], rec_buf[pos + 21]]) as usize;
                    if pos + content_off + content_len <= pos + attr_len && content_len > 0 {
                        let bytes = rec_buf[pos + content_off..pos + content_off + content_len].to_vec();
                        data_loc = Some((
                            DataLocation::ResidentBytes(bytes),
                            content_len as u64,
                            Integrity::Good,
                        ));
                    }
                } else if pos + 64 <= pos + attr_len {
                    let real_size = u64::from_le_bytes(
                        rec_buf[pos + 48..pos + 56].try_into().unwrap_or([0; 8]),
                    );
                    let run_off = u16::from_le_bytes([rec_buf[pos + 32], rec_buf[pos + 33]]) as usize;
                    if run_off < attr_len && real_size > 0 {
                        let runs = parse_ntfs_data_runs(
                            &rec_buf[pos + run_off..pos + attr_len],
                            part_offset,
                            cluster_size,
                            total_size,
                        );
                        if !runs.is_empty() {
                            data_loc = Some((
                                DataLocation::FatClusters {
                                    source_path: source_path.to_path_buf(),
                                    clusters: runs,
                                    exact_size: real_size,
                                },
                                real_size,
                                Integrity::Good,
                            ));
                        }
                    }
                }
            }

            pos += attr_len;
        }

        if let Some((name, _, parent_ref)) = file_name {
            mft_entries.insert(idx, (name.clone(), parent_ref));
            if is_deleted && !is_dir {
                if let Some((loc, size, integrity)) = data_loc {
                    pending.push(PendingNtfsFile {
                        idx,
                        rec_off,
                        name,
                        parent_ref,
                        loc,
                        size,
                        integrity,
                    });
                }
            }
        }
    }

    for p in pending {
        let full_path = resolve_ntfs_path(p.parent_ref, &p.name, &mft_entries);
        let ext = Path::new(&p.name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        results.push(RecoveredFile {
            id: next_id,
            name: p.name,
            extension: ext.clone(),
            category: FileCategory::from_extension(&ext),
            size: p.size,
            offset: p.rec_off,
            method: RecoveryMethod::DeletedNtfs,
            integrity: p.integrity,
            modified_time: None,
            signature_info: format!("NTFS $MFT Record #{}", p.idx),
            original_path: full_path,
            location: p.loc,
            selected: false,
        });
        next_id += 1;
    }

    results
}

fn resolve_ntfs_path(
    mut parent_ref: u64,
    leaf_name: &str,
    mft_entries: &std::collections::HashMap<u64, (String, u64)>,
) -> String {
    let mut parts: Vec<String> = vec![leaf_name.to_string()];
    let mut seen = std::collections::HashSet::new();
    for _ in 0..32 {
        // MFT record #5 is the NTFS root directory "."
        if parent_ref == 5 || !seen.insert(parent_ref) {
            break;
        }
        if let Some((dir_name, next_parent)) = mft_entries.get(&parent_ref) {
            if dir_name != "." && !dir_name.is_empty() {
                parts.push(dir_name.clone());
            }
            if *next_parent == parent_ref {
                break;
            }
            parent_ref = *next_parent;
        } else {
            parts.push("Lost & Found".to_string());
            break;
        }
    }
    parts.reverse();
    format!("/{}", parts.join("/"))
}

fn parse_ntfs_data_runs(
    data: &[u8],
    part_offset: u64,
    cluster_size: u64,
    total_size: u64,
) -> Vec<(u64, u64)> {
    let mut runs = Vec::new();
    let mut i = 0;
    let mut prev_lcn: i64 = 0;

    while i < data.len() {
        let header = data[i];
        if header == 0 {
            break;
        }
        i += 1;
        let len_bytes = (header & 0x0F) as usize;
        let off_bytes = ((header >> 4) & 0x0F) as usize;
        if len_bytes == 0 || i + len_bytes + off_bytes > data.len() || len_bytes > 8 || off_bytes > 8 {
            break;
        }

        let mut run_len: u64 = 0;
        for b in 0..len_bytes {
            run_len |= (data[i + b] as u64) << (8 * b);
        }
        i += len_bytes;

        let mut run_off: i64 = 0;
        for b in 0..off_bytes {
            run_off |= (data[i + b] as i64) << (8 * b);
        }
        if off_bytes > 0 && (data[i + off_bytes - 1] & 0x80) != 0 {
            for b in off_bytes..8 {
                run_off |= 0xFFi64 << (8 * b);
            }
        }
        i += off_bytes;

        prev_lcn += run_off;
        if prev_lcn > 0 && run_len > 0 {
            let byte_off = part_offset + (prev_lcn as u64) * cluster_size;
            let byte_len = run_len * cluster_size;
            if byte_off < total_size {
                runs.push((byte_off, byte_len.min(total_size - byte_off)));
            }
        }
    }
    runs
}

/// Scan an exFAT partition for deleted File Directory Entries (0x05) + Stream Extension (0x40) + File Name (0x41).
fn scan_exfat_deleted(
    file: &mut File,
    source_path: &Path,
    part_offset: u64,
    total_size: u64,
    boot: &[u8; 512],
    start_id: usize,
    stop_flag: &AtomicBool,
) -> Vec<RecoveredFile> {
    let mut results = Vec::new();
    let mut next_id = start_id;

    let cluster_heap_offset_secs = u32::from_le_bytes(boot[88..92].try_into().unwrap_or([0; 4])) as u64;
    let root_dir_cluster = u32::from_le_bytes(boot[96..100].try_into().unwrap_or([0; 4])) as u64;
    let bytes_per_sec_shift = boot[108] as u32;
    let sec_per_clus_shift = boot[109] as u32;

    if !(9..=12).contains(&bytes_per_sec_shift) || sec_per_clus_shift > 16 {
        return results;
    }

    let bytes_per_sec = 1u64 << bytes_per_sec_shift;
    let cluster_size = bytes_per_sec << sec_per_clus_shift;
    let cluster_heap_start = part_offset + cluster_heap_offset_secs * bytes_per_sec;

    let cluster_to_offset = |c: u64| -> Option<u64> {
        if c < 2 {
            return None;
        }
        let off = cluster_heap_start + (c - 2) * cluster_size;
        if off < total_size {
            Some(off)
        } else {
            None
        }
    };

    let Some(root_off) = cluster_to_offset(root_dir_cluster) else {
        return results;
    };

    let read_len = (cluster_size * 4).min(total_size.saturating_sub(root_off)).min(512 * 1024) as usize;
    if read_len < 96 {
        return results;
    }
    let mut buf = vec![0u8; read_len];
    if file.seek(SeekFrom::Start(root_off)).is_err() || file.read_exact(&mut buf).is_err() {
        return results;
    }

    let entries: Vec<&[u8]> = buf.chunks_exact(32).collect();
    let mut i = 0;
    while i < entries.len() {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let e = entries[i];
        let etype = e[0];
        if etype == 0x00 {
            break;
        }
        // Deleted File Directory Entry = 0x05 (active is 0x85)
        if etype == 0x05 {
            let sec_count = e[1] as usize;
            let file_attrs = u16::from_le_bytes([e[4], e[5]]);
            let is_dir = (file_attrs & 0x10) != 0;

            if !is_dir && sec_count >= 2 && i + sec_count < entries.len() {
                let stream = entries[i + 1];
                // Deleted Stream Extension = 0x40 (active is 0xC0)
                if stream[0] == 0x40 || stream[0] == 0xC0 {
                    let name_len = stream[3] as usize;
                    let first_cluster = u32::from_le_bytes(stream[20..24].try_into().unwrap_or([0; 4])) as u64;
                    let data_len = u64::from_le_bytes(stream[24..32].try_into().unwrap_or([0; 8]));

                    let mut utf16_units = Vec::with_capacity(name_len);
                    for j in 2..=sec_count {
                        let ne = entries[i + j];
                        if ne[0] != 0x41 && ne[0] != 0xC1 {
                            break;
                        }
                        for k in 0..15 {
                            if utf16_units.len() >= name_len {
                                break;
                            }
                            let u = u16::from_le_bytes([ne[2 + k * 2], ne[3 + k * 2]]);
                            if u == 0 {
                                break;
                            }
                            utf16_units.push(u);
                        }
                    }

                    let name = String::from_utf16_lossy(&utf16_units);
                    if !name.is_empty() && data_len > 0 {
                        if let Some(data_off) = cluster_to_offset(first_cluster) {
                            let avail = total_size.saturating_sub(data_off);
                            let rec_size = data_len.min(avail);
                            let ext = Path::new(&name)
                                .extension()
                                .and_then(|s| s.to_str())
                                .unwrap_or("")
                                .to_lowercase();
                            let (integrity, sig_detail) =
                                verify_cluster_integrity(file, data_off, rec_size, &ext);

                            results.push(RecoveredFile {
                                id: next_id,
                                name: name.clone(),
                                extension: ext.clone(),
                                category: FileCategory::from_extension(&ext),
                                size: rec_size,
                                offset: data_off,
                                method: RecoveryMethod::DeletedExFat,
                                integrity,
                                modified_time: None,
                                signature_info: format!("exFAT Deleted (Cluster {}) • {}", first_cluster, sig_detail),
                                original_path: format!("/{}", name),
                                location: DataLocation::FatClusters {
                                    source_path: source_path.to_path_buf(),
                                    clusters: vec![(data_off, rec_size)],
                                    exact_size: rec_size,
                                },
                                selected: false,
                            });
                            next_id += 1;
                        }
                    }
                }
            }
            i += 1 + sec_count;
            continue;
        }
        i += 1;
    }

    results
}

/// Scan an ext2/ext3/ext4 partition for deleted inodes (i_dtime != 0 && i_links_count == 0 && i_size > 0).
fn scan_ext_deleted(
    file: &mut File,
    source_path: &Path,
    part_offset: u64,
    total_size: u64,
    start_id: usize,
    stop_flag: &AtomicBool,
) -> Vec<RecoveredFile> {
    let mut results = Vec::new();
    let mut next_id = start_id;

    let mut block = [0u8; 4096];
    if part_offset + 4096 > total_size {
        return results;
    }
    if file.seek(SeekFrom::Start(part_offset)).is_err() || file.read_exact(&mut block).is_err() {
        return results;
    }
    let sb = &block[1024..1280];

    let magic = u16::from_le_bytes([sb[0x38], sb[0x39]]);
    if magic != 0xEF53 {
        return results;
    }

    let inodes_count = u32::from_le_bytes(sb[0x00..0x04].try_into().unwrap_or([0; 4])) as u64;
    let log_block_size = u32::from_le_bytes(sb[0x18..0x1C].try_into().unwrap_or([0; 4]));
    let blocks_per_group = u32::from_le_bytes(sb[0x20..0x24].try_into().unwrap_or([0; 4])) as u64;
    let inodes_per_group = u32::from_le_bytes(sb[0x28..0x2C].try_into().unwrap_or([0; 4])) as u64;
    let inode_size = u16::from_le_bytes([sb[0x58], sb[0x59]]).max(128) as usize;
    let feature_incompat = u32::from_le_bytes(sb[0x60..0x64].try_into().unwrap_or([0; 4]));
    let raw_desc_size = u16::from_le_bytes([sb[0xFE], sb[0xFF]]) as u64;
    let desc_size = if (feature_incompat & 0x80) != 0 && raw_desc_size >= 64 {
        raw_desc_size
    } else {
        32
    };

    if log_block_size > 6 || inodes_per_group == 0 || blocks_per_group == 0 {
        return results;
    }
    let block_size = 1024u64 << log_block_size;
    let gdt_off = if block_size == 1024 {
        part_offset + 2048
    } else {
        part_offset + block_size
    };

    let num_groups = inodes_count.div_ceil(inodes_per_group).min(2048);
    let mut inode_buf = vec![0u8; inode_size];
    let mut gd = vec![0u8; desc_size as usize];

    for grp in 0..num_groups {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let gd_off = gdt_off + grp * desc_size;
        if file.seek(SeekFrom::Start(gd_off)).is_err() || file.read_exact(&mut gd).is_err() {
            break;
        }
        let inode_table_lo = u32::from_le_bytes(gd[8..12].try_into().unwrap_or([0; 4])) as u64;
        let inode_table_hi = if desc_size >= 64 {
            u32::from_le_bytes(gd[0x28..0x2C].try_into().unwrap_or([0; 4])) as u64
        } else {
            0
        };
        let inode_table_blk = (inode_table_hi << 32) | inode_table_lo;
        if inode_table_blk == 0 {
            continue;
        }
        let inode_table_off = part_offset + inode_table_blk * block_size;
        let check_inodes = inodes_per_group;

        for idx in 0..check_inodes {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            let ino_off = inode_table_off + idx * inode_size as u64;
            if ino_off + inode_size as u64 > total_size {
                break;
            }
            if file.seek(SeekFrom::Start(ino_off)).is_err() || file.read_exact(&mut inode_buf).is_err() {
                break;
            }

            let i_mode = u16::from_le_bytes([inode_buf[0], inode_buf[1]]);
            let i_size_lo = u32::from_le_bytes(inode_buf[4..8].try_into().unwrap_or([0; 4])) as u64;
            let i_size_hi = if inode_size >= 128 {
                u32::from_le_bytes(inode_buf[0x6C..0x70].try_into().unwrap_or([0; 4])) as u64
            } else {
                0
            };
            let i_size = (i_size_hi << 32) | i_size_lo;
            let i_dtime = u32::from_le_bytes(inode_buf[20..24].try_into().unwrap_or([0; 4]));
            let i_links = u16::from_le_bytes([inode_buf[26], inode_buf[27]]);
            let i_flags = u32::from_le_bytes(inode_buf[32..36].try_into().unwrap_or([0; 4]));

            // Regular file (0x8000), deleted (i_dtime != 0, i_links == 0), non-empty
            if (i_mode & 0xF000) != 0x8000 || i_dtime == 0 || i_links != 0 || i_size == 0 {
                continue;
            }

            // Direct blocks (i_block[0..12] at offset 40..88) or extent header (0xF30A)
            let mut clusters = Vec::new();
            let extent_magic = u16::from_le_bytes([inode_buf[40], inode_buf[41]]);
            if (i_flags & 0x0008_0000) != 0 && extent_magic == 0xF30A {
                collect_ext4_extents(
                    file,
                    part_offset,
                    block_size,
                    total_size,
                    &inode_buf[40..100],
                    0,
                    &mut clusters,
                );
            } else {
                for b in 0..12 {
                    let blk = u32::from_le_bytes(
                        inode_buf[40 + b * 4..44 + b * 4].try_into().unwrap_or([0; 4]),
                    ) as u64;
                    if blk > 0 {
                        let b_off = part_offset + blk * block_size;
                        if b_off < total_size {
                            clusters.push((b_off, block_size.min(total_size - b_off)));
                        }
                    }
                }
            }

            if !clusters.is_empty() {
                let first_off = clusters[0].0;
                let ino_num = grp * inodes_per_group + idx + 1;
                let ext = guess_ext_from_offset(file, first_off);
                let name = format!("inode_{}.{}", ino_num, ext);
                results.push(RecoveredFile {
                    id: next_id,
                    name: name.clone(),
                    extension: ext.to_string(),
                    category: FileCategory::from_extension(ext),
                    size: i_size,
                    offset: first_off,
                    method: RecoveryMethod::DeletedExt,
                    integrity: Integrity::Good,
                    modified_time: None,
                    signature_info: format!("ext2/3/4 Deleted Inode #{}", ino_num),
                    original_path: format!("/Lost & Found (ext4)/{}", name),
                    location: DataLocation::FatClusters {
                        source_path: source_path.to_path_buf(),
                        clusters,
                        exact_size: i_size,
                    },
                    selected: false,
                });
                next_id += 1;
            }
        }
    }

    results
}

fn collect_ext4_extents(
    file: &mut File,
    part_offset: u64,
    block_size: u64,
    total_size: u64,
    node_bytes: &[u8],
    recursion: u8,
    out: &mut Vec<(u64, u64)>,
) {
    if recursion > 4 || node_bytes.len() < 12 {
        return;
    }
    let magic = u16::from_le_bytes([node_bytes[0], node_bytes[1]]);
    if magic != 0xF30A {
        return;
    }
    let eh_entries = u16::from_le_bytes([node_bytes[2], node_bytes[3]]) as usize;
    let eh_depth = u16::from_le_bytes([node_bytes[6], node_bytes[7]]);
    let max_possible = (node_bytes.len() - 12) / 12;
    let count = eh_entries.min(max_possible);

    if eh_depth == 0 {
        for e in 0..count {
            let base = 12 + e * 12;
            let raw_len = u16::from_le_bytes([node_bytes[base + 4], node_bytes[base + 5]]);
            let ee_len = (raw_len & 0x7FFF) as u64;
            let ee_start_hi = u16::from_le_bytes([node_bytes[base + 6], node_bytes[base + 7]]) as u64;
            let ee_start_lo =
                u32::from_le_bytes(node_bytes[base + 8..base + 12].try_into().unwrap_or([0; 4]))
                    as u64;
            let phys_blk = (ee_start_hi << 32) | ee_start_lo;
            if phys_blk > 0 && ee_len > 0 {
                let b_off = part_offset + phys_blk * block_size;
                if b_off < total_size {
                    out.push((b_off, (ee_len * block_size).min(total_size - b_off)));
                }
            }
        }
    } else {
        let mut child_buf = vec![0u8; block_size as usize];
        for e in 0..count {
            let base = 12 + e * 12;
            let ei_leaf_lo =
                u32::from_le_bytes(node_bytes[base + 4..base + 8].try_into().unwrap_or([0; 4]))
                    as u64;
            let ei_leaf_hi = u16::from_le_bytes([node_bytes[base + 8], node_bytes[base + 9]]) as u64;
            let leaf_blk = (ei_leaf_hi << 32) | ei_leaf_lo;
            if leaf_blk > 0 {
                let c_off = part_offset + leaf_blk * block_size;
                if c_off + block_size <= total_size
                    && file.seek(SeekFrom::Start(c_off)).is_ok()
                    && file.read_exact(&mut child_buf).is_ok()
                {
                    collect_ext4_extents(
                        file,
                        part_offset,
                        block_size,
                        total_size,
                        &child_buf,
                        recursion + 1,
                        out,
                    );
                }
            }
        }
    }
}

fn guess_ext_from_offset(file: &mut File, offset: u64) -> &'static str {
    let mut hdr = [0u8; 32];
    if file.seek(SeekFrom::Start(offset)).is_err() || file.read_exact(&mut hdr).is_err() {
        return "bin";
    }
    if hdr.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "jpg"
    } else if hdr.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        "png"
    } else if hdr.starts_with(b"GIF87a") || hdr.starts_with(b"GIF89a") {
        "gif"
    } else if hdr.starts_with(b"%PDF-") {
        "pdf"
    } else if hdr.starts_with(&[0x50, 0x4B, 0x03, 0x04]) {
        "zip"
    } else if hdr.starts_with(b"RIFF") && &hdr[8..12] == b"WEBP" {
        "webp"
    } else if hdr.starts_with(b"RIFF") && &hdr[8..12] == b"WAVE" {
        "wav"
    } else if hdr.starts_with(b"SQLite format 3\0") {
        "sqlite"
    } else if hdr.starts_with(&[0x1F, 0x8B, 0x08]) {
        "gz"
    } else if hdr.starts_with(b"7z\xBC\xAF\x27\x1C") {
        "7z"
    } else if hdr.starts_with(b"Rar!\x1A\x07") {
        "rar"
    } else if hdr.iter().all(|&b| b == b'\n' || b == b'\r' || b == b'\t' || (0x20..0x7F).contains(&b)) {
        "txt"
    } else {
        "bin"
    }
}

/// Scan a directory for Trash/Recycle Bin items, orphaned temp/backup files,
/// and any disk images (.img, .dd, .raw, .iso) contained inside.
pub fn scan_directory_deleted<F>(
    dir_path: &Path,
    start_id: usize,
    stop_flag: &AtomicBool,
    mut on_found: F,
) -> Vec<RecoveredFile>
where
    F: FnMut(RecoveredFile),
{
    let mut results = Vec::new();
    let mut next_id = start_id;
    let mut seen_paths = std::collections::HashSet::<PathBuf>::new();

    // Also check common Trash / Recycle Bin folders inside dir_path,
    // and if dir_path is under the user's home directory, check the user's Trash!
    // Note: use `original_user_home()` as well as `dirs::home_dir()` because on Linux/macOS
    // elevated runs (pkexec/sudo) set `HOME` to `/root`.
    let mut search_roots = vec![dir_path.to_path_buf()];
    for sub in [".Trash", ".Trashes", "$RECYCLE.BIN", ".local/share/Trash/files"] {
        let candidate = dir_path.join(sub);
        if candidate.is_dir() {
            search_roots.push(candidate);
        }
    }
    let canon_dir = dir_path.canonicalize().unwrap_or_else(|_| dir_path.to_path_buf());
    let mut home_candidates: Vec<PathBuf> = Vec::new();
    if let Some(h) = crate::platform::original_user_home() {
        home_candidates.push(h);
    }
    if let Some(h) = dirs::home_dir() {
        if !home_candidates.contains(&h) {
            home_candidates.push(h);
        }
    }
    for home in home_candidates {
        let canon_home = home.canonicalize().unwrap_or_else(|_| home.clone());
        if dir_path.starts_with(&home) || canon_dir.starts_with(&canon_home) {
            for user_trash in [".Trash", ".local/share/Trash/files"] {
                let candidate = home.join(user_trash);
                if candidate.is_dir() && !search_roots.contains(&candidate) {
                    search_roots.push(candidate);
                }
            }
        }
    }
    // Also check mount-point Freedesktop Trash directories (e.g. `<mount>/.Trash-<uid>/files`
    // and `<mount>/.Trash/<uid>/files`) for files deleted on non-home Linux partitions/drives.
    if let Some((_, mount_point)) = crate::disk::resolve_volume_for_path(dir_path) {
        #[cfg(target_os = "linux")]
        {
            if let Some(uid) = crate::platform::original_user_uid() {
                for rel_trash in [
                    format!(".Trash-{}/files", uid),
                    format!(".Trash/{}/files", uid),
                ] {
                    let cand = mount_point.join(rel_trash);
                    if cand.is_dir() && !search_roots.contains(&cand) {
                        search_roots.push(cand);
                    }
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(&mount_point) {
            for e in entries.flatten() {
                let name = e.file_name();
                let s = name.to_string_lossy();
                if s.starts_with(".Trash-") {
                    let cand = e.path().join("files");
                    if cand.is_dir() && !search_roots.contains(&cand) {
                        search_roots.push(cand);
                    }
                }
            }
        }
    }

    for root in search_roots {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        for entry in WalkDir::new(&root).follow_links(false).into_iter().flatten() {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path().to_path_buf();
            if !seen_paths.insert(path.clone()) {
                continue;
            }

            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();

            let in_trash = path.components().any(|c| {
                let s = c.as_os_str().to_string_lossy();
                s.eq_ignore_ascii_case(".Trash")
                    || s.eq_ignore_ascii_case(".Trashes")
                    || s.eq_ignore_ascii_case("$RECYCLE.BIN")
                    || s.eq_ignore_ascii_case("Trash")
                    || s.starts_with(".Trash-")
            });

            let is_temp_or_backup = file_name.starts_with("~$")
                || file_name.starts_with("._")
                || file_name.ends_with(".bak")
                || file_name.ends_with(".tmp")
                || file_name.ends_with(".swp")
                || file_name.ends_with(".orig");

            let is_disk_image = matches!(ext.as_str(), "img" | "dd" | "raw" | "iso");

            if in_trash || is_temp_or_backup {
                if let Ok(meta) = entry.metadata() {
                    let method = if in_trash {
                        RecoveryMethod::TrashItem
                    } else {
                        RecoveryMethod::OrphanedTemp
                    };
                    let (orig_path, del_time) = if in_trash {
                        if let Some((trash_orig, dt)) = read_freedesktop_trash_info(&path) {
                            let orig_p = PathBuf::from(&trash_orig);
                            let orig_norm = normalize_path_lexical(&orig_p);
                            let dir_norm = normalize_path_lexical(dir_path);
                            let canon_norm = normalize_path_lexical(&canon_dir);
                            // When scanning a specific directory (e.g. ~/Documents), skip user Trash items
                            // whose recorded original path belongs to a different folder.
                            let belongs_to_dir = orig_p.starts_with(dir_path)
                                || orig_p.starts_with(&canon_dir)
                                || orig_norm.starts_with(&dir_norm)
                                || orig_norm.starts_with(&canon_norm);
                            if !belongs_to_dir {
                                continue;
                            }
                            (trash_orig, dt)
                        } else {
                            (path.display().to_string(), None)
                        }
                    } else {
                        (path.display().to_string(), None)
                    };
                    let item = RecoveredFile {
                        id: next_id,
                        name: file_name,
                        extension: ext.clone(),
                        category: FileCategory::from_extension(&ext),
                        size: meta.len(),
                        offset: 0,
                        method,
                        integrity: Integrity::Good,
                        modified_time: del_time,
                        signature_info: if in_trash {
                            "Trash / Deleted Item".to_string()
                        } else {
                            "Orphaned Backup / Temp".to_string()
                        },
                        original_path: orig_path,
                        location: DataLocation::FilePath(path),
                        selected: false,
                    };
                    next_id += 1;
                    on_found(item.clone());
                    results.push(item);
                }
            } else if is_disk_image {
                // Scan inside disk images found in the directory!
                if let Ok(fs_items) =
                    scan_filesystem_deleted(&path, next_id, stop_flag, |item| {
                        on_found(item);
                    })
                {
                    for item in fs_items {
                        next_id = next_id.max(item.id + 1);
                        results.push(item);
                    }
                }
            }
        }
    }

    results
}

/// Read Freedesktop `.trashinfo` metadata (used on Linux under `.../Trash/info/<rel>.trashinfo`)
/// to recover the original deleted path and deletion timestamp.
fn read_freedesktop_trash_info(trashed_file: &Path) -> Option<(String, Option<String>)> {
    let mut ancestor = trashed_file.parent()?;
    let files_dir = loop {
        if ancestor.file_name().and_then(|n| n.to_str()) == Some("files") {
            break ancestor;
        }
        ancestor = ancestor.parent()?;
    };
    let trash_root = files_dir.parent()?;
    let rel = trashed_file.strip_prefix(files_dir).ok()?;
    let top_name = rel.components().next()?.as_os_str().to_string_lossy();
    let info_path = trash_root.join("info").join(format!("{}.trashinfo", top_name));
    let content = std::fs::read_to_string(&info_path).ok()?;

    let mut orig_base: Option<String> = None;
    let mut del_date: Option<String> = None;
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("Path=") {
            orig_base = Some(percent_decode(val));
        } else if let Some(val) = trimmed.strip_prefix("DeletionDate=") {
            del_date = Some(val.to_string());
        }
    }

    let base_raw = orig_base?;
    // Per Freedesktop Trash spec, `Path=` may be relative to the top directory containing
    // the Trash directory (e.g. mount point for `<mount>/.Trash-<uid>` or `$HOME` for `~/.local/share/Trash`).
    let base_path = if Path::new(&base_raw).is_absolute() {
        PathBuf::from(&base_raw)
    } else {
        let base_dir = trash_top_base_dir(trash_root);
        base_dir.join(&base_raw)
    };
    let mut components = rel.components();
    components.next();
    let rest: PathBuf = components.collect();
    let full_orig = if rest.as_os_str().is_empty() {
        base_path.display().to_string()
    } else {
        base_path.join(rest).display().to_string()
    };
    Some((full_orig, del_date))
}

fn trash_top_base_dir(trash_root: &Path) -> PathBuf {
    // `~/.local/share/Trash` -> base is `$HOME` (3 levels up)
    if trash_root.ends_with(".local/share/Trash") {
        if let Some(p) = trash_root
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
        {
            return p.to_path_buf();
        }
    }
    // `<mount>/.Trash/<uid>` -> base is `<mount>` (2 levels up)
    if let Some(parent) = trash_root.parent() {
        if parent.file_name().and_then(|n| n.to_str()) == Some(".Trash") {
            if let Some(mnt) = parent.parent() {
                return mnt.to_path_buf();
            }
        }
        // `<mount>/.Trash-<uid>` -> base is `<mount>` (1 level up)
        return parent.to_path_buf();
    }
    PathBuf::from("/")
}

fn normalize_path_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Diagnostic summary from targeted ext2/3/4 directory scanning.
#[derive(Debug, Clone, Default)]
pub struct Ext4ScanDiagnostics {
    pub is_ext4: bool,
    pub dir_resolved: bool,
    pub slack_entries_found: usize,
    pub journal_descriptors_replayed: usize,
    pub unallocated_blocks_scanned: usize,
    pub recovered_from_journal: usize,
    pub recovered_from_unallocated: usize,
}

/// Targeted ext2/ext3/ext4 recovery for a specific directory (`rel_dir` relative to the
/// partition mount point, e.g. `/jx/Documents`).
/// Combines:
/// 1. Resolving the target directory inode and scanning directory block slack space for unlinked entries.
/// 2. Chronologically replaying the ext4 `jbd2` journal to recover pre-unlink inode sizes/extents and dir snapshots.
/// 3. Scanning unallocated (free) blocks in the target directory & unlinked inodes' block groups via
///    the ext4 block allocation bitmap, recovering `rm`-deleted files even when the inode was zeroed
///    and rotated out of the journal.
#[allow(dead_code)]
pub fn scan_ext4_directory_deleted<F>(
    dev_path: &Path,
    rel_dir: &str,
    start_id: usize,
    stop_flag: &AtomicBool,
    on_found: F,
) -> Vec<RecoveredFile>
where
    F: FnMut(RecoveredFile),
{
    let (items, _) =
        scan_ext4_directory_deleted_with_diag(dev_path, rel_dir, start_id, stop_flag, on_found);
    items
}

pub fn scan_ext4_directory_deleted_with_diag<F>(
    dev_path: &Path,
    rel_dir: &str,
    start_id: usize,
    stop_flag: &AtomicBool,
    mut on_found: F,
) -> (Vec<RecoveredFile>, Ext4ScanDiagnostics)
where
    F: FnMut(RecoveredFile),
{
    let mut results = Vec::new();
    let mut diag = Ext4ScanDiagnostics::default();
    let mut file = match File::open(dev_path) {
        Ok(f) => f,
        Err(_) => return (results, diag),
    };
    let total_size = crate::disk::get_block_device_size(dev_path);
    if total_size < 4096 {
        return (results, diag);
    }
    let partition_offsets = discover_partition_offsets(&mut file, total_size);
    let mut next_id = start_id;

    for part_offset in partition_offsets {
        if stop_flag.load(Ordering::Relaxed) || part_offset + 4096 > total_size {
            continue;
        }
        let mut sb_blk = [0u8; 4096];
        if file.seek(SeekFrom::Start(part_offset)).is_err() || file.read_exact(&mut sb_blk).is_err() {
            continue;
        }
        let sb = &sb_blk[1024..2048];
        if u16::from_le_bytes([sb[0x38], sb[0x39]]) != 0xEF53 {
            continue;
        }
        diag.is_ext4 = true;

        let inodes_count = u32::from_le_bytes(sb[0x00..0x04].try_into().unwrap_or([0; 4])) as u64;
        let blocks_count_lo = u32::from_le_bytes(sb[0x04..0x08].try_into().unwrap_or([0; 4])) as u64;
        let first_data_block = u32::from_le_bytes(sb[0x14..0x18].try_into().unwrap_or([0; 4])) as u64;
        let log_block_size = u32::from_le_bytes(sb[0x18..0x1C].try_into().unwrap_or([0; 4]));
        let blocks_per_group = u32::from_le_bytes(sb[0x20..0x24].try_into().unwrap_or([0; 4])) as u64;
        let inodes_per_group = u32::from_le_bytes(sb[0x28..0x2C].try_into().unwrap_or([0; 4])) as u64;
        let inode_size = u16::from_le_bytes([sb[0x58], sb[0x59]]).max(128) as usize;
        let feature_incompat = u32::from_le_bytes(sb[0x60..0x64].try_into().unwrap_or([0; 4]));
        let journal_inum_raw = u32::from_le_bytes(sb[0xE0..0xE4].try_into().unwrap_or([0; 4])) as u64;
        let journal_inum = if journal_inum_raw == 0 { 8 } else { journal_inum_raw };
        let raw_desc_size = u16::from_le_bytes([sb[0xFE], sb[0xFF]]) as u64;
        let is_64bit_fs = (feature_incompat & 0x80) != 0 && raw_desc_size >= 64;
        let desc_size = if is_64bit_fs { raw_desc_size } else { 32 };
        let blocks_count_hi = if is_64bit_fs {
            u32::from_le_bytes(sb[0x150..0x154].try_into().unwrap_or([0; 4])) as u64
        } else {
            0
        };
        let blocks_count = (blocks_count_hi << 32) | blocks_count_lo;

        if log_block_size > 6 || inodes_per_group == 0 || blocks_per_group == 0 {
            continue;
        }
        let block_size = 1024u64 << log_block_size;
        let gdt_off = if block_size == 1024 {
            part_offset + 2048
        } else {
            part_offset + block_size
        };

        let num_groups = inodes_count.div_ceil(inodes_per_group).min(65536);
        let mut inode_table_blks: Vec<u64> = Vec::with_capacity(num_groups as usize);
        let mut block_bitmap_blks: Vec<u64> = Vec::with_capacity(num_groups as usize);
        let mut gd = vec![0u8; desc_size as usize];
        for grp in 0..num_groups {
            let gd_off = gdt_off + grp * desc_size;
            if file.seek(SeekFrom::Start(gd_off)).is_err() || file.read_exact(&mut gd).is_err() {
                break;
            }
            let bmp_lo = u32::from_le_bytes(gd[0..4].try_into().unwrap_or([0; 4])) as u64;
            let bmp_hi = if desc_size >= 64 {
                u32::from_le_bytes(gd[0x20..0x24].try_into().unwrap_or([0; 4])) as u64
            } else {
                0
            };
            block_bitmap_blks.push((bmp_hi << 32) | bmp_lo);

            let lo = u32::from_le_bytes(gd[8..12].try_into().unwrap_or([0; 4])) as u64;
            let hi = if desc_size >= 64 {
                u32::from_le_bytes(gd[0x28..0x2C].try_into().unwrap_or([0; 4])) as u64
            } else {
                0
            };
            inode_table_blks.push((hi << 32) | lo);
        }

        let ctx = ExtFsCtx {
            part_offset,
            total_size,
            block_size,
            first_data_block,
            blocks_count,
            blocks_per_group,
            inodes_per_group,
            inode_size,
            inode_table_blks,
            block_bitmap_blks,
        };

        // 1. Resolve target directory inode starting from root inode #2
        let Some(target_dir_ino) = resolve_ext_dir_inode(&mut file, &ctx, rel_dir) else {
            continue;
        };
        diag.dir_resolved = true;

        // 2. Collect directory blocks (up to depth 4) & scan slack space for unlinked entries
        let mut dir_blocks_map: std::collections::HashMap<u64, String> =
            std::collections::HashMap::new();
        let mut active_names: std::collections::HashSet<(u64, String)> =
            std::collections::HashSet::new();
        let mut deleted_entries: Vec<(u64, String, String)> = Vec::new();
        let mut seen_deleted: std::collections::HashSet<(u64, String)> =
            std::collections::HashSet::new();

        let base_rel = if rel_dir.is_empty() { "/" } else { rel_dir };
        let mut queue: Vec<(u64, String, usize)> = vec![(target_dir_ino, base_rel.to_string(), 0)];
        // Also inspect the user's Freedesktop Trash/files directory on the same partition
        // so files moved to Trash and then emptied can still be recovered via dir slack + journal.
        if let Some(home) = crate::platform::original_user_home().or_else(dirs::home_dir) {
            if let Some(rel_home) = home.file_name().and_then(|n| n.to_str()) {
                for trash_candidate in [
                    format!("/home/{}/.local/share/Trash/files", rel_home),
                    format!("/{}/.local/share/Trash/files", rel_home),
                    "/.local/share/Trash/files".to_string(),
                ] {
                    if let Some(t_ino) = resolve_ext_dir_inode(&mut file, &ctx, &trash_candidate) {
                        if t_ino != target_dir_ino {
                            queue.push((t_ino, "/Trash".to_string(), 0));
                        }
                    }
                }
            }
        }
        let mut visited_dirs = std::collections::HashSet::new();

        while let Some((dir_ino, cur_rel, depth)) = queue.pop() {
            if stop_flag.load(Ordering::Relaxed) || depth > 4 || !visited_dirs.insert(dir_ino) {
                continue;
            }
            let Some(inode_buf) = ctx.read_inode(&mut file, dir_ino) else {
                continue;
            };
            let blocks = ctx.inode_data_blocks(&mut file, &inode_buf);
            let mut blk_buf = vec![0u8; block_size as usize];
            for (phys_blk, off, len) in blocks {
                if len < block_size {
                    continue;
                }
                dir_blocks_map.insert(phys_blk, cur_rel.clone());
                if file.seek(SeekFrom::Start(off)).is_err() || file.read_exact(&mut blk_buf).is_err() {
                    continue;
                }
                let (live, slack) = parse_ext_dir_block(&blk_buf);
                for (c_ino, c_name, c_type) in live {
                    active_names.insert((c_ino, c_name.clone()));
                    let is_subdir = if c_type == 2 {
                        true
                    } else if c_type == 0 && c_name != "." && c_name != ".." {
                        ctx.read_inode(&mut file, c_ino)
                            .map(|ib| (u16::from_le_bytes([ib[0], ib[1]]) & 0xF000) == 0x4000)
                            .unwrap_or(false)
                    } else {
                        false
                    };
                    if is_subdir && c_name != "." && c_name != ".." {
                        let sub_rel = if cur_rel == "/" {
                            format!("/{}", c_name)
                        } else {
                            format!("{}/{}", cur_rel, c_name)
                        };
                        queue.push((c_ino, sub_rel, depth + 1));
                    }
                }
                for (d_ino, d_name) in slack {
                    if !active_names.contains(&(d_ino, d_name.clone()))
                        && seen_deleted.insert((d_ino, d_name.clone()))
                    {
                        deleted_entries.push((d_ino, d_name, cur_rel.clone()));
                    }
                }
            }
        }
        diag.slack_entries_found = deleted_entries.len();

        // 3. Replay ext4 jbd2 journal chronologically for pre-unlink inodes and dir block snapshots
        let mut journal_inodes: std::collections::HashMap<u64, (u64, Vec<(u64, u64)>)> =
            std::collections::HashMap::new();
        let mut journal_unlinked_inos: std::collections::HashSet<u64> =
            std::collections::HashSet::new();
        if let Some(j_inode) = ctx.read_inode(&mut file, journal_inum) {
            diag.journal_descriptors_replayed = replay_ext4_journal(
                &mut file,
                &ctx,
                &j_inode,
                &dir_blocks_map,
                &active_names,
                &mut deleted_entries,
                &mut seen_deleted,
                &mut journal_inodes,
                &mut journal_unlinked_inos,
                stop_flag,
            );
        }

        // Also include inodes that were observed transitioning to unlinked (i_links==0, i_dtime!=0)
        // inside the journal even if their directory entry was completely overwritten.
        let tracked_inos: std::collections::HashSet<u64> =
            deleted_entries.iter().map(|(ino, _, _)| *ino).collect();
        for u_ino in journal_unlinked_inos {
            if !tracked_inos.contains(&u_ino) && journal_inodes.contains_key(&u_ino) {
                let first_off = journal_inodes
                    .get(&u_ino)
                    .and_then(|(_, b)| b.first().map(|(o, _)| *o))
                    .unwrap_or(0);
                let ext = guess_ext_from_offset(&mut file, first_off);
                let name = format!("journal_inode_{}.{}", u_ino, ext);
                deleted_entries.push((u_ino, name, "/Lost & Found (Journal)".to_string()));
            }
        }

        // 4. Materialize recovered items from journal & intact inodes, and collect
        //    orphaned slack entries whose inode extents were zeroed by ext4 unlink.
        let mut unresolved_slack: Vec<(u64, String, String)> = Vec::new();
        let mut recovered_offsets: std::collections::HashSet<u64> = std::collections::HashSet::new();

        for (ino, name, parent_rel) in deleted_entries {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            let (fsize, clusters, from_journal) = if let Some((jsize, jclus)) = journal_inodes.get(&ino) {
                (*jsize, jclus.clone(), true)
            } else if ino > 0 {
                if let Some(ibuf) = ctx.read_inode(&mut file, ino) {
                    let sz_lo = u32::from_le_bytes(ibuf[4..8].try_into().unwrap_or([0; 4])) as u64;
                    let sz_hi = u32::from_le_bytes(ibuf[0x6C..0x70].try_into().unwrap_or([0; 4])) as u64;
                    let sz = (sz_hi << 32) | sz_lo;
                    let blocks: Vec<(u64, u64)> = ctx
                        .inode_data_blocks(&mut file, &ibuf)
                        .into_iter()
                        .map(|(_, o, l)| (o, l))
                        .collect();
                    (sz, blocks, false)
                } else {
                    (0, Vec::new(), false)
                }
            } else {
                (0, Vec::new(), false)
            };

            if fsize == 0 || clusters.is_empty() {
                unresolved_slack.push((ino, name, parent_rel));
                continue;
            }
            let first_off = clusters[0].0;
            recovered_offsets.insert(first_off);
            let ext = Path::new(&name)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_lowercase();
            let orig_path = if parent_rel == "/" {
                format!("/{}", name)
            } else {
                format!("{}/{}", parent_rel, name)
            };
            let item = RecoveredFile {
                id: next_id,
                name,
                extension: ext.clone(),
                category: FileCategory::from_extension(&ext),
                size: fsize,
                offset: first_off,
                method: RecoveryMethod::DeletedExt,
                integrity: Integrity::Good,
                modified_time: None,
                signature_info: if from_journal {
                    format!("ext4 Journal + Dir Recovery (Inode #{})", ino)
                } else {
                    format!("ext4 Dir Slack Recovery (Inode #{})", ino)
                },
                original_path: orig_path,
                location: DataLocation::FatClusters {
                    source_path: dev_path.to_path_buf(),
                    clusters,
                    exact_size: fsize,
                },
                selected: false,
            };
            next_id += 1;
            if from_journal {
                diag.recovered_from_journal += 1;
            }
            on_found(item.clone());
            results.push(item);
        }

        // 5. Block-group unallocated bitmap carving:
        //    When ext4 zeroed the deleted file's inode and the pre-unlink inode has rotated
        //    out of the jbd2 journal, scan FREE (unallocated) blocks in the target directory's
        //    block group and the block groups of unresolved unlinked inodes!
        if !stop_flag.load(Ordering::Relaxed) {
            let mut target_groups: Vec<usize> = Vec::new();
            let dir_grp = ((target_dir_ino.saturating_sub(1)) / ctx.inodes_per_group) as usize;
            if dir_grp < ctx.block_bitmap_blks.len() {
                target_groups.push(dir_grp);
            }
            for &(ino, _, _) in &unresolved_slack {
                if ino > 0 {
                    let g = ((ino - 1) / ctx.inodes_per_group) as usize;
                    if g < ctx.block_bitmap_blks.len() && !target_groups.contains(&g) {
                        target_groups.push(g);
                    }
                }
            }
            // Cap to 4 block groups so directory-mode scan stays fast (< ~1s)
            target_groups.truncate(4);

            let (unalloc_items, scanned_blks) = carve_ext4_unallocated_block_groups(
                &mut file,
                dev_path,
                &ctx,
                &target_groups,
                base_rel,
                &mut unresolved_slack,
                &recovered_offsets,
                next_id,
                stop_flag,
            );
            diag.unallocated_blocks_scanned += scanned_blks;
            diag.recovered_from_unallocated += unalloc_items.len();
            for item in unalloc_items {
                next_id = next_id.max(item.id + 1);
                on_found(item.clone());
                results.push(item);
            }
        }
    }

    (results, diag)
}

struct ExtFsCtx {
    part_offset: u64,
    total_size: u64,
    block_size: u64,
    first_data_block: u64,
    blocks_count: u64,
    blocks_per_group: u64,
    inodes_per_group: u64,
    inode_size: usize,
    inode_table_blks: Vec<u64>,
    block_bitmap_blks: Vec<u64>,
}

impl ExtFsCtx {
    fn read_inode(&self, file: &mut File, ino_num: u64) -> Option<Vec<u8>> {
        if ino_num == 0 {
            return None;
        }
        let grp = ((ino_num - 1) / self.inodes_per_group) as usize;
        let idx = (ino_num - 1) % self.inodes_per_group;
        let table_blk = *self.inode_table_blks.get(grp)?;
        if table_blk == 0 {
            return None;
        }
        let off = self.part_offset + table_blk * self.block_size + idx * self.inode_size as u64;
        if off + self.inode_size as u64 > self.total_size {
            return None;
        }
        let mut buf = vec![0u8; self.inode_size];
        file.seek(SeekFrom::Start(off)).ok()?;
        file.read_exact(&mut buf).ok()?;
        Some(buf)
    }

    fn collect_indirect_blocks(
        &self,
        file: &mut File,
        ptr_blk: u64,
        level: u8,
        out: &mut Vec<(u64, u64)>,
        limit: usize,
    ) {
        if ptr_blk == 0 || out.len() >= limit {
            return;
        }
        let off = self.part_offset + ptr_blk * self.block_size;
        if off + self.block_size > self.total_size {
            return;
        }
        let mut buf = vec![0u8; self.block_size as usize];
        if file.seek(SeekFrom::Start(off)).is_err() || file.read_exact(&mut buf).is_err() {
            return;
        }
        for chunk in buf.chunks_exact(4) {
            if out.len() >= limit {
                break;
            }
            let blk = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as u64;
            if blk == 0 {
                continue;
            }
            if level == 1 {
                let b_off = self.part_offset + blk * self.block_size;
                if b_off < self.total_size {
                    out.push((b_off, self.block_size.min(self.total_size - b_off)));
                }
            } else {
                self.collect_indirect_blocks(file, blk, level - 1, out, limit);
            }
        }
    }

    fn inode_data_blocks(&self, file: &mut File, inode_buf: &[u8]) -> Vec<(u64, u64, u64)> {
        if inode_buf.len() < 100 {
            return Vec::new();
        }
        let i_flags = u32::from_le_bytes(inode_buf[32..36].try_into().unwrap_or([0; 4]));
        let extent_magic = u16::from_le_bytes([inode_buf[40], inode_buf[41]]);
        let mut raw = Vec::new();
        if (i_flags & 0x0008_0000) != 0 && extent_magic == 0xF30A {
            collect_ext4_extents(
                file,
                self.part_offset,
                self.block_size,
                self.total_size,
                &inode_buf[40..100],
                0,
                &mut raw,
            );
        } else {
            for b in 0..12 {
                let blk = u32::from_le_bytes(
                    inode_buf[40 + b * 4..44 + b * 4].try_into().unwrap_or([0; 4]),
                ) as u64;
                if blk > 0 {
                    let b_off = self.part_offset + blk * self.block_size;
                    if b_off < self.total_size {
                        raw.push((b_off, self.block_size.min(self.total_size - b_off)));
                    }
                }
            }
            // Single, double, and triple indirect blocks (i_block[12..14])
            const MAX_INDIRECT_BLKS: usize = 65536;
            let ind1 = u32::from_le_bytes(inode_buf[88..92].try_into().unwrap_or([0; 4])) as u64;
            let ind2 = u32::from_le_bytes(inode_buf[92..96].try_into().unwrap_or([0; 4])) as u64;
            let ind3 = u32::from_le_bytes(inode_buf[96..100].try_into().unwrap_or([0; 4])) as u64;
            if ind1 > 0 {
                self.collect_indirect_blocks(file, ind1, 1, &mut raw, MAX_INDIRECT_BLKS);
            }
            if ind2 > 0 {
                self.collect_indirect_blocks(file, ind2, 2, &mut raw, MAX_INDIRECT_BLKS);
            }
            if ind3 > 0 {
                self.collect_indirect_blocks(file, ind3, 3, &mut raw, MAX_INDIRECT_BLKS);
            }
        }
        // Expand extent runs into individual (phys_blk, off, len) blocks
        let mut blocks = Vec::new();
        for (off, len) in raw {
            let mut cur_off = off;
            let mut rem = len;
            while rem > 0 {
                let phys_blk = (cur_off - self.part_offset) / self.block_size;
                let step = rem.min(self.block_size);
                blocks.push((phys_blk, cur_off, step));
                cur_off += step;
                rem -= step;
            }
        }
        blocks
    }

    fn phys_blk_to_inode_base(&self, phys_blk: u64) -> Option<u64> {
        let blks_per_table = (self.inodes_per_group * self.inode_size as u64).div_ceil(self.block_size);
        for (grp, &tbl_blk) in self.inode_table_blks.iter().enumerate() {
            if tbl_blk > 0 && phys_blk >= tbl_blk && phys_blk < tbl_blk + blks_per_table {
                let blk_idx = phys_blk - tbl_blk;
                let inodes_per_blk = self.block_size / self.inode_size as u64;
                return Some(grp as u64 * self.inodes_per_group + blk_idx * inodes_per_blk + 1);
            }
        }
        None
    }
}

fn resolve_ext_dir_inode(file: &mut File, ctx: &ExtFsCtx, rel_dir: &str) -> Option<u64> {
    let mut cur_ino = 2u64; // Root directory is always inode #2
    let parts: Vec<&str> = rel_dir
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if parts.is_empty() {
        return Some(cur_ino);
    }
    let mut blk_buf = vec![0u8; ctx.block_size as usize];
    for part in parts {
        let inode_buf = ctx.read_inode(file, cur_ino)?;
        let blocks = ctx.inode_data_blocks(file, &inode_buf);
        let mut found = None;
        for (_, off, len) in blocks {
            if len < ctx.block_size {
                continue;
            }
            if file.seek(SeekFrom::Start(off)).is_err() || file.read_exact(&mut blk_buf).is_err() {
                continue;
            }
            let (live, _) = parse_ext_dir_block(&blk_buf);
            if let Some((c_ino, _, _)) = live.into_iter().find(|(_, n, _)| n == part) {
                found = Some(c_ino);
                break;
            }
        }
        cur_ino = found?;
    }
    Some(cur_ino)
}

fn parse_ext_dir_block(blk: &[u8]) -> (Vec<(u64, String, u8)>, Vec<(u64, String)>) {
    let mut live = Vec::new();
    let mut slack = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= blk.len() {
        let ino = u32::from_le_bytes(blk[pos..pos + 4].try_into().unwrap_or([0; 4])) as u64;
        let raw_rec_len = u16::from_le_bytes([blk[pos + 4], blk[pos + 5]]);
        let rec_len = if raw_rec_len == 0xFFFF {
            65536usize
        } else {
            raw_rec_len as usize
        };
        let name_len = blk[pos + 6] as usize;
        let file_type = blk[pos + 7];
        if rec_len < 8 || pos + rec_len > blk.len() {
            break;
        }
        if ino != 0 && name_len > 0 && 8 + name_len <= rec_len {
            if let Ok(name) = std::str::from_utf8(&blk[pos + 8..pos + 8 + name_len]) {
                live.push((ino, name.to_string(), file_type));
            }
        } else if ino == 0 && name_len > 0 && 8 + name_len <= rec_len {
            // First-entry deletion in ext4 zeroes `ino` while leaving `name_len` and `name` intact.
            if let Ok(name) = std::str::from_utf8(&blk[pos + 8..pos + 8 + name_len]) {
                if name != "."
                    && name != ".."
                    && !name.chars().any(|c| c.is_control() || c == '\0')
                {
                    slack.push((0, name.to_string()));
                }
            }
        }
        // Scan slack space between actual entry end and rec_len for unlinked directory entries
        let actual_len = if name_len == 0 {
            8
        } else {
            ((8 + name_len + 3) & !3).max(8)
        };
        let mut s_pos = pos + actual_len;
        let entry_end = pos + rec_len;
        while s_pos + 8 <= entry_end {
            let s_ino = u32::from_le_bytes(blk[s_pos..s_pos + 4].try_into().unwrap_or([0; 4])) as u64;
            let s_rec = u16::from_le_bytes([blk[s_pos + 4], blk[s_pos + 5]]) as usize;
            let s_nlen = blk[s_pos + 6] as usize;
            let s_ftype = blk[s_pos + 7];
            if s_ino != 0 && s_nlen > 0 && s_ftype <= 7 && s_pos + 8 + s_nlen <= entry_end {
                if let Ok(s_name) = std::str::from_utf8(&blk[s_pos + 8..s_pos + 8 + s_nlen]) {
                    if s_name != "."
                        && s_name != ".."
                        && !s_name.chars().any(|c| c.is_control() || c == '\0')
                    {
                        slack.push((s_ino, s_name.to_string()));
                    }
                }
                let step = ((8 + s_nlen + 3) & !3).max(8);
                s_pos += if s_rec >= step && s_pos + s_rec <= entry_end {
                    s_rec
                } else {
                    step
                };
            } else {
                s_pos += 4;
            }
        }
        pos += rec_len;
    }
    (live, slack)
}

#[allow(clippy::too_many_arguments)]
fn replay_ext4_journal(
    file: &mut File,
    ctx: &ExtFsCtx,
    journal_inode: &[u8],
    dir_blocks_map: &std::collections::HashMap<u64, String>,
    active_names: &std::collections::HashSet<(u64, String)>,
    deleted_entries: &mut Vec<(u64, String, String)>,
    seen_deleted: &mut std::collections::HashSet<(u64, String)>,
    journal_inodes: &mut std::collections::HashMap<u64, (u64, Vec<(u64, u64)>)>,
    journal_unlinked_inos: &mut std::collections::HashSet<u64>,
    stop_flag: &AtomicBool,
) -> usize {
    let j_blocks = ctx.inode_data_blocks(file, journal_inode);
    if j_blocks.len() < 2 {
        return 0;
    }

    // Read journal superblock (block 0) to detect 64-bit / csum_v3 tag layout and ring bounds
    let mut sb_buf = vec![0u8; ctx.block_size as usize];
    if file.seek(SeekFrom::Start(j_blocks[0].1)).is_err() || file.read_exact(&mut sb_buf).is_err() {
        return 0;
    }
    if sb_buf.len() < 64 || sb_buf[0..4] != [0xC0, 0x3B, 0x39, 0x98] {
        return 0;
    }
    let s_maxlen = u32::from_be_bytes(sb_buf[12..16].try_into().unwrap_or([0; 4])) as usize;
    let s_first = u32::from_be_bytes(sb_buf[20..24].try_into().unwrap_or([0; 4])) as usize;
    let ring_start = if s_first >= 1 && s_first < j_blocks.len() {
        s_first
    } else {
        1
    };
    let ring_end = if s_maxlen > ring_start && s_maxlen <= j_blocks.len() {
        s_maxlen
    } else {
        j_blocks.len()
    };
    let ring_len = ring_end.saturating_sub(ring_start);
    if ring_len == 0 {
        return 0;
    }

    let j_incompat = u32::from_be_bytes(sb_buf[40..44].try_into().unwrap_or([0; 4]));
    let is_csum_v3 = (j_incompat & 0x10) != 0;
    let is_64bit = (j_incompat & 0x02) != 0;

    // Pass 1: Discover all JBD2_DESCRIPTOR_BLOCKs and sort them by h_sequence (chronological order)
    // so ring-buffer wrap-around never causes an older transaction to overwrite a newer one.
    let mut blk_buf = vec![0u8; ctx.block_size as usize];
    let mut descriptors: Vec<(u32, usize)> = Vec::new();
    for idx in ring_start..ring_end {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let (_, off, len) = j_blocks[idx];
        if len < ctx.block_size {
            continue;
        }
        if file.seek(SeekFrom::Start(off)).is_err() || file.read_exact(&mut blk_buf).is_err() {
            continue;
        }
        if blk_buf[0..4] == [0xC0, 0x3B, 0x39, 0x98] {
            let block_type = u32::from_be_bytes(blk_buf[4..8].try_into().unwrap_or([0; 4]));
            if block_type == 1 {
                let seq = u32::from_be_bytes(blk_buf[8..12].try_into().unwrap_or([0; 4]));
                descriptors.push((seq, idx));
            }
        }
    }
    descriptors.sort_by_key(|&(seq, idx)| (seq, idx));

    let next_ring_idx = |cur: usize| -> usize {
        if cur + 1 >= ring_end {
            ring_start
        } else {
            cur + 1
        }
    };

    // Pass 2: Replay each descriptor's data blocks in chronological sequence order
    let mut data_buf = vec![0u8; ctx.block_size as usize];
    let mut replayed = 0usize;

    for &(_seq, desc_idx) in &descriptors {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
        let (_, off, len) = j_blocks[desc_idx];
        if len < ctx.block_size
            || file.seek(SeekFrom::Start(off)).is_err()
            || file.read_exact(&mut blk_buf).is_err()
        {
            continue;
        }
        replayed += 1;

        let mut data_idx = next_ring_idx(desc_idx);
        let mut tpos = 12usize;
        let mut blocks_in_tx = 0usize;
        while tpos + 8 <= blk_buf.len() && blocks_in_tx < ring_len {
            let (target_blk, flags, tag_bytes) = if is_csum_v3 {
                if tpos + 16 > blk_buf.len() {
                    break;
                }
                let lo = u32::from_be_bytes(blk_buf[tpos..tpos + 4].try_into().unwrap_or([0; 4])) as u64;
                let fl = u32::from_be_bytes(blk_buf[tpos + 4..tpos + 8].try_into().unwrap_or([0; 4]));
                let hi = u32::from_be_bytes(blk_buf[tpos + 8..tpos + 12].try_into().unwrap_or([0; 4])) as u64;
                ((hi << 32) | lo, fl, 16usize)
            } else if is_64bit {
                if tpos + 12 > blk_buf.len() {
                    break;
                }
                let lo = u32::from_be_bytes(blk_buf[tpos..tpos + 4].try_into().unwrap_or([0; 4])) as u64;
                let fl = u16::from_be_bytes([blk_buf[tpos + 6], blk_buf[tpos + 7]]) as u32;
                let hi = u32::from_be_bytes(blk_buf[tpos + 8..tpos + 12].try_into().unwrap_or([0; 4])) as u64;
                ((hi << 32) | lo, fl, 12usize)
            } else {
                let lo = u32::from_be_bytes(blk_buf[tpos..tpos + 4].try_into().unwrap_or([0; 4])) as u64;
                let fl = u16::from_be_bytes([blk_buf[tpos + 6], blk_buf[tpos + 7]]) as u32;
                (lo, fl, 8usize)
            };

            tpos += tag_bytes;
            if (flags & 0x02) == 0 {
                // JBD2_FLAG_SAME_UUID not set -> skip 16-byte UUID
                tpos += 16;
            }

            let (_, data_off, data_len) = j_blocks[data_idx];
            data_idx = next_ring_idx(data_idx);
            blocks_in_tx += 1;

            if data_len == ctx.block_size
                && file.seek(SeekFrom::Start(data_off)).is_ok()
                && file.read_exact(&mut data_buf).is_ok()
            {
                if (flags & 0x01) != 0 {
                    // JBD2_FLAG_ESCAPE: restore escaped JBD2 magic bytes
                    data_buf[0..4].copy_from_slice(&[0xC0, 0x3B, 0x39, 0x98]);
                }

                if let Some(dir_rel) = dir_blocks_map.get(&target_blk) {
                    let (live, slack) = parse_ext_dir_block(&data_buf);
                    for (ino, name, _) in live {
                        if !active_names.contains(&(ino, name.clone()))
                            && seen_deleted.insert((ino, name.clone()))
                        {
                            deleted_entries.push((ino, name, dir_rel.clone()));
                        }
                    }
                    for (ino, name) in slack {
                        if !active_names.contains(&(ino, name.clone()))
                            && seen_deleted.insert((ino, name.clone()))
                        {
                            deleted_entries.push((ino, name, dir_rel.clone()));
                        }
                    }
                } else if let Some(base_ino) = ctx.phys_blk_to_inode_base(target_blk) {
                    let inodes_per_blk = ctx.block_size as usize / ctx.inode_size;
                    for slot in 0..inodes_per_blk {
                        let s = slot * ctx.inode_size;
                        let ib = &data_buf[s..s + ctx.inode_size];
                        let i_mode = u16::from_le_bytes([ib[0], ib[1]]);
                        let i_size_lo = u32::from_le_bytes(ib[4..8].try_into().unwrap_or([0; 4])) as u64;
                        let i_size_hi = u32::from_le_bytes(ib[0x6C..0x70].try_into().unwrap_or([0; 4])) as u64;
                        let i_size = (i_size_hi << 32) | i_size_lo;
                        let i_dtime = u32::from_le_bytes(ib[20..24].try_into().unwrap_or([0; 4]));
                        let i_links = u16::from_le_bytes([ib[26], ib[27]]);
                        let ino_id = base_ino + slot as u64;
                        if (i_mode & 0xF000) == 0x8000 {
                            if i_dtime != 0 && i_links == 0 {
                                journal_unlinked_inos.insert(ino_id);
                            }
                            if i_size > 0 {
                                let blocks: Vec<(u64, u64)> = ctx
                                    .inode_data_blocks(file, ib)
                                    .into_iter()
                                    .map(|(_, o, l)| (o, l))
                                    .collect();
                                if !blocks.is_empty() {
                                    journal_inodes.insert(ino_id, (i_size, blocks));
                                }
                            }
                        }
                    }
                }
            }

            if (flags & 0x08) != 0 {
                // JBD2_FLAG_LAST_TAG
                break;
            }
        }
    }

    replayed
}

/// Scan UNALLOCATED (free) blocks in the target ext4 block groups using `bg_block_bitmap`.
/// Recovers `rm`-deleted binary & UTF-8 text files even when ext4 zeroed the inode and the
/// pre-unlink inode has rotated out of the jbd2 journal!
#[allow(clippy::too_many_arguments)]
fn carve_ext4_unallocated_block_groups(
    file: &mut File,
    dev_path: &Path,
    ctx: &ExtFsCtx,
    target_groups: &[usize],
    base_rel: &str,
    unresolved_slack: &mut Vec<(u64, String, String)>,
    already_recovered_offsets: &std::collections::HashSet<u64>,
    start_id: usize,
    stop_flag: &AtomicBool,
) -> (Vec<RecoveredFile>, usize) {
    let mut results = Vec::new();
    let mut next_id = start_id;
    let mut scanned_blocks = 0usize;
    let bs = ctx.block_size as usize;
    let mut bmp_buf = vec![0u8; bs];
    let mut blk_buf = vec![0u8; bs];

    const MAX_SCANNED_FREE_BLOCKS: usize = 16384; // up to 64 MB of free blocks per folder scan
    const MAX_FOUND_ITEMS: usize = 256;

    for &grp in target_groups {
        if stop_flag.load(Ordering::Relaxed)
            || scanned_blocks >= MAX_SCANNED_FREE_BLOCKS
            || results.len() >= MAX_FOUND_ITEMS
        {
            break;
        }
        let Some(&bmp_blk) = ctx.block_bitmap_blks.get(grp) else {
            continue;
        };
        if bmp_blk == 0 {
            continue;
        }
        let bmp_off = ctx.part_offset + bmp_blk * ctx.block_size;
        if bmp_off + ctx.block_size > ctx.total_size
            || file.seek(SeekFrom::Start(bmp_off)).is_err()
            || file.read_exact(&mut bmp_buf).is_err()
        {
            continue;
        }

        let group_first_blk = ctx.first_data_block + grp as u64 * ctx.blocks_per_group;
        let max_rel_blk = ctx
            .blocks_per_group
            .min(ctx.blocks_count.saturating_sub(group_first_blk))
            .min((bs * 8) as u64);

        let mut rel_blk = 0u64;
        while rel_blk < max_rel_blk
            && !stop_flag.load(Ordering::Relaxed)
            && scanned_blocks < MAX_SCANNED_FREE_BLOCKS
            && results.len() < MAX_FOUND_ITEMS
        {
            let byte_idx = (rel_blk / 8) as usize;
            let bit_idx = (rel_blk % 8) as u8;
            let is_allocated = (bmp_buf[byte_idx] & (1 << bit_idx)) != 0;
            if is_allocated {
                rel_blk += 1;
                continue;
            }

            let phys_blk = group_first_blk + rel_blk;
            let off = ctx.part_offset + phys_blk * ctx.block_size;
            if off + ctx.block_size > ctx.total_size || already_recovered_offsets.contains(&off) {
                rel_blk += 1;
                continue;
            }
            if file.seek(SeekFrom::Start(off)).is_err() || file.read_exact(&mut blk_buf).is_err() {
                rel_blk += 1;
                continue;
            }
            scanned_blocks += 1;

            // Fast skip all-zero free blocks
            if blk_buf.iter().all(|&b| b == 0) {
                rel_blk += 1;
                continue;
            }

            // Skip JBD2 journal blocks or ext4 extent/dir metadata noise
            if blk_buf.starts_with(&[0xC0, 0x3B, 0x39, 0x98]) {
                rel_blk += 1;
                continue;
            }

            if let Some((ext, sig_desc, size, blocks_consumed)) =
                detect_unallocated_block_file(file, ctx, &bmp_buf, group_first_blk, rel_blk, max_rel_blk, &blk_buf)
            {
                // Try to associate an unresolved deleted filename from directory slack space
                // whose extension matches the carved type (e.g. "report.txt" or "photo.png").
                let matched_slack_idx = unresolved_slack.iter().position(|(_, sname, _)| {
                    let sext = Path::new(sname)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_lowercase();
                    sext == ext
                        || (ext == "txt"
                            && matches!(
                                sext.as_str(),
                                "txt" | "md" | "json" | "yaml" | "yml" | "toml" | "ini" | "log"
                                    | "csv" | "py" | "rs" | "js" | "ts" | "c" | "h" | "sh" | "xml"
                                    | "html" | "css" | "sql"
                            ))
                });

                let (name, final_ext, orig_path, sig_info) = if let Some(sidx) = matched_slack_idx {
                    let (s_ino, s_name, s_parent) = unresolved_slack.remove(sidx);
                    let fext = Path::new(&s_name)
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or(ext)
                        .to_lowercase();
                    let op = if s_parent == "/" {
                        format!("/{}", s_name)
                    } else {
                        format!("{}/{}", s_parent, s_name)
                    };
                    (
                        s_name,
                        fext,
                        op,
                        format!("{} • ext4 Unallocated + Dir Slack (Inode #{})", sig_desc, s_ino),
                    )
                } else {
                    let fname = format!("unalloc_blk_{}.{}", phys_blk, ext);
                    let op = if base_rel == "/" {
                        format!("/[Unallocated]/{}", fname)
                    } else {
                        format!("{}/[Unallocated]/{}", base_rel, fname)
                    };
                    (
                        fname,
                        ext.to_string(),
                        op,
                        format!("{} • ext4 Unallocated Block Group #{}", sig_desc, grp),
                    )
                };

                let item = RecoveredFile {
                    id: next_id,
                    name,
                    extension: final_ext.clone(),
                    category: FileCategory::from_extension(&final_ext),
                    size,
                    offset: off,
                    method: RecoveryMethod::CarvedSignature,
                    integrity: Integrity::Good,
                    modified_time: None,
                    signature_info: sig_info,
                    original_path: orig_path,
                    location: DataLocation::RawOffset {
                        source_path: dev_path.to_path_buf(),
                        offset: off,
                        length: size,
                    },
                    selected: false,
                };
                next_id += 1;
                results.push(item);
                rel_blk += blocks_consumed.max(1);
                continue;
            }

            rel_blk += 1;
        }
    }

    (results, scanned_blocks)
}

/// Inspect a single non-zero unallocated ext4 block (and contiguous free blocks if needed)
/// to detect deleted binary files or UTF-8 text/code files.
fn detect_unallocated_block_file(
    file: &mut File,
    ctx: &ExtFsCtx,
    bmp_buf: &[u8],
    group_first_blk: u64,
    rel_blk: u64,
    max_rel_blk: u64,
    blk_buf: &[u8],
) -> Option<(&'static str, &'static str, u64, u64)> {
    let bs = ctx.block_size;
    let start_off = ctx.part_offset + (group_first_blk + rel_blk) * bs;

    // Count how many contiguous unallocated blocks start at `rel_blk` (up to 16 MB)
    let max_contig = (16 * 1024 * 1024 / bs).min(max_rel_blk - rel_blk);
    let mut contig_blks = 1u64;
    while contig_blks < max_contig {
        let rb = rel_blk + contig_blks;
        if (bmp_buf[(rb / 8) as usize] & (1 << (rb % 8))) != 0 {
            break;
        }
        contig_blks += 1;
    }
    let max_len = (contig_blks * bs).min(ctx.total_size.saturating_sub(start_off));

    // 1. PNG
    if blk_buf.len() >= 24
        && blk_buf.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])
        && &blk_buf[12..16] == b"IHDR"
    {
        const PNG_IEND: [u8; 12] = [
            0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
        ];
        if let Some(sz) = scan_contiguous_footer(file, start_off, max_len, &PNG_IEND) {
            return Some(("png", "PNG Image", sz, sz.div_ceil(bs)));
        }
    }
    // 2. JPEG
    if blk_buf.len() >= 4
        && blk_buf[0] == 0xFF
        && blk_buf[1] == 0xD8
        && blk_buf[2] == 0xFF
        && matches!(blk_buf[3], 0xE0 | 0xE1 | 0xE2 | 0xE8 | 0xDB | 0xEE | 0xFE)
    {
        if let Some(sz) = scan_contiguous_footer(file, start_off, max_len, &[0xFF, 0xD9]) {
            if sz >= 256 {
                return Some(("jpg", "JPEG Image", sz, sz.div_ceil(bs)));
            }
        }
    }
    // 3. PDF
    if blk_buf.starts_with(b"%PDF-") {
        if let Some(sz) = scan_contiguous_footer(file, start_off, max_len, b"%%EOF") {
            return Some(("pdf", "PDF Document", sz, sz.div_ceil(bs)));
        }
    }
    // 4. ZIP / OOXML
    if blk_buf.starts_with(&[0x50, 0x4B, 0x03, 0x04]) {
        if let Some(eocd_end) = scan_contiguous_footer(file, start_off, max_len, &[0x50, 0x4B, 0x05, 0x06]) {
            let sz = (eocd_end + 18).min(max_len);
            let ext = if blk_buf.windows(5).any(|w| w == b"word/") {
                "docx"
            } else if blk_buf.windows(3).any(|w| w == b"xl/") {
                "xlsx"
            } else if blk_buf.windows(4).any(|w| w == b"ppt/") {
                "pptx"
            } else {
                "zip"
            };
            return Some((ext, "ZIP Archive", sz, sz.div_ceil(bs)));
        }
    }
    // 5. GIF
    if blk_buf.starts_with(b"GIF87a") || blk_buf.starts_with(b"GIF89a") {
        if let Some(sz) = scan_contiguous_footer(file, start_off, max_len, &[0x00, 0x3B]) {
            return Some(("gif", "GIF Image", sz, sz.div_ceil(bs)));
        }
    }
    // 6. WebP
    if blk_buf.len() >= 12 && blk_buf.starts_with(b"RIFF") && &blk_buf[8..12] == b"WEBP" {
        let sz = u32::from_le_bytes([blk_buf[4], blk_buf[5], blk_buf[6], blk_buf[7]]) as u64 + 8;
        if sz >= 20 && sz <= max_len {
            return Some(("webp", "WebP Image", sz, sz.div_ceil(bs)));
        }
    }
    // 7. SQLite
    if blk_buf.starts_with(b"SQLite format 3\0") {
        let page_sz = u16::from_be_bytes([blk_buf[16], blk_buf[17]]) as u64;
        let pages = u32::from_be_bytes(blk_buf[28..32].try_into().unwrap_or([0; 4])) as u64;
        let sz = (if page_sz == 1 { 65536 } else { page_sz }) * pages;
        if sz >= 512 && sz <= max_len {
            return Some(("sqlite", "SQLite Database", sz, sz.div_ceil(bs)));
        }
    }
    // 8. UTF-8 Plain Text / Source Code block (trimmed of trailing NUL padding)
    let trimmed_len = blk_buf
        .iter()
        .rposition(|&b| b != 0)
        .map(|p| p + 1)
        .unwrap_or(0);
    if trimmed_len >= 8 && trimmed_len <= blk_buf.len() {
        let text_slice = &blk_buf[..trimmed_len];
        // Must have no embedded NULs and be valid UTF-8 with high printable ratio
        if !text_slice.contains(&0) {
            if let Ok(s) = std::str::from_utf8(text_slice) {
                let total_chars = s.chars().count();
                let printable = s
                    .chars()
                    .filter(|&c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
                    .count();
                if total_chars >= 8 && printable * 100 >= total_chars * 95 {
                    return Some(("txt", "UTF-8 Text", trimmed_len as u64, 1));
                }
            }
        }
    }

    None
}

fn scan_contiguous_footer(
    file: &mut File,
    start_off: u64,
    max_len: u64,
    footer: &[u8],
) -> Option<u64> {
    let cap = max_len.min(16 * 1024 * 1024) as usize;
    if cap < footer.len() {
        return None;
    }
    let mut buf = vec![0u8; cap];
    if file.seek(SeekFrom::Start(start_off)).is_err() {
        return None;
    }
    let n = file.read(&mut buf).ok()?;
    let slice = &buf[..n];
    slice
        .windows(footer.len())
        .position(|w| w == footer)
        .map(|pos| (pos + footer.len()) as u64)
}
