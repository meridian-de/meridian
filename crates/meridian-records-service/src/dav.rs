//! `CardDAV` and `CalDAV`, as the records service syncs with a server: finding
//! an account's address books and calendars, telling what changed in one
//! since the last sync, reading items and sending them back.

use std::{cell::RefCell, collections::HashMap, fmt::Write as _, rc::Rc};

use glib::{Uri, UriFlags, translate::IntoGlib};
use soup::prelude::*;

use crate::store::{Found, Kind};

const DAV: &str = "DAV:";
const CARDDAV: &str = "urn:ietf:params:xml:ns:carddav";
const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
const APPLE: &str = "http://apple.com/ns/ical/";
const CALENDARSERVER: &str = "http://calendarserver.org/ns/";
const MOST_REDIRECTS: usize = 5;
const BATCH: usize = 50;
/// Seconds a request may take.
const TIMEOUT: u32 = 60;

/// Why the server could not be synced with.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Http(#[from] glib::Error),
    #[error("{0} is not an address the server can be reached at")]
    Url(String),
    #[error("the server did not take the user name and password")]
    Refused,
    #[error("the server answered {method} {url} with {status}")]
    Status {
        method: &'static str,
        url: String,
        status: u32,
    },
    #[error("the server answered {url} with what is not WebDAV: {why}")]
    Xml { url: String, why: String },
    #[error("no address books or calendars were found at {0}")]
    NothingFound(String),
}

struct Reply {
    status: u32,
    url: Uri,
    body: Vec<u8>,
    etag: Option<String>,
}

impl Reply {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Resource {
    href: String,
    gone: bool,
    etag: Option<String>,
    name: Option<String>,
    color: Option<String>,
    types: Vec<(String, String)>,
    components: Vec<String>,
    data: Option<String>,
    token: Option<String>,
    ctag: Option<String>,
    links: HashMap<&'static str, Vec<String>>,
}

impl Resource {
    fn is(&self, namespace: &str, name: &str) -> bool {
        self.types
            .iter()
            .any(|(found, local)| found == namespace && local == name)
    }
}

#[derive(Debug, Default)]
struct Multistatus {
    resources: Vec<Resource>,
    token: Option<String>,
}

/// What changed in a collection since a sync token.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Items added or changed, with their versions.
    pub changed: Vec<(String, Option<String>)>,
    pub gone: Vec<String>,
    pub token: Option<String>,
}

/// How a collection stands now.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Standing {
    pub token: Option<String>,
    pub ctag: Option<String>,
}

/// What an item is sent over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over<'a> {
    /// Nothing: it is new, and refused if the place is taken.
    Nothing,
    /// The version it was changed from, and refused if it changed since.
    Version(&'a str),
    /// Whatever is there, the version it was changed from never told.
    Anything,
}

/// What came of sending an item.
#[derive(Debug, PartialEq, Eq)]
pub enum Sent {
    /// Kept, at the version given if the server told it.
    Kept(Option<String>),
    /// Changed on the server, or there already, since the version sent was
    /// read.
    Conflict,
}

/// A server, asked as one user.
pub struct Dav {
    session: soup::Session,
    user: String,
    password: String,
}

impl Dav {
    pub fn new(user: &str, password: &str) -> Self {
        let session = soup::Session::new();
        session.set_timeout(TIMEOUT);
        session.set_user_agent(concat!("meridian-records/", env!("CARGO_PKG_VERSION")));
        Self {
            session,
            user: user.to_owned(),
            password: password.to_owned(),
        }
    }

