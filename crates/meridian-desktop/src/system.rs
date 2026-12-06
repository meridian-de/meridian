//! Current account names, host name, local network addresses and `os-release` fields.

use std::{
    ffi::{CStr, OsString},
    fs, io,
    net::Ipv4Addr,
    os::{
        fd::{FromRawFd, OwnedFd},
        unix::{fs::PermissionsExt, net::UnixListener},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// A user account entry from the system password database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub login: String,
    pub gecos: String,
}

impl Account {
    /// The full-name portion of the GECOS field, or empty when unset.
    #[must_use]
    pub fn full_name(&self) -> String {
        gecos_name(&self.gecos, &self.login)
    }
}

/// The current user's login name, from the password database, else `USER`,
/// else `"somebody"`.
pub fn user_name() -> String {
    account_of(rustix::process::getuid().as_raw())
        .map(|entry| entry.login)
        .filter(|name| !name.is_empty())
        .or_else(|| std::env::var("USER").ok().filter(|name| !name.is_empty()))
        .unwrap_or_else(|| "somebody".to_owned())
}

/// The current user's display name from the password database's GECOS field,
/// else their login name, else `"Unknown"`.
pub fn real_name() -> String {
    match account_of(rustix::process::getuid().as_raw()) {
        Some(entry) => {
            let full = entry.full_name();
            if !full.is_empty() {
                full
            } else if !entry.login.is_empty() {
                entry.login
            } else {
                "Unknown".to_owned()
            }
        }
        None => "Unknown".to_owned(),
    }
}

/// The machine's network host name, or `"localhost"` when unset.
pub fn host_name() -> String {
    let name = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned();
    if name.is_empty() {
        "localhost".to_owned()
    } else {
        name
    }
}

/// Returns the Unix listener passed via systemd socket activation (`LISTEN_PID`
/// and `LISTEN_FDS`), if present for this process.
#[must_use]
#[expect(
    unsafe_code,
    reason = "systemd socket activation hands over listening descriptor 3"
)]
pub fn activated_unix_listener() -> Option<UnixListener> {
    let pid: u32 = std::env::var("LISTEN_PID").ok()?.parse().ok()?;
    let count: u32 = std::env::var("LISTEN_FDS").ok()?.parse().ok()?;
    if pid != std::process::id() || count < 1 {
        return None;
    }
    // SAFETY: systemd passes LISTEN_FDS starting at fd 3 when LISTEN_PID matches.
    let fd = unsafe { OwnedFd::from_raw_fd(3) };
    Some(UnixListener::from(fd))
}

/// Returns the systemd socket-activated Unix listener when present, or binds
/// `path` (creating parent folders and applying `mode`). The returned boolean
/// is `true` when socket-activated.
///
/// # Errors
/// Returns an error if creating parent folders, binding `path`, or setting its
/// permissions fails.
pub fn listen_unix(path: &Path, mode: u32) -> io::Result<(UnixListener, bool)> {
    if let Some(listener) = activated_unix_listener() {
        return Ok((listener, true));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let _ = fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok((listener, false))
}

/// The value of `key` in `/etc/os-release` or `/usr/lib/os-release`.
pub fn os_info(key: &str) -> Option<String> {
    let text = fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .ok()?;
    parse_os_release(&text, key)
}

/// Looks up `uid` in the system password database (including NSS sources).
#[must_use]
#[expect(
    unsafe_code,
    reason = "reads a user's passwd entry via libc::getpwuid_r"
)]
pub fn account_of(uid: u32) -> Option<Account> {
    let mut size = 16_384;
    loop {
        let mut buffer = vec![0u8; size];
        // SAFETY: libc::passwd is a plain C struct; zeroing initializes all fields
        // before getpwuid_r populates them.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found = std::ptr::null_mut();
        // SAFETY: every pointer is valid for the call and `buffer.len()` matches `buffer`.
        let status = unsafe {
            libc::getpwuid_r(
                uid,
                &raw mut entry,
                buffer.as_mut_ptr().cast::<libc::c_char>(),
                buffer.len(),
                &raw mut found,
            )
        };
        if status == libc::ERANGE && size < 1024 * 1024 {
            size *= 2;
            continue;
        }
        if status != 0 || found.is_null() {
            return None;
        }
        let login = if entry.pw_name.is_null() {
            String::new()
        } else {
            // SAFETY: getpwuid_r succeeded and returned a non-null `found`, so `pw_name`
            // points to a NUL-terminated string inside `buffer`.
            unsafe { CStr::from_ptr(entry.pw_name) }
                .to_string_lossy()
                .into_owned()
        };
        let gecos = if entry.pw_gecos.is_null() {
            String::new()
        } else {
            // SAFETY: getpwuid_r succeeded and returned a non-null `found`, so `pw_gecos`
            // points to a NUL-terminated string inside `buffer`.
            unsafe { CStr::from_ptr(entry.pw_gecos) }
                .to_string_lossy()
                .into_owned()
        };
        return Some(Account { login, gecos });
    }
}

