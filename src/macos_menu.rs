#[cfg(target_os = "macos")]
pub mod native {
    use muda::{
        accelerator::{Accelerator, Code, Modifiers},
        Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu,
    };

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum NativeMenuAction {
        OpenImage,
        OpenFolder,
        GenerateSample,
        RefreshDisks,
        StartScan,
        RecoverSelected,
        TabBrowse,
        TabFileRecovery,
        TabPartitionRecovery,
        TabHexEditor,
        TabSurfaceScan,
        ToggleTheme,
        ToggleLanguage,
        TogglePreview,
    }

    pub struct NativeMacMenu {
        _menu: Menu,
        open_image: MenuItem,
        open_folder: MenuItem,
        gen_sample: MenuItem,
        refresh_disks: MenuItem,
        start_scan: MenuItem,
        recover_selected: MenuItem,
        tab_browse: MenuItem,
        tab_file_rec: MenuItem,
        tab_part_rec: MenuItem,
        tab_hex: MenuItem,
        tab_surface: MenuItem,
        toggle_theme: MenuItem,
        toggle_lang: MenuItem,
        toggle_preview: MenuItem,
    }

    impl NativeMacMenu {
        pub fn init() -> Self {
            let menu = Menu::new();

            // App menu
            let app_menu = Submenu::new("RescueDisk", true);
            let _ = app_menu.append(&PredefinedMenuItem::about(Some("关于 RescueDisk"), None));
            let _ = app_menu.append(&PredefinedMenuItem::separator());
            let _ = app_menu.append(&PredefinedMenuItem::hide(Some("隐藏 RescueDisk")));
            let _ = app_menu.append(&PredefinedMenuItem::hide_others(Some("隐藏其他")));
            let _ = app_menu.append(&PredefinedMenuItem::show_all(Some("全部显示")));
            let _ = app_menu.append(&PredefinedMenuItem::separator());
            let _ = app_menu.append(&PredefinedMenuItem::quit(Some("退出 RescueDisk")));
            let _ = menu.append(&app_menu);

            // File menu
            let file_menu = Submenu::new("文件", true);
            let open_image = MenuItem::new(
                "打开磁盘镜像...",
                true,
                Some(Accelerator::new(Some(Modifiers::SUPER), Code::KeyO)),
            );
            let open_folder = MenuItem::new(
                "打开文件夹...",
                true,
                Some(Accelerator::new(
                    Some(Modifiers::SUPER | Modifiers::SHIFT),
                    Code::KeyO,
                )),
            );
            let gen_sample = MenuItem::new("生成示例 FAT32 镜像...", true, None);
            let recover_selected = MenuItem::new(
                "恢复已勾选文件...",
                true,
                Some(Accelerator::new(Some(Modifiers::SUPER), Code::KeyS)),
            );
            let _ = file_menu.append_items(&[
                &open_image,
                &open_folder,
                &PredefinedMenuItem::separator(),
                &gen_sample,
                &PredefinedMenuItem::separator(),
                &recover_selected,
            ]);
            let _ = menu.append(&file_menu);

            // Disk & Partition menu
            let disk_menu = Submenu::new("磁盘与分区", true);
            let refresh_disks = MenuItem::new(
                "刷新磁盘列表",
                true,
                Some(Accelerator::new(Some(Modifiers::SUPER), Code::KeyR)),
            );
            let start_scan = MenuItem::new(
                "开始恢复扫描",
                true,
                Some(Accelerator::new(Some(Modifiers::SUPER), Code::KeyF)),
            );
            let tab_part_rec = MenuItem::new("搜索丢失分区", true, None);
            let tab_hex = MenuItem::new("扇区十六进制编辑器", true, None);
            let tab_surface = MenuItem::new("坏道检测与表面扫描", true, None);
            let _ = disk_menu.append_items(&[
                &refresh_disks,
                &start_scan,
                &PredefinedMenuItem::separator(),
                &tab_part_rec,
                &tab_hex,
                &tab_surface,
            ]);
            let _ = menu.append(&disk_menu);

            // View & Settings menu
            let view_menu = Submenu::new("视图与设置", true);
            let tab_browse = MenuItem::new("分区与文件视图", true, None);
            let tab_file_rec = MenuItem::new("恢复文件向导", true, None);
            let toggle_theme = MenuItem::new("切换深色 / 浅色模式", true, None);
            let toggle_lang = MenuItem::new("切换语言 (中文 / English)", true, None);
            let toggle_preview = MenuItem::new("显示 / 隐藏预览面板", true, None);
            let _ = view_menu.append_items(&[
                &tab_browse,
                &tab_file_rec,
                &PredefinedMenuItem::separator(),
                &toggle_theme,
                &toggle_lang,
                &toggle_preview,
            ]);
            let _ = menu.append(&view_menu);

            // Window menu
            let win_menu = Submenu::new("窗口", true);
            let _ = win_menu.append(&PredefinedMenuItem::minimize(Some("最小化")));
            let _ = win_menu.append(&PredefinedMenuItem::fullscreen(Some("进入全屏")));
            let _ = menu.append(&win_menu);

            menu.init_for_nsapp();

            Self {
                _menu: menu,
                open_image,
                open_folder,
                gen_sample,
                refresh_disks,
                start_scan,
                recover_selected,
                tab_browse,
                tab_file_rec,
                tab_part_rec,
                tab_hex,
                tab_surface,
                toggle_theme,
                toggle_lang,
                toggle_preview,
            }
        }

        pub fn poll_actions(&self) -> Vec<NativeMenuAction> {
            let mut actions = Vec::new();
            while let Ok(ev) = MenuEvent::receiver().try_recv() {
                let id = ev.id;
                if id == self.open_image.id() {
                    actions.push(NativeMenuAction::OpenImage);
                } else if id == self.open_folder.id() {
                    actions.push(NativeMenuAction::OpenFolder);
                } else if id == self.gen_sample.id() {
                    actions.push(NativeMenuAction::GenerateSample);
                } else if id == self.refresh_disks.id() {
                    actions.push(NativeMenuAction::RefreshDisks);
                } else if id == self.start_scan.id() {
                    actions.push(NativeMenuAction::StartScan);
                } else if id == self.recover_selected.id() {
                    actions.push(NativeMenuAction::RecoverSelected);
                } else if id == self.tab_browse.id() {
                    actions.push(NativeMenuAction::TabBrowse);
                } else if id == self.tab_file_rec.id() {
                    actions.push(NativeMenuAction::TabFileRecovery);
                } else if id == self.tab_part_rec.id() {
                    actions.push(NativeMenuAction::TabPartitionRecovery);
                } else if id == self.tab_hex.id() {
                    actions.push(NativeMenuAction::TabHexEditor);
                } else if id == self.tab_surface.id() {
                    actions.push(NativeMenuAction::TabSurfaceScan);
                } else if id == self.toggle_theme.id() {
                    actions.push(NativeMenuAction::ToggleTheme);
                } else if id == self.toggle_lang.id() {
                    actions.push(NativeMenuAction::ToggleLanguage);
                } else if id == self.toggle_preview.id() {
                    actions.push(NativeMenuAction::TogglePreview);
                }
            }
            actions
        }
    }
}
