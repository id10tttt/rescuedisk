use super::{RescueDiskApp, SharedScanState, WorkspaceTab};
use crate::btrfs::scan_btrfs_directory_deleted_with_diag;
use crate::carver::{carve_signatures, CarveConfig};
use crate::disk::{detect_fs_type_for_path, get_block_device_size, resolve_volume_for_path};
use crate::fs_scanner::{
    scan_directory_deleted, scan_ext4_directory_deleted_with_diag, scan_filesystem_deleted,
};
use crate::i18n::{tr, Language};
use crate::model::{format_bytes, RecoveredFile, ScanMode, ScanProgress, ScanSource};
use crate::partition::{run_surface_scan, search_lost_partitions, SurfaceBlockHealth};
use crate::recovery::recover_files_with_options;
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

impl RescueDiskApp {
    pub(crate) fn start_scan(&mut self, ctx: &egui::Context) {
        let Some(source) = self.selected_source.clone() else {
            return;
        };

        self.stop_flag.store(true, Ordering::Relaxed);
        self.stop_flag = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&self.stop_flag);
        let state = Arc::clone(&self.scan_state);
        let mode = self.scan_mode;
        let lang = self.language;
        let ctx_clone = ctx.clone();

        {
            let mut guard = state.lock().unwrap();
            guard.files.clear();
            guard.progress = ScanProgress {
                is_running: true,
                current_phase: tr(lang, "正在初始化扫描引擎...", "Initializing scan engine...")
                    .to_string(),
                ..Default::default()
            };
        }

        self.active_file_id = None;
        self.preview_file_id = None;
        self.preview_cache = None;
        self.preview_hex_bytes.clear();
        self.recovery_banner = None;
        self.active_tab = WorkspaceTab::Browse;

