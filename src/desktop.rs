use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::process::Command;
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;
use winapi::ctypes::c_void;
use winapi::shared::minwindef::{BOOL, DWORD, FALSE, LPARAM, TRUE};
use winapi::shared::windef::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2;
use winapi::shared::windef::{HDC, HGDIOBJ, HWND, RECT};
use winapi::shared::winerror::{ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS};
use winapi::um::dwmapi::{DwmGetWindowAttribute, DwmSetWindowAttribute};
use winapi::um::errhandlingapi::GetLastError;
use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
use winapi::um::minwinbase::REASON_CONTEXT;
use winapi::um::processthreadsapi::OpenProcess;
use winapi::um::synchapi::CreateMutexW;
use winapi::um::tlhelp32::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use winapi::um::winbase::{
    PowerClearRequest, PowerCreateRequest, PowerSetRequest, QueryFullProcessImageNameW,
};
use winapi::um::wingdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits, SelectObject,
};

use winapi::um::winnt::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, POWER_REQUEST_CONTEXT_VERSION,
    PROCESS_QUERY_LIMITED_INFORMATION, PowerRequestDisplayRequired,
};
use winapi::um::winuser::{
    BringWindowToTop, ClientToScreen, EnumWindows, GA_ROOT, GW_OWNER, GWL_EXSTYLE, GetAncestor,
    GetClassNameW, GetClientRect, GetCursorPos, GetDC, GetDpiForWindow, GetForegroundWindow,
    GetMonitorInfoW, GetWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    GetWindowThreadProcessId, HWND_BROADCAST, HWND_NOTOPMOST, HWND_TOPMOST, InvalidateRect,
    IsWindow, IsWindowVisible, KEYEVENTF_KEYUP, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, PrintWindow, ReleaseDC, SC_MONITORPOWER, SMTO_ABORTIFHUNG, SW_RESTORE,
    SW_SHOW, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SendMessageTimeoutW, SetCursorPos,
    SetForegroundWindow, SetProcessDPIAware, SetProcessDpiAwarenessContext, SetWindowPlacement,
    SetWindowPos, ShowWindow, UpdateWindow, VK_SHIFT, WINDOWPLACEMENT, WM_SYSCOMMAND,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW, keybd_event,
};
use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, PHYSICAL_MONITOR, SetVCPFeature,
};
use windows::Win32::Graphics::Gdi::HMONITOR as WindowsHmonitor;

struct WindowSnapshot {
    hwnd: isize,
    placement: WINDOWPLACEMENT,
}

static ORIGINAL_WINDOW: OnceLock<Mutex<Option<WindowSnapshot>>> = OnceLock::new();
static KOTATOGRAM_EXECUTABLE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static DPI_AWARENESS: OnceLock<Result<(), String>> = OnceLock::new();
static SINGLE_INSTANCE: OnceLock<isize> = OnceLock::new();

const KOTATOGRAM_DISCOVERY_PREFIX: &str = "kotatogram-bridge-";
const KOTATOGRAM_WINDOW_WIDTH: i32 = 780;
const KOTATOGRAM_WINDOW_HEIGHT: i32 = 1280;

fn kotatogram_discovery_directory() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("telegram-checkin")
}

fn kotatogram_executable_path_file() -> PathBuf {
    kotatogram_discovery_directory().join("kotatogram-path.txt")
}

fn remember_kotatogram_executable(path: &str) {
    let path = PathBuf::from(path);
    let storage = KOTATOGRAM_EXECUTABLE.get_or_init(|| Mutex::new(None));
    if let Ok(mut cached) = storage.lock() {
        if cached.as_ref() == Some(&path) {
            return;
        }
        *cached = Some(path.clone());
    }
    let directory = kotatogram_discovery_directory();
    let _ = std::fs::create_dir_all(directory);
    let _ = std::fs::write(
        kotatogram_executable_path_file(),
        path.to_string_lossy().as_bytes(),
    );
}

fn cached_kotatogram_executable() -> Option<PathBuf> {
    let storage = KOTATOGRAM_EXECUTABLE.get_or_init(|| Mutex::new(None));
    if let Ok(cached) = storage.lock() {
        if let Some(path) = cached.clone() {
            return Some(path);
        }
    }
    let path = std::fs::read_to_string(kotatogram_executable_path_file())
        .ok()
        .map(|path| PathBuf::from(path.trim()))
        .filter(|path| path.is_file());
    if let Some(path) = &path {
        if let Ok(mut cached) = storage.lock() {
            *cached = Some(path.clone());
        }
    }
    path
}

