//! Who besides this user and Windows' administrators can change what an
//! elevated launch would run. The runtime loads DLLs from its own folder, so
//! the folder and every library in it count, not only the program.

use std::path::{Path, PathBuf};
use windows::core::{HSTRING, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::{ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows::Win32::Security::{
    GetAce, GetTokenInformation, TokenUser, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

// The rights of an access mask (winnt.h).
const WRITE_OR_ADD_FILE: u32 = 0x2;
const APPEND_OR_ADD_FOLDER: u32 = 0x4;
const DELETE_CHILD: u32 = 0x40;
/// DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_ALL.
const TAKE_OVER: u32 = 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
/// Changes a file, or what a folder holds.
const CHANGE: u32 = WRITE_OR_ADD_FILE | APPEND_OR_ADD_FOLDER | DELETE_CHILD | TAKE_OVER | GENERIC_WRITE;
/// Puts another folder in the place of one on the way to the program. (New
/// names beside it do no harm: a drive's root lets every user add them.)
const REPLACE: u32 = DELETE_CHILD | TAKE_OVER;

const INHERIT_ONLY: u8 = 0x8;
/// ACCESS_ALLOWED_ACE_TYPE and ACCESS_ALLOWED_CALLBACK_ACE_TYPE: one layout.
const ALLOWS: [u8; 2] = [0, 9];

/// SYSTEM, Administrators, TrustedInstaller; the owner as such (looked at
/// itself).
const TRUSTED: [&str; 4] = [
    "S-1-5-18",
    "S-1-5-32-544",
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    "S-1-3-4",
];

/// The program's real path, if nobody else can change what running it as
/// administrator would load; else why not.
pub fn elevatable(exe: &Path) -> Result<PathBuf, String> {
    // Links resolved: what is checked is what is started.
    let real = std::fs::canonicalize(exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let text = real.to_string_lossy().into_owned();
    let real = match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with(r"UNC\") => PathBuf::from(rest),
        _ => return Err(format!("{text} is not on a local drive.")),
    };
    unchangeable(&real, Path::new(""))?;
    Ok(real)
}

/// Whether only this user and the trusted accounts can change `real`, what is
/// beside it, or a folder on the way to it from below `top`.
fn unchangeable(real: &Path, top: &Path) -> Result<(), String> {
    let me = current_user()?;
    let folder = real.parent().ok_or("The runtime has no folder.")?;
    let check = |path: &Path, rights: u32| match others_with(path, rights, &me)? {
        Some(who) => Err(format!("{} can be changed by {who}", path.display())),
        None => Ok(()),
    };
    check(folder, CHANGE)?;
    check(real, CHANGE)?;
    for entry in std::fs::read_dir(folder).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll")) {
            check(&path, CHANGE)?;
        }
    }
    for above in folder.ancestors().skip(1).take_while(|above| *above != top) {
        check(above, REPLACE)?;
    }
    Ok(())
}

/// The first account other than `me` and the trusted ones that has any of
/// `rights` on `path`, or owns it.
fn others_with(path: &Path, rights: u32, me: &str) -> Result<Option<String>, String> {
    let trusted = |sid: &str| sid == me || TRUSTED.contains(&sid) || app_container(sid);
    let (mut owner, mut dacl, mut held) = (PSID::default(), std::ptr::null_mut::<ACL>(), PSECURITY_DESCRIPTOR::default());
    // SAFETY: out pointers to locals; `held` owns what the other two point into.
    unsafe {
        GetNamedSecurityInfoW(
            &HSTRING::from(path.as_os_str()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut dacl),
            None,
            &mut held,
        )
    }
    .ok()
    .map_err(|e| format!("The permissions of {} cannot be read: {e}", path.display()))?;
    let _held = Local(held.0);
    let owner = sid_text(owner)?;
    if !trusted(&owner) {
        return Ok(Some(named(&owner)));
    }
    if dacl.is_null() {
        // No list at all: everyone may do everything.
        return Ok(Some(named("S-1-1-0")));
    }
    // SAFETY: a list the descriptor holds.
    for index in 0..u32::from(unsafe { (*dacl).AceCount }) {
        let mut ace = std::ptr::null_mut();
        // SAFETY: an index within the list.
        unsafe { GetAce(dacl, index, &mut ace) }.map_err(|e| e.to_string())?;
        // SAFETY: every entry begins with a header.
        let header = unsafe { ace.cast::<ACE_HEADER>().read_unaligned() };
        if !ALLOWS.contains(&header.AceType) || header.AceFlags & INHERIT_ONLY != 0 {
            continue;
        }
        let allowed = ace.cast::<ACCESS_ALLOWED_ACE>();
        // SAFETY: an allowing entry: its mask, then the account's identifier.
        let (mask, sid) = unsafe { ((*allowed).Mask, PSID((&raw mut (*allowed).SidStart).cast())) };
        if mask & rights != 0 {
            let sid = sid_text(sid)?;
            if !trusted(&sid) {
                return Ok(Some(named(&sid)));
            }
        }
    }
    Ok(None)
}

/// A sandboxed app or one of its capabilities. No account of its own: such an
/// entry only counts together with what the user running the app may do.
fn app_container(sid: &str) -> bool {
    sid.starts_with("S-1-15-2-") || sid.starts_with("S-1-15-3-")
}

fn named(sid: &str) -> String {
    match sid {
        "S-1-1-0" => "everyone".into(),
        "S-1-5-11" => "every signed-in user (Authenticated Users)".into(),
        "S-1-5-32-545" => "every user of this PC (Users)".into(),
        _ => format!("another account ({sid})"),
    }
}

fn current_user() -> Result<String, String> {
    let mut token = HANDLE::default();
    // Room for the structure and the longest identifier, aligned for it.
    let mut buffer = [0u64; 32];
    let mut length = 0;
    // SAFETY: our own token, and a buffer of the size given.
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(|e| e.to_string())?;
        let read = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            std::mem::size_of_val(&buffer) as u32,
            &mut length,
        );
        let _ = CloseHandle(token);
        read.map_err(|e| e.to_string())?;
        sid_text((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid)
    }
}

fn sid_text(sid: PSID) -> Result<String, String> {
    let mut text = PWSTR::null();
    // SAFETY: a valid identifier; the text is ours to free.
    unsafe {
        ConvertSidToStringSidW(sid, &mut text).map_err(|e| e.to_string())?;
        let _held = Local(text.0.cast());
        text.to_string().map_err(|e| e.to_string())
    }
}

/// Memory Windows handed over.
struct Local(*mut std::ffi::c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: allocated for us by the call that filled it, freed once.
        unsafe {
            let _ = LocalFree(HLOCAL(self.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icacls(path: &Path, args: &[&str]) {
        let run = std::process::Command::new("icacls").arg(path).args(args).output().unwrap();
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
    }

    #[test]
    fn only_a_folder_nobody_else_can_change_is_elevated_from() {
        let dir = std::env::temp_dir().join(format!("launcher-elevate-{}", std::process::id()));
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let (exe, dll) = (bin.join("DarlingLucia.exe"), bin.join("dxgi.dll"));
        std::fs::write(&exe, b"x").unwrap();
        std::fs::write(&dll, b"x").unwrap();
        let me = format!("*{}:(OI)(CI)F", current_user().unwrap());
        icacls(&dir, &["/inheritance:r", "/grant:r", &me]);
        // (What the machine lets others do above the test's folder is its own.)
        let top = dir.parent().unwrap().to_owned();
        let elevatable = |exe: &Path| unchangeable(exe, &top);
        assert_eq!(elevatable(&exe), Ok(()));
        // Others may read and start it.
        icacls(&bin, &["/grant", "*S-1-5-11:(OI)(CI)RX"]);
        assert!(elevatable(&exe).is_ok());
        // A sandboxed app's entry is no other account's.
        icacls(&bin, &["/grant", "*S-1-15-2-1:(OI)(CI)M"]);
        assert_eq!(elevatable(&exe), Ok(()));
        // A library beside it, the program, the folder, the one above.
        for (path, grant) in [
            (&dll, "*S-1-5-11:M"),
            (&exe, "*S-1-5-32-545:W"),
            (&bin, "*S-1-5-11:(WD)"),
            (&dir, "*S-1-1-0:(DC)"),
        ] {
            icacls(path, &["/grant", grant]);
            let why = elevatable(&exe).unwrap_err();
            assert!(why.contains("can be changed by"), "{why}");
            icacls(path, &["/remove:g", grant.split(':').next().unwrap()]);
        }
        assert!(elevatable(&exe).is_ok(), "{:?}", elevatable(&exe));
        // Only for what is made in it later: nothing there yet is open to it.
        icacls(&dir, &["/grant", "*S-1-5-11:(CI)(IO)M"]);
        icacls(&bin, &["/inheritance:d"]);
        icacls(&bin, &["/remove:g", "*S-1-5-11"]);
        assert!(others_with(&dir, CHANGE, &current_user().unwrap()).unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
        assert!(super::elevatable(&exe).is_err(), "missing");
    }

    /// Reads the permissions of a real install (`ELEVATE_EXE`), changes nothing.
    #[test]
    #[ignore]
    fn report_a_real_install() {
        let exe = std::env::var("ELEVATE_EXE").unwrap();
        println!("REAL {exe}: {:?}", elevatable(Path::new(&exe)));
    }
}
