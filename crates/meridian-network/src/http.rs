use std::{io, sync::Arc, time::Duration};

/// What the http or https address `url` holds, its certificate checked
/// against the system's: none past `largest` bytes, once nothing more
/// comes for `stalled`, or on an answer other than success. It blocks, so
/// it is run off the main loop.
///
/// # Errors
/// When the address cannot be reached or does not answer in time, or what
/// it holds is too large.
pub fn fetch(url: &str, largest: u64, stalled: Duration) -> io::Result<Vec<u8>> {
    let agent = agent(url, stalled);
    let mut answer = agent.get(url).call().map_err(ureq::Error::into_io)?;
    answer
        .body_mut()
        .with_config()
        .limit(largest)
        .read_to_vec()
        .map_err(ureq::Error::into_io)
}

/// TLS settings for a `ureq` agent that checks certificates against the
/// system's.
pub fn tls_config() -> ureq::tls::TlsConfig {
    #[expect(
        deprecated,
        reason = "ring avoids pulling aws-lc-rs and is already linked by snow"
    )]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(provider)
        .build()
}

fn agent(url: &str, stalled: Duration) -> ureq::Agent {
    let https_only = url
        .trim_start()
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("https://"));
    ureq::Agent::config_builder()
        .https_only(https_only)
        .timeout_resolve(Some(stalled))
        .timeout_connect(Some(stalled))
        .timeout_per_read(Some(stalled))
        .timeout_per_write(Some(stalled))
        .tls_config(tls_config())
        .build()
        .into()
}

#[cfg(test)]
mod tests {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };

    use super::*;

    fn serving(answer: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let address = listener.local_addr().expect("its address");
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("a request");
            let mut request = [0; 4096];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(&answer);
            thread::sleep(Duration::from_secs(2));
        });
        format!("http://{address}/cover")
    }

    fn holding(body: &[u8]) -> Vec<u8> {
        let mut answer =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
        answer.extend_from_slice(body);
        answer
    }

    const STALLED: Duration = Duration::from_millis(200);

    #[test]
    fn what_an_address_holds_is_fetched_up_to_its_most() {
        let fetched = fetch(&serving(holding(&[1; 100])), 100, STALLED).expect("all of it");
        assert_eq!(fetched, vec![1; 100]);
        assert!(fetch(&serving(holding(&[1; 101])), 100, STALLED).is_err());
    }

    #[test]
    fn a_fetch_ends_once_nothing_more_comes() {
        let cut = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nfirst".to_vec();
        let started = std::time::Instant::now();
        assert!(fetch(&serving(cut), 1000, STALLED).is_err());
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn an_answer_other_than_success_is_not_taken() {
        let missing = b"HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\n\r\ngone".to_vec();
        assert!(fetch(&serving(missing), 1000, STALLED).is_err());
    }

    #[test]
    fn an_https_agent_refuses_plain_http_without_connecting() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        listener.set_nonblocking(true).expect("nonblocking");
        let address = listener.local_addr().expect("its address");
        let client = agent("https://example.invalid/cover", STALLED);
        let error = client
            .get(format!("http://{address}/cover"))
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