fn kotatogram_discovery_pid() -> Option<DWORD> {
    let directory = kotatogram_discovery_directory();
    let mut paths = std::fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with(KOTATOGRAM_DISCOVERY_PREFIX) && name.ends_with(".json")
                })
        })
        .collect::<Vec<_>>();
    paths.sort_by_key(|path| {
        std::fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .ok()
    });
    paths.reverse();

    for path in paths {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let Some(pid) = value
            .get("pid")
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| DWORD::try_from(value).ok())
        else {
            continue;
        };
        if let Some(path) = process_executable_path(pid) {
            if is_kotatogram_executable(&path) {
                remember_kotatogram_executable(&path);
                return Some(pid);
            }
        }
    }
    None
}

fn ensure_dpi_awareness() -> Result<(), String> {
    DPI_AWARENESS
        .get_or_init(|| unsafe {
            if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) != 0 {
                return Ok(());
            }
            // A manifest or an embedding host may have already selected the
            // process awareness. Windows reports that as access denied; it
            // is not a failure for this process.
            let first_error = GetLastError();
            if first_error == ERROR_ACCESS_DENIED || SetProcessDPIAware() != 0 {
                return Ok(());
            }
            let second_error = GetLastError();
            if second_error == ERROR_ACCESS_DENIED {
                Ok(())
            } else {
                Err(format!(
                    "could not set per-monitor DPI awareness (errors {first_error}, {second_error})"
                ))
            }
        })
        .clone()
}

pub fn initialize_desktop() -> Result<(), String> {
    ensure_dpi_awareness()
}

pub fn acquire_single_instance() -> Result<(), String> {
    let name = std::ffi::OsStr::new("Local\\TelegramCheckinScheduler")
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let handle = unsafe { CreateMutexW(null_mut(), FALSE, name.as_ptr()) };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err("could not create the Telegram Checkin single-instance mutex".to_string());
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe { CloseHandle(handle) };
        return Err("Telegram Checkin is already running".to_string());
    }
    if SINGLE_INSTANCE.set(handle as isize).is_err() {
        unsafe { CloseHandle(handle) };
        return Err("could not retain the Telegram Checkin single-instance mutex".to_string());
    }
    Ok(())
}

pub struct PowerRequestGuard {
    handle: isize,
}

impl PowerRequestGuard {
    fn new_display_request() -> Result<Self, String> {
        let mut reason: Vec<u16> = "Telegram check-in automation\0".encode_utf16().collect();
        let mut context: REASON_CONTEXT = unsafe { std::mem::zeroed() };
        context.Version = POWER_REQUEST_CONTEXT_VERSION;
        context.Flags = POWER_REQUEST_CONTEXT_SIMPLE_STRING;
        unsafe {
            *context.Reason.SimpleReasonString_mut() = reason.as_mut_ptr();
        }

        let handle = unsafe { PowerCreateRequest(&mut context) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err("无法创建 Windows 电源请求".to_string());
        }
        if unsafe { PowerSetRequest(handle, PowerRequestDisplayRequired) } == 0 {
            unsafe { CloseHandle(handle) };
            return Err("无法保持显示器开启".to_string());
        }

        Ok(Self {
            handle: handle as isize,
        })
    }

    pub fn for_automation() -> Result<Self, String> {
        // Keep only the display output on for the short automation
        // transaction. This deliberately does not request
        // PowerRequestSystemRequired, so it cannot prevent system sleep.
        let guard = Self::new_display_request()?;
        wake_display();
        Ok(guard)
    }

    /// Keep the display awake for the short period in which GDI captures the
    /// evidence image. This is display-only; it does not prevent system sleep.
    pub fn for_capture() -> Result<Self, String> {
        let guard = Self::new_display_request()?;
        wake_display();
        // The monitor power state and the compositor do not become visible to
        // GDI synchronously with WM_SYSCOMMAND. Give the output a moment to
        // leave the blank state before the first frame is sampled.
        thread::sleep(Duration::from_millis(450));
        Ok(guard)
    }

    /// Re-issue the wake sequence after a blank frame was returned by GDI.
    pub fn wake_for_capture(&self) {
        wake_display();
        thread::sleep(Duration::from_millis(450));
    }
}

