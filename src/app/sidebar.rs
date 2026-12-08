use super::{MethodFilter, RescueDiskApp, WorkspaceTab};
use crate::i18n::tr;
use crate::model::{format_bytes, FileCategory, ScanSource};
use crate::platform::read_user_clipboard;
use crate::theme::Palette;
use crate::ui::category_label;
use eframe::egui::{self, Color32, RichText, Rounding, ScrollArea, Stroke, Vec2};
use std::path::PathBuf;

impl RescueDiskApp {
    pub(crate) fn render_left_tree(
        &mut self,
        ui: &mut egui::Ui,
        _ctx: &egui::Context,
        pal: &Palette,
    ) {
        let lang = self.language;
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.label(
                RichText::new(tr(lang, "磁盘与分区", "DISKS & PARTITIONS"))
                    .size(11.0)
                    .strong()
                    .color(pal.text_muted),
            );
            ui.add_space(4.0);

            let disks_snapshot = self.disks.clone();
            for disk in &disks_snapshot {
                let is_selected = matches!(
                    &self.selected_source,
                    Some(ScanSource::Disk(d)) if d.id == disk.id
                );
                let tag = if disk.is_external { "USB" } else { &disk.protocol };
                let label = format!(
                    "{} ({}, {})",
                    disk.name,
                    format_bytes(disk.size_bytes),
                    tag
                );
                if sidebar_row(ui, is_selected, &label, pal).clicked() {
                    self.select_source(ScanSource::Disk(disk.clone()));
                }

                if is_selected {
                    if let Some(layout) = &self.disk_layout {
                        let mut clicked_part = None;
                        ui.indent(format!("parts_{}", disk.id), |ui| {
                            for (pidx, p) in layout.partitions.iter().enumerate() {
                                let psel = self.selected_partition_idx == Some(pidx);
                                let ptext = format!(
                                    "{} [{}] ({})",
                                    p.label,
                                    p.fs_type,
                                    format_bytes(p.size_bytes)
                                );
                                if sidebar_row(ui, psel, &ptext, pal).clicked() {
                                    clicked_part = Some((pidx, p.start_sector));
                                }
                            }
                        });
                        if let Some((pidx, sec)) = clicked_part {
                            self.selected_partition_idx = Some(pidx);
                            if self.active_tab == WorkspaceTab::HexEditor {
                                self.load_hex_sector(sec);
                            }
                        }
                    }
                }
            }

            if !self.opened_images.is_empty() {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(tr(lang, "虚拟 / 磁盘镜像", "VIRTUAL / DISK IMAGES"))
                        .size(11.0)
                        .strong()
                        .color(pal.text_muted),
                );
                ui.add_space(4.0);
                let imgs = self.opened_images.clone();
                for img in &imgs {
                    let is_selected = matches!(
                        &self.selected_source,
                        Some(ScanSource::ImageFile(p)) if p == img
                    );
                    let name = img
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| img.display().to_string());
                    if sidebar_row(ui, is_selected, &format!("[IMG] {}", name), pal).clicked() {
                        self.select_source(ScanSource::ImageFile(img.clone()));
                    }
                    if is_selected {
                        if let Some(layout) = &self.disk_layout {
                            let mut clicked_part = None;
                            ui.indent(format!("img_parts_{}", name), |ui| {
                                for (pidx, p) in layout.partitions.iter().enumerate() {
                                    let psel = self.selected_partition_idx == Some(pidx);
                                    let ptext = format!(
                                        "{} [{}] ({})",
                                        p.label,
                                        p.fs_type,
                                        format_bytes(p.size_bytes)
                                    );
                                    if sidebar_row(ui, psel, &ptext, pal).clicked() {
                                        clicked_part = Some((pidx, p.start_sector));
                                    }
                                }
                            });
                            if let Some((pidx, sec)) = clicked_part {
                                self.selected_partition_idx = Some(pidx);
                                if self.active_tab == WorkspaceTab::HexEditor {
                                    self.load_hex_sector(sec);
                                }
                            }
                        }
                    }
                }
            }

            if !self.opened_dirs.is_empty() {
                ui.add_space(8.0);
                ui.label(
                    RichText::new(tr(lang, "已打开的目录", "OPENED FOLDERS"))
                        .size(11.0)
                        .strong()
                        .color(pal.text_muted),
                );
                let dirs_snap = self.opened_dirs.clone();
                for d in &dirs_snap {
                    let is_selected = matches!(
                        &self.selected_source,
                        Some(ScanSource::Directory(p)) if p == d
                    );
                    if sidebar_row(ui, is_selected, &format!("[DIR] {}", d.display()), pal)
                        .clicked()
                    {
                        self.select_source(ScanSource::Directory(d.clone()));
                    }
                }
            }

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr(lang, "快速打开路径", "QUICK OPEN PATH"))
                    .size(10.5)
                    .strong()
                    .color(pal.text_muted),
            );
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.manual_path_input)
                        .desired_width(135.0)
                        .hint_text("/path/to/disk.img"),
                );
                if ui.small_button(tr(lang, "粘贴", "Paste")).clicked() {
                    if let Some(clip) = read_user_clipboard() {
                        self.manual_path_input = clip.trim().to_string();
                    }
                }
                if ui.small_button(tr(lang, "打开", "Go")).clicked() {
                    let p = PathBuf::from(self.manual_path_input.trim());
                    if p.is_dir() {
                        if !self.opened_dirs.contains(&p) {
                            self.opened_dirs.push(p.clone());
                        }
                        self.select_source(ScanSource::Directory(p));
                    } else if p.exists() {
                        if !self.opened_images.contains(&p) {
                            self.opened_images.push(p.clone());
                        }
                        self.select_source(ScanSource::ImageFile(p));
                    } else {
                        self.status_toast = Some(format!(
                            "{}: {}",
                            tr(lang, "路径不存在", "Path does not exist"),
                            p.display()
                        ));
                    }
                }
            });

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);

            ui.label(
                RichText::new(tr(lang, "文件类型与恢复树", "FILE TYPES & RECOVERY TREE"))
                    .size(11.0)
                    .strong()
                    .color(pal.text_muted),
            );
            ui.add_space(4.0);

            let counts = {
                let g = self.scan_state.lock().unwrap();
                let mut map = [0usize; 7];
                for f in &g.files {
                    map[0] += 1;
                    let idx = match f.category {
                        FileCategory::Image => 1,
                        FileCategory::Text => 2,
                        FileCategory::Document => 3,
                        FileCategory::Archive => 4,
                        FileCategory::AudioVideo => 5,
                        _ => 6,
                    };
                    map[idx] += 1;
                }
                map
            };

            for (cat, count) in [
                (FileCategory::All, counts[0]),
                (FileCategory::Image, counts[1]),
                (FileCategory::Text, counts[2]),
                (FileCategory::Document, counts[3]),
                (FileCategory::Archive, counts[4]),
                (FileCategory::AudioVideo, counts[5]),
                (FileCategory::Other, counts[6]),
            ] {
                if sidebar_row(
                    ui,
                    self.category_filter == cat,
                    &format!("{}  ({})", category_label(cat, lang), count),
                    pal,
                )
                .clicked()
                {
                    self.category_filter = cat;
                    self.active_tab = WorkspaceTab::Browse;
                }
            }

            ui.add_space(10.0);
            ui.label(
                RichText::new(tr(lang, "恢复来源", "RECOVERY METHOD"))
                    .size(11.0)
                    .strong()
                    .color(pal.text_muted),
            );
            ui.add_space(4.0);
            for (mf, label) in [
                (MethodFilter::All, tr(lang, "全部来源", "All Methods")),
                (
                    MethodFilter::DeletedFs,
                    tr(
                        lang,
                        "文件系统已删除 (FAT/NTFS/ext)",
                        "Deleted (FAT / NTFS / ext)",
                    ),
                ),
                (
                    MethodFilter::Carved,
                    tr(lang, "额外发现 (原始扇区雕刻)", "Extra Found (Raw Carved)"),
                ),
                (
                    MethodFilter::TrashOrTemp,
                    tr(lang, "废纸篓 / 临时备份", "Trash / Temp"),
                ),
            ] {
                if sidebar_row(ui, self.method_filter == mf, label, pal).clicked() {
                    self.method_filter = mf;
                    self.active_tab = WorkspaceTab::Browse;
                }
            }
        });
    }
}

fn sidebar_row(
    ui: &mut egui::Ui,
    selected: bool,
    text: &str,
    pal: &Palette,
) -> egui::Response {
    let text_col = if selected {
        Color32::WHITE
    } else {
        pal.text_primary
    };
    let fill_col = if selected {
        pal.primary
    } else {
        Color32::TRANSPARENT
    };
    let btn = egui::Button::new(RichText::new(text).size(12.0).color(text_col))
        .fill(fill_col)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(4.0))
        .min_size(Vec2::new(ui.available_width(), 24.0));
    ui.add(btn)
}
