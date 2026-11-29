//! Current account names, host name and `os-release` fields.

use std::{ffi::CStr, fs};

/// The current user's login name, from the password database, else `USER`,
/// else `"somebody"`.
pub fn user_name() -> String {
    passwd()
        .map(|entry| entry.login)
        .filter(|name| !name.is_empty())
        .or_else(|| std::env::var("USER").ok().filter(|name| !name.is_empty()))
        .unwrap_or_else(|| "somebody".to_owned())
}

/// The current user's display name from the password database's GECOS field,
/// else their login name, else `"Unknown"`.
pub fn real_name() -> String {
    match passwd() {
        Some(entry) => {
            let full = gecos_name(&entry.gecos, &entry.login);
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

/// The value of `key` in `/etc/os-release` or `/usr/lib/os-release`.
pub fn os_info(key: &str) -> Option<String> {
    let text = fs::read_to_string("/etc/os-release")
        .or_else(|_| fs::read_to_string("/usr/lib/os-release"))
        .ok()?;
    parse_os_release(&text, key)
}

struct Passwd {
    login: String,
    gecos: String,
}

#[expect(
    unsafe_code,
    reason = "reads the current user's passwd entry via getpwuid_r"
)]
fn passwd() -> Option<Passwd> {
    let uid = rustix::process::getuid().as_raw();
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
        return Some(Passwd { login, gecos });
    }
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
    }
}
