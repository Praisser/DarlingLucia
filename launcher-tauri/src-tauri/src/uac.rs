use std::path::Path;

/// Runs `DarlingLucia.exe nv-profile --mb <heap_mb>` with one-shot Windows UAC
/// elevation (`runas`) on a background thread so the UI never freezes.
#[tauri::command]
pub async fn apply_nv_shader_heap(runtime_exe: String, heap_mb: u32) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || apply_nv_shader_heap_sync(runtime_exe, heap_mb))
        .await
        .map_err(|e| e.to_string())?
}

fn apply_nv_shader_heap_sync(runtime_exe: String, heap_mb: u32) -> Result<String, String> {
    if !matches!(heap_mb, 1024 | 2048) {
        return Err("NVIDIA shader heap must be 1024 or 2048 MiB.".into());
    }
    let exe = Path::new(&runtime_exe);
    if !exe.is_file() {
        return Err("Select a valid DarlingLucia.exe runtime first.".into());
    }
    let fname = exe
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if !fname.eq_ignore_ascii_case("DarlingLucia.exe") {
        return Err("Security check: elevation is only permitted for DarlingLucia.exe.".into());
    }

    #[cfg(windows)]
    {
        // The name says nothing about the file: what counts is that no other
        // account could have put it, or a library it loads, there.
        let exe = &crate::folder_trust::elevatable(exe).map_err(|why| {
            format!(
                "Not started as administrator, because another account could have replaced it: {why}. \
                 Move the runtime to a folder only you can change (for example under %LOCALAPPDATA%), \
                 or remove that write permission in the folder's Properties > Security."
            )
        })?;
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_CANCELLED};
        use windows::Win32::System::Threading::{
            GetExitCodeProcess, WaitForSingleObject, INFINITE,
        };
        use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
        use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

        let verb: Vec<u16> = OsStr::new("runas").encode_wide().chain(Some(0)).collect();
        let file: Vec<u16> = exe.as_os_str().encode_wide().chain(Some(0)).collect();
        let params_str = format!("nv-profile --mb {heap_mb} --exe victory.exe");
        let params: Vec<u16> = OsStr::new(&params_str)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let dir_wide: Vec<u16> = exe
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();

        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(params.as_ptr()),
            lpDirectory: PCWSTR(dir_wide.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };

        let ok = unsafe { ShellExecuteExW(&mut sei) };
        if ok.is_err() {
            let err = unsafe { GetLastError() };
            if err == ERROR_CANCELLED {
                return Err("Administrator prompt was cancelled by user.".into());
            }
            return Err(format!("Failed to launch elevated nv-profile (error {}).", err.0));
        }

        let mut exit_code = 1u32;
        if !sei.hProcess.is_invalid() {
            unsafe {
                WaitForSingleObject(sei.hProcess, INFINITE);
                let _ = GetExitCodeProcess(sei.hProcess, &mut exit_code);
                let _ = CloseHandle(sei.hProcess);
            }
        }
        if exit_code == 0 {
            Ok(format!(
                "NVIDIA shader heap raised to {heap_mb} MiB (0x001ABC0F). Restart the game for it to apply."
            ))
        } else {
            Err(format!("nv-profile exited with code {exit_code}."))
        }
    }

    #[cfg(not(windows))]
    {
        Err("NVIDIA DRS shader heap profile is only supported on Windows.".into())
    }
}
