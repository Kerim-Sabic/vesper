//! Native controls for the Windows app. The --serve test/automation process
//! does not register global shortcuts or change the desktop.
use std::{
    ptr::{null, null_mut},
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::sync::broadcast;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
};
const TRAY: u32 = WM_APP + 1;
const NOTIFY: u32 = WM_APP + 2;
const HIDE: u32 = WM_APP + 3;
const RESTORE: u32 = WM_APP + 4;
static TASKBAR: AtomicUsize = AtomicUsize::new(0);
const KEYS: [(u8, &str); 3] = [(b'M', "mute"), (b'H', "hangup"), (b'V', "restore")];
static EVENTS: OnceLock<broadcast::Sender<&'static str>> = OnceLock::new();
static HWND_ID: AtomicUsize = AtomicUsize::new(0);
static APP: AtomicUsize = AtomicUsize::new(0);
static KEYS_OK: AtomicUsize = AtomicUsize::new(0);
static TITLE: OnceLock<String> = OnceLock::new();

pub fn start() {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let _ = std::thread::Builder::new()
        .name("vesper-desktop".into())
        .spawn(move || unsafe {
            let instance = GetModuleHandleW(null());
            let class = wide("VesperDesktop");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(callback),
                lpszClassName: class.as_ptr(),
                hInstance: instance,
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return;
            }
            let hwnd = CreateWindowExW(
                0,
                class.as_ptr(),
                class.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() || !add_icon(hwnd) {
                return;
            }
            TASKBAR.store(
                RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) as usize,
                Ordering::Relaxed,
            );
            let _ = TITLE.set(format!("Vesper · {}", uuid::Uuid::new_v4().simple()));
            let _ = EVENTS.set(broadcast::channel(8).0);
            for (i, (key, _)) in KEYS.iter().enumerate() {
                if RegisterHotKey(
                    hwnd,
                    i as i32 + 1,
                    MOD_CONTROL | MOD_SHIFT | MOD_ALT | MOD_NOREPEAT,
                    *key as u32,
                ) != 0
                {
                    KEYS_OK.fetch_or(1 << i, Ordering::Relaxed);
                }
            }
            HWND_ID.store(hwnd as usize, Ordering::Release);
            let _ = tx.send(());
            let mut m = MSG::default();
            while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        });
    let _ = rx.recv_timeout(std::time::Duration::from_secs(2));
}
pub fn close() {
    let hwnd = HWND_ID.load(Ordering::Acquire) as HWND;
    if !hwnd.is_null() {
        unsafe {
            SendMessageTimeoutW(hwnd, WM_CLOSE, 0, 0, SMTO_ABORTIFHUNG, 1000, null_mut());
        }
    }
}
pub fn subscribe() -> Option<broadcast::Receiver<&'static str>> {
    EVENTS.get().map(|e| e.subscribe())
}
pub fn status() -> String {
    serde_json::json!({"keys":KEYS_OK.load(Ordering::Acquire),"title":TITLE.get()}).to_string()
}
pub fn command(text: &str) {
    match text {
        "ring" => post(NOTIFY),
        "hide" => post(HIDE),
        "unload" => post(RESTORE),
        _ => {}
    }
}
fn post(msg: u32) {
    let hwnd = HWND_ID.load(Ordering::Acquire) as HWND;
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, msg, 0, 0);
        }
    }
}
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
fn fill(dst: &mut [u16], text: &str) {
    for (d, c) in dst.iter_mut().zip(text.encode_utf16()) {
        *d = c;
    }
}
fn icon(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as _,
        hWnd: hwnd,
        uID: 1,
        ..Default::default()
    }
}
fn add_icon(hwnd: HWND) -> bool {
    unsafe {
        let mut n = icon(hwnd);
        n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        n.uCallbackMessage = TRAY;
        n.hIcon = LoadIconW(GetModuleHandleW(null()), 1usize as _);
        if n.hIcon.is_null() {
            n.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        fill(&mut n.szTip, "Vesper · Click to show");
        Shell_NotifyIconW(NIM_ADD, &n) != 0
    }
}
fn event(name: &'static str) {
    if let Some(tx) = EVENTS.get() {
        let _ = tx.send(name);
    }
}
// Only hide a window whose title contains this launch's unpredictable token.
// A page in a background tab cannot hide the foreground application.
fn matches_window(hwnd: HWND) -> bool {
    let mut title = [0u16; 256];
    let n = unsafe { GetWindowTextW(hwnd, title.as_mut_ptr(), 256) };
    n > 0
        && TITLE
            .get()
            .is_some_and(|t| String::from_utf16_lossy(&title[..n as usize]).contains(t))
}
fn restore() {
    let app = APP.swap(0, Ordering::AcqRel) as HWND;
    if !app.is_null() && unsafe { !RemovePropW(app, wide("Vesper.Hidden").as_ptr()).is_null() } {
        unsafe {
            ShowWindowAsync(app, SW_RESTORE);
            SetForegroundWindow(app);
        }
    }
    event("restore");
}
unsafe extern "system" fn callback(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            RESTORE => restore(),
            n if n > 0 && n as usize == TASKBAR.load(Ordering::Relaxed) => {
                if !add_icon(hwnd) {
                    restore();
                }
            }
            WM_HOTKEY if (1..=3).contains(&w) => {
                let name = KEYS[w - 1].1;
                if name == "restore" {
                    restore()
                } else {
                    event(name)
                }
            }
            TRAY if matches!(l as u32, WM_LBUTTONUP | WM_RBUTTONUP | NIN_BALLOONUSERCLICK) => {
                restore()
            }
            NOTIFY => {
                let mut n = icon(hwnd);
                n.uFlags = NIF_INFO;
                n.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
                fill(&mut n.szInfoTitle, "Incoming Vesper call");
                fill(&mut n.szInfo, "Click to answer or decline in Vesper.");
                Shell_NotifyIconW(NIM_MODIFY, &n);
            }
            HIDE => {
                let app = GetForegroundWindow();
                if matches_window(app)
                    && APP
                        .compare_exchange(0, app as usize, Ordering::AcqRel, Ordering::Relaxed)
                        .is_ok()
                {
                    if SetPropW(app, wide("Vesper.Hidden").as_ptr(), hwnd) == 0 {
                        APP.store(0, Ordering::Release);
                        event("hide-failed");
                        return 0;
                    }
                    ShowWindowAsync(app, SW_HIDE);
                    event("hidden");
                } else {
                    event("hide-failed");
                }
            }
            WM_CLOSE => {
                restore();
                let n = icon(hwnd);
                Shell_NotifyIconW(NIM_DELETE, &n);
                for i in 1..=3 {
                    UnregisterHotKey(hwnd, i);
                }
                DestroyWindow(hwnd);
                PostQuitMessage(0);
            }
            _ => return DefWindowProcW(hwnd, msg, w, l),
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Creates a temporary Windows tray icon and registers shortcuts"]
    fn tray_and_shortcuts() {
        start();
        let hwnd = HWND_ID.load(Ordering::Acquire) as HWND;
        assert!(!hwnd.is_null());
        let mut events = subscribe().expect("registered tray");
        println!("Registered key mask {}", KEYS_OK.load(Ordering::Acquire));
        for (index, (_, name)) in KEYS.iter().enumerate() {
            unsafe {
                SendMessageW(hwnd, WM_HOTKEY, index + 1, 0);
            }
            assert_eq!(events.try_recv().unwrap(), *name);
        }
        unsafe {
            SendMessageW(hwnd, TRAY, 1, WM_LBUTTONUP as isize);
        }
        assert_eq!(events.try_recv().unwrap(), "restore");
        close();
        assert_eq!(unsafe { IsWindow(hwnd) }, 0);
    }
}
