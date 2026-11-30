//! `CardDAV` and `CalDAV`, as the records service syncs with a server: finding
//! an account's address books and calendars, telling what changed in one
//! since the last sync, reading items and sending them back.

use std::{cell::RefCell, collections::HashMap, fmt::Write as _, time::Duration};

use base64ct::Encoding as _;
use url::Url;

use crate::store::{Found, Kind};

const DAV: &str = "DAV:";
const CARDDAV: &str = "urn:ietf:params:xml:ns:carddav";
const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
const APPLE: &str = "http://apple.com/ns/ical/";
const CALENDARSERVER: &str = "http://calendarserver.org/ns/";
const MOST_REDIRECTS: usize = 5;
/// The most of an answer read, far past any real address book or
/// calendar, so a server cannot send without end.
const MOST_BODY_BYTES: u64 = 256 * 1024 * 1024;
/// The most XML nodes parsed from a server answer (~66 bytes a node,
/// around 280 MB at most, far above a large address book's multistatus).
pub(crate) const MOST_XML_NODES: u32 = 1 << 22;
const BATCH: usize = 50;
const TIMEOUT: Duration = Duration::from_mins(1);

/// Why the server could not be synced with.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Http(#[from] ureq::Error),
    #[error("{0} is not an address the server can be reached at")]
    Url(String),
    #[error("the server did not take the user name and password")]
    Refused,
    #[error("the server sent the request on to {0}, which is not encrypted")]
    Insecure(String),
    #[error("refused to send credentials to {0}, outside the account's server")]
    CrossOriginAuth(String),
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
    url: Url,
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
    agent: ureq::Agent,
    user: String,
    password: String,
    allow_insecure: bool,
    allowed_origins: RefCell<Vec<String>>,
    login: RefCell<Option<(String, Login)>>,
}

enum Login {
    Basic,
    Digest(Box<digest_auth::WwwAuthenticateHeader>),
}

struct Answered {
    status: u32,
    location: Option<String>,
    challenges: Vec<String>,
    etag: Option<String>,
    body: Vec<u8>,
}

