//! Mail as the records keep it: each account's mailboxes, the mail in
//! them, a letter read whole, and mail to send.

use gio::prelude::*;
use glib::variant::ToVariant;

use crate::{Error, MAIL, Records};

/// A mailbox of an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mailbox {
    pub id: String,
    pub account: String,
    /// Its name as it reads.
    pub name: String,
    /// What it is for: "inbox", "sent", "drafts", "trash", "junk",
    /// "archive", or empty for a mailbox of the user's own.
    pub role: String,
    pub unread: u32,
    pub total: u32,
}

/// A message, as a list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mail {
    pub id: i64,
    pub mailbox: String,
    pub subject: String,
    /// Who it is from: their name, else their address.
    pub sender: String,
    pub address: String,
    /// When it was sent, seconds since the epoch.
    pub at: i64,
    pub seen: bool,
    pub flagged: bool,
    /// Whether it carries attachments.
    pub attached: bool,
    /// The start of its text, once it is kept here.
    pub snippet: String,
}

/// A file a letter carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    /// Its media type, "image/png".
    pub kind: String,
    pub size: u64,
}

/// A message read whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Letter {
    pub id: i64,
    pub mailbox: String,
    /// Each address as "Name <address>", or the address alone.
    pub from: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub reply_to: String,
    pub subject: String,
    pub at: i64,
    /// Its text: the plain part, else its HTML read as text.
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub message_id: String,
    /// The Message-IDs it follows, as its References header has them.
    pub references: String,
}

/// Mail to send.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outgoing {
    pub account: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub bcc: Vec<String>,
    pub subject: String,
    pub text: String,
    /// The message it answers, for its threading headers.
    pub replying: Option<i64>,
    /// Files it carries, by their paths.
    pub attachments: Vec<String>,
}

/// A flag of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flag {
    Seen,
    Flagged,
}

impl Flag {
    pub fn wire(self) -> &'static str {
        match self {
            Flag::Seen => "seen",
            Flag::Flagged => "flagged",
        }
    }

    pub fn of(wire: &str) -> Option<Self> {
        match wire {
            "seen" => Some(Flag::Seen),
            "flagged" => Some(Flag::Flagged),
            _ => None,
        }
    }
}

/// A mailbox as the bus carries it: id, account, name, role, unread, total.
pub type WireMailbox = (String, String, String, String, u32, u32);
/// A message as the bus carries it: id, mailbox, subject, sender, address,
/// time, seen, flagged, attached, snippet.
pub type WireMail = (
    i64,
    String,
    String,
    String,
    String,
    i64,
    bool,
    bool,
    bool,
    String,
);
/// A letter as the bus carries it: id, mailbox, from, to, cc, reply-to,
/// subject, time, text, attachments (name, type, size), Message-ID,
/// references.
pub type WireLetter = (
    i64,
    String,
    String,
    Vec<String>,
    Vec<String>,
    String,
    String,
    i64,
    String,
    Vec<(String, String, u64)>,
    String,
    String,
);
/// Mail to send as the bus carries it.
pub type WireOutgoing = (
    String,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    String,
    String,
    i64,
    Vec<String>,
);

fn mail(
    (id, mailbox, subject, sender, address, at, seen, flagged, attached, snippet): WireMail,
) -> Mail {
    Mail {
        id,
        mailbox,
        subject,
        sender,
        address,
        at,
        seen,
        flagged,
        attached,
        snippet,
    }
}

