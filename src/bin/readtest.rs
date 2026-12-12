//! Battery read test (console) for peripheral-battery-monitor.
//!
//! Queries exactly two devices over their 2.4 GHz receivers and prints
//! the raw frames plus the parsed battery level:
//!   * AULA F108 keyboard receiver 3554:FA09, vendor collection
//!     FF02:0002, 20-byte reports. Whitelisted read-only query:
//!     13 4A 00...00 <sum of the first 19 bytes>.
//!     Reply byte[5] = battery %, byte[6] = state
//!     (0x01 on battery, 0x10 wired/charging, level pinned at 100).
//!     Unsolicited 13 0A push frames are logged and filtered out.
//!   * AULA SC580 mouse receiver 089D:062F, vendor collection
//!     FF02:0000, 33-byte reports. Whitelisted read-only query
//!     (GetDeviceInfo, command 0x30): report-id 0, then a 32-byte
//!     payload [cmd=0x30, status=0, packet=0x01, len=0, data..., sum].
//!     Reply data[8] = charge state (0 battery, 1 charging, 2 full),
//!     data[9] = battery %, data[10] = online flag.
//!     Frame layout per the public protocol write-up in
//!     Crucialjun/omarchy-aula-SC580 PROTOCOL.md (facts only; this is
//!     an independent implementation).
//!
//! SAFETY: only the two query frames above are ever written, only to
//! the vendor collections. Keyboard/mouse main collections
//! (usage page 0x0001) are never opened. All I/O is overlapped with
//! timeouts, so a sleeping device cannot hang the program.
//!
//! Zero external dependencies: hand-written Win32 FFI like probe.rs.

#![cfg_attr(not(windows), allow(dead_code))]

use std::io::Read as _;

#[cfg(not(windows))]
fn main() {
    eprintln!("readtest only runs on Windows; cross-compile with:");
    eprintln!("  cargo build --release --target x86_64-pc-windows-gnu --bin readtest");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    win::set_console_utf8();
    let no_pause = std::env::args().any(|a| a == "--no-pause");
    let mut log = win::Logger::new();
    win::run(&mut log);

    match write_result_file(&log.buf) {
        Ok(path) => println!("\n结果已写入: {}", path.display()),
        Err(e) => println!("\n警告: 无法写入 readtest-result.txt: {e}"),
    }

    if !no_pause && win::stdin_is_console() {
        println!("\n按回车键退出...");
        let _ = std::io::stdin().bytes().next();
    }
}

