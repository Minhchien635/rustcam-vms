use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

const HTTP_BUF_SIZE: usize = 16 * 1024;
const IDLE_TTL: Duration = Duration::from_secs(20);
const MAX_IDLE_PER_HOST: usize = 2;
const MAX_HEADER_BYTES: usize = 32 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

struct PooledHttpConn {
    stream: TcpStream,
    buf: Box<[u8; HTTP_BUF_SIZE]>,
    pos: usize,
    len: usize,
    last_used: Instant,
}

impl PooledHttpConn {
    fn connect(host: &str, port: u16, connect_timeout: Duration) -> Result<Self, String> {
        let addr_str = format!("{host}:{port}");
        let sock_addr = addr_str
            .to_socket_addrs()
            .map_err(|e| format!("Không phân giải được địa chỉ {addr_str}: {e}"))?
            .next()
            .ok_or_else(|| format!("Không tìm thấy IP cho {addr_str}"))?;

        let stream = TcpStream::connect_timeout(&sock_addr, connect_timeout)
            .map_err(|e| format!("Lỗi kết nối tới http://{addr_str}: {e}"))?;
        let _ = stream.set_nodelay(true);
        Ok(Self {
            stream,
            buf: Box::new([0u8; HTTP_BUF_SIZE]),
            pos: 0,
            len: 0,
            last_used: Instant::now(),
        })
    }

    fn read_byte(&mut self) -> std::io::Result<Option<u8>> {
        if self.pos < self.len {
            let b = self.buf[self.pos];
            self.pos += 1;
            return Ok(Some(b));
        }
        self.pos = 0;
        self.len = 0;
        let n = self.stream.read(&mut self.buf[..])?;
        if n == 0 {
            return Ok(None);
        }
        self.len = n;
        self.pos = 1;
        Ok(Some(self.buf[0]))
    }

    fn read_line_crlf(&mut self, max_len: usize) -> std::io::Result<Vec<u8>> {
        let mut line = Vec::with_capacity(64);
        while line.len() < max_len {
            match self.read_byte()? {
                Some(b) => {
                    line.push(b);
                    if line.ends_with(b"\r\n") {
                        return Ok(line);
                    }
                }
                None => {
                    return Err(std::io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "Kết nối HTTP đóng khi đọc dòng chunk",
                    ));
                }
            }
        }
        Err(std::io::Error::new(
            ErrorKind::InvalidData,
            "Dòng chunk HTTP vượt quá độ dài cho phép",
        ))
    }

    /// Reads up to `n` bytes; returns `(bytes_read, hit_clean_eof)`.
    fn read_up_to_n(&mut self, mut dst: &mut [u8]) -> std::io::Result<(usize, bool)> {
        let mut total = 0usize;
        let avail = self.len.saturating_sub(self.pos);
        if avail > 0 {
            let take = avail.min(dst.len());
            dst[..take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
            self.pos += take;
            total += take;
            dst = &mut dst[take..];
        }
        while !dst.is_empty() {
            if dst.len() >= HTTP_BUF_SIZE {
                let n = self.stream.read(dst)?;
                if n == 0 {
                    return Ok((total, true));
                }
                total += n;
                dst = &mut dst[n..];
            } else {
                self.pos = 0;
                self.len = 0;
                let n = self.stream.read(&mut self.buf[..])?;
                if n == 0 {
                    return Ok((total, true));
                }
                self.len = n;
                let take = n.min(dst.len());
                dst[..take].copy_from_slice(&self.buf[..take]);
                self.pos = take;
                total += take;
                dst = &mut dst[take..];
            }
        }
        Ok((total, false))
    }
}

static HTTP_CONN_POOL: OnceLock<Mutex<HashMap<String, Vec<PooledHttpConn>>>> = OnceLock::new();

fn pool_key(host: &str, port: u16) -> String {
    format!("{}:{port}", host.trim().to_ascii_lowercase())
}

fn take_pooled_conn(key: &str) -> Option<PooledHttpConn> {
    let mtx = HTTP_CONN_POOL.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = mtx.lock().unwrap_or_else(|e| e.into_inner());
    let list = map.get_mut(key)?;
    while let Some(conn) = list.pop() {
        if conn.last_used.elapsed() <= IDLE_TTL {
            return Some(conn);
        }
    }
    None
}

fn return_pooled_conn(key: String, mut conn: PooledHttpConn) {
    conn.last_used = Instant::now();
    let mtx = HTTP_CONN_POOL.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = mtx.lock().unwrap_or_else(|e| e.into_inner());
    let list = map.entry(key).or_default();
    list.retain(|c| c.last_used.elapsed() <= IDLE_TTL);
    if list.len() < MAX_IDLE_PER_HOST {
        list.push(conn);
    }
}

