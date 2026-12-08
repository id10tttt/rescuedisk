use crate::model::{DataLocation, FileCategory, Integrity, RecoveredFile, RecoveryMethod};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;

const CHUNK_SIZE: usize = 2 * 1024 * 1024; // 2 MB (4096-byte aligned)
const HEADER_OVERLAP: usize = 4096; // 4096-byte aligned for Apple Silicon NVMe & 4Kn disks
const ALIGN_MASK: u64 = 4095;
const PARALLEL_SLICE_SIZE: u64 = 16 * 1024 * 1024; // 16 MB per worker task

#[derive(Clone)]
pub struct CarveConfig {
    pub sector_size: u64,
    pub max_file_size: u64,
}

impl Default for CarveConfig {
    fn default() -> Self {
        Self {
            sector_size: 512,
            max_file_size: 24 * 1024 * 1024, // 24 MB cap per carved file
        }
    }
}

/// PhotoRec-style signature carver for raw disks and disk images.
/// Automatically utilizes all available CPU cores for disks/images >= 8 MB.
pub fn carve_signatures<F>(
    source_path: &Path,
    start_id: usize,
    config: &CarveConfig,
    stop_flag: &AtomicBool,
    mut on_progress: F,
) -> std::io::Result<Vec<RecoveredFile>>
where
    F: FnMut(u64, u64, Option<RecoveredFile>),
{
    let _ = File::open(source_path)?;
    let total_size = crate::disk::get_block_device_size(source_path);
    let num_workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .max(1);

    if total_size < 8 * 1024 * 1024 || num_workers <= 1 {
        let next_id = AtomicUsize::new(start_id);
        return carve_range(
            source_path,
            0,
            total_size,
            total_size,
            &next_id,
            config,
            stop_flag,
            &mut |delta_or_pos, total, item| on_progress(delta_or_pos, total, item),
            false,
        );
    }

    carve_signatures_parallel(
        source_path,
        start_id,
        total_size,
        num_workers,
        config,
        stop_flag,
        on_progress,
    )
}

pub(crate) fn carve_signatures_parallel<F>(
    source_path: &Path,
    start_id: usize,
    total_size: u64,
    num_workers: usize,
    config: &CarveConfig,
    stop_flag: &AtomicBool,
    mut on_progress: F,
) -> std::io::Result<Vec<RecoveredFile>>
where
    F: FnMut(u64, u64, Option<RecoveredFile>),
{
    enum WorkerMsg {
        Progress(u64),
        Found(RecoveredFile),
        Done,
    }

    let next_slice = AtomicU64::new(0);
    let bytes_scanned = AtomicU64::new(0);
    let next_id = AtomicUsize::new(start_id);
    let (tx, rx) = mpsc::channel::<WorkerMsg>();

    let results = std::thread::scope(|s| {
        for _ in 0..num_workers {
            let tx = tx.clone();
            let next_slice_ref = &next_slice;
            let bytes_ref = &bytes_scanned;
            let id_ref = &next_id;
            s.spawn(move || {
                while !stop_flag.load(Ordering::Relaxed) {
                    let start = next_slice_ref.fetch_add(PARALLEL_SLICE_SIZE, Ordering::Relaxed);
                    if start >= total_size {
                        break;
                    }
                    let end = (start + PARALLEL_SLICE_SIZE).min(total_size);
                    let mut last_reported = start;
                    let _ = carve_range(
                        source_path,
                        start,
                        end,
                        total_size,
                        id_ref,
                        config,
                        stop_flag,
                        &mut |pos, _total, item| {
                            if let Some(it) = item {
                                let _ = tx.send(WorkerMsg::Found(it));
                            }
                            if pos > last_reported {
                                let delta = pos - last_reported;
                                last_reported = pos;
                                let total_done =
                                    bytes_ref.fetch_add(delta, Ordering::Relaxed) + delta;
                                let _ = tx.send(WorkerMsg::Progress(total_done));
                            }
                        },
                        true,
                    );
                    if end > last_reported {
                        let delta = end - last_reported;
                        let total_done = bytes_ref.fetch_add(delta, Ordering::Relaxed) + delta;
                        let _ = tx.send(WorkerMsg::Progress(total_done));
                    }
                }
                let _ = tx.send(WorkerMsg::Done);
            });
        }
        drop(tx);

        let mut finished_workers = 0usize;
        let mut collected = Vec::new();
        while finished_workers < num_workers {
            match rx.recv() {
                Ok(WorkerMsg::Progress(done)) => {
                    on_progress(done.min(total_size), total_size, None);
                }
                Ok(WorkerMsg::Found(item)) => {
                    let done = bytes_scanned.load(Ordering::Relaxed).min(total_size);
                    on_progress(done, total_size, Some(item.clone()));
                    collected.push(item);
                }
                Ok(WorkerMsg::Done) => {
                    finished_workers += 1;
                }
                Err(_) => break,
            }
        }
        collected
    });

    // Sort by physical offset and deduplicate cross-slice overlaps
    let mut deduped = results;
    deduped.sort_by_key(|f| f.offset);
    let mut final_results = Vec::with_capacity(deduped.len());
    let mut skip_until = 0u64;
    for item in deduped {
        if item.offset < skip_until {
            continue;
        }
        skip_until = item.offset + item.size.max(config.sector_size);
        final_results.push(item);
    }

    Ok(final_results)
}

