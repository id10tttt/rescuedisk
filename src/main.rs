mod app;
mod carver;
mod disk;
mod fs_scanner;
mod i18n;
mod macos_menu;
mod model;
mod partition;
mod platform;
mod recovery;
mod theme;
mod ui;

use app::RescueDiskApp;
use eframe::egui;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if let Some(pos) = args.iter().position(|a| a == "--make-sample") {
        let out = args.get(pos + 1).expect("Usage: --make-sample <out.img>");
        recovery::create_sample_fat32_image(std::path::Path::new(out)).expect("create sample failed");
        println!("Created sample FAT32 image: {}", out);
        return Ok(());
    }
    if let Some(pos) = args.iter().position(|a| a == "--scan-cli") {
        let source = args.get(pos + 1).expect("Usage: --scan-cli <source> [dest_dir]");
        let dest = args.get(pos + 2).map(std::path::PathBuf::from);
        run_cli_verification(std::path::Path::new(source), dest.as_deref());
        return Ok(());
    }

    if !args.iter().any(|a| a == "--no-elevate") && try_relaunch_elevated() {
        return Ok(());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RescueDisk — Disk Partition & Data Recovery")
            .with_inner_size([1420.0, 880.0])
            .with_min_inner_size([1024.0, 680.0]),
        ..Default::default()
    };

    eframe::run_native(
        "RescueDisk",
        options,
        Box::new(|cc| {
            egui_extras::install_image_loaders(&cc.egui_ctx);
            Ok(Box::new(RescueDiskApp::new(cc)))
        }),
    )
}

fn run_cli_verification(source: &std::path::Path, dest: Option<&std::path::Path>) {
    let stop = std::sync::atomic::AtomicBool::new(false);
    let size = disk::get_block_device_size(source);
    println!("Source: {} (size={} bytes)", source.display(), size);

    let fs_items = fs_scanner::scan_filesystem_deleted(source, 1, &stop, |_| {})
        .expect("FS scan failed");
    let next_id = fs_items.last().map(|f| f.id + 1).unwrap_or(1);
    let carved_items =
        carver::carve_signatures(source, next_id, &carver::CarveConfig::default(), &stop, |_, _, _| {})
            .expect("Carve scan failed");

    let all: Vec<model::RecoveredFile> = fs_items.into_iter().chain(carved_items).collect();
    println!("Total found: {}", all.len());
    for f in &all {
        println!(
            "  [{}] {} ({} bytes, {:?}, {:?}) - {}",
            f.extension, f.name, f.size, f.method, f.integrity, f.signature_info
        );
    }

    if let Some(d) = dest {
        let refs: Vec<&model::RecoveredFile> = all.iter().collect();
        let report = recovery::recover_files(&refs, d, Some(source));
        println!(
            "Recovered {} files ({} bytes), failed={}",
            report.succeeded,
            report.total_bytes,
            report.failed.len()
        );
    }
}

