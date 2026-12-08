mod browse_and_preview;
mod scan_worker;
mod sidebar;
mod top_bar;

use crate::disk::{get_block_device_size, list_disks};
use crate::i18n::{setup_cjk_fonts, tr, Language};
use crate::model::{
    DiskInfo, FileCategory, RecoveredFile, ScanMode, ScanProgress, ScanSource,
};
use crate::partition::{
    inspect_disk_layout, read_aligned_bytes, DiskLayout, PartitionEntry, PartitionStyle,
    SurfaceScanState,
};
use crate::platform::{
    check_full_disk_access, is_running_as_root, original_user_home, user_file_dialog,
};
use crate::recovery::create_sample_fat32_image;
use crate::theme::{apply_theme, Palette, ThemeMode};
use eframe::egui::{self, Frame, Stroke, TextureHandle};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkspaceTab {
    Browse,
    FileRecovery,
    PartitionRecovery,
    HexEditor,
    SurfaceScan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PreviewTab {
    Preview,
    Hex,
    Details,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MethodFilter {
    All,
    DeletedFs,
    Carved,
    TrashOrTemp,
}

pub(crate) struct SharedScanState {
    pub files: Vec<RecoveredFile>,
    pub progress: ScanProgress,
}

pub(crate) struct SharedPartitionScanState {
    pub is_running: bool,
    pub scanned: u64,
    pub total: u64,
    pub found: Vec<PartitionEntry>,
}

pub(crate) enum CachedPreview {
    Image {
        texture: TextureHandle,
        width: usize,
        height: usize,
    },
    Text(String),
    BinaryUnsupported(String),
    Error(String),
}

pub struct RescueDiskApp {
    pub(crate) language: Language,
    pub(crate) theme_mode: ThemeMode,
    pub(crate) active_tab: WorkspaceTab,
    pub(crate) show_preview_pane: bool,

    pub(crate) disks: Vec<DiskInfo>,
    pub(crate) opened_images: Vec<PathBuf>,
    pub(crate) opened_dirs: Vec<PathBuf>,
    pub(crate) selected_source: Option<ScanSource>,
    pub(crate) disk_layout: Option<DiskLayout>,
    pub(crate) selected_partition_idx: Option<usize>,
    pub(crate) manual_path_input: String,
    pub(crate) scan_mode: ScanMode,

    pub(crate) scan_state: Arc<Mutex<SharedScanState>>,
    pub(crate) stop_flag: Arc<AtomicBool>,

    pub(crate) part_scan_state: Arc<Mutex<SharedPartitionScanState>>,
    pub(crate) part_stop_flag: Arc<AtomicBool>,

    pub(crate) hex_sector_input: String,
    pub(crate) hex_current_sector: u64,
    pub(crate) hex_sector_bytes: Vec<u8>,
    pub(crate) hex_error: Option<String>,

    pub(crate) surface_state: Arc<Mutex<SurfaceScanState>>,
    pub(crate) surface_stop_flag: Arc<AtomicBool>,

    pub(crate) category_filter: FileCategory,
    pub(crate) method_filter: MethodFilter,
    pub(crate) search_query: String,
    pub(crate) selected_tree_dir: Option<String>,
    pub(crate) show_dir_tree: bool,
    pub(crate) preserve_tree_structure: bool,
    pub(crate) active_file_id: Option<usize>,

    pub(crate) preview_tab: PreviewTab,
    pub(crate) preview_file_id: Option<usize>,
    pub(crate) preview_cache: Option<CachedPreview>,
    pub(crate) preview_hex_bytes: Vec<u8>,

    pub(crate) dest_dir: Option<PathBuf>,
    pub(crate) recovery_banner: Option<(bool, String, Option<PathBuf>)>,
    pub(crate) status_toast: Option<String>,

    pub(crate) has_root: bool,
    pub(crate) has_full_disk_access: bool,
    pub(crate) was_focused: bool,

    #[cfg(target_os = "macos")]
    native_menu: crate::macos_menu::native::NativeMacMenu,
}

impl RescueDiskApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let has_cjk_font = setup_cjk_fonts(&cc.egui_ctx);
        apply_theme(&cc.egui_ctx, ThemeMode::Dark);
        let disks = list_disks();
        let has_root = is_running_as_root();
        let has_full_disk_access = check_full_disk_access();
        let user_home = original_user_home();
        let default_dest = user_home
            .as_ref()
            .map(|h| {
                let desk = h.join("Desktop");
                if desk.is_dir() {
                    desk.join("Recovered_Files")
                } else {
                    h.join("Recovered_Files")
                }
            })
            .or_else(|| dirs::desktop_dir().map(|p| p.join("Recovered_Files")));

        let first_source = disks.first().cloned().map(ScanSource::Disk);
        let mut app = Self {
            language: if has_cjk_font { Language::Zh } else { Language::En },
            theme_mode: ThemeMode::Dark,
            active_tab: WorkspaceTab::Browse,
            show_preview_pane: true,
            disks,
            opened_images: Vec::new(),
            opened_dirs: Vec::new(),
            selected_source: None,
            disk_layout: None,
            selected_partition_idx: None,
            manual_path_input: String::new(),
            scan_mode: ScanMode::Combined,
            scan_state: Arc::new(Mutex::new(SharedScanState {
                files: Vec::new(),
                progress: ScanProgress::default(),
            })),
            stop_flag: Arc::new(AtomicBool::new(false)),
            part_scan_state: Arc::new(Mutex::new(SharedPartitionScanState {
                is_running: false,
                scanned: 0,
                total: 0,
                found: Vec::new(),
            })),
            part_stop_flag: Arc::new(AtomicBool::new(false)),
            hex_sector_input: "0".to_string(),
            hex_current_sector: 0,
            hex_sector_bytes: Vec::new(),
            hex_error: None,
            surface_state: Arc::new(Mutex::new(SurfaceScanState::default())),
            surface_stop_flag: Arc::new(AtomicBool::new(false)),
            category_filter: FileCategory::All,
            method_filter: MethodFilter::All,
            search_query: String::new(),
            selected_tree_dir: None,
            show_dir_tree: true,
            preserve_tree_structure: true,
            active_file_id: None,
            preview_tab: PreviewTab::Preview,
            preview_file_id: None,
            preview_cache: None,
            preview_hex_bytes: Vec::new(),
            dest_dir: default_dest,
            recovery_banner: None,
            status_toast: None,
            has_root,
            has_full_disk_access,
            was_focused: true,
            #[cfg(target_os = "macos")]
            native_menu: crate::macos_menu::native::NativeMacMenu::init(),
        };

        if let Some(src) = first_source {
            app.select_source(src);
        }
        app
    }

    pub(crate) fn select_source(&mut self, src: ScanSource) {
        self.selected_source = Some(src.clone());
        self.selected_partition_idx = None;
        self.hex_current_sector = 0;
        self.hex_sector_input = "0".to_string();

        match &src {
            ScanSource::Disk(d) => {
                let target = d
                    .raw_device_path
                    .as_ref()
                    .filter(|p| std::fs::File::open(p).is_ok())
                    .unwrap_or(&d.device_path);
                let layout = inspect_disk_layout(target, d.size_bytes);
                if !layout.partitions.is_empty() {
                    self.selected_partition_idx = Some(0);
                }
                self.disk_layout = Some(layout);
                self.load_hex_sector(0);
            }
            ScanSource::ImageFile(p) => {
                let sz = get_block_device_size(p);
                let layout = inspect_disk_layout(p, sz);
                if !layout.partitions.is_empty() {
                    self.selected_partition_idx = Some(0);
                }
                self.disk_layout = Some(layout);
                self.load_hex_sector(0);
            }
            ScanSource::Directory(_) => {
                self.disk_layout = Some(DiskLayout {
                    style: PartitionStyle::Unknown,
                    sector_size: 512,
                    total_sectors: 0,
                    total_bytes: 0,
                    partitions: Vec::new(),
                });
                self.hex_sector_bytes.clear();
                self.hex_error = Some(
                    tr(
                        self.language,
                        "扇区十六进制视图仅适用于物理磁盘或磁盘镜像文件。",
                        "Sector hex view applies to disks and image files.",
                    )
                    .to_string(),
                );
            }
        }
    }

    pub(crate) fn load_hex_sector(&mut self, sector: u64) {
        self.hex_current_sector = sector;
        self.hex_sector_input = sector.to_string();
        self.hex_error = None;
        let Some(src) = &self.selected_source else {
            self.hex_sector_bytes.clear();
            return;
        };
        if matches!(src, ScanSource::Directory(_)) {
            self.hex_sector_bytes.clear();
            self.hex_error = Some(
                tr(
                    self.language,
                    "当前选择的是目录，请选择物理磁盘或 .img 镜像文件。",
                    "Directory selected; choose a disk or .img file.",
                )
                .to_string(),
            );
            return;
        }
        let path = src.path();
        match read_aligned_bytes(&path, sector * 512, 512) {
            Ok(bytes) => {
                if bytes.is_empty() {
                    self.hex_sector_bytes.clear();
                    self.hex_error = Some(format!(
                        "{} {}",
                        tr(self.language, "扇区超出介质范围:", "Sector past end of media:"),
                        sector
                    ));
                } else {
                    self.hex_sector_bytes = bytes;
                }
            }
            Err(e) => {
                self.hex_sector_bytes.clear();
                self.hex_error = Some(format!(
                    "{} {}: {}",
                    tr(self.language, "读取扇区失败", "Read error at sector"),
                    sector,
                    e
                ));
            }
        }
    }

    pub(crate) fn open_image_dialog(&mut self) {
        if let Some(path) = user_file_dialog()
            .add_filter("Disk Images", &["img", "dd", "raw", "iso", "dmg", "vhd"])
            .pick_file()
        {
            if !self.opened_images.contains(&path) {
                self.opened_images.push(path.clone());
            }
            self.select_source(ScanSource::ImageFile(path.clone()));
            self.status_toast = Some(format!(
                "{}: {}",
                tr(self.language, "已打开磁盘镜像", "Opened disk image"),
                path.display()
            ));
        }
    }

    pub(crate) fn open_folder_dialog(&mut self) {
        if let Some(dir) = user_file_dialog().pick_folder() {
            if !self.opened_dirs.contains(&dir) {
                self.opened_dirs.push(dir.clone());
            }
            self.select_source(ScanSource::Directory(dir.clone()));
            self.status_toast = Some(format!(
                "{}: {}",
                tr(self.language, "已打开目录", "Opened folder"),
                dir.display()
            ));
        }
    }

    pub(crate) fn generate_sample_image(&mut self) {
        if let Some(path) = user_file_dialog()
            .set_file_name("sample_recovery_disk.img")
            .add_filter("Disk Image", &["img"])
            .save_file()
        {
            match create_sample_fat32_image(&path) {
                Ok(()) => {
                    if !self.opened_images.contains(&path) {
                        self.opened_images.push(path.clone());
                    }
                    self.select_source(ScanSource::ImageFile(path.clone()));
                    self.status_toast = Some(format!(
                        "{}: {}",
                        tr(self.language, "已生成示例 FAT32 镜像", "Created sample FAT32 image at"),
                        path.display()
                    ));
                }
                Err(e) => {
                    self.status_toast = Some(format!(
                        "{}: {}",
                        tr(self.language, "创建示例镜像失败", "Failed to create sample image"),
                        e
                    ));
                }
            }
        }
    }
}

