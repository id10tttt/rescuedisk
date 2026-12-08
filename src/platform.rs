use std::path::{Path, PathBuf};

pub fn is_running_as_root() -> bool {
    #[cfg(unix)]
    {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

pub fn check_full_disk_access() -> bool {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = original_user_home() {
            let trash = home.join(".Trash");
            if trash.is_dir() {
                return std::fs::read_dir(&trash).is_ok();
            }
        }
        std::fs::read_dir("/Library/Application Support/com.apple.TCC").is_ok()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

pub fn original_user_name() -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    for pair in args.windows(2) {
        if pair[0] == "--user-name" && !pair[1].is_empty() {
            return Some(pair[1].clone());
        }
    }
    if let Ok(u) = std::env::var("SUDO_USER") {
        if !u.is_empty() && u != "root" {
            return Some(u);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(uid_str) = std::env::var("PKEXEC_UID") {
            if let Some((name, _)) = lookup_passwd_by_uid(uid_str.trim()) {
                return Some(name);
            }
        }
    }
    None
}

pub fn original_user_home() -> Option<PathBuf> {
    let args: Vec<String> = std::env::args().collect();
    for pair in args.windows(2) {
        if pair[0] == "--user-home" && !pair[1].is_empty() {
            let p = PathBuf::from(&pair[1]);
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(uid_str) = std::env::var("PKEXEC_UID") {
            if let Some((_, home)) = lookup_passwd_by_uid(uid_str.trim()) {
                if home.is_dir() {
                    return Some(home);
                }
            }
        }
    }
    if let Some(u) = original_user_name() {
        #[cfg(target_os = "macos")]
        let candidate = PathBuf::from(format!("/Users/{}", u));
        #[cfg(target_os = "linux")]
        let candidate = PathBuf::from(format!("/home/{}", u));
        #[cfg(target_os = "windows")]
        let candidate = PathBuf::from(format!(r"C:\Users\{}", u));
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    dirs::home_dir()
}

#[cfg(target_os = "linux")]
pub fn original_user_uid() -> Option<u32> {
    if let Ok(uid_str) = std::env::var("PKEXEC_UID") {
        if let Ok(uid) = uid_str.trim().parse::<u32>() {
            return Some(uid);
        }
    }
    if let Ok(uid_str) = std::env::var("SUDO_UID") {
        if let Ok(uid) = uid_str.trim().parse::<u32>() {
            return Some(uid);
        }
    }
    if let Some(u) = original_user_name() {
        if let Ok(passwd) = std::fs::read_to_string("/etc/passwd") {
            for line in passwd.lines() {
                let cols: Vec<&str> = line.split(':').collect();
                if cols.len() >= 3 && cols[0] == u {
                    if let Ok(uid) = cols[2].parse::<u32>() {
                        return Some(uid);
                    }
                }
            }
        }
    }
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u32>().ok())
}

#[cfg(target_os = "linux")]
fn lookup_passwd_by_uid(uid: &str) -> Option<(String, PathBuf)> {
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    for line in passwd.lines() {
        let cols: Vec<&str> = line.split(':').collect();
        if cols.len() >= 6 && cols[2] == uid {
            return Some((cols[0].to_string(), PathBuf::from(cols[5])));
        }
    }
    None
}

pub fn user_file_dialog() -> rfd::FileDialog {
    let dlg = rfd::FileDialog::new();
    if let Some(home) = original_user_home() {
        dlg.set_directory(home)
    } else {
        dlg
    }
}

pub fn read_user_clipboard() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = if let Some(user) = original_user_name() {
            std::process::Command::new("sudo")
                .args(["-u", &user, "pbpaste"])
                .output()
                .ok()
        } else {
            std::process::Command::new("pbpaste").output().ok()
        };
        if let Some(o) = out {
            if o.status.success() {
                return Some(String::from_utf8_lossy(&o.stdout).to_string());
            }
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        for (cmd, args) in [
            ("wl-paste", vec!["--no-newline"]),
            ("xclip", vec!["-o", "-selection", "clipboard"]),
            ("xsel", vec!["--clipboard", "--output"]),
        ] {
            if let Ok(o) = std::process::Command::new(cmd).args(&args).output() {
                if o.status.success() {
                    return Some(String::from_utf8_lossy(&o.stdout).to_string());
                }
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(o) = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", "Get-Clipboard"])
            .output()
        {
            if o.status.success() {
                return Some(String::from_utf8_lossy(&o.stdout).to_string());
            }
        }
        None
    }
}

pub fn open_folder_in_file_manager(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
}