#[allow(clippy::too_many_arguments)]
fn carve_range<F>(
    source_path: &Path,
    range_start: u64,
    range_end: u64,
    total_size: u64,
    next_id: &AtomicUsize,
    config: &CarveConfig,
    stop_flag: &AtomicBool,
    on_progress: &mut F,
    _is_worker: bool,
) -> std::io::Result<Vec<RecoveredFile>>
where
    F: FnMut(u64, u64, Option<RecoveredFile>),
{
    let mut file = File::open(source_path)?;
    let mut results = Vec::new();

    let mut buf = vec![0u8; CHUNK_SIZE + HEADER_OVERLAP];
    let mut current_offset: u64 = range_start;
    let mut skip_until: u64 = range_start;

    while current_offset < range_end {
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }

        file.seek(SeekFrom::Start(current_offset))?;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }

        let remaining_in_range = (range_end - current_offset) as usize;
        let scan_limit = n.min(CHUNK_SIZE).min(remaining_in_range);
        let mut i = 0;

        while i < scan_limit {
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }

            let abs_off = current_offset + i as u64;
            if abs_off < skip_until {
                i += 1;
                continue;
            }

            let slice = &buf[i..n];
            let mut matched: Option<(&str, &str, u64, Integrity)> = None;

            // 1. PNG: 89 50 4E 47 0D 0A 1A 0A + IHDR chunk (00 00 00 0D IHDR)
            if slice.len() >= 24
                && slice.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])
                && &slice[12..16] == b"IHDR"
            {
                const PNG_IEND: [u8; 12] = [
                    0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
                ];
                if let Some((len, integrity)) =
                    find_footer_in_file(source_path, abs_off, &PNG_IEND, 0, config.max_file_size)
                {
                    if validate_carved_image(source_path, abs_off, len, "png", integrity) {
                        matched = Some(("png", "PNG Image (89 50 4E 47)", len, integrity));
                    }
                }
            }
            // 2. JPEG: FF D8 FF (E0/E1/E2/E8/DB/EE/FE)
            else if slice.len() >= 4
                && slice[0] == 0xFF
                && slice[1] == 0xD8
                && slice[2] == 0xFF
                && matches!(slice[3], 0xE0 | 0xE1 | 0xE2 | 0xE8 | 0xDB | 0xEE | 0xFE)
            {
                if let Some((len, integrity)) =
                    find_jpeg_end(source_path, abs_off, config.max_file_size)
                {
                    if len >= 256 && validate_carved_image(source_path, abs_off, len, "jpg", integrity) {
                        matched = Some(("jpg", "JPEG Image (FF D8 FF)", len, integrity));
                    }
                }
            }
            // 3. GIF: GIF87a / GIF89a with valid dimensions
            else if slice.len() >= 10
                && (slice.starts_with(b"GIF87a") || slice.starts_with(b"GIF89a"))
                && u16::from_le_bytes([slice[6], slice[7]]) > 0
                && u16::from_le_bytes([slice[8], slice[9]]) > 0
            {
                if let Some((len, integrity)) =
                    find_footer_in_file(source_path, abs_off, &[0x00, 0x3B], 0, 12 * 1024 * 1024)
                {
                    if validate_carved_image(source_path, abs_off, len, "gif", integrity) {
                        matched = Some(("gif", "GIF Image (GIF8x)", len, integrity));
                    }
                }
            }
            // 4. WebP: RIFF <size> WEBP
            else if slice.len() >= 12
                && slice.starts_with(b"RIFF")
                && &slice[8..12] == b"WEBP"
            {
                let riff_size = u32::from_le_bytes([slice[4], slice[5], slice[6], slice[7]]) as u64 + 8;
                if riff_size >= 20
                    && riff_size <= config.max_file_size
                    && abs_off + riff_size <= total_size
                    && validate_carved_image(source_path, abs_off, riff_size, "webp", Integrity::Good)
                {
                    matched = Some(("webp", "WebP Image (RIFF/WEBP)", riff_size, Integrity::Good));
                }
            }
            // 5. WAV: RIFF <size> WAVE
            else if slice.len() >= 12
                && slice.starts_with(b"RIFF")
                && &slice[8..12] == b"WAVE"
            {
                let riff_size = u32::from_le_bytes([slice[4], slice[5], slice[6], slice[7]]) as u64 + 8;
                if riff_size >= 44 && riff_size <= config.max_file_size && abs_off + riff_size <= total_size {
                    matched = Some(("wav", "WAV Audio (RIFF/WAVE)", riff_size, Integrity::Good));
                }
            }
            // 6. BMP: BM + 4-byte LE size + 4 reserved bytes + valid DIB header size
            else if slice.len() >= 26
                && slice[0] == b'B'
                && slice[1] == b'M'
                && slice[6..10] == [0, 0, 0, 0]
            {
                let bmp_size = u32::from_le_bytes([slice[2], slice[3], slice[4], slice[5]]) as u64;
                let data_off = u32::from_le_bytes([slice[10], slice[11], slice[12], slice[13]]) as u64;
                let dib_size = u32::from_le_bytes([slice[14], slice[15], slice[16], slice[17]]);
                let valid_dib = matches!(dib_size, 12 | 40 | 52 | 56 | 108 | 124);
                if valid_dib
                    && bmp_size >= 54
                    && bmp_size <= config.max_file_size
                    && data_off >= 14 + dib_size as u64
                    && data_off < bmp_size
                    && abs_off + bmp_size <= total_size
                    && validate_carved_image(source_path, abs_off, bmp_size, "bmp", Integrity::Good)
                {
                    matched = Some(("bmp", "BMP Image (BM)", bmp_size, Integrity::Good));
                }
            }
            // 7. PDF: %PDF-1.
            else if slice.len() >= 7 && slice.starts_with(b"%PDF-1.") {
                if let Some((len, integrity)) =
                    find_footer_in_file(source_path, abs_off, b"%%EOF", 2, config.max_file_size)
                {
                    matched = Some(("pdf", "PDF Document (%PDF-1.x)", len, integrity));
                }
            }
            // 8. ZIP / Office OOXML (docx, xlsx, pptx): PK\x03\x04
            else if slice.len() >= 30 && slice.starts_with(&[0x50, 0x4B, 0x03, 0x04]) {
                if let Some((len, integrity)) =
                    find_zip_end(source_path, abs_off, config.max_file_size)
                {
                    let (ooxml_ext, ooxml_desc) = detect_ooxml_subtype(source_path, abs_off, len);
                    matched = Some((ooxml_ext, ooxml_desc, len, integrity));
                }
            }
            // 9. 7-Zip: 37 7A BC AF 27 1C (exact size from 32-byte header)
            else if slice.len() >= 32 && slice.starts_with(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
                let next_hdr_off = u64::from_le_bytes(slice[12..20].try_into().unwrap_or([0; 8]));
                let next_hdr_size = u64::from_le_bytes(slice[20..28].try_into().unwrap_or([0; 8]));
                let total_7z = 32u64
                    .saturating_add(next_hdr_off)
                    .saturating_add(next_hdr_size);
                if total_7z > 32
                    && total_7z <= config.max_file_size
                    && abs_off + total_7z <= total_size
                {
                    matched = Some(("7z", "7-Zip Archive (37 7A BC AF)", total_7z, Integrity::Good));
                }
            }
            // 10. RAR4 / RAR5
            else if slice.len() >= 8
                && (slice.starts_with(&[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00])
                    || slice.starts_with(&[0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00]))
            {
                let est = find_overwrite_or_cap(source_path, abs_off, config.max_file_size)
                    .min(total_size - abs_off);
                if est >= 64 {
                    matched = Some(("rar", "RAR Archive (Rar!)", est, Integrity::Partial));
                }
            }
            // 11. MP4 / MOV / M4A (ISO Base Media File Format: ftyp box)
            else if slice.len() >= 16 && &slice[4..8] == b"ftyp" {
                let box_size = u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]) as u64;
                let brand = &slice[8..12];
                let known_brand = matches!(
                    brand,
                    b"isom"
                        | b"iso2"
                        | b"mp41"
                        | b"mp42"
                        | b"M4V "
                        | b"M4A "
                        | b"qt  "
                        | b"avc1"
                        | b"3gp4"
                        | b"3gp5"
                        | b"heic"
                );
                if (16..=64).contains(&box_size) && known_brand {
                    if let Some((len, integrity)) =
                        measure_isobmff_boxes(source_path, abs_off, config.max_file_size, total_size)
                    {
                        let ext = if brand == b"qt  " {
                            "mov"
                        } else if brand == b"M4A " {
                            "m4a"
                        } else if brand == b"heic" {
                            "heic"
                        } else {
                            "mp4"
                        };
                        matched = Some((ext, "ISO Media / MP4 / MOV (ftyp)", len, integrity));
                    }
                }
            }
            // 12. FLAC Audio: fLaC + valid metadata block header
            else if slice.len() >= 8 && slice.starts_with(b"fLaC") && (slice[4] & 0x7F) == 0 {
                let est = find_overwrite_or_cap(source_path, abs_off, config.max_file_size)
                    .min(total_size - abs_off);
                if est >= 128 {
                    matched = Some(("flac", "FLAC Audio (fLaC)", est, Integrity::Partial));
                }
            }
            // 13. OLE2 Compound Document (.doc / .xls / .ppt)
            else if slice.len() >= 512
                && slice.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
                && slice[28..30] == [0xFE, 0xFF]
            {
                let est = find_overwrite_or_cap(source_path, abs_off, 8 * 1024 * 1024)
                    .min(total_size - abs_off);
                if est >= 512 {
                    matched = Some(("doc", "OLE2 Office Document (D0 CF 11 E0)", est, Integrity::Partial));
                }
            }
            // 14. SQLite: SQLite format 3\0
            else if slice.len() >= 16 && slice.starts_with(b"SQLite format 3\0") {
                let page_size = u16::from_be_bytes([slice[16], slice[17]]) as u64;
                let page_count = if slice.len() >= 32 {
                    u32::from_be_bytes([slice[28], slice[29], slice[30], slice[31]]) as u64
                } else {
                    0
                };
                let est = if page_size >= 512 && page_count > 0 {
                    (page_size * page_count).min(config.max_file_size)
                } else {
                    65536
                };
                matched = Some(("sqlite", "SQLite 3 Database", est, Integrity::Good));
            }
            // 15. Sector-aligned UTF-8 Text / JSON / XML / Markdown heuristic
            else if abs_off % config.sector_size == 0 && slice.len() >= 32 {
                if let Some((ext, desc, len)) = detect_text_block(source_path, abs_off, slice) {
                    matched = Some((ext, desc, len, Integrity::Good));
                }
            }

            if let Some((ext, sig_desc, len, integrity)) = matched {
                let actual_len = len.min(total_size - abs_off);
                let cat = FileCategory::from_extension(ext);
                let cat_folder = match cat {
                    FileCategory::Image => "Images",
                    FileCategory::Text => "Text & Code",
                    FileCategory::Document => "Documents",
                    FileCategory::Archive => "Archives",
                    FileCategory::AudioVideo => "Audio & Video",
                    FileCategory::Other | FileCategory::All => "Other",
                };
                let id = next_id.fetch_add(1, Ordering::Relaxed);
                let carved_name = format!("carved_{:05}_{:#x}.{}", id, abs_off, ext);
                let item = RecoveredFile {
                    id,
                    name: carved_name.clone(),
                    extension: ext.to_string(),
                    category: cat,
                    size: actual_len,
                    offset: abs_off,
                    method: RecoveryMethod::CarvedSignature,
                    integrity,
                    modified_time: None,
                    signature_info: sig_desc.to_string(),
                    original_path: format!("/Raw Carved Files/{}/{}", cat_folder, carved_name),
                    location: DataLocation::RawOffset {
                        source_path: source_path.to_path_buf(),
                        offset: abs_off,
                        length: actual_len,
                    },
                    selected: false,
                };
                skip_until = abs_off + actual_len.max(config.sector_size);
                on_progress(abs_off, total_size, Some(item.clone()));
                results.push(item);

                let advance = actual_len.min((scan_limit - i) as u64) as usize;
                i += advance.max(1);
                continue;
            }

            i += 1;
        }

        current_offset += scan_limit as u64;
        on_progress(current_offset.min(range_end), total_size, None);
    }

    Ok(results)
}

