//! The module's PAM entry points. Each returns without failing the stack;
//! the password lives in PAM's own data between auth and session open,
//! zeroed when the stack lets it go.

#![expect(
    unsafe_code,
    reason = "a PAM module is C entry points over the handle PAM passes"
)]

use std::{
    ffi::{CStr, CString, OsStr, c_char, c_int, c_void},
    os::unix::ffi::OsStrExt,
    panic::{self, AssertUnwindSafe},
    path::PathBuf,
    ptr,
};

use libpam_sys::{
    PAM_AUTHTOK, PAM_IGNORE, PAM_OLDAUTHTOK, PAM_SUCCESS, PAM_UPDATE_AUTHTOK, pam_get_data,
    pam_get_item, pam_get_user, pam_getenv, pam_handle, pam_modutil_getpwnam, pam_set_data,
    pam_syslog,
};
use zeroize::Zeroizing;

use crate::handover::{self, CHANGE, LOGIN, START, UNLOCK, User};

const PASSWORD: &CStr = c"meridian-keyring-password";
const OLD_PASSWORD: &CStr = c"meridian-keyring-old-password";
const NEW_PASSWORD: &CStr = c"meridian-keyring-new-password";

const DONE: u8 = 0;
const WRONG_PASSWORD: u8 = 1;

type Secret = Zeroizing<Vec<u8>>;

struct Handle(*mut pam_handle);

impl Handle {
    fn item(&self, item: c_int) -> Option<Secret> {
        let mut value: *const c_void = ptr::null();
        // SAFETY: PAM owns the item and keeps it alive while the handle
        // is; it is copied out at once.
        let found = unsafe { pam_get_item(self.0, item, &raw mut value) };
        (found == PAM_SUCCESS && !value.is_null())
            // SAFETY: the password items are NUL-terminated strings.
            .then(|| Zeroizing::new(unsafe { CStr::from_ptr(value.cast()) }.to_bytes().to_vec()))
    }

    fn env(&self, name: &CStr) -> Option<Vec<u8>> {
        // SAFETY: the name is NUL-terminated; the value, if any, is PAM's
        // and copied out at once.
        let value = unsafe { pam_getenv(self.0, name.as_ptr()) };
        // SAFETY: a value PAM gives is a NUL-terminated string.
        (!value.is_null()).then(|| unsafe { CStr::from_ptr(value) }.to_bytes().to_vec())
    }

    fn user(&self) -> Option<User> {
        let mut name: *const c_char = ptr::null();
        // SAFETY: with no prompt PAM only reports the user it has.
        let found = unsafe { pam_get_user(self.0, &raw mut name, ptr::null()) };
        if found != PAM_SUCCESS || name.is_null() {
            return None;
        }
        // SAFETY: the name is PAM's, a NUL-terminated string; the entry
        // it looks up lives as long as the handle.
        let entry = unsafe { pam_modutil_getpwnam(self.0, name) };
        if entry.is_null() {
            return None;
        }
        // SAFETY: a non-null entry is a passwd PAM filled in.
        let (uid, gid) = unsafe { ((*entry).pw_uid, (*entry).pw_gid) };
        let runtime = self
            .env(c"XDG_RUNTIME_DIR")
            .map(|path| PathBuf::from(OsStr::from_bytes(&path)))
            .or_else(|| {
                (rustix::process::geteuid().as_raw() == uid)
                    .then(|| std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from))
                    .flatten()
            })
            .filter(|path| handover::valid_runtime_dir(path, uid))
            .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));
        Some(User { uid, gid, runtime })
    }

    fn keep(&self, name: &CStr, secret: Option<Secret>) {
        let data = secret.map_or(ptr::null_mut(), |secret| Box::into_raw(Box::new(secret)));
        // SAFETY: PAM holds the box until it calls `release` with it, on
        // replacing it or at the end of the stack.
        let kept = unsafe { pam_set_data(self.0, name.as_ptr(), data.cast(), release) };
        if kept != PAM_SUCCESS && !data.is_null() {
            // SAFETY: PAM refused it, so the box is still ours.
            drop(unsafe { Box::from_raw(data) });
        }
    }

    fn kept(&self, name: &CStr) -> Option<Secret> {
        let mut data: *const c_void = ptr::null();
        // SAFETY: the data under these names is only ever a boxed Secret.
        let found = unsafe { pam_get_data(self.0, name.as_ptr(), &raw mut data) };
        (found == PAM_SUCCESS && !data.is_null())
            // SAFETY: see above; PAM keeps it alive while the handle is.
            .then(|| unsafe { &*data.cast::<Secret>() }.clone())
    }

    fn log(&self, text: &str) {
        let Ok(text) = CString::new(text) else {
            return;
        };
        // SAFETY: the format takes one string, given NUL-terminated.
        unsafe { pam_syslog(self.0, libc::LOG_NOTICE, c"%s".as_ptr(), text.as_ptr()) };
    }
}

