//! Translate transport errors without attaching private reqwest context.

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::{
    error::Error as StdError,
    fmt,
    io::{self, ErrorKind},
    net::ToSocketAddrs,
    sync::OnceLock,
};
use tokio::runtime::{Builder, Runtime};

pub(super) const TIMEOUT: &str = "request timed out";

pub(super) fn failed(method: &'static str, reason: &'static str) -> anyhow::Error {
    anyhow::anyhow!("WebDAV {method} failed: {reason}")
}

pub(super) fn send_error(method: &'static str, error: &reqwest::Error) -> anyhow::Error {
    if let Some(status) = error.status() {
        return super::status_error(method, status);
    }
    let connecting = error.is_connect();
    let tls = connecting && error.url().is_some_and(|url| url.scheme() == "https");
    let reason = transport_reason(error, tls).unwrap_or_else(|| {
        if error.is_builder() {
            "invalid request"
        } else if connecting {
            "connection failed"
        } else if error.is_request() {
            "connection interrupted"
        } else {
            "request failed"
        }
    });
    failed(method, reason)
}

pub(super) fn body_error(method: &'static str, error: &io::Error) -> anyhow::Error {
    failed(
        method,
        transport_reason(error, false).unwrap_or("connection interrupted"),
    )
}

fn transport_reason(mut error: &(dyn StdError + 'static), tls: bool) -> Option<&'static str> {
    loop {
        if error.is::<DnsFailure>() {
            return Some("DNS lookup failed");
        }
        if error
            .downcast_ref::<reqwest::Error>()
            .is_some_and(reqwest::Error::is_timeout)
        {
            return Some(TIMEOUT);
        }
        if let Some(io) = error.downcast_ref::<io::Error>() {
            if let Some(reason) = io_reason(io, tls) {
                return Some(reason);
            }
            // io::Error::source can skip its stored error and return that
            // error's source. Inspect the stored error where present.
            if let Some(inner) = io.get_ref() {
                error = inner;
                continue;
            }
        }
        error = error.source()?;
    }
}

fn io_reason(error: &io::Error, tls: bool) -> Option<&'static str> {
    // Preserve the Darwin EHOSTUNREACH diagnosis even when an OS errno
    // does not map to a dedicated std::io::ErrorKind.
    #[cfg(unix)]
    if matches!(
        error.raw_os_error(),
        Some(libc::EHOSTUNREACH | libc::ENETUNREACH | libc::ENETDOWN)
    ) {
        return Some("no route to host");
    }
    match error.kind() {
        ErrorKind::TimedOut => Some(TIMEOUT),
        ErrorKind::PermissionDenied => Some("permission denied"),
        ErrorKind::ConnectionRefused => Some("connection refused"),
        ErrorKind::HostUnreachable | ErrorKind::NetworkUnreachable | ErrorKind::NetworkDown => {
            Some("no route to host")
        }
        ErrorKind::ConnectionReset
        | ErrorKind::ConnectionAborted
        | ErrorKind::NotConnected
        | ErrorKind::BrokenPipe
        | ErrorKind::Interrupted
        | ErrorKind::UnexpectedEof => Some("connection interrupted"),
        // The rustls connector reports handshake errors as InvalidData.
        ErrorKind::InvalidData if tls => Some("TLS handshake failed"),
        _ => None,
    }
}

#[derive(Debug)]
struct DnsFailure;

impl fmt::Display for DnsFailure {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("DNS lookup failed")
    }
}

impl StdError for DnsFailure {}

type LookupResult = Result<Addrs, Box<dyn StdError + Send + Sync>>;

/// Use the OS resolver as reqwest does by default, with a typed error across
/// the connector boundary. Share a small blocking pool so dropping reqwest's
/// per-client runtime after a timeout does not wait for a system DNS lookup.
pub(super) struct SystemResolver;

impl Resolve for SystemResolver {
    fn resolve(&self, name: Name) -> Resolving {
        spawn_lookup(move || lookup(name.as_str()))
    }
}

struct AbortQueuedLookup(tokio::task::AbortHandle);