fn find_footer_in_file(
    path: &Path,
    start: u64,
    footer: &[u8],
    extra_after_footer: u64,
    max_len: u64,
) -> Option<(u64, Integrity)> {
    let mut f = File::open(path).ok()?;
    let aligned_start = start & !ALIGN_MASK;
    let initial_skip = (start - aligned_start) as usize;
    f.seek(SeekFrom::Start(aligned_start)).ok()?;

    let mut window = vec![0u8; 256 * 1024];
    let mut scanned_aligned: u64 = 0;
    let overlap = footer.len().saturating_sub(1);

    while scanned_aligned < max_len + initial_skip as u64 {
        let n = f.read(&mut window).ok()?;
        if n == 0 {
            break;
        }
        let search_begin = if scanned_aligned == 0 { initial_skip.min(n) } else { 0 };
        if let Some(pos) = window[search_begin..n].windows(footer.len()).position(|w| w == footer) {
            let abs_pos = scanned_aligned + (search_begin + pos) as u64;
            let total = (abs_pos - initial_skip as u64) + footer.len() as u64 + extra_after_footer;
            return Some((total, Integrity::Good));
        }
        // If another file's magic header or a 512-byte zeroed sector appears, the tail was overwritten:
        // recover the surviving prefix up to that boundary as Partial!
        let boundary_search = if scanned_aligned == 0 {
            (initial_skip + 512).min(n)
        } else {
            0
        };
        if let Some(cut) = find_overwrite_boundary(&window[boundary_search..n]) {
            let abs_pos = scanned_aligned + (boundary_search + cut) as u64;
            let total = abs_pos.saturating_sub(initial_skip as u64);
            if total >= 64 {
                return Some((total, Integrity::Partial));
            }
        }
        if n < window.len() {
            break;
        }
        let step = ((n - overlap) & !(ALIGN_MASK as usize)).max(4096) as u64;
        scanned_aligned += step;
        f.seek(SeekFrom::Start(aligned_start + scanned_aligned)).ok()?;
    }

    None
}

