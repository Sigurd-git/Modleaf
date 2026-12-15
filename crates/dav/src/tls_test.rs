use super::{Dav, client_builder};
use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::Arc,
    thread,
    time::Duration,
};

fn headers(stream: &mut (impl Read + Write)) -> String {
    let mut reader = BufReader::new(stream);
    let mut result = String::new();
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
        result.push_str(&line);
    }
    result
}

fn configure(stream: &TcpStream) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
}

#[test]
fn probe_classifies_tls_handshake_failure_without_echoing_the_endpoint() {
    let target = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = format!("https://{}/private-dav", target.local_addr().unwrap());
    let target = thread::spawn(move || {
        let (mut tcp, _) = target.accept().unwrap();
        configure(&tcp);
        let mut hello = [0; 128];
        assert!(tcp.read(&mut hello).unwrap() > 0);
        tcp.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        // Let the client read the response before closing a socket with an
        // unread part of its ClientHello, which can otherwise cause a reset.
        let _ = io::copy(&mut tcp, &mut io::sink());
    });
    let dav = Dav::connect(&endpoint, "private-user", "private-secret", "", "Archive").unwrap();
    let error = dav.probe().unwrap_err();
    assert_eq!(
        format!("{error:?}"),
        "WebDAV PROPFIND failed: TLS handshake failed"
    );
    assert_eq!(error.chain().count(), 1);
    target.join().unwrap();
}

#[test]
fn verified_https_redirect_never_forwards_account_headers() {
    let signed = rcgen::generate_simple_self_signed(["localhost".to_string()]).unwrap();
    let cert = signed.cert.der().clone();
    // Match reqwest's ring provider. This socket exists only in the
    // loopback test and needs no post-quantum algorithms.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = Arc::new(
        ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(signed.signing_key.serialize_der())),
            )
            .unwrap(),
    );
    let target = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let location = format!(
        "https://localhost:{}/signed?fixture=one",
        target.local_addr().unwrap().port()
    );
    let target = thread::spawn(move || {
        let (tcp, _) = target.accept().unwrap();
        configure(&tcp);
        let mut stream = StreamOwned::new(ServerConnection::new(tls).unwrap(), tcp);
        let request = headers(&mut stream).to_ascii_lowercase();
        assert!(request.starts_with("get /signed?fixture=one http/1.1"));
        for name in ["authorization:", "proxy-authorization:", "cookie:"] {
            assert!(!request.contains(name), "forwarded account header");
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata")
            .unwrap();
        stream.flush().unwrap();
    });
    let origin = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = format!("http://{}/dav", origin.local_addr().unwrap());
    let origin = thread::spawn(move || {
        let (mut stream, _) = origin.accept().unwrap();
        configure(&stream);
        let request = headers(&mut stream).to_ascii_lowercase();
        assert!(request.contains("\r\nauthorization: basic "));
        write!(stream, "HTTP/1.1 302 Found\r\nContent-Length: 0\r\nLocation: {location}\r\nSet-Cookie: test=synthetic\r\nConnection: close\r\n\r\n").unwrap();
    });
    let mut dav = Dav::connect(&endpoint, "test", "fixture", "", "Archive").unwrap();
    dav.client = client_builder()
        .add_root_certificate(reqwest::Certificate::from_der(cert.as_ref()).unwrap())
        .build()
        .unwrap();
    let mut output = Vec::new();
    dav.get(
        "records/0a1b2c3d-1234-4321-8456-1234567890ab.json",
        &mut output,
        4,
    )
    .unwrap();
    assert_eq!(output, b"data");
    origin.join().unwrap();
    target.join().unwrap();
}