    async fn send(
        &self,
        method: &'static str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<(&str, &str)>,
    ) -> Result<Reply, Error> {
        let mut url = Uri::parse(url, UriFlags::ENCODED).map_err(|_| Error::Url(url.to_owned()))?;
        let mut answered_challenge = false;
        for _ in 0..=MOST_REDIRECTS + 1 {
            let message = soup::Message::from_uri(method, &url);
            message.set_flags(soup::MessageFlags::NO_REDIRECT);
            let challenge: Rc<RefCell<Option<soup::Auth>>> = Rc::default();
            let challenged = Rc::clone(&challenge);
            message.connect_authenticate(move |_, auth, _| {
                challenged.replace(Some(auth.clone()));
                false
            });
            if let Some(sent) = message.request_headers() {
                for (name, value) in headers {
                    sent.append(name, value);
                }
            }
            if let Some((content_type, body)) = body {
                message.set_request_body_from_bytes(
                    Some(content_type),
                    Some(&glib::Bytes::from(body.as_bytes())),
                );
            }
            let read = self
                .session
                .send_and_read_future(&message, glib::Priority::DEFAULT)
                .await?;
            let status = u32::try_from(message.status().into_glib()).unwrap_or(0);
            let answered = message.response_headers();
            let location = answered
                .as_ref()
                .and_then(|headers| headers.one("Location"));
            if matches!(status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = location
            {
                url = url
                    .parse_relative(&location, UriFlags::ENCODED)
                    .map_err(|_| Error::Url(location.to_string()))?;
                continue;
            }
            if status == 401 {
                let auth = challenge.take();
                let manager = self
                    .session
                    .feature(soup::AuthManager::static_type())
                    .and_then(|feature| feature.downcast::<soup::AuthManager>().ok());
                match (answered_challenge, auth, manager) {
                    (false, Some(auth), Some(manager)) => {
                        auth.authenticate(&self.user, &self.password);
                        manager.use_auth(&url, &auth);
                        answered_challenge = true;
                        continue;
                    }
                    _ => return Err(Error::Refused),
                }
            }
            return Ok(Reply {
                status,
                url,
                body: read.to_vec(),
                etag: answered
                    .and_then(|headers| headers.one("ETag"))
                    .map(String::from),
            });
        }
        Err(Error::Status {
            method,
            url: url.to_str().to_string(),
            status: 310,
        })
    }

    async fn multistatus(
        &self,
        method: &'static str,
        url: &str,
        depth: &str,
        body: &str,
    ) -> Result<(Reply, Multistatus), Error> {
        let reply = self
            .send(
                method,
                url,
                &[("Depth", depth)],
                Some(("application/xml; charset=utf-8", body)),
            )
            .await?;
        if reply.status != 207 {
            return Err(Error::Status {
                method,
                url: reply.url.to_str().to_string(),
                status: reply.status,
            });
        }
        let parsed = parse(&reply.url, &reply.body).map_err(|why| Error::Xml {
            url: reply.url.to_str().to_string(),
            why,
        })?;
        Ok((reply, parsed))
    }

    /// The address books and calendars of the account at `url`: found
    /// through its principal, as the server tells it at `url` or at the
    /// well-known addresses, or `url` taken for the place they are in.
    pub async fn discover(&self, url: &str) -> Result<Vec<Found>, Error> {
        let base = with_scheme(url);
        let mut found = Vec::new();
        for (service, home, namespace) in [
            ("carddav", "addressbook-home-set", CARDDAV),
            ("caldav", "calendar-home-set", CALDAV),
        ] {
            let homes = self.homes(&base, service, home, namespace).await?;
            for home in homes {
                match self.listed(&home).await {
                    Ok(listed) => found.extend(listed),
                    Err(Error::Refused) => return Err(Error::Refused),
                    Err(error) => tracing::debug!("{home} lists nothing: {error}"),
                }
            }
        }
        found.sort_by(|a, b| a.url.cmp(&b.url));
        found.dedup_by(|a, b| a.url == b.url && a.kind == b.kind);
        if found.is_empty() {
            return Err(Error::NothingFound(base));
        }
        Ok(found)
    }

    async fn homes(
        &self,
        base: &str,
        service: &str,
        home: &'static str,
        namespace: &str,
    ) -> Result<Vec<String>, Error> {
        let asked = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><propfind xmlns="DAV:" xmlns:h="{namespace}"><prop><current-user-principal/><h:{home}/></prop></propfind>"#
        );
        let well_known = Uri::parse(base, UriFlags::ENCODED)
            .and_then(|uri| {
                uri.parse_relative(&format!("/.well-known/{service}"), UriFlags::ENCODED)
            })
            .map(|uri| uri.to_str().to_string());
        for candidate in std::iter::once(base.to_owned()).chain(well_known.ok()) {
            let listed = match self.multistatus("PROPFIND", &candidate, "0", &asked).await {
                Ok((_, listed)) => listed,
                Err(Error::Refused) => return Err(Error::Refused),
                Err(error) => {
                    tracing::debug!("{candidate} tells no principal: {error}");
                    continue;
                }
            };
            let Some(resource) = listed.resources.into_iter().next() else {
                continue;
            };
            if let Some(homes) = resource.links.get(home).filter(|homes| !homes.is_empty()) {
                return Ok(homes.clone());
            }
            let Some(principal) = resource
                .links
                .get("current-user-principal")
                .and_then(|principals| principals.first())
            else {
                continue;
            };
            match self.multistatus("PROPFIND", principal, "0", &asked).await {
                Ok((_, listed)) => {
                    if let Some(homes) = listed
                        .resources
                        .into_iter()
                        .find_map(|resource| resource.links.get(home).cloned())
                        .filter(|homes| !homes.is_empty())
                    {
                        return Ok(homes);
                    }
                }
                Err(Error::Refused) => return Err(Error::Refused),
                Err(error) => tracing::debug!("principal {principal} tells no home: {error}"),
            }
        }
        Ok(vec![base.to_owned()])
    }

