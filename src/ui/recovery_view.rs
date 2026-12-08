use super::partition_status_label;
use super::partition_view::fs_partition_color;
use crate::i18n::{tr, Language};
use crate::model::{format_bytes, ScanMode, ScanProgress};
use crate::partition::PartitionEntry;
use crate::theme::Palette;
use eframe::egui::{self, Color32, Frame, RichText, Rounding, ScrollArea, Stroke, Vec2};

pub fn render_file_recovery_panel(
    ui: &mut egui::Ui,
    scan_mode: &mut ScanMode,
    progress: &ScanProgress,
    source_name: Option<&str>,
    lang: Language,
    pal: &Palette,
) -> (bool, bool) {
    let mut start_clicked = false;
    let mut stop_clicked = false;

    Frame::none()
        .fill(pal.bg_card)
        .rounding(Rounding::same(12.0))
        .stroke(Stroke::new(1.0_f32, pal.glass_highlight))
        .inner_margin(egui::Margin::same(18.0))
        .show(ui, |ui| {
            ui.label(
                RichText::new(tr(
                    lang,
                    "恢复丢失的文件 (DiskGenius 模式)",
                    "Recover Files (DiskGenius Mode)",
                ))
                .size(16.0)
                .strong()
                .color(pal.text_primary),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{}: {}",
                    tr(lang, "当前目标", "Target"),
                    source_name.unwrap_or(tr(
                        lang,
                        "未选择磁盘、分区、镜像或文件夹",
                        "No disk, partition, image, or folder selected"
                    ))
                ))
                .size(12.5)
                .color(pal.text_muted),
            );
            ui.add_space(12.0);

            ui.label(
                RichText::new(tr(lang, "恢复选项", "Recovery Options"))
                    .size(12.5)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.add_space(6.0);

            ui.radio_value(
                scan_mode,
                ScanMode::Quick,
                tr(
                    lang,
                    "仅恢复已删除文件（快速文件系统扫描：FAT32 / exFAT / NTFS $MFT / 回收站）",
                    "Recover Deleted Files Only (Fast FS Metadata: FAT32 / exFAT / NTFS $MFT / Trash)",
                ),
            );
            ui.radio_value(
                scan_mode,
                ScanMode::Combined,
                tr(
                    lang,
                    "完整恢复（推荐：文件系统扫描 + 深度原始特征雕刻）",
                    "Complete Recovery (Recommended: File System + Deep Raw Signature Carving)",
                ),
            );
            ui.radio_value(
                scan_mode,
                ScanMode::Deep,
                tr(
                    lang,
                    "按已知文件类型深度扫描（原始扇区雕刻：PNG, JPG, PDF, ZIP, MP4, TXT 等）",
                    "Search For Known File Types (Raw Sector Carving: PNG, JPG, PDF, ZIP, MP4, TXT, etc.)",
                ),
            );

            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if progress.is_running {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr(lang, "停止扫描", "Stop Scan"))
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(pal.danger)
                            .min_size(Vec2::new(120.0, 32.0)),
                        )
                        .clicked()
                    {
                        stop_clicked = true;
                    }
                } else {
                    let can_start = source_name.is_some();
                    if ui
                        .add_enabled(
                            can_start,
                            egui::Button::new(
                                RichText::new(tr(lang, "开始扫描恢复", "Start File Recovery"))
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(if can_start {
                                pal.primary
                            } else {
                                pal.bg_card_hover
                            })
                            .min_size(Vec2::new(160.0, 32.0)),
                        )
                        .clicked()
                    {
                        start_clicked = true;
                    }
                }
            });

            if progress.is_running || progress.is_finished {
                ui.add_space(14.0);
                let frac = if progress.total_bytes > 0 {
                    (progress.bytes_scanned as f32 / progress.total_bytes as f32).clamp(0.0, 1.0)
                } else if progress.is_finished {
                    1.0
                } else {
                    0.0
                };
                ui.add(
                    egui::ProgressBar::new(frac)
                        .show_percentage()
                        .animate(progress.is_running),
                );
                ui.add_space(6.0);
                let speed = if progress.elapsed_secs > 0.1 {
                    (progress.bytes_scanned as f64 / (1024.0 * 1024.0)) / progress.elapsed_secs
                } else {
                    0.0
                };
                ui.label(
                    RichText::new(format!(
                        "{}: {}  |  {}: {}  |  {}: {} / {}  |  {}: {:.1} MB/s  |  {:.1}s",
                        tr(lang, "阶段", "Phase"),
                        progress.current_phase,
                        tr(lang, "已发现", "Found"),
                        progress.files_found,
                        tr(lang, "已扫描", "Scanned"),
                        format_bytes(progress.bytes_scanned),
                        format_bytes(progress.total_bytes),
                        tr(lang, "速度", "Speed"),
                        speed,
                        progress.elapsed_secs
                    ))
                    .size(12.0)
                    .color(pal.text_muted),
                );
            }
        });

    (start_clicked, stop_clicked)
}