impl Records {
    /// Every account's mailboxes, each account's inbox first.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn mailboxes(&self) -> Result<Vec<Mailbox>, Error> {
        let (mailboxes,): (Vec<WireMailbox>,) = self.ask(MAIL, "Mailboxes", None).await?;
        Ok(mailboxes
            .into_iter()
            .map(|(id, account, name, role, unread, total)| Mailbox {
                id,
                account,
                name,
                role,
                unread,
                total,
            })
            .collect())
    }

    /// The mail of `mailbox` sent before `before`, or the newest for 0, the
    /// newest first, up to `most`.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn mail(&self, mailbox: &str, before: i64, most: u32) -> Result<Vec<Mail>, Error> {
        let (found,): (Vec<WireMail>,) = self
            .ask(MAIL, "Mail", Some((mailbox, before, most).to_variant()))
            .await?;
        Ok(found.into_iter().map(mail).collect())
    }

    /// The mail of every mailbox that has `words` in its subject, its
    /// people or its text, the newest first, up to `most`.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn search_mail(&self, words: &str, most: u32) -> Result<Vec<Mail>, Error> {
        let (found,): (Vec<WireMail>,) = self
            .ask(MAIL, "Search", Some((words, most).to_variant()))
            .await?;
        Ok(found.into_iter().map(mail).collect())
    }

    /// The message `id` whole, fetched from its server first if it is not
    /// kept here.
    ///
    /// # Errors
    /// When the service cannot be asked or the server cannot give it.
    pub async fn letter(&self, id: i64) -> Result<Letter, Error> {
        let ((
            id,
            mailbox,
            from,
            to,
            cc,
            reply_to,
            subject,
            at,
            text,
            attachments,
            message_id,
            references,
        ),): (WireLetter,) = self.ask(MAIL, "Letter", Some((id,).to_variant())).await?;
        Ok(Letter {
            id,
            mailbox,
            from,
            to,
            cc,
            reply_to,
            subject,
            at,
            text,
            attachments: attachments
                .into_iter()
                .map(|(name, kind, size)| Attachment { name, kind, size })
                .collect(),
            message_id,
            references,
        })
    }

    /// The path of a file holding the attachment `index` of the message
    /// `id`, for an app to open.
    ///
    /// # Errors
    /// When the service cannot be asked or the message has no such
    /// attachment.
    pub async fn attachment(&self, id: i64, index: u32) -> Result<String, Error> {
        let (path,): (String,) = self
            .ask(MAIL, "Attachment", Some((id, index).to_variant()))
            .await?;
        Ok(path)
    }

    /// The attachment `index` of the message `id`, open for reading, for an
    /// app that cannot see the files the service writes, as a sandboxed
    /// one cannot.
    ///
    /// # Errors
    /// When the service cannot be asked, or passes no file.
    pub async fn open_attachment(&self, id: i64, index: u32) -> Result<std::fs::File, Error> {
        let method = "OpenAttachment";
        let (reply, files) = self
            .connection
            .call_with_unix_fd_list_future(
                Some(crate::NAME),
                crate::PATH,
                MAIL,
                method,
                Some(&(id, index).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                -1,
                None::<&gio::UnixFDList>,
            )
            .await?;
        let unreadable = || Error::Reply {
            method,
            got: reply.type_().to_string(),
        };
        let (glib::variant::Handle(at),) = reply.get().ok_or_else(unreadable)?;
        let file = files.ok_or_else(unreadable)?.get(at)?;
        Ok(std::fs::File::from(file))
    }

    /// Sets `flag` of the messages `ids`, or clears it.
    ///
    /// # Errors
    /// When the service cannot be asked.
    pub async fn mark(&self, ids: &[i64], flag: Flag, on: bool) -> Result<(), Error> {
        self.call(
            MAIL,
            "Mark",
            Some((ids.to_vec(), flag.wire(), on).to_variant()),
        )
        .await
        .map(drop)
    }

    /// Moves the messages `ids` to the mailbox of their account that is
    /// for `role`: "trash", "archive", "junk" or "inbox". Moved to the
    /// trash from the trash, they are taken out for good.
    ///
    /// # Errors
    /// When the service cannot be asked, or an account has no such
    /// mailbox.
    pub async fn move_mail(&self, ids: &[i64], role: &str) -> Result<(), Error> {
        self.call(MAIL, "Move", Some((ids.to_vec(), role).to_variant()))
            .await
            .map(drop)
    }

    /// Sends `outgoing`, and keeps it in the account's sent mail.
    ///
    /// # Errors
    /// When the service cannot be asked, or the server does not take it.
    pub async fn send(&self, outgoing: &Outgoing) -> Result<(), Error> {
        let wire: WireOutgoing = (
            outgoing.account.clone(),
            outgoing.to.clone(),
            outgoing.cc.clone(),
            outgoing.bcc.clone(),
            outgoing.subject.clone(),
            outgoing.text.clone(),
            outgoing.replying.unwrap_or(0),
            outgoing.attachments.clone(),
        );
        self.call(MAIL, "Send", Some((wire,).to_variant()))
            .await
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use glib::variant::StaticVariantType;

    use super::{WireLetter, WireMail, WireMailbox, WireOutgoing};
    use crate::{INTROSPECTION, MAIL};

    #[test]
    fn the_mail_interface_carries_the_types_its_calls_are_read_as() {
        let mail = INTROSPECTION
            .split_once(&format!("<interface name=\"{MAIL}\">"))
            .and_then(|(_, rest)| rest.split_once("</interface>"))
            .expect("the mail interface")
            .0;
        let argument = |method: &str, out: bool| -> String {
            let direction = if out { "out" } else { "in" };
            let body = mail
                .split_once(&format!("<method name=\"{method}\">"))
                .and_then(|(_, rest)| rest.split_once("</method>"))
                .expect("the method")
                .0;
            body.lines()
                .filter(|line| line.contains(&format!("direction=\"{direction}\"")))
                .filter_map(|line| line.split_once("type=\"")?.1.split_once('"'))
                .map(|(signature, _)| signature.to_owned())
                .next_back()
                .expect("an argument")
        };
        assert_eq!(
            argument("Mailboxes", true),
            Vec::<WireMailbox>::static_variant_type().as_str()
        );
        assert_eq!(
            argument("Mail", true),
            Vec::<WireMail>::static_variant_type().as_str()
        );
        assert_eq!(
            argument("Search", true),
            Vec::<WireMail>::static_variant_type().as_str()
        );
        assert_eq!(
            argument("Letter", true),
            WireLetter::static_variant_type().as_str()
        );
        assert_eq!(
            argument("Send", false),
            WireOutgoing::static_variant_type().as_str()
        );
    }
}
