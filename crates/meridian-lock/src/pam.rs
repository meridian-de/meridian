//! Asking PAM whether a password is the user's.

#![expect(unsafe_code, reason = "PAM is a C library")]

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    ptr,
};

use libpam_sys::{
    PAM_AUTH_ERR, PAM_BUF_ERR, PAM_CONV_ERR, PAM_ERROR_MSG, PAM_PROMPT_ECHO_OFF,
    PAM_PROMPT_ECHO_ON, PAM_REFRESH_CRED, PAM_SUCCESS, PAM_TEXT_INFO, pam_authenticate, pam_conv,
    pam_end, pam_handle, pam_message, pam_response, pam_setcred, pam_start, pam_strerror,
};
use meridian_i18n::gettext;
use zeroize::Zeroizing;

/// Whether PAM took the password, and what it said when it said anything.
#[derive(Debug)]
pub struct Verdict {
    pub accepted: bool,
    pub message: Option<String>,
}

struct Attempt<'a> {
    user: &'a CStr,
    password: &'a CStr,
    messages: Vec<String>,
}

/// Asks PAM whether `password` is `user`'s, answering every hidden prompt
/// of `service` with it and every visible one with the user name. It
/// blocks, a wrong password for seconds.
pub fn authenticate(service: &str, user: &str, password: &Zeroizing<String>) -> Verdict {
    let refused = |message: &str| Verdict {
        accepted: false,
        message: Some(message.to_owned()),
    };
    let (Ok(service), Ok(user)) = (CString::new(service), CString::new(user)) else {
        return refused(&gettext("the user name is not one PAM can take"));
    };
    // Room for the nul up front: growing would leave a copy behind.
    let mut bytes = Zeroizing::new(Vec::with_capacity(password.len() + 1));
    bytes.extend_from_slice(password.as_bytes());
    bytes.push(0);
    let Ok(password) = CStr::from_bytes_with_nul(&bytes) else {
        return refused(&gettext("the password is not one PAM can take"));
    };
    let mut attempt = Attempt {
        user: &user,
        password,
        messages: Vec::new(),
    };
    let mut conversation = pam_conv {
        conv: converse,
        appdata_ptr: (&raw mut attempt).cast(),
    };
    let mut handle: *mut pam_handle = ptr::null_mut();
    // SAFETY: the strings and the conversation outlive the transaction,
    // which ends below.
    let mut result = unsafe {
        pam_start(
            service.as_ptr(),
            user.as_ptr(),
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
    let message = attempt.messages.pop().or_else(|| {
        (result != PAM_SUCCESS && result != PAM_AUTH_ERR).then(|| {
            // SAFETY: PAM describes any code it returned, in a string it
            // keeps.
            let description = unsafe { pam_strerror(handle, result) };
            if description.is_null() {
                format!("PAM failed with {result}")
            } else {
                // SAFETY: not null, and a string PAM keeps.
                unsafe { CStr::from_ptr(description) }
                    .to_string_lossy()
                    .into_owned()
            }
        })
    });
    if !handle.is_null() {
        // SAFETY: the handle pam_start gave, ended once.
        unsafe { pam_end(handle, result) };
    }
    Verdict {
        accepted: result == PAM_SUCCESS,
        message,
    }
}

unsafe extern "C" fn converse(
    count: c_int,
    messages: *const *const pam_message,
    responses: *mut *mut pam_response,
    data: *mut c_void,
) -> c_int {
    let Ok(count) = usize::try_from(count) else {
        return PAM_CONV_ERR;
    };
    // SAFETY: `data` is the Attempt `authenticate` gave pam_start, which no
    // one else touches while PAM runs.
    let attempt = unsafe { &mut *data.cast::<Attempt>() };
    // PAM frees the answers, and each of their strings, with free().
    // SAFETY: calloc has no preconditions.
    let answers = unsafe { libc::calloc(count, size_of::<pam_response>()) }.cast::<pam_response>();
    if answers.is_null() {
        return PAM_BUF_ERR;
    }
    for index in 0..count {
        // SAFETY: Linux-PAM passes an array of `count` messages.
        let message = unsafe { &**messages.add(index) };
        let answer: Option<&CStr> = match message.msg_style {
            PAM_PROMPT_ECHO_OFF => Some(attempt.password),
            PAM_PROMPT_ECHO_ON => Some(attempt.user),
            PAM_ERROR_MSG | PAM_TEXT_INFO if !message.msg.is_null() => {
                // SAFETY: a message PAM holds for the call.
                let said = unsafe { CStr::from_ptr(message.msg) };
                attempt.messages.push(said.to_string_lossy().into_owned());
                None
            }
            _ => None,
        };
        if let Some(answer) = answer {
            // SAFETY: `index` is within the `count` answers allocated.
            unsafe {
                (*answers.add(index)).resp = libc::strdup(answer.as_ptr().cast::<c_char>());
            }
        }
    }
    // SAFETY: PAM passes where the answers go.
    unsafe { *responses = answers };
    PAM_SUCCESS
}