impl eframe::App for RescueDiskApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(target_os = "macos")]
        {
            use crate::macos_menu::native::NativeMenuAction;
            for act in self.native_menu.poll_actions() {
                match act {
                    NativeMenuAction::OpenImage => self.open_image_dialog(),
                    NativeMenuAction::OpenFolder => self.open_folder_dialog(),
                    NativeMenuAction::GenerateSample => self.generate_sample_image(),
                    NativeMenuAction::RefreshDisks => {
                        self.disks = list_disks();
                        if let Some(src) = self.selected_source.clone() {
                            self.select_source(src);
                        }
                    }
                    NativeMenuAction::StartScan => self.start_scan(ctx),
                    NativeMenuAction::RecoverSelected => self.recover_selected_files(),
                    NativeMenuAction::TabBrowse => self.active_tab = WorkspaceTab::Browse,
                    NativeMenuAction::TabFileRecovery => self.active_tab = WorkspaceTab::FileRecovery,
                    NativeMenuAction::TabPartitionRecovery => {
                        self.active_tab = WorkspaceTab::PartitionRecovery
                    }
                    NativeMenuAction::TabHexEditor => {
                        self.active_tab = WorkspaceTab::HexEditor;
                        self.load_hex_sector(self.hex_current_sector);
                    }
                    NativeMenuAction::TabSurfaceScan => self.active_tab = WorkspaceTab::SurfaceScan,
                    NativeMenuAction::ToggleTheme => {
                        self.theme_mode = match self.theme_mode {
                            ThemeMode::Dark => ThemeMode::Light,
                            ThemeMode::Light => ThemeMode::Dark,
                        };
                        apply_theme(ctx, self.theme_mode);
                    }
                    NativeMenuAction::ToggleLanguage => {
                        self.language = self.language.toggle();
                    }
                    NativeMenuAction::TogglePreview => {
                        self.show_preview_pane = !self.show_preview_pane;
                    }
                }
            }
        }

        let pal = Palette::for_mode(self.theme_mode);

        let is_focused = ctx.input(|i| i.focused);
        if is_focused && !self.was_focused {
            let new_root = is_running_as_root();
            let new_fda = check_full_disk_access();
            if new_root != self.has_root || new_fda != self.has_full_disk_access {
                self.has_root = new_root;
                self.has_full_disk_access = new_fda;
                self.disks = list_disks();
            }
        }
        self.was_focused = is_focused;

        // Custom frameless window resize handles (all 8 edges/corners) when not maximized
        handle_frameless_window_resize(ctx);

        // Unified compact frameless titlebar + tabs + window controls (no thick OS forehead!)
        egui::TopBottomPanel::top("dg_unified_titlebar")
            .min_height(40.0)
            .frame(
                Frame::none()
                    .fill(pal.bg_sidebar)
                    .inner_margin(egui::Margin::symmetric(10.0, 5.0))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                self.render_unified_frameless_header(ui, ctx, &pal);
            });

        egui::TopBottomPanel::top("dg_toolbar")
            .min_height(34.0)
            .frame(
                Frame::none()
                    .fill(pal.bg_canvas)
                    .inner_margin(egui::Margin::symmetric(12.0, 4.0))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                self.render_toolbar(ui, ctx, &pal);
            });

        self.render_bottom_bar(ctx, &pal);

        egui::SidePanel::left("dg_left_tree")
            .default_width(275.0)
            .min_width(220.0)
            .frame(
                Frame::none()
                    .fill(pal.bg_sidebar)
                    .inner_margin(egui::Margin::same(10.0))
                    .stroke(Stroke::new(1.0_f32, pal.border)),
            )
            .show(ctx, |ui| {
                self.render_left_tree(ui, ctx, &pal);
            });

        if self.show_preview_pane {
            egui::SidePanel::right("dg_right_preview")
                .default_width(350.0)
                .min_width(270.0)
                .frame(
                    Frame::none()
                        .fill(pal.bg_sidebar)
                        .inner_margin(egui::Margin::same(12.0))
                        .stroke(Stroke::new(1.0_f32, pal.border)),
                )
                .show(ctx, |ui| {
                    self.render_preview_pane(ui, ctx, &pal);
                });
        }

        egui::CentralPanel::default()
            .frame(
                Frame::none()
                    .fill(pal.bg_canvas)
                    .inner_margin(egui::Margin::same(12.0)),
            )
            .show(ctx, |ui| {
                self.render_center_workbench(ui, ctx, &pal);
            });
    }
}

