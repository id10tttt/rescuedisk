use super::{RescueDiskApp, WorkspaceTab};
use crate::disk::list_disks;
use crate::i18n::tr;
use crate::model::format_bytes;
use crate::platform::{open_folder_in_file_manager, user_file_dialog};
use crate::theme::{apply_theme, Palette, ThemeMode};
use crate::ui::pill_badge;
use eframe::egui::{self, Align, Color32, Frame, Layout, RichText, Rounding, Stroke, Vec2};

impl RescueDiskApp {
    #[cfg(not(target_os = "macos"))]
    pub(crate) fn render_desktop_menu_bar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pal: &Palette,
    ) {
        let lang = self.language;
        egui::menu::bar(ui, |ui| {
            ui.menu_button(tr(lang, "文件(F)", "File"), |ui| {
                if ui
                    .button(tr(lang, "打开磁盘镜像...", "Open Disk Image..."))
                    .clicked()
                {
                    self.open_image_dialog();
                    ui.close_menu();
                }
                if ui
                    .button(tr(lang, "打开目录...", "Open Folder..."))
                    .clicked()
                {
                    self.open_folder_dialog();
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .button(tr(
                        lang,
                        "生成示例 FAT32 镜像...",
                        "Generate Sample FAT32 Image...",
                    ))
                    .clicked()
                {
                    self.generate_sample_image();
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .button(tr(lang, "恢复已勾选文件", "Recover Selected Files"))
                    .clicked()
                {
                    self.recover_selected_files();
                    ui.close_menu();
                }
            });

            ui.menu_button(tr(lang, "磁盘与分区(D)", "Disk & Partition"), |ui| {
                if ui.button(tr(lang, "刷新磁盘列表", "Refresh Disks")).clicked() {
                    self.disks = list_disks();
                    if let Some(src) = self.selected_source.clone() {
                        self.select_source(src);
                    }
                    ui.close_menu();
                }
                if ui
                    .button(tr(lang, "开始恢复扫描", "Start Recovery Scan"))
                    .clicked()
                {
                    self.start_scan(ctx);
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .button(tr(lang, "搜索丢失分区", "Partition Recovery"))
                    .clicked()
                {
                    self.active_tab = WorkspaceTab::PartitionRecovery;
                    ui.close_menu();
                }
                if ui.button(tr(lang, "扇区十六进制编辑器", "Hex Editor")).clicked() {
                    self.active_tab = WorkspaceTab::HexEditor;
                    self.load_hex_sector(self.hex_current_sector);
                    ui.close_menu();
                }
                if ui.button(tr(lang, "坏道检测", "Bad Sectors")).clicked() {
                    self.active_tab = WorkspaceTab::SurfaceScan;
                    ui.close_menu();
                }
            });

            ui.menu_button(tr(lang, "视图与设置(V)", "View & Settings"), |ui| {
                let th = match self.theme_mode {
                    ThemeMode::Dark => tr(lang, "切换到浅色模式", "Switch to Light Mode"),
                    ThemeMode::Light => tr(lang, "切换到深色模式", "Switch to Dark Mode"),
                };
                if ui.button(th).clicked() {
                    self.theme_mode = match self.theme_mode {
                        ThemeMode::Dark => ThemeMode::Light,
                        ThemeMode::Light => ThemeMode::Dark,
                    };
                    apply_theme(ctx, self.theme_mode);
                    ui.close_menu();
                }
                if ui
                    .button(tr(
                        lang,
                        "切换语言 (中文 / English)",
                        "Switch Language (中文 / English)",
                    ))
                    .clicked()
                {
                    self.language = self.language.toggle();
                    ui.close_menu();
                }
                if ui
                    .button(if self.show_preview_pane {
                        tr(lang, "隐藏右侧预览面板", "Hide Preview Pane")
                    } else {
                        tr(lang, "显示右侧预览面板", "Show Preview Pane")
                    })
                    .clicked()
                {
                    self.show_preview_pane = !self.show_preview_pane;
                    ui.close_menu();
                }
            });

            ui.menu_button(tr(lang, "帮助(H)", "Help"), |ui| {
                ui.label(
                    RichText::new("RescueDisk — DiskGenius-Aligned Data Recovery")
                        .strong()
                        .color(pal.text_primary),
                );
                ui.label(
                    RichText::new(format!(
                        "{}: {}",
                        tr(lang, "管理员 / Root 权限", "Root / Admin"),
                        if self.has_root {
                            tr(lang, "已获取", "Yes")
                        } else {
                            tr(lang, "未获取", "No")
                        }
                    ))
                    .size(11.5)
                    .color(pal.text_muted),
                );
            });
        });
    }

    pub(crate) fn render_top_tab_and_settings_bar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pal: &Palette,
    ) {
        let lang = self.language;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            ui.label(
                RichText::new("RescueDisk")
                    .size(14.5)
                    .strong()
                    .color(pal.text_primary),
            );
            ui.separator();

            for (tab, zh, en) in [
                (WorkspaceTab::Browse, "分区与文件", "Partitions & Files"),
                (WorkspaceTab::FileRecovery, "恢复文件", "File Recovery"),
                (WorkspaceTab::PartitionRecovery, "搜索分区", "Partition Recovery"),
                (WorkspaceTab::HexEditor, "十六进制", "Hex Editor"),
                (WorkspaceTab::SurfaceScan, "坏道检测", "Bad Sectors"),
            ] {
                let active = self.active_tab == tab;
                let btn = egui::Button::new(
                    RichText::new(tr(lang, zh, en))
                        .size(12.5)
                        .strong()
                        .color(if active { Color32::WHITE } else { pal.text_primary }),
                )
                .fill(if active { pal.primary } else { Color32::TRANSPARENT })
                .stroke(if active {
                    Stroke::NONE
                } else {
                    Stroke::new(1.0_f32, pal.border)
                })
                .rounding(Rounding::same(99.0));

                if ui.add(btn).clicked() {
                    self.active_tab = tab;
                    if tab == WorkspaceTab::HexEditor {
                        self.load_hex_sector(self.hex_current_sector);
                    }
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(self.language.switch_label()).clicked() {
                    self.language = self.language.toggle();
                }

                let theme_label = match self.theme_mode {
                    ThemeMode::Dark => tr(lang, "浅色模式", "Light"),
                    ThemeMode::Light => tr(lang, "深色模式", "Dark"),
                };
                if ui.button(theme_label).clicked() {
                    self.theme_mode = match self.theme_mode {
                        ThemeMode::Dark => ThemeMode::Light,
                        ThemeMode::Light => ThemeMode::Dark,
                    };
                    apply_theme(ctx, self.theme_mode);
                }

                let pv_text = if self.show_preview_pane {
                    tr(lang, "预览: 开", "Preview: On")
                } else {
                    tr(lang, "预览: 关", "Preview: Off")
                };
                if ui.button(pv_text).clicked() {
                    self.show_preview_pane = !self.show_preview_pane;
                }

                if ui
                    .button(tr(lang, "示例镜像", "Sample .img"))
                    .on_hover_text(tr(
                        lang,
                        "生成 2 MB 示例 FAT32 镜像用于测试恢复功能",
                        "Generate a 2 MB sample FAT32 image with deleted files",
                    ))
                    .clicked()
                {
                    self.generate_sample_image();
                }

                #[cfg(target_os = "macos")]
                {
                    if !self.has_full_disk_access
                        && ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, "授予磁盘权限", "Grant FDA"))
                                        .size(11.5)
                                        .color(Color32::BLACK),
                                )
                                .fill(pal.warning),
                            )
                            .clicked()
                    {
                        let _ = std::process::Command::new("open")
                            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
                            .spawn();
                    }
                }
                #[cfg(unix)]
                {
                    if self.has_root {
                        pill_badge(ui, "Root", pal.accent_recover, Color32::WHITE);
                    } else {
                        pill_badge(
                            ui,
                            tr(lang, "无 Root 权限", "No Root"),
                            pal.warning,
                            Color32::BLACK,
                        );
                    }
                }
            });
        });
    }

    pub(crate) fn render_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pal: &Palette,
    ) {
        let lang = self.language;
        ui.horizontal(|ui| {
            let has_src = self.selected_source.is_some();

            if ui
                .add_enabled(
                    has_src,
                    egui::Button::new(
                        RichText::new(tr(lang, "开始恢复扫描", "Start Recovery Scan"))
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .fill(if has_src { pal.primary } else { pal.bg_card_hover }),
                )
                .clicked()
            {
                self.start_scan(ctx);
            }

            ui.separator();

            if ui.button(tr(lang, "打开镜像...", "Open Image...")).clicked() {
                self.open_image_dialog();
            }
            if ui.button(tr(lang, "打开目录...", "Open Folder...")).clicked() {
                self.open_folder_dialog();
            }
            if ui.button(tr(lang, "刷新磁盘", "Refresh Disks")).clicked() {
                self.disks = list_disks();
                if let Some(src) = self.selected_source.clone() {
                    self.select_source(src);
                }
            }
        });
    }

    pub(crate) fn render_bottom_bar(&mut self, ctx: &egui::Context, pal: &Palette) {
        let lang = self.language;
        let (total_count, sel_count, sel_bytes) = {
            let g = self.scan_state.lock().unwrap();
            let mut count = 0usize;
            let mut bytes = 0u64;
            for f in &g.files {
                if f.selected {
                    count += 1;
                    bytes += f.size;
                }
            }
            (g.files.len(), count, bytes)
        };

        egui::TopBottomPanel::bottom("dg_status_bar")
            .min_height(44.0)
            .frame(
                Frame::none()
                    .fill(pal.bg_sidebar)
                    .inner_margin(egui::Margin::symmetric(14.0, 8.0))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}  |  {}: {} ({})",
                            tr(lang, "文件总数", "Files"),
                            total_count,
                            tr(lang, "已选", "Selected"),
                            sel_count,
                            format_bytes(sel_bytes)
                        ))
                        .size(12.0)
                        .strong()
                        .color(pal.text_primary),
                    );

                    ui.add_space(12.0);
                    let dest_text = self
                        .dest_dir
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| {
                            tr(lang, "未选择目标目录", "No destination folder").to_string()
                        });
                    ui.label(
                        RichText::new(tr(lang, "保存到:", "Save to:"))
                            .size(12.0)
                            .color(pal.text_muted),
                    );
                    ui.label(RichText::new(dest_text).size(12.0).color(pal.text_primary));

                    if ui.small_button(tr(lang, "浏览...", "Browse...")).clicked() {
                        if let Some(dir) = user_file_dialog().pick_folder() {
                            self.dest_dir = Some(dir);
                        }
                    }

                    if let Some((ok, msg, open_path)) = &self.recovery_banner {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(msg)
                                .size(12.0)
                                .color(if *ok { pal.accent_recover } else { pal.danger }),
                        );
                        if let Some(p) = open_path {
                            if ui.small_button(tr(lang, "打开目录", "Open Folder")).clicked() {
                                open_folder_in_file_manager(p);
                            }
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let can_recover = sel_count > 0 && self.dest_dir.is_some();
                        let btn = egui::Button::new(
                            RichText::new(format!(
                                "{} ({})",
                                tr(lang, "复制到 / 恢复", "Copy To"),
                                sel_count
                            ))
                            .strong()
                            .color(Color32::WHITE),
                        )
                        .fill(if can_recover {
                            pal.accent_recover
                        } else {
                            pal.bg_card_hover
                        })
                        .min_size(Vec2::new(138.0, 28.0));

                        if ui.add_enabled(can_recover, btn).clicked() {
                            self.recover_selected_files();
                        }
                    });
                });
            });
    }
}
