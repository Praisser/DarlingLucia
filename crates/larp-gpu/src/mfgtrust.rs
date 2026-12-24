//! Which `MFGUnlocker.dll` may run in this process: the build `get-mfg`
//! installs, or one the player names by its hash (`LARP_MFG_TRUST_SHA256`).
//! The module is unsigned, so its bytes are what there is to know it by.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// SHA-256 of the module in the package `get-mfg` downloads.
pub const MODULE_SHA256: &str = "A47812C928DA82CB759A4BB1DA013D8A6CB3CCBBE75115B362F7B681F072F795";
/// Further hashes the player trusts, separated by `,` or `;`.
pub const TRUST_VAR: &str = "LARP_MFG_TRUST_SHA256";
/// No build of the module comes near this; a larger file is not read.
const MOST_BYTES: u64 = 64 << 20;

/// A module whose bytes were checked. The file stays open without write or
/// delete sharing, so what is loaded is what was checked.
pub struct Approved {
    path: PathBuf,
    _held: File,
}

impl Approved {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Checks the module at `path`, or says why it may not be loaded.
pub fn approve(path: &Path) -> Result<Approved, String> {
    approve_with(path, std::env::var(TRUST_VAR).ok().as_deref())
}

fn approve_with(path: &Path, extra: Option<&str>) -> Result<Approved, String> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    // Absolute: a relative name would be looked for again when it is loaded.
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    let mut held = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&path)
        .map_err(|e| format!("it cannot be opened for checking: {e}"))?;
    let mut bytes = Vec::new();
    (&mut held)
        .take(MOST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("it cannot be read for checking: {e}"))?;
    if bytes.len() as u64 > MOST_BYTES {
        return Err("it is too large to be the module".into());
    }
    let hash = sha256(&bytes)?;
    if !trusted(&hash, extra) {
        return Err(format!(
            "its SHA-256 is {hash}, not the build get-mfg installs; to load it anyway set {TRUST_VAR} to that hash"
        ));
    }
    Ok(Approved { path, _held: held })
}

fn trusted(hash: &str, extra: Option<&str>) -> bool {
    hash.eq_ignore_ascii_case(MODULE_SHA256)
        || extra.is_some_and(|list| list.split([',', ';']).any(|one| one.trim().eq_ignore_ascii_case(hash)))
}

fn sha256(bytes: &[u8]) -> Result<String, String> {
    use std::fmt::Write as _;
    use windows_sys::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut out = [0u8; 32];
    let len = u32::try_from(bytes.len()).map_err(|e| e.to_string())?;
    // SAFETY: a pseudo handle, no secret, and buffers of the lengths given.
    let status = unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, std::ptr::null(), 0, bytes.as_ptr(), len, out.as_mut_ptr(), 32)
    };
    if status != 0 {
        return Err(format!("it cannot be hashed ({status:#x})"));
    }
    Ok(out.iter().fold(String::with_capacity(64), |mut text, byte| {
        let _ = write!(text, "{byte:02X}");
        text
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ABC: &str = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";

    #[test]
    fn hashes_the_standard_vectors() {
        assert_eq!(sha256(b"abc").unwrap(), ABC);
        assert_eq!(sha256(b"").unwrap(), "E3B0C44298FC1C149AFBF4C8996FB92427AE41E4649B934CA495991B7852B855");
    }

    #[test]
    fn only_the_installed_build_or_a_named_hash_is_trusted() {
        assert!(trusted(MODULE_SHA256, None));
        assert!(trusted(&MODULE_SHA256.to_ascii_lowercase(), None));
        assert!(!trusted(ABC, None));
        assert!(!trusted(ABC, Some("")));
        assert!(!trusted(ABC, Some(&ABC[..63])));
        assert!(trusted(ABC, Some(&format!("00; {} ,11", ABC.to_ascii_lowercase()))));
    }

    #[test]
    fn a_changed_module_is_refused_and_a_checked_one_cannot_be_replaced() {
        let dir = std::env::temp_dir().join(format!("larp-mfg-trust-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("MFGUnlocker.dll");
        std::fs::write(&file, b"abc").unwrap();
        let why = approve_with(&file, None).err().expect("not the installed build");
        assert!(why.contains(ABC), "{why}");
        let approved = approve_with(&file, Some(ABC)).unwrap();
        assert_eq!(approved.path(), file);
        assert!(std::fs::write(&file, b"abd").is_err(), "written while held");
        assert!(std::fs::rename(&file, dir.join("other.dll")).is_err(), "moved while held");
        drop(approved);
        std::fs::write(&file, b"abd").unwrap();
        assert!(approve_with(&file, Some(ABC)).is_err());
        assert!(approve_with(&dir.join("missing.dll"), Some(ABC)).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
