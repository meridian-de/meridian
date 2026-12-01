//! Root helper for external display brightness over DDC/CI.
//!
//! Only accepts requests from unsandboxed processes of the active seat user,
//! resolves connectors strictly under `/sys/class/drm`, binds I²C address 0x37
//! only, and executes only VCP 0x10 (luminance) get/set operations.

#[path = "ddc.rs"]
mod ddc;

use std::{
    io,
    os::{fd::AsFd, unix::net::UnixStream},
    path::Path,
    process::ExitCode,
    time::Duration,
};

use meridian_daemon::ddc_protocol::{self, Request, Response};
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    net::sockopt,
};

/// Exits after this much inactivity when socket-activated by systemd.
const IDLE_EXIT: Duration = Duration::from_mins(1);

fn main() -> ExitCode {
    meridian_log::init();
    let (listener, activated) =
        match meridian_desktop::system::listen_unix(&ddc_protocol::socket_path(), 0o666) {
            Ok(pair) => pair,
            Err(error) => {
                tracing::error!("cannot listen on DDC helper socket: {error}");
                return ExitCode::FAILURE;
            }
        };
    loop {
        if activated {
            let mut fds = [PollFd::new(&listener, PollFlags::IN)];
            let timeout = Timespec {
                tv_sec: IDLE_EXIT.as_secs().cast_signed(),
                tv_nsec: 0,
            };
            match poll(&mut fds, Some(&timeout)) {
                Ok(0) => return ExitCode::SUCCESS,
                Ok(_) => {}
                Err(rustix::io::Errno::INTR) => continue,
                Err(error) => {
                    tracing::warn!("DDC helper poll failed: {error}");
                    return ExitCode::FAILURE;
                }
            }
        }
        match listener.accept() {
            Ok((mut stream, _)) => handle_peer(&mut stream),
            Err(error) => tracing::warn!("DDC helper accept failed: {error}"),
        }
    }
}

fn handle_peer(stream: &mut UnixStream) {
    if let Err(error) = stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .and_then(|()| stream.set_write_timeout(Some(Duration::from_secs(5))))
    {
        tracing::warn!("DDC helper could not set socket timeouts: {error}");
        return;
    }
    let allowed = sockopt::socket_peercred(stream.as_fd()).is_ok_and(|cred| {
        let pid = cred.pid.as_raw_nonzero().get().cast_unsigned();
        let uid = cred.uid.as_raw();
        meridian_desktop::access::allow_seat_peer(pid, uid)
    });
    if !allowed {
        let error = io::Error::new(
            io::ErrorKind::PermissionDenied,
            "caller is not an unsandboxed active seat session",
        );
        let _ = ddc_protocol::write_line(stream, &Response::err(&error));
        return;
    }
    let response = match ddc_protocol::read_bounded_line(stream).and_then(|line| {
        serde_json::from_str::<Request>(&line)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
    }) {
        Ok(request) => dispatch(&request),
        Err(error) => Response::err(&error),
    };
    let _ = ddc_protocol::write_line(stream, &response);
}

fn dispatch(request: &Request) -> Response {
    let connector = match request {
        Request::Get { connector } | Request::Set { connector, .. } => connector,
    };
    if !ddc_protocol::valid_connector(connector) {
        return Response::err(&io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid connector name",
        ));
    }
    let displays = ddc::find(Path::new("/sys/class/drm"), Path::new("/dev"));
    let Some(found) = displays
        .into_iter()
        .find(|display| display.connector == *connector)
    else {
        return Response::err(&io::Error::new(
            io::ErrorKind::NotFound,
            format!("no external display {connector}"),
        ));
    };
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no I2C bus");
    for path in &found.devices {
        let result = ddc::Device::open(path).and_then(|mut device| match request {
            Request::Get { .. } => ddc::brightness(&mut device).map(|(c, m)| Response::value(c, m)),
            Request::Set { value, .. } => {
                ddc::set_brightness(&mut device, *value).map(|()| Response::done())
            }
        });
        match result {
            Ok(response) => return response,
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                return Response::err(&error);
            }
            Err(error) => last = error,
        }
    }
    Response::err(&last)
}

#[cfg(test)]
mod tests {
    use meridian_daemon::ddc_protocol::{Request, Response, valid_connector};

    #[test]
    fn connector_validation_blocks_path_traversal() {
        assert!(valid_connector("DP-1"));
        assert!(valid_connector("HDMI-A-1"));
        assert!(!valid_connector(""));
        assert!(!valid_connector("../i2c-0"));
        assert!(!valid_connector("DP-1/ddc"));
        assert!(!valid_connector(&"A".repeat(65)));
    }

    #[test]
    fn response_roundtrips_error_kinds() {
        let error = std::io::Error::new(std::io::ErrorKind::Unsupported, "no VCP");
        let resp = Response::err(&error);
        let json = serde_json::to_string(&resp).unwrap();
        let parsed: Response = serde_json::from_str(&json).unwrap();
        assert_eq!(
            parsed.into_io_error().kind(),
            std::io::ErrorKind::Unsupported
        );

        let req = Request::Set {
            connector: "DP-1".to_owned(),
            value: 50,
        };
        let parsed_req: Request =
            serde_json::from_str(&serde_json::to_string(&req).unwrap()).unwrap();
        assert_eq!(parsed_req, req);
    }
}
