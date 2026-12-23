//! Небольшие системные операции Windows: свободное место на диске и очистка Корзины.

/// Освобождает Корзину Windows без лишних подтверждений и звуков.
#[cfg(windows)]
pub fn empty_recycle_bin() -> Result<(), String> {
    use std::ffi::c_void;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHEmptyRecycleBinW(hwnd: *mut c_void, psz_root_path: *const u16, flags: u32) -> i32;
    }

    const SHERB_NOCONFIRMATION: u32 = 0x0000_0001;
    const SHERB_NOPROGRESSUI: u32 = 0x0000_0002;
    const SHERB_NOSOUND: u32 = 0x0000_0004;

    let flags = SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND;
    let hr = unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), std::ptr::null(), flags) };
    if hr >= 0 {
        Ok(())
    } else {
        Err(crate::trf!(
            "Windows вернул ошибку 0x{:08X} при очистке Корзины",
            hr as u32
        ))
    }
}

#[cfg(not(windows))]
pub fn empty_recycle_bin() -> Result<(), String> {
    Err(crate::i18n::tr("Очистка Корзины реализована только для Windows").to_string())
}

/// Проверяет, запущен ли процесс с повышенными правами (администратор),
/// через штатный Windows API, без запуска консольных процессов.
#[cfg(windows)]
pub fn is_admin() -> bool {
    use std::ffi::c_void;

    #[repr(C)]
    struct TokenElevation {
        token_is_elevated: u32,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process_handle: *mut c_void,
            desired_access: u32,
            token_handle: *mut *mut c_void,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: *mut c_void,
            token_information_class: i32,
            token_information: *mut c_void,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_ELEVATION_CLASS: i32 = 20;

    let mut token: *mut c_void = std::ptr::null_mut();
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 {
        return false;
    }

    let mut elevation = TokenElevation {
        token_is_elevated: 0,
    };
    let mut return_length = 0u32;
    let ok = unsafe {
        GetTokenInformation(
            token,
            TOKEN_ELEVATION_CLASS,
            &mut elevation as *mut _ as *mut c_void,
            std::mem::size_of::<TokenElevation>() as u32,
            &mut return_length,
        )
    };
    unsafe {
        CloseHandle(token);
    }
    ok != 0 && elevation.token_is_elevated != 0
}

#[cfg(not(windows))]
pub fn is_admin() -> bool {
    false
}

/// Возвращает `(свободно доступно пользователю, всего)` в байтах для указанного пути/диска.
#[cfg(windows)]
pub fn disk_space(path: &str) -> Option<(u64, u64)> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(
            directory_name: *const u16,
            free_bytes_available: *mut u64,
            total_bytes: *mut u64,
            total_free_bytes: *mut u64,
        ) -> i32;
    }

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut free_available = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_available,
            &mut total,
            &mut total_free,
        )
    };
    if ok != 0 {
        Some((free_available, total))
    } else {
        None
    }
}

/// Сбрасывает DNS-кэш Windows (`ipconfig /flushdns`) без мелькания консольного окна.
#[cfg(windows)]
pub fn flush_dns() -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let output = std::process::Command::new("ipconfig")
        .arg("/flushdns")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| crate::trf!("Не удалось запустить ipconfig: {e}"))?;
    if output.status.success() {
        Ok(crate::i18n::tr("DNS-кэш Windows очищен.").to_string())
    } else {
        Err(crate::trf!(
            "ipconfig /flushdns вернул ошибку ({})",
            output.status
        ))
    }
}

#[cfg(not(windows))]
pub fn flush_dns() -> Result<String, String> {
    Err(crate::i18n::tr("Сброс DNS-кэша реализован только для Windows").to_string())
}

#[cfg(not(windows))]
pub fn disk_space(_path: &str) -> Option<(u64, u64)> {
    None
}