/// Custom 8-direction edge & corner resize handles for frameless windows (`.with_decorations(false)`).
fn handle_frameless_window_resize(ctx: &egui::Context) {
    let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if is_maximized {
        return;
    }
    let screen = ctx.screen_rect();
    let edge = 6.0_f32;
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };

    let near_left = pos.x <= screen.left() + edge;
    let near_right = pos.x >= screen.right() - edge;
    let near_top = pos.y <= screen.top() + edge;
    let near_bottom = pos.y >= screen.bottom() - edge;

    let (dir, cursor) = match (near_left, near_right, near_top, near_bottom) {
        (true, _, true, _) => (
            Some(egui::ResizeDirection::NorthWest),
            Some(egui::CursorIcon::ResizeNwSe),
        ),
        (_, true, true, _) => (
            Some(egui::ResizeDirection::NorthEast),
            Some(egui::CursorIcon::ResizeNeSw),
        ),
        (true, _, _, true) => (
            Some(egui::ResizeDirection::SouthWest),
            Some(egui::CursorIcon::ResizeNeSw),
        ),
        (_, true, _, true) => (
            Some(egui::ResizeDirection::SouthEast),
            Some(egui::CursorIcon::ResizeNwSe),
        ),
        (true, _, _, _) => (
            Some(egui::ResizeDirection::West),
            Some(egui::CursorIcon::ResizeHorizontal),
        ),
        (_, true, _, _) => (
            Some(egui::ResizeDirection::East),
            Some(egui::CursorIcon::ResizeHorizontal),
        ),
        (_, _, true, _) => (
            Some(egui::ResizeDirection::North),
            Some(egui::CursorIcon::ResizeVertical),
        ),
        (_, _, _, true) => (
            Some(egui::ResizeDirection::South),
            Some(egui::CursorIcon::ResizeVertical),
        ),
        _ => (None, None),
    };

    if let Some(c) = cursor {
        ctx.set_cursor_icon(c);
    }
    if let Some(d) = dir {
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(d));
        }
    }
}
