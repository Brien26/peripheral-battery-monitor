//! Step 0 diagnostic probe for peripheral-battery-monitor.
//!
//! Enumerates every HID device interface present on this Windows machine
//! and dumps, for each one: VID/PID, product/manufacturer strings,
//! Usage Page/Usage, Input/Output/Feature report lengths and the device
//! path. The report is printed to the console and written to
//! `probe-result.txt` next to the exe.
//!
//! STRICTLY READ-ONLY: device handles are opened with zero desired
//! access and no HID report (input/output/feature) is ever sent or
//! requested. Only attribute/capability queries are made, so running
//! this cannot trigger any vendor protocol on the receivers.
//!
//! Zero external dependencies: Win32 is called through hand-written FFI
//! declarations against setupapi.dll and hid.dll.

#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::io::Read as _;

#[cfg(not(windows))]
fn main() {
    eprintln!("probe only runs on Windows; cross-compile with:");
    eprintln!("  cargo build --release --target x86_64-pc-windows-gnu");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    win::set_console_utf8();
    let no_pause = std::env::args().any(|a| a == "--no-pause");
    let report = win::build_report();
    print!("{report}");

    match write_result_file(&report) {
        Ok(path) => println!("\n结果已写入: {}", path.display()),
        Err(e) => println!("\n警告: 无法写入 probe-result.txt: {e}"),
    }

    if !no_pause && win::stdin_is_console() {
        println!("\n按回车键退出...");
        let _ = std::io::stdin().bytes().next();
    }
}

/// Write the report next to the exe (UTF-8 with BOM so Notepad shows
/// the Chinese text correctly on any Windows locale).
#[cfg(windows)]
fn write_result_file(report: &str) -> std::io::Result<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    let dir = exe.parent().unwrap_or_else(|| std::path::Path::new("."));
    let path = dir.join("probe-result.txt");
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(report.as_bytes());
    std::fs::write(&path, bytes)?;
    Ok(path)
}

#[cfg(windows)]
mod win {
    use super::*;

    // ---- Win32 types -------------------------------------------------

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const DIGCF_PRESENT: u32 = 0x0000_0002;
    const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const ERROR_NO_MORE_ITEMS: u32 = 259;
    const STD_INPUT_HANDLE: u32 = 0xFFFF_FFF6; // -10

    // SetupDiGetDeviceRegistryProperty property codes.
    const SPDRP_DEVICEDESC: u32 = 0x0000_0000;
    const SPDRP_HARDWAREID: u32 = 0x0000_0001;
    const SPDRP_MFG: u32 = 0x0000_000B;
    const SPDRP_FRIENDLYNAME: u32 = 0x0000_000C;
    const SPDRP_LOCATION_INFORMATION: u32 = 0x0000_000D;
    const SPDRP_LOCATION_PATHS: u32 = 0x0000_0023;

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
    struct SpDevInfoData {
        cb_size: u32,
        class_guid: Guid,
        dev_inst: u32,
        reserved: usize,
    }

    #[repr(C)]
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

