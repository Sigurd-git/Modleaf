//! Blocking passive FTP with explicit FTP-over-TLS over the same control socket.

use crate::{
    DIRECTORY_LIMIT, Endpoint, Entry, Error, Kind, Remote, RemoteResult, Scheme, dial, safe_leaf,
};
use purecrypto::tls::{Config, Connection, HandshakeStatus, ResumptionSession, RootCertStore};
use std::io::{self, BufRead, BufReader, Cursor, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use zeroize::Zeroizing;

const REPLY_LIMIT: u64 = 64 * 1024;
const LINE_LIMIT: u64 = 8 * 1024;
const LISTING_LIMIT: u64 = 32 * 1024 * 1024;

struct Tls {
    socket: TcpStream,
    connection: Connection,
    plain: Cursor<Vec<u8>>,
}

impl Tls {
    fn start(socket: TcpStream, cfg: &Config) -> RemoteResult<Self> {
        let connection = Connection::client(cfg).map_err(|_| Error::Tls)?;
        let mut tls = Self {
            socket,
            connection,
            plain: Cursor::default(),
        };
        loop {
            match tls.connection.handshake().map_err(|_| Error::Tls)? {
                HandshakeStatus::Complete => {
                    tls.flush_wire().map_err(|_| Error::Network)?;
                    return Ok(tls);
                }
                HandshakeStatus::WantWrite => tls.flush_wire().map_err(|_| Error::Network)?,
                HandshakeStatus::WantRead => tls.ingest().map_err(|_| Error::Tls)?,
            }
        }
    }

    fn ingest(&mut self) -> io::Result<()> {
        let mut buf = [0u8; 16 * 1024];
        let n = self.socket.read(&mut buf)?;
        if n == 0 {
            // The FTP completion reply cannot authenticate missing TLS records.
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let consumed = self.connection.feed(&buf[..n]).map_err(tls_io)?;
        if consumed != n {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn flush_wire(&mut self) -> io::Result<()> {
        loop {
            let output = self.connection.pop().map_err(tls_io)?;
            if output.is_empty() {
                break;
            }
            self.socket.write_all(&output)?;
        }
        self.socket.flush()
    }

    fn finish_upload(&mut self) -> io::Result<()> {
        self.connection.close().map_err(tls_io)?;
        self.flush_wire()?;
        self.socket.shutdown(Shutdown::Write)
    }
}

fn tls_io(_: purecrypto::tls::Error) -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Read for Tls {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let n = self.plain.read(buf)?;
            if n != 0 {
                return Ok(n);
            }
            self.plain = Cursor::new(self.connection.recv().map_err(tls_io)?);
            if !self.plain.get_ref().is_empty() {
                continue;
            }
            if self.connection.received_close_notify() {
                return Ok(0);
            }
            self.ingest()?;
            self.flush_wire()?;
        }
    }
}

impl Write for Tls {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = data.len().min(16 * 1024);
        if n > 0 {
            self.connection.send(&data[..n]).map_err(tls_io)?;
            self.flush_wire()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_wire()
    }
}

enum Channel {
    Plain(TcpStream),
    Secure(Box<Tls>),
}

impl Read for Channel {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(socket) => socket.read(buf),
            Self::Secure(socket) => socket.read(buf),
        }
    }
}
impl Write for Channel {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(socket) => socket.write(buf),
            Self::Secure(socket) => socket.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(socket) => socket.flush(),
            Self::Secure(socket) => socket.flush(),
        }
    }
}

impl Channel {
    fn finish_upload(&mut self) -> io::Result<()> {
        match self {
            Channel::Plain(socket) => socket.shutdown(Shutdown::Write),
            Channel::Secure(socket) => socket.finish_upload(),
        }
    }
}

struct Reply {
    code: u16,
    lines: Vec<String>,
}

pub(super) struct Ftp {
    control: BufReader<Channel>,
    peer: SocketAddr,
    roots: Option<RootCertStore>,
    host: String,
    session: Option<ResumptionSession>,
    dead: bool,
    mlst: bool,
    mlsd: bool,
}

