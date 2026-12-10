//! Asking PAM whether a password is the user's.

#![expect(unsafe_code, reason = "PAM is a C library")]

use meridian_dm::greeter::Conversation;
use meridian_locale::tr;
use std::{
    ffi::{CStr, CString},
    ptr,
};

use libpam_sys::{
    PAM_AUTH_ERR, PAM_REFRESH_CRED, PAM_SUCCESS, pam_authenticate, pam_end, pam_handle,
    pam_setcred, pam_start, pam_strerror,
};
use zeroize::Zeroizing;

/// Whether PAM took the password, and what it said when it said anything.
#[derive(Debug)]
pub struct Verdict {
    pub accepted: bool,
    pub message: Option<String>,
}

struct Attempt<'a> {
    user: &'a str,
    password: &'a Zeroizing<String>,
    messages: &'a mut Vec<String>,
}

impl Conversation for Attempt<'_> {
    fn ask(&mut self, _text: &str, secret: bool) -> Option<Zeroizing<String>> {
        Some(if secret {
            self.password.clone()
        } else {
            Zeroizing::new(self.user.to_owned())
        })
    }

    fn tell(&mut self, text: &str, _error: bool) {
        if !text.is_empty() {
            self.messages.push(text.to_owned());
        }
    }
}

/// Asks PAM whether `password` is `user`'s, answering every hidden prompt
/// of `service` with it and every visible one with the user name. It
/// blocks, a wrong password for seconds.
pub fn authenticate(service: &str, user: &str, password: &Zeroizing<String>) -> Verdict {
    let refused = |message: &str| Verdict {
        accepted: false,
        message: Some(message.to_owned()),
    };
    let (Ok(service), Ok(user_name)) = (CString::new(service), CString::new(user)) else {
        return refused(&tr!("the-user-name-is-not-one"));
    };
    if password.contains('\0') {
        return refused(&tr!("the-password-is-not-one-pam"));
    }
    let mut messages = Vec::new();
    let mut attempt: Box<dyn Conversation + '_> = Box::new(Attempt {
        user,
        password,
        messages: &mut messages,
    });
    let mut conversation = meridian_dm::pam::asking(&mut attempt);
    let mut handle: *mut pam_handle = ptr::null_mut();
    // SAFETY: the strings and the conversation outlive the transaction,
    // which ends below.
    let mut result = unsafe {
        pam_start(
            service.as_ptr(),
            user_name.as_ptr(),
            &raw mut conversation,
            &raw mut handle,
        )
    };
    if result == PAM_SUCCESS {
        // SAFETY: pam_start succeeded, so the handle is PAM's to use.
        result = unsafe { pam_authenticate(handle, 0) };
        if result == PAM_SUCCESS {
            // Renews whatever the stack hands out with a login, a Kerberos
            // ticket for one; failing to is no reason to stay locked.
            // SAFETY: as above.
            unsafe { pam_setcred(handle, PAM_REFRESH_CRED) };
        }
    }
    let described = (result != PAM_SUCCESS && result != PAM_AUTH_ERR).then(|| {
        // SAFETY: PAM describes any code it returned, in a string it
        // keeps.
        let description = unsafe { pam_strerror(handle, result) };
        if description.is_null() {
            tracing::warn!("PAM failed with {result}");
            tr!("authentication-failed")
        } else {
            // SAFETY: not null, and a string PAM keeps.
            unsafe { CStr::from_ptr(description) }
                .to_string_lossy()
                .into_owned()
        }
    });
    if !handle.is_null() {
        // SAFETY: the handle pam_start gave, ended once.
        unsafe { pam_end(handle, result) };
    }
    drop(attempt);
    Verdict {
        accepted: result == PAM_SUCCESS,
        message: messages.pop().or(described),
    }
}
