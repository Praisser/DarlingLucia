use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvAction {
    Delete,
    Set(String),
}

pub fn is_valid_larp_env_key(key: &str) -> bool {
    key.starts_with("LARP_")
        && key.len() > 5
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

pub fn normalize_env_action(value: Option<&str>) -> EnvAction {
    match value.map(str::trim) {
        None | Some("") => EnvAction::Delete,
        Some(v) if v.eq_ignore_ascii_case("default") => EnvAction::Delete,
        Some(v) => EnvAction::Set(v.to_string()),
    }
}

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(windows)]
fn broadcast_environment_change() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };
    let wide = to_wide("Environment");
    unsafe {
        let _ = SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(wide.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            500,
            None,
        );
    }
}

#[cfg(windows)]
fn read_hkcu_env_sync(keys: &[String]) -> Result<BTreeMap<String, String>, String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ,
        REG_EXPAND_SZ, REG_VALUE_TYPE,
    };

    let mut out = BTreeMap::new();
    let subkey = to_wide("Environment");
    let mut hkey = HKEY::default();
    let opened = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_READ, &mut hkey) };
    if opened == ERROR_FILE_NOT_FOUND {
        return Ok(out);
    }
    opened.ok().map_err(|e| format!("Failed to read HKCU\\Environment: {e}"))?;

    let result = (|| {
        for k in keys {
            if !is_valid_larp_env_key(k) {
                continue;
            }
            let name = to_wide(k);
            let mut kind = REG_VALUE_TYPE::default();
            let mut bytes_len: u32 = 0;
            let ok_len = unsafe {
                RegQueryValueExW(
                    hkey,
                    PCWSTR(name.as_ptr()),
                    None,
                    Some(&mut kind),
                    None,
                    Some(&mut bytes_len),
                )
            };
            if ok_len == ERROR_FILE_NOT_FOUND {
                continue;
            }
            ok_len.ok().map_err(|e| format!("Failed to read {k}: {e}"))?;
            if bytes_len == 0 || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
                continue;
            }
            let mut buf = vec![0u16; (bytes_len as usize).div_ceil(2) + 1];
            let mut actual = (buf.len() * 2) as u32;
            let read = unsafe {
                RegQueryValueExW(
                    hkey,
                    PCWSTR(name.as_ptr()),
                    None,
                    Some(&mut kind),
                    Some(buf.as_mut_ptr().cast()),
                    Some(&mut actual),
                )
            };
            if read == ERROR_FILE_NOT_FOUND {
                continue;
            }
            read.ok().map_err(|e| format!("Failed to read {k}: {e}"))?;
            if kind == REG_SZ || kind == REG_EXPAND_SZ {
                let units = (actual as usize) / 2;
                let trimmed = buf[..units.min(buf.len())]
                    .split(|&c| c == 0)
                    .next()
                    .unwrap_or(&[]);
                let val = String::from_utf16_lossy(trimmed).trim().to_string();
                if !val.is_empty() {
                    out.insert(k.clone(), val);
                }
            }
        }
        Ok(out)
    })();

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    result
}

#[cfg(not(windows))]
fn read_hkcu_env_sync(keys: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for k in keys {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() {
                out.insert(k.clone(), v);
            }
        }
    }
    Ok(out)
}

#[cfg(windows)]
fn apply_hkcu_env_batch(ops: &[(String, EnvAction)]) -> Result<(), String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };

    let subkey = to_wide("Environment");
    let mut hkey = HKEY::default();
    unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), 0, KEY_SET_VALUE, &mut hkey) }
        .ok()
        .map_err(|e| format!("Failed to open HKCU\\Environment: {e}"))?;

    let mut result = Ok(());
    for (key, action) in ops {
        if !is_valid_larp_env_key(key) {
            result = Err(format!("Unsupported env key: {key}"));
            break;
        }
        let name = to_wide(key);
        match action {
            EnvAction::Delete => {
                let status = unsafe { RegDeleteValueW(hkey, PCWSTR(name.as_ptr())) };
                if status.is_err() && status != ERROR_FILE_NOT_FOUND {
                    result = Err(format!("Failed to unset {key}: {status:?}"));
                    break;
                }
                std::env::remove_var(key);
            }
            EnvAction::Set(val) => {
                let wide_val = to_wide(val);
                let byte_slice = unsafe {
                    std::slice::from_raw_parts(wide_val.as_ptr().cast::<u8>(), wide_val.len() * 2)
                };
                if let Err(e) =
                    unsafe { RegSetValueExW(hkey, PCWSTR(name.as_ptr()), 0, REG_SZ, Some(byte_slice)) }
                        .ok()
                {
                    result = Err(format!("Failed to write {key}: {e}"));
                    break;
                }
                std::env::set_var(key, val);
            }
        }
    }

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if result.is_ok() {
        broadcast_environment_change();
    }
    result
}

#[cfg(not(windows))]
fn apply_hkcu_env_batch(ops: &[(String, EnvAction)]) -> Result<(), String> {
    for (key, action) in ops {
        if !is_valid_larp_env_key(key) {
            return Err(format!("Unsupported env key: {key}"));
        }
        match action {
            EnvAction::Delete => std::env::remove_var(key),
            EnvAction::Set(val) => std::env::set_var(key, val),
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn read_user_env_vars(keys: Vec<String>) -> Result<BTreeMap<String, String>, String> {
    tauri::async_runtime::spawn_blocking(move || read_hkcu_env_sync(&keys))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn set_user_env_var(key: String, value: Option<String>) -> Result<(), String> {
    let action = normalize_env_action(value.as_deref());
    tauri::async_runtime::spawn_blocking(move || apply_hkcu_env_batch(&[(key, action)]))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn reset_user_env_vars(keys: Vec<String>) -> Result<(), String> {
    let ops: Vec<(String, EnvAction)> = keys.into_iter().map(|k| (k, EnvAction::Delete)).collect();
    tauri::async_runtime::spawn_blocking(move || apply_hkcu_env_batch(&ops))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_env_action_treats_default_and_empty_as_delete() {
        assert_eq!(normalize_env_action(None), EnvAction::Delete);
        assert_eq!(normalize_env_action(Some("")), EnvAction::Delete);
        assert_eq!(normalize_env_action(Some("   ")), EnvAction::Delete);
        assert_eq!(normalize_env_action(Some("default")), EnvAction::Delete);
        assert_eq!(normalize_env_action(Some("DEFAULT")), EnvAction::Delete);
        assert_eq!(normalize_env_action(Some("1")), EnvAction::Set("1".into()));
        assert_eq!(normalize_env_action(Some(" 0 ")), EnvAction::Set("0".into()));
        assert_eq!(normalize_env_action(Some("4")), EnvAction::Set("4".into()));
    }

    #[test]
    fn validates_larp_env_keys_strictly() {
        assert!(is_valid_larp_env_key("LARP_THIN_THREADS"));
        assert!(is_valid_larp_env_key("LARP_SEND_AS_PREPARED"));
        assert!(!is_valid_larp_env_key("PATH"));
        assert!(!is_valid_larp_env_key("LARP_"));
        assert!(!is_valid_larp_env_key("larp_thin_threads"));
        assert!(!is_valid_larp_env_key("LARP_BAD;KEY"));
    }
}