impl Ftp {
    pub(super) fn connect(
        endpoint: &Endpoint,
        username: &str,
        password: &str,
    ) -> RemoteResult<Self> {
        let stream = endpoint.connect()?;
        let peer = stream.peer_addr().map_err(|_| Error::Network)?;
        let mut ftp = Self {
            control: BufReader::new(Channel::Plain(stream)),
            peer,
            roots: None,
            host: endpoint.host.clone(),
            session: None,
            dead: false,
            mlst: true,
            mlsd: true,
        };
        let greeting = ftp.reply()?;
        let greeting = if greeting.code == 120 {
            ftp.reply()?
        } else {
            greeting
        };
        expect(greeting, &[220])?;
        if endpoint.scheme == Scheme::Ftps {
            expect(ftp.command("AUTH", Some("TLS"))?, &[234]).map_err(|_| Error::Tls)?;
            if !ftp.control.buffer().is_empty() {
                return Err(Error::Tls);
            }
            let Channel::Plain(socket) = ftp.control.into_inner() else {
                return Err(Error::Tls);
            };
            // The operating system supplies trust anchors. All TLS and certificate
            // verification stays in the Rust TLS engine. An empty store fails closed.
            let mut roots = RootCertStore::new();
            for cert in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add_der(cert.as_ref().to_vec());
            }
            if roots.is_empty() {
                return Err(Error::Tls);
            }
            ftp.control = BufReader::new(Channel::Secure(Box::new(Tls::start(
                socket,
                &tls_config(&ftp.host, &roots, None),
            )?)));
            ftp.roots = Some(roots);
        }
        match ftp.command("USER", Some(username))?.code {
            230 => (),
            331 => expect(ftp.command("PASS", Some(password))?, &[230])
                .map_err(|_| Error::Authentication)?,
            _ => return Err(Error::Authentication),
        }
        if endpoint.scheme == Scheme::Ftps {
            expect(ftp.command("PBSZ", Some("0"))?, &[200]).map_err(|_| Error::Tls)?;
            expect(ftp.command("PROT", Some("P"))?, &[200]).map_err(|_| Error::Tls)?;
        }
        expect(ftp.command("TYPE", Some("I"))?, &[200])?;
        Ok(ftp)
    }

    fn command(&mut self, command: &str, argument: Option<&str>) -> RemoteResult<Reply> {
        if self.dead {
            return Err(Error::Network);
        }
        let mut message = Zeroizing::new(String::with_capacity(
            command.len() + argument.map_or(2, |s| s.len() + 3),
        ));
        message.push_str(command);
        if let Some(argument) = argument {
            if argument
                .bytes()
                .any(|b| matches!(b, b'\r' | b'\n' | 0 | 255))
            {
                return Err(Error::InvalidConfig);
            }
            message.push(' ');
            message.push_str(argument);
        }
        message.push_str("\r\n");
        self.control
            .get_mut()
            .write_all(message.as_bytes())
            .map_err(|_| {
                self.dead = true;
                Error::Network
            })?;
        self.reply()
    }

    fn reply(&mut self) -> RemoteResult<Reply> {
        let result = read_reply(&mut self.control);
        if result.is_err() || result.as_ref().is_ok_and(|r| r.code == 421) {
            self.dead = true;
        }
        result
    }

    fn passive(&mut self) -> RemoteResult<TcpStream> {
        let reply = self.command("EPSV", None)?;
        let port = match reply.code {
            229 => epsv(&reply)?,
            500 | 501 | 502 | 504 | 522 if self.peer.is_ipv4() => {
                let reply = self.command("PASV", None)?;
                if reply.code != 227 {
                    return Err(reply_error(reply.code));
                }
                pasv(&reply)?
            }
            _ => return Err(reply_error(reply.code)),
        };
        if port == 0 || port == self.peer.port() {
            return Err(Error::Protocol);
        }
        // EPSV supplies only a port. For legacy PASV, ignore its address and
        // bind the data channel to the already connected control peer.
        dial(SocketAddr::new(self.peer.ip(), port))
    }

    fn data<T>(
        &mut self,
        command: &str,
        path: &str,
        task: impl FnOnce(&mut Channel) -> RemoteResult<T>,
    ) -> RemoteResult<T> {
        let socket = self.passive()?;
        let start = self.command(command, (!path.is_empty()).then_some(path))?;
        expect(start, &[125, 150])?;
        let data = if let Some(roots) = &self.roots {
            if let Channel::Secure(session) = self.control.get_mut()
                && let Some(ticket) = session.connection.take_session()
            {
                self.session = Some(ticket);
            }
            Tls::start(socket, &tls_config(&self.host, roots, self.session.clone()))
                .map(|socket| Channel::Secure(Box::new(socket)))
        } else {
            Ok(Channel::Plain(socket))
        };
        let outcome = data.and_then(|mut data| task(&mut data));
        if outcome.is_err() {
            // An interrupted data command can leave both 426 and 226 on
            // the control stream. Dispose of the session to avoid ambiguity.
            self.dead = true;
            return outcome;
        }
        let ending = self.reply()?;
        if ending.code == 426 {
            self.dead = true;
        }
        expect(ending, &[226, 250])?;
        outcome
    }
}