/// Detect when an un-terminated carved file was overwritten by another file's magic header
/// or a zero-wiped 512-byte sector.
fn find_overwrite_boundary(slice: &[u8]) -> Option<usize> {
    let mut offset = 0usize;
    while offset + 512 <= slice.len() {
        let sec = &slice[offset..offset + 512];
        if sec.iter().all(|&b| b == 0) {
            return Some(offset);
        }
        if sec.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])
            || (sec[0] == 0xFF && sec[1] == 0xD8 && sec[2] == 0xFF)
            || sec.starts_with(b"%PDF-1.")
            || sec.starts_with(&[0x50, 0x4B, 0x03, 0x04])
            || sec.starts_with(b"GIF87a")
            || sec.starts_with(b"GIF89a")
        {
            return Some(offset);
        }
        offset += 512;
    }
    None
}

fn find_jpeg_end(path: &Path, start: u64, max_len: u64) -> Option<(u64, Integrity)> {
    // Read up to max_len using 4096-byte aligned I/O and parse JPEG marker segments
    // so embedded EXIF thumbnails (which have their own FF D9) do not prematurely
    // terminate the main image.
    let read_cap = max_len.min(64 * 1024 * 1024) as usize;
    let mut f = File::open(path).ok()?;
    let aligned_start = start & !ALIGN_MASK;
    let initial_skip = (start - aligned_start) as usize;
    f.seek(SeekFrom::Start(aligned_start)).ok()?;

    let mut data = Vec::with_capacity(read_cap.min(4 * 1024 * 1024));
    let mut chunk = vec![0u8; 256 * 1024];
    let mut total_read = 0usize;
    while total_read < initial_skip + read_cap {
        let n = f.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        total_read += n;
        if n < chunk.len() {
            break;
        }
    }
    if data.len() <= initial_skip + 4 {
        return None;
    }
    let slice = &data[initial_skip..];
    if slice[0] != 0xFF || slice[1] != 0xD8 {
        return None;
    }

    let mut pos = 2usize;
    let mut saw_sos = false;

    while pos + 1 < slice.len() {
        // Advance to next 0xFF marker
        if slice[pos] != 0xFF {
            pos += 1;
            continue;
        }
        while pos < slice.len() && slice[pos] == 0xFF {
            pos += 1;
        }
        if pos >= slice.len() {
            break;
        }
        let marker = slice[pos];
        pos += 1;

        if marker == 0xD9 {
            // Real EOI
            return Some((pos as u64, Integrity::Good));
        }
        if marker == 0x00 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) || marker == 0xD8 {
            continue;
        }

        // Markers with a 2-byte big-endian length
        if pos + 2 > slice.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([slice[pos], slice[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > slice.len() {
            break;
        }
        pos += seg_len;

        if marker == 0xDA {
            // SOS: entropy-coded scan data follows until next non-stuffed, non-RST 0xFF marker
            saw_sos = true;
            while pos + 1 < slice.len() {
                // Check for overwrite boundary on 512-byte sectors
                if pos >= 512 && pos % 512 == 0 && pos + 512 <= slice.len() {
                    let sec = &slice[pos..pos + 512];
                    if sec.iter().all(|&b| b == 0)
                        || sec.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])
                        || (sec[0] == 0xFF && sec[1] == 0xD8 && sec[2] == 0xFF)
                        || sec.starts_with(b"%PDF-1.")
                        || sec.starts_with(&[0x50, 0x4B, 0x03, 0x04])
                    {
                        return Some((pos as u64, Integrity::Partial));
                    }
                }
                if slice[pos] == 0xFF {
                    let next = slice[pos + 1];
                    if next == 0x00 || (0xD0..=0xD7).contains(&next) || next == 0xFF {
                        pos += if next == 0xFF { 1 } else { 2 };
                        continue;
                    }
                    if next == 0xD9 {
                        return Some(((pos + 2) as u64, Integrity::Good));
                    }
                    // Another marker (e.g. progressive SOS / DHT / DQT) — hand back to outer loop
                    break;
                }
                pos += 1;
            }
        }
    }

    if saw_sos && pos >= 256 {
        return Some((pos.min(slice.len()) as u64, Integrity::Partial));
    }

    // Fallback only for small synthetic JPEGs if they end with FF D9 within 256 KB
    if let Some(eoi) = slice[4..slice.len().min(256 * 1024)]
        .windows(2)
        .position(|w| w == [0xFF, 0xD9])
    {
        return Some(((4 + eoi + 2) as u64, Integrity::Good));
    }
    None
}

