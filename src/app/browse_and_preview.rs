use super::{CachedPreview, MethodFilter, PreviewTab, RescueDiskApp, WorkspaceTab};
use crate::disk::resolve_volume_for_path;
use crate::i18n::tr;
use crate::model::{
    format_bytes, FileCategory, Integrity, RecoveredFile, RecoveryMethod, ScanSource,
};
use crate::recovery::{read_preview_bytes, repair_jpeg_bytes};
use crate::theme::Palette;
use crate::ui::partition_view::{render_partition_map_bar, render_partition_table};
use crate::ui::recovery_view::{render_file_recovery_panel, render_partition_recovery_panel};
use crate::ui::tools_view::{render_hex_editor_panel, render_surface_scan_panel};
use crate::ui::{
    category_color, category_label, detail_row, integrity_label, method_label, pill_badge,
};
use eframe::egui::{
    self, Align, Color32, ColorImage, Frame, Layout, RichText, Rounding, ScrollArea, Stroke,
    TextureOptions, Vec2,
};
use std::sync::atomic::Ordering;

impl RescueDiskApp {
    pub(crate) fn render_center_workbench(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pal: &Palette,
    ) {
        let lang = self.language;

        if let Some(toast) = self.status_toast.clone() {
            Frame::none()
                .fill(pal.bg_card)
                .rounding(Rounding::same(10.0))
                .stroke(Stroke::new(1.0_f32, pal.primary))
                .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(toast).size(12.5).color(pal.text_primary));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button(tr(lang, "关闭", "Dismiss")).clicked() {
                                self.status_toast = None;
                            }
                        });
                    });
                });
            ui.add_space(8.0);
        }

        let mut switch_to_volume_scan: Option<std::path::PathBuf> = None;
        match &self.selected_source {
            Some(ScanSource::Directory(dir)) => {
                let vol_resolved = resolve_volume_for_path(dir);
                let vol_info = vol_resolved
                    .as_ref()
                    .map(|(dev, mnt)| format!("{} ({})", dev, mnt.display()))
                    .unwrap_or_else(|| tr(lang, "本地文件系统", "Local Filesystem").to_string());
                Frame::none()
                    .fill(pal.bg_card)
                    .rounding(Rounding::same(12.0))
                    .stroke(Stroke::new(1.0_f32, pal.glass_highlight))
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            pill_badge(
                                ui,
                                tr(lang, "目录扫描模式", "Folder Mode"),
                                pal.primary,
                                Color32::WHITE,
                            );
                            ui.label(
                                RichText::new(dir.display().to_string())
                                    .size(13.0)
                                    .strong()
                                    .color(pal.text_primary),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "•  {}: {}",
                                    tr(lang, "所在卷", "Volume"),
                                    vol_info
                                ))
                                .size(12.0)
                                .color(pal.text_muted),
                            );
                            if let Some((dev_str, _)) = &vol_resolved {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .small_button(tr(
                                            lang,
                                            "深度扫描所在卷 (全盘雕刻)",
                                            "Deep Scan Volume (RAW)",
                                        ))
                                        .clicked()
                                    {
                                        switch_to_volume_scan = Some(std::path::PathBuf::from(dev_str));
                                    }
                                });
                            }
                        });
                    });
                ui.add_space(8.0);
            }
            _ => {
                let source_title = self
                    .selected_source
                    .as_ref()
                    .map(|s| s.display_name())
                    .unwrap_or_else(|| tr(lang, "未选择磁盘", "No Disk Selected").to_string());
                if let Some(layout) = &self.disk_layout {
                    if let Some(clicked_idx) = render_partition_map_bar(
                        ui,
                        layout,
                        self.selected_partition_idx,
                        &source_title,
                        lang,
                        pal,
                    ) {
                        self.selected_partition_idx = Some(clicked_idx);
                        if self.active_tab == WorkspaceTab::HexEditor {
                            let sec = layout.partitions[clicked_idx].start_sector;
                            self.load_hex_sector(sec);
                        }
                    }
                    ui.add_space(8.0);
                }
            }
        }

        if let Some(dev_path) = switch_to_volume_scan {
            self.selected_source = Some(ScanSource::ImageFile(dev_path));
            self.scan_mode = crate::model::ScanMode::Deep;
            self.start_scan(ctx);
            return;
        }

        match self.active_tab {
            WorkspaceTab::Browse => self.render_browse_tab(ui, ctx, pal),
            WorkspaceTab::FileRecovery => {
                let progress = {
                    let g = self.scan_state.lock().unwrap();
                    g.progress.clone()
                };
                let src_name = self.selected_source.as_ref().map(|s| s.display_name());
                let (start_clicked, stop_clicked) = render_file_recovery_panel(
                    ui,
                    &mut self.scan_mode,
                    &progress,
                    src_name.as_deref(),
                    lang,
                    pal,
                );
                if start_clicked {
                    self.start_scan(ctx);
                }
                if stop_clicked {
                    self.stop_flag.store(true, Ordering::Relaxed);
                }
            }
            WorkspaceTab::PartitionRecovery => {
                let (is_running, scanned, total, found) = {
                    let g = self.part_scan_state.lock().unwrap();
                    (g.is_running, g.scanned, g.total, g.found.clone())
                };
                let has_src = self
                    .selected_source
                    .as_ref()
                    .map(|s| !matches!(s, ScanSource::Directory(_)))
                    .unwrap_or(false);
                let (start_clicked, stop_clicked, jump_sec) = render_partition_recovery_panel(
                    ui, is_running, scanned, total, &found, has_src, lang, pal,
                );
                if start_clicked {
                    self.start_partition_search(ctx);
                }
                if stop_clicked {
                    self.part_stop_flag.store(true, Ordering::Relaxed);
                }
                if let Some(sec) = jump_sec {
                    self.active_tab = WorkspaceTab::HexEditor;
                    self.load_hex_sector(sec);
                }
            }
            WorkspaceTab::HexEditor => {
                let total_secs = self
                    .disk_layout
                    .as_ref()
                    .map(|l| l.total_sectors)
                    .unwrap_or(0);
                if let Some(new_sec) = render_hex_editor_panel(
                    ui,
                    &mut self.hex_sector_input,
                    &mut self.hex_current_sector,
                    &self.hex_sector_bytes,
                    self.hex_error.as_deref(),
                    total_secs,
                    lang,
                    pal,
                ) {
                    self.load_hex_sector(new_sec);
                }
            }
            WorkspaceTab::SurfaceScan => {
                let surf = {
                    let g = self.surface_state.lock().unwrap();
                    g.clone()
                };
                let has_src = self
                    .selected_source
                    .as_ref()
                    .map(|s| !matches!(s, ScanSource::Directory(_)))
                    .unwrap_or(false);
                let (start_clicked, stop_clicked) =
                    render_surface_scan_panel(ui, &surf, has_src, lang, pal);
                if start_clicked {
                    self.start_surface_scan(ctx);
                }
                if stop_clicked {
                    self.surface_stop_flag.store(true, Ordering::Relaxed);
                }
            }
        }
    }

    fn render_browse_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, pal: &Palette) {
        let lang = self.language;
        let (progress, files_snapshot) = {
            let g = self.scan_state.lock().unwrap();
            (g.progress.clone(), g.files.clone())
        };

        if files_snapshot.is_empty() && !progress.is_running {
            if let Some(layout) = &self.disk_layout {
                if !layout.partitions.is_empty() {
                    if let Some((idx, dbl)) =
                        render_partition_table(ui, layout, self.selected_partition_idx, lang, pal)
                    {
                        self.selected_partition_idx = Some(idx);
                        if dbl {
                            self.start_scan(ctx);
                            return;
                        }
                    }
                    ui.add_space(10.0);
                }
            }
        }

        Frame::none()
            .fill(pal.bg_card)
            .rounding(Rounding::same(12.0))
            .stroke(Stroke::new(1.0_f32, pal.glass_highlight))
            .inner_margin(egui::Margin::symmetric(12.0, 10.0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if progress.is_running {
                        ui.spinner();
                        ui.label(
                            RichText::new(&progress.current_phase)
                                .strong()
                                .color(pal.text_primary),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr(lang, "停止扫描", "Stop Scan"))
                                            .color(Color32::WHITE),
                                    )
                                    .fill(pal.danger),
                                )
                                .clicked()
                            {
                                self.stop_flag.store(true, Ordering::Relaxed);
                            }
                        });
                    } else {
                        let has_src = self.selected_source.is_some();
                        if ui
                            .add_enabled(
                                has_src,
                                egui::Button::new(
                                    RichText::new(if files_snapshot.is_empty() {
                                        tr(lang, "开始扫描恢复文件", "Start File Recovery Scan")
                                    } else {
                                        tr(lang, "重新扫描", "Rescan Source")
                                    })
                                    .strong()
                                    .color(Color32::WHITE),
                                )
                                .fill(if has_src {
                                    pal.primary
                                } else {
                                    pal.bg_card_hover
                                }),
                            )
                            .clicked()
                        {
                            self.start_scan(ctx);
                        }

                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(tr(lang, "搜索筛选:", "Filter:"))
                                .size(12.0)
                                .color(pal.text_muted),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut self.search_query)
                                .desired_width(190.0)
                                .hint_text(tr(
                                    lang,
                                    "文件名、扩展名、路径...",
                                    "Name, extension, path...",
                                )),
                        );

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button(tr(lang, "全不选", "None")).clicked() {
                                let mut g = self.scan_state.lock().unwrap();
                                for f in &mut g.files {
                                    f.selected = false;
                                }
                            }
                            if ui.small_button(tr(lang, "全选", "Select All")).clicked() {
                                let visible = self.filtered_indices(&files_snapshot);
                                let mut g = self.scan_state.lock().unwrap();
                                for idx in visible {
                                    g.files[idx].selected = true;
                                }
                            }
                            ui.checkbox(
                                &mut self.preserve_tree_structure,
                                tr(lang, "保持目录结构", "Preserve Tree"),
                            );
                            let tree_btn_text = if self.show_dir_tree {
                                tr(lang, "隐藏目录树", "Hide Tree")
                            } else {
                                tr(lang, "显示目录树", "Show Tree")
                            };
                            if ui.small_button(tree_btn_text).clicked() {
                                self.show_dir_tree = !self.show_dir_tree;
                            }
                        });
                    }
                });

                if progress.is_running || progress.is_finished {
                    ui.add_space(4.0);
                    let frac = if progress.total_bytes > 0 {
                        (progress.bytes_scanned as f32 / progress.total_bytes as f32)
                            .clamp(0.0, 1.0)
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
                    ui.label(
                        RichText::new(format!(
                            "{} {} {}  •  {} / {}  •  {:.1}s",
                            tr(lang, "已发现", "Found"),
                            progress.files_found,
                            tr(lang, "个文件", "files"),
                            format_bytes(progress.bytes_scanned),
                            format_bytes(progress.total_bytes),
                            progress.elapsed_secs
                        ))
                        .size(11.5)
                        .color(pal.text_muted),
                    );
                }

                if let Some(err) = &progress.error_message {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err).size(11.5).color(pal.danger));
                }
                if let Some(diag) = &progress.diagnostic_note {
                    ui.add_space(4.0);
                    let diag_col = if progress.needs_elevation {
                        pal.warning
                    } else {
                        pal.text_muted
                    };
                    ui.label(RichText::new(diag).size(11.5).color(diag_col));
                }
            });

        ui.add_space(8.0);

        let visible_indices = self.filtered_indices(&files_snapshot);
        if files_snapshot.is_empty() {
            let mut deep_vol_trigger: Option<std::path::PathBuf> = None;
            ui.centered_and_justified(|ui| {
                Frame::none()
                    .fill(pal.bg_card)
                    .rounding(Rounding::same(12.0))
                    .stroke(Stroke::new(
                        1.0_f32,
                        if progress.needs_elevation {
                            pal.warning
                        } else {
                            pal.border
                        },
                    ))
                    .inner_margin(egui::Margin::same(22.0))
                    .show(ui, |ui| {
                        ui.set_max_width(580.0);
                        ui.vertical_centered(|ui| {
                            if progress.is_finished {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "未在当前目录快速扫描中找到已删除文件",
                                        "No Deleted Files Found in Quick Folder Scan",
                                    ))
                                    .size(15.0)
                                    .strong()
                                    .color(pal.text_primary),
                                );
                                ui.add_space(6.0);
                                if let Some(diag) = &progress.diagnostic_note {
                                    ui.label(
                                        RichText::new(diag)
                                            .size(12.0)
                                            .color(if progress.needs_elevation {
                                                pal.warning
                                            } else {
                                                pal.text_muted
                                            }),
                                    );
                                    ui.add_space(8.0);
                                }
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "提示：在 Linux 上使用 rm 删除文件时，ext4 会立即清零 inode 指针；若文件创建较早或位于 XFS/Btrfs 分区，请使用「深度扫描所在卷 (全盘 RAW 雕刻)」直接从底层扇区恢复。",
                                        "Tip: On Linux, rm immediately zeroes ext4 inode pointers. If the file rotated out of the journal or sits on XFS/Btrfs, use 'Deep Scan Volume (RAW)' to carve it from raw sectors.",
                                    ))
                                    .size(11.5)
                                    .color(pal.text_muted),
                                );
                                if let Some(dev_str) = &progress.resolved_device {
                                    ui.add_space(12.0);
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(tr(
                                                    lang,
                                                    "深度扫描所在卷 (全盘 RAW 雕刻)",
                                                    "Deep Scan Volume (RAW Carving)",
                                                ))
                                                .strong()
                                                .color(Color32::WHITE),
                                            )
                                            .fill(pal.primary)
                                            .min_size(Vec2::new(220.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        deep_vol_trigger = Some(std::path::PathBuf::from(dev_str));
                                    }
                                }
                            } else {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "点击上方“开始扫描恢复文件”（或顶部“恢复文件”）扫描丢失或已删除的文件。",
                                        "Click 'Start File Recovery Scan' above (or 'File Recovery' at the top) to scan for lost & deleted files.",
                                    ))
                                    .size(13.0)
                                    .color(pal.text_muted),
                                );
                            }
                        });
                    });
            });
            if let Some(dev_path) = deep_vol_trigger {
                self.selected_source = Some(ScanSource::ImageFile(dev_path));
                self.scan_mode = crate::model::ScanMode::Deep;
                self.start_scan(ctx);
            }
            return;
        }

        let mut clicked_file: Option<RecoveredFile> = None;
        let mut toggle_sel: Option<(usize, bool)> = None;
        let mut dir_select_action: Option<(String, bool)> = None;

        let avail_h = ui.available_height().max(240.0);
        ui.horizontal_top(|ui| {
            if self.show_dir_tree {
                let tree = build_dir_tree(&files_snapshot);
                Frame::none()
                    .fill(pal.bg_card)
                    .rounding(Rounding::same(12.0))
                    .stroke(Stroke::new(1.0_f32, pal.glass_highlight))
                    .inner_margin(egui::Margin::same(8.0))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.set_width(235.0);
                            ui.set_height(avail_h - 18.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(tr(lang, "目录树", "Directory Tree"))
                                        .size(12.0)
                                        .strong()
                                        .color(pal.text_primary),
                                );
                                if self.selected_tree_dir.is_some() {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.small_button(tr(lang, "全部", "All")).clicked() {
                                            self.selected_tree_dir = None;
                                        }
                                    });
                                }
                            });
                            ui.separator();
                            ScrollArea::both()
                                .id_salt("dg_dir_tree_scroll")
                                .auto_shrink([false, false])
                                .show(ui, |ui| {
                                    ui.vertical(|ui| {
                                        let all_selected = self.selected_tree_dir.is_none();
                                        ui.horizontal(|ui| {
                                            paint_folder_icon(ui, pal.primary);
                                            if ui
                                                .selectable_label(
                                                    all_selected,
                                                    RichText::new(format!(
                                                        "{} ({})",
                                                        tr(lang, "全部恢复项", "All Recovered"),
                                                        files_snapshot.len()
                                                    ))
                                                    .size(11.5)
                                                    .color(pal.text_primary),
                                                )
                                                .clicked()
                                            {
                                                self.selected_tree_dir = None;
                                            }
                                        });
                                        for child in tree.children.values() {
                                            render_dir_tree_node(
                                                ui,
                                                child,
                                                &mut self.selected_tree_dir,
                                                &mut dir_select_action,
                                                pal,
                                            );
                                        }
                                    });
                                });
                        });
                    });
                ui.add_space(6.0);
            }

            Frame::none()
                .fill(pal.bg_card)
                .rounding(Rounding::same(12.0))
                .stroke(Stroke::new(1.0_f32, pal.glass_highlight))
                .inner_margin(egui::Margin::same(10.0))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_height(avail_h - 18.0);
                        if visible_indices.is_empty() {
                            ui.centered_and_justified(|ui| {
                                ui.label(
                                    RichText::new(tr(
                                        lang,
                                        "当前目录或筛选条件下没有文件。",
                                        "No files match the selected folder or filter.",
                                    ))
                                    .size(12.5)
                                    .color(pal.text_muted),
                                );
                            });
                            return;
                        }
                        ScrollArea::both()
                            .id_salt("dg_files_grid_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                egui::Grid::new("dg_files_grid")
                                    .num_columns(7)
                                    .spacing([12.0, 4.0])
                                    .striped(true)
                                    .show(ui, |ui| {
                                        for h in [
                                            "",
                                            tr(lang, "文件名", "Name"),
                                            tr(lang, "类型", "Type"),
                                            tr(lang, "大小", "Size"),
                                            tr(lang, "恢复方式", "Method"),
                                            tr(lang, "完整度", "Integrity"),
                                            tr(lang, "原始路径 / 偏移", "Origin / Offset"),
                                        ] {
                                            ui.label(
                                                RichText::new(h)
                                                    .size(11.5)
                                                    .strong()
                                                    .color(pal.text_muted),
                                            );
                                        }
                                        ui.end_row();

                                        for &idx in visible_indices.iter().take(1500) {
                                            let item = &files_snapshot[idx];
                                            let mut checked = item.selected;
                                            if ui.checkbox(&mut checked, "").changed() {
                                                toggle_sel = Some((item.id, checked));
                                            }

                                            let is_active = self.active_file_id == Some(item.id);
                                            if ui
                                                .selectable_label(
                                                    is_active,
                                                    RichText::new(&item.name)
                                                        .size(12.0)
                                                        .color(pal.text_primary),
                                                )
                                                .clicked()
                                            {
                                                clicked_file = Some(item.clone());
                                            }

                                            ui.label(
                                                RichText::new(item.extension.to_uppercase())
                                                    .size(11.0)
                                                    .color(category_color(item.category, pal)),
                                            );
                                            ui.label(
                                                RichText::new(format_bytes(item.size))
                                                    .size(11.5)
                                                    .color(pal.text_primary),
                                            );
                                            ui.label(
                                                RichText::new(method_label(item.method, lang))
                                                    .size(11.5)
                                                    .color(pal.text_muted),
                                            );
                                            let int_col = match item.integrity {
                                                Integrity::Good => pal.accent_recover,
                                                Integrity::Partial => pal.warning,
                                                Integrity::Overwritten => pal.danger,
                                                Integrity::Unknown => pal.text_muted,
                                            };
                                            ui.label(
                                                RichText::new(integrity_label(item.integrity, lang))
                                                    .size(11.5)
                                                    .color(int_col),
                                            );
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} (0x{:X})",
                                                    item.original_path, item.offset
                                                ))
                                                .size(11.0)
                                                .color(pal.text_muted),
                                            );
                                            ui.end_row();
                                        }
                                    });
                            });
                    });
                });
        });

        if let Some((dir_prefix, select_val)) = dir_select_action {
            let mut g = self.scan_state.lock().unwrap();
            for f in &mut g.files {
                if file_matches_dir_prefix(f, &dir_prefix) {
                    f.selected = select_val;
                }
            }
        }

        if let Some((id, sel)) = toggle_sel {
            let mut g = self.scan_state.lock().unwrap();
            if let Some(f) = g.files.iter_mut().find(|f| f.id == id) {
                f.selected = sel;
            }
        }
        if let Some(f) = clicked_file {
            self.active_file_id = Some(f.id);
            self.load_preview_for(ctx, &f);
        }
    }

    pub(crate) fn render_preview_pane(
        &mut self,
        ui: &mut egui::Ui,
        _ctx: &egui::Context,
        pal: &Palette,
    ) {
        let lang = self.language;
        let active = {
            let g = self.scan_state.lock().unwrap();
            self.active_file_id
                .and_then(|id| g.files.iter().find(|f| f.id == id).cloned())
        };

        let Some(item) = active else {
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(80.0);
                    ui.label(
                        RichText::new(tr(lang, "实时文件预览", "Live File Preview"))
                            .size(15.0)
                            .strong()
                            .color(pal.text_primary),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "点击左侧列表中的任意文件，即可预览图片、文本、十六进制字节与详细属性。",
                            "Select any file in the list to preview image, text, hex bytes, and metadata.",
                        ))
                        .size(12.0)
                        .color(pal.text_muted),
                    );
                });
            });
            return;
        };

        ui.label(
            RichText::new(&item.name)
                .size(14.5)
                .strong()
                .color(pal.text_primary),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            pill_badge(ui, &format_bytes(item.size), pal.bg_card, pal.text_primary);
            pill_badge(ui, method_label(item.method, lang), pal.primary, Color32::WHITE);
            let int_col = match item.integrity {
                Integrity::Good => pal.accent_recover,
                Integrity::Partial => pal.warning,
                Integrity::Overwritten => pal.danger,
                Integrity::Unknown => pal.text_muted,
            };
            pill_badge(
                ui,
                integrity_label(item.integrity, lang),
                int_col,
                Color32::WHITE,
            );
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut self.preview_tab,
                PreviewTab::Preview,
                tr(lang, "预览", "Preview"),
            );
            ui.selectable_value(
                &mut self.preview_tab,
                PreviewTab::Hex,
                tr(lang, "文件十六进制", "File Hex"),
            );
            ui.selectable_value(
                &mut self.preview_tab,
                PreviewTab::Details,
                tr(lang, "属性", "Properties"),
            );
        });
        ui.separator();

        match self.preview_tab {
            PreviewTab::Preview => {
                ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                    match &self.preview_cache {
                        Some(CachedPreview::Image {
                            texture,
                            width,
                            height,
                        }) => {
                            ui.label(
                                RichText::new(format!(
                                    "{}: {} × {} px",
                                    tr(lang, "图片尺寸", "Dimensions"),
                                    width,
                                    height
                                ))
                                .size(11.5)
                                .color(pal.text_muted),
                            );
                            ui.add_space(6.0);
                            let max_w = ui.available_width().max(120.0);
                            let aspect = *height as f32 / (*width as f32).max(1.0);
                            let disp_w = max_w.min((*width as f32).max(180.0));
                            let disp_h = (disp_w * aspect).min(400.0);
                            let final_w = disp_h / aspect.max(0.01);
                            ui.image((texture.id(), Vec2::new(final_w, disp_h)));
                        }
                        Some(CachedPreview::Text(text)) => {
                            Frame::none()
                                .fill(pal.bg_canvas)
                                .rounding(Rounding::same(4.0))
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .inner_margin(egui::Margin::same(8.0))
                                .show(ui, |ui| {
                                    for (idx, line) in text.lines().take(400).enumerate() {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(format!("{:>4} ", idx + 1))
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(pal.text_muted),
                                            );
                                            ui.label(
                                                RichText::new(line)
                                                    .monospace()
                                                    .size(11.5)
                                                    .color(pal.text_primary),
                                            );
                                        });
                                    }
                                });
                        }
                        Some(CachedPreview::BinaryUnsupported(msg)) => {
                            ui.add_space(16.0);
                            ui.label(RichText::new(msg).size(12.0).color(pal.text_muted));
                        }
                        Some(CachedPreview::Error(err)) => {
                            ui.add_space(16.0);
                            ui.label(RichText::new(err).size(12.0).color(pal.danger));
                        }
                        None => {
                            ui.label(
                                RichText::new(tr(lang, "正在加载预览...", "Loading preview..."))
                                    .color(pal.text_muted),
                            );
                        }
                    }
                });
            }
            PreviewTab::Hex => {
                ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    if self.preview_hex_bytes.is_empty() {
                        ui.label(
                            RichText::new(tr(lang, "暂无可读字节数据。", "No bytes available."))
                                .color(pal.text_muted),
                        );
                    } else {
                        for (row, chunk) in self.preview_hex_bytes.chunks(16).enumerate() {
                            let addr = row * 16;
                            let hex_part: String =
                                chunk.iter().map(|b| format!("{:02X} ", b)).collect();
                            let ascii_part: String = chunk
                                .iter()
                                .map(|&b| {
                                    if (0x20..=0x7E).contains(&b) {
                                        b as char
                                    } else {
                                        '.'
                                    }
                                })
                                .collect();
                            ui.label(
                                RichText::new(format!(
                                    "{:08X}  {:<48}  {}",
                                    addr, hex_part, ascii_part
                                ))
                                .monospace()
                                .size(11.0)
                                .color(pal.text_primary),
                            );
                        }
                    }
                });
            }
            PreviewTab::Details => {
                Frame::none()
                    .fill(pal.bg_card)
                    .rounding(Rounding::same(6.0))
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .inner_margin(egui::Margin::same(10.0))
                    .show(ui, |ui| {
                        detail_row(ui, tr(lang, "文件名", "Filename"), &item.name, pal);
                        detail_row(ui, tr(lang, "扩展名", "Extension"), &item.extension, pal);
                        detail_row(
                            ui,
                            tr(lang, "分类", "Category"),
                            category_label(item.category, lang),
                            pal,
                        );
                        detail_row(ui, tr(lang, "大小", "Size"), &format_bytes(item.size), pal);
                        detail_row(
                            ui,
                            tr(lang, "恢复方式", "Method"),
                            method_label(item.method, lang),
                            pal,
                        );
                        detail_row(
                            ui,
                            tr(lang, "完整度", "Integrity"),
                            integrity_label(item.integrity, lang),
                            pal,
                        );
                        detail_row(
                            ui,
                            tr(lang, "字节偏移", "Byte Offset"),
                            &format!("0x{:X} ({})", item.offset, item.offset),
                            pal,
                        );
                        detail_row(ui, tr(lang, "签名信息", "Signature"), &item.signature_info, pal);
                        detail_row(ui, tr(lang, "原始路径", "Origin"), &item.original_path, pal);
                        if let Some(mt) = &item.modified_time {
                            detail_row(ui, tr(lang, "修改时间", "Modified"), mt, pal);
                        }
                    });
            }
        }
    }

    pub(crate) fn load_preview_for(&mut self, ctx: &egui::Context, item: &RecoveredFile) {
        if self.preview_file_id == Some(item.id) {
            return;
        }
        self.preview_file_id = Some(item.id);
        self.preview_cache = None;
        self.preview_hex_bytes.clear();

        let max_bytes = if item.is_image_previewable() {
            16 * 1024 * 1024
        } else if item.is_text_previewable() {
            128 * 1024
        } else {
            4096
        };

        match read_preview_bytes(item, max_bytes) {
            Ok(bytes) => {
                self.preview_hex_bytes = bytes[..bytes.len().min(4096)].to_vec();

                if item.is_image_previewable() {
                    let decode_res = image::load_from_memory(&bytes).or_else(|orig_err| {
                        if matches!(item.extension.to_lowercase().as_str(), "jpg" | "jpeg") {
                            if let Some(repaired) = repair_jpeg_bytes(&bytes) {
                                return image::load_from_memory(&repaired);
                            }
                        }
                        Err(orig_err)
                    });
                    match decode_res {
                        Ok(dyn_img) => {
                            let rgba = dyn_img.to_rgba8();
                            let w = rgba.width() as usize;
                            let h = rgba.height() as usize;
                            let color_img =
                                ColorImage::from_rgba_unmultiplied([w, h], rgba.as_raw());
                            let texture = ctx.load_texture(
                                format!("preview_{}", item.id),
                                color_img,
                                TextureOptions::LINEAR,
                            );
                            self.preview_cache = Some(CachedPreview::Image {
                                texture,
                                width: w,
                                height: h,
                            });
                        }
                        Err(e) => {
                            self.preview_cache = Some(CachedPreview::Error(format!(
                                "{}: {}",
                                tr(
                                    self.language,
                                    "图片解码失败（文件可能已被部分覆盖）",
                                    "Image decode failed (file may be partially overwritten)",
                                ),
                                e
                            )));
                        }
                    }
                } else if item.is_text_previewable() {
                    let text = String::from_utf8_lossy(&bytes).to_string();
                    self.preview_cache = Some(CachedPreview::Text(text));
                } else {
                    self.preview_cache = Some(CachedPreview::BinaryUnsupported(format!(
                        "{} ({}) — {}",
                        item.extension.to_uppercase(),
                        format_bytes(item.size),
                        tr(
                            self.language,
                            "请切换到“文件十六进制”查看原始字节，或直接勾选恢复。",
                            "Use the File Hex tab to inspect raw bytes, or select and recover.",
                        )
                    )));
                }
            }
            Err(e) => {
                self.preview_cache = Some(CachedPreview::Error(format!(
                    "{}: {}",
                    tr(self.language, "无法读取预览字节", "Cannot read preview bytes"),
                    e
                )));
            }
        }
    }

    pub(crate) fn filtered_indices(&self, files: &[RecoveredFile]) -> Vec<usize> {
        let q = self.search_query.trim().to_lowercase();
        files
            .iter()
            .enumerate()
            .filter(|(_, f)| {
                if self.category_filter != FileCategory::All && f.category != self.category_filter
                {
                    return false;
                }
                match self.method_filter {
                    MethodFilter::All => {}
                    MethodFilter::DeletedFs => {
                        if !matches!(
                            f.method,
                            RecoveryMethod::DeletedFat
                                | RecoveryMethod::DeletedExFat
                                | RecoveryMethod::DeletedNtfs
                                | RecoveryMethod::DeletedExt
                                | RecoveryMethod::DeletedBtrfs
                        ) {
                            return false;
                        }
                    }
                    MethodFilter::Carved => {
                        if f.method != RecoveryMethod::CarvedSignature {
                            return false;
                        }
                    }
                    MethodFilter::TrashOrTemp => {
                        if !matches!(
                            f.method,
                            RecoveryMethod::TrashItem | RecoveryMethod::OrphanedTemp
                        ) {
                            return false;
                        }
                    }
                }
                if let Some(dir_prefix) = &self.selected_tree_dir {
                    if !file_matches_dir_prefix(f, dir_prefix) {
                        return false;
                    }
                }
                if !q.is_empty() {
                    let matches_name = f.name.to_lowercase().contains(&q);
                    let matches_ext = f.extension.to_lowercase().contains(&q);
                    let matches_path = f.original_path.to_lowercase().contains(&q);
                    if !matches_name && !matches_ext && !matches_path {
                        return false;
                    }
                }
                true
            })
            .map(|(i, _)| i)
            .collect()
    }
}

