use crate::i18n::{tr, Language};
use crate::partition::{detect_boot_sector_fs, SurfaceBlockHealth, SurfaceScanState};
use crate::theme::Palette;
use eframe::egui::{self, Color32, Frame, RichText, Rounding, ScrollArea, Stroke, Vec2};

#[allow(clippy::too_many_arguments)]
pub fn render_hex_editor_panel(
    ui: &mut egui::Ui,
    sector_input: &mut String,
    current_sector: &mut u64,
    sector_bytes: &[u8],
    error_msg: Option<&str>,
    total_sectors: u64,
    lang: Language,
    pal: &Palette,
) -> Option<u64> {
    let mut load_sector = None;

    Frame::none()
        .fill(pal.bg_card)
        .rounding(Rounding::same(12.0))
        .stroke(Stroke::new(1.0_f32, pal.glass_highlight))
        .inner_margin(egui::Margin::same(16.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "扇区十六进制编辑器 (512 字节/扇区)",
                        "Sector Hex Editor (512 B/Sector)",
                    ))
                    .size(15.0)
                    .strong()
                    .color(pal.text_primary),
                );
                ui.add_space(12.0);
                ui.label(
                    RichText::new(tr(lang, "扇区:", "Sector:"))
                        .size(12.0)
                        .color(pal.text_muted),
                );
                let edit = ui.add(
                    egui::TextEdit::singleline(sector_input)
                        .desired_width(100.0)
                        .font(egui::TextStyle::Monospace),
                );
                if ui.button(tr(lang, "跳转", "Go")).clicked()
                    || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                {
                    if let Ok(sec) = sector_input.trim().parse::<u64>() {
                        *current_sector = sec;
                        load_sector = Some(sec);
                    }
                }

                if ui.button(tr(lang, "◀ 上一扇区", "◀ Prev")).clicked() && *current_sector > 0
                {
                    *current_sector -= 1;
                    *sector_input = current_sector.to_string();
                    load_sector = Some(*current_sector);
                }
                if ui.button(tr(lang, "下一扇区 ▶", "Next ▶")).clicked() {
                    *current_sector += 1;
                    *sector_input = current_sector.to_string();
                    load_sector = Some(*current_sector);
                }
                if ui.button("MBR (0)").clicked() {
                    *current_sector = 0;
                    *sector_input = "0".to_string();
                    load_sector = Some(0);
                }
                if ui.button("GPT (1)").clicked() {
                    *current_sector = 1;
                    *sector_input = "1".to_string();
                    load_sector = Some(1);
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "LBA {} / {}  ({} 0x{:X})",
                            *current_sector,
                            total_sectors,
                            tr(lang, "偏移", "Offset"),
                            *current_sector * 512
                        ))
                        .monospace()
                        .size(11.5)
                        .color(pal.text_muted),
                    );
                });
            });

            if let Some(err) = error_msg {
                ui.add_space(6.0);
                ui.label(RichText::new(err).size(12.0).color(pal.danger));
            } else if sector_bytes.len() >= 512 {
                let mut hints = Vec::new();
                if sector_bytes[510] == 0x55 && sector_bytes[511] == 0xAA {
                    hints.push(tr(lang, "引导标志: 55 AA", "Boot Signature: 55 AA").to_string());
                }
                if &sector_bytes[0..8] == b"EFI PART" {
                    hints.push(
                        tr(lang, "GPT 分区表头 (EFI PART)", "GPT Header (EFI PART)").to_string(),
                    );
                }
                if let Some(fs) = detect_boot_sector_fs(&sector_bytes[..512]) {
                    hints.push(format!(
                        "{}: {}",
                        tr(lang, "识别到卷引导扇区", "Detected VBR"),
                        fs
                    ));
                }
                if !hints.is_empty() {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(hints.join("  |  "))
                            .size(11.5)
                            .color(pal.accent_recover),
                    );
                }
            }

            ui.separator();

            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                if sector_bytes.is_empty() {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "请选择磁盘或镜像，然后点击“跳转”或“MBR (0)”查看原始扇区数据。",
                            "Select a disk or image and click 'Go' or 'MBR (0)' to inspect raw sectors.",
                        ))
                        .size(12.0)
                        .color(pal.text_muted),
                    );
                    return;
                }
                let base_offset = *current_sector * 512;
                for (row, chunk) in sector_bytes.chunks(16).enumerate() {
                    let addr = base_offset + (row as u64) * 16;
                    let mut hex_str = String::with_capacity(52);
                    for (i, b) in chunk.iter().enumerate() {
                        if i == 8 {
                            hex_str.push(' ');
                        }
                        hex_str.push_str(&format!("{:02X} ", b));
                    }
                    let ascii_str: String = chunk
                        .iter()
                        .map(|&b| if (0x20..=0x7E).contains(&b) { b as char } else { '.' })
                        .collect();
                    ui.label(
                        RichText::new(format!("{:010X}  {:<50}  {}", addr, hex_str, ascii_str))
                            .monospace()
                            .size(12.0)
                            .color(pal.text_primary),
                    );
                }
            });
        });

    load_sector
}

