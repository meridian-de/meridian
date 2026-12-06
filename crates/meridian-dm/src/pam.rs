//! A PAM transaction: who logs in checked, their credentials and their
//! session, its questions going to a [`Conversation`].

#![expect(unsafe_code, reason = "PAM is a C library")]

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    panic::{self, AssertUnwindSafe},
    ptr,
};

use libpam_sys::{
    PAM_BUF_ERR, PAM_CHANGE_EXPIRED_AUTHTOK, PAM_CONV_ERR, PAM_DELETE_CRED, PAM_ERROR_MSG,
    PAM_ESTABLISH_CRED, PAM_NEW_AUTHTOK_REQD, PAM_PROMPT_ECHO_OFF, PAM_PROMPT_ECHO_ON, PAM_SUCCESS,
    PAM_TEXT_INFO, PAM_TTY, PAM_USER, pam_acct_mgmt, pam_authenticate, pam_chauthtok,
    pam_close_session, pam_conv, pam_end, pam_get_item, pam_getenvlist, pam_handle, pam_message,
    pam_open_session, pam_putenv, pam_response, pam_set_item, pam_setcred, pam_start, pam_strerror,
};

use zeroize::Zeroize;

use crate::greeter::Conversation;

/// Why PAM did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum PamError {
    #[error("no service {0:?}")]
    Service(String),
    #[error("no user {0:?}")]
    User(String),
    #[error("no terminal {0:?}")]
    Terminal(String),
    #[error("no environment variable {0}")]
    Variable(String),
    /// PAM's own description of what failed.
    #[error("{0}")]
    Failed(String),
    /// PAM returned an error code without a description string.
    #[error("PAM failed with {0}")]
    Unknown(c_int),
}

pub struct Pam {
    handle: *mut pam_handle,
    _conversation: Box<Box<dyn Conversation>>,
    last: c_int,
    established: bool,
    opened: bool,
}

impl Pam {
    /// Starts a transaction of `service` for `user`.
    ///
    /// # Errors
    /// When PAM cannot start one.
    pub fn start(
        service: &str,
        user: &str,
        conversation: Box<dyn Conversation>,
    ) -> Result<Self, PamError> {
        let service = CString::new(service).map_err(|_| PamError::Service(service.to_owned()))?;
        let user = CString::new(user).map_err(|_| PamError::User(user.to_owned()))?;
        let mut conversation = Box::new(conversation);
        let mut asking = asking(&mut conversation);
        let mut handle: *mut pam_handle = ptr::null_mut();
        // SAFETY: PAM copies the strings and the conversation; what the
        // conversation points at is kept with the handle.
        let result = unsafe {
            pam_start(
                service.as_ptr(),
                user.as_ptr(),
                &raw mut asking,
                &raw mut handle,
            )
        };
        let mut pam = Self {
            handle,
            _conversation: conversation,
            last: result,
            established: false,
            opened: false,
        };
        pam.check(result)?;
        Ok(pam)
    }

    /// Names the terminal the session is on, such as tty1.
    ///
    /// # Errors
    /// When PAM does not take it.
    pub fn set_tty(&mut self, tty: &str) -> Result<(), PamError> {
        let tty = CString::new(tty).map_err(|_| PamError::Terminal(tty.to_owned()))?;
        // SAFETY: PAM copies the item.
        let result = unsafe { pam_set_item(self.handle, PAM_TTY, tty.as_ptr().cast()) };
        self.check(result)
    }

    /// Sets `name` in the environment the modules see and the session gets.
    ///
    /// # Errors
    /// When PAM does not take it.
    pub fn set_env(&mut self, name: &str, value: &str) -> Result<(), PamError> {
        let pair = CString::new(format!("{name}={value}"))
            .map_err(|_| PamError::Variable(name.to_owned()))?;
        // SAFETY: PAM copies the pair.
        let result = unsafe { pam_putenv(self.handle, pair.as_ptr()) };
        self.check(result)
    }

    /// Checks that whoever answers the conversation is the user, and no
    /// more.
    ///
    /// # Errors
    /// Why they are not.
    pub fn verify(&mut self) -> Result<(), PamError> {
        // SAFETY: the handle is PAM's, started in `start`.
        let result = unsafe { pam_authenticate(self.handle, 0) };
        self.check(result)
    }

