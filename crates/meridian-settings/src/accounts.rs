//! Accounts as the account service keeps them, on the system bus, so that
//! those made elsewhere show too: each one's name, picture and type, and
//! changes to them. What takes an administrator is authorized through
//! polkit, which asks through Meridian's agent while the call waits.

use std::{
    ffi::{c_char, c_int, c_ulong, c_void},
    path::{Path, PathBuf},
};

use gio::prelude::*;
use glib::variant::ObjectPath;
use zeroize::Zeroizing;

use crate::{
    bus::{self, get},
    wallpapers::PictureError,
};

pub const SERVICE: &str = "org.freedesktop.Accounts";
const PATH: &str = "/org/freedesktop/Accounts";
const ACCOUNTS: &str = "org.freedesktop.Accounts";
const USER: &str = "org.freedesktop.Accounts.User";
const ADMINISTRATOR: i32 = 1;
const PICTURE: u32 = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub path: String,
    pub uid: u64,
    pub login: String,
    /// The full name, or the login without one.
    pub name: String,
    pub picture: Option<PathBuf>,
    pub administrator: bool,
}

/// The accounts people use, the one in use first, or none while the
/// service is not there.
pub async fn read(connection: &gio::DBusConnection, own: &str) -> Vec<Account> {
    let own_path = ask(
        connection,
        PATH,
        ACCOUNTS,
        "FindUserByName",
        Some((own,).to_variant()),
    )
    .await
    .ok()
    .flatten()
    .and_then(|reply| reply.get::<(ObjectPath,)>())
    .map(|(path,)| path.to_string());
    let listed = ask(connection, PATH, ACCOUNTS, "ListCachedUsers", None)
        .await
        .ok()
        .flatten()
        .and_then(|reply| reply.get::<(Vec<ObjectPath>,)>())
        .map(|(paths,)| paths.iter().map(ToString::to_string).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut accounts = Vec::new();
    for path in own_path.iter().chain(
        listed
            .iter()
            .filter(|path| Some(*path) != own_path.as_ref()),
    ) {
        let properties = bus::properties(connection, SERVICE, path, USER).await;
        let Some(login) = get::<String>(&properties, "UserName") else {
            continue;
        };
        if get::<bool>(&properties, "SystemAccount").unwrap_or(false) {
            continue;
        }
        let name = get::<String>(&properties, "RealName")
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| login.clone());
        accounts.push(Account {
            path: path.clone(),
            uid: get::<u64>(&properties, "Uid").unwrap_or_default(),
            login,
            name,
            picture: get::<String>(&properties, "IconFile")
                .map(PathBuf::from)
                .filter(|path| path.is_file()),
            administrator: get::<i32>(&properties, "AccountType") == Some(ADMINISTRATOR),
        });
    }
    accounts
}

/// Why the account service did not do what was asked.
#[derive(Debug, Clone, thiserror::Error)]
pub enum AccountError {
    /// The service's own words, put for a person.
    #[error("{0}")]
    Refused(String),
    #[error("the account service made no account")]
    NotMade,
    #[error("the password cannot be hashed")]
    Unhashed,
    #[error("no account can have the user id {0}")]
    Uid(u64),
}

async fn ask(
    connection: &gio::DBusConnection,
    path: &str,
    interface: &str,
    method: &str,
    parameters: Option<glib::Variant>,
) -> Result<Option<glib::Variant>, AccountError> {
    connection
        .call_future(
            Some(SERVICE),
            path,
            interface,
            method,
            parameters.as_ref(),
            None,
            gio::DBusCallFlags::ALLOW_INTERACTIVE_AUTHORIZATION,
            i32::MAX,
        )
        .await
        .map(Some)
        .map_err(|mut error| {
            gio::DBusError::strip_remote_error(&mut error);
            AccountError::Refused(error.message().to_owned())
        })
}

pub async fn rename(
    connection: &gio::DBusConnection,
    path: &str,
    name: &str,
) -> Result<(), AccountError> {
    ask(
        connection,
        path,
        USER,
        "SetRealName",
        Some((name,).to_variant()),
    )
    .await
    .map(drop)
}

/// Gives the account the picture in `file`, or none.
pub async fn set_picture(
    connection: &gio::DBusConnection,
    path: &str,
    file: Option<&Path>,
) -> Result<(), AccountError> {
    let file = file
        .map(|file| file.to_string_lossy().into_owned())
        .unwrap_or_default();
    ask(
        connection,
        path,
        USER,
        "SetIconFile",
        Some((file,).to_variant()),
    )
    .await
    .map(drop)
}

pub async fn make_administrator(
    connection: &gio::DBusConnection,
    path: &str,
    administrator: bool,
) -> Result<(), AccountError> {
    let kind = if administrator { ADMINISTRATOR } else { 0 };
    ask(
        connection,
        path,
        USER,
        "SetAccountType",
        Some((kind,).to_variant()),
    )
    .await
    .map(drop)
}

