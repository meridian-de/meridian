//! Syncing an account: its address books and calendars found again on its
//! server, then each one's changes sent and the server's taken in; and its
//! mail.

use std::collections::HashMap;

use crate::{
    dav::{self, Dav, Over, Sent},
    mail,
    secret::{self, Keyring},
    store::{Collection, Dirty, Kind, Refused, Store},
};

const TOKEN: &str = "sync:";
const TAG: &str = "ctag:";

/// What a sync changed here.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Synced {
    pub contacts: bool,
    pub calendars: bool,
    pub mail: bool,
    /// Mail come into the inbox since the last sync, unseen.
    pub arrived: Vec<i64>,
}

/// Why an account could not be synced, as Settings shows it.
#[derive(Debug, thiserror::Error)]
pub enum Problem {
    #[error("{0}")]
    Keyring(#[from] secret::Error),
    #[error("the keyring has no password for the account")]
    NoPassword,
    #[error("{0}")]
    Server(#[from] dav::Error),
    #[error("{0}")]
    Mail(#[from] mail::Error),
    #[error("the records could not be read or written: {0}")]
    Store(String),
}

impl From<Refused> for Problem {
    fn from(refused: Refused) -> Self {
        Self::Store(match refused {
            Refused::Asked(why) => why,
            Refused::Database(error) => error.to_string(),
        })
    }
}

/// Syncs the account `account`, its password read from `keyring`: its
/// address books and calendars, and its mail, or only its inbox when
/// `inbox_only`.
pub async fn account(
    store: &Store,
    keyring: &Keyring,
    account: &str,
    inbox_only: bool,
) -> Result<Synced, Problem> {
    let (url, user, allow_insecure) = store.account(account)?;
    let password = keyring
        .password(account)
        .await?
        .ok_or(Problem::NoPassword)?;
    let mut synced = Synced::default();
    if !url.is_empty() && !inbox_only {
        let dav = Dav::new(&url, &user, &password, allow_insecure);
        let found = dav.discover(&url).await?;
        if store.keep_collections(account, &found)? {
            synced.contacts = true;
            synced.calendars = true;
        }
        for collection in store.collections(account)? {
            let changed = self::collection(&dav, store, &collection).await?;
            match collection.kind {
                Kind::Book => synced.contacts |= changed,
                Kind::Calendar => synced.calendars |= changed,
            }
        }
    }
    if let Some(settings) = store.mail_account(account)? {
        let read = mail::account(store, &settings, &password, account, inbox_only).await?;
        synced.mail = read.changed;
        synced.arrived = read.arrived;
    }
    Ok(synced)
}

/// Syncs one address book or calendar: what was taken out and changed here
/// first, so that what the server then tells has them; gives back whether
/// anything here changed.
async fn collection(dav: &Dav, store: &Store, collection: &Collection) -> Result<bool, Problem> {
    let mut changed = false;
    for (href, etag) in store.tombstones(collection)? {
        dav.delete(&href, etag.as_deref()).await?;
        store.forget_tombstone(collection, &href)?;
    }
    for item in store.dirty(collection)? {
        changed |= send(dav, store, collection, &item).await?;
    }
    let standing = dav.standing(&collection.url).await?;
    let now = standing
        .token
        .as_ref()
        .map(|token| format!("{TOKEN}{token}"))
        .or_else(|| standing.ctag.as_ref().map(|ctag| format!("{TAG}{ctag}")));
    if now.is_some() && now == collection.token {
        return Ok(changed);
    }
    let since = collection
        .token
        .as_deref()
        .and_then(|token| token.strip_prefix(TOKEN))
        .filter(|_| standing.token.is_some());
    let told = match since {
        Some(since) => match dav.changes(&collection.url, since).await {
            Ok(told) => Some(told),
            Err(dav::Error::Refused) => return Err(dav::Error::Refused.into()),
            // An expired token, or a server that took sync tokens back:
            // what is there is listed whole.
            Err(error) => {
                tracing::debug!("{} tells no changes: {error}", collection.url);
                None
            }
        },
        None => None,
    };
    let kept: HashMap<String, Option<String>> = store.versions(collection)?.into_iter().collect();
    let differs = |(href, etag): &(String, Option<String>)| match kept.get(href) {
        Some(Some(version)) => etag.as_ref() != Some(version),
        _ => true,
    };
    let (wanted, gone, token) = if let Some(told) = told {
        let token = told.token.map(|token| format!("{TOKEN}{token}")).or(now);
        let wanted: Vec<String> = told
            .changed
            .iter()
            .filter(|item| differs(item))
            .map(|(href, _)| href.clone())
            .collect();
        (wanted, told.gone, token)
    } else {
        let listed = dav.versions(&collection.url).await?;
        let wanted = listed
            .iter()
            .filter(|item| differs(item))
            .map(|(href, _)| href.clone())
            .collect();
        let gone = kept
            .keys()
            .filter(|href| !listed.iter().any(|(listed, _)| listed == *href))
            .cloned()
            .collect();
        (wanted, gone, now)
    };
    for (href, etag, text) in dav.fetch(collection.kind, &collection.url, &wanted).await? {
        match store.keep_remote(collection, &href, etag.as_deref(), &text) {
            Ok(()) => changed = true,
            Err(Refused::Asked(why)) => tracing::warn!("{href} is not kept: {why}"),
            Err(refused) => return Err(refused.into()),
        }
    }
    for href in gone {
        store.drop_remote(collection, &href)?;
        changed = true;
    }
    store.set_token(collection, token.as_deref())?;
    Ok(changed)
}

async fn send(
    dav: &Dav,
    store: &Store,
    collection: &Collection,
    item: &Dirty,
) -> Result<bool, Problem> {
    let (href, over) = match (&item.href, &item.etag) {
        (Some(href), Some(etag)) => (href.clone(), Over::Version(etag)),
        (Some(href), None) => (href.clone(), Over::Anything),
        (None, _) => (place_for(collection, &item.uid, &item.id), Over::Nothing),
    };
    match dav.put(collection.kind, &href, &item.text, over).await? {
        Sent::Kept(etag) => {
            store.sent(collection, &item.id, &item.text, &href, etag.as_deref())?;
            Ok(false)
        }
        Sent::Conflict if over == Over::Nothing => {
            // Its name is taken there: it goes under its id instead.
            let href = place_for(collection, &uuid::Uuid::new_v4().to_string(), &item.id);
            match dav
                .put(collection.kind, &href, &item.text, Over::Nothing)
                .await?
            {
                Sent::Kept(etag) => {
                    store.sent(collection, &item.id, &item.text, &href, etag.as_deref())?;
                }
                Sent::Conflict => tracing::warn!("{href} was taken twice; sent at the next sync"),
            }
            Ok(false)
        }
        Sent::Conflict => {
            tracing::info!("{href} changed on the server too; its copy is kept");
            store.yield_to_server(collection, &item.id)?;
            Ok(true)
        }
    }
}

fn place_for(collection: &Collection, uid: &str, id: &str) -> String {
    let name: String = uid
        .chars()
        .map(|letter| {
            if letter.is_ascii_alphanumeric() || "-_.@".contains(letter) {
                letter
            } else {
                '-'
            }
        })
        .collect();
    let name = if name.trim_matches(['-', '.']).is_empty() {
        id
    } else {
        &name
    };
    let extension = match collection.kind {
        Kind::Book => "vcf",
        Kind::Calendar => "ics",
    };
    format!(
        "{}/{name}.{extension}",
        collection.url.trim_end_matches('/')
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_item_is_named_after_its_uid_kept_to_safe_letters() {
        let book = Collection {
            id: "b".to_owned(),
            kind: Kind::Book,
            url: "https://example.org/dav/ada/contacts/".to_owned(),
            token: None,
        };
        assert_eq!(
            place_for(&book, "ada@example.org/1", "x"),
            "https://example.org/dav/ada/contacts/ada@example.org-1.vcf"
        );
        assert_eq!(
            place_for(&book, "", "1234"),
            "https://example.org/dav/ada/contacts/1234.vcf"
        );
    }
}