    /// Checks that whoever answers the conversation is the user, and that
    /// the account may log in now, a password that has expired changed
    /// first.
    ///
    /// # Errors
    /// Why they may not.
    pub fn authenticate(&mut self) -> Result<(), PamError> {
        // SAFETY: the handle is PAM's, started in `start`.
        let result = unsafe { pam_authenticate(self.handle, 0) };
        self.check(result)?;
        // SAFETY: as above.
        let result = unsafe { pam_acct_mgmt(self.handle, 0) };
        if result == PAM_NEW_AUTHTOK_REQD {
            // SAFETY: as above.
            let result = unsafe { pam_chauthtok(self.handle, PAM_CHANGE_EXPIRED_AUTHTOK) };
            return self.check(result);
        }
        self.check(result)
    }

    /// Who PAM says logs in, which a module may have changed.
    pub fn user(&self) -> Option<String> {
        let mut user: *const c_void = ptr::null();
        // SAFETY: the item is a string PAM keeps.
        let result = unsafe { pam_get_item(self.handle, PAM_USER, &raw mut user) };
        if result != PAM_SUCCESS || user.is_null() {
            return None;
        }
        // SAFETY: not null, and a string PAM keeps.
        let user = unsafe { CStr::from_ptr(user.cast::<c_char>()) };
        Some(user.to_string_lossy().into_owned())
    }

    /// Hands out the user's credentials and opens their session; both are
    /// taken back when this goes.
    ///
    /// # Errors
    /// When either fails.
    pub fn open_session(&mut self) -> Result<(), PamError> {
        // SAFETY: the handle is PAM's, started in `start`.
        let result = unsafe { pam_setcred(self.handle, PAM_ESTABLISH_CRED) };
        self.check(result)?;
        self.established = true;
        // SAFETY: as above.
        let result = unsafe { pam_open_session(self.handle, 0) };
        self.check(result)?;
        self.opened = true;
        Ok(())
    }

    /// The environment for the session, as the modules left it.
    pub fn environment(&self) -> Vec<(String, String)> {
        // SAFETY: the handle is PAM's, started in `start`.
        let list = unsafe { pam_getenvlist(self.handle) };
        if list.is_null() {
            return Vec::new();
        }
        let mut pairs = Vec::new();
        for index in 0.. {
            // SAFETY: the list ends with null, and each string and the list
            // are the caller's to free.
            let entry = unsafe { *list.add(index) };
            if entry.is_null() {
                break;
            }
            // SAFETY: not null, and nul-terminated.
            let pair = unsafe { CStr::from_ptr(entry) }.to_string_lossy();
            if let Some((name, value)) = pair.split_once('=') {
                pairs.push((name.to_owned(), value.to_owned()));
            }
            // SAFETY: as above.
            unsafe { libc::free(entry.cast()) };
        }
        // SAFETY: as above.
        unsafe { libc::free(list.cast()) };
        pairs
    }

    fn check(&mut self, result: c_int) -> Result<(), PamError> {
        self.last = result;
        if result == PAM_SUCCESS {
            return Ok(());
        }
        // SAFETY: PAM describes any code it returned, in a string it keeps.
        let description = unsafe { pam_strerror(self.handle, result) };
        if description.is_null() {
            return Err(PamError::Unknown(result));
        }
        // SAFETY: not null, and a string PAM keeps.
        Err(PamError::Failed(
            unsafe { CStr::from_ptr(description) }
                .to_string_lossy()
                .into_owned(),
        ))
    }
}

impl Drop for Pam {
    fn drop(&mut self) {
        if self.handle.is_null() {
            return;
        }
        // SAFETY: the handle is PAM's, ended once, here.
        unsafe {
            if self.opened {
                pam_close_session(self.handle, 0);
            }
            if self.established {
                pam_setcred(self.handle, PAM_DELETE_CRED);
            }
            pam_end(self.handle, self.last);
        }
    }
}