fn wake_display() {
    unsafe {
        wake_physical_display();
        // Ask Windows to turn the monitor on. This is a display wake signal,
        // not a system-sleep request.
        let mut result = 0;
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SYSCOMMAND,
            SC_MONITORPOWER as usize,
            -1isize,
            SMTO_ABORTIFHUNG,
            1000,
            &mut result,
        );

        // Some display drivers only restore the client window after an
        // input wake event. A Shift press/release has no text or command side
        // effect, unlike Escape, and is enough to wake those displays.
        keybd_event(VK_SHIFT as u8, 0, 0, 0);
        keybd_event(VK_SHIFT as u8, 0, KEYEVENTF_KEYUP, 0);

        // Hypervisors may keep the guest compositor/API suspended until they
        // observe real pointer input. Move the cursor by one pixel and restore
        // it so the guest receives activity without changing user input.
        let mut point = winapi::shared::windef::POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) != 0 {
            SetCursorPos(point.x.saturating_add(1), point.y);
            SetCursorPos(point.x, point.y);
        }

        if let Some(hwnd) = find_kotatogram_window() {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
}

/// Nudge the guest desktop when a bridge health response reports that the
/// client is alive but its API/compositor is not ready.
pub fn nudge_virtual_desktop() {
    wake_display();
}

unsafe fn wake_physical_display() {
    let Some(hwnd) = find_kotatogram_window() else {
        return;
    };
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return;
    }
    let monitor = WindowsHmonitor(monitor as *mut std::ffi::c_void);
    let mut count = 0u32;
    if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(monitor, &mut count) }.is_err()
        || count == 0
    {
        return;
    }
    let mut physical = vec![PHYSICAL_MONITOR::default(); count as usize];
    if unsafe { GetPhysicalMonitorsFromHMONITOR(monitor, &mut physical) }.is_err() {
        return;
    }
    for item in &physical {
        // MCCS VCP 0xD6 value 0x01 requests the monitor's on state. A display
        // without DDC/CI support simply rejects the request.
        let handle = unsafe { std::ptr::addr_of!(item.hPhysicalMonitor).read_unaligned() };
        unsafe { SetVCPFeature(handle, 0xD6, 0x01) };
    }
    let _ = unsafe { DestroyPhysicalMonitors(&physical) };
}

impl Drop for PowerRequestGuard {
    fn drop(&mut self) {
        let handle = self.handle as winapi::shared::ntdef::HANDLE;
        unsafe {
            PowerClearRequest(handle, PowerRequestDisplayRequired);
            CloseHandle(handle);
        }
    }
}

#[derive(Clone, Copy)]
pub struct EvidenceRegion {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Clone, Copy)]
pub struct CaptureGeometry {
    pub client: EvidenceRegion,
    pub monitor: EvidenceRegion,
}

struct KotatogramWindowSearch {
    kotatogram: HWND,
    kotatogram_pid: Option<DWORD>,
    score: i32,
}

fn process_executable_path(process_id: DWORD) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, process_id);
        if process.is_null() {
            return None;
        }

        let mut path = [0u16; 1024];
        let mut path_len = path.len() as DWORD;
        let found = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut path_len) != 0;
        CloseHandle(process);
        found.then(|| String::from_utf16_lossy(&path[..path_len as usize]))
    }
}

fn is_kotatogram_executable(path: &str) -> bool {
    let name = path.rsplit(['\\', '/']).next().unwrap_or_default();
    name.eq_ignore_ascii_case("Kotatogram.exe")
        || name.eq_ignore_ascii_case("64Gram.exe")
        || (name.eq_ignore_ascii_case("Telegram.exe")
            && path.to_ascii_lowercase().contains("kotatogram"))
}

#[cfg(test)]
mod executable_tests {
    use super::is_kotatogram_executable;

    #[test]
    fn vm_client_paths_accept_64gram_but_reject_unrelated_executables() {
        assert!(is_kotatogram_executable(
            r"C:\Users\skyto\Desktop\新建文件夹\telegram-checkin-64gram-20261121-release\64Gram.exe"
        ));
        assert!(is_kotatogram_executable(r"C:\客户端\64GRAM.EXE"));
        assert!(is_kotatogram_executable(r"C:\Kotatogram\Telegram.exe"));
        assert!(!is_kotatogram_executable(r"C:\64gram\telegram-checkin.exe"));
        assert!(!is_kotatogram_executable(r"C:\64gram\64Gram.exe.bak"));
        assert!(!is_kotatogram_executable(r"C:\Other\Telegram.exe"));
    }
}