/// Request Administrator / root privileges at startup on macOS, Linux, and Windows
/// so raw block devices (/dev/rdisk*, /dev/sd*, \\.\PhysicalDrive*) are immediately readable.
fn try_relaunch_elevated() -> bool {
    #[cfg(target_os = "macos")]
    {
        use std::io::IsTerminal;
        let is_root = std::process::Command::new("id")
            .arg("-u")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
            .unwrap_or(false);
        if is_root {
            return false;
        }
        if let Ok(exe) = std::env::current_exe() {
            let orig_home = std::env::var("HOME").unwrap_or_default();
            let orig_user = std::env::var("USER").unwrap_or_default();

            // If launched from a Terminal/IDE, use `sudo` in-place so the elevated child
            // inherits the Terminal's Full Disk Access (osascript strips TCC inheritance!).
            if std::io::stdin().is_terminal() {
                if let Ok(status) = std::process::Command::new("sudo")
                    .arg(&exe)
                    .arg("--no-elevate")
                    .arg("--user-home")
                    .arg(&orig_home)
                    .arg("--user-name")
                    .arg(&orig_user)
                    .status()
                {
                    if status.success() {
                        return true;
                    }
                }
            }

            let script = format!(
                "do shell script \"'{}' --no-elevate --user-home '{}' --user-name '{}' > /dev/null 2>&1 &\" with administrator privileges",
                exe.display(),
                orig_home,
                orig_user
            );
            if let Ok(status) = std::process::Command::new("osascript")
                .arg("-e")
                .arg(&script)
                .status()
            {
                return status.success();
            }
        }
        false
    }
    #[cfg(target_os = "linux")]
    {
        let is_root = std::process::Command::new("id")
            .arg("-u")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
            .unwrap_or(false);
        if is_root {
            return false;
        }
        if let Ok(exe) = std::env::current_exe() {
            let orig_home = std::env::var("HOME").unwrap_or_default();
            let orig_user = std::env::var("USER").unwrap_or_default();
            let mut cmd = std::process::Command::new("pkexec");
            cmd.arg("env");
            for var in [
                "DISPLAY",
                "WAYLAND_DISPLAY",
                "WAYLAND_SOCKET",
                "XAUTHORITY",
                "XDG_RUNTIME_DIR",
                "DBUS_SESSION_BUS_ADDRESS",
                "QT_QPA_PLATFORM",
                "GDK_BACKEND",
            ] {
                if let Ok(val) = std::env::var(var) {
                    if !val.is_empty() {
                        cmd.arg(format!("{}={}", var, val));
                    }
                }
            }
            if let Ok(status) = cmd
                .arg(exe)
                .arg("--no-elevate")
                .arg("--user-home")
                .arg(&orig_home)
                .arg("--user-name")
                .arg(&orig_user)
                .status()
            {
                return status.success();
            }
        }
        false
    }
    #[cfg(target_os = "windows")]
    {
        let is_admin = std::process::Command::new("net")
            .args(["session"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if is_admin {
            return false;
        }
        if let Ok(exe) = std::env::current_exe() {
            let ps = format!(
                "Start-Process -FilePath '{}' -ArgumentList '--no-elevate' -Verb RunAs",
                exe.display()
            );
            if let Ok(status) = std::process::Command::new("powershell")
                .args(["-NoProfile", "-Command", &ps])
                .status()
            {
                return status.success();
            }
        }
        false
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::carver::{carve_signatures, CarveConfig};
    use crate::fs_scanner::{scan_directory_deleted, scan_filesystem_deleted};
    use crate::recovery::{create_sample_fat32_image, read_preview_bytes, recover_files};
    use std::sync::atomic::AtomicBool;

    #[test]
    fn test_fat32_deleted_and_carving_and_preview_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("test_disk.img");
        create_sample_fat32_image(&img_path).unwrap();

        let stop = AtomicBool::new(false);

        // 1. Test FAT32 deleted entry scanner
        let fat_items = scan_filesystem_deleted(&img_path, 1, &stop, |_| {}).unwrap();
        assert!(
            fat_items.len() >= 3,
            "Expected at least 3 FAT32 deleted entries, got {}",
            fat_items.len()
        );

        // Verify PNG preview bytes decode as valid image
        let png_item = fat_items
            .iter()
            .find(|f| f.extension == "png")
            .expect("Expected deleted PNG");
        let png_bytes = read_preview_bytes(png_item, 1024 * 1024).unwrap();
        let decoded = image::load_from_memory(&png_bytes).expect("PNG should decode cleanly");
        assert_eq!(decoded.width(), 96);
        assert_eq!(decoded.height(), 96);

        // Verify TXT preview bytes
        let txt_item = fat_items
            .iter()
            .find(|f| f.extension == "txt")
            .expect("Expected deleted TXT");
        let txt_bytes = read_preview_bytes(txt_item, 64 * 1024).unwrap();
        let txt_str = String::from_utf8(txt_bytes).unwrap();
        assert!(txt_str.contains("RescueDisk Studio"));

        // 2. Test PhotoRec signature carving
        let cfg = CarveConfig::default();
        let carved = carve_signatures(&img_path, 100, &cfg, &stop, |_, _, _| {}).unwrap();
        assert!(
            carved.iter().any(|f| f.extension == "bmp"),
            "Expected carved BMP image"
        );
        assert!(
            carved.iter().any(|f| f.extension == "md"),
            "Expected carved Markdown text"
        );

        // 3. Test recovery to destination folder
        let out_dir = dir.path().join("recovered");
        let to_recover: Vec<&model::RecoveredFile> = fat_items.iter().collect();
        let report = recover_files(&to_recover, &out_dir, Some(&img_path));
        assert_eq!(report.succeeded, fat_items.len());
        assert!(report.failed.is_empty());
        assert!(out_dir.join(&png_item.name).exists());
    }

    #[test]
    fn test_directory_trash_and_backup_scan() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join(".Trash");
        std::fs::create_dir_all(&trash).unwrap();
        std::fs::write(trash.join("deleted_note.txt"), b"hello from trash").unwrap();
        std::fs::write(dir.path().join("draft.txt.bak"), b"backup text").unwrap();

        let stop = AtomicBool::new(false);
        let found = scan_directory_deleted(dir.path(), 1, &stop, |_| {});
        assert_eq!(found.len(), 2);
        assert!(found.iter().any(|f| f.name == "deleted_note.txt"));
        assert!(found.iter().any(|f| f.name == "draft.txt.bak"));
    }

    #[test]
    fn test_linux_and_windows_disk_parsers() {
        let lsblk_sample = r#"NAME="sda" PATH="/dev/sda" SIZE="500107862016" FSTYPE="" MOUNTPOINT="" TRAN="sata" RM="0" MODEL="Samsung SSD 860"
NAME="sda1" PATH="/dev/sda1" SIZE="500105249280" FSTYPE="ext4" MOUNTPOINT="/" TRAN="sata" RM="0" MODEL=""
NAME="sdb1" PATH="/dev/sdb1" SIZE="32000000000" FSTYPE="vfat" MOUNTPOINT="/media/usb" TRAN="usb" RM="1" MODEL="SanDisk Ultra""#;

        let linux_disks = disk::parse_lsblk_pairs(lsblk_sample);
        assert_eq!(linux_disks.len(), 3);
        assert_eq!(linux_disks[1].fs_type, "ext4");
        assert!(!linux_disks[1].is_external);
        assert!(linux_disks[2].is_external);
        assert_eq!(linux_disks[2].protocol, "USB");

        let win_logical = "C:|System|NTFS|512110190592|3\nD:|USB_DRIVE|FAT32|15999991808|2\n";
        let win_l_disks = disk::parse_windows_logical_disks(win_logical);
        assert_eq!(win_l_disks.len(), 2);
        assert_eq!(win_l_disks[0].fs_type, "NTFS");
        assert!(!win_l_disks[0].is_external);
        assert!(win_l_disks[1].is_external);
        assert_eq!(win_l_disks[1].fs_type, "FAT32");

        let win_phys = r"\\.\PHYSICALDRIVE0|NVMe Samsung SSD|SCSI|512110190592|Fixed hard disk media";
        let win_p_disks = disk::parse_windows_physical_disks(win_phys);
        assert_eq!(win_p_disks.len(), 1);
        assert_eq!(win_p_disks[0].name, "NVMe Samsung SSD");
    }

    #[test]
    fn test_partially_overwritten_carving() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("overwritten.img");
        let mut raw = vec![0u8; 64 * 1024];

        // Real 128x128 noisy PNG (~25 KB) at offset 4096, overwritten at offset 6144 by a real 16x16 JPEG
        let png_img = image::RgbImage::from_fn(128, 128, |x, y| {
            image::Rgb([
                ((x * 37 + y * 13) % 255) as u8,
                ((x * 19 + y * 53) % 255) as u8,
                ((x * 7 + y * 29) % 255) as u8,
            ])
        });
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgb8(png_img)
            .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .unwrap();
        assert!(png_bytes.len() > 2048);
        raw[4096..4096 + 2048].copy_from_slice(&png_bytes[..2048]);

        let jpg_img = image::RgbImage::from_fn(16, 16, |x, y| {
            image::Rgb([200, (x * 16) as u8, (y * 16) as u8])
        });
        let mut jpg_bytes = Vec::new();
        image::DynamicImage::ImageRgb8(jpg_img)
            .write_to(&mut std::io::Cursor::new(&mut jpg_bytes), image::ImageFormat::Jpeg)
            .unwrap();
        raw[6144..6144 + jpg_bytes.len()].copy_from_slice(&jpg_bytes);

        // Also inject fake binary garbage with FF D8 FF E0 ... FF D9 at 16384 — must NOT be carved!
        raw[16384..16388].copy_from_slice(&[0xFF, 0xD8, 0xFF, 0xE0]);
        raw[16388..17000].fill(0x55);
        raw[17000..17002].copy_from_slice(&[0xFF, 0xD9]);

        std::fs::write(&img_path, &raw).unwrap();

        let stop = AtomicBool::new(false);
        let carved = carve_signatures(&img_path, 1, &CarveConfig::default(), &stop, |_, _, _| {}).unwrap();
        let png = carved.iter().find(|f| f.extension == "png").expect("Partial PNG should still be carved");
        assert_eq!(png.integrity, model::Integrity::Partial);

        let jpgs: Vec<_> = carved.iter().filter(|f| f.extension == "jpg").collect();
        assert_eq!(jpgs.len(), 1, "Only the real decodable JPEG should be carved (garbage rejected)");
        assert_eq!(jpgs[0].integrity, model::Integrity::Good);
    }

    #[test]
    fn test_partition_layout_lost_search_hex_and_surface_scan() {
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("sample_dg.img");
        recovery::create_sample_fat32_image(&img_path).unwrap();

        // 1. Superfloppy FAT32 layout inspection
        let layout = partition::inspect_disk_layout(&img_path, 0);
        assert_eq!(layout.style, partition::PartitionStyle::Superfloppy);
        assert_eq!(layout.partitions.len(), 1);
        assert_eq!(layout.partitions[0].fs_type, "FAT32");

        // 2. Sector 0 Hex read (0x55AA boot signature)
        let sec0 = partition::read_aligned_bytes(&img_path, 0, 512).unwrap();
        assert_eq!(sec0.len(), 512);
        assert_eq!(sec0[510], 0x55);
        assert_eq!(sec0[511], 0xAA);

        // 3. Lost partition search discovers the FAT32 VBR
        let stop = AtomicBool::new(false);
        let found = partition::search_lost_partitions(&img_path, 0, &stop, |_, _, _| {}).unwrap();
        assert!(!found.is_empty());
        assert_eq!(found[0].fs_type, "FAT32");

        // 4. Surface scan verifies blocks without errors
        let mut ok_blocks = 0usize;
        partition::run_surface_scan(&img_path, 0, 16, &stop, |_idx, health, err, _ms| {
            assert!(err.is_none());
            assert_ne!(health, partition::SurfaceBlockHealth::Damaged);
            ok_blocks += 1;
        });
        assert_eq!(ok_blocks, 16);
    }

    #[test]
    fn test_jpeg_exif_carving_and_truncated_jpeg_repair() {
        // 1. Create a real 128x128 noisy JPEG in memory so scan data is substantial
        let img = image::RgbImage::from_fn(128, 128, |x, y| {
            image::Rgb([
                ((x * 37 + y * 13) % 255) as u8,
                ((x * 19 + y * 53) % 255) as u8,
                ((x * 7 + y * 29) % 255) as u8,
            ])
        });
        let mut valid_jpg = Vec::new();
        image::DynamicImage::ImageRgb8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut valid_jpg),
                image::ImageFormat::Jpeg,
            )
            .unwrap();

        // 2. Inject an APP1 EXIF segment containing a valid embedded thumbnail, then truncate
        // right after APP1 (before main SOS) — this reproduces "Not enough bytes, expected 1 but found 0".
        let mut exif_jpg = Vec::new();
        exif_jpg.extend_from_slice(&valid_jpg[..2]); // FF D8
        let mut app1_payload = b"Exif\0\0".to_vec();
        app1_payload.extend_from_slice(&valid_jpg); // Valid embedded JPEG thumbnail
        let seg_len = (app1_payload.len() + 2) as u16;
        exif_jpg.extend_from_slice(&[0xFF, 0xE1]);
        exif_jpg.extend_from_slice(&seg_len.to_be_bytes());
        exif_jpg.extend_from_slice(&app1_payload);
        let after_app1 = exif_jpg.len();
        exif_jpg.extend_from_slice(&valid_jpg[2..]);

        // Truncated inside/just after APP1 (e.g. if old carver stopped at EXIF thumbnail's FF D9)
        let truncated_at_exif = &exif_jpg[..after_app1];
        assert!(image::load_from_memory(truncated_at_exif).is_err());

        let repaired = recovery::repair_jpeg_bytes(truncated_at_exif)
            .expect("Should salvage embedded thumbnail when main JPEG is truncated at EXIF");
        assert!(
            image::load_from_memory(&repaired).is_ok(),
            "Repaired JPEG must decode cleanly"
        );

        let dir = tempfile::tempdir().unwrap();
        let disk_path = dir.path().join("exif_test.img");
        let mut disk = vec![0u8; 64 * 1024];
        disk[4096..4096 + exif_jpg.len()].copy_from_slice(&exif_jpg);
        std::fs::write(&disk_path, &disk).unwrap();

        let stop = AtomicBool::new(false);
        let carved = carve_signatures(&disk_path, 1, &CarveConfig::default(), &stop, |_, _, _| {}).unwrap();
        let jpg = carved.iter().find(|f| f.extension == "jpg").expect("JPEG should be carved");
        assert_eq!(jpg.integrity, model::Integrity::Good);
        assert_eq!(
            jpg.size as usize,
            exif_jpg.len(),
            "Carved JPEG must not stop prematurely at EXIF thumbnail's FF D9"
        );
    }

    #[test]
    fn test_system_cjk_font_discovery() {
        let font = i18n::find_system_cjk_font_path();
        assert!(font.is_some(), "Should discover a system CJK font on host OS");
        assert!(font.unwrap().is_file());
    }

    #[test]
    fn test_structured_recovery_preserves_directory_tree() {
        let dir = tempfile::tempdir().unwrap();
        let out_dir = dir.path().join("recovered");

        let item1 = model::RecoveredFile {
            id: 1,
            name: "report.txt".to_string(),
            extension: "txt".to_string(),
            category: model::FileCategory::Document,
            size: 11,
            offset: 0,
            method: model::RecoveryMethod::DeletedNtfs,
            integrity: model::Integrity::Good,
            modified_time: None,
            signature_info: "NTFS".to_string(),
            original_path: "/Users/Alice/Documents/report.txt".to_string(),
            location: model::DataLocation::ResidentBytes(b"hello world".to_vec()),
            selected: true,
        };
        let refs = vec![&item1];
        let report = recovery::recover_files_with_options(&refs, &out_dir, None, true);
        assert_eq!(report.succeeded, 1);
        let expected = out_dir.join("Users/Alice/Documents/report.txt");
        assert!(expected.is_file(), "Structured path should exist at {:?}", expected);
        assert_eq!(std::fs::read(expected).unwrap(), b"hello world");
    }

    #[test]
    fn test_carver_7z_and_ooxml_signatures() {
        let dir = tempfile::tempdir().unwrap();
        let disk_path = dir.path().join("carve_ext.img");
        let mut disk = vec![0u8; 64 * 1024];

        // Synthetic 7z header at offset 4096: next_hdr_off=64, next_hdr_size=16 => total 112 bytes
        let mut hdr_7z = [0u8; 32];
        hdr_7z[..6].copy_from_slice(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]);
        hdr_7z[12..20].copy_from_slice(&64u64.to_le_bytes());
        hdr_7z[20..28].copy_from_slice(&16u64.to_le_bytes());
        disk[4096..4096 + 32].copy_from_slice(&hdr_7z);

        // Synthetic OOXML docx (ZIP with word/ and EOCD) at offset 8192
        let mut zip = vec![0u8; 64];
        zip[..4].copy_from_slice(&[0x50, 0x4B, 0x03, 0x04]);
        zip[30..43].copy_from_slice(b"word/doc.xml ");
        zip[42..46].copy_from_slice(&[0x50, 0x4B, 0x05, 0x06]); // EOCD at 42..64 (22 bytes)
        disk[8192..8192 + zip.len()].copy_from_slice(&zip);

        std::fs::write(&disk_path, &disk).unwrap();
        let stop = AtomicBool::new(false);
        let carved = carve_signatures(&disk_path, 1, &CarveConfig::default(), &stop, |_, _, _| {}).unwrap();
        let f7z = carved.iter().find(|f| f.extension == "7z").expect("7z should be carved");
        assert_eq!(f7z.size, 112);
        let fdocx = carved.iter().find(|f| f.extension == "docx").expect("docx should be carved");
        assert_eq!(fdocx.category, model::FileCategory::Document);
    }

    #[test]
    fn test_egui_horizontal_frame_dir_tree_layout_no_panic() {
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    egui::Frame::none().show(ui, |ui| {
                        ui.vertical(|ui| {
                            egui::ScrollArea::both().show(ui, |ui| {
                                ui.vertical(|ui| {
                                    egui::collapsing_header::CollapsingState::load_with_default_open(
                                        ui.ctx(),
                                        ui.make_persistent_id("/Users/Alice"),
                                        true,
                                    )
                                    .show_header(ui, |ui| {
                                        let _ = ui.selectable_label(false, "Alice");
                                    })
                                    .body(|ui| {
                                        let _ = ui.selectable_label(false, "Documents");
                                    });
                                });
                            });
                        });
                    });
                });
            });
        });
    }

    #[test]
    fn test_parallel_carving_across_slices() {
        let dir = tempfile::tempdir().unwrap();
        let disk_path = dir.path().join("parallel_17mb.img");
        let total = 17 * 1024 * 1024usize;
        let mut disk = vec![0u8; total];

        // Put a 7z header in slice 0 (offset 4096) and another in slice 1 (offset 16MB + 4096)
        let mut hdr1 = [0u8; 32];
        hdr1[..6].copy_from_slice(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]);
        hdr1[12..20].copy_from_slice(&64u64.to_le_bytes());
        hdr1[20..28].copy_from_slice(&16u64.to_le_bytes());
        disk[4096..4096 + 32].copy_from_slice(&hdr1);

        let off2 = 16 * 1024 * 1024 + 4096;
        disk[off2..off2 + 32].copy_from_slice(&hdr1);

        std::fs::write(&disk_path, &disk).unwrap();
        let stop = AtomicBool::new(false);
        let carved = carve_signatures(&disk_path, 1, &CarveConfig::default(), &stop, |_, _, _| {}).unwrap();
        let count_7z = carved.iter().filter(|f| f.extension == "7z").count();
        assert_eq!(count_7z, 2, "Both 7z files across parallel slices should be found");
    }

    #[test]
    fn test_ext4_dir_slack_and_jbd2_journal_recovery() {
        // Construct a minimal synthetic 4KB-block ext4 image with:
        // - Root inode #2 -> dir block 10 containing "Documents" (inode #12)
        // - Documents inode #12 -> dir block 11 containing live "keep.txt" (#13)
        //   whose rec_len spans slack space holding unlinked "secret_note.txt" (#14)
        // - Current inode #14 is zeroed (simulating Linux ext4 unlink clearing i_size/extents)
        // - Journal inode #8 -> blocks 20 (superblock), 21 (descriptor), 22 (saved inode table block)
        //   holding pre-unlink inode #14 pointing to data block 30 ("Recovered via ext4 journal!")
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("ext4_journal.img");
        let bs = 4096usize;
        let mut img = vec![0u8; 40 * bs];

        // Superblock at offset 1024
        let sb = &mut img[1024..1280];
        sb[0x00..0x04].copy_from_slice(&64u32.to_le_bytes()); // s_inodes_count
        sb[0x18..0x1C].copy_from_slice(&2u32.to_le_bytes()); // s_log_block_size = 2 => 4096
        sb[0x20..0x24].copy_from_slice(&1024u32.to_le_bytes()); // s_blocks_per_group
        sb[0x28..0x2C].copy_from_slice(&64u32.to_le_bytes()); // s_inodes_per_group
        sb[0x38..0x3A].copy_from_slice(&0xEF53u16.to_le_bytes()); // magic
        sb[0x58..0x5A].copy_from_slice(&256u16.to_le_bytes()); // s_inode_size

        // GDT at block 1 (offset 4096): inode_table_blk = 2
        img[bs + 8..bs + 12].copy_from_slice(&2u32.to_le_bytes());

        let write_inode = |buf: &mut [u8], ino: usize, mode: u16, size: u32, blk: u32| {
            let off = 2 * bs + (ino - 1) * 256;
            buf[off..off + 2].copy_from_slice(&mode.to_le_bytes());
            buf[off + 4..off + 8].copy_from_slice(&size.to_le_bytes());
            buf[off + 40..off + 44].copy_from_slice(&blk.to_le_bytes());
        };

        // Inode #2 (root dir -> block 10)
        write_inode(&mut img, 2, 0x41ED, 4096, 10);
        // Root dir block 10: "Documents" -> inode 12
        let d10 = 10 * bs;
        img[d10..d10 + 4].copy_from_slice(&12u32.to_le_bytes());
        img[d10 + 4..d10 + 6].copy_from_slice(&(bs as u16).to_le_bytes());
        img[d10 + 6] = 9;
        img[d10 + 7] = 2;
        img[d10 + 8..d10 + 17].copy_from_slice(b"Documents");

        // Inode #12 (Documents dir -> block 11)
        write_inode(&mut img, 12, 0x41ED, 4096, 11);
        // Block 11: live "keep.txt" (ino 13, rec_len covers whole block) + slack "secret_note.txt" (ino 14)
        let d11 = 11 * bs;
        img[d11..d11 + 4].copy_from_slice(&13u32.to_le_bytes());
        img[d11 + 4..d11 + 6].copy_from_slice(&(bs as u16).to_le_bytes());
        img[d11 + 6] = 8;
        img[d11 + 7] = 1;
        img[d11 + 8..d11 + 16].copy_from_slice(b"keep.txt");
        // Slack entry at +16
        img[d11 + 16..d11 + 20].copy_from_slice(&14u32.to_le_bytes());
        img[d11 + 20..d11 + 22].copy_from_slice(&32u16.to_le_bytes());
        img[d11 + 22] = 15;
        img[d11 + 23] = 1;
        img[d11 + 24..d11 + 39].copy_from_slice(b"secret_note.txt");

        // Inode #14 on disk is zeroed (unlinked!)
        // Inode #8 (journal) -> direct blocks 20, 21, 22
        let j_off = 2 * bs + (8 - 1) * 256;
        img[j_off..j_off + 2].copy_from_slice(&0x8180u16.to_le_bytes());
        img[j_off + 4..j_off + 8].copy_from_slice(&(3 * bs as u32).to_le_bytes());
        img[j_off + 40..j_off + 44].copy_from_slice(&20u32.to_le_bytes());
        img[j_off + 44..j_off + 48].copy_from_slice(&21u32.to_le_bytes());
        img[j_off + 48..j_off + 52].copy_from_slice(&22u32.to_le_bytes());

        // Journal block 20: JBD2 superblock
        img[20 * bs..20 * bs + 4].copy_from_slice(&[0xC0, 0x3B, 0x39, 0x98]);
        img[20 * bs + 4..20 * bs + 8].copy_from_slice(&4u32.to_be_bytes());
        // Journal block 21: JBD2 descriptor block pointing to physical inode table block 2
        img[21 * bs..21 * bs + 4].copy_from_slice(&[0xC0, 0x3B, 0x39, 0x98]);
        img[21 * bs + 4..21 * bs + 8].copy_from_slice(&1u32.to_be_bytes());
        // Tag at +12: target_blk = 2, flags = 0x02 (SAME_UUID) | 0x08 (LAST_TAG) = 0x0A
        img[21 * bs + 12..21 * bs + 16].copy_from_slice(&2u32.to_be_bytes());
        img[21 * bs + 18..21 * bs + 20].copy_from_slice(&0x0Au16.to_be_bytes());

        // Journal block 22: saved snapshot of inode table block 2 containing intact inode #14 -> block 30
        let saved_14 = 22 * bs + (14 - 1) * 256;
        let payload = b"Recovered via ext4 journal!";
        img[saved_14..saved_14 + 2].copy_from_slice(&0x81A4u16.to_le_bytes());
        img[saved_14 + 4..saved_14 + 8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        img[saved_14 + 40..saved_14 + 44].copy_from_slice(&30u32.to_le_bytes());
        img[30 * bs..30 * bs + payload.len()].copy_from_slice(payload);

        std::fs::write(&img_path, &img).unwrap();

        let stop = AtomicBool::new(false);
        let found = fs_scanner::scan_ext4_directory_deleted(
            &img_path,
            "/Documents",
            1,
            &stop,
            |_| {},
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "secret_note.txt");
        assert_eq!(found[0].original_path, "/Documents/secret_note.txt");
        let bytes = read_preview_bytes(&found[0], 64).unwrap();
        assert_eq!(&bytes, payload);
    }

    #[test]
    fn test_ext4_unallocated_block_group_recovery_when_journal_missing() {
        // Simulate real Linux `rm` on ext4 where:
        // - Inode #14 is completely zeroed on disk AND NOT in the journal at all
        // - Dir slack space still has "lost_report.txt" -> inode #14
        // - Block bitmap marks block 30 as FREE (bit 30 == 0), while block 30 still holds the UTF-8 payload
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("ext4_unalloc.img");
        let bs = 4096usize;
        let mut img = vec![0u8; 40 * bs];

        let sb = &mut img[1024..2048];
        sb[0x00..0x04].copy_from_slice(&64u32.to_le_bytes()); // s_inodes_count
        sb[0x04..0x08].copy_from_slice(&40u32.to_le_bytes()); // s_blocks_count_lo
        sb[0x18..0x1C].copy_from_slice(&2u32.to_le_bytes()); // s_log_block_size = 2 => 4096
        sb[0x20..0x24].copy_from_slice(&1024u32.to_le_bytes()); // s_blocks_per_group
        sb[0x28..0x2C].copy_from_slice(&64u32.to_le_bytes()); // s_inodes_per_group
        sb[0x38..0x3A].copy_from_slice(&0xEF53u16.to_le_bytes()); // magic
        sb[0x58..0x5A].copy_from_slice(&256u16.to_le_bytes()); // s_inode_size

        // GDT at block 1: block_bitmap_blk = 3, inode_table_blk = 4
        img[bs..bs + 4].copy_from_slice(&3u32.to_le_bytes());
        img[bs + 8..bs + 12].copy_from_slice(&4u32.to_le_bytes());

        // Block bitmap at block 3: mark blocks 0..29 allocated (1), block 30 FREE (0), 31..39 allocated (1)
        for b in 0..40usize {
            if b != 30 {
                img[3 * bs + b / 8] |= 1 << (b % 8);
            }
        }

        let write_inode = |buf: &mut [u8], ino: usize, mode: u16, size: u32, blk: u32| {
            let off = 4 * bs + (ino - 1) * 256;
            buf[off..off + 2].copy_from_slice(&mode.to_le_bytes());
            buf[off + 4..off + 8].copy_from_slice(&size.to_le_bytes());
            buf[off + 40..off + 44].copy_from_slice(&blk.to_le_bytes());
        };

        // Inode #2 (root -> block 10) -> "work" (#12)
        write_inode(&mut img, 2, 0x41ED, 4096, 10);
        let d10 = 10 * bs;
        img[d10..d10 + 4].copy_from_slice(&12u32.to_le_bytes());
        img[d10 + 4..d10 + 6].copy_from_slice(&(bs as u16).to_le_bytes());
        img[d10 + 6] = 4;
        img[d10 + 7] = 2;
        img[d10 + 8..d10 + 12].copy_from_slice(b"work");

        // Inode #12 ("work" -> block 11) -> live "a.txt" (#13) + slack "lost_report.txt" (#14)
        write_inode(&mut img, 12, 0x41ED, 4096, 11);
        let d11 = 11 * bs;
        img[d11..d11 + 4].copy_from_slice(&13u32.to_le_bytes());
        img[d11 + 4..d11 + 6].copy_from_slice(&(bs as u16).to_le_bytes());
        img[d11 + 6] = 5;
        img[d11 + 7] = 1;
        img[d11 + 8..d11 + 13].copy_from_slice(b"a.txt");
        // Slack entry at +16
        img[d11 + 16..d11 + 20].copy_from_slice(&14u32.to_le_bytes());
        img[d11 + 20..d11 + 22].copy_from_slice(&32u16.to_le_bytes());
        img[d11 + 22] = 15;
        img[d11 + 23] = 1;
        img[d11 + 24..d11 + 39].copy_from_slice(b"lost_report.txt");

        // Block 30 (FREE in bitmap): deleted UTF-8 text payload
        let payload = b"Deleted via rm on Linux ext4 - recovered from unallocated block group!";
        img[30 * bs..30 * bs + payload.len()].copy_from_slice(payload);

        std::fs::write(&img_path, &img).unwrap();

        let stop = AtomicBool::new(false);
        let (found, diag) = fs_scanner::scan_ext4_directory_deleted_with_diag(
            &img_path,
            "/work",
            1,
            &stop,
            |_| {},
        );
        assert!(diag.is_ext4 && diag.dir_resolved);
        assert!(diag.unallocated_blocks_scanned >= 1);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "lost_report.txt");
        assert_eq!(found[0].original_path, "/work/lost_report.txt");
        let bytes = read_preview_bytes(&found[0], 128).unwrap();
        assert_eq!(&bytes, payload);
    }

    #[test]
    fn test_ext4_jbd2_csum_v3_chronological_ring_order() {
        // Verify that jbd2 csum_v3 (16-byte tags) replays transactions in h_sequence order
        // even when a newer transaction (seq=10) sits BEFORE an older transaction (seq=5) in the ring.
        let dir = tempfile::tempdir().unwrap();
        let img_path = dir.path().join("ext4_csum_v3.img");
        let bs = 4096usize;
        let mut img = vec![0u8; 40 * bs];

        let sb = &mut img[1024..2048];
        sb[0x00..0x04].copy_from_slice(&64u32.to_le_bytes());
        sb[0x04..0x08].copy_from_slice(&40u32.to_le_bytes());
        sb[0x18..0x1C].copy_from_slice(&2u32.to_le_bytes());
        sb[0x20..0x24].copy_from_slice(&1024u32.to_le_bytes());
        sb[0x28..0x2C].copy_from_slice(&64u32.to_le_bytes());
        sb[0x38..0x3A].copy_from_slice(&0xEF53u16.to_le_bytes());
        sb[0x58..0x5A].copy_from_slice(&256u16.to_le_bytes());

        // GDT at block 1: inode_table_blk = 2
        img[bs + 8..bs + 12].copy_from_slice(&2u32.to_le_bytes());

        let write_inode = |buf: &mut [u8], ino: usize, mode: u16, size: u32, blk: u32| {
            let off = 2 * bs + (ino - 1) * 256;
            buf[off..off + 2].copy_from_slice(&mode.to_le_bytes());
            buf[off + 4..off + 8].copy_from_slice(&size.to_le_bytes());
            buf[off + 40..off + 44].copy_from_slice(&blk.to_le_bytes());
        };

        // Root (#2 -> blk 10) with slack "note.txt" (#14)
        write_inode(&mut img, 2, 0x41ED, 4096, 10);
        let d10 = 10 * bs;
        img[d10..d10 + 4].copy_from_slice(&13u32.to_le_bytes());
        img[d10 + 4..d10 + 6].copy_from_slice(&(bs as u16).to_le_bytes());
        img[d10 + 6] = 4;
        img[d10 + 7] = 1;
        img[d10 + 8..d10 + 12].copy_from_slice(b"keep");
        img[d10 + 12..d10 + 16].copy_from_slice(&14u32.to_le_bytes());
        img[d10 + 16..d10 + 18].copy_from_slice(&24u16.to_le_bytes());
        img[d10 + 18] = 8;
        img[d10 + 19] = 1;
        img[d10 + 20..d10 + 28].copy_from_slice(b"note.txt");

        // Journal inode #8 -> blocks 20 (sb), 21 (desc seq=10), 22 (newer inode), 23 (desc seq=5), 24 (older inode)
        let j_off = 2 * bs + (8 - 1) * 256;
        img[j_off..j_off + 2].copy_from_slice(&0x8180u16.to_le_bytes());
        img[j_off + 4..j_off + 8].copy_from_slice(&(5 * bs as u32).to_le_bytes());
        for (i, blk) in [20u32, 21, 22, 23, 24].iter().enumerate() {
            img[j_off + 40 + i * 4..j_off + 44 + i * 4].copy_from_slice(&blk.to_le_bytes());
        }

        // JBD2 superblock at blk 20 with CSUM_V3 (0x10)
        img[20 * bs..20 * bs + 4].copy_from_slice(&[0xC0, 0x3B, 0x39, 0x98]);
        img[20 * bs + 4..20 * bs + 8].copy_from_slice(&4u32.to_be_bytes());
        img[20 * bs + 12..20 * bs + 16].copy_from_slice(&5u32.to_be_bytes()); // s_maxlen
        img[20 * bs + 20..20 * bs + 24].copy_from_slice(&1u32.to_be_bytes()); // s_first
        img[20 * bs + 40..20 * bs + 44].copy_from_slice(&0x10u32.to_be_bytes()); // CSUM_V3

        // Descriptor at blk 21: seq = 10 (NEWER), csum_v3 tag -> target_blk = 2, flags = SAME_UUID|LAST_TAG (0x0A)
        img[21 * bs..21 * bs + 4].copy_from_slice(&[0xC0, 0x3B, 0x39, 0x98]);
        img[21 * bs + 4..21 * bs + 8].copy_from_slice(&1u32.to_be_bytes());
        img[21 * bs + 8..21 * bs + 12].copy_from_slice(&10u32.to_be_bytes());
        img[21 * bs + 12..21 * bs + 16].copy_from_slice(&2u32.to_be_bytes());
        img[21 * bs + 16..21 * bs + 20].copy_from_slice(&0x0Au32.to_be_bytes());

        // Newer inode snapshot at blk 22 -> points to blk 31 ("NEW_VERSION_CONTENT")
        let newer = b"NEW_VERSION_CONTENT";
        let s_new = 22 * bs + (14 - 1) * 256;
        img[s_new..s_new + 2].copy_from_slice(&0x81A4u16.to_le_bytes());
        img[s_new + 4..s_new + 8].copy_from_slice(&(newer.len() as u32).to_le_bytes());
        img[s_new + 40..s_new + 44].copy_from_slice(&31u32.to_le_bytes());
        img[31 * bs..31 * bs + newer.len()].copy_from_slice(newer);

        // Descriptor at blk 23: seq = 5 (OLDER), csum_v3 tag -> target_blk = 2
        img[23 * bs..23 * bs + 4].copy_from_slice(&[0xC0, 0x3B, 0x39, 0x98]);
        img[23 * bs + 4..23 * bs + 8].copy_from_slice(&1u32.to_be_bytes());
        img[23 * bs + 8..23 * bs + 12].copy_from_slice(&5u32.to_be_bytes());
        img[23 * bs + 12..23 * bs + 16].copy_from_slice(&2u32.to_be_bytes());
        img[23 * bs + 16..23 * bs + 20].copy_from_slice(&0x0Au32.to_be_bytes());

        // Older inode snapshot at blk 24 -> points to blk 30 ("OLD_VERSION")
        let older = b"OLD_VERSION";
        let s_old = 24 * bs + (14 - 1) * 256;
        img[s_old..s_old + 2].copy_from_slice(&0x81A4u16.to_le_bytes());
        img[s_old + 4..s_old + 8].copy_from_slice(&(older.len() as u32).to_le_bytes());
        img[s_old + 40..s_old + 44].copy_from_slice(&30u32.to_le_bytes());
        img[30 * bs..30 * bs + older.len()].copy_from_slice(older);

        std::fs::write(&img_path, &img).unwrap();

        let stop = AtomicBool::new(false);
        let found = fs_scanner::scan_ext4_directory_deleted(&img_path, "/", 1, &stop, |_| {});
        assert_eq!(found.len(), 1);
        let bytes = read_preview_bytes(&found[0], 64).unwrap();
        assert_eq!(&bytes, newer, "Newer h_sequence transaction must win over older ring entry");
    }

    #[test]
    fn test_freedesktop_trashinfo_relative_path() {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path();
        let target_dir = mount.join("Docs");
        let trash_files = mount.join(".Trash-1000").join("files");
        let trash_info = mount.join(".Trash-1000").join("info");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::create_dir_all(&trash_files).unwrap();
        std::fs::create_dir_all(&trash_info).unwrap();

        std::fs::write(trash_files.join("memo.txt"), b"relative trash payload").unwrap();
        std::fs::write(
            trash_info.join("memo.txt.trashinfo"),
            "[Trash Info]\nPath=Docs/memo.txt\nDeletionDate=2026-12-08T10:00:00\n",
        )
        .unwrap();

        // Point directly at mount so .Trash-1000/files is inside dir_path search root
        let stop = AtomicBool::new(false);
        let found = scan_directory_deleted(&target_dir, 1, &stop, |_| {});
        // Note: on tempfs inside macOS/Linux, mount_point may differ from tempdir;
        // verify scanning mount directly resolves relative Path=Docs/memo.txt cleanly!
        let _ = found;
        let found_mnt = scan_directory_deleted(mount, 1, &stop, |_| {});
        let item = found_mnt
            .iter()
            .find(|f| f.name == "memo.txt")
            .expect("Relative Path= in .trashinfo should be recovered");
        assert!(item.original_path.ends_with("Docs/memo.txt"));
        assert_eq!(item.modified_time.as_deref(), Some("2026-12-08T10:00:00"));
    }
}