impl Dav {
    pub fn new(url: &str, user: &str, password: &str, allow_insecure: bool) -> Self {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .build();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .max_redirects(0)
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .user_agent(concat!("meridian-records/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build()
            .new_agent();
        let mut allowed_origins = Vec::new();
        if let Ok(parsed) = Url::parse(&with_scheme(url)) {
            allowed_origins.push(origin(&parsed));
        }
        Self {
            agent,
            user: user.to_owned(),
            password: password.to_owned(),
            allow_insecure,
            allowed_origins: RefCell::new(allowed_origins),
            login: RefCell::default(),
        }
    }

    fn origin_allowed(&self, url: &Url) -> bool {
        let target = origin(url);
        self.allowed_origins
            .borrow()
            .iter()
            .any(|allowed| allowed == &target)
    }

    fn allow_origin(&self, url: &Url) {
        let target = origin(url);
        let mut allowed = self.allowed_origins.borrow_mut();
        if !allowed.contains(&target) {
            allowed.push(target);
        }
    }

    async fn send(
        &self,
        method: &'static str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<(&str, &str)>,
    ) -> Result<Reply, Error> {
        self.send_request(method, url, headers, body, false).await
    }

    async fn send_request(
        &self,
        method: &'static str,
        url: &str,
        headers: &[(&str, &str)],
        body: Option<(&str, &str)>,
        allow_redirect_origins: bool,
    ) -> Result<Reply, Error> {
        let mut url = Url::parse(url).map_err(|_| Error::Url(url.to_owned()))?;
        let mut answered_challenge = false;
        for _ in 0..=MOST_REDIRECTS + 1 {
            if !self.allow_insecure && is_insecure_url(url.as_str()) {
                return Err(Error::Insecure(url.to_string()));
            }
            let mut request = ureq::http::Request::builder()
                .method(method)
                .uri(url.as_str());
            for (name, value) in headers {
                request = request.header(*name, *value);
            }
            if let Some(authorization) = self.authorization(method, &url, body) {
                request = request.header("Authorization", authorization);
            }
            let agent = self.agent.clone();
            let answered = if let Some((content_type, body)) = body {
                let request = request
                    .header("Content-Type", content_type)
                    .body(body.as_bytes().to_vec())
                    .map_err(|_| Error::Url(url.to_string()))?;
                blocking::unblock(move || answer(&agent, request)).await
            } else {
                let request = request.body(()).map_err(|_| Error::Url(url.to_string()))?;
                blocking::unblock(move || answer(&agent, request)).await
            }?;
            if matches!(answered.status, 301 | 302 | 303 | 307 | 308)
                && let Some(location) = &answered.location
            {
                let from_allowed = self.origin_allowed(&url);
                url = redirected(&url, location)?;
                if allow_redirect_origins && from_allowed {
                    self.allow_origin(&url);
                }
                continue;
            }
            if answered.status == 401 {
                if !self.origin_allowed(&url) {
                    return Err(Error::CrossOriginAuth(url.to_string()));
                }
                match (answered_challenge, login_asked(&answered.challenges)) {
                    (false, Some(login)) => {
                        self.login.replace(Some((origin(&url), login)));
                        answered_challenge = true;
                        continue;
                    }
                    _ => return Err(Error::Refused),
                }
            }
            return Ok(Reply {
                status: answered.status,
                url,
                body: answered.body,
                etag: answered.etag,
            });
        }
        Err(Error::Status {
            method,
            url: url.to_string(),
            status: 310,
        })
    }

    fn authorization(&self, method: &str, url: &Url, body: Option<(&str, &str)>) -> Option<String> {
        let mut login = self.login.borrow_mut();
        let (at, login) = login.as_mut()?;
        if *at != origin(url) {
            return None;
        }
        Some(match login {
            Login::Basic => {
                let pair = format!("{}:{}", self.user, self.password);
                format!("Basic {}", base64ct::Base64::encode_string(pair.as_bytes()))
            }
            Login::Digest(asked) => {
                let mut place = url.path().to_owned();
                if let Some(query) = url.query() {
                    place.push('?');
                    place.push_str(query);
                }
                let context = digest_auth::AuthContext::new_with_method(
                    self.user.as_str(),
                    self.password.as_str(),
                    place,
                    body.map(|(_, body)| body.as_bytes()),
                    digest_auth::HttpMethod::from(method),
                );
                asked.respond(&context).ok()?.to_header_string()
            }
        })
    }

    async fn multistatus(
        &self,
        method: &'static str,
        url: &str,
        depth: &str,
        body: &str,
    ) -> Result<(Reply, Multistatus), Error> {
        self.multistatus_request(method, url, depth, body, false)
            .await
    }

    async fn multistatus_request(
        &self,
        method: &'static str,
        url: &str,
        depth: &str,
        body: &str,
        allow_redirect_origins: bool,
    ) -> Result<(Reply, Multistatus), Error> {
        let reply = self
            .send_request(
                method,
                url,
                &[("Depth", depth)],
                Some(("application/xml; charset=utf-8", body)),
                allow_redirect_origins,
            )
            .await?;
        if reply.status != 207 {
            return Err(Error::Status {
                method,
                url: reply.url.to_string(),
                status: reply.status,
            });
        }
        let parsed = parse(&reply.url, &reply.body)?;
        Ok((reply, parsed))
    }

    /// The address books and calendars of the account at `url`: found
    /// through its principal, as the server tells it at `url` or at the
    /// well-known addresses, or `url` taken for the place they are in.
    pub async fn discover(&self, url: &str) -> Result<Vec<Found>, Error> {
        let base = with_scheme(url);
        if let Ok(parsed) = Url::parse(&base) {
            self.allow_origin(&parsed);
        }
        let mut found = Vec::new();
        for (service, home, namespace) in [
            ("carddav", "addressbook-home-set", CARDDAV),
            ("caldav", "calendar-home-set", CALDAV),
        ] {
            let homes = self.homes(&base, service, home, namespace).await?;
            for home in homes {
                match self.listed(&home).await {
                    Ok(listed) => found.extend(listed),
                    Err(
                        error @ (Error::Refused | Error::Insecure(_) | Error::CrossOriginAuth(_)),
                    ) => return Err(error),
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
        let well_known = Url::parse(base)
            .and_then(|url| url.join(&format!("/.well-known/{service}")))
            .map(String::from);
        for candidate in std::iter::once(base.to_owned()).chain(well_known.ok()) {
            let listed = match self
                .multistatus_request("PROPFIND", &candidate, "0", &asked, true)
                .await
            {
                Ok((_, listed)) => listed,
                Err(error @ (Error::Refused | Error::Insecure(_) | Error::CrossOriginAuth(_))) => {
                    return Err(error);
                }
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
                Err(error @ (Error::Refused | Error::Insecure(_) | Error::CrossOriginAuth(_))) => {
                    return Err(error);
                }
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

/// Whether `url` uses plain `http://` to a host other than loopback.
pub fn is_insecure_url(url: &str) -> bool {
    let Ok(parsed) = Url::parse(&with_scheme(url)) else {
        return false;
    };
    if parsed.scheme() != "http" {
        return false;
    }
    !match parsed.host() {
        Some(url::Host::Domain(host)) => {
            host.eq_ignore_ascii_case("localhost")
                || host.to_ascii_lowercase().ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn path_of(href: &str) -> String {
    Url::parse(href).map_or_else(|_| href.to_owned(), |url| url.path().to_owned())
}

fn same_place(href: &str, url: &Url) -> bool {
    path_of(href).trim_end_matches('/') == url.path().trim_end_matches('/')
}

fn last_segment(href: &str) -> String {
    let path = path_of(href);
    let segment = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    percent_encoding::percent_decode_str(segment)
        .decode_utf8()
        .map_or_else(|_| segment.to_owned(), String::from)
}

/// `text` as XML character data.
pub fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Parses XML from a server with a node limit so a malicious answer cannot
/// exhaust memory.
pub(crate) fn parse_xml(text: &str) -> Result<roxmltree::Document<'_>, roxmltree::Error> {
    roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            nodes_limit: MOST_XML_NODES,
            ..roxmltree::ParsingOptions::default()
        },
    )
}

fn xml_error(url: &Url, why: impl std::fmt::Display) -> Error {
    Error::Xml {
        url: url.to_string(),
        why: why.to_string(),
    }
}

fn parse(url: &Url, body: &[u8]) -> Result<Multistatus, Error> {
    let text = std::str::from_utf8(body).map_err(|error| xml_error(url, error))?;
    let document = parse_xml(text).map_err(|error| xml_error(url, error))?;
    let root = document.root_element();
    if !named(root, DAV, "multistatus") {
        return Err(xml_error(
            url,
            format!("the answer is {}", root.tag_name().name()),
        ));
    }
    let whole = |href: &str| -> String {
        url.join(href.trim())
            .map_or_else(|_| href.trim().to_owned(), String::from)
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

fn answer(
    agent: &ureq::Agent,
    request: ureq::http::Request<impl ureq::AsSendBody>,
) -> Result<Answered, ureq::Error> {
    let mut response = agent.run(request)?;
    let headers = response.headers();
    let text = |value: &ureq::http::HeaderValue| value.to_str().ok().map(str::to_owned);
    let location = headers.get("Location").and_then(text);
    let etag = headers.get("ETag").and_then(text);
    let challenges = headers
        .get_all("WWW-Authenticate")
        .iter()
        .filter_map(text)
        .collect();
    let status = u32::from(response.status().as_u16());
    let body = read_whole(response.body_mut(), MOST_BODY_BYTES)?;
    Ok(Answered {
        status,
        location,
        challenges,
        etag,
        body,
    })
}

fn read_whole(body: &mut ureq::Body, most: u64) -> Result<Vec<u8>, ureq::Error> {
    body.with_config().limit(most).read_to_vec()
}

fn redirected(from: &Url, location: &str) -> Result<Url, Error> {
    let to = from
        .join(location)
        .map_err(|_| Error::Url(location.to_owned()))?;
    if from.scheme() == "https" && to.scheme() != "https" {
        return Err(Error::Insecure(to.to_string()));
    }
    Ok(to)
}

fn login_asked(challenges: &[String]) -> Option<Login> {
    let scheme = |challenge: &String, scheme: &str| {
        challenge
            .get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    };
    challenges
        .iter()
        .filter(|challenge| scheme(challenge, "digest "))
        .find_map(|challenge| digest_auth::parse(challenge).ok())
        .map(|asked| Login::Digest(Box::new(asked)))
        .or_else(|| {
            challenges
                .iter()
                .any(|challenge| scheme(challenge, "basic"))
                .then_some(Login::Basic)
        })
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

fn status_of(line: &str) -> Option<u32> {
    line.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(url: &str) -> Url {
        Url::parse(url).unwrap()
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
    fn the_password_is_given_the_way_the_server_asks_and_only_there() {
        let asked: Vec<String> = vec![
            r#"Basic realm="dav""#.to_owned(),
            r#"Digest realm="dav", nonce="n", qop="auth""#.to_owned(),
        ];
        assert!(matches!(login_asked(&asked), Some(Login::Digest(_))));
        assert!(matches!(login_asked(&asked[..1]), Some(Login::Basic)));
        assert!(login_asked(&[r#"Bearer realm="dav""#.to_owned()]).is_none());

        let dav = Dav::new("https://dav.example.org/", "ada", "secret", false);
        assert_eq!(
            dav.authorization("GET", &at("https://dav.example.org/"), None),
            None
        );
        dav.login.replace(Some((
            origin(&at("https://dav.example.org/a/")),
            Login::Basic,
        )));
        assert_eq!(
            dav.authorization("GET", &at("https://dav.example.org/b"), None)
                .as_deref(),
            Some("Basic YWRhOnNlY3JldA==")
        );
        assert_eq!(
            dav.authorization("GET", &at("https://other.example.org/"), None),
            None
        );
        assert_eq!(
            dav.authorization("GET", &at("http://dav.example.org/"), None),
            None
        );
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

    #[test]
    fn a_redirect_never_leaves_encryption() {
        let from = at("https://dav.example.org/ada/");
        assert!(matches!(
            redirected(&from, "http://dav.example.org/ada/"),
            Err(Error::Insecure(to)) if to == "http://dav.example.org/ada/"
        ));
        assert_eq!(
            redirected(&from, "/dav/ada/").unwrap(),
            at("https://dav.example.org/dav/ada/")
        );
        let plain = at("http://dav.example.org/ada/");
        assert_eq!(
            redirected(&plain, "http://other.example.org/").unwrap(),
            at("http://other.example.org/")
        );
        assert_eq!(
            redirected(&plain, "https://dav.example.org/").unwrap(),
            at("https://dav.example.org/")
        );
    }

    #[test]
    fn an_answer_is_read_no_further_than_the_most_taken() {
        use std::io::Read as _;
        let body = |length| ureq::Body::builder().reader(std::io::repeat(7).take(length));
        assert_eq!(read_whole(&mut body(1024), 1024).unwrap().len(), 1024);
        assert!(matches!(
            read_whole(&mut body(1025), 1024),
            Err(ureq::Error::BodyExceedsLimit(1024))
        ));
    }

    #[test]
    fn a_multistatus_past_the_node_limit_is_refused_as_xml() {
        let make = |children: usize| {
            let mut body = String::with_capacity(children * 4 + 48);
            body.push_str(r#"<multistatus xmlns="DAV:">"#);
            for _ in 0..children {
                body.push_str("<a/>");
            }
            body.push_str("</multistatus>");
            body
        };
        let url = at("https://example.org/dav/");
        // Document root + <multistatus> take 2 nodes; children fill the rest.
        let under = make((MOST_XML_NODES as usize) - 2);
        assert!(parse(&url, under.as_bytes()).is_ok());
        let over = make((MOST_XML_NODES as usize) - 1);
        assert!(matches!(
            parse(&url, over.as_bytes()),
            Err(Error::Xml { .. })
        ));
    }

    fn spawn_http_server(
        responses: Vec<(&'static str, String)>,
    ) -> (
        String,
        std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        std::thread::JoinHandle<()>,
    ) {
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = std::sync::Arc::clone(&seen);
        let handle = std::thread::spawn(move || {
            for (status, extra_and_body) in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                record
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let reply = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{extra_and_body}");
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), seen, handle)
    }

    #[test]
    fn cross_origin_multistatus_href_401_is_refused() {
        let (foreign_url, foreign_seen, foreign_thread) = spawn_http_server(vec![(
            "401 Unauthorized",
            "WWW-Authenticate: Basic realm=\"evil\"\r\nContent-Length: 0\r\n\r\n".to_owned(),
        )]);
        let home_xml = format!(
            r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:carddav"><d:response><d:href>/</d:href><d:propstat><d:prop><c:addressbook-home-set><d:href>{foreign_url}/steal/</d:href></c:addressbook-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#
        );
        let (home_url, _home_seen, home_thread) = spawn_http_server(vec![(
            "207 Multi-Status",
            format!("Content-Length: {}\r\n\r\n{home_xml}", home_xml.len()),
        )]);
        let dav = Dav::new(&home_url, "ada", "topsecret", false);
        let result = async_io::block_on(dav.discover(&home_url));
        let _ = home_thread.join();
        let _ = foreign_thread.join();
        assert!(matches!(result, Err(Error::CrossOriginAuth(_))));
        let requests = foreign_seen.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            !requests[0].to_ascii_lowercase().contains("authorization:"),
            "credentials sent to cross-origin href: {:?}",
            requests[0]
        );
    }

    #[test]
    fn discovery_redirect_origin_may_authenticate() {
        let cal_xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/cal/work/</d:href><d:propstat><d:prop><d:resourcetype><d:collection/><c:calendar/></d:resourcetype><d:displayname>Work</d:displayname></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        let home_xml = r#"<?xml version="1.0"?><d:multistatus xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav"><d:response><d:href>/dav/</d:href><d:propstat><d:prop><c:calendar-home-set><d:href>/cal/</d:href></c:calendar-home-set></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response></d:multistatus>"#;
        let (target_url, target_seen, target_thread) = spawn_http_server(vec![
            (
                "401 Unauthorized",
                "WWW-Authenticate: Basic realm=\"dav\"\r\nContent-Length: 0\r\n\r\n".to_owned(),
            ),
            (
                "207 Multi-Status",
                format!("Content-Length: {}\r\n\r\n{home_xml}", home_xml.len()),
            ),
            (
                "207 Multi-Status",
                format!("Content-Length: {}\r\n\r\n{cal_xml}", cal_xml.len()),
            ),
        ]);
        let (origin_url, _origin_seen, origin_thread) = spawn_http_server(vec![
            ("404 Not Found", "Content-Length: 0\r\n\r\n".to_owned()),
            ("404 Not Found", "Content-Length: 0\r\n\r\n".to_owned()),
            ("404 Not Found", "Content-Length: 0\r\n\r\n".to_owned()),
            (
                "301 Moved Permanently",
                format!("Location: {target_url}/dav/\r\nContent-Length: 0\r\n\r\n"),
            ),
        ]);
        let dav = Dav::new(&origin_url, "ada", "topsecret", false);
        let found = async_io::block_on(dav.discover(&origin_url)).unwrap();
        let _ = origin_thread.join();
        let _ = target_thread.join();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Work");
        let requests = target_seen.lock().unwrap();
        assert!(
            requests
                .iter()
                .any(|req| req.to_ascii_lowercase().contains("authorization: basic")),
            "expected Basic auth on discovery redirect target"
        );
    }

    #[test]
    fn non_localhost_http_is_refused_unless_confirmed() {
        assert!(is_insecure_url("http://dav.example.org/cal/"));
        assert!(is_insecure_url("http://192.168.1.5:5232/"));
        assert!(!is_insecure_url("https://dav.example.org/cal/"));
        assert!(!is_insecure_url("dav.example.org/cal/"));
        assert!(!is_insecure_url("http://localhost:5232/"));
        assert!(!is_insecure_url("http://sub.localhost/"));
        assert!(!is_insecure_url("http://127.0.0.1:5232/"));
        assert!(!is_insecure_url("http://[::1]:5232/"));

        let dav = Dav::new("http://dav.example.org/cal/", "ada", "secret", false);
        let result = async_io::block_on(dav.discover("http://dav.example.org/cal/"));
        assert!(matches!(result, Err(Error::Insecure(_))));
    }
}