    async fn listed(&self, home: &str) -> Result<Vec<Found>, Error> {
        let asked = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><propfind xmlns="DAV:" xmlns:c="{CALDAV}" xmlns:a="{APPLE}"><prop><resourcetype/><displayname/><a:calendar-color/><c:supported-calendar-component-set/></prop></propfind>"#
        );
        let (_, listed) = self.multistatus("PROPFIND", home, "1", &asked).await?;
        Ok(listed
            .resources
            .into_iter()
            .filter_map(|resource| {
                let kind = if resource.is(CARDDAV, "addressbook") {
                    Kind::Book
                } else if resource.is(CALDAV, "calendar")
                    && (resource.components.is_empty()
                        || resource
                            .components
                            .iter()
                            .any(|component| component == "VEVENT" || component == "VTODO"))
                {
                    Kind::Calendar
                } else {
                    return None;
                };
                let name = resource
                    .name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| last_segment(&resource.href));
                Some(Found {
                    kind,
                    url: resource.href,
                    name,
                    color: resource.color.unwrap_or_default(),
                })
            })
            .collect())
    }

    /// The sync token and tag `collection` stands at now.
    pub async fn standing(&self, collection: &str) -> Result<Standing, Error> {
        let asked = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><propfind xmlns="DAV:" xmlns:s="{CALENDARSERVER}"><prop><sync-token/><s:getctag/></prop></propfind>"#
        );
        let (_, listed) = self
            .multistatus("PROPFIND", collection, "0", &asked)
            .await?;
        let resource = listed.resources.into_iter().next().unwrap_or_default();
        Ok(Standing {
            token: resource.token,
            ctag: resource.ctag,
        })
    }

    /// What changed in `collection` since `token`.
    pub async fn changes(&self, collection: &str, token: &str) -> Result<Changes, Error> {
        let asked = format!(
            r#"<?xml version="1.0" encoding="utf-8"?><sync-collection xmlns="DAV:"><sync-token>{}</sync-token><sync-level>1</sync-level><prop><getetag/></prop></sync-collection>"#,
            escaped(token)
        );
        let (reply, listed) = self.multistatus("REPORT", collection, "0", &asked).await?;
        let mut changes = Changes {
            token: listed.token,
            ..Changes::default()
        };
        for resource in listed.resources {
            if same_place(&resource.href, &reply.url) {
                continue;
            }
            if resource.gone {
                changes.gone.push(resource.href);
            } else {
                changes.changed.push((resource.href, resource.etag));
            }
        }
        Ok(changes)
    }

    /// Every item of `collection`, with its version.
    pub async fn versions(&self, collection: &str) -> Result<Vec<(String, Option<String>)>, Error> {
        let asked = r#"<?xml version="1.0" encoding="utf-8"?><propfind xmlns="DAV:"><prop><getetag/><resourcetype/></prop></propfind>"#;
        let (reply, listed) = self.multistatus("PROPFIND", collection, "1", asked).await?;
        Ok(listed
            .resources
            .into_iter()
            .filter(|resource| {
                !resource.gone
                    && !resource.is(DAV, "collection")
                    && !same_place(&resource.href, &reply.url)
            })
            .map(|resource| (resource.href, resource.etag))
            .collect())
    }

    /// The items at `hrefs` of `collection`, each with its version and
    /// text; those gone meanwhile are left out.
    pub async fn fetch(
        &self,
        kind: Kind,
        collection: &str,
        hrefs: &[String],
    ) -> Result<Vec<(String, Option<String>, String)>, Error> {
        let (report, namespace, data) = match kind {
            Kind::Book => ("addressbook-multiget", CARDDAV, "address-data"),
            Kind::Calendar => ("calendar-multiget", CALDAV, "calendar-data"),
        };
        let mut found = Vec::new();
        for batch in hrefs.chunks(BATCH) {
            let mut wanted = String::new();
            for href in batch {
                let _ = write!(wanted, "<d:href>{}</d:href>", escaped(&path_of(href)));
            }
            let asked = format!(
                r#"<?xml version="1.0" encoding="utf-8"?><x:{report} xmlns:d="DAV:" xmlns:x="{namespace}"><d:prop><d:getetag/><x:{data}/></d:prop>{wanted}</x:{report}>"#
            );
            let (_, listed) = self.multistatus("REPORT", collection, "1", &asked).await?;
            for resource in listed.resources {
                if let (false, Some(text)) = (resource.gone, resource.data) {
                    found.push((resource.href, resource.etag, text));
                }
            }
        }
        Ok(found)
    }

    /// Sends `text` to `href`, over what `over` says.
    pub async fn put(
        &self,
        kind: Kind,
        href: &str,
        text: &str,
        over: Over<'_>,
    ) -> Result<Sent, Error> {
        let content_type = match kind {
            Kind::Book => "text/vcard; charset=utf-8",
            Kind::Calendar => "text/calendar; charset=utf-8",
        };
        let condition: Vec<(&str, &str)> = match over {
            Over::Nothing => vec![("If-None-Match", "*")],
            Over::Version(etag) => vec![("If-Match", etag)],
            Over::Anything => Vec::new(),
        };
        let reply = self
            .send("PUT", href, &condition, Some((content_type, text)))
            .await?;
        match reply.status {
            412 => Ok(Sent::Conflict),
            _ if reply.ok() => Ok(Sent::Kept(reply.etag)),
            status => Err(Error::Status {
                method: "PUT",
                url: href.to_owned(),
                status,
            }),
        }
    }

    /// Takes `href` off the server, unless it changed since version `etag`
    /// was read; one gone already is no matter.
    pub async fn delete(&self, href: &str, etag: Option<&str>) -> Result<(), Error> {
        let headers: Vec<(&str, &str)> = etag.map(|etag| ("If-Match", etag)).into_iter().collect();
        let reply = self.send("DELETE", href, &headers, None).await?;
        match reply.status {
            404 | 410 | 412 => Ok(()),
            _ if reply.ok() => Ok(()),
            status => Err(Error::Status {
                method: "DELETE",
                url: href.to_owned(),
                status,
            }),
        }
    }
}