unsafe extern "system" fn enum_kotatogram_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    unsafe {
        let mut process_id: DWORD = 0;
        GetWindowThreadProcessId(hwnd, &mut process_id);
        if process_id == 0 {
            return TRUE;
        }

        let search = &mut *(lparam as *mut KotatogramWindowSearch);
        if search
            .kotatogram_pid
            .is_some_and(|expected| expected != process_id)
        {
            return TRUE;
        }

        let Some(executable) = process_executable_path(process_id) else {
            return TRUE;
        };

        if !is_kotatogram_executable(&executable) {
            return TRUE;
        }

        let mut class_buffer = [0u16; 256];
        let class_length =
            GetClassNameW(hwnd, class_buffer.as_mut_ptr(), class_buffer.len() as i32);
        let class = if class_length > 0 {
            String::from_utf16_lossy(&class_buffer[..class_length as usize]).to_ascii_lowercase()
        } else {
            String::new()
        };
        let visible = IsWindowVisible(hwnd) != 0;
        let root = GetAncestor(hwnd, GA_ROOT);
        let owner = GetWindow(hwnd, GW_OWNER);
        let extended_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let is_main_window = class.contains("mainwindow") || class.contains("telegrammain");
        let is_helper_window = class.contains("tooltip")
            || class.contains("popup")
            || class.contains("notification")
            || class.contains("tray");
        let mut client_rect: RECT = std::mem::zeroed();
        let has_usable_client_area = GetClientRect(hwnd, &mut client_rect) != 0
            && client_rect.right - client_rect.left >= 240
            && client_rect.bottom - client_rect.top >= 240;
        // Tray/tooltip/message windows can belong to the same Qt process. They
        // must never be selected as the capture window, even when the main
        // window is currently hidden in the tray. A tray-only main window may
        // temporarily have the hidden taskbar-hider as its owner, so a hidden
        // owner is allowed here while a visible popup owner is not.
        if root != hwnd
            || (!owner.is_null() && IsWindowVisible(owner) != 0)
            || is_helper_window
            || extended_style & WS_EX_TOOLWINDOW != 0
            || !has_usable_client_area
        {
            return TRUE;
        }
        let mut score = 0;
        score += if visible { 200 } else { 0 };
        score += if is_main_window { 1000 } else { 0 };
        score += if owner.is_null() { 50 } else { -100 };
        score += if root == hwnd { 25 } else { -100 };
        score += if extended_style & WS_EX_APPWINDOW != 0 {
            20
        } else {
            0
        };
        score -= if extended_style & WS_EX_TOOLWINDOW != 0 {
            250
        } else {
            0
        };
        score += if has_usable_client_area { 250 } else { 0 };
        score += if GetForegroundWindow() == hwnd {
            500
        } else {
            0
        };

        if score > search.score {
            remember_kotatogram_executable(&executable);
            search.kotatogram = hwnd;
            search.score = score;
        }
    }

    TRUE
}

fn collect_kotatogram_windows() -> KotatogramWindowSearch {
    let mut search = KotatogramWindowSearch {
        kotatogram: null_mut(),
        kotatogram_pid: kotatogram_discovery_pid(),
        score: i32::MIN,
    };
    unsafe {
        EnumWindows(
            Some(enum_kotatogram_window),
            &mut search as *mut KotatogramWindowSearch as LPARAM,
        );
    }
    search
}

pub fn kotatogram_window_candidates() -> Vec<isize> {
    let search = collect_kotatogram_windows();
    [search.kotatogram]
        .into_iter()
        .filter(|hwnd| !hwnd.is_null())
        .map(|hwnd| hwnd as isize)
        .collect()
}

fn find_kotatogram_window() -> Option<HWND> {
    kotatogram_window_candidates()
        .first()
        .copied()
        .map(|hwnd| hwnd as HWND)
}

fn monitor_info(hwnd: HWND) -> Result<MONITORINFO, String> {
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() {
            return Err("无法确定 Kotatogram 所在显示器".to_string());
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as DWORD;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return Err("无法读取 Kotatogram 所在显示器区域".to_string());
        }
        Ok(info)
    }
}

