//! Accounts as the account service keeps them, on the system bus, so that
//! those made elsewhere show too: each one's name, picture and type, and
//! changes to them. What takes an administrator is authorized through
//! polkit, which asks through Meridian's agent while the call waits.

use std::path::{Path, PathBuf};

use serde::{Serialize, de::DeserializeOwned};
use zbus::{
    Connection,
    zvariant::{DynamicType, OwnedObjectPath, Type},
};
use zeroize::Zeroizing;

use crate::{
    bus::{self, get},
    wallpapers::PictureError,
};

mod crypt;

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
pub async fn read(connection: &Connection, own: &str) -> Vec<Account> {
    let own_path = ask::<(OwnedObjectPath,)>(connection, PATH, ACCOUNTS, "FindUserByName", &(own,))
        .await
        .ok()
        .map(|(path,)| path.to_string());
    let listed = ask::<(Vec<OwnedObjectPath>,)>(connection, PATH, ACCOUNTS, "ListCachedUsers", &())
        .await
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
    #[error("could not hash the password")]
    Unhashed,
    #[error("user ID {0} cannot be used")]
    Uid(u64),
}

async fn ask<R: DeserializeOwned + Type>(
    connection: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &(impl Serialize + DynamicType),
) -> Result<R, AccountError> {
    meridian_loop::bus::ask_authorized(connection, (SERVICE, path, interface), method, body)
        .await
        .map_err(refused)
}

fn refused(error: zbus::Error) -> AccountError {
    AccountError::Refused(match error {
        zbus::Error::MethodError(_, Some(words), _) => words,
        error => error.to_string(),
    })
}

pub async fn rename(connection: &Connection, path: &str, name: &str) -> Result<(), AccountError> {
    ask::<()>(connection, path, USER, "SetRealName", &(name,)).await
}

/// Gives the account the picture in `file`, or none.
pub async fn set_picture(
    connection: &Connection,
    path: &str,
    file: Option<&Path>,
) -> Result<(), AccountError> {
    let file = file
        .map(|file| file.to_string_lossy().into_owned())
        .unwrap_or_default();
    ask::<()>(connection, path, USER, "SetIconFile", &(file,)).await
}

pub async fn make_administrator(
    connection: &Connection,
    path: &str,
    administrator: bool,
) -> Result<(), AccountError> {
    let kind = if administrator { ADMINISTRATOR } else { 0 };
    ask::<()>(connection, path, USER, "SetAccountType", &(kind,)).await
}

/// Makes an account and gives it `password`.
pub async fn add(
    connection: &Connection,
    login: &str,
    name: &str,
    administrator: bool,
    password: Zeroizing<String>,
) -> Result<(), AccountError> {
    let crypted = Zeroizing::new(
        meridian_loop::off_thread(move || crypted(&password))
            .await
            .ok()
            .flatten()
            .ok_or(AccountError::Unhashed)?,
    );
    let kind = if administrator { ADMINISTRATOR } else { 0 };
    let (made,) = ask::<(OwnedObjectPath,)>(
        connection,
        PATH,
        ACCOUNTS,
        "CreateUser",
        &(login, name, kind),
    )
    .await?;
    let set = ask::<()>(
        connection,
        made.as_str(),
        USER,
        "SetPassword",
        &(crypted.as_str(), ""),
    )
    .await;
    if let Err(error) = set {
        rollback(connection, made.as_str()).await;
        return Err(error);
    }
    Ok(())
}

async fn rollback(connection: &Connection, path: &str) {
    let properties = bus::properties(connection, SERVICE, path, USER).await;
    let Some(uid) = get::<u64>(&properties, "Uid") else {
        tracing::warn!("could not read uid of {path} to roll back created account");
        return;
    };
    if let Err(error) = remove(connection, uid, true).await {
        tracing::warn!("could not roll back created account {path} (uid {uid}): {error}");
    }
}

/// Removes an account, its files too or not.
pub async fn remove(
    connection: &Connection,
    uid: u64,
    files_too: bool,
) -> Result<(), AccountError> {
    let uid = i64::try_from(uid).map_err(|_| AccountError::Uid(uid))?;
    ask::<()>(connection, PATH, ACCOUNTS, "DeleteUser", &(uid, files_too)).await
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
    let picture = meridian_picture::load(&chosen, None).await?;
    let (width, height, stride) = (picture.width, picture.height, picture.width as usize * 4);
    let pixels = picture.pixels;
    meridian_loop::off_thread(move || {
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
        let file = meridian_dirs::runtime_dir()
            .unwrap_or_else(meridian_dirs::cache_home)
            .join(format!(
                "meridian-settings-picture-{}.png",
                jiff::Timestamp::now().as_microsecond()
            ));
        std::fs::write(&file, &png)?;
        Ok(file)
    })
    .await
    .map_err(|_| PictureError::Unsaved(std::io::Error::other("picture worker panicked")))?
}