/// A conversation for `pam_start` that puts PAM's questions to
/// `conversation`, which stays where it is until the transaction ends.
pub fn asking(conversation: &mut Box<dyn Conversation + '_>) -> pam_conv {
    pam_conv {
        conv: converse,
        appdata_ptr: (&raw mut *conversation).cast(),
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
    if count == 0 || messages.is_null() || responses.is_null() || data.is_null() {
        return PAM_CONV_ERR;
    }
    let answered = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: as PAM passes them, none null.
        unsafe { answer(count, messages, data) }
    }));
    match answered {
        Ok(Ok(answers)) => {
            // SAFETY: PAM passes where the answers go, not null.
            unsafe { *responses = answers };
            PAM_SUCCESS
        }
        Ok(Err(code)) => code,
        Err(_) => PAM_CONV_ERR,
    }
}

/// The answers to `count` messages, made with PAM's allocator, or the
/// code to give PAM when there are none.
///
/// # Safety
/// `messages` holds `count` pointers, each null or to a message PAM holds
/// for the call, and `data` points at a `Box<dyn Conversation>` no one
/// else touches while PAM runs.
unsafe fn answer(
    count: usize,
    messages: *const *const pam_message,
    data: *mut c_void,
) -> Result<*mut pam_response, c_int> {
    // SAFETY: as the caller says.
    let conversation = unsafe { &mut **data.cast::<Box<dyn Conversation>>() };
    let mut answers = Answers::new(count).ok_or(PAM_BUF_ERR)?;
    for index in 0..count {
        // SAFETY: Linux-PAM passes an array of `count` message pointers.
        let message = unsafe { (*messages.add(index)).as_ref() }.ok_or(PAM_CONV_ERR)?;
        let text = if message.msg.is_null() {
            String::new()
        } else {
            // SAFETY: a message PAM holds for the call.
            unsafe { CStr::from_ptr(message.msg) }
                .to_string_lossy()
                .into_owned()
        };
        let secret = match message.msg_style {
            PAM_PROMPT_ECHO_OFF => true,
            PAM_PROMPT_ECHO_ON => false,
            PAM_ERROR_MSG | PAM_TEXT_INFO => {
                conversation.tell(&text, message.msg_style == PAM_ERROR_MSG);
                continue;
            }
            _ => continue,
        };
        let answer = conversation
            .ask(&text, secret)
            .filter(|answer| !answer.as_bytes().contains(&0))
            .ok_or(PAM_CONV_ERR)?;
        // Room for the nul up front: growing would leave a copy behind.
        let mut bytes = zeroize::Zeroizing::new(Vec::with_capacity(answer.len() + 1));
        bytes.extend_from_slice(answer.as_bytes());
        bytes.push(0);
        // SAFETY: the answer is nul-terminated.
        let copy = unsafe { libc::strdup(bytes.as_ptr().cast::<c_char>()) };
        if copy.is_null() {
            return Err(PAM_BUF_ERR);
        }
        answers.set(index, copy);
    }
    Ok(answers.handed_over())
}

struct Answers {
    answers: *mut pam_response,
    count: usize,
}

impl Answers {
    fn new(count: usize) -> Option<Self> {
        // SAFETY: calloc has no preconditions.
        let answers = unsafe { libc::calloc(count, size_of::<pam_response>()) };
        (!answers.is_null()).then(|| Self {
            answers: answers.cast(),
            count,
        })
    }

    fn set(&mut self, index: usize, answer: *mut c_char) {
        assert!(index < self.count, "answer {index} of {}", self.count);
        // SAFETY: within the `count` answers allocated.
        unsafe { (*self.answers.add(index)).resp = answer };
    }

    fn handed_over(self) -> *mut pam_response {
        let answers = self.answers;
        std::mem::forget(self);
        answers
    }
}

impl Drop for Answers {
    fn drop(&mut self) {
        for index in 0..self.count {
            // SAFETY: within the `count` answers.
            let answer = unsafe { (*self.answers.add(index)).resp };
            if !answer.is_null() {
                // SAFETY: a string from strdup, wiped up to its nul.
                unsafe {
                    std::slice::from_raw_parts_mut(answer.cast::<u8>(), libc::strlen(answer))
                        .zeroize();
                    libc::free(answer.cast());
                }
            }
        }
        // SAFETY: from calloc.
        unsafe { libc::free(self.answers.cast()) };
    }
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroizing;

    use super::*;

    #[derive(Default)]
    struct Answering {
        prompts: usize,
        gives_up: Option<usize>,
        panics: Option<usize>,
    }

