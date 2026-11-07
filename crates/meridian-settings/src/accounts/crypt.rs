//! A password hashed as the system hashes them: through libxcrypt, with the
//! method it holds best, where the C library is glibc; on musl, whose own
//! crypt has nothing stronger, with SHA-512, as its distributions hash
//! theirs.

use zeroize::Zeroizing;

/// How large libcrypt's `struct crypt_data` is, at most.
const CRYPT_DATA: usize = 32768;

#[cfg(not(target_env = "musl"))]
pub(super) use libxcrypt::hash;
#[cfg(target_env = "musl")]
pub(super) use musl::hash;

#[cfg(not(target_env = "musl"))]
mod libxcrypt {
    use std::ffi::{CStr, c_char, c_int, c_ulong, c_void};

    use super::{CRYPT_DATA, Zeroizing};

    const SETTING: usize = 256;

    #[link(name = "crypt")]
    #[expect(unsafe_code, reason = "libcrypt hashes passwords the system's way")]
    unsafe extern "C" {
        fn crypt_gensalt_rn(
            prefix: *const c_char,
            count: c_ulong,
            random: *const c_char,
            random_size: c_int,
            output: *mut c_char,
            output_size: c_int,
        ) -> *mut c_char;
        fn crypt_rn(
            phrase: *const c_char,
            setting: *const c_char,
            data: *mut c_void,
            size: c_int,
        ) -> *mut c_char;
    }

    pub(in super::super) fn hash(phrase: &[u8]) -> Option<String> {
        let (setting_size, data_size) = (
            c_int::try_from(SETTING).ok()?,
            c_int::try_from(CRYPT_DATA).ok()?,
        );
        let mut setting = [0u8; SETTING];
        let mut data = Zeroizing::new(vec![0u8; CRYPT_DATA]);
        // SAFETY: the buffers are as large as said; libcrypt takes its random
        // bytes from the system when given none, picks its default method for
        // a null prefix, and writes the hash into `data`, which it returns a
        // pointer into or null on failure.
        #[expect(unsafe_code, reason = "libcrypt hashes passwords the system's way")]
        unsafe {
            let made = crypt_gensalt_rn(
                std::ptr::null(),
                0,
                std::ptr::null(),
                0,
                setting.as_mut_ptr().cast(),
                setting_size,
            );
            if made.is_null() {
                return None;
            }
            let hashed = crypt_rn(
                phrase.as_ptr().cast(),
                setting.as_ptr().cast(),
                data.as_mut_ptr().cast(),
                data_size,
            );
            if hashed.is_null() {
                return None;
            }
            CStr::from_ptr(hashed).to_str().ok().map(str::to_owned)
        }
    }
}

#[cfg(target_env = "musl")]
mod musl {
    use std::{
        ffi::{CStr, c_char, c_void},
        io::Read,
    };

    use super::{CRYPT_DATA, Zeroizing};

    const SALT: &[u8; 64] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

    #[expect(unsafe_code, reason = "crypt_r hashes passwords the system's way")]
    unsafe extern "C" {
        fn crypt_r(phrase: *const c_char, setting: *const c_char, data: *mut c_void)
        -> *mut c_char;
    }

    pub(in super::super) fn hash(phrase: &[u8]) -> Option<String> {
        let mut random = [0u8; 16];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut source| source.read_exact(&mut random))
            .ok()?;
        let mut setting = b"$6$".to_vec();
        setting.extend(random.iter().map(|byte| SALT[usize::from(byte % 64)]));
        setting.extend(b"$\0");
        let mut data = Zeroizing::new(vec![0u8; CRYPT_DATA]);
        // SAFETY: both strings end in a nul, `data` is larger than musl's
        // `struct crypt_data`, and crypt_r writes the hash into it, returning
        // a pointer into it or null on failure.
        #[expect(unsafe_code, reason = "crypt_r hashes passwords the system's way")]
        unsafe {
            let hashed = crypt_r(
                phrase.as_ptr().cast(),
                setting.as_ptr().cast(),
                data.as_mut_ptr().cast(),
            );
            if hashed.is_null() {
                return None;
            }
            CStr::from_ptr(hashed).to_str().ok().map(str::to_owned)
        }
    }
}
