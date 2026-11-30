//! Finding the mail servers of an address: its domain's SRV records (RFC
//! 6186), then the autoconfig file its provider serves, then the names
//! servers usually have. Each finds candidates; logging in tells which
//! hold.

use std::time::Duration;

use crate::net::{self, Security, Server};

const FETCH_WITHIN: Duration = Duration::from_secs(10);

/// The servers that may be the address's, IMAP and SMTP, the likeliest
/// first, and the user name the autoconfig file says, if any.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Candidates {
    pub imap: Vec<Server>,
    pub smtp: Vec<Server>,
    /// SRV servers pointing outside the address's domain; never tried without
    /// explicit user confirmation.
    pub external_imap: Vec<Server>,
    pub external_smtp: Vec<Server>,
    pub user: Option<String>,
}

impl Candidates {
    fn add(&mut self, other: Candidates) {
        for server in other.imap {
            if !self.imap.contains(&server) {
                self.imap.push(server);
            }
        }
        for server in other.smtp {
            if !self.smtp.contains(&server) {
                self.smtp.push(server);
            }
        }
        for server in other.external_imap {
            if !self.external_imap.contains(&server) {
                self.external_imap.push(server);
            }
        }
        for server in other.external_smtp {
            if !self.external_smtp.contains(&server) {
                self.external_smtp.push(server);
            }
        }
        if self.user.is_none() {
            self.user = other.user;
        }
    }
}

/// The candidates for `address`.
pub async fn candidates(address: &str) -> Candidates {
    let Some((_, domain)) = address.rsplit_once('@') else {
        return Candidates::default();
    };
    let domain = domain.trim().to_lowercase();
    let mut found = Candidates::default();
    found.add(by_srv(&domain).await);
    found.add(by_autoconfig(address, &domain).await);
    found.add(Candidates {
        imap: vec![
            server(&format!("imap.{domain}"), 993, Security::Tls),
            server(&format!("mail.{domain}"), 993, Security::Tls),
        ],
        smtp: vec![
            server(&format!("smtp.{domain}"), 465, Security::Tls),
            server(&format!("smtp.{domain}"), 587, Security::StartTls),
            server(&format!("mail.{domain}"), 465, Security::Tls),
            server(&format!("mail.{domain}"), 587, Security::StartTls),
        ],
        external_imap: Vec::new(),
        external_smtp: Vec::new(),
        user: None,
    });
    found
}

fn server(host: &str, port: u16, security: Security) -> Server {
    Server {
        host: host.trim_end_matches('.').to_owned(),
        port,
        security,
    }
}

async fn by_srv(domain: &str) -> Candidates {
    let mut found = Candidates::default();
    for (service, security, imap) in [
        ("imaps", Security::Tls, true),
        ("imap", Security::StartTls, true),
        ("submissions", Security::Tls, false),
        ("submission", Security::StartTls, false),
    ] {
        let (inside, external) = split_srv(domain, net::services(service, domain).await, security);
        if imap {
            found.imap.extend(inside);
            found.external_imap.extend(external);
        } else {
            found.smtp.extend(inside);
            found.external_smtp.extend(external);
        }
    }
    found
}

/// Splits SRV answers into servers inside `domain` and servers outside it;
/// a target of "." says the service is not offered. Answers come without
/// DNSSEC, so external hosts are held back until the user confirms them.
fn split_srv(
    domain: &str,
    answers: Vec<(String, u16)>,
    security: Security,
) -> (Vec<Server>, Vec<Server>) {
    let mut inside = Vec::new();
    let mut external = Vec::new();
    for (host, port) in answers {
        let host = host.trim_end_matches('.').to_lowercase();
        if host.is_empty() {
            continue;
        }
        let in_domain = host == domain
            || host
                .strip_suffix(domain)
                .is_some_and(|above| above.ends_with('.'));
        let candidate = server(&host, port, security);
        if in_domain {
            inside.push(candidate);
        } else {
            tracing::debug!("SRV server outside {domain} requires confirmation: {host}");
            external.push(candidate);
        }
    }
    (inside, external)
}

async fn by_autoconfig(address: &str, domain: &str) -> Candidates {
    let asked = url::Url::parse_with_params(
        &format!("https://autoconfig.{domain}/mail/config-v1.1.xml"),
        [("emailaddress", address)],
    );
    let well_known = format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml");
    for url in asked.map(String::from).into_iter().chain([well_known]) {
        if let Some(text) = fetch(url).await {
            let found = autoconfig(&text, address);
            if !found.imap.is_empty() || !found.smtp.is_empty() {
                return found;
            }
        }
    }
    Candidates::default()
}

fn autoconfig_agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build();
    ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(FETCH_WITHIN))
        .http_status_as_error(false)
        .tls_config(tls)
        .build()
        .new_agent()
}