    impl Conversation for Answering {
        fn ask(&mut self, _text: &str, secret: bool) -> Option<Zeroizing<String>> {
            let prompt = self.prompts;
            self.prompts += 1;
            assert!(self.panics != Some(prompt), "prompt {prompt}");
            (self.gives_up != Some(prompt))
                .then(|| Zeroizing::new(if secret { "secret" } else { "ada" }.to_owned()))
        }

        fn tell(&mut self, _text: &str, _error: bool) {}
    }

    fn message(style: c_int, text: &CStr) -> pam_message {
        pam_message {
            msg_style: style,
            msg: text.as_ptr(),
        }
    }

    fn conversed(
        messages: &[*const pam_message],
        answering: Answering,
    ) -> (c_int, Vec<Option<String>>) {
        let mut conversation: Box<dyn Conversation> = Box::new(answering);
        let mut responses: *mut pam_response = ptr::null_mut();
        let count = c_int::try_from(messages.len()).expect("a few messages");
        // SAFETY: as PAM would pass them.
        let code = unsafe {
            converse(
                count,
                messages.as_ptr(),
                &raw mut responses,
                (&raw mut conversation).cast(),
            )
        };
        let mut answers = Vec::new();
        if !responses.is_null() {
            for index in 0..messages.len() {
                // SAFETY: one answer for each message, strings from strdup.
                unsafe {
                    let answer = (*responses.add(index)).resp;
                    answers.push(
                        (!answer.is_null())
                            .then(|| CStr::from_ptr(answer).to_string_lossy().into_owned()),
                    );
                    libc::free(answer.cast());
                }
            }
            // SAFETY: from calloc.
            unsafe { libc::free(responses.cast()) };
        }
        (code, answers)
    }

    #[test]
    fn each_prompt_is_answered_and_the_rest_told() {
        let (password, info, login) = (c"Password: ", c"Hello", c"Login: ");
        let messages = [
            message(PAM_PROMPT_ECHO_OFF, password),
            message(PAM_TEXT_INFO, info),
            message(PAM_PROMPT_ECHO_ON, login),
        ];
        let pointers: Vec<_> = messages.iter().map(ptr::from_ref).collect();
        let (code, answers) = conversed(&pointers, Answering::default());
        assert_eq!(code, PAM_SUCCESS);
        assert_eq!(
            answers,
            [Some("secret".to_owned()), None, Some("ada".to_owned())]
        );
    }

    #[test]
    fn missing_messages_or_a_conversation_given_up_answer_nothing() {
        let password = message(PAM_PROMPT_ECHO_OFF, c"Password: ");
        let pointers = [ptr::from_ref(&password), ptr::null()];
        let (code, answers) = conversed(&pointers, Answering::default());
        assert_eq!((code, answers.len()), (PAM_CONV_ERR, 0));
        let pointers = [ptr::from_ref(&password), ptr::from_ref(&password)];
        let given_up = Answering {
            gives_up: Some(1),
            ..Answering::default()
        };
        let (code, answers) = conversed(&pointers, given_up);
        assert_eq!((code, answers.len()), (PAM_CONV_ERR, 0));
        let mut conversation: Box<dyn Conversation> = Box::new(Answering::default());
        let mut responses: *mut pam_response = ptr::null_mut();
        let data = (&raw mut conversation).cast();
        // SAFETY: null where PAM passes arrays, which is refused.
        unsafe {
            assert_eq!(
                converse(1, ptr::null(), &raw mut responses, data),
                PAM_CONV_ERR
            );
            assert_eq!(
                converse(1, pointers.as_ptr(), ptr::null_mut(), data),
                PAM_CONV_ERR
            );
        }
        assert!(responses.is_null());
    }

    #[test]
    fn a_conversation_that_panics_answers_a_conversation_error() {
        let password = message(PAM_PROMPT_ECHO_OFF, c"Password: ");
        let pointers = [ptr::from_ref(&password), ptr::from_ref(&password)];
        let panicking = Answering {
            panics: Some(1),
            ..Answering::default()
        };
        let (code, answers) = conversed(&pointers, panicking);
        assert_eq!((code, answers.len()), (PAM_CONV_ERR, 0));
    }
}
