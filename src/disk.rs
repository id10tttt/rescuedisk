use crate::model::DiskInfo;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Enumerate available disks and volumes on macOS, Linux, and Windows.
pub fn list_disks() -> Vec<DiskInfo> {
    #[cfg(target_os = "macos")]
    {
        list_disks_macos()
    }
    #[cfg(target_os = "linux")]
    {
        list_disks_linux()
    }
    #[cfg(target_os = "windows")]
    {
        list_disks_windows()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "macos")]
fn list_disks_macos() -> Vec<DiskInfo> {
    let mut disks = Vec::new();
    let Ok(output) = Command::new("diskutil").arg("list").output() else {
        return disks;
    };
    let stdout = String::from_utf8_lossy(&output.stdout);

    let mut identifiers = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        let candidate = if trimmed.starts_with("/dev/disk") {
            trimmed
                .split_whitespace()
                .next()
                .map(|dev| dev.trim_start_matches("/dev/").to_string())
        } else {
            trimmed.split_whitespace().last().and_then(|last| {
                if last.starts_with("disk") && last.chars().skip(4).any(|c| c == 's') {
                    Some(last.to_string())
                } else {
                    None
                }
            })
        };
        if let Some(id) = candidate {
            if !identifiers.contains(&id) {
                identifiers.push(id);
            }
        }
    }

    for id in identifiers {
        if let Some(info) = query_diskutil_info(&id) {
            disks.push(info);
        }
    }

    disks
}

#[cfg(target_os = "macos")]
fn query_diskutil_info(id: &str) -> Option<DiskInfo> {
    let output = Command::new("diskutil").arg("info").arg(id).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);

    let mut name = String::new();
    let mut mount_point: Option<PathBuf> = None;
    let mut size_bytes: u64 = 0;
    let mut fs_type = String::from("Raw / Unknown");
    let mut protocol = String::from("Disk");
    let mut is_external = false;

    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Volume Name" => {
                if !val.is_empty() && val != "Not applicable (no file system)" {
                    name = val.to_string();
                }
            }
            "Device / Media Name" => {
                if name.is_empty() && !val.is_empty() {
                    name = val.to_string();
                }
            }
            "Mount Point" => {
                if !val.is_empty() && val != "Not applicable (no file system)" {
                    mount_point = Some(PathBuf::from(val));
                }
            }
            "Disk Size" | "Volume Total Space" => {
                if size_bytes == 0 {
                    size_bytes = parse_diskutil_bytes(val);
                }
            }
            "Type (Bundle)" | "File System Personality" => {
                if !val.is_empty() && val != "None" {
                    fs_type = val.to_string();
                }
            }
            "Partition Type" => {
                if fs_type == "Raw / Unknown" && !val.is_empty() {
                    fs_type = val.to_string();
                }
            }
            "Protocol" => {
                if !val.is_empty() {
                    protocol = val.to_string();
                }
            }
            "Device Location" => {
                is_external = val.eq_ignore_ascii_case("External");
            }
            _ => {}
        }
    }

    if name.is_empty() {
        name = id.to_string();
    }

    let device_path = PathBuf::from(format!("/dev/{}", id));
    let raw_device_path = Some(PathBuf::from(format!("/dev/r{}", id)));
    let is_readable = File::open(&device_path).is_ok()
        || raw_device_path
            .as_ref()
            .map(|p| File::open(p).is_ok())
            .unwrap_or(false);

    Some(DiskInfo {
        id: id.to_string(),
        name,
        device_path,
        raw_device_path,
        mount_point,
        size_bytes,
        fs_type,
        protocol,
        is_external,
        is_readable,
    })
}

#[cfg(target_os = "macos")]
fn parse_diskutil_bytes(val: &str) -> u64 {
    if let Some(start) = val.find('(') {
        if let Some(end) = val[start..].find(" Bytes)") {
            let num_str = val[start + 1..start + end].trim();
            if let Ok(n) = num_str.parse::<u64>() {
                return n;
            }
        }
    }
    0
}

#[cfg(target_os = "linux")]
fn list_disks_linux() -> Vec<DiskInfo> {
    if let Ok(output) = Command::new("lsblk")
        .args([
            "-P",
            "-b",
            "-o",
            "NAME,PATH,SIZE,FSTYPE,MOUNTPOINT,TRAN,RM,MODEL",
        ])
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            let parsed = parse_lsblk_pairs(&text);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }

    // Fallback: /proc/partitions
    let mut disks = Vec::new();
    if let Ok(proc_parts) = std::fs::read_to_string("/proc/partitions") {
        for line in proc_parts.lines().skip(2) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 4 {
                let blocks: u64 = cols[2].parse().unwrap_or(0);
                let name = cols[3];
                let device_path = PathBuf::from(format!("/dev/{}", name));
                let is_readable = File::open(&device_path).is_ok();
                disks.push(DiskInfo {
                    id: name.to_string(),
                    name: name.to_string(),
                    device_path,
                    raw_device_path: None,
                    mount_point: None,
                    size_bytes: blocks * 1024,
                    fs_type: "Block Device".to_string(),
                    protocol: "Disk".to_string(),
                    is_external: false,
                    is_readable,
                });
            }
        }
    }
    disks
}

