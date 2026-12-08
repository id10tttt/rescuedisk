use super::partition_status_label;
use crate::i18n::{tr, Language};
use crate::model::format_bytes;
use crate::partition::{DiskLayout, PartitionStatus, PartitionStyle};
use crate::theme::Palette;
use eframe::egui::{self, Color32, Frame, RichText, Rounding, Stroke, Vec2};

pub fn fs_partition_color(fs: &str, status: PartitionStatus, pal: &Palette) -> Color32 {
    if status == PartitionStatus::Unallocated {
        return Color32::from_rgb(82, 92, 110);
    }
    if status == PartitionStatus::Lost {
        return pal.warning;
    }
    let lower = fs.to_lowercase();
    if lower.contains("ntfs") {
        Color32::from_rgb(46, 118, 229)
    } else if lower.contains("fat32") || lower.contains("fat16") || lower.contains("fat") {
        Color32::from_rgb(16, 163, 114)
    } else if lower.contains("exfat") {
        Color32::from_rgb(14, 152, 212)
    } else if lower.contains("apfs") || lower.contains("hfs") {
        Color32::from_rgb(130, 92, 232)
    } else if lower.contains("ext") || lower.contains("linux") {
        Color32::from_rgb(225, 148, 24)
    } else {
        pal.primary
    }
}

fn style_label(style: PartitionStyle, lang: Language) -> &'static str {
    match style {
        PartitionStyle::Mbr => tr(lang, "MBR (主引导记录)", "MBR (Master Boot Record)"),
        PartitionStyle::Gpt => tr(lang, "GPT (GUID 分区表)", "GPT (GUID Partition Table)"),
        PartitionStyle::Superfloppy => tr(lang, "单卷 / 超级软盘 (无分区表)", "Volume / Superfloppy"),
        PartitionStyle::Unknown => tr(lang, "未识别 / 原始磁盘", "Unrecognized / Raw"),
    }
}

pub fn render_partition_map_bar(
    ui: &mut egui::Ui,
    layout: &DiskLayout,
    selected_part_idx: Option<usize>,
    source_title: &str,
    lang: Language,
    pal: &Palette,
) -> Option<usize> {
    let mut clicked_idx = None;

    Frame::none()
        .fill(pal.bg_card)
        .rounding(Rounding::same(12.0))
        .stroke(Stroke::new(1.0_f32, pal.glass_highlight))
        .inner_margin(egui::Margin::symmetric(14.0, 10.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(source_title)
                        .size(12.5)
                        .strong()
                        .color(pal.text_primary),
                );
                ui.label(
                    RichText::new(format!(
                        "•  {}  •  {}  •  {} {} ({} B/{})",
                        style_label(layout.style, lang),
                        format_bytes(layout.total_bytes),
                        layout.total_sectors,
                        tr(lang, "扇区", "sectors"),
                        layout.sector_size,
                        tr(lang, "扇区", "sector")
                    ))
                    .size(11.5)
                    .color(pal.text_muted),
                );
            });

            ui.add_space(6.0);

            let avail_w = ui.available_width().max(200.0);
            let bar_h = 46.0;
            let total_secs = layout.total_sectors.max(1) as f32;

            if layout.partitions.is_empty() {
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(avail_w, bar_h), egui::Sense::hover());
                ui.painter().rect_filled(rect, Rounding::same(3.0), pal.bg_canvas);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    tr(
                        lang,
                        "未检测到分区表（当前为目录或无权限访问原始设备）",
                        "No partition map detected (Directory or unreadable device)",
                    ),
                    egui::FontId::proportional(12.0),
                    pal.text_muted,
                );
                return;
            }

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let count = layout.partitions.len();
                let usable_w = (avail_w - (count.saturating_sub(1) as f32) * 2.0).max(60.0);

                let mut widths: Vec<f32> = layout
                    .partitions
                    .iter()
                    .map(|p| ((p.total_sectors as f32 / total_secs) * usable_w).max(64.0))
                    .collect();
                let sum_w: f32 = widths.iter().sum();
                if sum_w > usable_w && sum_w > 0.0 {
                    let scale = usable_w / sum_w;
                    for w in &mut widths {
                        *w = (*w * scale).max(28.0);
                    }
                }

                for (i, part) in layout.partitions.iter().enumerate() {
                    let w = widths[i];
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(w, bar_h), egui::Sense::click());
                    let is_sel = selected_part_idx == Some(i);
                    let base_col = fs_partition_color(&part.fs_type, part.status, pal);
                    let fill_col = if resp.hovered() {
                        base_col.gamma_multiply(1.12)
                    } else {
                        base_col.gamma_multiply(0.92)
                    };

                    ui.painter().rect_filled(rect, Rounding::same(3.0), fill_col);
                    let stroke = if is_sel {
                        Stroke::new(2.0_f32, Color32::WHITE)
                    } else {
                        Stroke::new(1.0_f32, pal.border)
                    };
                    ui.painter().rect_stroke(rect, Rounding::same(3.0), stroke);

                    if w >= 52.0 {
                        let title = format!("{} ({})", part.label, part.fs_type);
                        let cap = format_bytes(part.size_bytes);
                        ui.painter().text(
                            rect.center_top() + Vec2::new(0.0, 14.0),
                            egui::Align2::CENTER_CENTER,
                            truncate_label(&title, (w / 7.5) as usize),
                            egui::FontId::proportional(11.0),
                            Color32::WHITE,
                        );
                        ui.painter().text(
                            rect.center_top() + Vec2::new(0.0, 31.0),
                            egui::Align2::CENTER_CENTER,
                            cap,
                            egui::FontId::proportional(10.5),
                            Color32::from_white_alpha(230),
                        );
                    }

                    let resp = resp.on_hover_text(format!(
                        "{}\n{}: {}\n{}: {}\n{}: {}  |  {}: {}\n{}: {}",
                        part.label,
                        tr(lang, "文件系统", "File System"),
                        part.fs_type,
                        tr(lang, "容量", "Capacity"),
                        format_bytes(part.size_bytes),
                        tr(lang, "起始扇区", "Start Sector"),
                        part.start_sector,
                        tr(lang, "总扇区数", "Total Sectors"),
                        part.total_sectors,
                        tr(lang, "状态", "Status"),
                        partition_status_label(part.status, lang)
                    ));
                    if resp.clicked() {
                        clicked_idx = Some(i);
                    }
                }
            });
        });

    clicked_idx
}