fn capture_geometry(hwnd: HWND) -> Result<CaptureGeometry, String> {
    unsafe {
        if IsWindow(hwnd) == 0 {
            return Err("Kotatogram main window handle is no longer valid".to_string());
        }
    }
    let monitor = monitor_info(hwnd)?;
    unsafe {
        let mut window: RECT = std::mem::zeroed();
        let mut client: RECT = std::mem::zeroed();
        if GetClientRect(hwnd, &mut client) == 0 {
            return Err("failed to read Kotatogram client area".to_string());
        }
        let mut top_left = winapi::shared::windef::POINT {
            x: client.left,
            y: client.top,
        };
        let mut bottom_right = winapi::shared::windef::POINT {
            x: client.right,
            y: client.bottom,
        };
        if ClientToScreen(hwnd, &mut top_left) == 0 || ClientToScreen(hwnd, &mut bottom_right) == 0
        {
            return Err("failed to translate Kotatogram client area".to_string());
        }
        let visible_frame = DwmGetWindowAttribute(
            hwnd,
            9,
            &mut window as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as DWORD,
        ) >= 0;
        if !visible_frame && GetWindowRect(hwnd, &mut window) == 0 {
            return Err("无法读取 Kotatogram 窗口区域".to_string());
        }
        let client_region = EvidenceRegion {
            left: top_left.x.max(monitor.rcMonitor.left),
            top: top_left.y.max(monitor.rcMonitor.top),
            right: bottom_right.x.min(monitor.rcMonitor.right),
            bottom: bottom_right.y.min(monitor.rcMonitor.bottom),
        };
        if client_region.right <= client_region.left || client_region.bottom <= client_region.top {
            return Err(format!(
                "Kotatogram 窗口不在可截图区域内: window=({},{})->({},{}), monitor=({},{})->({},{}), hwnd={:#x}",
                top_left.x,
                top_left.y,
                bottom_right.x,
                bottom_right.y,
                monitor.rcMonitor.left,
                monitor.rcMonitor.top,
                monitor.rcMonitor.right,
                monitor.rcMonitor.bottom,
                hwnd as usize
            ));
        }
        Ok(CaptureGeometry {
            client: client_region,
            monitor: EvidenceRegion {
                left: monitor.rcMonitor.left,
                top: monitor.rcMonitor.top,
                right: monitor.rcMonitor.right,
                bottom: monitor.rcMonitor.bottom,
            },
        })
    }
}