/// Verify that a carved image actually decodes (or can be repaired for Partial/JPEG),
/// eliminating false-positive binary byte matches that would otherwise appear "corrupted".
fn validate_carved_image(
    path: &Path,
    offset: u64,
    len: u64,
    ext: &str,
    integrity: Integrity,
) -> bool {
    if len < 32 || len > 24 * 1024 * 1024 {
        return false;
    }
    let Ok(bytes) = crate::partition::read_aligned_bytes(path, offset, len as usize) else {
        return false;
    };
    if image::load_from_memory(&bytes).is_ok() {
        return true;
    }
    if ext == "jpg" {
        if crate::recovery::repair_jpeg_bytes(&bytes).is_some() {
            return true;
        }
    }
    // Allow Partial PNGs only if they at least have a valid IHDR header
    if integrity == Integrity::Partial && ext == "png" && bytes.len() >= 24 && &bytes[12..16] == b"IHDR" {
        return true;
    }
    false
}

fn find_zip_end(path: &Path, start: u64, max_len: u64) -> Option<(u64, Integrity)> {
    let mut f = File::open(path).ok()?;
    let aligned_start = start & !ALIGN_MASK;
    let initial_skip = (start - aligned_start) as usize;
    f.seek(SeekFrom::Start(aligned_start)).ok()?;
    let mut window = vec![0u8; 256 * 1024];
    let mut scanned_aligned: u64 = 0;
    let eocd = [0x50, 0x4B, 0x05, 0x06];

    while scanned_aligned < max_len + initial_skip as u64 {
        let n = f.read(&mut window).ok()?;
        if n == 0 {
            break;
        }
        let begin = if scanned_aligned == 0 { initial_skip.min(n) } else { 0 };
        if let Some(pos) = window[begin..n].windows(4).position(|w| w == eocd) {
            let abs_pos = scanned_aligned + (begin + pos) as u64;
            let rel_pos = abs_pos - initial_skip as u64;
            if begin + pos + 22 <= n {
                let comment_len =
                    u16::from_le_bytes([window[begin + pos + 20], window[begin + pos + 21]]) as u64;
                return Some((rel_pos + 22 + comment_len, Integrity::Good));
            }
            return Some((rel_pos + 22, Integrity::Partial));
        }
        if n < window.len() {
            break;
        }
        let step = ((n - 4096).max(4096)) as u64;
        scanned_aligned += step;
        f.seek(SeekFrom::Start(aligned_start + scanned_aligned)).ok()?;
    }
    None
}