/// Active, non-loopback, non-point-to-point, non-link-local IPv4 addresses on
/// this host, each paired with its interface name.
///
/// # Errors
/// When `getifaddrs` fails.
#[expect(
    unsafe_code,
    reason = "enumerates interface IPv4 addresses via libc::getifaddrs"
)]
pub fn local_ipv4_addresses() -> io::Result<Vec<(String, Ipv4Addr)>> {
    struct IfAddrs(*mut libc::ifaddrs);
    impl Drop for IfAddrs {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was returned by `libc::getifaddrs` and has not been freed.
                unsafe { libc::freeifaddrs(self.0) };
            }
        }
    }

    let mut head = std::ptr::null_mut();
    // SAFETY: `head` is a valid out-pointer for `getifaddrs`.
    if unsafe { libc::getifaddrs(&raw mut head) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let _guard = IfAddrs(head);

    let want = (libc::IFF_UP | libc::IFF_RUNNING) as u32;
    let skip = (libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT) as u32;
    let mut addresses = Vec::new();
    let mut cursor = head;
    while !cursor.is_null() {
        // SAFETY: `cursor` walks the valid linked list owned by `_guard`.
        let entry = unsafe { &*cursor };
        cursor = entry.ifa_next;
        if (entry.ifa_flags & want) != want || (entry.ifa_flags & skip) != 0 {
            continue;
        }
        if entry.ifa_name.is_null() || entry.ifa_addr.is_null() {
            continue;
        }
        // SAFETY: `ifa_addr` is non-null and points to a valid `sockaddr` header.
        let family = unsafe { (*entry.ifa_addr).sa_family };
        if i32::from(family) != libc::AF_INET {
            continue;
        }
        // SAFETY: `sa_family == AF_INET`, so `ifa_addr` points to a `sockaddr_in`.
        let addr_in =
            unsafe { std::ptr::read_unaligned(entry.ifa_addr.cast::<libc::sockaddr_in>()) };
        let ip = Ipv4Addr::from(u32::from_be(addr_in.sin_addr.s_addr));
        if ip.is_link_local() {
            continue;
        }
        // SAFETY: `ifa_name` is non-null and NUL-terminated.
        let name = unsafe { CStr::from_ptr(entry.ifa_name) }
            .to_string_lossy()
            .into_owned();
        addresses.push((name, ip));
    }
    Ok(addresses)
}

fn gecos_name(gecos: &str, login: &str) -> String {
    let raw = gecos.split(',').next().unwrap_or("").trim();
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let mut expanded_login = String::with_capacity(login.len());
    let mut chars = login.chars();
    if let Some(first) = chars.next() {
        for upper in first.to_uppercase() {
            expanded_login.push(upper);
        }
        expanded_login.push_str(chars.as_str());
    }
    raw.replace('&', &expanded_login)
}

fn parse_os_release(text: &str, key: &str) -> Option<String> {
    let mut found = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((name, value)) = trimmed.split_once('=') else {
            continue;
        };
        if name.trim() == key {
            found = Some(unquote_os_release(value.trim()));
        }
    }
    found
}

fn unquote_os_release(value: &str) -> String {
    if let Some(inner) = value
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return inner.to_owned();
    }
    let inner = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(value);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(escaped) = chars.next()
        {
            out.push(escaped);
        } else {
            out.push(ch);
        }
    }
    out
}

/// Escapes `name` for use inside a systemd unit name, encoding characters
/// outside `[A-Za-z0-9:_.]` as `\xNN`.
#[must_use]
pub fn unit_escape(name: &str) -> String {
    name.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b':' | b'_' | b'.' => {
                char::from(byte).to_string()
            }
            _ => format!("\\x{byte:02x}"),
        })
        .collect()
}

/// Locates `name` beside the running executable first (development and tests),
/// then under `fallback_dir`.
#[must_use]
pub fn find_binary(name: &str, fallback_dir: &str) -> Option<PathBuf> {
    let sibling = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(name)))
        .filter(|path| path.is_file());
    if sibling.is_some() {
        return sibling;
    }
    let installed = std::path::Path::new(fallback_dir).join(name);
    installed.is_file().then_some(installed)
}

/// Returns the resolved path to `systemd-run` when the current user's systemd
/// manager is listening at `$XDG_RUNTIME_DIR/systemd/private`.
#[must_use]
pub fn systemd_run() -> Option<PathBuf> {
    let manager = meridian_dirs::runtime_dir()?.join("systemd/private");
    if !manager.exists() {
        return None;
    }
    crate::entry::find_program("systemd-run")
}

