use std::{
    collections::{BTreeSet, HashMap},
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use url::Url;

pub(super) const ROOT: &str = "/dav/shared/Modleaf-Archive";
pub(super) const RECORD: &str = "records/12345678-1234-4234-8234-1234567890AB.json";

const AUTH: &str = "Basic dGVzdDpmaXh0dXJl";

pub(super) struct PropfindReply {
    pub(super) status: &'static str,
    pub(super) body: String,
    pub(super) location: Option<String>,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) directories: BTreeSet<String>,
    pub(super) files: HashMap<String, Vec<u8>>,
    pub(super) requests: Vec<(String, String, bool)>,
    pub(super) propfind_requests: Vec<(String, String)>,
    pub(super) propfind_replies: HashMap<String, PropfindReply>,
    pub(super) permit_overwrite: bool,
    pub(super) corrupt_uploads: bool,
    pub(super) unsupported_move: bool,
    pub(super) redirect: Option<String>,
    pub(super) race_write: Option<Vec<u8>>,
}

pub(super) struct Server {
    pub(super) endpoint: String,
    pub(super) state: Arc<Mutex<State>>,
    pub(super) stop: Arc<AtomicBool>,
    pub(super) thread: Option<thread::JoinHandle<()>>,
}

impl Server {
    pub(super) fn new() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let endpoint = format!("http://{}/dav", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(Mutex::new(State {
            directories: BTreeSet::from(["/dav".into()]),
            ..Default::default()
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let run_state = state.clone();
        let run_stop = stop.clone();
        let thread = thread::spawn(move || {
            while !run_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, local)) => {
                        assert!(local.ip().is_loopback());
                        handle(stream, &run_state);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(error) => panic!("loopback listener failed: {error}"),
                }
            }
        });
        Self {
            endpoint,
            state,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn handle(mut stream: TcpStream, state: &Mutex<State>) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap() == 0 {
        return;
    }
    let mut words = line.split_whitespace();
    let method = words.next().unwrap().to_string();
    let raw_path = words.next().unwrap().to_string();
    let path = raw_path.trim_end_matches('/').to_string();
    let mut headers = HashMap::new();
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        headers.insert(name.to_ascii_lowercase(), value.trim().to_string());
    }
    let length = headers
        .get("content-length")
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);
    let mut input = vec![0; length];
    reader.read_exact(&mut input).unwrap();
    let authorized = headers
        .get("authorization")
        .is_some_and(|value| value == AUTH);
    let mut state = state.lock().unwrap();
    state
        .requests
        .push((method.clone(), path.clone(), authorized));
    if !authorized {
        response(&mut stream, "401 Unauthorized", b"", None, false);
        return;
    }
    match method.as_str() {
        "PROPFIND" => {
            assert!(input.starts_with(b"<?xml"));
            state
                .propfind_requests
                .push((raw_path.clone(), headers["depth"].clone()));
            if let Some(reply) = state.propfind_replies.get(&raw_path) {
                response(
                    &mut stream,
                    reply.status,
                    reply.body.as_bytes(),
                    reply.location.as_deref(),
                    false,
                );
                return;
            }
            if !state.directories.contains(&path) {
                response(&mut stream, "404 Not Found", b"", None, false);
                return;
            }
            let mut xml = String::from("<?xml version='1.0'?><D:multistatus xmlns:D='DAV:'>");
            xml.push_str(&row(&format!("{path}/"), true));
            if headers.get("depth").is_some_and(|depth| depth == "1") {
                for key in state.files.keys().filter(|key| immediate_child(&path, key)) {
                    xml.push_str(&row(key, false));
                }
                // These names must never escape the requested collection.
                xml.push_str(&row(
                    &format!("/other/records/{}", RECORD.trim_start_matches("records/")),
                    false,
                ));
                xml.push_str(&row(
                    "https://foreign.invalid/dav/shared/Modleaf-Archive/records/BAD.json",
                    false,
                ));
            }
            xml.push_str("</D:multistatus>");
            response(&mut stream, "207 Multi-Status", xml.as_bytes(), None, false);
        }
        "MKCOL" => {
            assert!(path.starts_with("/dav/"));
            let created = state.directories.insert(path);
            response(
                &mut stream,
                if created {
                    "201 Created"
                } else {
                    "405 Method Not Allowed"
                },
                b"",
                None,
                false,
            );
        }
        "GET" => {
            if path.ends_with("/redirect.json")
                || (path.ends_with(&format!("/{}", RECORD.trim_start_matches("records/")))
                    && state.redirect.is_some())
            {
                response(
                    &mut stream,
                    "302 Found",
                    b"",
                    state.redirect.as_deref(),
                    false,
                );
            } else if let Some(data) = state.files.get(&path) {
                response(&mut stream, "200 OK", data, None, false);
            } else {
                response(&mut stream, "404 Not Found", b"", None, false);
            }
        }
        "HEAD" => {
            if let Some(data) = state.files.get(&path) {
                response(&mut stream, "200 OK", data, None, true);
            } else {
                response(&mut stream, "404 Not Found", b"", None, true);
            }
        }
        "PUT" => {
            assert!(path.rsplit('/').next().unwrap().starts_with("pending-"));
            assert_eq!(headers["if-none-match"], "*");
            if state.files.contains_key(&path) {
                response(&mut stream, "412 Precondition Failed", b"", None, false);
            } else {
                if state.corrupt_uploads {
                    input.push(7);
                }
                state.files.insert(path, input);
                response(&mut stream, "201 Created", b"", None, false);
            }
        }
        "MOVE" => {
            assert_eq!(headers["overwrite"], "F");
            let destination = Url::parse(&headers["destination"])
                .unwrap()
                .path()
                .to_string();
            assert!(destination.starts_with(ROOT));
            assert!(path.rsplit('/').next().unwrap().starts_with("pending-"));
            if !destination
                .rsplit('/')
                .next()
                .unwrap()
                .starts_with("pending-")
                && let Some(concurrent) = state.race_write.take()
            {
                state.files.insert(destination.clone(), concurrent);
            }
            if state.unsupported_move {
                response(&mut stream, "405 Method Not Allowed", b"", None, false);
            } else if state.files.contains_key(&destination) && !state.permit_overwrite {
                response(&mut stream, "412 Precondition Failed", b"", None, false);
            } else {
                let data = state.files.remove(&path).unwrap();
                state.files.insert(destination, data);
                response(&mut stream, "201 Created", b"", None, false);
            }
        }
        "DELETE" => {
            assert!(path.rsplit('/').next().unwrap().starts_with("pending-"));
            state.files.remove(&path);
            response(&mut stream, "204 No Content", b"", None, false);
        }
        _ => panic!("unexpected request {method}"),
    }
}

fn immediate_child(parent: &str, path: &str) -> bool {
    path.strip_prefix(parent)
        .and_then(|suffix| suffix.strip_prefix('/'))
        .is_some_and(|suffix| !suffix.contains('/'))
}

pub(super) fn row(href: &str, collection: bool) -> String {
    let resource_type = if collection { "<D:collection/>" } else { "" };
    format!(
        "<D:response><D:href>{href}</D:href><D:propstat><D:prop><D:resourcetype>{resource_type}</D:resourcetype></D:prop><D:status>HTTP/1.1 200 OK</D:status></D:propstat></D:response>"
    )
}

fn response(
    stream: &mut TcpStream,
    status: &str,
    body: &[u8],
    redirect: Option<&str>,
    head_only: bool,
) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    )
    .unwrap();
    if let Some(value) = redirect {
        write!(stream, "Location: {value}\r\n").unwrap();
    }
    stream.write_all(b"\r\n").unwrap();
    if !head_only {
        stream.write_all(body).unwrap();
    }
}
