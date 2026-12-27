//! The page file. With 16 GB of memory the game needs room in it: where the
//! file is off or too small, memory runs out and the game closes. The repair
//! hands its size back to Windows, which is how Windows comes.
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum PageFile {
    /// Windows chooses the size.
    Managed,
    /// Set by hand; the most it may grow to, in MB, over all drives.
    Fixed(u64),
    Unknown,
}

/// Memory and page file together that the game has room in, in GB.
const ENOUGH_GB: f64 = 28.0;

impl PageFile {
    pub fn too_small(self, ram_gb: f64) -> bool {
        matches!(self, Self::Fixed(mb) if ram_gb + mb as f64 / 1024.0 < ENOUGH_GB)
    }
}

/// Windows' `PagingFiles` value: a line for each file, its path and the least
/// and most MB; `0 0` or no sizes where Windows chooses, `?:` for any drive.
fn parse(lines: &[String]) -> PageFile {
    let mut most = 0;
    for line in lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        let mut numbers = line.rsplit(' ').map_while(|word| word.parse::<u64>().ok());
        match (numbers.next(), numbers.next()) {
            (Some(0), _) | (None, _) => return PageFile::Managed,
            (Some(max), _) => most += max,
        }
    }
    PageFile::Fixed(most)
}

#[cfg(windows)]
pub fn now() -> PageFile {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_MULTI_SZ};
    let key = w!("SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management");
    let mut room = vec![0u16; 4096];
    let mut bytes = (room.len() * 2) as u32;
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key,
            w!("PagingFiles"),
            RRF_RT_REG_MULTI_SZ,
            None,
            Some(room.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if read.is_err() {
        return PageFile::Unknown;
    }
    room.truncate(bytes as usize / 2);
    let lines: Vec<String> = room.split(|c| *c == 0).map(String::from_utf16_lossy).collect();
    parse(&lines)
}

#[cfg(not(windows))]
pub fn now() -> PageFile {
    PageFile::Unknown
}

/// Asks Windows, with administrator rights, to choose the size itself.
#[tauri::command]
pub async fn repair_page_file() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(repair).await.map_err(|e| e.to_string())?
}

#[cfg(windows)]
fn repair() -> Result<String, String> {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut room = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut room)) } as usize;
    if len == 0 || len > room.len() {
        return Err("Windows' own folder was not found.".into());
    }
    let system = std::path::PathBuf::from(String::from_utf16_lossy(&room[..len]));
    let shell = system.join("WindowsPowerShell").join("v1.0").join("powershell.exe");
    let code = crate::uac::run_elevated(
        &shell,
        "-NoProfile -NonInteractive -Command \"$ErrorActionPreference = 'Stop'; \
         Get-CimInstance Win32_ComputerSystem | \
         Set-CimInstance -Property @{ AutomaticManagedPagefile = $true }\"",
        &system,
    )?;
    if code != 0 {
        return Err(format!("Windows did not take the change (code {code})."));
    }
    Ok("Windows now chooses the page file's size. Restart the PC for it to apply.".into())
}

#[cfg(not(windows))]
fn repair() -> Result<String, String> {
    Err("Only on Windows.".into())
}

#[test]
fn page_file_settings_are_read_as_windows_writes_them() {
    let read = |lines: &[&str]| parse(&lines.iter().map(|l| l.to_string()).collect::<Vec<_>>());
    assert_eq!(read(&["?:\\pagefile.sys", ""]), PageFile::Managed);
    assert_eq!(read(&["C:\\pagefile.sys 0 0"]), PageFile::Managed);
    assert_eq!(read(&["c:\\pagefile.sys 16384 32768"]), PageFile::Fixed(32768));
    assert_eq!(read(&["C:\\pagefile.sys 1024 2048", "D:\\pagefile.sys 1024 4096"]), PageFile::Fixed(6144));
    assert_eq!(read(&["", ""]), PageFile::Fixed(0), "off");
    assert!(PageFile::Fixed(0).too_small(16.0) && PageFile::Fixed(8192).too_small(16.0));
    assert!(!PageFile::Fixed(16384).too_small(16.0) && !PageFile::Fixed(0).too_small(32.0));
    assert!(!PageFile::Managed.too_small(8.0) && !PageFile::Unknown.too_small(8.0));
}
