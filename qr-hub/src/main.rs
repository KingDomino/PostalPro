#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ui;

use std::sync::Arc;

use eframe::egui;
use postal_annex_qr_scanner::icon::window_icon_rgba;
use postal_annex_qr_scanner::installer::{self, parse_cli_flags, StartupAction};

const WINDOW_TITLE: &str = "Postal Pro";
#[cfg(windows)]
const SINGLE_INSTANCE_MUTEX: &str = "Local\\PostalPro_Unified_SingleInstance";

#[cfg(windows)]
struct SingleInstanceGuard(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = windows::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn show_already_running_notice() {
    use postal_annex_qr_scanner::wide::to_wide_null;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

    let msg = to_wide_null("Postal Pro is already running (check your system tray).");
    let title = to_wide_null(WINDOW_TITLE);
    unsafe {
        let _ = MessageBoxW(
            HWND::default(),
            PCWSTR(msg.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// Acquires a per-user named mutex so only one Postal Pro instance runs at a time.
/// When `wait_for_previous` is true (e.g. immediately after an auto-update restart),
/// waits briefly for the exiting process to release the mutex before deciding another
/// instance is already active.
#[cfg(windows)]
fn acquire_single_instance(wait_for_previous: bool) -> Option<SingleInstanceGuard> {
    use std::time::{Duration, Instant};

    use postal_annex_qr_scanner::wide::to_wide_null;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    let mutex_name = to_wide_null(SINGLE_INSTANCE_MUTEX);
    let deadline = if wait_for_previous {
        Instant::now() + Duration::from_secs(15)
    } else {
        Instant::now()
    };

    loop {
        let handle = unsafe { CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr())) }.ok()?;
        if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            return Some(SingleInstanceGuard(handle));
        }
        unsafe {
            let _ = CloseHandle(handle);
        }
        if Instant::now() >= deadline {
            show_already_running_notice();
            return None;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Non-intrusively checks whether another Postal Pro instance already owns the mutex
/// (used before self-installation so double-clicking a downloaded/built exe while Postal
/// Pro is already running simply shows the "already running" notice).
#[cfg(windows)]
fn is_another_instance_running() -> bool {
    use postal_annex_qr_scanner::wide::to_wide_null;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_ACCESS_RIGHTS};

    let mutex_name = to_wide_null(SINGLE_INSTANCE_MUTEX);
    // SYNCHRONIZE = 0x0010_0000
    match unsafe {
        OpenMutexW(
            SYNCHRONIZATION_ACCESS_RIGHTS(0x0010_0000),
            false,
            PCWSTR(mutex_name.as_ptr()),
        )
    } {
        Ok(h) if !h.0.is_null() => {
            unsafe {
                let _ = CloseHandle(h);
            }
            true
        }
        _ => false,
    }
}

fn main() -> eframe::Result<()> {
    let flags = parse_cli_flags(std::env::args().skip(1));

    #[cfg(windows)]
    if !flags.uninstall
        && !flags.just_updated
        && !flags.just_installed
        && !installer::should_self_install_upgrade(flags)
        && is_another_instance_running()
    {
        show_already_running_notice();
        return Ok(());
    }

    let (just_installed, just_updated) = match installer::handle_startup() {
        StartupAction::RunApp {
            just_installed,
            just_updated,
        } => (just_installed, just_updated),
        StartupAction::Exit => return Ok(()),
    };

    #[cfg(windows)]
    let _instance_guard = match acquire_single_instance(just_updated || just_installed) {
        Some(guard) => guard,
        None => return Ok(()),
    };

    // Always launch quietly into the Windows system tray (never popping open QR Hub on startup)
    // unless explicitly launched with `--show`.
    let start_hidden_in_tray = cfg!(windows) && !flags.show;

    let (rgba, width, height) = window_icon_rgba();
    let icon_data = egui::IconData {
        rgba,
        width,
        height,
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_decorations(false)
        .with_taskbar(false)
        .with_title(WINDOW_TITLE)
        .with_visible(!start_hidden_in_tray)
        .with_inner_size([480.0, 740.0])
        .with_min_inner_size([420.0, 560.0])
        .with_resizable(true)
        .with_icon(Arc::new(icon_data));
    if start_hidden_in_tray {
        // Place off-screen during initial frame creation so eframe/winit can never flash a
        // visible window on startup before SW_HIDE takes effect.
        viewport = viewport.with_position([-32000.0, -32000.0]);
    }

    let native_options = eframe::NativeOptions {
        centered: !start_hidden_in_tray,
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        WINDOW_TITLE,
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(ui::ScannerApp::new(
                cc,
                just_installed,
                just_updated,
                start_hidden_in_tray,
            )))
        }),
    )
}
