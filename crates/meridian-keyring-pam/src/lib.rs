//! `pam_meridian_keyring`: the login password handed to the user's keyring,
//! which it unlocks, or makes at the first login. It never fails a login:
//! whatever goes wrong, the stack goes on as if it were not there.
//!
//! In auth it keeps the password typed; at session open, which follows only
//! a login that succeeded, it hands it over, or the old and the new one of
//! a change made in password. With the `unlock` argument, as the lock
//! screen has it, the password goes over when credentials are set, after
//! auth succeeded.

mod handover;
mod pam;