        std::thread::spawn(move || {
            let start = Instant::now();
            let mut next_id = 1usize;

            match source {
                ScanSource::Disk(disk) => {
                    let target_path = disk
                        .raw_device_path
                        .filter(|p| std::fs::File::open(p).is_ok())
                        .unwrap_or(disk.device_path);
                    run_block_or_image_scan(
                        &target_path,
                        disk.size_bytes,
                        mode,
                        lang,
                        &mut next_id,
                        &stop,
                        &state,
                        &ctx_clone,
                        start,
                    );
                }
                ScanSource::ImageFile(path) => {
                    let size = get_block_device_size(&path);
                    run_block_or_image_scan(
                        &path,
                        size,
                        mode,
                        lang,
                        &mut next_id,
                        &stop,
                        &state,
                        &ctx_clone,
                        start,
                    );
                }
                ScanSource::Directory(dir) => {
                    {
                        let mut g = state.lock().unwrap();
                        g.progress.current_phase = format!(
                            "{} {}...",
                            tr(lang, "正在扫描目录废纸篓与临时备份:", "Scanning directory trash and backups:"),
                            dir.display()
                        );
                    }
                    ctx_clone.request_repaint();

                    let dir_items = scan_directory_deleted(&dir, next_id, &stop, |item| {
                        let mut g = state.lock().unwrap();
                        g.files.push(item);
                        g.progress.files_found = g.files.len();
                        g.progress.elapsed_secs = start.elapsed().as_secs_f64();
                        ctx_clone.request_repaint();
                    });
                    if let Some(last) = dir_items.last() {
                        next_id = next_id.max(last.id + 1);
                    }

                    {
                        let mut g = state.lock().unwrap();
                        g.progress.current_phase = format!(
                            "{} {}...",
                            tr(lang, "正在解析目录所在底层磁盘:", "Resolving underlying disk for"),
                            dir.display()
                        );
                    }
                    ctx_clone.request_repaint();

                    // In Directory mode, never trigger full-disk raw sector carving automatically.
                    // Perform fast filesystem metadata + journal + block-group unallocated lookup
                    // filtered to the target folder, plus directory/mount trash & backup scanning,
                    // and report clear diagnostics if raw device access is denied or FS is unsupported.
                    let fs_type_detected = detect_fs_type_for_path(&dir);
                    {
                        let mut g = state.lock().unwrap();
                        g.progress.detected_fs = fs_type_detected.clone();
                    }

                    if let Some((dev_str, mount_point)) = resolve_volume_for_path(&dir) {
                        {
                            let mut g = state.lock().unwrap();
                            g.progress.resolved_device = Some(dev_str.clone());
                        }
                        let raw_candidate = if dev_str.starts_with("/dev/disk") {
                            PathBuf::from(dev_str.replacen("/dev/disk", "/dev/rdisk", 1))
                        } else {
                            PathBuf::from(&dev_str)
                        };
                        let dev_path = if std::fs::File::open(&raw_candidate).is_ok() {
                            raw_candidate
                        } else {
                            PathBuf::from(&dev_str)
                        };

                        match std::fs::File::open(&dev_path) {
                            Ok(mut f) => {
                                use std::io::Read;
                                let mut probe = vec![0u8; 4096];
                                if let Err(read_err) = f.read(&mut probe) {
                                    let mut g = state.lock().unwrap();
                                    g.progress.needs_elevation = true;
                                    g.progress.diagnostic_note = Some(format!(
                                        "{} {} ({}). {}",
                                        tr(
                                            lang,
                                            "无法读取底层块设备",
                                            "Cannot read underlying block device"
                                        ),
                                        dev_path.display(),
                                        read_err,
                                        tr(
                                            lang,
                                            "当前仅扫描了回收站与临时文件；请使用 Root/管理员权限运行以扫描 rm 彻底删除的文件。",
                                            "Only Trash & temp files were checked; run with Root/Admin privileges to recover permanently deleted files."
                                        )
                                    ));
                                } else {
                                    drop(f);
                                    #[cfg(target_os = "linux")]
                                    {
                                        // Only flush dirty ext4 journal commits; skip on Btrfs so we
                                        // never write new CoW metadata nodes that could overwrite old ones!
                                        let is_btrfs_fs = fs_type_detected
                                            .as_deref()
                                            .map(|s| s.eq_ignore_ascii_case("btrfs"))
                                            .unwrap_or(false);
                                        if !is_btrfs_fs {
                                            let _ = std::process::Command::new("sync")
                                                .arg("-f")
                                                .arg(&dir)
                                                .output();
                                        }
                                    }
                                    {
                                        let mut g = state.lock().unwrap();
                                        g.progress.current_phase = format!(
                                            "{} {}...",
                                            tr(
                                                lang,
                                                "正在检索目标目录对应的文件系统删除记录与历史树:",
                                                "Checking filesystem metadata, CoW history & unallocated blocks for:"
                                            ),
                                            dir.display()
                                        );
                                    }
                                    ctx_clone.request_repaint();

                                    let canon_dir =
                                        dir.canonicalize().unwrap_or_else(|_| dir.clone());
                                    let canon_mount = mount_point
                                        .canonicalize()
                                        .unwrap_or_else(|_| mount_point.clone());
                                    let rel_dir = canon_dir
                                        .strip_prefix(&canon_mount)
                                        .or_else(|_| dir.strip_prefix(&mount_point))
                                        .ok()
                                        .map(|p| {
                                            let s = p.to_string_lossy().replace('\\', "/");
                                            let trimmed = s.trim_matches('/');
                                            if trimmed.is_empty() {
                                                "/".to_string()
                                            } else {
                                                format!("/{}", trimmed)
                                            }
                                        })
                                        .unwrap_or_else(|| "/".to_string());

                                    let mut cur_id = next_id;
                                    let (btrfs_items, btrfs_diag) =
                                        scan_btrfs_directory_deleted_with_diag(
                                            &dev_path,
                                            Some(&mount_point),
                                            Some(&dir),
                                            &rel_dir,
                                            None,
                                            cur_id,
                                            &stop,
                                            |item| {
                                                let mut g = state.lock().unwrap();
                                                g.files.push(item);
                                                g.progress.files_found = g.files.len();
                                                g.progress.elapsed_secs =
                                                    start.elapsed().as_secs_f64();
                                                ctx_clone.request_repaint();
                                            },
                                        );
                                    if let Some(last) = btrfs_items.last() {
                                        cur_id = cur_id.max(last.id + 1);
                                    }

                                    let mut handled_fs = btrfs_diag.is_btrfs;
                                    if btrfs_diag.is_btrfs {
                                        let mut g = state.lock().unwrap();
                                        g.progress.diagnostic_note = Some(format!(
                                            "{} (btrfs subvol={} | {}: {} | {}: {} | {}: {})",
                                            tr(
                                                lang,
                                                "Btrfs CoW 历史树诊断完成",
                                                "Btrfs CoW history scan complete"
                                            ),
                                            btrfs_diag.subvol_id,
                                            tr(lang, "元数据块组", "Meta chunks"),
                                            btrfs_diag.metadata_chunks,
                                            tr(lang, "已扫叶子节点", "Leaves"),
                                            btrfs_diag.metadata_leaves_scanned,
                                            tr(lang, "历史删除项", "Deleted entries"),
                                            btrfs_diag.deleted_entries_found
                                        ));
                                    }

                                    if !handled_fs {
                                        let (ext4_items, ext4_diag) =
                                            scan_ext4_directory_deleted_with_diag(
                                                &dev_path,
                                                &rel_dir,
                                                cur_id,
                                                &stop,
                                                |item| {
                                                    let mut g = state.lock().unwrap();
                                                    g.files.push(item);
                                                    g.progress.files_found = g.files.len();
                                                    g.progress.elapsed_secs =
                                                        start.elapsed().as_secs_f64();
                                                    ctx_clone.request_repaint();
                                                },
                                            );
                                        if let Some(last) = ext4_items.last() {
                                            cur_id = cur_id.max(last.id + 1);
                                        }
                                        if ext4_diag.is_ext4 {
                                            handled_fs = true;
                                            let mut g = state.lock().unwrap();
                                            g.progress.diagnostic_note = Some(format!(
                                                "{} (ext4 {} | {}: {} | {}: {} | {}: {})",
                                                tr(lang, "ext4 底层诊断完成", "ext4 low-level scan"),
                                                dev_path.display(),
                                                tr(lang, "目录残余", "Dir slack"),
                                                ext4_diag.slack_entries_found,
                                                tr(lang, "日志事务", "Journal tx"),
                                                ext4_diag.journal_descriptors_replayed,
                                                tr(lang, "已扫空闲块", "Free blocks"),
                                                ext4_diag.unallocated_blocks_scanned
                                            ));
                                        }
                                    }

                                    // For non-Btrfs/non-ext4 volumes (FAT32 / exFAT / NTFS),
                                    // scan filesystem tables and filter to the target folder.
                                    if !handled_fs {
                                        let _ = scan_filesystem_deleted(
                                            &dev_path,
                                            cur_id,
                                            &stop,
                                            |item| {
                                                let item_norm =
                                                    item.original_path.replace('\\', "/");
                                                let matches_folder = if rel_dir == "/" {
                                                    true
                                                } else {
                                                    item_norm == rel_dir
                                                        || item_norm
                                                            .starts_with(&format!("{}/", rel_dir))
                                                };
                                                if matches_folder {
                                                    cur_id = cur_id.max(item.id + 1);
                                                    let mut g = state.lock().unwrap();
                                                    g.files.push(item);
                                                    g.progress.files_found = g.files.len();
                                                    g.progress.elapsed_secs =
                                                        start.elapsed().as_secs_f64();
                                                    ctx_clone.request_repaint();
                                                }
                                            },
                                        );

                                        let found_so_far = state.lock().unwrap().files.len();
                                        if found_so_far == 0 {
                                            let fs_label = fs_type_detected
                                                .as_deref()
                                                .unwrap_or("unknown");
                                            let mut g = state.lock().unwrap();
                                            g.progress.diagnostic_note = Some(format!(
                                                "{} ({} / {}). {}",
                                                tr(
                                                    lang,
                                                    "当前卷文件系统暂不支持目录级快速元数据恢复",
                                                    "Folder-level fast metadata recovery is not supported for this filesystem"
                                                ),
                                                fs_label,
                                                dev_path.display(),
                                                tr(
                                                    lang,
                                                    "请点击「深度扫描所在卷 (全盘 RAW 雕刻)」从底层扇区恢复已删除文件。",
                                                    "Click 'Deep Scan Volume (RAW)' to carve deleted files directly from raw sectors."
                                                )
                                            ));
                                        }
                                    }
                                }
                            }
                            Err(open_err) => {
                                let mut g = state.lock().unwrap();
                                g.progress.needs_elevation = true;
                                g.progress.diagnostic_note = Some(format!(
                                    "{} {} ({}). {}",
                                    tr(
                                        lang,
                                        "无权限打开底层磁盘设备",
                                        "Permission denied opening underlying block device"
                                    ),
                                    dev_path.display(),
                                    open_err,
                                    tr(
                                        lang,
                                        "当前仅扫描了回收站与临时文件；请以 Root 权限运行 (sudo -E rescuedisk) 以恢复 rm 彻底删除的文件。",
                                        "Only Trash & temp files were scanned; run as Root (sudo -E rescuedisk) to recover rm-deleted files."
                                    )
                                ));
                            }
                        }
                    } else {
                        let mut g = state.lock().unwrap();
                        g.progress.diagnostic_note = Some(
                            tr(
                                lang,
                                "无法解析该目录对应的底层块设备（可能位于网络挂载或虚拟文件系统），仅扫描了回收站与临时备份。",
                                "Could not resolve an underlying block device for this folder (may be network/virtual FS); only Trash and temp backups were scanned.",
                            )
                            .to_string(),
                        );
                    }

                    let mut total_walked_bytes = 0u64;
                    for entry in walkdir::WalkDir::new(&dir)
                        .max_depth(4)
                        .follow_links(false)
                        .into_iter()
                        .flatten()
                    {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if entry.file_type().is_file() {
                            if let Ok(m) = entry.metadata() {
                                total_walked_bytes += m.len();
                            }
                        }
                    }

                    if matches!(mode, ScanMode::Deep | ScanMode::Combined)
                        && !stop.load(Ordering::Relaxed)
                    {
                        for entry in walkdir::WalkDir::new(&dir)
                            .follow_links(false)
                            .into_iter()
                            .flatten()
                        {
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                            if entry.file_type().is_file() {
                                let ext = entry
                                    .path()
                                    .extension()
                                    .and_then(|e| e.to_str())
                                    .unwrap_or("")
                                    .to_lowercase();
                                if matches!(ext.as_str(), "img" | "dd" | "raw" | "iso") {
                                    let img_size =
                                        entry.metadata().map(|m| m.len()).unwrap_or(0);
                                    let mut cur_id = {
                                        let g = state.lock().unwrap();
                                        g.files.len() + 100
                                    };
                                    run_block_or_image_scan(
                                        entry.path(),
                                        img_size,
                                        ScanMode::Deep,
                                        lang,
                                        &mut cur_id,
                                        &stop,
                                        &state,
                                        &ctx_clone,
                                        start,
                                    );
                                }
                            }
                        }
                    }

                    let mut g = state.lock().unwrap();
                    g.progress.bytes_scanned = total_walked_bytes;
                    g.progress.total_bytes = total_walked_bytes;
                    g.progress.is_running = false;
                    g.progress.is_finished = true;
                    g.progress.elapsed_secs = start.elapsed().as_secs_f64();
                    g.progress.current_phase = tr(lang, "目录扫描完成", "Directory scan complete").to_string();
                    ctx_clone.request_repaint();
                }
            }
        });
    }

    pub(crate) fn start_partition_search(&mut self, ctx: &egui::Context) {
        let Some(src) = &self.selected_source else {
            return;
        };
        if matches!(src, ScanSource::Directory(_)) {
            self.status_toast = Some(
                tr(
                    self.language,
                    "分区搜索仅支持物理磁盘或磁盘镜像文件。",
                    "Partition search requires a physical disk or disk image.",
                )
                .to_string(),
            );
            return;
        }
        let path = src.path();
        let total = match src {
            ScanSource::Disk(d) => d.size_bytes,
            ScanSource::ImageFile(p) => get_block_device_size(p),
            ScanSource::Directory(_) => 0,
        };

        self.part_stop_flag.store(true, Ordering::Relaxed);
        self.part_stop_flag = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&self.part_stop_flag);
        let state = Arc::clone(&self.part_scan_state);
        let ctx_clone = ctx.clone();

        {
            let mut g = state.lock().unwrap();
            g.is_running = true;
            g.scanned = 0;
            g.total = total;
            g.found.clear();
        }

        std::thread::spawn(move || {
            let res = search_lost_partitions(&path, total, &stop, |scanned, tot, _count| {
                let mut g = state.lock().unwrap();
                g.scanned = scanned;
                g.total = tot;
                ctx_clone.request_repaint();
            });
            let mut g = state.lock().unwrap();
            if let Ok(found) = res {
                g.found = found;
            }
            g.is_running = false;
            g.scanned = g.total;
            ctx_clone.request_repaint();
        });
    }

    pub(crate) fn start_surface_scan(&mut self, ctx: &egui::Context) {
        let Some(src) = &self.selected_source else {
            return;
        };
        if matches!(src, ScanSource::Directory(_)) {
            self.status_toast = Some(
                tr(
                    self.language,
                    "坏道扫描仅支持物理磁盘或磁盘镜像文件。",
                    "Surface scan requires a physical disk or disk image.",
                )
                .to_string(),
            );
            return;
        }
        let path = src.path();
        let total = match src {
            ScanSource::Disk(d) => d.size_bytes,
            ScanSource::ImageFile(p) => get_block_device_size(p),
            ScanSource::Directory(_) => 0,
        };
        let grid_blocks = 240usize;

        self.surface_stop_flag.store(true, Ordering::Relaxed);
        self.surface_stop_flag = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&self.surface_stop_flag);
        let state = Arc::clone(&self.surface_state);
        let ctx_clone = ctx.clone();

        {
            let mut g = state.lock().unwrap();
            g.is_running = true;
            g.is_finished = false;
            g.total_blocks = grid_blocks;
            g.scanned_blocks = 0;
            g.block_size_bytes = (total / grid_blocks as u64).max(512);
            g.blocks = vec![SurfaceBlockHealth::Untested; grid_blocks];
            g.error_sectors.clear();
            g.avg_ms = 0.0;
            g.elapsed_secs = 0.0;
        }

        std::thread::spawn(move || {
            let t0 = Instant::now();
            let mut sum_ms = 0.0f64;
            let mut count = 0usize;
            run_surface_scan(&path, total, grid_blocks, &stop, |idx, health, err, ms| {
                let mut g = state.lock().unwrap();
                if idx < g.blocks.len() {
                    g.blocks[idx] = health;
                }
                count += 1;
                sum_ms += ms;
                g.scanned_blocks = count;
                g.avg_ms = sum_ms / count as f64;
                g.elapsed_secs = t0.elapsed().as_secs_f64();
                if let Some(msg) = err {
                    g.error_sectors.push((idx as u64, msg));
                }
                ctx_clone.request_repaint();
            });
            let mut g = state.lock().unwrap();
            g.is_running = false;
            g.is_finished = true;
            g.elapsed_secs = t0.elapsed().as_secs_f64();
            ctx_clone.request_repaint();
        });
    }

    pub(crate) fn recover_selected_files(&mut self) {
        let Some(dest) = self.dest_dir.clone() else {
            self.status_toast = Some(
                tr(
                    self.language,
                    "请先选择恢复保存目录。",
                    "Please choose a destination folder first.",
                )
                .to_string(),
            );
            return;
        };
        let src_path = self.selected_source.as_ref().map(|s| s.path());
        let g = self.scan_state.lock().unwrap();
        let selected_items: Vec<&RecoveredFile> = g.files.iter().filter(|f| f.selected).collect();
        if selected_items.is_empty() {
            self.status_toast = Some(
                tr(
                    self.language,
                    "未勾选任何要恢复的文件。",
                    "No files selected for recovery.",
                )
                .to_string(),
            );
            return;
        }
        let report = recover_files_with_options(
            &selected_items,
            &dest,
            src_path.as_deref(),
            self.preserve_tree_structure,
        );
        if report.failed.is_empty() {
            self.recovery_banner = Some((
                true,
                format!(
                    "{} {} {} ({})",
                    tr(self.language, "成功恢复", "Recovered"),
                    report.succeeded,
                    tr(self.language, "个文件", "files"),
                    format_bytes(report.total_bytes)
                ),
                Some(dest),
            ));
        } else {
            self.recovery_banner = Some((
                false,
                format!(
                    "{} {}, {} {} ({})",
                    tr(self.language, "已恢复", "Recovered"),
                    report.succeeded,
                    tr(self.language, "失败", "failed"),
                    report.failed.len(),
                    report.failed[0].1
                ),
                Some(dest),
            ));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_block_or_image_scan(
    path: &Path,
    total_bytes: u64,
    mode: ScanMode,
    lang: Language,
    next_id: &mut usize,
    stop: &Arc<AtomicBool>,
    state: &Arc<Mutex<SharedScanState>>,
    ctx: &egui::Context,
    start: Instant,
) {
    if matches!(mode, ScanMode::Quick | ScanMode::Combined) && !stop.load(Ordering::Relaxed) {
        {
            let mut g = state.lock().unwrap();
            g.progress.current_phase = tr(
                lang,
                "正在解析文件系统表 (FAT / exFAT / NTFS $MFT)...",
                "Analyzing filesystem tables (FAT / exFAT / NTFS $MFT)...",
            )
            .to_string();
            g.progress.total_bytes = total_bytes;
        }
        ctx.request_repaint();

        match scan_filesystem_deleted(path, *next_id, stop, |item| {
            let mut g = state.lock().unwrap();
            g.files.push(item);
            g.progress.files_found = g.files.len();
            g.progress.elapsed_secs = start.elapsed().as_secs_f64();
            ctx.request_repaint();
        }) {
            Ok(items) => {
                if let Some(last) = items.last() {
                    *next_id = last.id + 1;
                }
            }
            Err(e) => {
                let mut g = state.lock().unwrap();
                g.progress.error_message = Some(format!(
                    "{} {}: {}.",
                    tr(lang, "无法打开", "Cannot open"),
                    path.display(),
                    e
                ));
                g.progress.is_running = false;
                ctx.request_repaint();
                return;
            }
        }
    }

    if matches!(mode, ScanMode::Deep | ScanMode::Combined) && !stop.load(Ordering::Relaxed) {
        {
            let mut g = state.lock().unwrap();
            g.progress.current_phase = tr(
                lang,
                "正在进行深度扇区文件雕刻 (PhotoRec 引擎)...",
                "Deep carving raw signatures (PhotoRec engine)...",
            )
            .to_string();
            g.progress.total_bytes = total_bytes;
        }
        ctx.request_repaint();

        let cfg = CarveConfig::default();
        let mut last_repaint = Instant::now();
        if let Err(e) = carve_signatures(path, *next_id, &cfg, stop, |scanned, total, new_item| {
            let mut g = state.lock().unwrap();
            g.progress.bytes_scanned = scanned;
            g.progress.total_bytes = total;
            g.progress.elapsed_secs = start.elapsed().as_secs_f64();
            if let Some(item) = new_item {
                g.files.push(item);
                g.progress.files_found = g.files.len();
            }
            if last_repaint.elapsed().as_millis() >= 60 {
                last_repaint = Instant::now();
                ctx.request_repaint();
            }
        }) {
            let mut g = state.lock().unwrap();
            g.progress.error_message = Some(format!(
                "{}: {}",
                tr(lang, "读取扇区错误", "Read error during carving"),
                e
            ));
        }
    }

    let mut g = state.lock().unwrap();
    g.progress.is_running = false;
    g.progress.is_finished = true;
    g.progress.elapsed_secs = start.elapsed().as_secs_f64();
    g.progress.current_phase = if stop.load(Ordering::Relaxed) {
        tr(lang, "用户已停止扫描", "Scan stopped by user").to_string()
    } else {
        tr(lang, "扫描完成", "Scan complete").to_string()
    };
    ctx.request_repaint();
}
