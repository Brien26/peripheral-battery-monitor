# peripheral-battery-monitor

**English** | [简体中文](README.zh-CN.md)

A tiny, low-memory Windows tray tool that monitors wireless peripheral (keyboard, mouse) battery levels and warns you before they run out.

![Taskbar battery bar: Keyboard 100%, Mouse 56%](docs/taskbar-bar.png)

> Status: v0.2 built (taskbar battery bar + dual tray icons). The battery protocols are verified on real hardware (AULA F108 keyboard 100%, SC580 mouse 56%, measured 2026-12-12, checksums matched).

## Supported devices

| Device | Connection | Receiver | Protocol |
| --- | --- | --- | --- |
| AULA F108 keyboard | 2.4G | `3554:FA09` (Compx) | Report `0x13`, command `0x4A`, sum checksum |
| AULA SC580 mouse | 2.4G | `089D:062F` (llTECH) | Command `0x30` (device info), sum checksum |

Only whitelisted read-only query frames are sent. No device settings are ever changed.

## Features

- **Taskbar battery bar**: both levels written directly on the taskbar, left of the tray area ("Keyboard 100%  Mouse 56%"), percentages colour-coded by level; can be turned off in the menu
- **Dual tray icons**: one for the keyboard, one for the mouse, each with its percentage under the glyph; hover shows that device
- Left-click (icon or bar) for a detail balloon; right-click menu: Refresh now, Start with Windows, Taskbar bar toggle, Exit
- Queries on startup, then every 5 minutes; otherwise blocks waiting, zero idle CPU
- Low-battery balloon at ≤20% on battery power, once per device, reset after charging or recovering
- Sleeping/offline devices keep their last reading with a timestamp; while charging it shows "Charging" instead of the fixed 100% these devices report
- Single instance; a second launch exits immediately

## Design goals

- **Single-file exe**, no installer, no runtime — copy it and double-click (v0.2 measures ~297 KB)
- Size target **≤2 MB**, idle memory target **≤10 MB**
- One tray process only, no background service
- Devices that cannot report battery are shown honestly; no invented numbers

## Roadmap

1. ✅ Diagnostic probe: enumerate HID VID/PIDs, pin down receiver protocols
2. ✅ MVP: AULA F108 / SC580 battery reading + tray display + low-battery warning
3. Generic channel: Windows Bluetooth battery property / BLE Battery Service
4. More brands: adapt 2.4G vendor protocols on demand

## Tech

Rust + native Win32 API, zero external dependencies, hand-written FFI. No Electron / WebView / UI framework.

Design notes (Chinese): [DESIGN.md](DESIGN.md).

## Known limitations

- Some cheap peripherals never report battery; no tool can read them
- 2.4G devices have no generic battery protocol; each vendor scheme needs its own adapter
- Both supported devices report a fixed 100% while charging, so only the charging state can be shown, not a true percentage