pub fn render_partition_table(
    ui: &mut egui::Ui,
    layout: &DiskLayout,
    selected_part_idx: Option<usize>,
    lang: Language,
    pal: &Palette,
) -> Option<(usize, bool)> {
    let mut action = None;
    Frame::none()
        .fill(pal.bg_card)
        .rounding(Rounding::same(12.0))
        .stroke(Stroke::new(1.0_f32, pal.glass_highlight))
        .inner_margin(egui::Margin::same(14.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(lang, "分区表详情", "Partition Table"))
                        .size(13.0)
                        .strong()
                        .color(pal.text_primary),
                );
                ui.label(
                    RichText::new(format!(
                        "({} {})",
                        layout.partitions.len(),
                        tr(lang, "项", "entries")
                    ))
                    .size(11.5)
                    .color(pal.text_muted),
                );
            });
            ui.add_space(6.0);

            egui::Grid::new("dg_partition_grid")
                .num_columns(7)
                .spacing([16.0, 5.0])
                .striped(true)
                .show(ui, |ui| {
                    for h in [
                        tr(lang, "序号", "No."),
                        tr(lang, "卷标 / 名称", "Label / Volume"),
                        tr(lang, "文件系统", "File System"),
                        tr(lang, "容量", "Capacity"),
                        tr(lang, "起始扇区", "Start Sector"),
                        tr(lang, "总扇区数", "Total Sectors"),
                        tr(lang, "状态", "Status"),
                    ] {
                        ui.label(RichText::new(h).size(11.5).strong().color(pal.text_muted));
                    }
                    ui.end_row();

                    for (idx, p) in layout.partitions.iter().enumerate() {
                        let is_sel = selected_part_idx == Some(idx);
                        let idx_str = if p.index == 0 {
                            "-".to_string()
                        } else {
                            p.index.to_string()
                        };
                        let r = ui.selectable_label(is_sel, idx_str);
                        if r.clicked() {
                            action = Some((idx, false));
                        }
                        if r.double_clicked() {
                            action = Some((idx, true));
                        }
                        ui.label(RichText::new(&p.label).size(12.0).color(pal.text_primary));
                        ui.label(
                            RichText::new(&p.fs_type)
                                .size(12.0)
                                .color(fs_partition_color(&p.fs_type, p.status, pal)),
                        );
                        ui.label(
                            RichText::new(format_bytes(p.size_bytes))
                                .size(12.0)
                                .color(pal.text_primary),
                        );
                        ui.label(
                            RichText::new(p.start_sector.to_string())
                                .monospace()
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                        ui.label(
                            RichText::new(p.total_sectors.to_string())
                                .monospace()
                                .size(11.5)
                                .color(pal.text_muted),
                        );
                        let status_str = if p.is_active {
                            tr(lang, "活动 / 引导", "Active / Boot")
                        } else {
                            partition_status_label(p.status, lang)
                        };
                        ui.label(RichText::new(status_str).size(11.5).color(pal.text_muted));
                        ui.end_row();
                    }
                });
        });
    action
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    if max_chars <= 3 || s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}