fn crypted(password: &str) -> Option<String> {
    if password.contains('\0') {
        return None;
    }
    let mut phrase = Zeroizing::new(password.as_bytes().to_vec());
    phrase.push(0);
    let hashed = crypt::hash(&phrase)?;
    // A failed hash starts with '*'.
    hashed.starts_with('$').then_some(hashed)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone)]
    struct AccountsState {
        uid: u64,
        created: Vec<String>,
        deleted: Vec<(i64, bool)>,
        password_error: Option<String>,
        delete_error: Option<String>,
    }

    struct FakeAccounts(Arc<Mutex<AccountsState>>);

    #[zbus::interface(name = "org.freedesktop.Accounts")]
    impl FakeAccounts {
        fn create_user(&self, login: &str, name: &str, kind: i32) -> OwnedObjectPath {
            let _ = (name, kind);
            let mut state = self.0.lock().expect("accounts state");
            state.created.push(login.to_owned());
            let path = format!("/org/freedesktop/Accounts/User{}", state.uid);
            OwnedObjectPath::try_from(path).expect("user path")
        }

        fn delete_user(&self, uid: i64, remove_files: bool) -> zbus::fdo::Result<()> {
            let mut state = self.0.lock().expect("accounts state");
            state.deleted.push((uid, remove_files));
            match &state.delete_error {
                Some(reason) => Err(zbus::fdo::Error::Failed(reason.clone())),
                None => Ok(()),
            }
        }
    }

    struct FakeUser(Arc<Mutex<AccountsState>>);

    #[zbus::interface(name = "org.freedesktop.Accounts.User")]
    impl FakeUser {
        #[zbus(property)]
        fn uid(&self) -> u64 {
            self.0.lock().expect("accounts state").uid
        }

        fn set_password(&self, hash: &str, hint: &str) -> zbus::fdo::Result<()> {
            let _ = (hash, hint);
            match &self.0.lock().expect("accounts state").password_error {
                Some(reason) => Err(zbus::fdo::Error::Failed(reason.clone())),
                None => Ok(()),
            }
        }
    }

    fn run_with_fake_accounts<R>(
        password_error: Option<&str>,
        delete_error: Option<&str>,
        body: impl FnOnce(&Connection) -> R,
    ) -> (R, AccountsState) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bus = meridian_testing::Bus::start(dir.path());
        let state = Arc::new(Mutex::new(AccountsState {
            uid: 1005,
            created: Vec::new(),
            deleted: Vec::new(),
            password_error: password_error.map(str::to_owned),
            delete_error: delete_error.map(str::to_owned),
        }));
        let (server, client) = zbus::block_on(async {
            let server = zbus::connection::Builder::address(bus.address())
                .expect("server address")
                .serve_at(PATH, FakeAccounts(Arc::clone(&state)))
                .expect("serve accounts")
                .serve_at(
                    "/org/freedesktop/Accounts/User1005",
                    FakeUser(Arc::clone(&state)),
                )
                .expect("serve user")
                .name(SERVICE)
                .expect("service name")
                .build()
                .await
                .expect("server connection");
            let client = zbus::connection::Builder::address(bus.address())
                .expect("client address")
                .build()
                .await
                .expect("client connection");
            (server, client)
        });
        let outcome = body(&client);
        let recorded = state.lock().expect("accounts state").clone();
        drop(client);
        drop(server);
        drop(bus);
        (outcome, recorded)
    }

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

    #[test]
    fn unhashable_password_fails_before_creating_account() {
        let (outcome, state) = run_with_fake_accounts(None, None, |client| {
            zbus::block_on(add(
                client,
                "ada",
                "Ada Lovelace",
                false,
                Zeroizing::new("bad\0secret".to_owned()),
            ))
        });
        assert!(
            matches!(outcome, Err(AccountError::Unhashed)),
            "{outcome:?}"
        );
        assert!(
            state.created.is_empty(),
            "CreateUser should not be called when password hashing fails: {:?}",
            state.created
        );
    }

    #[test]
    fn failed_set_password_rolls_back_created_account() {
        let (outcome, state) = run_with_fake_accounts(Some("polkit refused"), None, |client| {
            zbus::block_on(add(
                client,
                "ada",
                "Ada Lovelace",
                false,
                Zeroizing::new("kept secret".to_owned()),
            ))
        });
        assert!(
            matches!(&outcome, Err(AccountError::Refused(reason)) if reason == "polkit refused"),
            "{outcome:?}"
        );
        assert_eq!(state.created, vec!["ada"]);
        assert_eq!(state.deleted, vec![(1005, true)]);
    }

    #[test]
    fn failed_rollback_preserves_original_set_password_error() {
        let (outcome, state) =
            run_with_fake_accounts(Some("polkit refused"), Some("delete refused"), |client| {
                zbus::block_on(add(
                    client,
                    "ada",
                    "Ada Lovelace",
                    false,
                    Zeroizing::new("kept secret".to_owned()),
                ))
            });
        assert!(
            matches!(&outcome, Err(AccountError::Refused(reason)) if reason == "polkit refused"),
            "{outcome:?}"
        );
        assert_eq!(state.created, vec!["ada"]);
        assert_eq!(state.deleted, vec![(1005, true)]);
    }
}