/// Делает HTML-отчёт о батарее через `powercfg /batteryreport` (идея из MakuTweaker).
/// Возвращает сообщение и путь к отчёту. Ничего не удаляет и не меняет.
#[cfg(windows)]
pub fn battery_report() -> Result<(String, std::path::PathBuf), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let dir = crate::leftovers::data_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| crate::trf!("Не удалось создать папку '{}': {e}", dir.display()))?;
    let path = dir.join("battery-report.html");
    let output = std::process::Command::new("powercfg")
        .args(["/batteryreport", "/output", &path.to_string_lossy()])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| crate::trf!("Не удалось запустить powercfg: {e}"))?;
    if output.status.success() && path.is_file() {
        Ok((
            crate::trf!("Отчёт о батарее сохранён: {}", path.display()),
            path,
        ))
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        Err(crate::trf!(
            "powercfg /batteryreport не смог создать отчёт ({}){}",
            output.status,
            if detail.is_empty() {
                String::new()
            } else {
                format!(": {detail}")
            }
        ))
    }
}

#[cfg(not(windows))]
pub fn battery_report() -> Result<(String, std::path::PathBuf), String> {
    Err(crate::i18n::tr("Отчёт о батарее реализован только для Windows").to_string())
}

/// Возвращает активный план питания Windows без изменения настроек.
#[cfg(windows)]
pub fn active_power_plan() -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("powercfg")
        .args(["/getactivescheme"])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| crate::trf!("Не удалось проверить план питания: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() && !text.is_empty() {
        Ok(text)
    } else {
        Err(crate::i18n::tr("Не удалось определить активный план питания").to_string())
    }
}

#[cfg(not(windows))]
pub fn active_power_plan() -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    Err(crate::i18n::tr("Проверка плана питания доступна только в Windows").to_string())
}

/// Проверяет хранилище компонентов Windows через DISM без внесения изменений.
#[cfg(windows)]
pub fn check_windows_health() -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("dism.exe")
        .args(["/Online", "/Cleanup-Image", "/CheckHealth"])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| crate::trf!("Не удалось запустить DISM: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        Ok(if text.is_empty() {
            crate::i18n::tr("Проверка DISM завершена.").to_string()
        } else {
            text
        })
    } else {
        Err(crate::trf!(
            "DISM завершил проверку с ошибкой ({})",
            output.status
        ))
    }
}

#[cfg(not(windows))]
pub fn check_windows_health() -> Result<String, String> {
    Err(crate::i18n::tr("Проверка целостности доступна только в Windows").to_string())
}

/// Проверяет системные файлы Windows через SFC без автоматического ремонта.
#[cfg(windows)]
pub fn verify_system_files() -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("sfc.exe")
        .args(["/verifyonly"])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| crate::trf!("Не удалось запустить SFC: {e}"))?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() {
        Ok(if text.is_empty() {
            crate::i18n::tr("Проверка SFC завершена.").to_string()
        } else {
            text
        })
    } else {
        Err(crate::trf!(
            "SFC завершил проверку с ошибкой ({})",
            output.status
        ))
    }
}

#[cfg(not(windows))]
pub fn verify_system_files() -> Result<String, String> {
    Err(crate::i18n::tr("Проверка системных файлов доступна только в Windows").to_string())
}

/// Создаёт полный локальный бэкап основных кустов реестра перед очисткой.
#[cfg(windows)]
pub fn backup_registry_before_cleanup() -> Result<std::path::PathBuf, String> {
    use std::os::windows::process::CommandExt;
    let dir = crate::leftovers::data_dir().join("registry_backups");
    std::fs::create_dir_all(&dir)
        .map_err(|e| crate::trf!("Не удалось создать папку бэкапа: {e}"))?;
    let stamp = crate::extras::now_unix();
    let target = dir.join(format!("full_registry_{stamp}"));
    std::fs::create_dir_all(&target)
        .map_err(|e| crate::trf!("Не удалось создать папку бэкапа: {e}"))?;
    for (hive, name) in [("HKCU", "HKCU.reg"), ("HKLM", "HKLM.reg")] {
        let output = std::process::Command::new("reg.exe")
            .args(["export", hive, &target.join(name).to_string_lossy(), "/y"])
            .creation_flags(0x0800_0000)
            .output()
            .map_err(|e| crate::trf!("Не удалось запустить reg.exe: {e}"))?;
        if !output.status.success() {
            return Err(crate::trf!(
                "Не удалось сохранить бэкап {hive} ({})",
                output.status
            ));
        }
    }
    Ok(target)
}

#[cfg(not(windows))]
pub fn backup_registry_before_cleanup() -> Result<std::path::PathBuf, String> {
    Err(crate::i18n::tr("Бэкап реестра доступен только в Windows").to_string())
}