/// Parse `lsblk -P -b -o NAME,PATH,SIZE,FSTYPE,MOUNTPOINT,TRAN,RM,MODEL` output.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn parse_lsblk_pairs(text: &str) -> Vec<DiskInfo> {
    let mut disks = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut name = String::new();
        let mut path = String::new();
        let mut size_bytes = 0u64;
        let mut fstype = String::new();
        let mut mount = String::new();
        let mut tran = String::new();
        let mut rm = false;
        let mut model = String::new();

        for (k, v) in split_lsblk_kv(trimmed) {
            match k {
                "NAME" => name = v,
                "PATH" => path = v,
                "SIZE" => size_bytes = v.parse().unwrap_or(0),
                "FSTYPE" => fstype = v,
                "MOUNTPOINT" => mount = v,
                "TRAN" => tran = v,
                "RM" => rm = v == "1" || v.eq_ignore_ascii_case("true"),
                "MODEL" => model = v,
                _ => {}
            }
        }

        if name.is_empty() || name.starts_with("loop") {
            continue;
        }
        let device_path = if path.is_empty() {
            PathBuf::from(format!("/dev/{}", name))
        } else {
            PathBuf::from(path)
        };
        let is_readable = File::open(&device_path).is_ok();
        let display_name = if !model.is_empty() {
            format!("{} ({})", model.trim(), name)
        } else {
            name.clone()
        };

        disks.push(DiskInfo {
            id: name,
            name: display_name,
            device_path,
            raw_device_path: None,
            mount_point: if mount.is_empty() {
                None
            } else {
                Some(PathBuf::from(mount))
            },
            size_bytes,
            fs_type: if fstype.is_empty() {
                "Raw / Partition".to_string()
            } else {
                fstype
            },
            protocol: if tran.is_empty() {
                "Disk".to_string()
            } else {
                tran.to_uppercase()
            },
            is_external: rm || tran.eq_ignore_ascii_case("usb"),
            is_readable,
        });
    }
    disks
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn split_lsblk_kv(line: &str) -> Vec<(&str, String)> {
    let mut out = Vec::new();
    let mut rest = line;
    while !rest.is_empty() {
        rest = rest.trim_start();
        let Some(eq) = rest.find("=\"") else {
            break;
        };
        let key = &rest[..eq];
        let after_quote = &rest[eq + 2..];
        let Some(end_quote) = after_quote.find('"') else {
            break;
        };
        let val = after_quote[..end_quote].to_string();
        out.push((key, val));
        rest = &after_quote[end_quote + 1..];
    }
    out
}