impl Drop for AbortQueuedLookup {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn spawn_lookup(lookup: impl FnOnce() -> LookupResult + Send + 'static) -> Resolving {
    static RUNTIME: OnceLock<io::Result<Runtime>> = OnceLock::new();
    Box::pin(async move {
        let runtime = RUNTIME
            .get_or_init(|| {
                Builder::new_current_thread()
                    .max_blocking_threads(8)
                    .thread_name("webdav-dns")
                    .build()
            })
            .as_ref()
            .map_err(|error| io::Error::from(error.kind()))?;
        let task = runtime.spawn_blocking(lookup);
        let _abort_if_queued = AbortQueuedLookup(task.abort_handle());
        task.await?
    })
}

fn lookup(host: &str) -> LookupResult {
    let mut addresses = (host, 0)
        .to_socket_addrs()
        .map_err(|_| DnsFailure)?
        .peekable();
    if addresses.peek().is_none() {
        return Err(Box::new(DnsFailure));
    }
    Ok(Box::new(addresses))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{Arc, Mutex, mpsc},
        thread,
        time::{Duration, Instant},
    };

    struct TestResolver<F>(F);

    impl<F: Fn() -> Resolving + Send + Sync> Resolve for TestResolver<F> {
        fn resolve(&self, _: Name) -> Resolving {
            (self.0)()
        }
    }

    fn private_dav(resolver: impl Resolve + 'static) -> crate::Dav {
        let mut dav = crate::Dav::connect(
            "https://private.invalid/private-endpoint",
            "private-user",
            "private-password",
            "private-root",
            "private-archive",
        )
        .unwrap();
        dav.client = crate::client_builder()
            .dns_resolver(Arc::new(resolver))
            .build()
            .unwrap();
        dav
    }

    #[test]
    fn probe_reports_typed_dns_failure_without_using_the_network() {
        // A NUL fails in the OS lookup wrapper before calling DNS.
        let dav = private_dav(TestResolver(|| spawn_lookup(|| lookup("invalid\0host"))));
        let error = dav.probe().unwrap_err();
        assert_eq!(
            format!("{error:?}"),
            "WebDAV PROPFIND failed: DNS lookup failed"
        );
        assert_eq!(error.chain().count(), 1);
    }

    #[test]
    fn a_timed_out_probe_can_drop_its_client_while_dns_is_still_running() {
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release = Mutex::new(Some(release_rx));
        let dav = private_dav(TestResolver(move || {
            let release = release.lock().unwrap().take().unwrap();
            let started = started_tx.clone();
            spawn_lookup(move || {
                started.send(()).unwrap();
                let _ = release.recv_timeout(Duration::from_secs(5));
                Err(Box::new(DnsFailure))
            })
        }));
        let (finished_tx, finished_rx) = mpsc::channel();
        let test = thread::spawn(move || {
            let result = dav.check_collection(
                &dav.addresses.endpoint,
                Instant::now() + Duration::from_millis(250),
            );
            drop(dav);
            finished_tx.send(result).unwrap();
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let finished = finished_rx.recv_timeout(Duration::from_secs(2));
        let _ = release_tx.send(());
        test.join().unwrap();
        assert_eq!(
            finished.unwrap().unwrap_err().to_string(),
            "WebDAV PROPFIND failed: request timed out"
        );
    }

    #[test]
    fn transport_reasons_use_types_and_discard_error_context() {
        for (kind, tls, expected) in [
            (ErrorKind::ConnectionRefused, false, "connection refused"),
            (ErrorKind::PermissionDenied, false, "permission denied"),
            (ErrorKind::InvalidData, true, "TLS handshake failed"),
            (ErrorKind::TimedOut, false, TIMEOUT),
            (ErrorKind::ConnectionReset, false, "connection interrupted"),
        ] {
            let raw = io::Error::new(kind, "https://private.example/credential");
            assert_eq!(transport_reason(&raw, tls), Some(expected));
            let safe = failed("PROPFIND", expected);
            assert_eq!(
                safe.to_string(),
                format!("WebDAV PROPFIND failed: {expected}")
            );
            assert_eq!(safe.chain().count(), 1);
            assert!(!format!("{safe:?}").contains("private.example"));
        }
        #[cfg(unix)]
        assert_eq!(
            transport_reason(&io::Error::from_raw_os_error(libc::EHOSTUNREACH), false),
            Some("no route to host")
        );
    }
}