fn tls_config(host: &str, roots: &RootCertStore, session: Option<ResumptionSession>) -> Config {
    let mut builder = Config::builder()
        .os_rng()
        .server_name(host)
        .roots(roots.clone_store())
        .max_early_data(0);
    if let Some(session) = session {
        builder = builder.resumption_session(session);
    }
    builder.build()
}

fn read_reply(reader: &mut dyn BufRead) -> RemoteResult<Reply> {
    fn line(reader: &mut dyn BufRead) -> RemoteResult<(usize, String)> {
        let mut raw = Vec::new();
        let length = reader
            .take(LINE_LIMIT + 1)
            .read_until(b'\n', &mut raw)
            .map_err(|_| Error::Network)?;
        if length == 0 {
            return Err(Error::Network);
        }
        if length as u64 > LINE_LIMIT || !raw.ends_with(b"\r\n") {
            return Err(Error::Protocol);
        }
        raw.truncate(length - 2);
        Ok((length, String::from_utf8_lossy(&raw).into_owned()))
    }

    let (mut n, first) = line(reader)?;
    let code = first
        .get(..3)
        .and_then(|s| {
            s.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| s.parse::<u16>().ok())
                .flatten()
        })
        .filter(|c| (100..=599).contains(c))
        .ok_or(Error::Protocol)?;
    let mut lines = Vec::new();
    match first.as_bytes().get(3) {
        Some(b' ') => {
            return Ok(Reply {
                code,
                lines: vec![first],
            });
        }
        Some(b'-') => lines.push(first),
        _ => return Err(Error::Protocol),
    }
    let final_prefix = format!("{code} ");
    loop {
        let (length, next) = line(reader)?;
        n += length;
        if n as u64 > REPLY_LIMIT {
            return Err(Error::Limit);
        }
        let done = next.starts_with(&final_prefix);
        lines.push(next);
        if done {
            return Ok(Reply { code, lines });
        }
    }
}

fn expect(reply: Reply, allowed: &[u16]) -> RemoteResult<()> {
    if allowed.contains(&reply.code) {
        Ok(())
    } else {
        Err(reply_error(reply.code))
    }
}

fn reply_error(code: u16) -> Error {
    match code {
        421 | 425 | 426 | 450 | 451 | 452 => Error::Network,
        530 => Error::Authentication,
        // 550 conflates missing files and denied access. Only a successfully
        // listed parent can establish absence, so preserve ambiguity here.
        550 | 553 => Error::Permissions,
        521 => Error::Conflict,
        500 | 501 | 502 | 504 => Error::Unsupported,
        _ => Error::Protocol,
    }
}

fn payload(reply: &Reply) -> RemoteResult<&str> {
    let response = reply.lines.last().ok_or(Error::Protocol)?;
    let (_, message) = response.split_once('(').ok_or(Error::Protocol)?;
    message
        .split_once(')')
        .map(|(payload, _)| payload)
        .ok_or(Error::Protocol)
}

fn epsv(reply: &Reply) -> RemoteResult<u16> {
    let payload = payload(reply)?;
    let delim = payload
        .chars()
        .next()
        .filter(|c| c.is_ascii_graphic())
        .ok_or(Error::Protocol)?;
    let mut fields = payload.split(delim);
    if fields.next() != Some("") || fields.next() != Some("") || fields.next() != Some("") {
        return Err(Error::Protocol);
    }
    let port = fields
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(Error::Protocol)?;
    if fields.next() != Some("") || fields.next().is_some() {
        return Err(Error::Protocol);
    }
    Ok(port)
}

fn pasv(reply: &Reply) -> RemoteResult<u16> {
    let fields: Vec<u8> = payload(reply)?
        .split(',')
        .map(|n| n.trim().parse().map_err(|_| Error::Protocol))
        .collect::<RemoteResult<_>>()?;
    if fields.len() != 6 {
        return Err(Error::Protocol);
    }
    Ok(u16::from_be_bytes([fields[4], fields[5]]))
}

