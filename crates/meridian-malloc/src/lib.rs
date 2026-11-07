//! glibc gives each thread that allocates an arena of its own, and with
//! malloc's huge pages on, as Fedora's glibc for aarch64 has them, each
//! arena takes a whole 2 MiB page however little it holds. Meridian's parts
//! run many mostly idle threads, `GLib`'s and Mesa's besides their own
//! workers: on the tablet the compositor held 65 MB where 19 MB were in use.
//! musl's malloc keeps no arena per thread, and there this does nothing.

#![cfg_attr(
    target_env = "gnu",
    expect(unsafe_code, reason = "mallopt is only reached through libc")
)]

/// The arenas allowed: the main thread's, and one the others share. Two
/// cost nothing measurable in frame times, the busiest case being the app
/// grid's icons worked out on eight threads.
#[cfg(target_env = "gnu")]
const ARENAS: libc::c_int = 2;

/// Lets the process's threads share two arenas. Called first in `main`,
/// before any thread starts; what the process starts is not touched.
pub fn share_arenas() {
    // SAFETY: mallopt only sets malloc's parameters, and nothing else
    // allocates yet.
    #[cfg(target_env = "gnu")]
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, ARENAS);
    }
}