#[allow(clippy::too_many_arguments)]
pub fn render_partition_recovery_panel(
    ui: &mut egui::Ui,
    is_running: bool,
    scanned: u64,
    total: u64,
    found_parts: &[PartitionEntry],
    has_source: bool,
    lang: Language,
    pal: &Palette,
) -> (bool, bool, Option<u64>) {
    let mut start_clicked = false;
    let mut stop_clicked = false;
    let mut jump_sector = None;

    Frame::none()
        .fill(pal.bg_card)
        .rounding(Rounding::same(12.0))
        .stroke(Stroke::new(1.0_f32, pal.glass_highlight))
        .inner_margin(egui::Margin::same(18.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "搜索已丢失分区 (分区恢复)",
                        "Search Lost Partitions (Partition Recovery)",
                    ))
                    .size(16.0)
                    .strong()
                    .color(pal.text_primary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if is_running {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, "停止", "Stop"))
                                        .strong()
                                        .color(Color32::WHITE),
                                )
                                .fill(pal.danger),
                            )
                            .clicked()
                        {
                            stop_clicked = true;
                        }
                    } else if ui
                        .add_enabled(
                            has_source,
                            egui::Button::new(
                                RichText::new(tr(lang, "开始搜索分区", "Start Partition Search"))
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(if has_source {
                                pal.primary
                            } else {
                                pal.bg_card_hover
                            }),
                        )
                        .clicked()
                    {
                        start_clicked = true;
                    }
                });
            });

            ui.add_space(6.0);
            ui.label(
                RichText::new(tr(
                    lang,
                    "逐扇区扫描丢失的 NTFS、FAT32、FAT16、exFAT、APFS 与 HFS+ 分区引导扇区。",
                    "Scans sector-by-sector for lost NTFS, FAT32, FAT16, exFAT, APFS, and HFS+ boot sectors.",
                ))
                .size(12.0)
                .color(pal.text_muted),
            );

            if is_running || total > 0 {
                ui.add_space(8.0);
                let frac = if total > 0 {
                    (scanned as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                ui.add(
                    egui::ProgressBar::new(frac)
                        .show_percentage()
                        .animate(is_running),
                );
            }

            ui.add_space(12.0);
            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                if found_parts.is_empty() {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "暂未发现丢失分区，点击右上角“开始搜索分区”进行扫描。",
                            "No lost partitions discovered yet. Click 'Start Partition Search' to scan.",
                        ))
                        .size(12.0)
                        .color(pal.text_muted),
                    );
                } else {
                    egui::Grid::new("lost_parts_grid")
                        .num_columns(7)
                        .spacing([14.0, 6.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for h in [
                                "#",
                                tr(lang, "文件系统", "File System"),
                                tr(lang, "起始扇区", "Start Sector"),
                                tr(lang, "总扇区数", "Total Sectors"),
                                tr(lang, "容量", "Capacity"),
                                tr(lang, "状态", "Status"),
                                tr(lang, "操作", "Action"),
                            ] {
                                ui.label(
                                    RichText::new(h).size(11.5).strong().color(pal.text_muted),
                                );
                            }
                            ui.end_row();

                            for p in found_parts {
                                ui.label(RichText::new(p.index.to_string()).size(12.0));
                                ui.label(
                                    RichText::new(&p.fs_type)
                                        .strong()
                                        .size(12.0)
                                        .color(fs_partition_color(&p.fs_type, p.status, pal)),
                                );
                                ui.label(
                                    RichText::new(p.start_sector.to_string())
                                        .monospace()
                                        .size(11.5),
                                );
                                ui.label(
                                    RichText::new(p.total_sectors.to_string())
                                        .monospace()
                                        .size(11.5),
                                );
                                ui.label(RichText::new(format_bytes(p.size_bytes)).size(12.0));
                                ui.label(
                                    RichText::new(partition_status_label(p.status, lang))
                                        .size(11.5)
                                        .color(pal.warning),
                                );
                                if ui
                                    .small_button(tr(lang, "十六进制查看", "Inspect in Hex"))
                                    .clicked()
                                {
                                    jump_sector = Some(p.start_sector);
                                }
                                ui.end_row();
                            }
                        });
                }
            });
        });

    (start_clicked, stop_clicked, jump_sector)
}