#[cfg(windows)]
fn write_result_file(report: &str) -> std::io::Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().unwrap_or_else(|| std::path::Path::new("."));
    let path = dir.join("readtest-result.txt");
    let mut bytes = vec![0xEF, 0xBB, 0xBF]; // UTF-8 BOM for Notepad
    bytes.extend_from_slice(report.as_bytes());
    std::fs::write(&path, bytes)?;
    Ok(path)
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::io::Write as _;

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const DIGCF_PRESENT: u32 = 0x0000_0002;
    const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const ERROR_NO_MORE_ITEMS: u32 = 259;
    const ERROR_IO_PENDING: u32 = 997;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_TIMEOUT: u32 = 258;
    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6;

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

    extern "system" {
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
        fn GetStdHandle(std_handle: u32) -> Handle;
        fn GetConsoleMode(console_handle: Handle, mode: *mut u32) -> i32;
        fn SetConsoleOutputCP(code_page_id: u32) -> i32;
        fn SetConsoleCP(code_page_id: u32) -> i32;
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

    pub fn set_console_utf8() {
        unsafe {
            SetConsoleOutputCP(65001);
            SetConsoleCP(65001);
        }
    }

    pub fn stdin_is_console() -> bool {
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return false;
            }
            let mut mode = 0u32;
            GetConsoleMode(handle, &mut mode) != 0
        }
    }

    pub struct Logger {
        pub buf: String,
    }

    impl Logger {
        pub fn new() -> Self {
            Logger { buf: String::new() }
        }
        fn line(&mut self, s: &str) {
            println!("{s}");
            let _ = std::io::stdout().flush();
            self.buf.push_str(s);
            self.buf.push('\n');
        }
    }

    fn hex(bytes: &[u8]) -> String {
        bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct Target {
        name: &'static str,
        vid: u16,
        pid: u16,
        usage_page: u16,
        usage: u16,
        report_len: u16,
    }

    /// Enumerate HID interfaces and return the device path of the one
    /// matching VID/PID + usage page/usage + report lengths exactly.
    /// Candidate handles here are opened with zero access (attribute /
    /// caps queries only); main keyboard/mouse collections are never
    /// opened for I/O.
    fn find_device(target: &Target) -> Result<String, String> {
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
                return Err(format!("SetupDiGetClassDevsW 失败, 错误码 {}", GetLastError()));
            }
            let mut result: Result<String, String> = Err(format!(
                "未找到 {:04X}:{:04X} 的厂商接口 (UsagePage {:04X} Usage {:04X}, {} 字节) — 接收器未插上, 或设备型号/方案与预期不同",
                target.vid, target.pid, target.usage_page, target.usage, target.report_len
            ));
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
                    let err = GetLastError();
                    if err != ERROR_NO_MORE_ITEMS {
                        result = Err(format!("枚举 HID 接口中断, 错误码 {err}"));
                    }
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
                buf[0..4].copy_from_slice(&8u32.to_le_bytes()); // cbSize, 64-bit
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

                // Quick VID/PID pre-filter from the path before opening.
                let lower = path.to_ascii_lowercase();
                let vid_tag = format!("vid_{:04x}", target.vid);
                let pid_tag = format!("pid_{:04x}", target.pid);
                if !lower.contains(&vid_tag) || !lower.contains(&pid_tag) {
                    continue;
                }

                let handle = CreateFileW(
                    wide_null(&path).as_ptr(),
                    0, // zero access: attributes/caps only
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
                    result = Ok(path);
                    break;
                }
            }
            SetupDiDestroyDeviceInfoList(set);
            result
        }
    }

    /// Overlapped HID session on one vendor collection.
    struct Session {
        handle: Handle,
        read_event: Handle,
        write_event: Handle,
    }

    impl Session {
        fn open(path: &str) -> Result<Session, String> {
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
                    return Err(format!(
                        "打开厂商接口失败, 错误码 {} (可能被厂商驱动独占, 请关掉狼蛛驱动软件后重试)",
                        GetLastError()
                    ));
                }
                let read_event =
                    CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null());
                let write_event =
                    CreateEventW(std::ptr::null_mut(), 1, 0, std::ptr::null());
                if read_event.is_null() || write_event.is_null() {
                    CloseHandle(handle);
                    return Err(format!("CreateEventW 失败, 错误码 {}", GetLastError()));
                }
                Ok(Session {
                    handle,
                    read_event,
                    write_event,
                })
            }
        }

        /// Write one whitelisted frame; 1s timeout.
        fn write_frame(&mut self, frame: &[u8]) -> Result<(), String> {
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
                    let err = GetLastError();
                    if err != ERROR_IO_PENDING {
                        return Err(format!("WriteFile 失败, 错误码 {err}"));
                    }
                    if WaitForSingleObject(self.write_event, 1000) != WAIT_OBJECT_0 {
                        CancelIoEx(self.handle, &mut ov);
                        let mut n = 0u32;
                        GetOverlappedResult(self.handle, &mut ov, &mut n, 1);
                        return Err("WriteFile 超时 (1s)".to_string());
                    }
                    if GetOverlappedResult(self.handle, &mut ov, &mut written, 0) == 0 {
                        return Err(format!(
                            "GetOverlappedResult(写) 失败, 错误码 {}",
                            GetLastError()
                        ));
                    }
                }
                if written as usize != frame.len() {
                    return Err(format!(
                        "WriteFile 只写了 {written}/{} 字节",
                        frame.len()
                    ));
                }
                Ok(())
            }
        }

        /// Queue one overlapped read into `buf`. Returns the OVERLAPPED
        /// to wait on, or an immediate result.
        fn start_read(&mut self, buf: &mut [u8]) -> Result<PendingRead, String> {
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
                let err = GetLastError();
                if err == ERROR_IO_PENDING {
                    Ok(PendingRead::Pending(ov))
                } else {
                    Err(format!("ReadFile 失败, 错误码 {err}"))
                }
            }
        }

        /// Wait up to `timeout_ms` for a queued read.
        /// Ok(Some(n)) = got n bytes, Ok(None) = timed out (read cancelled).
        fn finish_read(
            &mut self,
            pending: PendingRead,
            timeout_ms: u32,
        ) -> Result<Option<usize>, String> {
            match pending {
                PendingRead::Done(n) => Ok(Some(n)),
                PendingRead::Pending(mut ov) => unsafe {
                    let wait = WaitForSingleObject(self.read_event, timeout_ms);
                    if wait == WAIT_TIMEOUT {
                        CancelIoEx(self.handle, &mut *ov);
                        let mut n = 0u32;
                        // Reap the cancelled operation before buf reuse.
                        GetOverlappedResult(self.handle, &mut *ov, &mut n, 1);
                        return Ok(None);
                    }
                    if wait != WAIT_OBJECT_0 {
                        CancelIoEx(self.handle, &mut *ov);
                        let mut n = 0u32;
                        GetOverlappedResult(self.handle, &mut *ov, &mut n, 1);
                        return Err(format!("WaitForSingleObject 异常, 返回 {wait}"));
                    }
                    let mut n = 0u32;
                    if GetOverlappedResult(self.handle, &mut *ov, &mut n, 0) == 0 {
                        return Err(format!(
                            "GetOverlappedResult(读) 失败, 错误码 {}",
                            GetLastError()
                        ));
                    }
                    Ok(Some(n as usize))
                },
            }
        }
    }

    enum PendingRead {
        Done(usize),
        Pending(Box<Overlapped>),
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

    fn now_ms() -> u64 {
        unsafe { GetTickCount64() }
    }

    /// F108: 13 4A + zeros + sum checksum, 20 bytes.
    fn f108_query_frame() -> [u8; 20] {
        let mut frame = [0u8; 20];
        frame[0] = 0x13;
        frame[1] = 0x4A;
        frame[19] = frame[..19].iter().fold(0u8, |a, b| a.wrapping_add(*b));
        frame
    }

    fn query_f108(log: &mut Logger) {
        let target = Target {
            name: "狼蛛 F108 键盘 (接收器 3554:FA09)",
            vid: 0x3554,
            pid: 0xFA09,
            usage_page: 0xFF02,
            usage: 0x0002,
            report_len: 20,
        };
        log.line(&format!("[{}]", target.name));
        let path = match find_device(&target) {
            Ok(p) => p,
            Err(e) => {
                log.line(&format!("  失败: {e}"));
                return;
            }
        };
        log.line(&format!("  厂商接口: {path}"));
        let mut session = match Session::open(&path) {
            Ok(s) => s,
            Err(e) => {
                log.line(&format!("  失败: {e}"));
                return;
            }
        };

        let frame = f108_query_frame();
        // Sleep/wake can drop the first query: resend every ~1.3s,
        // ~4s total (3 attempts).
        for attempt in 1..=3 {
            let mut buf = [0u8; 20];
            let pending = match session.start_read(&mut buf) {
                Ok(p) => p,
                Err(e) => {
                    log.line(&format!("  失败: {e}"));
                    return;
                }
            };
            log.line(&format!(
                "  发送查询 (第 {attempt} 次): {}",
                hex(&frame)
            ));
            if let Err(e) = session.write_frame(&frame) {
                // Reap the queued read before giving up.
                let _ = session.finish_read(pending, 0);
                log.line(&format!("  失败: {e}"));
                return;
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
                let p = pending.take().unwrap();
                match session.finish_read(p, remain as u32) {
                    Ok(Some(n)) => {
                        let reply = &buf[..n.min(20)];
                        log.line(&format!("  收到 {n} 字节: {}", hex(reply)));
                        if n == 20 && reply[0] == 0x13 && reply[1] == 0x0A {
                            log.line("    (接收器主动推送帧 13 0A, 已过滤, 继续等回复)");
                        } else if n == 20 && reply[0] == 0x13 && reply[1] == 0x4A {
                            let sum = reply[..19]
                                .iter()
                                .fold(0u8, |a, b| a.wrapping_add(*b));
                            if sum != reply[19] {
                                log.line(&format!(
                                    "    校验和不符 (计算 {sum:02X}, 帧内 {:02X}), 继续等",
                                    reply[19]
                                ));
                            } else {
                                let level = reply[5];
                                let state = reply[6];
                                match state {
                                    0x01 => log.line(&format!(
                                        "  => F108 电量 {level}% (电池供电, 状态 0x01)"
                                    )),
                                    0x10 => log.line(
                                        "  => F108 插线充电中 (状态 0x10, 此时电量恒报 100, 非真实电量)",
                                    ),
                                    _ => log.line(&format!(
                                        "  => F108 电量 {level}% (未知状态 0x{state:02X}, 请把原始帧发回核对)"
                                    )),
                                }
                                return;
                            }
                        } else {
                            log.line("    (非预期帧, 继续等回复)");
                        }
                        // Queue the next read within the same attempt.
                        match session.start_read(&mut buf) {
                            Ok(p) => pending = Some(p),
                            Err(e) => {
                                log.line(&format!("  失败: {e}"));
                                return;
                            }
                        }
                    }
                    Ok(None) => break, // attempt timed out
                    Err(e) => {
                        log.line(&format!("  失败: {e}"));
                        return;
                    }
                }
            }
            log.line("  本次查询超时 (1.3s 无有效回复)");
        }
        log.line(
            "  失败: 3 次查询均无有效回复 — 键盘可能休眠/关机/不在 2.4G 模式, 请敲几下键盘唤醒后重试",
        );
    }

    /// SC580 GetDeviceInfo: report-id 0 + 32-byte payload
    /// [0x30, 0, 0x01, 0, data(27 zero bytes), checksum=sum(data)].
    fn sc580_query_frame() -> [u8; 33] {
        let mut frame = [0u8; 33];
        frame[0] = 0x00; // HID report ID
        frame[1] = 0x30; // command: GetDeviceInfo (read-only)
        frame[2] = 0x00; // status (0 in requests)
        frame[3] = 0x01; // single packet
        frame[4] = 0x00; // data length
        // frame[5..32] data, all zero; frame[32] checksum of data.
        frame[32] = frame[5..32].iter().fold(0u8, |a, b| a.wrapping_add(*b));
        frame
    }

    fn query_sc580(log: &mut Logger) {
        let target = Target {
            name: "狼蛛 SC580 鼠标 (接收器 089D:062F)",
            vid: 0x089D,
            pid: 0x062F,
            usage_page: 0xFF02,
            usage: 0x0000,
            report_len: 33,
        };
        log.line(&format!("[{}]", target.name));
        let path = match find_device(&target) {
            Ok(p) => p,
            Err(e) => {
                log.line(&format!("  失败: {e}"));
                return;
            }
        };
        log.line(&format!("  厂商接口: {path}"));
        let mut session = match Session::open(&path) {
            Ok(s) => s,
            Err(e) => {
                log.line(&format!("  失败: {e}"));
                return;
            }
        };

        let frame = sc580_query_frame();
        // Vendor app behaviour: status 1 (busy) -> wait 300ms resend,
        // status 3 (data error) -> wait 100ms resend, max 3 sends;
        // status 2 = mouse offline/asleep, give up.
        for attempt in 1..=3 {
            let mut buf = [0u8; 33];
            let pending = match session.start_read(&mut buf) {
                Ok(p) => p,
                Err(e) => {
                    log.line(&format!("  失败: {e}"));
                    return;
                }
            };
            log.line(&format!(
                "  发送查询 (第 {attempt} 次): {}",
                hex(&frame)
            ));
            if let Err(e) = session.write_frame(&frame) {
                let _ = session.finish_read(pending, 0);
                log.line(&format!("  失败: {e}"));
                return;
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
                let p = pending.take().unwrap();
                match session.finish_read(p, remain as u32) {
                    Ok(Some(n)) => {
                        let reply = &buf[..n.min(33)];
                        log.line(&format!("  收到 {n} 字节: {}", hex(reply)));
                        // Payload offset: 1 when the report-ID byte is
                        // present (normal on Windows), 0 if the stack
                        // stripped it.
                        let off = if n >= 2 && reply[0] == 0x00 {
                            1
                        } else {
                            0
                        };
                        if n - off < 16 {
                            log.line("    (帧太短, 继续等回复)");
                        } else if reply[off] == 0xD1 {
                            log.line(&format!(
                                "    (主动推送电源帧 D1: online={} 电量={}% charging={}, 继续等回复)",
                                reply[off + 1],
                                reply[off + 2],
                                reply[off + 3]
                            ));
                        } else if reply[off] == 0xD2 {
                            log.line("    (主动推送 DPI 帧 D2, 已过滤, 继续等回复)");
                        } else if reply[off] != 0x30 {
                            log.line("    (非 0x30 回复, 继续等)");
                        } else {
                            let status = reply[off + 1];
                            match status {
                                0 => {
                                    let data = &reply[off + 4..];
                                    let identity =
                                        String::from_utf8_lossy(&data[0..4]).to_string();
                                    let fw = data[4] as u16 | ((data[5] as u16) << 8);
                                    let charge = data[8];
                                    let level = data[9];
                                    let online = data[10];
                                    log.line(&format!(
                                        "    identity={identity} 固件=0x{fw:04X} sensor=0x{:02X} online={online}",
                                        data[6]
                                    ));
                                    match charge {
                                        0 => log.line(&format!(
                                            "  => SC580 电量 {level}% (电池供电)"
                                        )),
                                        1 => log.line(&format!(
                                            "  => SC580 充电中 (上报 {level}%, 充电时可能恒报 100)"
                                        )),
                                        2 => log.line(&format!(
                                            "  => SC580 已充满/插线 (上报 {level}%)"
                                        )),
                                        _ => log.line(&format!(
                                            "  => SC580 电量 {level}% (未知充电状态 {charge}, 请把原始帧发回核对)"
                                        )),
                                    }
                                    if online == 0 {
                                        log.line(
                                            "    注意: online=0, 鼠标可能休眠/离线, 读数可能为缓存",
                                        );
                                    }
                                    return;
                                }
                                1 => {
                                    log.line("    状态 1 = busy, 300ms 后重发");
                                    retry_wait_ms = Some(300);
                                    break;
                                }
                                2 => {
                                    log.line(
                                        "  失败: 状态 2 = 鼠标离线/休眠 — 请晃动鼠标唤醒后重试",
                                    );
                                    return;
                                }
                                3 => {
                                    log.line("    状态 3 = data error, 100ms 后重发");
                                    retry_wait_ms = Some(100);
                                    break;
                                }
                                _ => {
                                    log.line(&format!(
                                        "    未知状态 {status}, 继续等回复"
                                    ));
                                }
                            }
                        }
                        match session.start_read(&mut buf) {
                            Ok(p) => pending = Some(p),
                            Err(e) => {
                                log.line(&format!("  失败: {e}"));
                                return;
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(e) => {
                        log.line(&format!("  失败: {e}"));
                        return;
                    }
                }
            }
            if let Some(wait) = retry_wait_ms {
                if attempt == 3 {
                    log.line("  失败: 重发 3 次仍未成功");
                    return;
                }
                unsafe { Sleep(wait) };
            } else {
                log.line("  本次查询超时 (1.2s 无有效回复)");
            }
        }
        log.line(
            "  失败: 3 次查询均无有效回复 — 鼠标可能休眠/关机/不在 2.4G 模式, 请晃动鼠标唤醒后重试",
        );
    }

    pub fn run(log: &mut Logger) {
        let mut now = SystemTime::default();
        unsafe { GetLocalTime(&mut now) };
        log.line("peripheral-battery-monitor 电量读取测试版");
        log.line(&format!(
            "时间: {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            now.year, now.month, now.day, now.hour, now.minute, now.second
        ));
        log.line(
            "说明: 只向两个厂商接口各发送白名单只读电量查询帧, 不改任何设置。运行前请唤醒键盘鼠标。",
        );
        log.line("");
        query_f108(log);
        log.line("");
        query_sc580(log);
        log.line("");
        log.line("完成。请把 readtest-result.txt 发回核对读数。");
    }
}
