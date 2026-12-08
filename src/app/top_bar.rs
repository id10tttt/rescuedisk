use super::{RescueDiskApp, WorkspaceTab};
use crate::disk::list_disks;
use crate::i18n::tr;
use crate::model::format_bytes;
use crate::platform::{open_folder_in_file_manager, user_file_dialog};
use crate::theme::{apply_theme, Palette, ThemeMode};
use crate::ui::pill_badge;
use eframe::egui::{self, Align, Color32, Frame, Layout, RichText, Rounding, Stroke, Vec2};

impl RescueDiskApp {
    /// Sleek unified frameless header: drag-to-move, double-click maximize,
    /// compact app menu, workspace tabs, status/settings, and custom vector
    /// Minimize / Maximize / Close window controls.
    pub(crate) fn render_unified_frameless_header(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        pal: &Palette,
    ) {
        let lang = self.language;
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let bar_rect = ui.max_rect();

        // Background drag / double-click-to-maximize interaction (lower layer, won't steal button clicks)
        let title_resp = ui.interact(
            bar_rect,
            ui.id().with("frameless_title_drag"),
            egui::Sense::click_and_drag(),
        );
        if title_resp.double_clicked() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
        } else if title_resp.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            // Compact vector shield/disk brand glyph + title
            paint_brand_mark(ui, pal.primary);
            ui.label(
                RichText::new("RescueDisk")
                    .size(13.5)
                    .strong()
                    .color(pal.text_primary),
            );

            #[cfg(not(target_os = "macos"))]
            {
                ui.menu_button(
                    RichText::new(tr(lang, "菜单", "Menu"))
                        .size(12.0)
                        .color(pal.text_muted),
                    |ui| {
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
                        if ui.button(tr(lang, "刷新磁盘列表", "Refresh Disks")).clicked() {
                            self.disks = list_disks();
                            if let Some(src) = self.selected_source.clone() {
                                self.select_source(src);
                            }
                            ui.close_menu();
                        }
                        if ui
                            .button(tr(lang, "恢复已勾选文件", "Recover Selected Files"))
                            .clicked()
                        {
                            self.recover_selected_files();
                            ui.close_menu();
                        }
                    },
                );
            }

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
                        .size(12.0)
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
                // Custom vector window controls: Close, Maximize/Restore, Minimize
                if window_ctrl_button(ui, WinCtrlKind::Close, pal).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                let max_kind = if is_maximized {
                    WinCtrlKind::Restore
                } else {
                    WinCtrlKind::Maximize
                };
                if window_ctrl_button(ui, max_kind, pal).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_maximized));
                }
                if window_ctrl_button(ui, WinCtrlKind::Minimize, pal).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }

                ui.separator();

                if ui.small_button(self.language.switch_label()).clicked() {
                    self.language = self.language.toggle();
                }

                let theme_label = match self.theme_mode {
                    ThemeMode::Dark => tr(lang, "浅色", "Light"),
                    ThemeMode::Light => tr(lang, "深色", "Dark"),
                };
                if ui.small_button(theme_label).clicked() {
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
                if ui.small_button(pv_text).clicked() {
                    self.show_preview_pane = !self.show_preview_pane;
                }

                #[cfg(target_os = "macos")]
                {
                    if !self.has_full_disk_access
                        && ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, "授予磁盘权限", "Grant FDA"))
                                        .size(11.0)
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
                            tr(lang, "无 Root", "No Root"),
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum WinCtrlKind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn paint_brand_mark(ui: &mut egui::Ui, accent: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(18.0, 18.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, Rounding::same(5.0), accent);
    let c = rect.center();
    p.circle_stroke(c, 4.5, Stroke::new(1.6_f32, Color32::WHITE));
    p.circle_filled(c, 1.4, Color32::WHITE);
}

fn window_ctrl_button(ui: &mut egui::Ui, kind: WinCtrlKind, pal: &Palette) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(30.0, 24.0), egui::Sense::click());
    let hovered = resp.hovered();
    let bg = if hovered {
        if kind == WinCtrlKind::Close {
            pal.danger
        } else {
            pal.bg_card_hover
        }
    } else {
        Color32::TRANSPARENT
    };
    let fg = if hovered && kind == WinCtrlKind::Close {
        Color32::WHITE
    } else {
        pal.text_primary
    };
    let p = ui.painter();
    p.rect_filled(rect, Rounding::same(5.0), bg);
    let c = rect.center();
    let stroke = Stroke::new(1.4_f32, fg);
    match kind {
        WinCtrlKind::Minimize => {
            p.line_segment([egui::pos2(c.x - 5.0, c.y), egui::pos2(c.x + 5.0, c.y)], stroke);
        }
        WinCtrlKind::Maximize => {
            let box_r = egui::Rect::from_center_size(c, Vec2::new(9.0, 9.0));
            p.rect_stroke(box_r, Rounding::same(1.5), stroke);
        }
        WinCtrlKind::Restore => {
            let back = egui::Rect::from_center_size(egui::pos2(c.x + 1.5, c.y - 1.5), Vec2::new(7.5, 7.5));
            let front = egui::Rect::from_center_size(egui::pos2(c.x - 1.5, c.y + 1.5), Vec2::new(7.5, 7.5));
            p.rect_stroke(back, Rounding::same(1.0), stroke);
            p.rect_filled(front, Rounding::same(1.0), if hovered { bg } else { pal.bg_sidebar });
            p.rect_stroke(front, Rounding::same(1.0), stroke);
        }
        WinCtrlKind::Close => {
            p.line_segment(
                [egui::pos2(c.x - 4.5, c.y - 4.5), egui::pos2(c.x + 4.5, c.y + 4.5)],
                stroke,
            );
            p.line_segment(
                [egui::pos2(c.x + 4.5, c.y - 4.5), egui::pos2(c.x - 4.5, c.y + 4.5)],
                stroke,
            );
        }
    }
    resp
}