/// Builds a `systemd-run --user --scope` prefix placing the launched program
/// into `slice` under a unique scope before `exec`, returning
/// `(systemd_run_path, prefix_args)`.
#[must_use]
pub fn scope_prefix(
    unit_prefix: &str,
    slice: &str,
    description: Option<&str>,
) -> Option<(PathBuf, Vec<OsString>)> {
    let run = systemd_run()?;
    let unit = next_scope_unit(unit_prefix);
    let args = scope_args(&unit, slice, description);
    Some((run, args))
}

fn next_scope_unit(unit_prefix: &str) -> String {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let seq = MADE.fetch_add(1, Ordering::Relaxed) + 1;
    format!("{unit_prefix}-{}-{seq}.scope", std::process::id())
}

fn scope_args(unit: &str, slice: &str, description: Option<&str>) -> Vec<OsString> {
    let mut args: Vec<OsString> = vec![
        "--user".into(),
        "--scope".into(),
        "--quiet".into(),
        "--collect".into(),
        format!("--unit={unit}").into(),
        format!("--slice={slice}").into(),
    ];
    if let Some(description) = description {
        args.push(format!("--description={description}").into());
    }
    args.push("--".into());
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gecos_expands_ampersand_and_stops_at_comma() {
        assert_eq!(gecos_name("Ada Lovelace,Room 1,,", "ada"), "Ada Lovelace");
        assert_eq!(gecos_name("& Lovelace,123", "ada"), "Ada Lovelace");
        assert_eq!(gecos_name(",,,", "ada"), "");
    }

    #[test]
    fn os_release_parses_quoted_and_escaped_values() {
        let sample = "\
# comment
NAME=\"Example Linux\"
PRETTY_NAME=\"Example \\\"Test\\\" 42\"
LOGO=example-logo
SINGLE='kept\\literal'
NAME=\"Overridden\"
";
        assert_eq!(
            parse_os_release(sample, "PRETTY_NAME").as_deref(),
            Some("Example \"Test\" 42")
        );
        assert_eq!(
            parse_os_release(sample, "LOGO").as_deref(),
            Some("example-logo")
        );
        assert_eq!(
            parse_os_release(sample, "SINGLE").as_deref(),
            Some("kept\\literal")
        );
        assert_eq!(
            parse_os_release(sample, "NAME").as_deref(),
            Some("Overridden")
        );
        assert_eq!(parse_os_release(sample, "MISSING"), None);
    }

    #[test]
    fn host_and_user_names_are_non_empty() {
        assert!(!host_name().is_empty());
        assert!(!user_name().is_empty());
        assert!(!real_name().is_empty());
        let uid = rustix::process::getuid().as_raw();
        let account = account_of(uid).expect("current uid exists in passwd");
        assert!(!account.login.is_empty());
    }

    #[test]
    fn local_ipv4_addresses_filters_loopback_and_link_local() {
        let addresses = local_ipv4_addresses().expect("getifaddrs succeeds");
        for (name, ip) in addresses {
            assert!(!name.is_empty());
            assert!(!ip.is_loopback());
            assert!(!ip.is_link_local());
        }
    }

    #[test]
    fn unit_escape_encodes_disallowed_bytes() {
        assert_eq!(unit_escape("org.example.App-1"), "org.example.App\\x2d1");
        assert_eq!(unit_escape("plain_name:2"), "plain_name:2");
    }

    #[test]
    fn scope_args_and_unit_names_are_unique_and_well_formed() {
        let first = next_scope_unit("app-meridian-demo");
        let second = next_scope_unit("app-meridian-demo");
        assert_ne!(first, second);
        assert!(first.starts_with("app-meridian-demo-"));
        assert!(first.strip_suffix(".scope").is_some());
        let args = scope_args(&first, "app.slice", Some("Demo"));
        assert_eq!(
            args,
            vec![
                OsString::from("--user"),
                OsString::from("--scope"),
                OsString::from("--quiet"),
                OsString::from("--collect"),
                OsString::from(format!("--unit={first}")),
                OsString::from("--slice=app.slice"),
                OsString::from("--description=Demo"),
                OsString::from("--"),
            ]
        );
    }

    #[test]
    fn find_binary_falls_back_to_installed_directory() {
        let dir = tempfile::tempdir().unwrap();
        let helper = dir.path().join("meridian-helper-probe");
        std::fs::write(&helper, b"").unwrap();
        assert_eq!(
            find_binary("meridian-helper-probe", dir.path().to_str().unwrap()),
            Some(helper)
        );
        assert_eq!(
            find_binary("meridian-missing-probe", dir.path().to_str().unwrap()),
            None
        );
    }
}
