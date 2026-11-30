//! An IMAP client: what syncing mail asks of a server, over a connection of
//! `net`, its answers read by imap-proto.

use std::{borrow::Cow, fmt::Write as _, time::Duration};

use imap_proto::{
    AttributeValue, Capability, MailboxDatum, NameAttribute, RequestId, Response, ResponseCode,
    Status,
};

use crate::net::{self, ANSWER_WITHIN, Line, Security, Server};

/// How long one IDLE lasts before it is begun again: servers may end one
/// left for 30 minutes (RFC 2177).
pub const IDLE_FOR: Duration = Duration::from_mins(25);
/// The most of one response read before it is given up on: a whole
/// message comes as one literal, and mail servers take messages up to
/// about 150 MB, base64 on the wire.
const MOST_RESPONSE_BYTES: usize = 256 << 20;
/// Maximum parentheses nesting depth allowed in an IMAP response before
/// handing it to `imap-proto`, bounding recursive `BODYSTRUCTURE` parsing.
const MAX_PAREN_DEPTH: usize = 64;

/// Why the server could not be asked.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Net(#[from] net::Error),
    #[error("the server turned the user name or password down: {0}")]
    Refused(String),
    #[error("the server said no: {0}")]
    No(String),
    #[error("the server does not offer {0}")]
    Unoffered(&'static str),
}

/// A part of a command: text as it is, or a literal sent once the server
/// asks for it.
pub enum Part<'a> {
    Text(Cow<'a, str>),
    Literal(&'a [u8]),
}

/// `text` as a string of a command: quoted, or a literal where quoting
/// cannot carry it.
pub fn string(text: &str) -> Part<'_> {
    if text.bytes().all(|byte| (0x20..0x7f).contains(&byte)) {
        Part::Text(Cow::Owned(format!(
            "\"{}\"",
            text.replace('\\', "\\\\").replace('"', "\\\"")
        )))
    } else {
        Part::Literal(text.as_bytes())
    }
}

/// A mailbox as listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    /// As the server names it, in modified UTF-7.
    pub name: String,
    pub selectable: bool,
    /// What it is for, from its SPECIAL-USE attribute: "sent", "trash"...
    pub role: Option<&'static str>,
}

/// A mailbox selected.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Selected {
    pub validity: Option<u32>,
    pub next: Option<u32>,
    pub exists: u32,
    pub modseq: Option<u64>,
}

/// A message as fetched, with what of it was asked for.
#[derive(Debug, Default)]
pub struct Fetched {
    pub uid: u32,
    pub flags: Vec<String>,
    pub envelope: Option<imap_proto::Envelope<'static>>,
    pub internal_date: Option<String>,
    pub size: u32,
    pub structure: Option<imap_proto::BodyStructure<'static>>,
    pub body: Option<Vec<u8>>,
    pub modseq: Option<u64>,
}

pub struct Imap {
    line: Line,
    tag: u32,
    capabilities: Vec<String>,
}

impl Imap {
    /// Connects and logs in to `server` as `user`.
    ///
    /// # Errors
    /// When it cannot be reached, or turns the login down.
    pub async fn login(server: &Server, user: &str, password: &str) -> Result<Self, Error> {
        let mut imap = Self {
            line: Line::connect(server).await?,
            tag: 0,
            capabilities: Vec::new(),
        };
        let greeting = imap.read(ANSWER_WITHIN).await?;
        imap.take_capabilities(&greeting);
        if let Response::Data {
            status: Status::Bye,
            outcome,
        } = &greeting
        {
            return Err(Error::No(
                outcome.information.as_deref().unwrap_or("").to_owned(),
            ));
        }
        if server.security == Security::StartTls {
            imap.run(&[Part::Text("STARTTLS".into())]).await?;
            imap.line.start_tls().await?;
            imap.capabilities.clear();
        }
        if imap.capabilities.is_empty() {
            imap.capability().await?;
        }
        let logged = if imap.offers("AUTH=PLAIN") && imap.offers("SASL-IR") {
            use base64ct::{Base64, Encoding};
            let plain = Base64::encode_string(format!("\0{user}\0{password}").as_bytes());
            imap.run(&[Part::Text(format!("AUTHENTICATE PLAIN {plain}").into())])
                .await
        } else {
            imap.run(&[
                Part::Text("LOGIN ".into()),
                string(user),
                Part::Text(" ".into()),
                string(password),
            ])
            .await
        };
        let answered = match logged {
            Ok(answered) => answered,
            Err(Error::No(why)) => return Err(Error::Refused(why)),
            Err(error) => return Err(error),
        };
        // Servers tell what they offer once logged in anew.
        imap.capabilities.clear();
        for response in &answered {
            imap.take_capabilities(response);
        }
        if imap.capabilities.is_empty() {
            imap.capability().await?;
        }
        Ok(imap)
    }