async fn fetch(url: String) -> Option<String> {
    let agent = autoconfig_agent();
    blocking::unblock(move || {
        let mut response = agent
            .get(&url)
            .call()
            .inspect_err(|error| tracing::debug!("{url}: {error}"))
            .ok()?;
        if response.status() != 200 {
            return None;
        }
        response.body_mut().read_to_string().ok()
    })
    .await
}

fn autoconfig(text: &str, address: &str) -> Candidates {
    let mut found = Candidates::default();
    let Ok(document) = crate::dav::parse_xml(text) else {
        return found;
    };
    let local = address.split('@').next().unwrap_or(address);
    for node in document.descendants() {
        let (imap, wanted) = match node.tag_name().name() {
            "incomingServer" => (true, "imap"),
            "outgoingServer" => (false, "smtp"),
            _ => continue,
        };
        if node.attribute("type") != Some(wanted) {
            continue;
        }
        let child = |name: &str| {
            node.children()
                .find(|child| child.tag_name().name() == name)
                .and_then(|child| child.text())
                .map(str::trim)
        };
        let (Some(host), Some(port)) = (
            child("hostname"),
            child("port").and_then(|port| port.parse().ok()),
        ) else {
            continue;
        };
        let security = match child("socketType") {
            Some("SSL") => Security::Tls,
            Some("STARTTLS") => Security::StartTls,
            _ => continue,
        };
        let host = host.replace("%EMAILDOMAIN%", address.rsplit('@').next().unwrap_or(""));
        let server = server(&host, port, security);
        if imap {
            found.imap.push(server);
            if found.user.is_none() {
                found.user = child("username").map(|user| {
                    user.replace("%EMAILADDRESS%", address)
                        .replace("%EMAILLOCALPART%", local)
                });
            }
        } else {
            found.smtp.push(server);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use std::{io, net::TcpListener};

    use super::{autoconfig, autoconfig_agent, split_srv};
    use crate::net::Security;

    #[test]
    fn srv_records_separate_in_domain_and_external_servers() {
        let answers = [
            ("imap.example.org.", 993),
            ("imap.other.example.", 993),
            ("IMAP.Example.ORG.", 994),
            ("notexample.org.", 993),
            (".", 0),
            ("example.org", 995),
        ]
        .map(|(host, port)| (host.to_owned(), port))
        .to_vec();
        let (inside, external) = split_srv("example.org", answers, Security::Tls);
        let kept: Vec<_> = inside
            .into_iter()
            .map(|server| (server.host, server.port, server.security))
            .collect();
        let outside: Vec<_> = external
            .into_iter()
            .map(|server| (server.host, server.port, server.security))
            .collect();
        assert_eq!(
            kept,
            [
                ("imap.example.org".to_owned(), 993, Security::Tls),
                ("imap.example.org".to_owned(), 994, Security::Tls),
                ("example.org".to_owned(), 995, Security::Tls),
            ]
        );
        assert_eq!(
            outside,
            [
                ("imap.other.example".to_owned(), 993, Security::Tls),
                ("notexample.org".to_owned(), 993, Security::Tls),
            ]
        );
        let (empty_in, empty_out) =
            split_srv("example.org", vec![(".".to_owned(), 0)], Security::Tls);
        assert!(empty_in.is_empty() && empty_out.is_empty());
    }

    #[test]
    fn an_autoconfig_file_names_servers_that_keep_the_password_private() {
        let file = r#"<clientConfig version="1.1"><emailProvider id="example.org">
            <incomingServer type="pop3"><hostname>pop.example.org</hostname><port>995</port><socketType>SSL</socketType></incomingServer>
            <incomingServer type="imap"><hostname>imap.%EMAILDOMAIN%</hostname><port>993</port><socketType>SSL</socketType><username>%EMAILLOCALPART%</username></incomingServer>
            <outgoingServer type="smtp"><hostname>smtp.example.org</hostname><port>587</port><socketType>STARTTLS</socketType></outgoingServer>
            <outgoingServer type="smtp"><hostname>plain.example.org</hostname><port>25</port><socketType>plain</socketType></outgoingServer>
        </emailProvider></clientConfig>"#;
        let found = autoconfig(file, "ada@example.org");
        assert_eq!(found.imap.len(), 1);
        assert_eq!(found.imap[0].host, "imap.example.org");
        assert_eq!(found.smtp.len(), 1);
        assert_eq!(found.smtp[0].security, Security::StartTls);
        assert_eq!(found.user.as_deref(), Some("ada"));
    }

    #[test]
    fn an_autoconfig_agent_refuses_plain_http_without_connecting() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        listener.set_nonblocking(true).expect("nonblocking");
        let address = listener.local_addr().expect("its address");
        let error = autoconfig_agent()
            .get(format!("http://{address}/config-v1.1.xml"))
            .call()
            .expect_err("plain http refused");
        assert!(
            matches!(error, ureq::Error::RequireHttpsOnly(_)),
            "{error:?}"
        );
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