/// Makes an account and gives it `password`.
pub async fn add(
    connection: &gio::DBusConnection,
    login: &str,
    name: &str,
    administrator: bool,
    password: Zeroizing<String>,
) -> Result<(), AccountError> {
    let kind = if administrator { ADMINISTRATOR } else { 0 };
    let made = ask(
        connection,
        PATH,
        ACCOUNTS,
        "CreateUser",
        Some((login, name, kind).to_variant()),
    )
    .await?
    .and_then(|reply| reply.get::<(ObjectPath,)>())
    .map(|(path,)| path.to_string())
    .ok_or(AccountError::NotMade)?;
    let crypted = gio::spawn_blocking(move || crypted(&password))
        .await
        .ok()
        .flatten()
        .ok_or(AccountError::Unhashed)?;
    ask(
        connection,
        &made,
        USER,
        "SetPassword",
        Some((crypted.as_str(), "").to_variant()),
    )
    .await
    .map(drop)
}

/// Removes an account, its files too or not.
pub async fn remove(
    connection: &gio::DBusConnection,
    uid: u64,
    files_too: bool,
) -> Result<(), AccountError> {
    let uid = i64::try_from(uid).map_err(|_| AccountError::Uid(uid))?;
    ask(
        connection,
        PATH,
        ACCOUNTS,
        "DeleteUser",
        Some((uid, files_too).to_variant()),
    )
    .await
    .map(drop)
}

/// Whether `login` is a name an account can be made with: what the
/// system's tools take, lower case.
pub fn valid_login(login: &str) -> bool {
    let mut bytes = login.bytes();
    login.len() <= 32
        && bytes
            .next()
            .is_some_and(|first| first.is_ascii_lowercase() || first == b'_')
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

/// A login made from a full name: its first word, lower case, kept to the
/// letters and digits a login takes.
pub fn login_for(name: &str) -> String {
    let word = name
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase();
    let login: String = word
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        .take(32)
        .collect();
    if login.starts_with(|c: char| c.is_ascii_digit()) {
        format!("_{login}")
    } else {
        login
    }
}

/// The picture in `chosen`, its middle cut square and made small enough
/// to keep, written to a file of its own for the account service to take.
pub async fn shaped_picture(chosen: PathBuf) -> Result<PathBuf, PictureError> {
    let mut loader = glycin::Loader::new(gio::File::for_path(&chosen));
    loader.accepted_memory_formats(glycin::MemoryFormatSelection::R8g8b8a8);
    let frame = loader
        .load()
        .await
        .map_err(Box::new)?
        .next_frame()
        .await
        .map_err(Box::new)?;
    let (width, height, stride) = (frame.width(), frame.height(), frame.stride() as usize);
    let pixels = frame.buf_slice().to_vec();
    gio::spawn_blocking(move || {
        let side = width.min(height);
        let (left, top) = ((width - side) / 2, (height - side) / 2);
        let start = top as usize * stride + left as usize * 4;
        let (shown, _, square) =
            crate::wallpapers::shrunk(side, side, stride, &pixels[start..], PICTURE);
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, shown, shown);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header()?.write_image_data(&square)?;
        }
        let file = glib::user_runtime_dir().join(format!(
            "meridian-settings-picture-{}.png",
            glib::monotonic_time()
        ));
        std::fs::write(&file, &png)?;
        Ok(file)
    })
    .await
    .map_err(|_| PictureError::NotMade)?
}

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

const CRYPT_DATA: usize = 32768;
const SETTING: usize = 256;

fn crypted(password: &str) -> Option<String> {
    if password.contains('\0') {
        return None;
    }
    let mut phrase = Zeroizing::new(password.as_bytes().to_vec());
    phrase.push(0);
    let (setting_size, data_size) = (
        c_int::try_from(SETTING).ok()?,
        c_int::try_from(CRYPT_DATA).ok()?,
    );
    let mut setting = [0u8; SETTING];
    let mut data = Zeroizing::new(vec![0u8; CRYPT_DATA]);
    // SAFETY: the buffers are as large as said; libcrypt takes its random
    // bytes from the system when given none, picks its default method for a
    // null prefix, and writes the hash into `data`, which it returns a
    // pointer into or null on failure.
    #[expect(unsafe_code, reason = "libcrypt hashes passwords the system's way")]
    let hashed = unsafe {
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
        std::ffi::CStr::from_ptr(hashed).to_str().ok()?.to_owned()
    };
    // A failed hash starts with '*'.
    hashed.starts_with('$').then_some(hashed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_hashed_with_a_salt_of_its_own() {
        let first = crypted("kept secret").expect("a hash");
        let second = crypted("kept secret").expect("a hash");
        assert!(first.starts_with('$'), "{first}");
        assert_ne!(first, second, "the same salt twice");
        assert!(!first.contains("kept secret"));
    }

    #[test]
    fn a_login_is_made_from_the_first_word_of_a_name() {
        assert_eq!(login_for("Ada Lovelace"), "ada");
        assert_eq!(login_for("Zoë"), "zo");
        assert_eq!(login_for("2pac"), "_2pac");
        assert!(valid_login("ada"));
        assert!(valid_login("_2pac"));
        assert!(!valid_login("Ada"));
        assert!(!valid_login("-ada"));
        assert!(!valid_login(""));
    }
}