fn detect_text_block(path: &Path, start: u64, initial_slice: &[u8]) -> Option<(&'static str, &'static str, u64)> {
    // Require at least 24 printable ASCII/UTF-8 bytes in the first 32 bytes
    let sample = &initial_slice[..initial_slice.len().min(64)];
    if !is_likely_text(sample) {
        return None;
    }

    let mut f = File::open(path).ok()?;
    let aligned_start = start & !ALIGN_MASK;
    let skip = (start - aligned_start) as usize;
    f.seek(SeekFrom::Start(aligned_start)).ok()?;
    let mut raw_buf = vec![0u8; 256 * 1024 + 4096];
    let raw_n = f.read(&mut raw_buf).ok()?;
    if raw_n <= skip + 24 {
        return None;
    }
    let buf = &raw_buf[skip..raw_n];
    let n = buf.len();

    // Read until null byte or non-text binary byte
    let mut end = 0;
    for &b in &buf[..n] {
        if b == 0 {
            break;
        }
        if b < 0x09 || (b > 0x0D && b < 0x20) || b == 0x7F {
            // Allow UTF-8 multibyte (>= 0x80), reject control chars
            if b < 0x80 {
                break;
            }
        }
        end += 1;
    }

    if end < 24 {
        return None;
    }

    // Validate UTF-8 on the slice (trim trailing partial multibyte if any)
    if end > 0 && std::str::from_utf8(&buf[..end]).is_err() {
        if end > 4 && std::str::from_utf8(&buf[..end - 1]).is_ok() {
            end -= 1;
        } else {
            return None;
        }
    }

    let text = std::str::from_utf8(&buf[..end]).ok()?.trim_start();
    if text.len() < 20 {
        return None;
    }

    if (text.starts_with('{') && text.contains(':')) || (text.starts_with('[') && text.contains('{')) {
        Some(("json", "JSON Text (UTF-8)", end as u64))
    } else if text.starts_with("<?xml") || text.starts_with("<svg") || text.starts_with("<html") {
        Some(("xml", "XML / Markup (UTF-8)", end as u64))
    } else if text.starts_with("# ") || text.contains("\n## ") {
        Some(("md", "Markdown Document (UTF-8)", end as u64))
    } else {
        Some(("txt", "Plain Text (UTF-8)", end as u64))
    }
}