/// Capture the Kotatogram client surface through the window itself instead of
/// relying on whatever happens to be visible at that screen coordinate.  The
/// caller still validates the returned pixels as a devices-page frame.  This
/// is intentionally GDI/PrintWindow, not DXGI: the bridge owns a Qt HWND and
/// PrintWindow can ask that exact client window to render even while it is
/// briefly covered or hidden in the tray.
pub fn capture_kotatogram_client(hwnd_value: isize) -> Result<image::RgbaImage, String> {
    let hwnd = hwnd_value as HWND;
    validate_kotatogram_window_handle(hwnd)?;

    let (width, height) = unsafe {
        let mut client: RECT = std::mem::zeroed();
        if GetClientRect(hwnd, &mut client) == 0 {
            return Err("failed to read Kotatogram client area for PrintWindow".to_string());
        }
        let width = client.right - client.left;
        let height = client.bottom - client.top;
        if width < 240 || height < 240 {
            return Err(format!(
                "Kotatogram client area is too small for PrintWindow: {width}x{height}"
            ));
        }
        (
            u32::try_from(width).map_err(|_| "invalid Kotatogram client width".to_string())?,
            u32::try_from(height).map_err(|_| "invalid Kotatogram client height".to_string())?,
        )
    };
    let width_i32 = i32::try_from(width).map_err(|_| "Kotatogram client width is too large")?;
    let height_i32 = i32::try_from(height).map_err(|_| "Kotatogram client height is too large")?;
    let pixel_count = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|count| count.checked_mul(4))
        .ok_or_else(|| "Kotatogram client image size overflowed".to_string())?;

    const PW_CLIENTONLY: u32 = 1;
    const PW_RENDERFULLCONTENT: u32 = 2;

    let screen_dc: HDC = unsafe { GetDC(std::ptr::null_mut()) };
    if screen_dc.is_null() {
        return Err("GetDC failed while preparing Kotatogram PrintWindow capture".to_string());
    }
    let memory_dc = unsafe { CreateCompatibleDC(screen_dc) };
    if memory_dc.is_null() {
        unsafe {
            ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
        return Err("CreateCompatibleDC failed for Kotatogram PrintWindow capture".to_string());
    }
    let bitmap = unsafe { CreateCompatibleBitmap(screen_dc, width_i32, height_i32) };
    if bitmap.is_null() {
        unsafe {
            DeleteDC(memory_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
        return Err("CreateCompatibleBitmap failed for Kotatogram PrintWindow capture".to_string());
    }
    let previous_object = unsafe { SelectObject(memory_dc, bitmap as HGDIOBJ) };
    if previous_object.is_null() {
        unsafe {
            DeleteObject(bitmap as HGDIOBJ);
            DeleteDC(memory_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
        return Err("SelectObject failed for Kotatogram PrintWindow capture".to_string());
    }

    let print_ok =
        unsafe { PrintWindow(hwnd, memory_dc, PW_CLIENTONLY | PW_RENDERFULLCONTENT) != 0 };
    let mut bitmap_info: BITMAPINFO = unsafe { std::mem::zeroed() };
    bitmap_info.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width_i32,
        biHeight: -height_i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };
    let mut pixels = vec![0u8; pixel_count];
    let scan_lines = if print_ok {
        unsafe {
            GetDIBits(
                memory_dc,
                bitmap,
                0,
                height,
                pixels.as_mut_ptr() as *mut c_void,
                &mut bitmap_info,
                DIB_RGB_COLORS,
            )
        }
    } else {
        0
    };

    unsafe {
        SelectObject(memory_dc, previous_object);
        DeleteObject(bitmap as HGDIOBJ);
        DeleteDC(memory_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
    }

    if !print_ok {
        return Err("PrintWindow did not render the Kotatogram client".to_string());
    }
    if scan_lines != height as i32 {
        return Err(format!(
            "GetDIBits returned {scan_lines} of {height} Kotatogram client scan lines"
        ));
    }

    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    image::RgbaImage::from_raw(width, height, pixels)
        .ok_or_else(|| "failed to construct the Kotatogram client image".to_string())
}

pub fn window_debug(hwnd_value: isize) -> String {
    let hwnd = hwnd_value as HWND;
    unsafe {
        let mut process_id: DWORD = 0;
        GetWindowThreadProcessId(hwnd, &mut process_id);
        let mut class_buffer = [0u16; 256];
        let class_length =
            GetClassNameW(hwnd, class_buffer.as_mut_ptr(), class_buffer.len() as i32);
        let class = if class_length > 0 {
            String::from_utf16_lossy(&class_buffer[..class_length as usize])
        } else {
            String::new()
        };
        let mut window_rect: RECT = std::mem::zeroed();
        let mut client_rect: RECT = std::mem::zeroed();
        let has_window_rect = GetWindowRect(hwnd, &mut window_rect) != 0;
        let has_client_rect = GetClientRect(hwnd, &mut client_rect) != 0;
        let executable = process_executable_path(process_id).unwrap_or_default();
        format!(
            "hwnd={hwnd_value:#x},pid={process_id},class={class:?},visible={},foreground={},root={:#x},owner={:#x},exe={executable:?},window_rect=({},{})->({},{}),client_rect=({},{})->({},{}),window_rect_ok={has_window_rect},client_rect_ok={has_client_rect}",
            IsWindowVisible(hwnd) != 0,
            GetForegroundWindow() == hwnd,
            GetAncestor(hwnd, GA_ROOT) as usize,
            GetWindow(hwnd, GW_OWNER) as usize,
            window_rect.left,
            window_rect.top,
            window_rect.right,
            window_rect.bottom,
            client_rect.left,
            client_rect.top,
            client_rect.right,
            client_rect.bottom,
        )
    }
}

fn set_square_corners(hwnd: HWND, enabled: bool) {
    let preference: DWORD = if enabled { 1 } else { 0 };
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            33,
            &preference as *const DWORD as *const c_void,
            std::mem::size_of::<DWORD>() as DWORD,
        );
    }
}

fn remember_window_state(hwnd: HWND) {
    let storage = ORIGINAL_WINDOW.get_or_init(|| Mutex::new(None));
    let mut snapshot = storage.lock().unwrap();
    if snapshot.is_some() {
        return;
    }
    unsafe {
        let mut placement: WINDOWPLACEMENT = std::mem::zeroed();
        placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as DWORD;
        if GetWindowPlacement(hwnd, &mut placement) != 0 {
            *snapshot = Some(WindowSnapshot {
                hwnd: hwnd as isize,
                placement,
            });
        }
    }
}

fn validate_kotatogram_window_handle(hwnd: HWND) -> Result<(), String> {
    unsafe {
        if IsWindow(hwnd) == 0 {
            return Err("Kotatogram native window handle is no longer valid".to_string());
        }
        let mut process_id: DWORD = 0;
        GetWindowThreadProcessId(hwnd, &mut process_id);
        if process_id == 0 {
            return Err("Kotatogram native window has no owning process".to_string());
        }
        if let Some(expected) = kotatogram_discovery_pid() {
            if process_id != expected {
                return Err(format!(
                    "Kotatogram native window belongs to pid {process_id}, expected {expected}"
                ));
            }
        }
        let Some(executable) = process_executable_path(process_id) else {
            return Err(format!(
                "cannot resolve executable for Kotatogram window pid {process_id}"
            ));
        };
        if !is_kotatogram_executable(&executable) {
            return Err(format!(
                "native window belongs to an unexpected executable: {executable}"
            ));
        }
        let owner = GetWindow(hwnd, GW_OWNER);
        if GetAncestor(hwnd, GA_ROOT) != hwnd || (!owner.is_null() && IsWindowVisible(owner) != 0) {
            return Err("native Kotatogram handle is not a valid top-level window".to_string());
        }
        let extended_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if extended_style & WS_EX_TOOLWINDOW != 0 {
            return Err("native Kotatogram handle is a tool window".to_string());
        }
        let mut class_buffer = [0u16; 256];
        let class_length =
            GetClassNameW(hwnd, class_buffer.as_mut_ptr(), class_buffer.len() as i32);
        let class = if class_length > 0 {
            String::from_utf16_lossy(&class_buffer[..class_length as usize])
        } else {
            String::new()
        };
        let lowered_class = class.to_ascii_lowercase();
        if lowered_class.contains("tooltip")
            || lowered_class.contains("popup")
            || lowered_class.contains("notification")
            || lowered_class.contains("tray")
        {
            return Err(format!(
                "native Kotatogram handle is a helper window: {class}"
            ));
        }
        let mut client_rect: RECT = std::mem::zeroed();
        if GetClientRect(hwnd, &mut client_rect) == 0
            || client_rect.right - client_rect.left < 240
            || client_rect.bottom - client_rect.top < 240
        {
            return Err(format!(
                "native Kotatogram handle has an unusable client area: {class}"
            ));
        }
        remember_kotatogram_executable(&executable);
    }
    Ok(())
}

fn arrange_selected_kotatogram_window(hwnd: HWND) -> Result<isize, String> {
    validate_kotatogram_window_handle(hwnd)?;
    let monitor = monitor_info(hwnd)?;
    let work_width = monitor.rcWork.right - monitor.rcWork.left;
    let work_height = monitor.rcWork.bottom - monitor.rcWork.top;
    let mut process_id = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut process_id);
    }
    let is_64gram = process_executable_path(process_id).is_some_and(|path| {
        path.rsplit(['\\', '/'])
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("64Gram.exe"))
    });
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as i32;
    let (desired_width, desired_height) = if is_64gram {
        (480 * dpi / 96, 800 * dpi / 96)
    } else {
        (KOTATOGRAM_WINDOW_WIDTH, KOTATOGRAM_WINDOW_HEIGHT)
    };
    let width = desired_width.min(work_width);
    let height = desired_height.min(work_height);
    remember_window_state(hwnd);
    unsafe {
        ShowWindow(hwnd, SW_RESTORE);
        ShowWindow(hwnd, SW_SHOW);
        if SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            monitor.rcWork.right - width,
            monitor.rcWork.bottom - height,
            width,
            height,
            SWP_SHOWWINDOW,
        ) == 0
        {
            return Err("could not arrange the Kotatogram main window".to_string());
        }
        // A tray-hidden window can retain a valid DWM thumbnail but remain
        // behind the shell window.  Temporarily putting it above all windows
        // makes the restore visible even when Windows denies a cross-process
        // SetForegroundWindow call; immediately remove the topmost flag so
        // Kotatogram keeps its normal z-order afterwards.
        SetWindowPos(
            hwnd,
            HWND_NOTOPMOST,
            monitor.rcWork.right - width,
            monitor.rcWork.bottom - height,
            width,
            height,
            SWP_SHOWWINDOW,
        );
        set_square_corners(hwnd, true);
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
    }
    for _ in 0..20 {
        let visible = unsafe { IsWindowVisible(hwnd) != 0 };
        let foreground = unsafe { GetForegroundWindow() == hwnd };
        if visible && foreground {
            return Ok(hwnd as isize);
        }
        unsafe {
            ShowWindow(hwnd, SW_RESTORE);
            ShowWindow(hwnd, SW_SHOW);
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(format!(
        "Kotatogram main window did not become visible and foreground after arrangement: {}",
        window_debug(hwnd as isize)
    ))
}

pub fn arrange_kotatogram_window_for_handle(hwnd: isize) -> Result<isize, String> {
    ensure_dpi_awareness()?;
    arrange_selected_kotatogram_window(hwnd as HWND)
}

pub fn arrange_kotatogram_window() -> Result<isize, String> {
    ensure_dpi_awareness()?;
    for _ in 0..40 {
        if let Some(hwnd_value) = kotatogram_window_candidates().first().copied() {
            return arrange_selected_kotatogram_window(hwnd_value as HWND);
        }
        thread::sleep(Duration::from_millis(250));
    }
    Err("Kotatogram window was not found within 10 seconds".to_string())
}

pub fn capture_geometry_for_window(hwnd: isize) -> Result<CaptureGeometry, String> {
    capture_geometry(hwnd as HWND)
}

pub fn focus_window(hwnd: isize) -> Result<(), String> {
    let hwnd = hwnd as HWND;
    validate_kotatogram_window_handle(hwnd)?;
    unsafe {
        ShowWindow(hwnd, SW_RESTORE);
        ShowWindow(hwnd, SW_SHOW);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        SetWindowPos(
            hwnd,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        BringWindowToTop(hwnd);
        SetForegroundWindow(hwnd);
    }
    for _ in 0..20 {
        let visible = unsafe { IsWindowVisible(hwnd) != 0 };
        let foreground = unsafe { GetForegroundWindow() == hwnd };
        if visible && foreground {
            return Ok(());
        }
        unsafe {
            ShowWindow(hwnd, SW_RESTORE);
            ShowWindow(hwnd, SW_SHOW);
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            SetWindowPos(
                hwnd,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err(format!(
        "Kotatogram main window is not visible and foreground; refusing to capture: {}",
        window_debug(hwnd as isize)
    ))
}

pub fn force_window_repaint(hwnd: isize) {
    unsafe {
        InvalidateRect(hwnd as HWND, null_mut(), TRUE);
        UpdateWindow(hwnd as HWND);
    }
    thread::sleep(Duration::from_millis(50));
}

pub fn kotatogram_process_running() -> bool {
    kotatogram_process_id().is_ok()
}

pub fn kotatogram_process_id() -> Result<u32, String> {
    if let Some(process_id) = kotatogram_discovery_pid() {
        return Ok(process_id);
    }

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err("无法枚举 Kotatogram 进程".to_string());
        }

        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as DWORD;
        let mut found = None;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let name_len = entry
                    .szExeFile
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..name_len]);
                if name.eq_ignore_ascii_case("Kotatogram.exe")
                    || name.eq_ignore_ascii_case("64Gram.exe")
                    || name.eq_ignore_ascii_case("Telegram.exe")
                {
                    if let Some(path) = process_executable_path(entry.th32ProcessID) {
                        if is_kotatogram_executable(&path) {
                            remember_kotatogram_executable(&path);
                            found = Some(entry.th32ProcessID);
                            break;
                        }
                    }
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        found.ok_or_else(|| "找不到运行中的 Kotatogram.exe".to_string())
    }
}

pub fn ensure_kotatogram_running() -> Result<bool, String> {
    if kotatogram_process_id().is_ok() {
        return Ok(false);
    }
    let executable = cached_kotatogram_executable().ok_or_else(|| {
        "Kotatogram 未运行，且尚未记录可自动启动的 Kotatogram.exe 路径；请先手动启动一次"
            .to_string()
    })?;
    Command::new(&executable)
        .spawn()
        .map_err(|error| format!("启动 Kotatogram 失败（{}）: {error}", executable.display()))?;

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        if kotatogram_process_id().is_ok() {
            return Ok(true);
        }
        thread::sleep(Duration::from_millis(250));
    }
    Err("Kotatogram 启动后 20 秒内没有进入可用状态".to_string())
}

pub fn restore_window_state() {
    let snapshot = ORIGINAL_WINDOW
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap()
        .take();
    if let Some(snapshot) = snapshot {
        let hwnd = snapshot.hwnd as HWND;
        set_square_corners(hwnd, false);
        unsafe {
            SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            SetWindowPlacement(hwnd, &snapshot.placement);
        }
    } else if let Some(hwnd) = find_kotatogram_window() {
        set_square_corners(hwnd, false);
        unsafe {
            SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        }
    }
}