/// `url` with `https://` before it when it names no scheme.
pub fn with_scheme(url: &str) -> String {
    let url = url.trim();
    if url.contains("://") {
        url.to_owned()
    } else {
        format!("https://{url}")
    }
}

fn path_of(href: &str) -> String {
    Uri::parse(href, UriFlags::ENCODED)
        .map_or_else(|_| href.to_owned(), |uri| uri.path().to_string())
}

fn same_place(href: &str, url: &Uri) -> bool {
    path_of(href).trim_end_matches('/') == url.path().trim_end_matches('/')
}

fn last_segment(href: &str) -> String {
    let path = path_of(href);
    let segment = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    glib::Uri::unescape_string(segment, None::<&str>)
        .map_or_else(|| segment.to_owned(), String::from)
}

/// `text` as XML character data.
pub fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn parse(url: &Uri, body: &[u8]) -> Result<Multistatus, String> {
    let text = std::str::from_utf8(body).map_err(|error| error.to_string())?;
    let document = roxmltree::Document::parse(text).map_err(|error| error.to_string())?;
    let root = document.root_element();
    if !named(root, DAV, "multistatus") {
        return Err(format!("the answer is {}", root.tag_name().name()));
    }
    let whole = |href: &str| -> String {
        url.parse_relative(href.trim(), UriFlags::ENCODED)
            .map_or_else(|_| href.trim().to_owned(), |uri| uri.to_str().to_string())
    };
    let mut parsed = Multistatus::default();
    for node in root.children().filter(roxmltree::Node::is_element) {
        if named(node, DAV, "sync-token") {
            parsed.token = node.text().map(|token| token.trim().to_owned());
            continue;
        }
        if !named(node, DAV, "response") {
            continue;
        }
        let Some(href) = child(node, DAV, "href").and_then(|href| href.text()) else {
            continue;
        };
        let mut resource = Resource {
            href: whole(href),
            gone: child(node, DAV, "status")
                .and_then(|status| status.text())
                .is_some_and(|status| status_of(status) == Some(404)),
            ..Resource::default()
        };
        for propstat in node
            .children()
            .filter(|child| named(*child, DAV, "propstat"))
        {
            let fine = child(propstat, DAV, "status")
                .and_then(|status| status.text())
                .and_then(status_of)
                .is_none_or(|status| (200..300).contains(&status));
            let Some(prop) = child(propstat, DAV, "prop").filter(|_| fine) else {
                continue;
            };
            for property in prop.children().filter(roxmltree::Node::is_element) {
                let text = || property.text().map(|text| text.trim().to_owned());
                let tag = property.tag_name();
                match (tag.namespace().unwrap_or(""), tag.name()) {
                    (DAV, "getetag") => resource.etag = text(),
                    (DAV, "displayname") => resource.name = text(),
                    (DAV, "sync-token") => resource.token = text(),
                    (CALENDARSERVER, "getctag") => resource.ctag = text(),
                    (APPLE, "calendar-color") => resource.color = text(),
                    (DAV, "resourcetype") => {
                        resource.types = property
                            .children()
                            .filter(roxmltree::Node::is_element)
                            .map(|kind| {
                                let tag = kind.tag_name();
                                (
                                    tag.namespace().unwrap_or("").to_owned(),
                                    tag.name().to_owned(),
                                )
                            })
                            .collect();
                    }
                    (CALDAV, "supported-calendar-component-set") => {
                        resource.components = property
                            .children()
                            .filter(|component| named(*component, CALDAV, "comp"))
                            .filter_map(|component| component.attribute("name"))
                            .map(str::to_ascii_uppercase)
                            .collect();
                    }
                    (CARDDAV, "address-data") | (CALDAV, "calendar-data") => {
                        resource.data = property.text().map(str::to_owned);
                    }
                    (namespace, name) => {
                        let link = match (namespace, name) {
                            (DAV, "current-user-principal") => "current-user-principal",
                            (CARDDAV, "addressbook-home-set") => "addressbook-home-set",
                            (CALDAV, "calendar-home-set") => "calendar-home-set",
                            _ => continue,
                        };
                        let hrefs = property
                            .children()
                            .filter(|href| named(*href, DAV, "href"))
                            .filter_map(|href| href.text())
                            .map(whole)
                            .collect();
                        resource.links.insert(link, hrefs);
                    }
                }
            }
        }
        parsed.resources.push(resource);
    }
    Ok(parsed)
}