fn is_likely_text(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let mut printable = 0usize;
    for &b in bytes {
        if b == 0 {
            return false;
        }
        if b == b'\n' || b == b'\r' || b == b'\t' || (0x20..=0x7E).contains(&b) || b >= 0x80 {
            printable += 1;
        } else {
            return false;
        }
    }
    // At least one alphabetic/numeric character so we don't match blank spaces
    let has_alnum = bytes.iter().any(|b| b.is_ascii_alphanumeric());
    has_alnum && printable == bytes.len()
}

fn detect_ooxml_subtype(
    path: &Path,
    start: u64,
    zip_len: u64,
) -> (&'static str, &'static str) {
    let probe_len = zip_len.min(64 * 1024) as usize;
    if let Ok(mut f) = File::open(path) {
        let aligned = start & !ALIGN_MASK;
        let skip = (start - aligned) as usize;
        let aligned_read = ((skip + probe_len + 4095) & !4095).min(128 * 1024);
        let mut buf = vec![0u8; aligned_read];
        if f.seek(SeekFrom::Start(aligned)).is_ok() {
            if let Ok(n) = f.read(&mut buf) {
                if n > skip {
                    let s = &buf[skip..n.min(skip + probe_len)];
                    if s.windows(5).any(|w| w == b"word/") {
                        return ("docx", "Word Document (OOXML)");
                    }
                    if s.windows(3).any(|w| w == b"xl/") {
                        return ("xlsx", "Excel Workbook (OOXML)");
                    }
                    if s.windows(4).any(|w| w == b"ppt/") {
                        return ("pptx", "PowerPoint Presentation (OOXML)");
                    }
                }
            }
        }
    }
    ("zip", "ZIP Archive (PK\\x03\\x04)")
}