#[cfg(target_os = "windows")]
fn list_disks_windows() -> Vec<DiskInfo> {
    let mut disks = Vec::new();

    // 1. Logical volumes (C:, D:, etc.) via PowerShell Get-CimInstance
    let ps_logical = "Get-CimInstance Win32_LogicalDisk | ForEach-Object { \"$($_.DeviceID)|$($_.VolumeName)|$($_.FileSystem)|$($_.Size)|$($_.DriveType)\" }";
    if let Ok(output) = Command::new("powershell")
        .args(["-NoProfile", "-Command", ps_logical])
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            disks.extend(parse_windows_logical_disks(&text));
        }
    }

    // 2. Physical drives (\\.\PhysicalDrive0, etc.)
    let ps_phys = "Get-CimInstance Win32_DiskDrive | ForEach-Object { \"$($_.DeviceID)|$($_.Model)|$($_.InterfaceType)|$($_.Size)|$($_.MediaType)\" }";
    if let Ok(output) = Command::new("powershell")
        .args(["-NoProfile", "-Command", ps_phys])
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            disks.extend(parse_windows_physical_disks(&text));
        }
    }

    disks
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn parse_windows_logical_disks(text: &str) -> Vec<DiskInfo> {
    let mut out = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.trim().split('|').collect();
        if parts.len() < 5 || parts[0].is_empty() {
            continue;
        }
        let dev_id = parts[0].trim(); // e.g. "C:"
        let vol_name = parts[1].trim();
        let fs = parts[2].trim();
        let size_bytes: u64 = parts[3].trim().parse().unwrap_or(0);
        let drive_type: u32 = parts[4].trim().parse().unwrap_or(3);

        let device_path = PathBuf::from(format!(r"\\.\{}", dev_id));
        let mount_point = Some(PathBuf::from(format!(r"{}\", dev_id)));
        let is_readable = File::open(&device_path).is_ok();
        let name = if vol_name.is_empty() {
            format!("Local Disk ({})", dev_id)
        } else {
            format!("{} ({})", vol_name, dev_id)
        };

        out.push(DiskInfo {
            id: dev_id.to_string(),
            name,
            device_path,
            raw_device_path: None,
            mount_point,
            size_bytes,
            fs_type: if fs.is_empty() {
                "Unknown".to_string()
            } else {
                fs.to_string()
            },
            protocol: match drive_type {
                2 => "Removable".to_string(),
                5 => "Optical".to_string(),
                _ => "Fixed Volume".to_string(),
            },
            is_external: drive_type == 2,
            is_readable,
        });
    }
    out
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn parse_windows_physical_disks(text: &str) -> Vec<DiskInfo> {
    let mut out = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.trim().split('|').collect();
        if parts.len() < 5 || parts[0].is_empty() {
            continue;
        }
        let dev_id = parts[0].trim(); // e.g. "\\.\PHYSICALDRIVE0"
        let model = parts[1].trim();
        let iface = parts[2].trim();
        let size_bytes: u64 = parts[3].trim().parse().unwrap_or(0);
        let media = parts[4].trim();

        let device_path = PathBuf::from(dev_id);
        let is_readable = File::open(&device_path).is_ok();

        out.push(DiskInfo {
            id: dev_id.to_string(),
            name: if model.is_empty() {
                dev_id.to_string()
            } else {
                model.to_string()
            },
            device_path,
            raw_device_path: None,
            mount_point: None,
            size_bytes,
            fs_type: "Physical Disk".to_string(),
            protocol: if iface.is_empty() {
                "Disk".to_string()
            } else {
                iface.to_string()
            },
            is_external: iface.eq_ignore_ascii_case("USB")
                || media.to_lowercase().contains("removable"),
            is_readable,
        });
    }
    out
}

/// Get the byte size of a regular file or raw block/character device.
pub fn get_block_device_size(path: &Path) -> u64 {
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() > 0 {
            return meta.len();
        }
    }
    // On Linux/Unix, seeking to SeekFrom::End(0) on a readable block device
    // returns its exact byte capacity directly without relying on external tools.
    #[cfg(unix)]
    {
        use std::io::{Seek, SeekFrom};
        if let Ok(mut f) = File::open(path) {
            if let Ok(end) = f.seek(SeekFrom::End(0)) {
                if end > 0 {
                    return end;
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            let disk_id = name.strip_prefix('r').unwrap_or(name);
            if let Some(info) = query_diskutil_info(disk_id) {
                if info.size_bytes > 0 {
                    return info.size_bytes;
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        for bin in ["blockdev", "/sbin/blockdev", "/usr/sbin/blockdev"] {
            if let Ok(out) = Command::new(bin).arg("--getsize64").arg(path).output() {
                if out.status.success() {
                    if let Ok(sz) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>() {
                        if sz > 0 {
                            return sz;
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let s = path.to_string_lossy();
        for d in list_disks_windows() {
            if d.device_path.to_string_lossy().eq_ignore_ascii_case(&s) && d.size_bytes > 0 {
                return d.size_bytes;
            }
        }
    }
    0
}

/// Resolve a directory path to its underlying disk device / mount point.
pub fn resolve_volume_for_path(path: &Path) -> Option<(String, PathBuf)> {
    #[cfg(unix)]
    {
        let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let output = Command::new("df").arg("-P").arg(&target).output().ok()?;
        if !output.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let line = stdout.lines().nth(1)?;
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 6 {
            let dev = parts[0].to_string();
            let mount = PathBuf::from(parts[5..].join(" "));
            return Some((dev, mount));
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let s = canon.to_string_lossy();
        let trimmed = s.strip_prefix(r"\\?\").unwrap_or(&s);
        if trimmed.len() >= 2 && trimmed.as_bytes()[1] == b':' {
            let drive = &trimmed[..2];
            return Some((format!(r"\\.\{}", drive), PathBuf::from(format!(r"{}\", drive))));
        }
        None
    }
}

/// Detect the filesystem type (e.g. "ext4", "xfs", "btrfs", "ntfs", "vfat", "apfs")
/// for a directory path.
pub fn detect_fs_type_for_path(path: &Path) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Ok(output) = Command::new("df").args(["-PT"]).arg(&target).output() {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if let Some(line) = stdout.lines().nth(1) {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if parts.len() >= 2 && !parts[1].is_empty() {
                        return Some(parts[1].to_string());
                    }
                }
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        if let Some((dev, _)) = resolve_volume_for_path(path) {
            let id = dev.trim_start_matches("/dev/");
            if let Some(info) = query_diskutil_info(id) {
                return Some(info.fs_type);
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        if let Some((dev, _)) = resolve_volume_for_path(path) {
            for d in list_disks_windows() {
                if d.device_path.to_string_lossy().eq_ignore_ascii_case(&dev) {
                    return Some(d.fs_type);
                }
            }
        }
        None
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        None
    }
}