impl Remote for Ftp {
    fn stat(&mut self, path: &str) -> RemoteResult<Option<Kind>> {
        if matches!(path, "" | "/") {
            // An authenticated FTP session always starts in a directory and
            // its virtual root is a directory. List it only when necessary.
            return Ok(Some(Kind::Directory));
        }
        if self.mlst {
            let reply = self.command("MLST", Some(path))?;
            match reply.code {
                250 => {
                    for line in &reply.lines {
                        if let Some(facts) = line.strip_prefix(' ')
                            && let Some(entry) = parse_mlsx(facts, false)?
                        {
                            return Ok(Some(entry.kind));
                        }
                    }
                    return Err(Error::Protocol);
                }
                500 | 501 | 502 | 504 => self.mlst = false,
                550 => (), // Resolve missing versus access denied using the parent.
                code => return Err(reply_error(code)),
            }
        }
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        let parent = if parent.is_empty() && path.starts_with('/') {
            "/"
        } else {
            parent
        };
        let mut matches = self
            .list(parent)?
            .into_iter()
            .filter(|entry| entry.name == name);
        let result = matches.next().map(|entry| entry.kind);
        if matches.next().is_some() {
            return Err(Error::Conflict);
        }
        Ok(result)
    }

    fn list(&mut self, path: &str) -> RemoteResult<Vec<Entry>> {
        fn read_data(channel: &mut Channel) -> RemoteResult<Vec<u8>> {
            let mut bytes = Vec::new();
            channel
                .take(LISTING_LIMIT + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| Error::Network)?;
            if bytes.len() as u64 > LISTING_LIMIT {
                return Err(Error::Limit);
            }
            Ok(bytes)
        }

        let (content, machine) = if self.mlsd {
            match self.data("MLSD", path, read_data) {
                Ok(content) => (content, true),
                Err(Error::Unsupported) if !self.dead => {
                    self.mlsd = false;
                    (self.data("LIST", path, read_data)?, false)
                }
                Err(error) => return Err(error),
            }
        } else {
            (self.data("LIST", path, read_data)?, false)
        };
        let text = std::str::from_utf8(&content).map_err(|_| Error::Protocol)?;
        let mut entries = Vec::new();
        for line in text.lines() {
            if line.is_empty() {
                continue;
            }
            if let Some(entry) = if machine {
                parse_mlsx(line, true)?
            } else {
                parse_list(line)?
            } {
                entries.push(entry);
                if entries.len() > DIRECTORY_LIMIT {
                    return Err(Error::Limit);
                }
            }
        }
        Ok(entries)
    }

    fn mkdir(&mut self, path: &str) -> RemoteResult<()> {
        expect(self.command("MKD", Some(path))?, &[250, 257])
    }

    fn read(&mut self, path: &str, out: &mut dyn Write, limit: u64) -> RemoteResult<()> {
        self.data("RETR", path, |data| {
            io::copy(&mut data.take(limit), out).map_err(|_| Error::Network)?;
            Ok(())
        })
    }

    fn upload(&mut self, path: &str, file: &mut dyn Read) -> RemoteResult<()> {
        self.data("STOR", path, |data| {
            io::copy(file, data).map_err(|_| Error::Network)?;
            data.finish_upload().map_err(|_| Error::Network)
        })
    }

    fn rename(&mut self, from: &str, to: &str) -> RemoteResult<()> {
        expect(self.command("RNFR", Some(from))?, &[350])?;
        expect(self.command("RNTO", Some(to))?, &[250])
    }

    fn remove(&mut self, path: &str) -> RemoteResult<()> {
        expect(self.command("DELE", Some(path))?, &[250])
    }
}

fn parse_mlsx(line: &str, leaf: bool) -> RemoteResult<Option<Entry>> {
    let (facts, name) = line.split_once(' ').ok_or(Error::Protocol)?;
    if !facts.ends_with(';') {
        return Err(Error::Protocol);
    }
    let mut size = None;
    let mut kind = None;
    for fact in facts.split_terminator(';') {
        let (key, value) = fact.split_once('=').ok_or(Error::Protocol)?;
        if key.eq_ignore_ascii_case("size") {
            size = Some(value.parse().map_err(|_| Error::Protocol)?);
        } else if key.eq_ignore_ascii_case("type") {
            if value.eq_ignore_ascii_case("cdir") || value.eq_ignore_ascii_case("pdir") {
                if leaf {
                    return Ok(None);
                }
                kind = Some(Kind::Directory);
            } else {
                kind = Some(match value.to_ascii_lowercase().as_str() {
                    "file" => Kind::File,
                    "dir" => Kind::Directory,
                    _ => Kind::Other,
                });
            }
        }
    }
    if matches!(name, "." | "..") && leaf {
        return Ok(None);
    }
    if leaf && !safe_leaf(name) {
        return Ok(None);
    }
    Ok(Some(Entry {
        name: name.to_owned(),
        kind: kind.ok_or(Error::Protocol)?,
        size,
    }))
}