fn exchange_once(
    conn: &mut PooledHttpConn,
    req_head: &[u8],
    req_body: &[u8],
    read_timeout: Duration,
) -> Result<(u16, String, Vec<u8>, bool), (bool, std::io::Error)> {
    let _ = conn.stream.set_read_timeout(Some(read_timeout));
    let _ = conn.stream.set_write_timeout(Some(Duration::from_secs(5)));

    if let Err(e) = conn.stream.write_all(req_head).and_then(|_| {
        if !req_body.is_empty() {
            conn.stream.write_all(req_body)?;
        }
        conn.stream.flush()
    }) {
        return Err((true, e));
    }

    let mut hdr_bytes = Vec::with_capacity(512);
    let mut received_any = false;
    while hdr_bytes.len() < MAX_HEADER_BYTES {
        match conn.read_byte() {
            Ok(Some(b)) => {
                received_any = true;
                hdr_bytes.push(b);
                if hdr_bytes.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            Ok(None) => {
                let err = std::io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "Máy chủ đóng kết nối HTTP trước khi gửi đủ header",
                );
                return Err((!received_any, err));
            }
            Err(e) => {
                let can_retry = !received_any
                    && matches!(
                        e.kind(),
                        ErrorKind::ConnectionReset
                            | ErrorKind::ConnectionAborted
                            | ErrorKind::BrokenPipe
                            | ErrorKind::UnexpectedEof
                    );
                return Err((can_retry, e));
            }
        }
    }

    if !hdr_bytes.ends_with(b"\r\n\r\n") {
        return Err((
            false,
            std::io::Error::new(ErrorKind::InvalidData, "Header phản hồi HTTP không hợp lệ"),
        ));
    }

    let header_str = String::from_utf8_lossy(&hdr_bytes[..hdr_bytes.len() - 4]).into_owned();
    let mut lines = header_str.lines();
    let status_line = lines.next().unwrap_or("");
    let is_http_10 = status_line.starts_with("HTTP/1.0");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);

    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    let mut conn_close = false;
    let mut conn_keep_alive = false;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let k_trim = k.trim();
            let v_lower = v.trim().to_ascii_lowercase();
            if k_trim.eq_ignore_ascii_case("content-length") {
                if let Ok(n) = v_lower.parse::<usize>() {
                    content_length = Some(n.min(MAX_BODY_BYTES));
                }
            } else if k_trim.eq_ignore_ascii_case("transfer-encoding") && v_lower.contains("chunked")
            {
                is_chunked = true;
            } else if k_trim.eq_ignore_ascii_case("connection") {
                if v_lower.contains("close") {
                    conn_close = true;
                }
                if v_lower.contains("keep-alive") {
                    conn_keep_alive = true;
                }
            }
        }
    }

    let mut can_keep_alive = if is_http_10 {
        conn_keep_alive && !conn_close
    } else {
        !conn_close
    };

    let no_body_status =
        status_code == 204 || status_code == 304 || (100..200).contains(&status_code);

    let body = if no_body_status {
        Vec::new()
    } else if is_chunked {
        let mut out = Vec::with_capacity(2048);
        loop {
            let size_line = conn.read_line_crlf(256).map_err(|e| (false, e))?;
            let size_str = String::from_utf8_lossy(&size_line);
            let hex = size_str
                .trim_end_matches("\r\n")
                .split(';')
                .next()
                .unwrap_or("")
                .trim();
            let chunk_len = usize::from_str_radix(hex, 16).map_err(|_| {
                (
                    false,
                    std::io::Error::new(ErrorKind::InvalidData, "Kích thước chunk HTTP không hợp lệ"),
                )
            })?;
            if chunk_len == 0 {
                // Consume trailing headers up to final empty `\r\n`
                loop {
                    let trailer = conn.read_line_crlf(1024).map_err(|e| (false, e))?;
                    if trailer == b"\r\n" {
                        break;
                    }
                }
                break;
            }
            if out.len().saturating_add(chunk_len) > MAX_BODY_BYTES {
                can_keep_alive = false;
                break;
            }
            let prev_len = out.len();
            out.resize(prev_len + chunk_len, 0);
            let (got, eof) = conn
                .read_up_to_n(&mut out[prev_len..prev_len + chunk_len])
                .map_err(|e| (false, e))?;
            if eof || got < chunk_len {
                out.truncate(prev_len + got);
                can_keep_alive = false;
                break;
            }
            let mut crlf = [0u8; 2];
            let (_, eof_crlf) = conn.read_up_to_n(&mut crlf).map_err(|e| (false, e))?;
            if eof_crlf || crlf != *b"\r\n" {
                can_keep_alive = false;
                break;
            }
        }
        out
    } else if let Some(cl) = content_length {
        let mut out = vec![0u8; cl];
        if cl > 0 {
            let (got, eof) = conn.read_up_to_n(&mut out).map_err(|e| (false, e))?;
            if eof || got < cl {
                out.truncate(got);
                can_keep_alive = false;
            }
        }
        out
    } else {
        // Legacy embedded server omitted Content-Length and closes socket at EOF
        let mut out = Vec::with_capacity(4096);
        if conn.pos < conn.len {
            out.extend_from_slice(&conn.buf[conn.pos..conn.len]);
            conn.pos = 0;
            conn.len = 0;
        }
        conn.stream
            .read_to_end(&mut out)
            .map_err(|e| (false, e))?;
        can_keep_alive = false;
        out
    };

    Ok((status_code, header_str, body, can_keep_alive))
}