#[derive(Default)]
struct DirTreeNode {
    name: String,
    full_path: String,
    total_count: usize,
    children: std::collections::BTreeMap<String, DirTreeNode>,
}

fn normalized_dir_segments(item: &RecoveredFile) -> Vec<String> {
    let norm = item.original_path.replace('\\', "/");
    if !norm.contains('/') {
        return vec!["Unsorted".to_string()];
    }
    let mut parts: Vec<String> = norm
        .split('/')
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .map(|s| s.to_string())
        .collect();
    if parts.last().map(|s| s.as_str()) == Some(item.name.as_str()) {
        parts.pop();
    }
    if parts.is_empty() {
        vec!["Root".to_string()]
    } else {
        parts
    }
}

fn file_dir_key(item: &RecoveredFile) -> String {
    format!("/{}", normalized_dir_segments(item).join("/"))
}

fn file_matches_dir_prefix(item: &RecoveredFile, prefix: &str) -> bool {
    let key = file_dir_key(item);
    key == prefix || key.starts_with(&format!("{}/", prefix))
}

fn build_dir_tree(files: &[RecoveredFile]) -> DirTreeNode {
    let mut root = DirTreeNode::default();
    for f in files {
        let segs = normalized_dir_segments(f);
        let mut cur = &mut root;
        cur.total_count += 1;
        let mut acc = String::new();
        for seg in segs {
            acc.push('/');
            acc.push_str(&seg);
            let next_path = acc.clone();
            cur = cur.children.entry(seg.clone()).or_insert_with(|| DirTreeNode {
                name: seg,
                full_path: next_path,
                total_count: 0,
                children: std::collections::BTreeMap::new(),
            });
            cur.total_count += 1;
        }
    }
    root
}

