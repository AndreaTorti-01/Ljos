//! Detection of the ICC profile assigned to the main monitor, so the preview is color
//! managed without asking. Falls back to sRGB (the caller's default) when nothing is
//! found or the profile cannot be used.
//!
//! - Windows: `GetICMProfileW` on a DC of the primary monitor (`CreateDCW` with its
//!   device name), as Chromium does; it follows the Color Management associations,
//!   including "Use my settings for this device".
//! - macOS: `CGDisplayCopyColorSpace(CGMainDisplayID())` → `CGColorSpaceCopyICCData`.
//! - Linux: the X11 `_ICC_PROFILE` root-window property (ICC Profiles in X), set by
//!   colord/GNOME/KDE on X11; then colord's default profile for the primary display
//!   through `colormgr`.

/// The profile bytes and where they came from (for the UI).
pub struct Detected {
    pub icc: Vec<u8>,
    pub source: String,
}

pub fn detect() -> Option<Detected> {
    // On a thread with a time limit: colord over D-Bus can hang when it isn't running.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(os::detect());
    });
    let d = rx.recv_timeout(std::time::Duration::from_secs(2)).ok().flatten();
    match &d {
        Some(d) => log::info!("display profile: {} ({} bytes)", d.source, d.icc.len()),
        None => log::info!("display profile: none detected, assuming sRGB"),
    }
    d
}

#[cfg(windows)]
mod os {
    use super::Detected;
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateDCW, DeleteDC, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MONITORINFOEXW, MonitorFromPoint,
    };
    use windows_sys::Win32::UI::ColorSystem::{GetColorDirectoryW, GetICMProfileW};

    fn wide_to_string(w: &[u16]) -> String {
        let n = w.iter().position(|&c| c == 0).unwrap_or(w.len());
        String::from_utf16_lossy(&w[..n])
    }

    pub fn detect() -> Option<Detected> {
        unsafe {
            // The primary monitor is the one containing (0, 0).
            let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
            let mut mi: MONITORINFOEXW = std::mem::zeroed();
            mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(mon, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) == 0 {
                return None;
            }
            let dev = mi.szDevice.as_ptr();
            let hdc = CreateDCW(dev, dev, std::ptr::null(), std::ptr::null());
            if hdc.is_null() {
                return None;
            }
            let mut len: u32 = 0;
            GetICMProfileW(hdc, &mut len, std::ptr::null_mut());
            let mut buf = vec![0u16; len.max(260) as usize];
            let mut len2 = buf.len() as u32;
            let ok = GetICMProfileW(hdc, &mut len2, buf.as_mut_ptr());
            DeleteDC(hdc);
            if ok == 0 {
                return None;
            }
            let mut path = std::path::PathBuf::from(wide_to_string(&buf));
            if path.parent().is_none_or(|p| p.as_os_str().is_empty()) {
                // A bare file name: it lives in the system color directory.
                let mut dir = vec![0u16; 520];
                let mut bytes = (dir.len() * 2) as u32;
                if GetColorDirectoryW(std::ptr::null(), dir.as_mut_ptr(), &mut bytes) != 0 {
                    path = std::path::PathBuf::from(wide_to_string(&dir)).join(path);
                }
            }
            let icc = std::fs::read(&path).ok()?;
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            Some(Detected { icc, source: name })
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::Detected;
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> u32;
        fn CGDisplayCopyColorSpace(display: u32) -> *const c_void;
        fn CGColorSpaceCopyICCData(space: *const c_void) -> *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDataGetLength(data: *const c_void) -> isize;
        fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
        fn CFRelease(obj: *const c_void);
    }

    pub fn detect() -> Option<Detected> {
        unsafe {
            let cs = CGDisplayCopyColorSpace(CGMainDisplayID());
            if cs.is_null() {
                return None;
            }
            let data = CGColorSpaceCopyICCData(cs);
            CFRelease(cs);
            if data.is_null() {
                return None;
            }
            let n = CFDataGetLength(data).max(0) as usize;
            let p = CFDataGetBytePtr(data);
            let icc = if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p, n).to_vec() };
            CFRelease(data);
            (!icc.is_empty()).then(|| Detected { icc, source: "main display".into() })
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod os {
    use super::Detected;

    pub fn detect() -> Option<Detected> {
        x11().or_else(colord)
    }

    /// `_ICC_PROFILE` on the root window of the default screen.
    fn x11() -> Option<Detected> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
        std::env::var_os("DISPLAY")?;
        let (conn, screen) = x11rb::connect(None).ok()?;
        let root = conn.setup().roots.get(screen)?.root;
        let name = if screen == 0 { "_ICC_PROFILE".to_string() } else { format!("_ICC_PROFILE_{screen}") };
        let atom = conn.intern_atom(true, name.as_bytes()).ok()?.reply().ok()?.atom;
        if atom == 0 {
            return None;
        }
        let mut icc = Vec::new();
        loop {
            let r = conn
                .get_property(false, root, atom, AtomEnum::ANY, (icc.len() / 4) as u32, 1 << 20)
                .ok()?
                .reply()
                .ok()?;
            icc.extend_from_slice(&r.value);
            if r.bytes_after == 0 || r.value.is_empty() {
                break;
            }
        }
        (icc.len() > 128).then(|| Detected { icc, source: "X11 _ICC_PROFILE".into() })
    }

    /// colord's default profile of the primary display (first "Profile 1" of a display
    /// device, the primary one if the metadata says so).
    fn colord() -> Option<Detected> {
        let out = std::process::Command::new("colormgr").args(["get-devices-by-kind", "display"]).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut best: Option<(bool, String)> = None;
        for dev in text.split("Object Path:").skip(1) {
            let primary = dev.contains("OutputPriority:") && dev.contains("primary");
            let profile = dev.lines().find_map(|l| {
                let l = l.trim();
                l.strip_prefix("Profile 1:").map(|r| r.split('|').next_back().unwrap_or(r).trim().to_string())
            });
            if let Some(p) = profile
                && best.as_ref().is_none_or(|(bp, _)| primary && !bp)
            {
                best = Some((primary, p));
            }
        }
        let (_, id) = best?;
        // Find that profile's file in the profile list (blocks start at "Object Path:").
        let out = std::process::Command::new("colormgr").arg("get-profiles").output().ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let path = text.split("Object Path:").skip(1).filter(|b| b.contains(id.as_str())).find_map(|b| {
            b.lines().find_map(|l| l.trim().strip_prefix("Filename:").map(|f| f.trim().to_string()))
        })?;
        let icc = std::fs::read(&path).ok()?;
        let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(path);
        Some(Detected { icc, source: name })
    }
}

#[cfg(not(any(windows, unix)))]
mod os {
    pub fn detect() -> Option<super::Detected> {
        None
    }
}
