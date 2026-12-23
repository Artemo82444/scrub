//! Нативный эффект Liquid Glass для прозрачного бокового меню Scrub на Windows 11/10.
//!
//! На Windows 11 22H2+ включается системный акриловый backdrop (DWM attr 38 = 3),
//! на более старых сборках Windows 10/11 — акриловый blur через
//! `SetWindowCompositionAttribute`. Тёмная тема и скруглённые углы задаются всегда.
//! Прозрачность кадра обеспечивает `ViewportBuilder::with_transparent(true)`;
//! полупрозрачным рисуется только боковое меню, остальные панели непрозрачны.
//! При выключенном режиме рисуется обычный непрозрачный фон.

#[cfg(windows)]
mod imp {
    use eframe::Frame;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ffi::c_void;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;

    const DWMSBT_NONE: i32 = 1;
    const DWMSBT_TRANSIENTWINDOW: i32 = 3; // Desktop Acrylic

    const WCA_ACCENT_POLICY: usize = 19;
    const ACCENT_DISABLED: i32 = 0;
    const ACCENT_ENABLE_ACRYLICBLURBEHIND: i32 = 4;

    #[repr(C)]
    struct AccentPolicy {
        accent_state: i32,
        accent_flags: i32,
        gradient_color: u32,
        animation_id: i32,
    }

    #[repr(C)]
    struct WindowCompositionAttributeData {
        attribute: usize,
        data: *mut c_void,
        size_of_data: usize,
    }

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            attribute: u32,
            value: *const c_void,
            size: u32,
        ) -> i32;
    }

    // `SetWindowCompositionAttribute` не входит в импорт-библиотеку user32.lib,
    // поэтому берём адрес функции динамически через GetProcAddress.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    }

    type SetWindowCompositionAttributeFn =
        unsafe extern "system" fn(*mut c_void, *mut WindowCompositionAttributeData) -> i32;

    unsafe fn set_accent(hwnd: *mut c_void, state: i32, gradient_color: u32) -> bool {
        let mut policy = AccentPolicy {
            accent_state: state,
            // Для акрила флаг 2 включает отрисовку рамки/градиента во всей области окна.
            accent_flags: if state == ACCENT_ENABLE_ACRYLICBLURBEHIND {
                2
            } else {
                0
            },
            gradient_color,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttributeData {
            attribute: WCA_ACCENT_POLICY,
            data: (&mut policy as *mut AccentPolicy).cast::<c_void>(),
            size_of_data: std::mem::size_of::<AccentPolicy>(),
        };
        // "user32.dll" в UTF-16 (статический буфер без аллокаций).
        let module_name: [u16; 11] = [
            0x0075, 0x0073, 0x0065, 0x0072, 0x0033, 0x0032, 0x002E, 0x0064, 0x006C, 0x006C, 0x0000,
        ];
        let module = unsafe { GetModuleHandleW(module_name.as_ptr()) };
        if module.is_null() {
            return false;
        }
        let proc = unsafe {
            GetProcAddress(
                module,
                c"SetWindowCompositionAttribute".as_ptr() as *const u8,
            )
        };
        if proc.is_null() {
            return false;
        }
        let set_window_composition_attribute: SetWindowCompositionAttributeFn =
            unsafe { std::mem::transmute(proc) };
        unsafe { set_window_composition_attribute(hwnd, &mut data) != 0 }
    }

    /// Применяет или снимает эффект стекла у окна eframe.
    /// Возвращает `true`, если нативное оформление принято системой.
    pub fn apply(frame: &Frame, enabled: bool) -> bool {
        let Ok(handle) = frame.window_handle() else {
            return false;
        };
        let RawWindowHandle::Win32(win32) = handle.as_raw() else {
            return false;
        };
        let hwnd = win32.hwnd.get() as *mut c_void;

        unsafe {
            // Тёмная панель заголовка и скруглённые углы Windows 11.
            let dark: i32 = 1;
            let corners: i32 = 2; // DWMWCP_ROUND
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corners as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );

            // Windows 11 22H2+: системный акриловый backdrop (плавное размытие).
            let backdrop = if enabled {
                DWMSBT_TRANSIENTWINDOW
            } else {
                DWMSBT_NONE
            };
            let hr = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                (&backdrop as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            );
            if hr == 0 {
                // Не смешиваем с legacy-акцентом: DWM сам рисует backdrop.
                let _ = set_accent(hwnd, ACCENT_DISABLED, 0);
                return enabled;
            }

            // Windows 10 / ранняя Windows 11: акриловый blur через пользовательский API.
            if enabled {
                // 0xAABBGGRR: тёмно-синий полупрозрачный тон (alpha 0x99).
                set_accent(hwnd, ACCENT_ENABLE_ACRYLICBLURBEHIND, 0x9916_1C2B)
            } else {
                let _ = set_accent(hwnd, ACCENT_DISABLED, 0);
                false
            }
        }
    }
}

#[cfg(windows)]
pub fn apply(frame: &eframe::Frame, enabled: bool) -> bool {
    imp::apply(frame, enabled)
}

#[cfg(not(windows))]
pub fn apply(_frame: &eframe::Frame, _enabled: bool) -> bool {
    false
}