/// Executes an HTTP/1.1 request reusing an idle Keep-Alive TCP socket for `(host, port)`
/// when available, automatically reconnecting transparently if the device closed an idle socket.
pub fn send_http_keepalive(
    host: &str,
    port: u16,
    req_head: &str,
    req_body: &[u8],
    read_timeout: Duration,
    action_label: &str,
) -> Result<(u16, String, Vec<u8>), String> {
    let key = pool_key(host, port);

    if let Some(mut pooled) = take_pooled_conn(&key) {
        match exchange_once(&mut pooled, req_head.as_bytes(), req_body, read_timeout) {
            Ok((status, headers, body, keep)) => {
                if keep {
                    return_pooled_conn(key, pooled);
                }
                return Ok((status, headers, body));
            }
            Err((true, _stale_err)) => {
                // Idle connection was closed by remote DVR; fall through to fresh connect.
            }
            Err((false, e)) => {
                return Err(format!("Lỗi đọc phản hồi {action_label}: {e}"));
            }
        }
    }

    let mut fresh = PooledHttpConn::connect(host, port, Duration::from_secs(4))
        .map_err(|e| format!("{e} ({action_label})"))?;
    match exchange_once(&mut fresh, req_head.as_bytes(), req_body, read_timeout) {
        Ok((status, headers, body, keep)) => {
            if keep {
                return_pooled_conn(key, fresh);
            }
            Ok((status, headers, body))
        }
        Err((_retry, e)) => Err(format!("Lỗi giao tiếp HTTP {action_label}: {e}")),
    }
}

/// Immediately shuts down and clears all idle pooled HTTP Keep-Alive sockets so DVRs
/// release their HTTP worker threads on app exit or idle suspend.
pub fn close_all_pooled_connections() {
    if let Some(mtx) = HTTP_CONN_POOL.get() {
        let mut map = mtx.lock().unwrap_or_else(|e| e.into_inner());
        for (_, mut list) in map.drain() {
            for conn in list.drain(..) {
                let _ = conn.stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn test_http_keepalive_reuses_single_tcp_connection_and_decodes_chunked() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_t = Arc::clone(&accepts);

        let srv = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            accepts_t.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 1024];

            // Request 1: Content-Length Keep-Alive
            let _ = sock.read(&mut buf).unwrap();
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: keep-alive\r\n\r\nhello-world",
            )
            .unwrap();

            // Request 2 on SAME socket: Transfer-Encoding: chunked Keep-Alive
            let _ = sock.read(&mut buf).unwrap();
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nchunk\r\n4\r\n-two\r\n0\r\n\r\n",
            )
            .unwrap();
            // Explicitly close idle socket to test transparent reconnect on Request 3
            drop(sock);

            let (mut sock2, _) = listener.accept().unwrap();
            accepts_t.fetch_add(1, Ordering::SeqCst);
            let _ = sock2.read(&mut buf).unwrap();
            sock2
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nrecovered")
                .unwrap();
        });

        let req = format!(
            "GET /test HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: keep-alive\r\n\r\n"
        );
        let (s1, _, b1) =
            send_http_keepalive("127.0.0.1", port, &req, &[], Duration::from_secs(3), "/test1")
                .unwrap();
        assert_eq!(s1, 200);
        assert_eq!(b1, b"hello-world");

        let (s2, _, b2) =
            send_http_keepalive("127.0.0.1", port, &req, &[], Duration::from_secs(3), "/test2")
                .unwrap();
        assert_eq!(s2, 200);
        assert_eq!(b2, b"chunk-two");
        assert_eq!(accepts.load(Ordering::SeqCst), 1, "expected single TCP socket for req 1 & 2");

        let (s3, _, b3) =
            send_http_keepalive("127.0.0.1", port, &req, &[], Duration::from_secs(3), "/test3")
                .unwrap();
        assert_eq!(s3, 200);
        assert_eq!(b3, b"recovered");
        assert_eq!(accepts.load(Ordering::SeqCst), 2, "expected transparent reconnect on req 3");

        srv.join().unwrap();
    }

    #[test]
    fn test_close_all_pooled_connections_clears_pool() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = sock.read(&mut buf);
            let _ = sock.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\n\r\nok",
            );
            let _ = sock.read(&mut buf);
        });

        let req = format!(
            "GET /ping HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: keep-alive\r\n\r\n"
        );
        let (status, _, body) =
            send_http_keepalive("127.0.0.1", port, &req, &[], Duration::from_secs(2), "/ping")
                .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"ok");

        close_all_pooled_connections();
        let key = pool_key("127.0.0.1", port);
        assert!(take_pooled_conn(&key).is_none(), "pool should be empty after close_all");
        let _ = srv.join();
    }
}
