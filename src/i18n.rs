use eframe::egui;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Zh,
    En,
}

impl Language {
    pub fn toggle(self) -> Self {
        match self {
            Language::Zh => Language::En,
            Language::En => Language::Zh,
        }
    }

    pub fn switch_label(self) -> &'static str {
        match self {
            Language::Zh => "EN",
            Language::En => "中文",
        }
    }
}

/// Discover the OS's default CJK font and register it with egui across Windows, macOS, and Linux.
/// Returns `true` if a CJK font was found and loaded.
pub fn setup_cjk_fonts(ctx: &egui::Context) -> bool {
    if let Some(font_bytes) = load_system_cjk_font_bytes() {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert(
            "system_cjk".to_owned(),
            egui::FontData::from_owned(font_bytes),
        );
        if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            fam.push("system_cjk".to_owned());
        }
        if let Some(fam) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
            fam.push("system_cjk".to_owned());
        }
        ctx.set_fonts(fonts);
        true
    } else {
        false
    }
}

pub fn find_system_cjk_font_path() -> Option<PathBuf> {
    // 1. OS-level font query via fontconfig (`fc-list` only returns fonts that actually support CJK,
    // unlike `fc-match` which silently falls back to a Latin font when no CJK font is installed).
    #[cfg(unix)]
    {
        for pattern in [":lang=zh-cn", ":lang=zh"] {
            if let Ok(out) = std::process::Command::new("fc-list")
                .args([pattern, "file"])
                .output()
            {
                if out.status.success() {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    for line in stdout.lines() {
                        let path_str = line.trim().trim_end_matches(':').trim();
                        if !path_str.is_empty() {
                            let p = PathBuf::from(path_str);
                            if p.is_file() {
                                return Some(p);
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Well-known OS default CJK font paths (macOS, Windows, Linux)
    let candidates: &[&str] = &[
        // macOS
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/Library/Fonts/Arial Unicode.ttf",
        // Windows
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\Deng.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        // Linux
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJKsc-Regular.otf",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/wenquanyi/wqy-zenhei/wqy-zenhei.ttc",
        "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/arphic/uming.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
    ];

    for path_str in candidates {
        let p = Path::new(path_str);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }

    // 3. Universal recursive scan across system & user font directories on Windows, macOS, and Linux
    let mut roots: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Ok(windir) = std::env::var("WINDIR") {
            roots.push(PathBuf::from(windir).join("Fonts"));
        } else {
            roots.push(PathBuf::from(r"C:\Windows\Fonts"));
        }
        if let Ok(local_app) = std::env::var("LOCALAPPDATA") {
            roots.push(PathBuf::from(local_app).join(r"Microsoft\Windows\Fonts"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        roots.push(PathBuf::from("/System/Library/Fonts"));
        roots.push(PathBuf::from("/Library/Fonts"));
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join("Library/Fonts"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        roots.push(PathBuf::from("/usr/share/fonts"));
        roots.push(PathBuf::from("/usr/local/share/fonts"));
        if let Some(home) = crate::platform::original_user_home() {
            roots.push(home.join(".local/share/fonts"));
            roots.push(home.join(".fonts"));
        }
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join(".local/share/fonts"));
            roots.push(home.join(".fonts"));
        }
    }

    let keywords = [
        "pingfang",
        "stheiti",
        "hiragino",
        "songti",
        "arial unicode",
        "msyh",
        "deng",
        "simhei",
        "simsun",
        "notosanscjk",
        "notosanssc",
        "notoserifcjk",
        "sourcehansans",
        "wqy-",
        "zenhei",
        "microhei",
        "droidsansfallback",
        "uming",
        "ukai",
    ];

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&root)
            .max_depth(5)
            .follow_links(true)
            .into_iter()
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_lowercase();
            let is_font = name.ends_with(".ttf") || name.ends_with(".otf") || name.ends_with(".ttc");
            if is_font && keywords.iter().any(|k| name.contains(k)) {
                return Some(entry.into_path());
            }
        }
    }

    None
}

fn load_system_cjk_font_bytes() -> Option<Vec<u8>> {
    let path = find_system_cjk_font_path()?;
    std::fs::read(path).ok()
}

#[inline]
pub fn tr(lang: Language, zh: &'static str, en: &'static str) -> &'static str {
    match lang {
        Language::Zh => zh,
        Language::En => en,
    }
}