fn measure_isobmff_boxes(
    path: &Path,
    start: u64,
    max_len: u64,
    total_size: u64,
) -> Option<(u64, Integrity)> {
    let mut f = File::open(path).ok()?;
    let mut rel = 0u64;
    let mut saw_moov_or_mdat = false;
    let limit = max_len.min(total_size.saturating_sub(start));
    let mut hdr = [0u8; 16];

    for _ in 0..256 {
        if rel + 8 > limit {
            break;
        }
        let abs = start + rel;
        let aligned = abs & !ALIGN_MASK;
        let skip = (abs - aligned) as usize;
        let mut buf = vec![0u8; ((skip + 16 + 4095) & !4095).min(8192)];
        f.seek(SeekFrom::Start(aligned)).ok()?;
        let n = f.read(&mut buf).ok()?;
        if n < skip + 8 {
            break;
        }
        let avail = (n - skip).min(16);
        hdr[..avail].copy_from_slice(&buf[skip..skip + avail]);

        let raw_size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let box_type = &hdr[4..8];
        let is_known_box = matches!(
            box_type,
            b"ftyp"
                | b"moov"
                | b"mdat"
                | b"free"
                | b"skip"
                | b"wide"
                | b"meta"
                | b"udta"
                | b"uuid"
                | b"pdin"
                | b"moof"
                | b"mfra"
                | b"sidx"
        );
        if !is_known_box {
            break;
        }
        if matches!(box_type, b"moov" | b"mdat") {
            saw_moov_or_mdat = true;
        }
        let box_size = if raw_size == 1 && avail >= 16 {
            u64::from_be_bytes(hdr[8..16].try_into().unwrap_or([0; 8]))
        } else if raw_size == 0 {
            limit - rel
        } else {
            raw_size
        };
        if box_size < 8 || rel + box_size > limit {
            break;
        }
        rel += box_size;
    }

    if rel >= 32 && saw_moov_or_mdat {
        Some((rel, Integrity::Good))
    } else {
        None
    }
}

fn find_overwrite_or_cap(path: &Path, start: u64, max_len: u64) -> u64 {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(_) => return 0,
    };
    let aligned_start = start & !ALIGN_MASK;
    let initial_skip = (start - aligned_start) as usize;
    if f.seek(SeekFrom::Start(aligned_start)).is_err() {
        return 0;
    }
    let mut window = vec![0u8; 256 * 1024];
    let mut scanned = 0u64;
    while scanned < max_len + initial_skip as u64 {
        let n = match f.read(&mut window) {
            Ok(n) if n > 0 => n,
            _ => break,
        };
        let search_begin = if scanned == 0 {
            (initial_skip + 512).min(n)
        } else {
            0
        };
        if let Some(cut) = find_overwrite_boundary(&window[search_begin..n]) {
            let abs_pos = scanned + (search_begin + cut) as u64;
            return abs_pos.saturating_sub(initial_skip as u64).max(512);
        }
        scanned += n as u64;
    }
    max_len
}