pub fn render_surface_scan_panel(
    ui: &mut egui::Ui,
    state: &SurfaceScanState,
    has_source: bool,
    lang: Language,
    pal: &Palette,
) -> (bool, bool) {
    let mut start_clicked = false;
    let mut stop_clicked = false;

    Frame::none()
        .fill(pal.bg_card)
        .rounding(Rounding::same(12.0))
        .stroke(Stroke::new(1.0_f32, pal.glass_highlight))
        .inner_margin(egui::Margin::same(16.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr(
                        lang,
                        "坏道检测与扇区表面扫描",
                        "Verify / Bad Sector Surface Scan",
                    ))
                    .size(15.0)
                    .strong()
                    .color(pal.text_primary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if state.is_running {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr(lang, "停止检测", "Stop Scan"))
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
                                RichText::new(tr(lang, "开始坏道检测", "Start Surface Scan"))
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
            ui.horizontal(|ui| {
                for (label, col) in [
                    (tr(lang, "极佳 (<10ms)", "Excellent (<10ms)"), Color32::from_rgb(16, 185, 129)),
                    (tr(lang, "良好 (<50ms)", "Good (<50ms)"), Color32::from_rgb(52, 211, 153)),
                    (tr(lang, "正常 (<150ms)", "Normal (<150ms)"), Color32::from_rgb(56, 189, 248)),
                    (tr(lang, "较慢 (<500ms)", "Slow (<500ms)"), Color32::from_rgb(245, 158, 11)),
                    (tr(lang, "严重 (>=500ms)", "Severe (>=500ms)"), Color32::from_rgb(249, 115, 22)),
                    (tr(lang, "损坏 / 错误", "Damaged / Error"), Color32::from_rgb(220, 38, 38)),
                ] {
                    let (r, _) =
                        ui.allocate_exact_size(Vec2::new(12.0, 12.0), egui::Sense::hover());
                    ui.painter().rect_filled(r, Rounding::same(2.0), col);
                    ui.label(RichText::new(label).size(11.0).color(pal.text_muted));
                    ui.add_space(6.0);
                }
            });

            ui.add_space(8.0);
            let frac = if state.total_blocks > 0 {
                (state.scanned_blocks as f32 / state.total_blocks as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            ui.add(
                egui::ProgressBar::new(frac)
                    .show_percentage()
                    .animate(state.is_running),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{}: {} / {}  |  {}: {}  |  {}: {:.2} ms  |  {:.1}s",
                    tr(lang, "已检测块", "Blocks"),
                    state.scanned_blocks,
                    state.total_blocks,
                    tr(lang, "错误", "Errors"),
                    state.error_sectors.len(),
                    tr(lang, "平均耗时", "Avg Latency"),
                    state.avg_ms,
                    state.elapsed_secs
                ))
                .size(11.5)
                .color(pal.text_muted),
            );

            ui.add_space(10.0);
            ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                if state.blocks.is_empty() {
                    ui.label(
                        RichText::new(tr(
                            lang,
                            "点击右上角“开始坏道检测”，对当前磁盘或镜像进行逐块读取健康度验证。",
                            "Click 'Start Surface Scan' to verify sector readability across the selected disk or image.",
                        ))
                        .size(12.0)
                        .color(pal.text_muted),
                    );
                    return;
                }

                let avail_w = ui.available_width().max(200.0);
                let cell = 14.0;
                let gap = 3.0;
                let cols = ((avail_w / (cell + gap)) as usize).max(10);

                for row_blocks in state.blocks.chunks(cols) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
                        for &b in row_blocks {
                            let col = match b {
                                SurfaceBlockHealth::Untested => pal.bg_canvas,
                                SurfaceBlockHealth::Excellent => Color32::from_rgb(16, 185, 129),
                                SurfaceBlockHealth::Good => Color32::from_rgb(52, 211, 153),
                                SurfaceBlockHealth::Normal => Color32::from_rgb(56, 189, 248),
                                SurfaceBlockHealth::Slow => Color32::from_rgb(245, 158, 11),
                                SurfaceBlockHealth::Severe => Color32::from_rgb(249, 115, 22),
                                SurfaceBlockHealth::Damaged => Color32::from_rgb(220, 38, 38),
                            };
                            let (r, _) =
                                ui.allocate_exact_size(Vec2::new(cell, cell), egui::Sense::hover());
                            ui.painter().rect_filled(r, Rounding::same(2.0), col);
                            ui.painter().rect_stroke(
                                r,
                                Rounding::same(2.0),
                                Stroke::new(0.5_f32, pal.border),
                            );
                        }
                    });
                }

                if !state.error_sectors.is_empty() {
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(tr(lang, "读取错误:", "Read Errors:"))
                            .size(12.0)
                            .strong()
                            .color(pal.danger),
                    );
                    for (blk, msg) in state.error_sectors.iter().take(50) {
                        ui.label(
                            RichText::new(format!("{} {}: {}", tr(lang, "块", "Block"), blk, msg))
                                .monospace()
                                .size(11.0)
                                .color(pal.danger),
                        );
                    }
                }
            });
        });

    (start_clicked, stop_clicked)
}