unsafe extern "C" fn release(_: *mut pam_handle, data: *mut c_void, _: c_int) {
    if !data.is_null() {
        // SAFETY: only boxes made in `keep` are given to PAM with this.
        drop(unsafe { Box::from_raw(data.cast::<Secret>()) });
    }
}

fn entry(handle: *mut pam_handle, result: c_int, body: impl FnOnce(&Handle)) -> c_int {
    if !handle.is_null() {
        let _ = panic::catch_unwind(AssertUnwindSafe(|| body(&Handle(handle))));
    }
    result
}

/// Whether the module was given `option`.
///
/// # Safety
///
/// `arguments` holds `count` NUL-terminated strings, as PAM passes them.
unsafe fn has_option(count: c_int, arguments: *const *const c_char, option: &str) -> bool {
    if arguments.is_null() {
        return false;
    }
    (0..usize::try_from(count).unwrap_or(0)).any(|at| {
        // SAFETY: as the caller promises.
        let argument = unsafe { *arguments.add(at) };
        // SAFETY: as the caller promises.
        !argument.is_null() && unsafe { CStr::from_ptr(argument) }.to_bytes() == option.as_bytes()
    })
}

fn hand_over(handle: &Handle, operation: u8, fields: &[&[u8]]) {
    let Some(user) = handle.user() else {
        return;
    };
    match handover::hand_over(&user, operation, fields) {
        Some(DONE) => {}
        Some(WRONG_PASSWORD) => {
            handle.log("the login keyring did not open with the login password");
        }
        Some(_) => handle.log("the keyring could not take the login password"),
        None => handle.log("the keyring did not answer"),
    }
}

/// Keeps the password typed. It may have been refused: the stack goes on
/// after a failure, and only what comes after success hands it over.
///
/// # Safety
///
/// PAM calls it with a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_authenticate(
    handle: *mut pam_handle,
    _flags: c_int,
    _argc: c_int,
    _argv: *const *const c_char,
) -> c_int {
    entry(handle, PAM_IGNORE, |handle| {
        let password = handle
            .item(PAM_AUTHTOK)
            .filter(|password| !password.is_empty());
        handle.keep(PASSWORD, password);
    })
}

/// With `unlock`, as the lock screen has it, hands the kept password over:
/// credentials are set only once auth succeeded.
///
/// # Safety
///
/// PAM calls it with a live handle and its arguments.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_setcred(
    handle: *mut pam_handle,
    _flags: c_int,
    count: c_int,
    arguments: *const *const c_char,
) -> c_int {
    // SAFETY: as PAM passes them.
    let unlock = unsafe { has_option(count, arguments, "unlock") };
    entry(handle, PAM_IGNORE, |handle| {
        if !unlock {
            return;
        }
        if let Some(password) = handle.kept(PASSWORD) {
            handle.keep(PASSWORD, None);
            hand_over(handle, UNLOCK, &[&password]);
        }
    })
}

/// Hands the kept passwords over, or with none, has the keyring start so
/// that it asks when first used. Another desktop's session is left alone.
///
/// # Safety
///
/// PAM calls it with a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_open_session(
    handle: *mut pam_handle,
    _flags: c_int,
    _argc: c_int,
    _argv: *const *const c_char,
) -> c_int {
    entry(handle, PAM_SUCCESS, |handle| {
        let ours = handle
            .env(c"XDG_SESSION_DESKTOP")
            .is_none_or(|desktop| desktop == b"meridian");
        let (password, old, new) = (
            handle.kept(PASSWORD),
            handle.kept(OLD_PASSWORD),
            handle.kept(NEW_PASSWORD),
        );
        for name in [PASSWORD, OLD_PASSWORD, NEW_PASSWORD] {
            handle.keep(name, None);
        }
        if !ours {
            return;
        }
        match (password, old, new) {
            (_, Some(old), Some(new)) => hand_over(handle, CHANGE, &[&old, &new]),
            (Some(password), ..) => hand_over(handle, LOGIN, &[&password]),
            _ => hand_over(handle, START, &[]),
        }
    })
}

/// # Safety
///
/// PAM calls it with a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_close_session(
    _handle: *mut pam_handle,
    _flags: c_int,
    _argc: c_int,
    _argv: *const *const c_char,
) -> c_int {
    PAM_SUCCESS
}

/// Keeps the old and the new password of a change the stack made, for
/// session open: an expired password is changed before the session, and
/// so the keyring, is there.
///
/// # Safety
///
/// PAM calls it with a live handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pam_sm_chauthtok(
    handle: *mut pam_handle,
    flags: c_int,
    _argc: c_int,
    _argv: *const *const c_char,
) -> c_int {
    entry(handle, PAM_IGNORE, |handle| {
        if flags & PAM_UPDATE_AUTHTOK == 0 {
            return;
        }
        let (Some(old), Some(new)) = (handle.item(PAM_OLDAUTHTOK), handle.item(PAM_AUTHTOK)) else {
            return;
        };
        if new.is_empty() {
            return;
        }
        handle.keep(OLD_PASSWORD, Some(old));
        handle.keep(NEW_PASSWORD, Some(new));
    })
}