    // ---- Win32 imports (system DLLs only) ----------------------------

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
            device_info_data: *const SpDevInfoData,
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
            device_info_data: *mut SpDevInfoData,
        ) -> i32;
        fn SetupDiGetDeviceRegistryPropertyW(
            device_info_set: Handle,
            device_info_data: *const SpDevInfoData,
            property: u32,
            property_reg_data_type: *mut u32,
            property_buffer: *mut u8,
            property_buffer_size: u32,
            required_size: *mut u32,
        ) -> i32;
        fn SetupDiDestroyDeviceInfoList(device_info_set: Handle) -> i32;
    }

    #[link(name = "hid")]
    extern "system" {
        fn HidD_GetHidGuid(hid_guid: *mut Guid);
        fn HidD_GetAttributes(device: Handle, attributes: *mut HiddAttributes) -> u8;
        fn HidD_GetProductString(device: Handle, buffer: *mut c_void, buffer_length: u32) -> u8;
        fn HidD_GetManufacturerString(
            device: Handle,
            buffer: *mut c_void,
            buffer_length: u32,
        ) -> u8;
        fn HidD_GetSerialNumberString(
            device: Handle,
            buffer: *mut c_void,
            buffer_length: u32,
        ) -> u8;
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
    }

    /// Rust prints UTF-8; make the console interpret it as such so the
    /// Chinese labels don't garble under a GBK (936) console code page.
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

    fn wide_to_string(units: &[u16]) -> String {
        let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
        String::from_utf16_lossy(&units[..end]).trim().to_string()
    }

    /// Registry property as text; multi-strings are joined with " | ".
    fn registry_property(set: Handle, dev: &SpDevInfoData, property: u32) -> Option<String> {
        unsafe {
            let mut required = 0u32;
            SetupDiGetDeviceRegistryPropertyW(
                set,
                dev,
                property,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
                &mut required,
            );
            if required == 0 || required > 64 * 1024 {
                return None;
            }
            let mut buf = vec![0u8; required as usize];
            let ok = SetupDiGetDeviceRegistryPropertyW(
                set,
                dev,
                property,
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                required,
                std::ptr::null_mut(),
            );
            if ok == 0 {
                return None;
            }
            let units: Vec<u16> = buf
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            let parts: Vec<String> = units
                .split(|&c| c == 0)
                .map(|p| String::from_utf16_lossy(p).trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if parts.is_empty() {
                None
            } else {
                Some(parts.join(" | "))
            }
        }
    }

    /// Extract `vid_xxxx` / `pid_xxxx` / `mi_xx` from a device path,
    /// used as a fallback when the device cannot be opened.
    fn parse_path_id(path: &str, key: &str) -> Option<String> {
        let lower = path.to_ascii_lowercase();
        let pos = lower.find(key)? + key.len();
        let hex: String = lower[pos..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .collect();
        if hex.is_empty() {
            None
        } else {
            Some(hex.to_ascii_uppercase())
        }
    }

    struct DeviceReport {
        text: String,
        vid_pid: Option<(u16, u16)>,
    }

    fn describe_device(set: Handle, index: u32, iface: &SpDeviceInterfaceData) -> DeviceReport {
        let mut out = String::new();
        let _ = writeln!(out, "[{index}]");

        // Device interface detail: path + devinfo data.
        let mut required = 0u32;
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                set,
                iface,
                std::ptr::null_mut(),
                0,
                &mut required,
                std::ptr::null_mut(),
            );
        }
        if required == 0 {
            let _ = writeln!(out, "  (无法获取设备路径, 错误码 {})", unsafe {
                GetLastError()
            });
            return DeviceReport {
                text: out,
                vid_pid: None,
            };
        }
        let mut buf = vec![0u8; required as usize];
        // cbSize of SP_DEVICE_INTERFACE_DETAIL_DATA_W on 64-bit Windows.
        let cb_size: u32 = 8;
        buf[0..4].copy_from_slice(&cb_size.to_le_bytes());
        let mut dev_info = SpDevInfoData {
            cb_size: std::mem::size_of::<SpDevInfoData>() as u32,
            class_guid: Guid::default(),
            dev_inst: 0,
            reserved: 0,
        };
        let ok = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                set,
                iface,
                buf.as_mut_ptr(),
                required,
                std::ptr::null_mut(),
                &mut dev_info,
            )
        };
        if ok == 0 {
            let _ = writeln!(out, "  (无法获取设备路径, 错误码 {})", unsafe {
                GetLastError()
            });
            return DeviceReport {
                text: out,
                vid_pid: None,
            };
        }
        // DevicePath follows cbSize (offset 4), null-terminated UTF-16.
        let path_units: Vec<u16> = buf[4..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let path = wide_to_string(&path_units);
        let _ = writeln!(out, "  路径: {path}");
        if let Some(mi) = parse_path_id(&path, "mi_") {
            let _ = writeln!(out, "  接口号 (mi_): {mi}");
        }

        // Registry properties (work even if the device won't open).
        for (label, prop) in [
            ("设备描述", SPDRP_DEVICEDESC),
            ("友好名称", SPDRP_FRIENDLYNAME),
            ("制造商(注册表)", SPDRP_MFG),
            ("硬件ID", SPDRP_HARDWAREID),
            ("位置信息", SPDRP_LOCATION_INFORMATION),
            ("位置路径", SPDRP_LOCATION_PATHS),
        ] {
            if let Some(value) = registry_property(set, &dev_info, prop) {
                let _ = writeln!(out, "  {label}: {value}");
            }
        }

        // Open with ZERO desired access: attribute/caps queries only,
        // no report is ever sent to or read from the device.
        let path_wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        let handle = unsafe {
            CreateFileW(
                path_wide.as_ptr(),
                0, // no read, no write
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let err = unsafe { GetLastError() };
            let _ = writeln!(out, "  打开设备失败, 错误码: {err}");
            if let (Some(vid), Some(pid)) =
                (parse_path_id(&path, "vid_"), parse_path_id(&path, "pid_"))
            {
                let _ = writeln!(out, "  VID:PID (路径解析): {vid}:{pid}");
                let vid_pid = u16::from_str_radix(&vid, 16)
                    .ok()
                    .zip(u16::from_str_radix(&pid, 16).ok());
                return DeviceReport {
                    text: out,
                    vid_pid,
                };
            }
            return DeviceReport {
                text: out,
                vid_pid: None,
            };
        }

        let mut vid_pid = None;
        unsafe {
            let mut attrs = HiddAttributes {
                size: std::mem::size_of::<HiddAttributes>() as u32,
                vendor_id: 0,
                product_id: 0,
                version_number: 0,
            };
            if HidD_GetAttributes(handle, &mut attrs) != 0 {
                vid_pid = Some((attrs.vendor_id, attrs.product_id));
                let _ = writeln!(
                    out,
                    "  VID:PID: {:04X}:{:04X}  版本号: {:04X}",
                    attrs.vendor_id, attrs.product_id, attrs.version_number
                );
            } else {
                let _ = writeln!(out, "  HidD_GetAttributes 失败, 错误码: {}", GetLastError());
            }

            for (label, func) in [
                (
                    "产品字符串",
                    HidD_GetProductString as unsafe extern "system" fn(Handle, *mut c_void, u32) -> u8,
                ),
                (
                    "制造商字符串",
                    HidD_GetManufacturerString
                        as unsafe extern "system" fn(Handle, *mut c_void, u32) -> u8,
                ),
                (
                    "序列号字符串",
                    HidD_GetSerialNumberString
                        as unsafe extern "system" fn(Handle, *mut c_void, u32) -> u8,
                ),
            ] {
                let mut sbuf = [0u16; 256];
                if func(
                    handle,
                    sbuf.as_mut_ptr() as *mut c_void,
                    (sbuf.len() * 2) as u32,
                ) != 0
                {
                    let value = wide_to_string(&sbuf);
                    if !value.is_empty() {
                        let _ = writeln!(out, "  {label}: {value}");
                    }
                }
            }

            let mut preparsed: *mut c_void = std::ptr::null_mut();
            if HidD_GetPreparsedData(handle, &mut preparsed) != 0 && !preparsed.is_null() {
                let mut caps = HidpCaps::default();
                let status = HidP_GetCaps(preparsed, &mut caps);
                if status >= 0 {
                    let _ = writeln!(
                        out,
                        "  Usage Page: 0x{:04X}  Usage: 0x{:04X}",
                        caps.usage_page, caps.usage
                    );
                    let _ = writeln!(
                        out,
                        "  Report 长度: Input={} Output={} Feature={}",
                        caps.input_report_byte_length,
                        caps.output_report_byte_length,
                        caps.feature_report_byte_length
                    );
                    let _ = writeln!(
                        out,
                        "  Caps 计数: LinkCollections={} InputButtons={} InputValues={} \
                         OutputButtons={} OutputValues={} FeatureButtons={} FeatureValues={}",
                        caps.number_link_collection_nodes,
                        caps.number_input_button_caps,
                        caps.number_input_value_caps,
                        caps.number_output_button_caps,
                        caps.number_output_value_caps,
                        caps.number_feature_button_caps,
                        caps.number_feature_value_caps
                    );
                } else {
                    let _ = writeln!(out, "  HidP_GetCaps 失败, NTSTATUS: 0x{status:08X}");
                }
                HidD_FreePreparsedData(preparsed);
            } else {
                let _ = writeln!(
                    out,
                    "  HidD_GetPreparsedData 失败, 错误码: {}",
                    GetLastError()
                );
            }

            CloseHandle(handle);
        }

        DeviceReport {
            text: out,
            vid_pid,
        }
    }

    pub fn build_report() -> String {
        let mut out = String::new();
        let mut now = SystemTime::default();
        unsafe { GetLocalTime(&mut now) };
        let _ = writeln!(out, "peripheral-battery-monitor 诊断探针 (第 0 步)");
        let _ = writeln!(
            out,
            "时间: {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            now.year, now.month, now.day, now.hour, now.minute, now.second
        );
        let _ = writeln!(
            out,
            "说明: 只读枚举本机 HID 设备接口, 未向任何设备发送报告。"
        );
        let _ = writeln!(out);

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
                let _ = writeln!(out, "SetupDiGetClassDevsW 失败, 错误码: {}", GetLastError());
                return out;
            }

            let mut summary: BTreeMap<(u16, u16), u32> = BTreeMap::new();
            let mut count = 0u32;
            loop {
                let mut iface = SpDeviceInterfaceData {
                    cb_size: std::mem::size_of::<SpDeviceInterfaceData>() as u32,
                    interface_class_guid: Guid::default(),
                    flags: 0,
                    reserved: 0,
                };
                let ok = SetupDiEnumDeviceInterfaces(
                    set,
                    std::ptr::null(),
                    &hid_guid,
                    count,
                    &mut iface,
                );
                if ok == 0 {
                    let err = GetLastError();
                    if err != ERROR_NO_MORE_ITEMS {
                        let _ = writeln!(out, "枚举在第 {count} 个接口处中断, 错误码: {err}");
                    }
                    break;
                }
                let report = describe_device(set, count, &iface);
                out.push_str(&report.text);
                let _ = writeln!(out);
                if let Some(vid_pid) = report.vid_pid {
                    *summary.entry(vid_pid).or_insert(0) += 1;
                }
                count += 1;
            }
            SetupDiDestroyDeviceInfoList(set);

            let _ = writeln!(out, "共枚举到 {count} 个 HID 设备接口。");
            if !summary.is_empty() {
                let _ = writeln!(out, "VID:PID 汇总 (接口数):");
                for ((vid, pid), n) in &summary {
                    let _ = writeln!(out, "  {vid:04X}:{pid:04X}  x{n}");
                }
            }
        }
        out
    }
}
