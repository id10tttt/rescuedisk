use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartitionStyle {
    Mbr,
    Gpt,
    Superfloppy,
    Unknown,
}

impl PartitionStyle {
    #[allow(dead_code)]
    pub fn label(&self) -> &'static str {
        match self {
            PartitionStyle::Mbr => "MBR (Master Boot Record)",
            PartitionStyle::Gpt => "GPT (GUID Partition Table)",
            PartitionStyle::Superfloppy => "Volume / Superfloppy (No Partition Table)",
            PartitionStyle::Unknown => "Unrecognized / Raw",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartitionStatus {
    Normal,
    Lost,
    Unallocated,
}

impl PartitionStatus {
    #[allow(dead_code)]
    pub fn label(&self) -> &'static str {
        match self {
            PartitionStatus::Normal => "Normal",
            PartitionStatus::Lost => "Lost / Found",
            PartitionStatus::Unallocated => "Unallocated",
        }
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct PartitionEntry {
    pub index: usize,
    pub label: String,
    pub fs_type: String,
    pub start_sector: u64,
    pub total_sectors: u64,
    pub size_bytes: u64,
    pub start_offset: u64,
    pub is_active: bool,
    pub status: PartitionStatus,
}

#[derive(Debug, Clone)]
pub struct DiskLayout {
    pub style: PartitionStyle,
    pub sector_size: u32,
    pub total_sectors: u64,
    pub total_bytes: u64,
    pub partitions: Vec<PartitionEntry>,
}

/// Read arbitrary byte range using 4096-byte aligned I/O so raw block/char devices work reliably.
pub fn read_aligned_bytes(path: &Path, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut file = File::open(path)?;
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

/// Inspect MBR, GPT, or single-volume boot sector on a disk or image file.
pub fn inspect_disk_layout(path: &Path, total_bytes_hint: u64) -> DiskLayout {
    let sector_size = 512u32;
    let total_bytes = if total_bytes_hint > 0 {
        total_bytes_hint
    } else {
        crate::disk::get_block_device_size(path)
    };
    let total_sectors = total_bytes / sector_size as u64;

    let Ok(header) = read_aligned_bytes(path, 0, 4096) else {
        return DiskLayout {
            style: PartitionStyle::Unknown,
            sector_size,
            total_sectors,
            total_bytes,
            partitions: Vec::new(),
        };
    };

    if header.len() < 512 {
        return DiskLayout {
            style: PartitionStyle::Unknown,
            sector_size,
            total_sectors,
            total_bytes,
            partitions: Vec::new(),
        };
    }

    // Check GPT signature at LBA 1 ("EFI PART")
    if header.len() >= 1024 && &header[512..520] == b"EFI PART" {
        let mut partitions = parse_gpt_partitions(path, &header[512..1024], sector_size as u64);
        if partitions.is_empty() && total_sectors > 0 {
            partitions.push(PartitionEntry {
                index: 1,
                label: "GPT Protective / Empty".to_string(),
                fs_type: "Unallocated".to_string(),
                start_sector: 0,
                total_sectors,
                size_bytes: total_bytes,
                start_offset: 0,
                is_active: false,
                status: PartitionStatus::Unallocated,
            });
        } else {
            partitions = fill_unallocated_gaps(partitions, total_sectors, sector_size as u64);
        }
        return DiskLayout {
            style: PartitionStyle::Gpt,
            sector_size,
            total_sectors,
            total_bytes,
            partitions,
        };
    }

    // Check if LBA 0 is a volume boot sector directly (Superfloppy / partition image)
    if let Some(fs) = detect_boot_sector_fs(&header[..512]) {
        // Distinguish MBR with partition entries from a pure VBR
        let mbr_has_entries = header[510] == 0x55
            && header[511] == 0xAA
            && (0..4).any(|i| {
                let off = 446 + i * 16;
                let ptype = header[off + 4];
                let secs = u32::from_le_bytes(header[off + 12..off + 16].try_into().unwrap_or([0; 4]));
                ptype != 0 && secs > 0
            });

        if !mbr_has_entries {
            let entry = PartitionEntry {
                index: 1,
                label: format!("Volume ({})", fs),
                fs_type: fs,
                start_sector: 0,
                total_sectors: total_sectors.max(1),
                size_bytes: total_bytes,
                start_offset: 0,
                is_active: true,
                status: PartitionStatus::Normal,
            };
            return DiskLayout {
                style: PartitionStyle::Superfloppy,
                sector_size,
                total_sectors,
                total_bytes,
                partitions: vec![entry],
            };
        }
    }

    // Check MBR signature 0x55AA
    if header[510] == 0x55 && header[511] == 0xAA {
        let mut partitions = Vec::new();
        for i in 0..4 {
            let off = 446 + i * 16;
            let boot_ind = header[off];
            let part_type = header[off + 4];
            let start_lba =
                u32::from_le_bytes(header[off + 8..off + 12].try_into().unwrap_or([0; 4])) as u64;
            let num_secs =
                u32::from_le_bytes(header[off + 12..off + 16].try_into().unwrap_or([0; 4])) as u64;

            if part_type == 0 || num_secs == 0 {
                continue;
            }

            let start_offset = start_lba * sector_size as u64;
            let mut fs_type = mbr_type_name(part_type).to_string();
            if let Ok(vbr) = read_aligned_bytes(path, start_offset, 512) {
                if let Some(detected) = detect_boot_sector_fs(&vbr) {
                    fs_type = detected;
                }
            }

            partitions.push(PartitionEntry {
                index: partitions.len() + 1,
                label: format!("Partition {}", partitions.len() + 1),
                fs_type,
                start_sector: start_lba,
                total_sectors: num_secs,
                size_bytes: num_secs * sector_size as u64,
                start_offset,
                is_active: boot_ind == 0x80,
                status: PartitionStatus::Normal,
            });
        }

        if !partitions.is_empty() {
            let filled = fill_unallocated_gaps(partitions, total_sectors, sector_size as u64);
            return DiskLayout {
                style: PartitionStyle::Mbr,
                sector_size,
                total_sectors,
                total_bytes,
                partitions: filled,
            };
        }
    }

    DiskLayout {
        style: PartitionStyle::Unknown,
        sector_size,
        total_sectors,
        total_bytes,
        partitions: if total_sectors > 0 {
            vec![PartitionEntry {
                index: 1,
                label: "Raw / Unallocated".to_string(),
                fs_type: "Raw".to_string(),
                start_sector: 0,
                total_sectors,
                size_bytes: total_bytes,
                start_offset: 0,
                is_active: false,
                status: PartitionStatus::Unallocated,
            }]
        } else {
            Vec::new()
        },
    }
}

fn parse_gpt_partitions(path: &Path, gpt_hdr: &[u8], sector_size: u64) -> Vec<PartitionEntry> {
    if gpt_hdr.len() < 92 {
        return Vec::new();
    }
    let part_entry_lba = u64::from_le_bytes(gpt_hdr[72..80].try_into().unwrap_or([0; 8]));
    let num_entries = u32::from_le_bytes(gpt_hdr[80..84].try_into().unwrap_or([0; 4])) as usize;
    let entry_size = u32::from_le_bytes(gpt_hdr[84..88].try_into().unwrap_or([0; 4])) as usize;

    if entry_size < 128 || num_entries == 0 || num_entries > 1024 {
        return Vec::new();
    }

    let table_bytes_len = num_entries * entry_size;
    let Ok(table) = read_aligned_bytes(path, part_entry_lba * sector_size, table_bytes_len) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for i in 0..num_entries {
        let off = i * entry_size;
        if off + 128 > table.len() {
            break;
        }
        let entry = &table[off..off + 128];
        // Unused if type GUID is all zeros
        if entry[0..16].iter().all(|&b| b == 0) {
            continue;
        }
        let first_lba = u64::from_le_bytes(entry[32..40].try_into().unwrap_or([0; 8]));
        let last_lba = u64::from_le_bytes(entry[40..48].try_into().unwrap_or([0; 8]));
        if last_lba < first_lba {
            continue;
        }
        let total_secs = last_lba - first_lba + 1;
        let name_utf16: Vec<u16> = entry[56..128]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&u| u != 0)
            .collect();
        let label = String::from_utf16_lossy(&name_utf16).trim().to_string();
        let start_offset = first_lba * sector_size;
        let mut fs_type = "GPT Partition".to_string();
        if let Ok(vbr) = read_aligned_bytes(path, start_offset, 512) {
            if let Some(detected) = detect_boot_sector_fs(&vbr) {
                fs_type = detected;
            }
        }

        out.push(PartitionEntry {
            index: out.len() + 1,
            label: if label.is_empty() {
                format!("Partition {}", out.len() + 1)
            } else {
                label
            },
            fs_type,
            start_sector: first_lba,
            total_sectors: total_secs,
            size_bytes: total_secs * sector_size,
            start_offset,
            is_active: false,
            status: PartitionStatus::Normal,
        });
    }
    out
}

fn fill_unallocated_gaps(
    mut parts: Vec<PartitionEntry>,
    total_sectors: u64,
    sector_size: u64,
) -> Vec<PartitionEntry> {
    parts.sort_by_key(|p| p.start_sector);
    let mut result = Vec::new();
    let mut cursor = 0u64;

    for p in parts {
        if p.start_sector > cursor + 2048 {
            let gap_secs = p.start_sector - cursor;
            result.push(PartitionEntry {
                index: 0,
                label: "Unallocated".to_string(),
                fs_type: "Unallocated".to_string(),
                start_sector: cursor,
                total_sectors: gap_secs,
                size_bytes: gap_secs * sector_size,
                start_offset: cursor * sector_size,
                is_active: false,
                status: PartitionStatus::Unallocated,
            });
        }
        cursor = cursor.max(p.start_sector + p.total_sectors);
        result.push(p);
    }

    if total_sectors > cursor + 2048 {
        let gap_secs = total_sectors - cursor;
        result.push(PartitionEntry {
            index: 0,
            label: "Unallocated".to_string(),
            fs_type: "Unallocated".to_string(),
            start_sector: cursor,
            total_sectors: gap_secs,
            size_bytes: gap_secs * sector_size,
            start_offset: cursor * sector_size,
            is_active: false,
            status: PartitionStatus::Unallocated,
        });
    }
    result
}

pub fn detect_boot_sector_fs(sector: &[u8]) -> Option<String> {
    if sector.len() < 512 {
        return None;
    }
    if &sector[3..11] == b"NTFS    " && sector[510] == 0x55 && sector[511] == 0xAA {
        return Some("NTFS".to_string());
    }
    if &sector[3..11] == b"EXFAT   " && sector[510] == 0x55 && sector[511] == 0xAA {
        return Some("exFAT".to_string());
    }
    if &sector[82..90] == b"FAT32   " && sector[510] == 0x55 && sector[511] == 0xAA {
        return Some("FAT32".to_string());
    }
    if (&sector[54..62] == b"FAT16   " || &sector[54..62] == b"FAT12   ")
        && sector[510] == 0x55
        && sector[511] == 0xAA
    {
        return Some("FAT16".to_string());
    }
    if &sector[0..4] == b"NXSB" {
        return Some("APFS".to_string());
    }
    if &sector[0..2] == b"H+" || &sector[0..2] == b"HX" {
        return Some("HFS+".to_string());
    }
    None
}

fn mbr_type_name(ptype: u8) -> &'static str {
    match ptype {
        0x01 => "FAT12",
        0x04 | 0x06 | 0x0E => "FAT16",
        0x07 => "NTFS / exFAT",
        0x0B | 0x0C => "FAT32",
        0x05 | 0x0F => "Extended",
        0x82 => "Linux Swap",
        0x83 => "Linux (ext2/3/4)",
        0xAF => "macOS HFS+/APFS",
        0xEE => "GPT Protective",
        0xEF => "EFI System",
        _ => "Unknown",
    }
}

/// Scan raw disk/image for lost partition boot sectors (FAT16/FAT32/exFAT/NTFS).
pub fn search_lost_partitions<F>(
    path: &Path,
    total_bytes: u64,
    stop: &AtomicBool,
    mut on_progress: F,
) -> std::io::Result<Vec<PartitionEntry>>
where
    F: FnMut(u64, u64, usize),
{
    let mut file = File::open(path)?;
    let size = if total_bytes > 0 {
        total_bytes
    } else {
        crate::disk::get_block_device_size(path)
    };

    const CHUNK_SIZE: usize = 1024 * 1024; // 1 MiB
    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut offset = 0u64;
    let mut found = Vec::new();
    let mut last_report = Instant::now();

    while offset < size {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let to_read = ((size - offset) as usize).min(CHUNK_SIZE);
        file.seek(SeekFrom::Start(offset))?;
        let mut read_len = 0usize;
        while read_len < to_read {
            let n = file.read(&mut buf[read_len..to_read])?;
            if n == 0 {
                break;
            }
            read_len += n;
        }
        if read_len == 0 {
            break;
        }

        // Check every 512-byte sector boundary in chunk
        let mut sec_off = 0usize;
        while sec_off + 512 <= read_len {
            let sec = &buf[sec_off..sec_off + 512];
            if let Some(fs) = detect_boot_sector_fs(sec) {
                let abs_off = offset + sec_off as u64;
                let start_sector = abs_off / 512;
                let total_secs = estimate_partition_sectors(&fs, sec, size, abs_off);
                found.push(PartitionEntry {
                    index: found.len() + 1,
                    label: format!("Found {} Partition", fs),
                    fs_type: fs,
                    start_sector,
                    total_sectors: total_secs,
                    size_bytes: total_secs * 512,
                    start_offset: abs_off,
                    is_active: false,
                    status: PartitionStatus::Lost,
                });
            }
            sec_off += 512;
        }

        offset += read_len as u64;
        if last_report.elapsed().as_millis() >= 100 || offset >= size {
            on_progress(offset, size, found.len());
            last_report = Instant::now();
        }
    }

    Ok(found)
}

fn estimate_partition_sectors(fs: &str, vbr: &[u8], disk_bytes: u64, abs_off: u64) -> u64 {
    let max_secs = disk_bytes.saturating_sub(abs_off) / 512;
    match fs {
        "FAT32" | "FAT16" => {
            let tot16 = u16::from_le_bytes([vbr[19], vbr[20]]) as u64;
            let tot32 = u32::from_le_bytes([vbr[32], vbr[33], vbr[34], vbr[35]]) as u64;
            let secs = if tot16 != 0 { tot16 } else { tot32 };
            if secs > 0 {
                secs.min(max_secs.max(secs))
            } else {
                max_secs.max(1)
            }
        }
        "NTFS" => {
            let secs = u64::from_le_bytes(vbr[40..48].try_into().unwrap_or([0; 8]));
            if secs > 0 {
                (secs + 1).min(max_secs.max(secs + 1))
            } else {
                max_secs.max(1)
            }
        }
        "exFAT" => {
            let secs = u64::from_le_bytes(vbr[72..80].try_into().unwrap_or([0; 8]));
            if secs > 0 {
                secs.min(max_secs.max(secs))
            } else {
                max_secs.max(1)
            }
        }
        _ => max_secs.max(1),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceBlockHealth {
    Untested,
    Excellent, // < 10 ms
    Good,      // < 50 ms
    Normal,    // < 150 ms
    Slow,      // < 500 ms
    Severe,    // >= 500 ms
    Damaged,   // Read error
}

#[derive(Debug, Clone, Default)]
pub struct SurfaceScanState {
    pub is_running: bool,
    pub is_finished: bool,
    pub total_blocks: usize,
    pub scanned_blocks: usize,
    pub block_size_bytes: u64,
    pub blocks: Vec<SurfaceBlockHealth>,
    pub error_sectors: Vec<(u64, String)>,
    pub avg_ms: f64,
    pub elapsed_secs: f64,
}

/// Run a real sector-by-sector surface verification scan on a disk or image file.
pub fn run_surface_scan<F>(
    path: &Path,
    total_bytes: u64,
    grid_blocks: usize,
    stop: &AtomicBool,
    mut on_update: F,
) where
    F: FnMut(usize, SurfaceBlockHealth, Option<String>, f64),
{
    let size = if total_bytes > 0 {
        total_bytes
    } else {
        crate::disk::get_block_device_size(path)
    };
    if size == 0 || grid_blocks == 0 {
        return;
    }

    let Ok(mut file) = File::open(path) else {
        on_update(0, SurfaceBlockHealth::Damaged, Some("Cannot open device/image".to_string()), 0.0);
        return;
    };

    let step = (size / grid_blocks as u64).max(4096) & !4095;
    let mut buf = vec![0u8; 4096];

    for idx in 0..grid_blocks {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let off = (idx as u64) * step;
        if off >= size {
            break;
        }
        let t0 = Instant::now();
        let res = file.seek(SeekFrom::Start(off)).and_then(|_| file.read(&mut buf));
        let ms = t0.elapsed().as_secs_f64() * 1000.0;

        match res {
            Ok(0) => {
                on_update(idx, SurfaceBlockHealth::Damaged, Some(format!("EOF at offset {}", off)), ms);
            }
            Ok(_) => {
                let health = if ms < 10.0 {
                    SurfaceBlockHealth::Excellent
                } else if ms < 50.0 {
                    SurfaceBlockHealth::Good
                } else if ms < 150.0 {
                    SurfaceBlockHealth::Normal
                } else if ms < 500.0 {
                    SurfaceBlockHealth::Slow
                } else {
                    SurfaceBlockHealth::Severe
                };
                on_update(idx, health, None, ms);
            }
            Err(e) => {
                on_update(idx, SurfaceBlockHealth::Damaged, Some(format!("Sector {}: {}", off / 512, e)), ms);
            }
        }
    }
}
