//! peripheral-battery-monitor tray app v0.1 (Windows, GUI subsystem).
//!
//! Tiny native Win32 tray tool showing battery levels of the user's
//! AULA F108 keyboard (receiver 3554:FA09) and SC580 mouse (receiver
//! 089D:062F), both on 2.4 GHz. Protocols verified on real hardware
//! 2026-12-12 via readtest.rs; this binary reuses exactly the same two
//! whitelisted read-only query frames and resend/timeout policy.
//!
//! Design constraints: zero external dependencies, hand-written Win32
//! FFI, no UI framework, no WebView. The UI thread blocks in
//! GetMessage; a worker thread performs HID queries (at startup, every
//! 5 minutes via a UI timer, and on manual refresh) so the tray never
//! stalls. Single instance via a named mutex. Two tray icons (keyboard
//! glyph + level, mouse glyph + level) and an optional taskbar text
//! bar left of the notification area show both levels at a glance;
//! all graphics are drawn with GDI at runtime, no image resources.

#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(not(windows))]
fn main() {
    eprintln!("peripheral-battery-monitor only runs on Windows; cross-compile with:");
    eprintln!(
        "  cargo build --release --target x86_64-pc-windows-gnu --bin peripheral-battery-monitor"
    );
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    win::run();
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
    use std::sync::mpsc::{Receiver, SyncSender};
    use std::sync::{Mutex, OnceLock};

    type Handle = *mut c_void;
    type Hwnd = *mut c_void;
    type Hicon = *mut c_void;
    type Hmenu = *mut c_void;
    type WndProc = Option<
        unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize,
    >;

    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const HWND_MESSAGE: Hwnd = -3isize as Hwnd;

    // Window messages
    const WM_PAINT: u32 = 0x000F;
    const WM_SHOWWINDOW: u32 = 0x0018;
    const WM_ERASEBKGND: u32 = 0x0014;
    const WM_DESTROY: u32 = 0x0002;
    const WM_CLOSE: u32 = 0x0010;
    const WM_COMMAND: u32 = 0x0111;
    const WM_TIMER: u32 = 0x0113;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_CONTEXTMENU: u32 = 0x007B;
    const WM_APP: u32 = 0x8000;
    const WM_APP_UPDATE: u32 = WM_APP + 1; // worker -> UI: state changed
    const WM_APP_TRAY: u32 = WM_APP + 2; // tray icon callback

    const TIMER_ID: usize = 1;
    const TIMER_ID_BAR: usize = 2;
    const POLL_INTERVAL_MS: u32 = 5 * 60 * 1000;
    const BAR_CHECK_MS: u32 = 2000;

    const ID_REFRESH: usize = 1001;
    const ID_AUTOSTART: usize = 1002;
    const ID_EXIT: usize = 1003;
    const ID_BAR: usize = 1004;

    // Shell_NotifyIcon
    const NIM_ADD: u32 = 0x0000_0000;
    const NIM_MODIFY: u32 = 0x0000_0001;
    const NIM_DELETE: u32 = 0x0000_0002;
    const NIF_MESSAGE: u32 = 0x0000_0001;
    const NIF_ICON: u32 = 0x0000_0002;
    const NIF_TIP: u32 = 0x0000_0004;
    const NIF_INFO: u32 = 0x0000_0010;
    const NIIF_INFO: u32 = 0x0000_0001;
    const NIIF_WARNING: u32 = 0x0000_0002;

    // Menu flags
    const MF_STRING: u32 = 0x0000_0000;
    const MF_SEPARATOR: u32 = 0x0000_0800;
    const MF_CHECKED: u32 = 0x0000_0008;
    const TPM_RIGHTBUTTON: u32 = 0x0000_0002;
    const TPM_RETURNCMD: u32 = 0x0000_0100;

    // Registry
    const HKEY_CURRENT_USER: Handle = 0x8000_0001usize as Handle;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const KEY_SET_VALUE: u32 = 0x0002;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const ERROR_SUCCESS: i32 = 0;
    const ERROR_ALREADY_EXISTS: u32 = 183;

    // HID / file I/O (same constants as readtest.rs)
    const DIGCF_PRESENT: u32 = 0x0000_0002;
    const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const ERROR_IO_PENDING: u32 = 997;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;

    // ------------------------------------------------------------------
    // Shared state
    // ------------------------------------------------------------------

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Status {
        Unknown,
        Battery(u8),
        Charging,
        Full,
        Offline,
    }

    struct DeviceState {
        label: &'static str,
        status: Status,
        /// Last real battery level (never the pinned 100 while charging).
        last_level: Option<u8>,
        /// "HH:MM" of the last real level.
        last_time: String,
        low_warned: bool,
    }

    impl DeviceState {
        fn new(label: &'static str) -> Self {
            DeviceState {
                label,
                status: Status::Unknown,
                last_level: None,
                last_time: String::new(),
                low_warned: false,
            }
        }

        fn short(&self) -> String {
            match self.status {
                Status::Battery(level) => format!("{} {}%", self.label, level),
                Status::Charging => match self.last_level {
                    Some(level) => format!("{} 充电中（上次 {}%）", self.label, level),
                    None => format!("{} 充电中", self.label),
                },
                Status::Full => format!("{} 已充满", self.label),
                Status::Unknown | Status::Offline => match self.last_level {
                    Some(level) => format!(
                        "{} 未连接/休眠（上次 {}% {}）",
                        self.label, level, self.last_time
                    ),
                    None => format!("{} 未连接/休眠", self.label),
                },
            }
        }

        /// Percent text + colour for icons / taskbar bar.
        /// Charging shows the last real level (never the pinned 100).
        fn level_display(&self) -> (String, u32) {
            match self.status {
                Status::Battery(level) => (format!("{}", level), level_color(level)),
                Status::Charging => match self.last_level {
                    Some(level) => (format!("{}", level), rgb(0x42, 0xA5, 0xF5)),
                    None => ("--".to_string(), rgb(0x42, 0xA5, 0xF5)),
                },
                Status::Full => ("100".to_string(), rgb(0x42, 0xA5, 0xF5)),
                Status::Unknown | Status::Offline => match self.last_level {
                    Some(level) => (format!("{}", level), rgb(0x9E, 0x9E, 0x9E)),
                    None => ("--".to_string(), rgb(0x9E, 0x9E, 0x9E)),
                },
            }
        }

        fn detail(&self) -> String {
            match self.status {
                Status::Battery(level) => {
                    if level <= 20 {
                        format!("{}：{}%（电量低，请充电）", self.label, level)
                    } else {
                        format!("{}：{}%（电池供电）", self.label, level)
                    }
                }
                Status::Charging => match self.last_level {
                    Some(level) => format!(
                        "{}：充电中（充电时上报恒为 100%，上次真实电量 {}%，{}）",
                        self.label, level, self.last_time
                    ),
                    None => format!("{}：充电中", self.label),
                },
                Status::Full => format!("{}：已充满/插线", self.label),
                Status::Unknown | Status::Offline => match self.last_level {
                    Some(level) => format!(
                        "{}：未连接/休眠（上次 {}%，{}）",
                        self.label, level, self.last_time
                    ),
                    None => format!("{}：未连接/休眠（尚无读数）", self.label),
                },
            }
        }
    }

    struct State {
        devices: [DeviceState; 2],
        /// Balloon notifications queued by the worker, drained by the UI.
        pending: Vec<(String, String, bool)>, // (title, body, is_warning)
    }

    fn state() -> &'static Mutex<State> {
        static STATE: OnceLock<Mutex<State>> = OnceLock::new();
        STATE.get_or_init(|| {
            Mutex::new(State {
                devices: [
                    DeviceState::new("F108 键盘"),
                    DeviceState::new("SC580 鼠标"),
                ],
                pending: Vec::new(),
            })
        })
    }

    static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
    static BAR_HWND: AtomicIsize = AtomicIsize::new(0);
    static CURRENT_ICONS: [AtomicIsize; 2] =
        [AtomicIsize::new(0), AtomicIsize::new(0)];
    /// Cached overlay rect (x, y, w, h) packed for change detection.
    static BAR_RECT: Mutex<Option<(i32, i32, i32, i32)>> = Mutex::new(None);
    static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

    fn trigger_sender() -> &'static Mutex<Option<SyncSender<()>>> {
        static TX: OnceLock<Mutex<Option<SyncSender<()>>>> = OnceLock::new();
        TX.get_or_init(|| Mutex::new(None))
    }

    fn request_refresh() {
        if let Ok(guard) = trigger_sender().lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.try_send(()); // coalesce if already queued
            }
        }
    }

    /// Apply one fresh reading; queue a low-battery balloon at most
    /// once per discharge cycle (reset above 30% or while charging).
    fn apply_reading(index: usize, status: Status) {
        let mut st = state().lock().unwrap();
        let dev = &mut st.devices[index];
        dev.status = status;
        match status {
            Status::Battery(level) => {
                dev.last_level = Some(level);
                dev.last_time = now_hhmm();
                if level > 30 {
                    dev.low_warned = false;
                } else if level <= 20 && !dev.low_warned {
                    dev.low_warned = true;
                    let title = "外设电量低".to_string();
                    let body = format!("{} 只剩 {}%，请及时充电。", dev.label, level);
                    st.pending.push((title, body, true));
                }
            }
            Status::Charging | Status::Full => {
                dev.low_warned = false;
            }
            Status::Unknown | Status::Offline => {}
        }
    }

    fn notify_ui() {
        let hwnd = MAIN_HWND.load(Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd as Hwnd, WM_APP_UPDATE, 0, 0);
            }
        }
    }

    // ------------------------------------------------------------------
    // Worker thread: query both devices, then wait for triggers.
    // ------------------------------------------------------------------

    fn worker(rx: Receiver<()>) {
        loop {
            apply_reading(0, query_f108());
            notify_ui();
            apply_reading(1, query_sc580());
            notify_ui();
            // Block until the 5-minute UI timer or a manual refresh.
            if rx.recv().is_err() {
                return;
            }
            // Drain coalesced triggers.
            while rx.try_recv().is_ok() {}
        }
    }

    // ------------------------------------------------------------------
    // Entry point
    // ------------------------------------------------------------------

    pub fn run() {
        unsafe {
            // Per-monitor DPI awareness so overlay coordinates and
            // font scaling use physical pixels. -4 = PER_MONITOR_AWARE_V2.
            SetProcessDpiAwarenessContext(-4isize as Handle);
            // Single instance: second launch exits silently.
            let mutex_name = wide_null("Local\\PeripheralBatteryMonitor.SingleInstance");
            let mutex = CreateMutexW(std::ptr::null_mut(), 0, mutex_name.as_ptr());
            if mutex.is_null() || GetLastError() == ERROR_ALREADY_EXISTS {
                return;
            }
            // Intentionally leaked: held for the process lifetime.

            let taskbar_msg =
                RegisterWindowMessageW(wide_null("TaskbarCreated").as_ptr());
            TASKBAR_CREATED_MSG.store(taskbar_msg, Ordering::SeqCst);

            let class_name = wide_null("PeripheralBatteryMonitorTray");
            let instance = GetModuleHandleW(std::ptr::null());
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                wnd_proc: Some(wnd_proc),
                cls_extra: 0,
                wnd_extra: 0,
                instance,
                icon: std::ptr::null_mut(),
                cursor: std::ptr::null_mut(),
                background: std::ptr::null_mut(),
                menu_name: std::ptr::null(),
                class_name: class_name.as_ptr(),
                icon_small: std::ptr::null_mut(),
            };
            if RegisterClassExW(&wc) == 0 {
                return;
            }
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                wide_null("peripheral-battery-monitor").as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                return;
            }
            MAIN_HWND.store(hwnd as isize, Ordering::SeqCst);

            // Worker thread + trigger channel (capacity 1: coalescing).
            let (tx, rx) = std::sync::mpsc::sync_channel::<()>(1);
            *trigger_sender().lock().unwrap() = Some(tx);
            std::thread::spawn(move || worker(rx));

            tray_add(hwnd);
            create_bar();
            SetTimer(hwnd, TIMER_ID, POLL_INTERVAL_MS, None);
            SetTimer(hwnd, TIMER_ID_BAR, BAR_CHECK_MS, None);

            // Message loop: blocks in GetMessage, zero idle CPU.
            let mut msg = Msg::default();
            loop {
                let ret = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
                if ret <= 0 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            tray_delete(hwnd);
            for slot in &CURRENT_ICONS {
                let icon = slot.swap(0, Ordering::SeqCst);
                if icon != 0 {
                    DestroyIcon(icon as Hicon);
                }
            }
            let bar = BAR_HWND.swap(0, Ordering::SeqCst);
            if bar != 0 {
                DestroyWindow(bar as Hwnd);
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: Hwnd,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        if msg == TASKBAR_CREATED_MSG.load(Ordering::SeqCst) && msg != 0 {
            // Explorer restarted: re-add tray icons, reposition bar.
            tray_add(hwnd);
            *BAR_RECT.lock().unwrap() = None;
            refresh_bar(true);
            return 0;
        }
        match msg {
            WM_APP_UPDATE => {
                update_tray(hwnd);
                refresh_bar(false);
                drain_notifications(hwnd);
                0
            }
            WM_APP_TRAY => {
                let event = (lparam as u32) & 0xFFFF;
                match event {
                    WM_LBUTTONUP => show_detail_balloon(hwnd),
                    WM_RBUTTONUP | WM_CONTEXTMENU => show_menu(hwnd),
                    _ => {}
                }
                0
            }
            WM_TIMER => {
                if wparam == TIMER_ID {
                    request_refresh();
                } else if wparam == TIMER_ID_BAR {
                    refresh_bar(false);
                }
                0
            }
            WM_COMMAND => {
                match wparam & 0xFFFF {
                    ID_REFRESH => request_refresh(),
                    ID_AUTOSTART => toggle_autostart(),
                    ID_BAR => toggle_bar(),
                    ID_EXIT => {
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                KillTimer(hwnd, TIMER_ID);
                KillTimer(hwnd, TIMER_ID_BAR);
                tray_delete(hwnd);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    // ------------------------------------------------------------------
    // Tray icon
    // ------------------------------------------------------------------

    fn tooltip_text(index: usize) -> String {
        let st = state().lock().unwrap();
        st.devices[index].short()
    }

    fn fill_wide(dst: &mut [u16], text: &str) {
        let units: Vec<u16> = text.encode_utf16().collect();
        let n = units.len().min(dst.len() - 1);
        dst[..n].copy_from_slice(&units[..n]);
        dst[n] = 0;
    }

    /// Tray icon ids: 1 = keyboard, 2 = mouse.
    fn base_notify_data(hwnd: Hwnd, id: u32) -> NotifyIconDataW {
        let mut nid = NotifyIconDataW::default();
        nid.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
        nid.hwnd = hwnd;
        nid.id = id;
        nid
    }

    fn tray_add(hwnd: Hwnd) {
        unsafe {
            for index in 0..2 {
                let icon = make_device_icon(index);
                let mut nid = base_notify_data(hwnd, index as u32 + 1);
                nid.flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                nid.callback_message = WM_APP_TRAY;
                nid.icon = icon;
                fill_wide(&mut nid.tip, &tooltip_text(index));
                Shell_NotifyIconW(NIM_ADD, &nid);
                let old = CURRENT_ICONS[index].swap(icon as isize, Ordering::SeqCst);
                if old != 0 && old != icon as isize {
                    DestroyIcon(old as Hicon);
                }
            }
        }
    }

    fn tray_delete(hwnd: Hwnd) {
        unsafe {
            for index in 0..2 {
                let nid = base_notify_data(hwnd, index as u32 + 1);
                Shell_NotifyIconW(NIM_DELETE, &nid);
            }
        }
    }

    fn update_tray(hwnd: Hwnd) {
        unsafe {
            for index in 0..2 {
                let icon = make_device_icon(index);
                let mut nid = base_notify_data(hwnd, index as u32 + 1);
                nid.flags = NIF_ICON | NIF_TIP;
                nid.icon = icon;
                fill_wide(&mut nid.tip, &tooltip_text(index));
                Shell_NotifyIconW(NIM_MODIFY, &nid);
                let old = CURRENT_ICONS[index].swap(icon as isize, Ordering::SeqCst);
                if old != 0 && old != icon as isize {
                    DestroyIcon(old as Hicon);
                }
            }
        }
    }

    fn show_balloon(hwnd: Hwnd, title: &str, body: &str, warning: bool) {
        unsafe {
            let mut nid = base_notify_data(hwnd, 1);
            nid.flags = NIF_INFO;
            fill_wide(&mut nid.info_title, title);
            fill_wide(&mut nid.info, body);
            nid.info_flags = if warning { NIIF_WARNING } else { NIIF_INFO };
            Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn show_detail_balloon(hwnd: Hwnd) {
        let body = {
            let st = state().lock().unwrap();
            format!(
                "{}\n{}",
                st.devices[0].detail(),
                st.devices[1].detail()
            )
        };
        show_balloon(hwnd, "无线外设电量", &body, false);
    }

    fn drain_notifications(hwnd: Hwnd) {
        let pending: Vec<(String, String, bool)> = {
            let mut st = state().lock().unwrap();
            std::mem::take(&mut st.pending)
        };
        for (title, body, warning) in pending {
            show_balloon(hwnd, &title, &body, warning);
        }
    }

    fn show_menu(hwnd: Hwnd) {
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(
                menu,
                MF_STRING,
                ID_REFRESH,
                wide_null("立即刷新").as_ptr(),
            );
            let auto_flags = MF_STRING
                | if autostart_enabled() { MF_CHECKED } else { 0 };
            AppendMenuW(
                menu,
                auto_flags,
                ID_AUTOSTART,
                wide_null("开机自启").as_ptr(),
            );
            let bar_flags =
                MF_STRING | if bar_enabled() { MF_CHECKED } else { 0 };
            AppendMenuW(
                menu,
                bar_flags,
                ID_BAR,
                wide_null("任务栏电量条").as_ptr(),
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING, ID_EXIT, wide_null("退出").as_ptr());

            let mut pt = Point::default();
            GetCursorPos(&mut pt);
            // Required so the menu dismisses correctly for tray icons.
            SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD,
                pt.x,
                pt.y,
                0,
                hwnd,
                std::ptr::null(),
            );
            DestroyMenu(menu);
            PostMessageW(hwnd, 0, 0, 0); // WM_NULL: menu dismissal fix
            if cmd != 0 {
                // Menu may be owned by the overlay bar; commands are
                // always handled by the main (message-only) window.
                let main = MAIN_HWND.load(Ordering::SeqCst);
                let target = if main != 0 { main as Hwnd } else { hwnd };
                PostMessageW(target, WM_COMMAND, cmd as usize, 0);
            }
        }
    }

    // ------------------------------------------------------------------
    // Autostart (HKCU\...\Run)
    // ------------------------------------------------------------------

    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const RUN_VALUE: &str = "PeripheralBatteryMonitor";

    fn autostart_enabled() -> bool {
        unsafe {
            let mut key: Handle = std::ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide_null(RUN_KEY).as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut key,
            ) != ERROR_SUCCESS
            {
                return false;
            }
            let mut kind = 0u32;
            let mut size = 0u32;
            let ret = RegQueryValueExW(
                key,
                wide_null(RUN_VALUE).as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                std::ptr::null_mut(),
                &mut size,
            );
            RegCloseKey(key);
            ret == ERROR_SUCCESS
        }
    }

    fn toggle_autostart() {
        unsafe {
            let mut key: Handle = std::ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide_null(RUN_KEY).as_ptr(),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut key,
            ) != ERROR_SUCCESS
            {
                return;
            }
            if autostart_enabled() {
                RegDeleteValueW(key, wide_null(RUN_VALUE).as_ptr());
            } else if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\"", exe.display());
                let wide = wide_null(&cmd);
                RegSetValueExW(
                    key,
                    wide_null(RUN_VALUE).as_ptr(),
                    0,
                    REG_SZ,
                    wide.as_ptr() as *const u8,
                    (wide.len() * 2) as u32,
                );
            }
            RegCloseKey(key);
        }
    }

    // ------------------------------------------------------------------
    // Dual tray icons (A scheme): keyboard glyph + level number on
    // one icon, mouse glyph + level number on the other. Drawn at
    // 32x32 with thick white strokes and a bold number filling the
    // lower half so digits stay readable at 16-24 px tray size.
    // Alpha is derived from the drawn pixels (black = transparent),
    // so the icon blends into the dark taskbar with no square plate.
    // ------------------------------------------------------------------

    fn level_color(level: u8) -> u32 {
        match level {
            0..=20 => rgb(0xFF, 0x52, 0x52),
            21..=50 => rgb(0xFF, 0xB3, 0x00),
            _ => rgb(0x69, 0xF0, 0x6E),
        }
    }

    fn rgb(r: u8, g: u8, b: u8) -> u32 {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn make_device_icon(index: usize) -> Hicon {
        let (text, color) = {
            let st = state().lock().unwrap();
            st.devices[index].level_display()
        };
        unsafe {
            let screen_dc = GetDC(std::ptr::null_mut());
            let dc = CreateCompatibleDC(screen_dc);

            // 32bpp top-down DIB so we can post-process alpha.
            let mut bmi = BitmapInfo::default();
            bmi.header.size = std::mem::size_of::<BitmapInfoHeader>() as u32;
            bmi.header.width = 32;
            bmi.header.height = -32;
            bmi.header.planes = 1;
            bmi.header.bit_count = 32;
            bmi.header.compression = 0; // BI_RGB
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                dc,
                &bmi,
                0, // DIB_RGB_COLORS
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits.is_null() {
                DeleteDC(dc);
                ReleaseDC(std::ptr::null_mut(), screen_dc);
                return std::ptr::null_mut();
            }
            let old_bitmap = SelectObject(dc, bitmap);

            // Black background (= transparent after alpha pass).
            let black = CreateSolidBrush(0);
            let old_brush = SelectObject(dc, black);
            let null_pen = CreatePen(0, 1, 0);
            let old_pen = SelectObject(dc, null_pen);
            Rectangle(dc, -1, -1, 33, 33);
            DeleteObject(black);
            DeleteObject(null_pen);

            // Device glyph, top half, thick white strokes.
            let white_pen = CreatePen(0, 3, rgb(0xFF, 0xFF, 0xFF));
            let hollow = GetStockObject(5); // HOLLOW_BRUSH
            SelectObject(dc, white_pen);
            SelectObject(dc, hollow);
            if index == 0 {
                // Keyboard: wide rounded rect + key dots.
                RoundRect(dc, 2, 2, 30, 15, 4, 4);
                let dot_brush = CreateSolidBrush(rgb(0xFF, 0xFF, 0xFF));
                SelectObject(dc, dot_brush);
                let dot_pen = CreatePen(0, 1, rgb(0xFF, 0xFF, 0xFF));
                SelectObject(dc, dot_pen);
                for row in 0..2 {
                    for col in 0..5 {
                        let x = 6 + col * 5;
                        let y = 5 + row * 5;
                        Rectangle(dc, x, y, x + 3, y + 3);
                    }
                }
                DeleteObject(dot_brush);
                DeleteObject(dot_pen);
            } else {
                // Mouse: tall rounded rect + wheel line.
                RoundRect(dc, 10, 1, 23, 16, 9, 9);
                MoveToEx(dc, 16, 4, std::ptr::null_mut());
                LineTo(dc, 16, 9);
            }
            DeleteObject(white_pen);

            // Level number, lower half, bold and as large as fits.
            let font = CreateFontW(
                -17,
                0,
                0,
                0,
                700, // bold
                0,
                0,
                0,
                0, // DEFAULT_CHARSET
                0,
                0,
                4, // ANTIALIASED_QUALITY
                0,
                wide_null("Segoe UI").as_ptr(),
            );
            let old_font = SelectObject(dc, font);
            SetBkMode(dc, 1); // TRANSPARENT
            SetTextColor(dc, color);
            let mut rect = Rect { left: 0, top: 14, right: 32, bottom: 32 };
            let wide = wide_null(&text);
            DrawTextW(
                dc,
                wide.as_ptr(),
                -1,
                &mut rect,
                0x0001 | 0x0020, // DT_CENTER | DT_SINGLELINE
            );
            SelectObject(dc, old_font);
            DeleteObject(font);

            SelectObject(dc, old_brush);
            SelectObject(dc, old_pen);
            SelectObject(dc, old_bitmap);
            DeleteDC(dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);

            // Alpha pass: black -> transparent, drawn pixels -> opaque
            // (anti-aliased edges get proportional alpha).
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u8, 32 * 32 * 4);
            for px in pixels.chunks_exact_mut(4) {
                let m = px[0].max(px[1]).max(px[2]);
                px[3] = if m < 24 { 0 } else { 255 };
            }

            let mask_bits = [0u8; 32 * 4];
            let mask = CreateBitmap(32, 32, 1, 1, mask_bits.as_ptr() as *const c_void);
            let mut info = IconInfo {
                is_icon: 1,
                hotspot_x: 0,
                hotspot_y: 0,
                mask_bitmap: mask,
                color_bitmap: bitmap,
            };
            let icon = CreateIconIndirect(&mut info);
            DeleteObject(mask);
            DeleteObject(bitmap);
            icon
        }
    }

    // ------------------------------------------------------------------
    // Taskbar text bar: transparent overlay just left of the
    // notification area showing both levels as text, e.g.
    // "键盘 100%  鼠标 56%". Layered window with black colour key;
    // clicks work (left = refresh + detail, right = same menu).
    // Position is re-checked every 2 s and only moved when changed;
    // hidden while a fullscreen app is in the foreground.
    // ------------------------------------------------------------------

    const SETTINGS_KEY: &str = "Software\\PeripheralBatteryMonitor";
    const SETTINGS_BAR_VALUE: &str = "TaskbarBar";

    fn bar_enabled() -> bool {
        unsafe {
            let mut key: Handle = std::ptr::null_mut();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                wide_null(SETTINGS_KEY).as_ptr(),
                0,
                KEY_QUERY_VALUE,
                &mut key,
            ) != ERROR_SUCCESS
            {
                return true; // default on
            }
            let mut kind = 0u32;
            let mut value = 1u32;
            let mut size = 4u32;
            let ret = RegQueryValueExW(
                key,
                wide_null(SETTINGS_BAR_VALUE).as_ptr(),
                std::ptr::null_mut(),
                &mut kind,
                &mut value as *mut u32 as *mut u8,
                &mut size,
            );
            RegCloseKey(key);
            ret != ERROR_SUCCESS || value != 0
        }
    }

    fn toggle_bar() {
        let enable = !bar_enabled();
        unsafe {
            let mut key: Handle = std::ptr::null_mut();
            let mut disposition = 0u32;
            if RegCreateKeyExW(
                HKEY_CURRENT_USER,
                wide_null(SETTINGS_KEY).as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_SET_VALUE,
                std::ptr::null_mut(),
                &mut key,
                &mut disposition,
            ) == ERROR_SUCCESS
            {
                let value: u32 = if enable { 1 } else { 0 };
                RegSetValueExW(
                    key,
                    wide_null(SETTINGS_BAR_VALUE).as_ptr(),
                    0,
                    REG_DWORD,
                    &value as *const u32 as *const u8,
                    4,
                );
                RegCloseKey(key);
            }
        }
        *BAR_RECT.lock().unwrap() = None;
        refresh_bar(true);
    }

    /// (text, colour, bold) segments for the bar.
    fn bar_segments() -> Vec<(String, u32, bool)> {
        let st = state().lock().unwrap();
        let mut segs = Vec::new();
        let labels = ["键盘 ", "鼠标 "];
        for (i, dev) in st.devices.iter().enumerate() {
            if i > 0 {
                segs.push(("   ".to_string(), 0, false));
            }
            segs.push((labels[i].to_string(), rgb(0xFF, 0xFF, 0xFF), false));
            let (num, color) = dev.level_display();
            let text = match dev.status {
                Status::Charging => {
                    if num == "--" {
                        "充电中".to_string()
                    } else {
                        format!("{}% 充电", num)
                    }
                }
                Status::Full => "已充满".to_string(),
                _ => format!("{}%", num),
            };
            segs.push((text, color, true));
        }
        segs
    }

    fn bar_fonts(dpi: u32) -> (Handle, Handle) {
        // 12 pt at the taskbar DPI, matching the clock's size class.
        let height = -((12 * dpi as i32 + 36) / 72);
        unsafe {
            let face = wide_null("Microsoft YaHei UI");
            let regular = CreateFontW(
                height, 0, 0, 0, 400, 0, 0, 0, 0, 0, 0, 4, 0, face.as_ptr(),
            );
            let bold = CreateFontW(
                height, 0, 0, 0, 700, 0, 0, 0, 0, 0, 0, 4, 0, face.as_ptr(),
            );
            (regular, bold)
        }
    }

    fn measure_bar_width(dpi: u32) -> i32 {
        // Cache by segment text + dpi; measuring every 2 s tick with
        // unchanged text would be wasted GDI work.
        static CACHE: Mutex<Option<(String, u32, i32)>> = Mutex::new(None);
        let segs = bar_segments();
        let key: String = segs.iter().map(|(t, _, _)| t.as_str()).collect();
        if let Some((k, d, w)) = CACHE.lock().unwrap().as_ref() {
            if *k == key && *d == dpi {
                return *w;
            }
        }
        let width = unsafe {
            let dc = GetDC(std::ptr::null_mut());
            let (regular, bold) = bar_fonts(dpi);
            let mut total = 0i32;
            for (text, _, is_bold) in &segs {
                let old = SelectObject(dc, if *is_bold { bold } else { regular });
                let wide: Vec<u16> = text.encode_utf16().collect();
                let mut size = Size::default();
                GetTextExtentPoint32W(dc, wide.as_ptr(), wide.len() as i32, &mut size);
                total += size.cx;
                SelectObject(dc, old);
            }
            DeleteObject(regular);
            DeleteObject(bold);
            ReleaseDC(std::ptr::null_mut(), dc);
            // Horizontal padding, DPI-scaled.
            total + (16 * dpi as i32) / 96
        };
        *CACHE.lock().unwrap() = Some((key, dpi, width));
        width
    }

    fn create_bar() {
        unsafe {
            let class_name = wide_null("PeripheralBatteryMonitorBar");
            let instance = GetModuleHandleW(std::ptr::null());
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                wnd_proc: Some(bar_wnd_proc),
                cls_extra: 0,
                wnd_extra: 0,
                instance,
                icon: std::ptr::null_mut(),
                cursor: LoadCursorW(std::ptr::null_mut(), 32512 as *const u16),
                background: std::ptr::null_mut(),
                menu_name: std::ptr::null(),
                class_name: class_name.as_ptr(),
                icon_small: std::ptr::null_mut(),
            };
            if RegisterClassExW(&wc) == 0 {
                return;
            }
            // WS_POPUP | WS_VISIBLE handled via ShowWindow in
            // refresh_bar; ex-styles: topmost, tool window (no taskbar
            // button / Alt-Tab), layered (colour-key transparency),
            // no-activate (clicks don't steal focus).
            let hwnd = CreateWindowExW(
                0x0000_0008 | 0x0000_0080 | 0x0008_0000 | 0x0800_0000,
                class_name.as_ptr(),
                wide_null("peripheral-battery-monitor bar").as_ptr(),
                0x8000_0000, // WS_POPUP
                0,
                0,
                10,
                10,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                return;
            }
            // Black pixels become transparent.
            SetLayeredWindowAttributes(hwnd, 0, 255, 0x0000_0001); // LWA_COLORKEY
            BAR_HWND.store(hwnd as isize, Ordering::SeqCst);
            refresh_bar(true);
        }
    }

    fn window_class_is(hwnd: Hwnd, names: &[&str]) -> bool {
        unsafe {
            let mut buf = [0u16; 64];
            let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 {
                return false;
            }
            let class = String::from_utf16_lossy(&buf[..n as usize]);
            names.iter().any(|name| class == *name)
        }
    }

    fn fullscreen_foreground() -> bool {
        unsafe {
            // Shell notification state. QUNS values (shellapi.h):
            // 1 not present, 2 busy, 3 running D3D full-screen,
            // 4 presentation mode, 5 accepts notifications,
            // 6 quiet time, 7 app. Only 3 and 4 mean "do not draw
            // over the foreground app".
            const QUNS_RUNNING_D3D_FULL_SCREEN: i32 = 3;
            const QUNS_PRESENTATION_MODE: i32 = 4;
            let mut state = 0i32;
            if SHQueryUserNotificationState(&mut state) == 0
                && (state == QUNS_RUNNING_D3D_FULL_SCREEN
                    || state == QUNS_PRESENTATION_MODE)
            {
                return true;
            }
            let fg = GetForegroundWindow();
            if fg.is_null()
                || fg == GetDesktopWindow()
                || fg == GetShellWindow()
                || fg as isize == BAR_HWND.load(Ordering::SeqCst)
                || fg as isize == MAIN_HWND.load(Ordering::SeqCst)
            {
                return false;
            }
            // Shell surfaces are never a fullscreen app. In
            // particular WorkerW (desktop icons / wallpaper host)
            // covers the whole monitor and becomes the foreground
            // window after clicking the desktop; the old check
            // mistook it for a fullscreen app and hid the bar
            // until some other window took focus.
            if window_class_is(
                fg,
                &[
                    "Progman",
                    "WorkerW",
                    "Shell_TrayWnd",
                    "Shell_SecondaryTrayWnd",
                    "PeripheralBatteryMonitorBar",
                    "#32768", // popup menu
                ],
            ) {
                return false;
            }
            let mut rect = Rect::default();
            if GetWindowRect(fg, &mut rect) == 0 {
                return false;
            }
            let monitor = MonitorFromWindow(fg, 2); // MONITOR_DEFAULTTONEAREST
            if monitor.is_null() {
                return false;
            }
            let mut info = MonitorInfo::default();
            info.size = std::mem::size_of::<MonitorInfo>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return false;
            }
            let m = info.monitor_rect;
            let covers_monitor = rect.left <= m.left
                && rect.top <= m.top
                && rect.right >= m.right
                && rect.bottom >= m.bottom;
            if !covers_monitor {
                return false;
            }
            // A maximised ordinary window covers the work area but
            // leaves the taskbar strip visible; only treat the
            // window as fullscreen if it also extends past the
            // work area over where the taskbar sits.
            let work = info.work_rect;
            if rect.bottom <= work.bottom + 2 && work.bottom < m.bottom {
                return false;
            }
            // Fullscreen apps (games, F11 video) are borderless;
            // a captioned window covering the monitor is a
            // maximised app with the taskbar auto-hidden or similar,
            // not something the bar must yield to.
            const GWL_STYLE: i32 = -16;
            const WS_CAPTION: isize = 0x00C0_0000;
            if GetWindowLongPtrW(fg, GWL_STYLE) & WS_CAPTION != 0 {
                return false;
            }
            // Only hide for fullscreen on the monitor that carries
            // the taskbar (and thus the bar).
            let taskbar = FindWindowW(wide_null("Shell_TrayWnd").as_ptr(), std::ptr::null());
            if !taskbar.is_null() {
                let mut tb = Rect::default();
                if GetWindowRect(taskbar, &mut tb) != 0 {
                    let overlaps = tb.left < m.right
                        && tb.right > m.left
                        && tb.top < m.bottom
                        && tb.bottom > m.top;
                    if !overlaps {
                        return false;
                    }
                }
            }
            true
        }
    }

    /// Position/show/hide the bar. Cheap when nothing changed: the
    /// 2 s timer only moves the window if the computed rect differs.
    fn refresh_bar(force: bool) {
        let bar = BAR_HWND.load(Ordering::SeqCst);
        if bar == 0 {
            return;
        }
        let bar = bar as Hwnd;
        unsafe {
            if !bar_enabled() || fullscreen_foreground() {
                if IsWindowVisible(bar) != 0 {
                    ShowWindow(bar, 0); // SW_HIDE
                    *BAR_RECT.lock().unwrap() = None;
                }
                return;
            }
            let taskbar = FindWindowW(wide_null("Shell_TrayWnd").as_ptr(), std::ptr::null());
            if taskbar.is_null() {
                return;
            }
            let mut tb = Rect::default();
            if GetWindowRect(taskbar, &mut tb) == 0 {
                return;
            }
            let dpi = {
                let d = GetDpiForWindow(taskbar);
                if d == 0 { 96 } else { d }
            };
            // Vertical taskbar or auto-hide collapsed strip: no room
            // for a horizontal text bar; tray icons remain.
            if tb.right - tb.left < tb.bottom - tb.top
                || tb.bottom - tb.top < (24 * dpi as i32) / 96
            {
                if IsWindowVisible(bar) != 0 {
                    ShowWindow(bar, 0);
                    *BAR_RECT.lock().unwrap() = None;
                }
                return;
            }
            // Right edge: just left of the notification area so tray
            // icons / clock are never covered.
            let notify = FindWindowExW(
                taskbar,
                std::ptr::null_mut(),
                wide_null("TrayNotifyWnd").as_ptr(),
                std::ptr::null(),
            );
            let gap = (8 * dpi as i32) / 96;
            let right = if notify.is_null() {
                tb.right - (220 * dpi as i32) / 96
            } else {
                let mut nr = Rect::default();
                if GetWindowRect(notify, &mut nr) == 0
                    || nr.left <= tb.left
                    || nr.left > tb.right
                {
                    // Transient/garbled notify rect (Explorer
                    // relayout): fall back instead of parking the
                    // bar somewhere invisible.
                    tb.right - (220 * dpi as i32) / 96
                } else {
                    nr.left - gap
                }
            };
            let width = measure_bar_width(dpi);
            let height = tb.bottom - tb.top;
            let x = (right - width).max(tb.left);
            let rect = (x, tb.top, width, height);

            let changed = {
                let mut cache = BAR_RECT.lock().unwrap();
                let changed = *cache != Some(rect);
                *cache = Some(rect);
                changed
            };
            // Self-heal on every 2 s check. The taskbar itself is a
            // topmost window: clicking it or an Explorer redraw can
            // raise Shell_TrayWnd above this overlay, leaving the
            // bar visible-but-covered with an unchanged rect. The
            // old code only called SetWindowPos when the rect
            // changed / forced / invisible, so a covered bar never
            // came back until the user toggled the menu switch.
            // Re-asserting HWND_TOPMOST (no move/size/activate)
            // each tick costs nothing and restores the z-order;
            // a hidden bar is shown and repainted the same way, so
            // recovery never depends on the user.
            let was_hidden = IsWindowVisible(bar) == 0;
            if changed || force || was_hidden {
                SetWindowPos(
                    bar,
                    -1isize as Hwnd, // HWND_TOPMOST
                    rect.0,
                    rect.1,
                    rect.2,
                    rect.3,
                    0x0010 | 0x0040, // SWP_NOACTIVATE | SWP_SHOWWINDOW
                );
                InvalidateRect(bar, std::ptr::null(), 1);
            } else {
                SetWindowPos(
                    bar,
                    -1isize as Hwnd, // HWND_TOPMOST
                    0,
                    0,
                    0,
                    0,
                    // SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE
                    // | SWP_SHOWWINDOW
                    0x0001 | 0x0002 | 0x0010 | 0x0040,
                );
            }
        }
    }

    fn paint_bar(hwnd: Hwnd) {
        unsafe {
            let mut ps = PaintStruct::default();
            let dc = BeginPaint(hwnd, &mut ps);
            if dc.is_null() {
                return;
            }
            let mut client = Rect::default();
            GetClientRect(hwnd, &mut client);

            // Black fill = transparent via the colour key.
            let black = CreateSolidBrush(0);
            FillRect(dc, &client, black);
            DeleteObject(black);

            let taskbar = FindWindowW(wide_null("Shell_TrayWnd").as_ptr(), std::ptr::null());
            let dpi = if taskbar.is_null() {
                96
            } else {
                let d = GetDpiForWindow(taskbar);
                if d == 0 { 96 } else { d }
            };
            let (regular, bold) = bar_fonts(dpi);
            SetBkMode(dc, 1); // TRANSPARENT
            let mut x = client.left + (8 * dpi as i32) / 96;
            for (text, color, is_bold) in bar_segments() {
                let old = SelectObject(dc, if is_bold { bold } else { regular });
                SetTextColor(dc, color);
                let wide: Vec<u16> = text.encode_utf16().collect();
                let mut size = Size::default();
                GetTextExtentPoint32W(dc, wide.as_ptr(), wide.len() as i32, &mut size);
                let mut rect = Rect {
                    left: x,
                    top: client.top,
                    right: x + size.cx + 2,
                    bottom: client.bottom,
                };
                DrawTextW(
                    dc,
                    wide.as_ptr(),
                    wide.len() as i32,
                    &mut rect,
                    0x0020 | 0x0004, // DT_SINGLELINE | DT_VCENTER
                );
                x += size.cx;
                SelectObject(dc, old);
            }
            DeleteObject(regular);
            DeleteObject(bold);
            EndPaint(hwnd, &ps);
        }
    }

    unsafe extern "system" fn bar_wnd_proc(
        hwnd: Hwnd,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        match msg {
            WM_PAINT => {
                paint_bar(hwnd);
                0
            }
            WM_SHOWWINDOW => {
                // Colour-key layered window: force a full repaint
                // whenever it (re)appears so stale/blank pixels
                // can never leave an invisible-but-shown bar.
                if wparam != 0 {
                    InvalidateRect(hwnd, std::ptr::null(), 1);
                }
                0
            }
            WM_ERASEBKGND => 1,
            WM_LBUTTONUP => {
                request_refresh();
                let main = MAIN_HWND.load(Ordering::SeqCst);
                if main != 0 {
                    show_detail_balloon(main as Hwnd);
                }
                0
            }
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                show_menu(hwnd);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    // ------------------------------------------------------------------
    // HID query layer (adapted from readtest.rs; same whitelist frames)
    // ------------------------------------------------------------------

    fn query_f108() -> Status {
        let target = Target {
            vid: 0x3554,
            pid: 0xFA09,
            usage_page: 0xFF02,
            usage: 0x0002,
            report_len: 20,
        };
        let Some(path) = find_device(&target) else {
            return Status::Offline;
        };
        let Some(mut session) = Session::open(&path) else {
            return Status::Offline;
        };
        let mut frame = [0u8; 20];
        frame[0] = 0x13;
        frame[1] = 0x4A;
        frame[19] = frame[..19].iter().fold(0u8, |a, b| a.wrapping_add(*b));

        for _attempt in 0..3 {
            let mut buf = [0u8; 20];
            let Ok(pending) = session.start_read(&mut buf) else {
                return Status::Offline;
            };
            if session.write_frame(&frame).is_err() {
                let _ = session.finish_read(pending, 0);
                return Status::Offline;
            }
            let deadline = now_ms() + 1300;
            let mut pending = Some(pending);
            loop {
                let remain = deadline.saturating_sub(now_ms());
                if remain == 0 {
                    if let Some(p) = pending.take() {
                        let _ = session.finish_read(p, 0);
                    }
                    break;
                }
                match session.finish_read(pending.take().unwrap(), remain as u32) {
                    Ok(Some(n)) => {
                        let reply = &buf[..n.min(20)];
                        if n == 20 && reply[0] == 0x13 && reply[1] == 0x4A {
                            let sum = reply[..19]
                                .iter()
                                .fold(0u8, |a, b| a.wrapping_add(*b));
                            if sum == reply[19] {
                                return match reply[6] {
                                    0x10 => Status::Charging,
                                    _ if reply[5] <= 100 => Status::Battery(reply[5]),
                                    _ => Status::Offline,
                                };
                            }
                        }
                        // Push frames (13 0A) / noise: keep waiting.
                        match session.start_read(&mut buf) {
                            Ok(p) => pending = Some(p),
                            Err(_) => return Status::Offline,
                        }
                    }
                    Ok(None) => break,
                    Err(_) => return Status::Offline,
                }
            }
        }
        Status::Offline
    }

    fn query_sc580() -> Status {
        let target = Target {
            vid: 0x089D,
            pid: 0x062F,
            usage_page: 0xFF02,
            usage: 0x0000,
            report_len: 33,
        };
        let Some(path) = find_device(&target) else {
            return Status::Offline;
        };
        let Some(mut session) = Session::open(&path) else {
            return Status::Offline;
        };
        let mut frame = [0u8; 33];
        frame[1] = 0x30; // GetDeviceInfo (read-only)
        frame[3] = 0x01; // single packet
        // frame[0] report id, frame[2] status, frame[4] data len,
        // frame[5..32] zero data, frame[32] data checksum (= 0).

        for attempt in 0..3 {
            let mut buf = [0u8; 33];
            let Ok(pending) = session.start_read(&mut buf) else {
                return Status::Offline;
            };
            if session.write_frame(&frame).is_err() {
                let _ = session.finish_read(pending, 0);
                return Status::Offline;
            }
            let deadline = now_ms() + 1200;
            let mut pending = Some(pending);
            let mut retry_wait_ms: Option<u32> = None;
            loop {
                let remain = deadline.saturating_sub(now_ms());
                if remain == 0 {
                    if let Some(p) = pending.take() {
                        let _ = session.finish_read(p, 0);
                    }
                    break;
                }
                match session.finish_read(pending.take().unwrap(), remain as u32) {
                    Ok(Some(n)) => {
                        let reply = &buf[..n.min(33)];
                        let off = if n >= 2 && reply[0] == 0x00 { 1 } else { 0 };
                        if n - off >= 16 && reply[off] == 0x30 {
                            match reply[off + 1] {
                                0 => {
                                    let data = &reply[off + 4..];
                                    if data[10] == 0 {
                                        return Status::Offline; // asleep
                                    }
                                    return match data[8] {
                                        1 => Status::Charging,
                                        2 => Status::Full,
                                        _ if data[9] <= 100 => {
                                            Status::Battery(data[9])
                                        }
                                        _ => Status::Offline,
                                    };
                                }
                                1 => {
                                    retry_wait_ms = Some(300); // busy
                                    break;
                                }
                                2 => return Status::Offline, // offline/asleep
                                3 => {
                                    retry_wait_ms = Some(100); // data error
                                    break;
                                }
                                _ => {}
                            }
                        }
                        // Push frames (D1/D2) / noise: keep waiting.
                        match session.start_read(&mut buf) {
                            Ok(p) => pending = Some(p),
                            Err(_) => return Status::Offline,
                        }
                    }
                    Ok(None) => break,
                    Err(_) => return Status::Offline,
                }
            }
            match retry_wait_ms {
                Some(wait) if attempt < 2 => unsafe { Sleep(wait) },
                Some(_) => return Status::Offline,
                None => {}
            }
        }
        Status::Offline
    }

    struct Target {
        vid: u16,
        pid: u16,
        usage_page: u16,
        usage: u16,
        report_len: u16,
    }

    /// Find the vendor collection matching VID/PID + usage + report
    /// length exactly. Candidate handles are zero-access; the main
    /// keyboard/mouse collections are never opened for I/O.
    fn find_device(target: &Target) -> Option<String> {
        unsafe {
            let mut hid_guid = Guid::default();
            HidD_GetHidGuid(&mut hid_guid);
            let set = SetupDiGetClassDevsW(
                &hid_guid,
                std::ptr::null(),
                std::ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            );
            if set == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut result = None;
            let mut index = 0u32;
            loop {
                let mut iface = SpDeviceInterfaceData {
                    cb_size: std::mem::size_of::<SpDeviceInterfaceData>() as u32,
                    interface_class_guid: Guid::default(),
                    flags: 0,
                    reserved: 0,
                };
                if SetupDiEnumDeviceInterfaces(
                    set,
                    std::ptr::null(),
                    &hid_guid,
                    index,
                    &mut iface,
                ) == 0
                {
                    break;
                }
                index += 1;

                let mut required = 0u32;
                SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &iface,
                    std::ptr::null_mut(),
                    0,
                    &mut required,
                    std::ptr::null_mut(),
                );
                if required == 0 {
                    continue;
                }
                let mut buf = vec![0u8; required as usize];
                buf[0..4].copy_from_slice(&8u32.to_le_bytes());
                if SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &iface,
                    buf.as_mut_ptr(),
                    required,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ) == 0
                {
                    continue;
                }
                let path_units: Vec<u16> = buf[4..]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let end = path_units
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(path_units.len());
                let path = String::from_utf16_lossy(&path_units[..end]).to_string();

                let lower = path.to_ascii_lowercase();
                if !lower.contains(&format!("vid_{:04x}", target.vid))
                    || !lower.contains(&format!("pid_{:04x}", target.pid))
                {
                    continue;
                }

                let handle = CreateFileW(
                    wide_null(&path).as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                );
                if handle == INVALID_HANDLE_VALUE {
                    continue;
                }
                let mut attrs = HiddAttributes {
                    size: std::mem::size_of::<HiddAttributes>() as u32,
                    vendor_id: 0,
                    product_id: 0,
                    version_number: 0,
                };
                let attrs_ok = HidD_GetAttributes(handle, &mut attrs) != 0
                    && attrs.vendor_id == target.vid
                    && attrs.product_id == target.pid;
                let mut caps_ok = false;
                if attrs_ok {
                    let mut preparsed: *mut c_void = std::ptr::null_mut();
                    if HidD_GetPreparsedData(handle, &mut preparsed) != 0
                        && !preparsed.is_null()
                    {
                        let mut caps = HidpCaps::default();
                        if HidP_GetCaps(preparsed, &mut caps) >= 0 {
                            caps_ok = caps.usage_page == target.usage_page
                                && caps.usage == target.usage
                                && caps.input_report_byte_length == target.report_len
                                && caps.output_report_byte_length == target.report_len;
                        }
                        HidD_FreePreparsedData(preparsed);
                    }
                }
                CloseHandle(handle);
                if attrs_ok && caps_ok {
                    result = Some(path);
                    break;
                }
            }
            SetupDiDestroyDeviceInfoList(set);
            result
        }
    }

    struct Session {
        handle: Handle,
        read_event: Handle,
        write_event: Handle,
    }

    enum PendingRead {
        Done(usize),
        Pending(Box<Overlapped>),
    }

    impl Session {
        fn open(path: &str) -> Option<Session> {
            unsafe {
                let handle = CreateFileW(
                    wide_null(path).as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null_mut(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    std::ptr::null_mut(),
                );
                if handle == INVALID_HANDLE_VALUE {
                    return None;
                }
                let read_event = CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null());
                let write_event = CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null());
                if read_event.is_null() || write_event.is_null() {
                    CloseHandle(handle);
                    return None;
                }
                Some(Session {
                    handle,
                    read_event,
                    write_event,
                })
            }
        }

        fn write_frame(&mut self, frame: &[u8]) -> Result<(), ()> {
            unsafe {
                ResetEvent(self.write_event);
                let mut ov = Overlapped::new(self.write_event);
                let mut written = 0u32;
                let ok = WriteFile(
                    self.handle,
                    frame.as_ptr() as *const c_void,
                    frame.len() as u32,
                    &mut written,
                    &mut ov,
                );
                if ok == 0 {
                    if GetLastError() != ERROR_IO_PENDING {
                        return Err(());
                    }
                    if WaitForSingleObject(self.write_event, 1000) != WAIT_OBJECT_0 {
                        CancelIoEx(self.handle, &mut ov);
                        let mut n = 0u32;
                        GetOverlappedResult(self.handle, &mut ov, &mut n, 1);
                        return Err(());
                    }
                    if GetOverlappedResult(self.handle, &mut ov, &mut written, 0) == 0 {
                        return Err(());
                    }
                }
                if written as usize != frame.len() {
                    return Err(());
                }
                Ok(())
            }
        }

        fn start_read(&mut self, buf: &mut [u8]) -> Result<PendingRead, ()> {
            unsafe {
                ResetEvent(self.read_event);
                let mut ov = Box::new(Overlapped::new(self.read_event));
                let mut read = 0u32;
                let ok = ReadFile(
                    self.handle,
                    buf.as_mut_ptr() as *mut c_void,
                    buf.len() as u32,
                    &mut read,
                    &mut *ov,
                );
                if ok != 0 {
                    return Ok(PendingRead::Done(read as usize));
                }
                if GetLastError() == ERROR_IO_PENDING {
                    Ok(PendingRead::Pending(ov))
                } else {
                    Err(())
                }
            }
        }

        fn finish_read(
            &mut self,
            pending: PendingRead,
            timeout_ms: u32,
        ) -> Result<Option<usize>, ()> {
            match pending {
                PendingRead::Done(n) => Ok(Some(n)),
                PendingRead::Pending(mut ov) => unsafe {
                    let wait = WaitForSingleObject(self.read_event, timeout_ms);
                    if wait == WAIT_TIMEOUT {
                        CancelIoEx(self.handle, &mut *ov);
                        let mut n = 0u32;
                        GetOverlappedResult(self.handle, &mut *ov, &mut n, 1);
                        return Ok(None);
                    }
                    if wait != WAIT_OBJECT_0 {
                        CancelIoEx(self.handle, &mut *ov);
                        let mut n = 0u32;
                        GetOverlappedResult(self.handle, &mut *ov, &mut n, 1);
                        return Err(());
                    }
                    let mut n = 0u32;
                    if GetOverlappedResult(self.handle, &mut *ov, &mut n, 0) == 0 {
                        return Err(());
                    }
                    Ok(Some(n as usize))
                },
            }
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.read_event);
                CloseHandle(self.write_event);
                CloseHandle(self.handle);
            }
        }
    }

    // ------------------------------------------------------------------
    // Small helpers
    // ------------------------------------------------------------------

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn now_ms() -> u64 {
        unsafe { GetTickCount64() }
    }

    fn now_hhmm() -> String {
        let mut t = SystemTime::default();
        unsafe { GetLocalTime(&mut t) };
        format!("{:02}:{:02}", t.hour, t.minute)
    }

    // ------------------------------------------------------------------
    // Win32 FFI declarations
    // ------------------------------------------------------------------

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct SpDeviceInterfaceData {
        cb_size: u32,
        interface_class_guid: Guid,
        flags: u32,
        reserved: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct HiddAttributes {
        size: u32,
        vendor_id: u16,
        product_id: u16,
        version_number: u16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct HidpCaps {
        usage: u16,
        usage_page: u16,
        input_report_byte_length: u16,
        output_report_byte_length: u16,
        feature_report_byte_length: u16,
        _reserved: [u16; 17],
        number_link_collection_nodes: u16,
        number_input_button_caps: u16,
        number_input_value_caps: u16,
        number_input_data_indices: u16,
        number_output_button_caps: u16,
        number_output_value_caps: u16,
        number_output_data_indices: u16,
        number_feature_button_caps: u16,
        number_feature_value_caps: u16,
        number_feature_data_indices: u16,
    }

    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        event: Handle,
    }

    impl Overlapped {
        fn new(event: Handle) -> Self {
            Overlapped {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                event,
            }
        }
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        wnd_proc: WndProc,
        cls_extra: i32,
        wnd_extra: i32,
        instance: Handle,
        icon: Hicon,
        cursor: Handle,
        background: Handle,
        menu_name: *const u16,
        class_name: *const u16,
        icon_small: Hicon,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
        private: u32,
    }

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        hwnd: Hwnd,
        id: u32,
        flags: u32,
        callback_message: u32,
        icon: Hicon,
        tip: [u16; 128],
        state: u32,
        state_mask: u32,
        info: [u16; 256],
        timeout_or_version: u32,
        info_title: [u16; 64],
        info_flags: u32,
        guid_item: Guid,
        balloon_icon: Hicon,
    }

    impl Default for NotifyIconDataW {
        fn default() -> Self {
            NotifyIconDataW {
                cb_size: 0,
                hwnd: std::ptr::null_mut(),
                id: 0,
                flags: 0,
                callback_message: 0,
                icon: std::ptr::null_mut(),
                tip: [0; 128],
                state: 0,
                state_mask: 0,
                info: [0; 256],
                timeout_or_version: 0,
                info_title: [0; 64],
                info_flags: 0,
                guid_item: Guid::default(),
                balloon_icon: std::ptr::null_mut(),
            }
        }
    }

    #[repr(C)]
    struct IconInfo {
        is_icon: i32,
        hotspot_x: u32,
        hotspot_y: u32,
        mask_bitmap: Handle,
        color_bitmap: Handle,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Size {
        cx: i32,
        cy: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct PaintStruct {
        hdc: Handle,
        erase: i32,
        paint_rect: Rect,
        restore: i32,
        inc_update: i32,
        reserved: [u8; 32],
    }

    #[repr(C)]
    #[derive(Default)]
    struct BitmapInfoHeader {
        size: u32,
        width: i32,
        height: i32,
        planes: u16,
        bit_count: u16,
        compression: u32,
        size_image: u32,
        x_pels_per_meter: i32,
        y_pels_per_meter: i32,
        clr_used: u32,
        clr_important: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct BitmapInfo {
        header: BitmapInfoHeader,
        colors: [u32; 1],
    }

    #[repr(C)]
    #[derive(Default)]
    struct MonitorInfo {
        size: u32,
        monitor_rect: Rect,
        work_rect: Rect,
        flags: u32,
    }

    #[link(name = "setupapi")]
    extern "system" {
        fn SetupDiGetClassDevsW(
            class_guid: *const Guid,
            enumerator: *const u16,
            hwnd_parent: Handle,
            flags: u32,
        ) -> Handle;
        fn SetupDiEnumDeviceInterfaces(
            device_info_set: Handle,
            device_info_data: *const c_void,
            interface_class_guid: *const Guid,
            member_index: u32,
            device_interface_data: *mut SpDeviceInterfaceData,
        ) -> i32;
        fn SetupDiGetDeviceInterfaceDetailW(
            device_info_set: Handle,
            device_interface_data: *const SpDeviceInterfaceData,
            device_interface_detail_data: *mut u8,
            device_interface_detail_data_size: u32,
            required_size: *mut u32,
            device_info_data: *mut c_void,
        ) -> i32;
        fn SetupDiDestroyDeviceInfoList(device_info_set: Handle) -> i32;
    }

    #[link(name = "hid")]
    extern "system" {
        fn HidD_GetHidGuid(hid_guid: *mut Guid);
        fn HidD_GetAttributes(device: Handle, attributes: *mut HiddAttributes) -> u8;
        fn HidD_GetPreparsedData(device: Handle, preparsed_data: *mut *mut c_void) -> u8;
        fn HidD_FreePreparsedData(preparsed_data: *mut c_void) -> u8;
        fn HidP_GetCaps(preparsed_data: *const c_void, caps: *mut HidpCaps) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(message: u32, data: *const NotifyIconDataW) -> i32;
        fn SHQueryUserNotificationState(state: *mut i32) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            key: Handle,
            sub_key: *const u16,
            options: u32,
            desired: u32,
            result: *mut Handle,
        ) -> i32;
        fn RegQueryValueExW(
            key: Handle,
            value_name: *const u16,
            reserved: *mut u32,
            kind: *mut u32,
            data: *mut u8,
            data_size: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            key: Handle,
            value_name: *const u16,
            reserved: u32,
            kind: u32,
            data: *const u8,
            data_size: u32,
        ) -> i32;
        fn RegCreateKeyExW(
            key: Handle,
            sub_key: *const u16,
            reserved: u32,
            class: *const u16,
            options: u32,
            desired: u32,
            security_attributes: *mut c_void,
            result: *mut Handle,
            disposition: *mut u32,
        ) -> i32;
        fn RegDeleteValueW(key: Handle, value_name: *const u16) -> i32;
        fn RegCloseKey(key: Handle) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(wnd_class: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hwnd,
            menu: Hmenu,
            instance: Handle,
            param: *mut c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn PostMessageW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn PostQuitMessage(exit_code: i32);
        fn SetTimer(hwnd: Hwnd, id: usize, elapse_ms: u32, proc: WndProc) -> usize;
        fn KillTimer(hwnd: Hwnd, id: usize) -> i32;
        fn RegisterWindowMessageW(name: *const u16) -> u32;
        fn CreatePopupMenu() -> Hmenu;
        fn AppendMenuW(menu: Hmenu, flags: u32, id: usize, item: *const u16) -> i32;
        fn TrackPopupMenu(
            menu: Hmenu,
            flags: u32,
            x: i32,
            y: i32,
            reserved: i32,
            hwnd: Hwnd,
            rect: *const c_void,
        ) -> i32;
        fn DestroyMenu(menu: Hmenu) -> i32;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn GetCursorPos(point: *mut Point) -> i32;
        fn GetDC(hwnd: Hwnd) -> Handle;
        fn ReleaseDC(hwnd: Hwnd, dc: Handle) -> i32;
        fn CreateIconIndirect(icon_info: *mut IconInfo) -> Hicon;
        fn DestroyIcon(icon: Hicon) -> i32;
        fn FindWindowW(class_name: *const u16, window_name: *const u16) -> Hwnd;
        fn FindWindowExW(
            parent: Hwnd,
            child_after: Hwnd,
            class_name: *const u16,
            window_name: *const u16,
        ) -> Hwnd;
        fn GetWindowRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn GetForegroundWindow() -> Hwnd;
        fn GetClassNameW(hwnd: Hwnd, class_name: *mut u16, max_count: i32) -> i32;
        fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
        fn GetDesktopWindow() -> Hwnd;
        fn GetShellWindow() -> Hwnd;
        fn MonitorFromWindow(hwnd: Hwnd, flags: u32) -> Handle;
        fn GetMonitorInfoW(monitor: Handle, info: *mut MonitorInfo) -> i32;
        fn SetWindowPos(
            hwnd: Hwnd,
            insert_after: Hwnd,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            flags: u32,
        ) -> i32;
        fn ShowWindow(hwnd: Hwnd, cmd_show: i32) -> i32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn InvalidateRect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
        fn BeginPaint(hwnd: Hwnd, paint: *mut PaintStruct) -> Handle;
        fn EndPaint(hwnd: Hwnd, paint: *const PaintStruct) -> i32;
        fn FillRect(dc: Handle, rect: *const Rect, brush: Handle) -> i32;
        fn SetLayeredWindowAttributes(
            hwnd: Hwnd,
            color_key: u32,
            alpha: u8,
            flags: u32,
        ) -> i32;
        fn GetDpiForWindow(hwnd: Hwnd) -> u32;
        fn SetProcessDpiAwarenessContext(value: Handle) -> i32;
        fn LoadCursorW(instance: Handle, cursor_name: *const u16) -> Handle;
        fn DrawTextW(
            dc: Handle,
            text: *const u16,
            count: i32,
            rect: *mut Rect,
            format: u32,
        ) -> i32;
        fn GetTextExtentPoint32W(
            dc: Handle,
            text: *const u16,
            count: i32,
            size: *mut Size,
        ) -> i32;
        fn SetBkMode(dc: Handle, mode: i32) -> i32;
        fn SetTextColor(dc: Handle, color: u32) -> u32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(dc: Handle) -> Handle;
        fn CreateBitmap(
            width: i32,
            height: i32,
            planes: u32,
            bits_per_pixel: u32,
            bits: *const c_void,
        ) -> Handle;
        fn SelectObject(dc: Handle, object: Handle) -> Handle;
        fn DeleteObject(object: Handle) -> i32;
        fn DeleteDC(dc: Handle) -> i32;
        fn CreateSolidBrush(color: u32) -> Handle;
        fn CreatePen(style: i32, width: i32, color: u32) -> Handle;
        fn RoundRect(
            dc: Handle,
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
            width: i32,
            height: i32,
        ) -> i32;
        fn Rectangle(dc: Handle, left: i32, top: i32, right: i32, bottom: i32) -> i32;
        fn CreateFontW(
            height: i32,
            width: i32,
            escapement: i32,
            orientation: i32,
            weight: i32,
            italic: u32,
            underline: u32,
            strike_out: u32,
            char_set: u32,
            out_precision: u32,
            clip_precision: u32,
            quality: u32,
            pitch_and_family: u32,
            face_name: *const u16,
        ) -> Handle;
        fn CreateDIBSection(
            dc: Handle,
            bitmap_info: *const BitmapInfo,
            usage: u32,
            bits: *mut *mut c_void,
            section: Handle,
            offset: u32,
        ) -> Handle;
        fn GetStockObject(object: i32) -> Handle;
        fn MoveToEx(dc: Handle, x: i32, y: i32, point: *mut Point) -> i32;
        fn LineTo(dc: Handle, x: i32, y: i32) -> i32;
    }

    extern "system" {
        fn GetModuleHandleW(module_name: *const u16) -> Handle;
        fn CreateMutexW(
            attributes: *mut c_void,
            initial_owner: i32,
            name: *const u16,
        ) -> Handle;
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security_attributes: *mut c_void,
            creation_disposition: u32,
            flags_and_attributes: u32,
            template_file: Handle,
        ) -> Handle;
        fn CloseHandle(object: Handle) -> i32;
        fn GetLastError() -> u32;
        fn GetLocalTime(system_time: *mut SystemTime);
        fn CreateEventW(
            event_attributes: *mut c_void,
            manual_reset: i32,
            initial_state: i32,
            name: *const u16,
        ) -> Handle;
        fn ResetEvent(event: Handle) -> i32;
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
        fn ReadFile(
            file: Handle,
            buffer: *mut c_void,
            bytes_to_read: u32,
            bytes_read: *mut u32,
            overlapped: *mut Overlapped,
        ) -> i32;
        fn WriteFile(
            file: Handle,
            buffer: *const c_void,
            bytes_to_write: u32,
            bytes_written: *mut u32,
            overlapped: *mut Overlapped,
        ) -> i32;
        fn GetOverlappedResult(
            file: Handle,
            overlapped: *mut Overlapped,
            bytes_transferred: *mut u32,
            wait: i32,
        ) -> i32;
        fn CancelIoEx(file: Handle, overlapped: *mut Overlapped) -> i32;
        fn Sleep(milliseconds: u32);
        fn GetTickCount64() -> u64;
    }
}