// UNIX and DOS are the common fallbacks when MLSx is unavailable.
fn parse_list(line: &str) -> RemoteResult<Option<Entry>> {
    if line
        .strip_prefix("total ")
        .is_some_and(|s| s.trim().parse::<u64>().is_ok())
    {
        return Ok(None);
    }
    let mut rest = line.trim_start();
    let mut token = || {
        let (next, tail) = rest.split_once(char::is_whitespace)?;
        rest = tail.trim_start();
        Some(next)
    };
    let first = token().ok_or(Error::Protocol)?;
    let (kind, size) = if first.len() >= 10
        && first.as_bytes()[1..10]
            .iter()
            .all(|b| b"-rwxstST".contains(b))
    {
        let kind = match first.as_bytes()[0] {
            b'd' => Kind::Directory,
            b'-' => Kind::File,
            _ => Kind::Other,
        };
        for _ in 0..3 {
            token().ok_or(Error::Protocol)?;
        }
        let size = token().and_then(|value| value.parse().ok());
        for _ in 0..3 {
            token().ok_or(Error::Protocol)?;
        }
        (kind, size)
    } else if first.contains('-') && first.bytes().all(|b| b == b'-' || b.is_ascii_digit()) {
        token().ok_or(Error::Protocol)?; // time
        let size = token().ok_or(Error::Protocol)?;
        if size.eq_ignore_ascii_case("<dir>") {
            (Kind::Directory, None)
        } else {
            (Kind::File, Some(size.parse().map_err(|_| Error::Protocol)?))
        }
    } else {
        return Err(Error::Protocol);
    };
    let name = if kind == Kind::Other {
        rest.split_once(" -> ").map_or(rest, |(name, _)| name)
    } else {
        rest
    };
    if !safe_leaf(name) {
        return Ok(None);
    }
    Ok(Some(Entry {
        name: name.to_owned(),
        kind,
        size,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passive_decoders_only_return_a_port() {
        let reply = |line: &str| read_reply(&mut Cursor::new(format!("{line}\r\n"))).unwrap();
        assert_eq!(epsv(&reply("229 passive (|||60200|)")), Ok(60200));
        assert_eq!(epsv(&reply("229 passive (!!!60200!)")), Ok(60200));
        assert_eq!(epsv(&reply("229 passive (||60200|)")), Err(Error::Protocol));
        assert_eq!(pasv(&reply("227 passive (203,0,113,7,235,40)")), Ok(60200));
        assert_eq!(
            pasv(&reply("227 passive (203,0,113,7,256,40)")),
            Err(Error::Protocol)
        );
    }

    #[test]
    fn reply_errors_do_not_retain_server_text() {
        let input = b"530-denied\r\n Password fixture-should-stay-private\r\n530 end\r\n";
        let reply = read_reply(&mut Cursor::new(input)).unwrap();
        let error = expect(reply, &[230]).unwrap_err();
        assert_eq!(error, Error::Authentication);
        assert!(!error.to_string().contains("fixture-should-stay-private"));
        assert!(read_reply(&mut Cursor::new(b"220 no line ending")).is_err());
    }

    #[test]
    fn types_and_sizes_are_preserved_in_directory_listings() {
        let entry = parse_mlsx("type=file;size=64; archive object", true)
            .unwrap()
            .unwrap();
        assert!(matches!(entry.kind, Kind::File));
        assert_eq!(entry.size, Some(64));
        assert_eq!(entry.name, "archive object");
        let link = parse_mlsx("type=OS.unix=slink;size=9; remote-link", true)
            .unwrap()
            .unwrap();
        assert!(matches!(link.kind, Kind::Other));
        let dir = parse_list("drwx------ 1 alice users 4096 Dec 14 16:00 .archive")
            .unwrap()
            .unwrap();
        assert!(matches!(dir.kind, Kind::Directory));
        assert_eq!(dir.name, ".archive");
        let object = parse_list("12-14-26  04:00PM  64  archive object")
            .unwrap()
            .unwrap();
        assert!(matches!(object.kind, Kind::File));
        assert_eq!(object.size, Some(64));
        assert_eq!(object.name, "archive object");
    }
}
