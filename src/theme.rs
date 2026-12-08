use eframe::egui::{self, Color32, Rounding, Stroke, Visuals};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Debug, Clone)]
pub struct Palette {
    pub bg_canvas: Color32,
    pub bg_sidebar: Color32,
    pub bg_card: Color32,
    pub bg_card_hover: Color32,
    pub bg_input: Color32,
    pub bg_row_selected: Color32,
    pub border: Color32,
    pub glass_highlight: Color32,
    pub text_primary: Color32,
    pub text_muted: Color32,
    pub primary: Color32,
    pub accent_recover: Color32,
    pub warning: Color32,
    pub danger: Color32,
    pub badge_image: Color32,
    pub badge_text: Color32,
    pub badge_doc: Color32,
    pub badge_archive: Color32,
    pub badge_media: Color32,
}

impl Palette {
    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            // ui-ux-pro-max Dark Mode (OLED/Obsidian hierarchy, zero #FFFFFF backgrounds, 7:1+ text contrast)
            ThemeMode::Dark => Self {
                bg_canvas: Color32::from_rgb(18, 19, 22),       // #121316
                bg_sidebar: Color32::from_rgb(24, 26, 32),      // #181A20
                bg_card: Color32::from_rgb(32, 35, 43),         // #20232B
                bg_card_hover: Color32::from_rgb(44, 48, 60),   // #2C303C
                bg_input: Color32::from_rgb(16, 18, 22),        // #101216
                bg_row_selected: Color32::from_rgb(30, 58, 110), // #1E3A6E
                border: Color32::from_rgb(46, 51, 64),          // #2E3340
                glass_highlight: Color32::from_rgb(60, 67, 84), // #3C4354
                text_primary: Color32::from_rgb(241, 245, 249), // #F1F5F9
                text_muted: Color32::from_rgb(148, 163, 184),   // #94A3B8
                primary: Color32::from_rgb(37, 99, 235),        // #2563EB
                accent_recover: Color32::from_rgb(16, 185, 129), // #10B981
                warning: Color32::from_rgb(245, 158, 11),       // #F59E0B
                danger: Color32::from_rgb(220, 38, 38),         // #DC2626
                badge_image: Color32::from_rgb(167, 139, 250),
                badge_text: Color32::from_rgb(56, 189, 248),
                badge_doc: Color32::from_rgb(245, 158, 11),
                badge_archive: Color32::from_rgb(244, 114, 182),
                badge_media: Color32::from_rgb(16, 185, 129),
            },
            // ui-ux-pro-max Minimalism & Swiss Light Mode
            ThemeMode::Light => Self {
                bg_canvas: Color32::from_rgb(248, 250, 252),    // #F8FAFC
                bg_sidebar: Color32::from_rgb(241, 245, 249),   // #F1F5F9
                bg_card: Color32::from_rgb(255, 255, 255),      // #FFFFFF
                bg_card_hover: Color32::from_rgb(233, 239, 248), // #E9EFF8
                bg_input: Color32::from_rgb(255, 255, 255),     // #FFFFFF
                bg_row_selected: Color32::from_rgb(219, 234, 254), // #DBEAFE
                border: Color32::from_rgb(226, 232, 240),       // #E2E8F0
                glass_highlight: Color32::from_rgb(203, 213, 225), // #CBD5E1
                text_primary: Color32::from_rgb(30, 41, 59),    // #1E293B
                text_muted: Color32::from_rgb(71, 85, 105),     // #475569
                primary: Color32::from_rgb(37, 99, 235),        // #2563EB
                accent_recover: Color32::from_rgb(5, 150, 105), // #059669
                warning: Color32::from_rgb(234, 88, 12),        // #EA580C
                danger: Color32::from_rgb(220, 38, 38),         // #DC2626
                badge_image: Color32::from_rgb(124, 58, 237),
                badge_text: Color32::from_rgb(2, 132, 199),
                badge_doc: Color32::from_rgb(217, 119, 6),
                badge_archive: Color32::from_rgb(219, 39, 119),
                badge_media: Color32::from_rgb(5, 150, 105),
            },
        }
    }
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) -> Palette {
    let pal = Palette::for_mode(mode);
    let mut style = (*ctx.style()).clone();
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };

    visuals.dark_mode = mode == ThemeMode::Dark;
    visuals.panel_fill = pal.bg_canvas;
    visuals.window_fill = pal.bg_card;
    visuals.window_stroke = Stroke::new(1.0_f32, pal.glass_highlight);
    visuals.window_rounding = Rounding::same(12.0);
    visuals.extreme_bg_color = pal.bg_input;
    visuals.faint_bg_color = pal.bg_sidebar;
    visuals.striped = true;
    visuals.override_text_color = Some(pal.text_primary);

    // Noninteractive (glass cards, labels, separators)
    visuals.widgets.noninteractive.bg_fill = pal.bg_card;
    visuals.widgets.noninteractive.weak_bg_fill = pal.bg_sidebar;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    visuals.widgets.noninteractive.rounding = Rounding::same(8.0);

    // Inactive buttons, inputs
    visuals.widgets.inactive.bg_fill = pal.bg_card;
    visuals.widgets.inactive.weak_bg_fill = pal.bg_card;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, pal.border);
    visuals.widgets.inactive.rounding = Rounding::same(8.0);

    // Hovered
    visuals.widgets.hovered.bg_fill = pal.bg_card_hover;
    visuals.widgets.hovered.weak_bg_fill = pal.bg_card_hover;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, pal.primary);
    visuals.widgets.hovered.rounding = Rounding::same(8.0);

    // Active / Pressed
    visuals.widgets.active.bg_fill = pal.bg_row_selected;
    visuals.widgets.active.weak_bg_fill = pal.bg_row_selected;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.active.bg_stroke = Stroke::new(1.2_f32, pal.primary);
    visuals.widgets.active.rounding = Rounding::same(8.0);

    // Open menu / dropdown
    visuals.widgets.open.bg_fill = pal.bg_card_hover;
    visuals.widgets.open.weak_bg_fill = pal.bg_card_hover;
    visuals.widgets.open.fg_stroke = Stroke::new(1.0_f32, pal.text_primary);
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, pal.primary);
    visuals.widgets.open.rounding = Rounding::same(8.0);

    visuals.selection.bg_fill = pal.bg_row_selected;
    visuals.selection.stroke = Stroke::new(1.0_f32, pal.text_primary);

    style.visuals = visuals;
    // Generous spacing so CJK glyphs never clip or crowd
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size = egui::vec2(36.0, 26.0);

    // Explicitly pin egui 0.29's active Theme & style_of so macOS system Light mode
    // never overrides our Dark mode widgets with white button/TextEdit backgrounds!
    let egui_theme = match mode {
        ThemeMode::Dark => egui::Theme::Dark,
        ThemeMode::Light => egui::Theme::Light,
    };
    ctx.set_theme(egui_theme);
    ctx.set_style_of(egui_theme, style.clone());
    ctx.set_style(style);

    pal
}