fn paint_folder_icon(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(13.0, 11.0), egui::Sense::hover());
    let p = ui.painter();
    let tab = egui::Rect::from_min_size(rect.min, Vec2::new(6.0, 3.0));
    let body = egui::Rect::from_min_max(
        egui::pos2(rect.min.x, rect.min.y + 2.5),
        egui::pos2(rect.max.x, rect.max.y),
    );
    p.rect_filled(tab, Rounding::same(1.5), color);
    p.rect_filled(body, Rounding::same(2.0), color);
}

fn render_dir_tree_node(
    ui: &mut egui::Ui,
    node: &DirTreeNode,
    selected_dir: &mut Option<String>,
    dir_select_action: &mut Option<(String, bool)>,
    pal: &Palette,
) {
    let is_selected = selected_dir.as_deref() == Some(node.full_path.as_str());
    let label_text = format!("{} ({})", node.name, node.total_count);
    let icon_col = if is_selected { pal.primary } else { pal.warning };
    if node.children.is_empty() {
        ui.horizontal(|ui| {
            paint_folder_icon(ui, icon_col);
            if ui
                .selectable_label(
                    is_selected,
                    RichText::new(label_text).size(11.5).color(pal.text_primary),
                )
                .clicked()
            {
                *selected_dir = Some(node.full_path.clone());
            }
            if ui.small_button("✓").on_hover_text("Select folder").clicked() {
                *dir_select_action = Some((node.full_path.clone(), true));
            }
        });
    } else {
        let id = ui.make_persistent_id(&node.full_path);
        egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            id,
            node.full_path.matches('/').count() <= 2,
        )
        .show_header(ui, |ui| {
            paint_folder_icon(ui, icon_col);
            if ui
                .selectable_label(
                    is_selected,
                    RichText::new(label_text).size(11.5).color(pal.text_primary),
                )
                .clicked()
            {
                *selected_dir = Some(node.full_path.clone());
            }
            if ui.small_button("✓").on_hover_text("Select folder").clicked() {
                *dir_select_action = Some((node.full_path.clone(), true));
            }
        })
        .body(|ui| {
            for child in node.children.values() {
                render_dir_tree_node(ui, child, selected_dir, dir_select_action, pal);
            }
        });
    }
}