fn named(node: roxmltree::Node, namespace: &str, name: &str) -> bool {
    node.is_element()
        && node.tag_name().name() == name
        && node.tag_name().namespace() == Some(namespace)
}

fn child<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    namespace: &str,
    name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    node.children().find(|child| named(*child, namespace, name))
}

fn status_of(line: &str) -> Option<u32> {
    line.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(url: &str) -> Uri {
        Uri::parse(url, UriFlags::ENCODED).unwrap()
    }

    #[test]
    fn a_home_listing_tells_its_collections_by_kind() {
        let body = br#"<?xml version="1.0"?>
<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:k="urn:ietf:params:xml:ns:carddav" xmlns:a="http://apple.com/ns/ical/">
  <d:response><d:href>/dav/ada/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
  </d:response>
  <d:response><d:href>/dav/ada/work/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Work</d:displayname><a:calendar-color>#3584e4ff</a:calendar-color>
      <c:supported-calendar-component-set><c:comp name="VEVENT"/></c:supported-calendar-component-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
    <d:propstat><d:prop><d:getctag/></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>
  </d:response>
  <d:response><d:href>/dav/ada/people%20book/</d:href>
    <d:propstat><d:prop><d:resourcetype><d:collection/><k:addressbook/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>
  </d:response>
</d:multistatus>"#;
        let parsed = parse(&at("https://example.org/dav/ada/"), body).unwrap();
        let [home, work, book] = parsed.resources.as_slice() else {
            panic!("three resources");
        };
        assert!(home.is(DAV, "collection") && !home.is(CALDAV, "calendar"));
        assert_eq!(work.href, "https://example.org/dav/ada/work/");
        assert!(work.is(CALDAV, "calendar"));
        assert_eq!(work.name.as_deref(), Some("Work"));
        assert_eq!(work.color.as_deref(), Some("#3584e4ff"));
        assert_eq!(work.components, ["VEVENT"]);
        assert!(book.is(CARDDAV, "addressbook"));
        assert_eq!(last_segment(&book.href), "people book");
    }

    #[test]
    fn a_sync_report_tells_what_changed_and_what_went() {
        let body = br#"<multistatus xmlns="DAV:">
  <response><href>/cal/a.ics</href><propstat><prop><getetag>"2"</getetag></prop><status>HTTP/1.1 200 OK</status></propstat></response>
  <response><href>/cal/b.ics</href><status>HTTP/1.1 404 Not Found</status></response>
  <sync-token>http://example.org/sync/7</sync-token>
</multistatus>"#;
        let parsed = parse(&at("http://example.org/cal/"), body).unwrap();
        assert_eq!(parsed.token.as_deref(), Some("http://example.org/sync/7"));
        assert_eq!(parsed.resources[0].etag.as_deref(), Some("\"2\""));
        assert!(!parsed.resources[0].gone && parsed.resources[1].gone);
    }

    #[test]
    fn a_principal_points_at_its_homes() {
        let body = br#"<d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav">
  <d:response><d:href>/</d:href><d:propstat><d:prop>
    <d:current-user-principal><d:href>/principals/ada/</d:href></d:current-user-principal>
    <c:calendar-home-set><d:href>https://cal.example.org/ada/</d:href></c:calendar-home-set>
  </d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>
</d:multistatus>"#;
        let parsed = parse(&at("https://example.org/"), body).unwrap();
        let links = &parsed.resources[0].links;
        assert_eq!(
            links["current-user-principal"],
            ["https://example.org/principals/ada/"]
        );
        assert_eq!(links["calendar-home-set"], ["https://cal.example.org/ada/"]);
        assert!(parse(&at("https://example.org/"), b"<html/>").is_err());
        assert_eq!(with_scheme(" dav.example.org "), "https://dav.example.org");
    }
}
