pub mod partition_view;
pub mod recovery_view;
pub mod tools_view;

use crate::i18n::{tr, Language};
use crate::model::{FileCategory, Integrity, RecoveryMethod};
use crate::partition::PartitionStatus;
use crate::theme::Palette;
use eframe::egui::{self, Color32, Frame, RichText, Rounding};

pub fn pill_badge(ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32) {
    Frame::none()
        .fill(bg)
        .rounding(Rounding::same(99.0))
        .inner_margin(egui::Margin::symmetric(9.0, 3.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.0).strong().color(fg));
        });
}

pub fn detail_row(ui: &mut egui::Ui, key: &str, val: &str, pal: &Palette) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [90.0, 18.0],
            egui::Label::new(RichText::new(key).size(11.5).color(pal.text_muted)),
        );
        ui.label(RichText::new(val).size(11.5).color(pal.text_primary));
    });
    ui.add_space(2.0);
}

pub fn category_color(cat: FileCategory, pal: &Palette) -> Color32 {
    match cat {
        FileCategory::Image => pal.badge_image,
        FileCategory::Text => pal.badge_text,
        FileCategory::Document => pal.badge_doc,
        FileCategory::Archive => pal.badge_archive,
        FileCategory::AudioVideo => pal.badge_media,
        _ => pal.text_muted,
    }
}

pub fn category_label(cat: FileCategory, lang: Language) -> &'static str {
    match cat {
        FileCategory::All => tr(lang, "全部文件", "All Files"),
        FileCategory::Image => tr(lang, "图片图像", "Images"),
        FileCategory::Text => tr(lang, "文本与代码", "Text & Code"),
        FileCategory::Document => tr(lang, "办公文档", "Documents"),
        FileCategory::Archive => tr(lang, "压缩归档", "Archives"),
        FileCategory::AudioVideo => tr(lang, "音频与视频", "Audio & Video"),
        FileCategory::Other => tr(lang, "其他文件", "Other"),
    }
}

pub fn method_label(m: RecoveryMethod, lang: Language) -> &'static str {
    match m {
        RecoveryMethod::DeletedFat => tr(lang, "FAT 已删除", "FAT Deleted"),
        RecoveryMethod::DeletedExFat => tr(lang, "exFAT 已删除", "exFAT Deleted"),
        RecoveryMethod::DeletedNtfs => tr(lang, "NTFS $MFT", "NTFS $MFT"),
        RecoveryMethod::DeletedExt => tr(lang, "ext2/3/4 节点", "ext2/3/4 Inode"),
        RecoveryMethod::DeletedBtrfs => tr(lang, "Btrfs CoW 历史树", "Btrfs CoW Tree"),
        RecoveryMethod::CarvedSignature => tr(lang, "原始特征雕刻", "Carved (Raw)"),
        RecoveryMethod::TrashItem => tr(lang, "废纸篓 / 回收站", "Trash / Bin"),
        RecoveryMethod::OrphanedTemp => tr(lang, "临时 / 备份", "Temp / Backup"),
    }
}

pub fn integrity_label(i: Integrity, lang: Language) -> &'static str {
    match i {
        Integrity::Good => tr(lang, "完整", "Good"),
        Integrity::Partial => tr(lang, "部分覆盖", "Partial"),
        Integrity::Overwritten => tr(lang, "已覆盖 / TRIM", "Overwritten"),
        Integrity::Unknown => tr(lang, "未知", "Unknown"),
    }
}

pub fn partition_status_label(status: PartitionStatus, lang: Language) -> &'static str {
    match status {
        PartitionStatus::Normal => tr(lang, "正常", "Normal"),
        PartitionStatus::Lost => tr(lang, "已丢失 / 发现", "Lost / Found"),
        PartitionStatus::Unallocated => tr(lang, "未分配", "Unallocated"),
    }
}
