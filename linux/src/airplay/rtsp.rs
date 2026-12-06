//! Minimal RTSP/HTTP request parsing and response encoding for the AirPlay control channel.

use std::collections::HashMap;

const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;

#[derive(Debug, PartialEq)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub protocol: String,
    /// Lower-case header names.
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

#[derive(Debug, PartialEq)]
pub enum Parse {
    /// Need more bytes.
    Partial,
    /// A request and the number of bytes it used.
    Done(Request, usize),
    Invalid(&'static str),
}

pub fn parse(buf: &[u8]) -> Parse {
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if buf.len() > MAX_HEAD {
            Parse::Invalid("header too long")
        } else {
            Parse::Partial
        };
    };
    let Ok(head) = std::str::from_utf8(&buf[..end]) else {
        return Parse::Invalid("header not UTF-8");
    };
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(url), Some(protocol)) = (first.next(), first.next(), first.next())
    else {
        return Parse::Invalid("bad request line");
    };
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let len = match headers.get("content-length").map(|v| v.parse::<usize>()) {
        None => 0,
        Some(Ok(n)) if n <= MAX_BODY => n,
        _ => return Parse::Invalid("bad content-length"),
    };
    let start = end + 4;
    if buf.len() < start + len {
        return Parse::Partial;
    }
    let path = url.split('?').next().unwrap_or(url);
    // RTSP URLs are absolute (rtsp://host/id); handlers only care about HTTP-style paths.
    let path = if path.starts_with("rtsp://") {
        "*"
    } else {
        path
    };
    Parse::Done(
        Request {
            method: method.into(),
            path: path.into(),
            protocol: protocol.into(),
            headers,
            body: buf[start..start + len].to_vec(),
        },
        start + len,
    )
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl Default for Response {
    fn default() -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
}

impl Response {
    pub fn status(status: u16) -> Self {
        Self {
            status,
            ..Default::default()
        }
    }

    pub fn with_body(body: Vec<u8>, content_type: &str) -> Self {
        Self {
            status: 200,
            headers: vec![("Content-Type", content_type.into())],
            body,
        }
    }

    pub fn encode(&self, req: &Request, server: &str) -> Vec<u8> {
        let reason = match self.status {
            200 => "OK",
            400 => "Bad Request",
            404 => "Not Found",
            470 => "Connection Authorization Required",
            501 => "Not Implemented",
            _ => "Internal Server Error",
        };
        let mut out = format!("{} {} {}\r\n", req.protocol, self.status, reason);
        if let Some(cseq) = req.header("cseq") {
            out += &format!("CSeq: {cseq}\r\n");
        }
        out += &format!("Server: {server}\r\n");
        for (k, v) in &self.headers {
            out += &format!("{k}: {v}\r\n");
        }
        out += &format!("Content-Length: {}\r\n\r\n", self.body.len());
        let mut bytes = out.into_bytes();
        bytes.extend_from_slice(&self.body);
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pipelined_requests() {
        let raw = b"POST /pair-setup RTSP/1.0\r\nCSeq: 3\r\nContent-Length: 4\r\n\r\nabcdGET /info?x RTSP/1.0\r\nCSeq: 4\r\n\r\n";
        let Parse::Done(r, used) = parse(raw) else {
            panic!()
        };
        assert_eq!(
            (r.method.as_str(), r.path.as_str(), r.body.as_slice()),
            ("POST", "/pair-setup", &b"abcd"[..])
        );
        assert_eq!(r.header("cseq"), Some("3"));
        let Parse::Done(r2, used2) = parse(&raw[used..]) else {
            panic!()
        };
        assert_eq!(r2.path, "/info");
        assert_eq!(used + used2, raw.len());
    }

    #[test]
    fn partial_and_invalid() {
        assert_eq!(parse(b"GET /info RTSP/1.0\r\nCSeq: 1\r\n"), Parse::Partial);
        assert_eq!(
            parse(b"POST /x RTSP/1.0\r\nContent-Length: 5\r\n\r\nab"),
            Parse::Partial
        );
        assert_eq!(
            parse(b"POST /x RTSP/1.0\r\nContent-Length: -1\r\n\r\n"),
            Parse::Invalid("bad content-length")
        );
        assert_eq!(
            parse(b"GARBAGE\r\n\r\n"),
            Parse::Invalid("bad request line")
        );
        assert_eq!(
            parse(&[b'a'; MAX_HEAD + 1]),
            Parse::Invalid("header too long")
        );
    }

    #[test]
    fn rtsp_url_and_response() {
        let Parse::Done(r, _) = parse(b"SETUP rtsp://10.0.0.2/123 RTSP/1.0\r\nCSeq: 7\r\n\r\n")
        else {
            panic!()
        };
        assert_eq!(r.path, "*");
        let out = Response::with_body(b"hi".to_vec(), "text/plain").encode(&r, "AirTunes/220.68");
        assert_eq!(
            out,
            b"RTSP/1.0 200 OK\r\nCSeq: 7\r\nServer: AirTunes/220.68\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nhi"
        );
    }
}
