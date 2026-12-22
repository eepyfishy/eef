//! Keeps the state file readable only by the user who runs the helper.

use anyhow::Result;

#[cfg(windows)]
mod platform {
    use anyhow::{Result, bail};
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: bytes.len() as u32,
            pbData: bytes.as_ptr().cast_mut(),
        }
    }

    fn take(output: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        // SAFETY: on success Windows returns a LocalAlloc buffer of cbData bytes.
        unsafe {
            let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            std::ptr::write_bytes(output.pbData, 0, output.cbData as usize);
            LocalFree(output.pbData.cast());
            bytes
        }
    }

    pub fn seal(bytes: &[u8]) -> Result<Vec<u8>> {
        let input = blob(bytes);
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        // SAFETY: input points at `bytes` for the call; output is owned by `take`.
        let ok = unsafe {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            bail!(
                "Windows could not protect the state: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(take(output))
    }

    pub fn open(bytes: &[u8]) -> Result<Vec<u8>> {
        let input = blob(bytes);
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        // SAFETY: as in `seal`; the description pointer may be null.
        let ok = unsafe {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            bail!(
                "this Windows user cannot open the state: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(take(output))
    }
}

#[cfg(not(windows))]
mod platform {
    use anyhow::Result;

    // The file mode set by the caller is the protection here.
    pub fn seal(bytes: &[u8]) -> Result<Vec<u8>> {
        Ok(bytes.to_vec())
    }

    pub fn open(bytes: &[u8]) -> Result<Vec<u8>> {
        Ok(bytes.to_vec())
    }
}

pub fn seal(bytes: &[u8]) -> Result<Vec<u8>> {
    platform::seal(bytes)
}

pub fn open(bytes: &[u8]) -> Result<Vec<u8>> {
    platform::open(bytes)
}