    pub fn offers(&self, capability: &str) -> bool {
        self.capabilities
            .iter()
            .any(|offered| offered.eq_ignore_ascii_case(capability))
    }

    fn take_capabilities(&mut self, response: &Response<'_>) {
        let found = match response {
            Response::Capabilities(found) => found,
            Response::Data { outcome, .. } | Response::Done { outcome, .. } => {
                match &outcome.code {
                    Some(ResponseCode::Capabilities(found)) => found,
                    _ => return,
                }
            }
            _ => return,
        };
        self.capabilities = found
            .iter()
            .map(|capability| match capability {
                Capability::Imap4rev1 => "IMAP4rev1".to_owned(),
                Capability::Auth(name) => format!("AUTH={name}"),
                Capability::Atom(name) => name.to_string(),
            })
            .collect();
    }

    async fn capability(&mut self) -> Result<(), Error> {
        for response in self.run(&[Part::Text("CAPABILITY".into())]).await? {
            self.take_capabilities(&response);
        }
        Ok(())
    }

    async fn read(&mut self, within: Duration) -> Result<Response<'static>, Error> {
        response(&mut self.line, within, MOST_RESPONSE_BYTES).await
    }

    /// Runs the command made of `parts`, giving back what the server told
    /// before it was done.
    ///
    /// # Errors
    /// When the server says no to it, or cannot be talked to.
    pub async fn run(&mut self, parts: &[Part<'_>]) -> Result<Vec<Response<'static>>, Error> {
        self.tag += 1;
        let tag = format!("m{}", self.tag);
        let mut told = Vec::new();
        let mut line = format!("{tag} ").into_bytes();
        for part in parts {
            match part {
                Part::Text(text) => line.extend_from_slice(text.as_bytes()),
                Part::Literal(bytes) => {
                    line.extend_from_slice(format!("{{{}}}\r\n", bytes.len()).as_bytes());
                    self.line.send(&line).await?;
                    line.clear();
                    loop {
                        match self.read(ANSWER_WITHIN).await? {
                            Response::Continue(_) => break,
                            Response::Done {
                                tag: RequestId(done),
                                outcome,
                                ..
                            } if done == tag => {
                                return Err(Error::No(
                                    outcome.information.as_deref().unwrap_or("").to_owned(),
                                ));
                            }
                            other => told.push(other),
                        }
                    }
                    line.extend_from_slice(bytes);
                }
            }
        }
        line.extend_from_slice(b"\r\n");
        self.line.send(&line).await?;
        loop {
            match self.read(ANSWER_WITHIN).await? {
                Response::Done {
                    tag: RequestId(done),
                    status,
                    outcome,
                } if done == tag => {
                    let why = outcome.information.as_deref().unwrap_or("").to_owned();
                    return match status {
                        Status::Ok => {
                            told.push(Response::Done {
                                tag: RequestId(done),
                                status,
                                outcome,
                            });
                            Ok(told)
                        }
                        _ => Err(Error::No(why)),
                    };
                }
                Response::Data {
                    status: Status::Bye,
                    ..
                } => return Err(net::Error::Closed.into()),
                other => told.push(other),
            }
        }
    }

    /// Every mailbox there is.
    ///
    /// # Errors
    /// As [`Imap::run`].
    pub async fn list(&mut self) -> Result<Vec<Folder>, Error> {
        let told = self.run(&[Part::Text("LIST \"\" \"*\"".into())]).await?;
        Ok(told
            .into_iter()
            .filter_map(|response| match response {
                Response::MailboxData(MailboxDatum::List(listed)) => Some(Folder {
                    selectable: !listed
                        .name_attributes
                        .iter()
                        .any(|attribute| matches!(attribute, NameAttribute::NoSelect)),
                    role: role_of(&listed.name, &listed.name_attributes),
                    name: listed.name.into_owned(),
                }),
                _ => None,
            })
            .collect())
    }

    /// Selects the mailbox `name`, asking for changes to be counted where
    /// the server offers it.
    ///
    /// # Errors
    /// As [`Imap::run`].
    pub async fn select(&mut self, name: &str) -> Result<Selected, Error> {
        let condstore = self.offers("CONDSTORE");
        let mut parts = vec![Part::Text("SELECT ".into()), string(name)];
        if condstore {
            parts.push(Part::Text(" (CONDSTORE)".into()));
        }
        let mut selected = Selected::default();
        for response in self.run(&parts).await? {
            match response {
                Response::MailboxData(MailboxDatum::Exists(exists)) => selected.exists = exists,
                Response::Data { outcome, .. } | Response::Done { outcome, .. } => {
                    match outcome.code {
                        Some(ResponseCode::UidValidity(validity)) => {
                            selected.validity = Some(validity);
                        }
                        Some(ResponseCode::UidNext(next)) => selected.next = Some(next),
                        Some(ResponseCode::HighestModSeq(modseq)) => {
                            selected.modseq = Some(modseq);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        Ok(selected)
    }

    /// The UIDs of the messages of the mailbox selected that `criteria`
    /// finds.
    ///
    /// # Errors
    /// As [`Imap::run`].
    pub async fn search(&mut self, criteria: &str) -> Result<Vec<u32>, Error> {
        let told = self
            .run(&[Part::Text(format!("UID SEARCH {criteria}").into())])
            .await?;
        Ok(told
            .into_iter()
            .flat_map(|response| match response {
                Response::MailboxData(MailboxDatum::Search(found)) => found,
                _ => Vec::new(),
            })
            .collect())
    }

    /// `items` of the messages `uids`, a set as IMAP writes one.
    ///
    /// # Errors
    /// As [`Imap::run`].
    pub async fn fetch(&mut self, uids: &str, items: &str) -> Result<Vec<Fetched>, Error> {
        let told = self
            .run(&[Part::Text(format!("UID FETCH {uids} {items}").into())])
            .await?;
        let mut fetched: Vec<Fetched> = Vec::new();
        for response in told {
            let Response::Fetch(_, attributes) = response else {
                continue;
            };
            let mut message = Fetched::default();
            for attribute in attributes {
                match attribute {
                    AttributeValue::Uid(uid) => message.uid = uid,
                    AttributeValue::Flags(flags) => {
                        message.flags = flags.into_iter().map(Cow::into_owned).collect();
                    }
                    AttributeValue::Envelope(envelope) => message.envelope = Some(*envelope),
                    AttributeValue::InternalDate(date) => {
                        message.internal_date = Some(date.into_owned());
                    }
                    AttributeValue::Rfc822Size(size) => message.size = size,
                    AttributeValue::BodyStructure(structure) => message.structure = Some(structure),
                    AttributeValue::BodySection { data, .. } | AttributeValue::Rfc822(data) => {
                        message.body = data.map(Cow::into_owned);
                    }
                    AttributeValue::ModSeq(modseq) => message.modseq = Some(modseq),
                    _ => {}
                }
            }
            // A message's flags changed by another can come unasked, with
            // no UID.
            if message.uid != 0 {
                fetched.push(message);
            }
        }
        Ok(fetched)
    }

    /// Changes the flags of `uids` as `change` says, "+FLAGS.SILENT (\Seen)".
    ///
    /// # Errors
    /// As [`Imap::run`].
    pub async fn store(&mut self, uids: &str, change: &str) -> Result<(), Error> {
        self.run(&[Part::Text(format!("UID STORE {uids} {change}").into())])
            .await
            .map(drop)
    }

    /// Moves `uids` to the mailbox `to`: by MOVE, or a copy and the
    /// originals taken out.
    ///
    /// # Errors
    /// As [`Imap::run`].
    pub async fn move_to(&mut self, uids: &str, to: &str) -> Result<(), Error> {
        if self.offers("MOVE") {
            return self
                .run(&[Part::Text(format!("UID MOVE {uids} ").into()), string(to)])
                .await
                .map(drop);
        }
        self.run(&[Part::Text(format!("UID COPY {uids} ").into()), string(to)])
            .await?;
        self.expunge(uids).await
    }

    /// Takes `uids` out for good.
    ///
    /// # Errors
    /// As [`Imap::run`].
    pub async fn expunge(&mut self, uids: &str) -> Result<(), Error> {
        self.store(uids, "+FLAGS.SILENT (\\Deleted)").await?;
        let expunge = if self.offers("UIDPLUS") {
            format!("UID EXPUNGE {uids}")
        } else {
            "EXPUNGE".to_owned()
        };
        self.run(&[Part::Text(expunge.into())]).await.map(drop)
    }

    /// Puts `message` in the mailbox `to` with `flags`, "(\Seen)".
    ///
    /// # Errors
    /// As [`Imap::run`].
    pub async fn append(&mut self, to: &str, flags: &str, message: &[u8]) -> Result<(), Error> {
        self.run(&[
            Part::Text("APPEND ".into()),
            string(to),
            Part::Text(format!(" {flags} ").into()),
            Part::Literal(message),
        ])
        .await
        .map(drop)
    }

    /// Waits up to [`IDLE_FOR`] for the mailbox selected to change; gives
    /// back whether it did.
    ///
    /// # Errors
    /// When the server does not offer IDLE, or cannot be talked to.
    pub async fn idle(&mut self) -> Result<bool, Error> {
        if !self.offers("IDLE") {
            return Err(Error::Unoffered("IDLE"));
        }
        self.tag += 1;
        let tag = format!("m{}", self.tag);
        self.line.send(format!("{tag} IDLE\r\n").as_bytes()).await?;
        loop {
            match self.read(ANSWER_WITHIN).await? {
                Response::Continue(_) => break,
                Response::Done { outcome, .. } => {
                    return Err(Error::No(
                        outcome.information.as_deref().unwrap_or("").to_owned(),
                    ));
                }
                _ => {}
            }
        }
        let changed = loop {
            match self.read(IDLE_FOR).await {
                Ok(
                    Response::MailboxData(MailboxDatum::Exists(_))
                    | Response::Expunge(_)
                    | Response::Fetch(..)
                    | Response::Vanished { .. },
                ) => break true,
                Ok(Response::Data {
                    status: Status::Bye,
                    ..
                }) => return Err(net::Error::Closed.into()),
                Ok(_) => {}
                Err(Error::Net(net::Error::TimedOut)) => break false,
                Err(error) => return Err(error),
            }
        };
        self.line.send(b"DONE\r\n").await?;
        loop {
            if let Response::Done {
                tag: RequestId(done),
                ..
            } = self.read(ANSWER_WITHIN).await?
                && done == tag
            {
                return Ok(changed);
            }
        }
    }

    pub async fn logout(mut self) {
        match self.run(&[Part::Text("LOGOUT".into())]).await {
            // It says goodbye before it answers.
            Ok(_) | Err(Error::Net(net::Error::Closed)) => {}
            Err(error) => tracing::debug!("logging out of IMAP: {error}"),
        }
        self.line.close().await;
    }
}

enum FrameScan {
    Incomplete,
    Complete { end: usize, max_depth: usize },
}

enum LiteralHeader {
    NotLiteral,
    Incomplete,
    Complete { len: usize, body_start: usize },
}

fn parse_literal_header(buf: &[u8], start: usize) -> LiteralHeader {
    if buf.get(start) != Some(&b'{') {
        return LiteralHeader::NotLiteral;
    }
    let mut i = start + 1;
    let digits_start = i;
    while i < buf.len() && buf[i].is_ascii_digit() {
        i += 1;
    }
    if i == digits_start {
        return if i == buf.len() {
            LiteralHeader::Incomplete
        } else {
            LiteralHeader::NotLiteral
        };
    }
    if i == buf.len() {
        return LiteralHeader::Incomplete;
    }
    if buf[i] == b'+' {
        i += 1;
        if i == buf.len() {
            return LiteralHeader::Incomplete;
        }
    }
    if buf[i] != b'}' {
        return LiteralHeader::NotLiteral;
    }
    let digits_end = if buf[i - 1] == b'+' { i - 1 } else { i };
    let Ok(len) = std::str::from_utf8(&buf[digits_start..digits_end])
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .ok_or(())
    else {
        return LiteralHeader::NotLiteral;
    };
    i += 1;
    if i >= buf.len() {
        return LiteralHeader::Incomplete;
    }
    if buf[i] != b'\r' {
        return LiteralHeader::NotLiteral;
    }
    if i + 1 >= buf.len() {
        return LiteralHeader::Incomplete;
    }
    if buf[i + 1] != b'\n' {
        return LiteralHeader::NotLiteral;
    }
    LiteralHeader::Complete {
        len,
        body_start: i + 2,
    }
}

fn scan_frame(buf: &[u8]) -> FrameScan {
    let mut i = 0;
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    let mut in_quote = false;
    while i < buf.len() {
        if in_quote {
            match buf[i] {
                b'\\' => {
                    if i + 1 >= buf.len() {
                        return FrameScan::Incomplete;
                    }
                    i += 2;
                }
                b'"' => {
                    in_quote = false;
                    i += 1;
                }
                _ => i += 1,
            }
            continue;
        }
        match buf[i] {
            b'"' => {
                in_quote = true;
                i += 1;
            }
            b'(' => {
                depth += 1;
                max_depth = max_depth.max(depth);
                i += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'{' => match parse_literal_header(buf, i) {
                LiteralHeader::Complete { len, body_start } => {
                    let Some(after) = body_start.checked_add(len) else {
                        return FrameScan::Incomplete;
                    };
                    if after > buf.len() {
                        return FrameScan::Incomplete;
                    }
                    i = after;
                }
                LiteralHeader::Incomplete => return FrameScan::Incomplete,
                LiteralHeader::NotLiteral => i += 1,
            },
            b'\r' if i + 1 < buf.len() && buf[i + 1] == b'\n' => {
                return FrameScan::Complete {
                    end: i + 2,
                    max_depth,
                };
            }
            _ => i += 1,
        }
    }
    FrameScan::Incomplete
}

fn balanced_parens_end(frame: &[u8], open: usize) -> Option<usize> {
    if frame.get(open) != Some(&b'(') {
        return None;
    }
    let mut end = open + 1;
    let mut depth = 1usize;
    let mut in_quote = false;
    while end < frame.len() && depth > 0 {
        if in_quote {
            if frame[end] == b'\\' {
                end += 2;
            } else {
                if frame[end] == b'"' {
                    in_quote = false;
                }
                end += 1;
            }
            continue;
        }
        match frame[end] {
            b'"' => {
                in_quote = true;
                end += 1;
            }
            b'(' => {
                depth += 1;
                end += 1;
            }
            b')' => {
                depth -= 1;
                end += 1;
            }
            b'{' => {
                if let LiteralHeader::Complete { len, body_start } =
                    parse_literal_header(frame, end)
                {
                    end = body_start.checked_add(len)?;
                } else {
                    end += 1;
                }
            }
            _ => end += 1,
        }
    }
    (depth == 0).then_some(end)
}

/// Removes a top-level `BODYSTRUCTURE (...)` attribute from an untagged
/// `FETCH` response frame so the rest of the message's headers and flags can
/// still be parsed safely.
fn strip_bodystructure(frame: &[u8]) -> Option<Vec<u8>> {
    const KEYWORD: &[u8] = b"BODYSTRUCTURE";
    let mut i = 0;
    let mut depth = 0usize;
    let mut in_quote = false;
    while i < frame.len() {
        if in_quote {
            if frame[i] == b'\\' {
                i += 2;
            } else {
                if frame[i] == b'"' {
                    in_quote = false;
                }
                i += 1;
            }
            continue;
        }
        if frame[i] == b'"' {
            in_quote = true;
            i += 1;
            continue;
        }
        if frame[i] == b'{'
            && let LiteralHeader::Complete { len, body_start } = parse_literal_header(frame, i)
        {
            i = body_start.checked_add(len)?;
            continue;
        }
        if depth == 1
            && frame
                .get(i..i + KEYWORD.len())
                .is_some_and(|slice| slice.eq_ignore_ascii_case(KEYWORD))
            && i > 0
            && matches!(frame[i - 1], b'(' | b' ')
        {
            let mut val = i + KEYWORD.len();
            while val < frame.len() && frame[val] == b' ' {
                val += 1;
            }
            if let Some(end) = balanced_parens_end(frame, val) {
                let remove_start = if frame[i - 1] == b' ' { i - 1 } else { i };
                let remove_end = if remove_start == i && frame.get(end) == Some(&b' ') {
                    end + 1
                } else {
                    end
                };
                let mut out = Vec::with_capacity(frame.len() - (remove_end - remove_start));
                out.extend_from_slice(&frame[..remove_start]);
                out.extend_from_slice(&frame[remove_end..]);
                return Some(out);
            }
        }
        match frame[i] {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }
    None
}

async fn response(
    line: &mut Line,
    within: Duration,
    most: usize,
) -> Result<Response<'static>, Error> {
    loop {
        if let FrameScan::Complete { end, max_depth } = scan_frame(&line.buffer) {
            if max_depth > MAX_PAREN_DEPTH {
                let frame = &line.buffer[..end];
                if let Some(stripped) = strip_bodystructure(frame)
                    && matches!(
                        scan_frame(&stripped),
                        FrameScan::Complete { max_depth: d, .. } if d <= MAX_PAREN_DEPTH
                    )
                    && let Ok((rest, parsed)) = Response::parse(&stripped)
                    && rest.is_empty()
                {
                    tracing::warn!(
                        depth = max_depth,
                        "IMAP FETCH BODYSTRUCTURE exceeds nesting depth {MAX_PAREN_DEPTH}; skipping structure"
                    );
                    let parsed = parsed.into_owned();
                    line.buffer.drain(..end);
                    return Ok(parsed);
                }
                tracing::warn!(
                    depth = max_depth,
                    "IMAP response exceeds nesting depth {MAX_PAREN_DEPTH}; skipping response"
                );
                line.buffer.drain(..end);
                continue;
            }
            match Response::parse(&line.buffer[..end]) {
                Ok(([], response)) => {
                    let response = response.into_owned();
                    line.buffer.drain(..end);
                    return Ok(response);
                }
                Ok((rest, response)) => {
                    let used = end - rest.len();
                    let response = response.into_owned();
                    line.buffer.drain(..used);
                    return Ok(response);
                }
                Err(_) => {
                    let skipped: Vec<u8> = line.buffer.drain(..end).collect();
                    tracing::debug!(
                        "an IMAP response was not read: {}",
                        String::from_utf8_lossy(&skipped).trim_end()
                    );
                    continue;
                }
            }
        }
        if line.buffer.len() > most {
            return Err(net::Error::ResponseTooLong(most).into());
        }
        line.read_more(within).await?;
    }
}

fn role_of(name: &str, attributes: &[NameAttribute<'_>]) -> Option<&'static str> {
    let by_use = attributes.iter().find_map(|attribute| match attribute {
        NameAttribute::Sent => Some("sent"),
        NameAttribute::Drafts => Some("drafts"),
        NameAttribute::Trash => Some("trash"),
        NameAttribute::Junk => Some("junk"),
        NameAttribute::Archive => Some("archive"),
        _ => None,
    });
    if by_use.is_some() {
        return by_use;
    }
    let last = name
        .rsplit(['/', '.'])
        .next()
        .unwrap_or(name)
        .to_lowercase();
    match last.as_str() {
        _ if name.eq_ignore_ascii_case("INBOX") => Some("inbox"),
        "sent" | "sent items" | "sent messages" | "sent mail" => Some("sent"),
        "drafts" | "draft" => Some("drafts"),
        "trash" | "deleted" | "deleted items" | "deleted messages" | "bin" => Some("trash"),
        "junk" | "spam" | "junk e-mail" | "junk email" => Some("junk"),
        "archive" | "archives" => Some("archive"),
        _ => None,
    }
}

/// A mailbox's name, written in IMAP's modified UTF-7, as it reads.
pub fn decoded_name(name: &str) -> String {
    let mut decoded = String::new();
    let mut rest = name;
    while let Some(start) = rest.find('&') {
        decoded.push_str(&rest[..start]);
        rest = &rest[start + 1..];
        let Some(end) = rest.find('-') else {
            decoded.push('&');
            decoded.push_str(rest);
            return decoded;
        };
        let encoded = &rest[..end];
        rest = &rest[end + 1..];
        if encoded.is_empty() {
            decoded.push('&');
            continue;
        }
        let mut base64 = encoded.replace(',', "/");
        while !base64.len().is_multiple_of(4) {
            base64.push('=');
        }
        let bytes = {
            use base64ct::{Base64, Encoding};
            Base64::decode_vec(&base64).unwrap_or_default()
        };
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        decoded.push_str(&String::from_utf16_lossy(&units));
    }
    decoded.push_str(rest);
    decoded
}

/// `uids` as an IMAP set, runs of them as ranges.
pub fn set_of(uids: &[u32]) -> String {
    let mut sorted = uids.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut set = String::new();
    let mut at = 0;
    while at < sorted.len() {
        let start = sorted[at];
        let mut end = start;
        while at + 1 < sorted.len() && sorted[at + 1] == end + 1 {
            at += 1;
            end = sorted[at];
        }
        if !set.is_empty() {
            set.push(',');
        }
        if start == end {
            set.push_str(&start.to_string());
        } else {
            let _ = write!(set, "{start}:{end}");
        }
        at += 1;
    }
    set
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Error, decoded_name, response, role_of, set_of};
    use crate::net::{self, served};
    use imap_proto::{NameAttribute, Response, Status};

    #[test]
    fn a_response_longer_than_the_most_is_given_up_on() {
        let mut pieces = vec![b"* 1 FETCH (BODY[] {100000}\r\n".to_vec()];
        pieces.extend((0..10).map(|_| vec![b'x'; 8 * 1024]));
        let mut line = served(pieces);
        let read = async_io::block_on(response(&mut line, Duration::from_secs(5), 20_000));
        assert!(
            matches!(read, Err(Error::Net(net::Error::ResponseTooLong(20_000)))),
            "{read:?}"
        );
        assert!(
            line.buffer.len() <= 20_000 + 16 * 1024,
            "{}",
            line.buffer.len()
        );
    }

    #[test]
    fn a_response_not_understood_is_skipped_by_its_line() {
        let mut line = served(vec![
            b"* WEIRD st".to_vec(),
            b"uff\r".to_vec(),
            b"\n* OK one\r\n".to_vec(),
            b"* WEIRD st".to_vec(),
            b"uff\r\n* X\r\n* OK two\r\n".to_vec(),
        ]);
        for told in ["one", "two"] {
            let read = async_io::block_on(response(&mut line, Duration::from_secs(5), 20_000));
            assert!(
                matches!(
                    &read,
                    Ok(Response::Data {
                        status: Status::Ok,
                        outcome,
                    }) if outcome.information.as_deref() == Some(told)
                ),
                "{read:?}"
            );
        }
    }

    #[test]
    fn a_mailbox_name_in_modified_utf7_reads_as_written() {
        assert_eq!(decoded_name("Entw&APw-rfe"), "Entwürfe");
        assert_eq!(decoded_name("&BBIERQQ+BDQETwRJBDgENQ-"), "Входящие");
        assert_eq!(decoded_name("Tom &- Jerry"), "Tom & Jerry");
        assert_eq!(decoded_name("INBOX"), "INBOX");
    }

    #[test]
    fn a_mailbox_is_for_what_its_attribute_says_else_its_name() {
        assert_eq!(role_of("Gesendet", &[NameAttribute::Sent]), Some("sent"));
        assert_eq!(role_of("INBOX", &[]), Some("inbox"));
        assert_eq!(role_of("INBOX.Spam", &[]), Some("junk"));
        assert_eq!(role_of("Projects", &[]), None);
    }

    #[test]
    fn uids_are_written_as_runs() {
        assert_eq!(set_of(&[5, 1, 2, 3, 9, 10]), "1:3,5,9:10");
        assert_eq!(set_of(&[]), "");
    }

    #[test]
    fn deeply_nested_bodystructure_is_skipped_and_batch_continues() {
        let deep = format!(
            "{}\"text\" \"plain\" NIL NIL NIL \"7bit\" 0 0{}",
            "(".repeat(80),
            ")".repeat(80)
        );
        let first =
            format!("* 1 FETCH (UID 101 FLAGS (\\Seen) RFC822.SIZE 42 BODYSTRUCTURE {deep})\r\n");
        let second = b"* 2 FETCH (UID 102 FLAGS () RFC822.SIZE 99 BODYSTRUCTURE (\"text\" \"plain\" NIL NIL NIL \"7bit\" 5 1))\r\n";
        let mut line = served(vec![first.into_bytes(), second.to_vec()]);

        let r1 = async_io::block_on(response(&mut line, Duration::from_secs(5), 256 * 1024))
            .expect("first fetch parsed without BODYSTRUCTURE");
        let Response::Fetch(_, attrs1) = r1 else {
            panic!("expected Fetch, got {r1:?}");
        };
        assert!(
            attrs1
                .iter()
                .any(|attr| matches!(attr, imap_proto::AttributeValue::Uid(101)))
        );
        assert!(
            attrs1
                .iter()
                .all(|attr| !matches!(attr, imap_proto::AttributeValue::BodyStructure(_)))
        );

        let r2 = async_io::block_on(response(&mut line, Duration::from_secs(5), 256 * 1024))
            .expect("second fetch in batch still parsed");
        let Response::Fetch(_, attrs2) = r2 else {
            panic!("expected Fetch, got {r2:?}");
        };
        assert!(
            attrs2
                .iter()
                .any(|attr| matches!(attr, imap_proto::AttributeValue::Uid(102)))
        );
        assert!(
            attrs2
                .iter()
                .any(|attr| matches!(attr, imap_proto::AttributeValue::BodyStructure(_)))
        );
    }

    #[test]
    fn parens_inside_literals_do_not_trigger_nesting_cap() {
        let payload = format!("Subject: {}\r\n", "(".repeat(100));
        let frame = format!(
            "* 1 FETCH (UID 7 BODY[HEADER.FIELDS (SUBJECT)] {{{}}}\r\n{payload})\r\n",
            payload.len()
        );
        let mut line = served(vec![frame.into_bytes()]);
        let parsed = async_io::block_on(response(&mut line, Duration::from_secs(5), 256 * 1024))
            .expect("literal with many parens parses normally");
        assert!(matches!(parsed, Response::Fetch(1, _)));
    }
}
