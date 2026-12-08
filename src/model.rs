use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileCategory {
    All,
    Image,
    Text,
    Document,
    Archive,
    AudioVideo,
    Other,
}

impl FileCategory {
    #[allow(dead_code)]
    pub fn label(&self) -> &'static str {
        match self {
            FileCategory::All => "All Files",
            FileCategory::Image => "Images",
            FileCategory::Text => "Text & Code",
            FileCategory::Document => "Documents",
            FileCategory::Archive => "Archives",
            FileCategory::AudioVideo => "Audio & Video",
            FileCategory::Other => "Other",
        }
    }

    pub fn from_extension(ext: &str) -> Self {
        match ext.to_lowercase().as_str() {
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "webp" | "tiff" | "tif" | "heic" => {
                FileCategory::Image
            }
            "txt" | "md" | "json" | "xml" | "csv" | "log" | "yaml" | "yml" | "toml" | "ini"
            | "rs" | "py" | "js" | "ts" | "html" | "css" | "c" | "h" | "sql" => {
                FileCategory::Text
            }
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "rtf" => {
                FileCategory::Document
            }
            "zip" | "gz" | "tar" | "7z" | "rar" => FileCategory::Archive,
            "mp3" | "wav" | "mp4" | "mov" | "avi" | "flac" | "m4a" => FileCategory::AudioVideo,
            _ => FileCategory::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryMethod {
    DeletedFat,
    DeletedExFat,
    DeletedNtfs,
    DeletedExt,
    DeletedBtrfs,
    CarvedSignature,
    TrashItem,
    OrphanedTemp,
}

impl RecoveryMethod {
    #[allow(dead_code)]
    pub fn label(&self) -> &'static str {
        match self {
            RecoveryMethod::DeletedFat => "FAT Deleted",
            RecoveryMethod::DeletedExFat => "exFAT Deleted",
            RecoveryMethod::DeletedNtfs => "NTFS $MFT",
            RecoveryMethod::DeletedExt => "ext2/3/4 Inode",
            RecoveryMethod::DeletedBtrfs => "Btrfs CoW Tree",
            RecoveryMethod::CarvedSignature => "Carved (Raw)",
            RecoveryMethod::TrashItem => "Trash / Bin",
            RecoveryMethod::OrphanedTemp => "Temp / Backup",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Integrity {
    Good,
    Partial,
    Overwritten,
    Unknown,
}

impl Integrity {
    #[allow(dead_code)]
    pub fn label(&self) -> &'static str {
        match self {
            Integrity::Good => "Good",
            Integrity::Partial => "Partial",
            Integrity::Overwritten => "Overwritten",
            Integrity::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BtrfsExtentSegment {
    pub file_offset: u64,
    pub disk_offset: u64,
    pub disk_len: u64,
    pub extent_offset: u64,
    pub num_bytes: u64,
    pub compression: u8, // 0 = none, 1 = zlib, 2 = lzo, 3 = zstd
    pub inline_data: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub enum DataLocation {
    /// Raw byte range in a disk device or disk image file
    RawOffset {
        source_path: PathBuf,
        offset: u64,
        length: u64,
    },
    /// FAT cluster chain (contiguous or cluster list)
    FatClusters {
        source_path: PathBuf,
        clusters: Vec<(u64, u64)>, // (byte_offset, byte_len)
        exact_size: u64,
    },
    /// Btrfs Copy-on-Write file extents (inline or regular, uncompressed / zlib / zstd)
    BtrfsExtents {
        source_path: PathBuf,
        segments: Vec<BtrfsExtentSegment>,
        exact_size: u64,
    },
    /// Resident bytes directly extracted (e.g. small NTFS $MFT resident file)
    ResidentBytes(Vec<u8>),
    /// Existing file on filesystem (e.g. in Trash, hidden, or orphaned temp)
    FilePath(PathBuf),
}

#[derive(Debug, Clone)]
pub struct RecoveredFile {
    pub id: usize,
    pub name: String,
    pub extension: String,
    pub category: FileCategory,
    pub size: u64,
    pub offset: u64,
    pub method: RecoveryMethod,
    pub integrity: Integrity,
    pub modified_time: Option<String>,
    pub signature_info: String,
    pub original_path: String,
    pub location: DataLocation,
    pub selected: bool,
}

impl RecoveredFile {
    pub fn is_image_previewable(&self) -> bool {
        matches!(
            self.extension.to_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tiff" | "tif"
        )
    }

    pub fn is_text_previewable(&self) -> bool {
        self.category == FileCategory::Text
    }
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct DiskInfo {
    pub id: String,
    pub name: String,
    pub device_path: PathBuf,
    pub raw_device_path: Option<PathBuf>,
    pub mount_point: Option<PathBuf>,
    pub size_bytes: u64,
    pub fs_type: String,
    pub protocol: String,
    pub is_external: bool,
    pub is_readable: bool,
}

#[derive(Debug, Clone)]
pub enum ScanSource {
    Disk(DiskInfo),
    ImageFile(PathBuf),
    Directory(PathBuf),
}

impl ScanSource {
    pub fn display_name(&self) -> String {
        match self {
            ScanSource::Disk(d) => format!("{} ({})", d.name, d.device_path.display()),
            ScanSource::ImageFile(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.display().to_string()),
            ScanSource::Directory(p) => p.display().to_string(),
        }
    }

    pub fn path(&self) -> PathBuf {
        match self {
            ScanSource::Disk(d) => d
                .raw_device_path
                .clone()
                .unwrap_or_else(|| d.device_path.clone()),
            ScanSource::ImageFile(p) => p.clone(),
            ScanSource::Directory(p) => p.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanMode {
    Quick,
    Deep,
    Combined,
}

impl ScanMode {
    #[allow(dead_code)]
    pub fn label(&self) -> &'static str {
        match self {
            ScanMode::Quick => "Quick Scan (FS / Trash)",
            ScanMode::Deep => "Deep Scan (Raw Carving)",
            ScanMode::Combined => "Combined (Recommended)",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScanProgress {
    pub bytes_scanned: u64,
    pub total_bytes: u64,
    pub files_found: usize,
    pub current_phase: String,
    pub elapsed_secs: f64,
    pub is_running: bool,
    pub is_finished: bool,
    pub error_message: Option<String>,
    pub diagnostic_note: Option<String>,
    pub needs_elevation: bool,
    pub detected_fs: Option<String>,
    pub resolved_device: Option<String>,
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}
