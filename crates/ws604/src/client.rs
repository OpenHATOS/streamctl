use std::time::Duration;

use chrono::NaiveDateTime;
use futures_util::SinkExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tracing::{field::Empty, info_span, Instrument, Span};

use crate::{alarm_setup, clock_setup, default_setup, Alarm, Button, Error, Presets};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long to keep the connection open after sending a button. The clock
/// ignores a press if the connection closes right behind it (seen on V2.06D).
const DEFAULT_LINGER: Duration = Duration::from_millis(500);

/// Talks to one clock. Cheap to clone; every call opens its own connection.
#[derive(Debug, Clone)]
pub struct Ws604Client {
    host: String,
    http_port: u16,
    ws_port: u16,
    timeout: Duration,
    linger: Duration,
}

impl Ws604Client {
    /// `host` is a bare name or address, e.g. `clock.example.com` or `192.168.1.50`.
    pub fn new(host: &str) -> Result<Self, Error> {
        let bad = host.is_empty()
            || host
                .chars()
                .any(|c| c.is_whitespace() || "/:@?#\\".contains(c));
        if bad {
            return Err(Error::BadHost(host.into()));
        }
        Ok(Self {
            host: host.into(),
            http_port: 80,
            ws_port: 81,
            timeout: DEFAULT_TIMEOUT,
            linger: DEFAULT_LINGER,
        })
    }

    #[doc(hidden)]
    pub fn with_ports(mut self, http: u16, ws: u16) -> Self {
        self.http_port = http;
        self.ws_port = ws;
        self
    }

    #[doc(hidden)]
    pub fn with_timeout(mut self, t: Duration) -> Self {
        self.timeout = t;
        self
    }

    #[doc(hidden)]
    pub fn with_linger(mut self, t: Duration) -> Self {
        self.linger = t;
        self
    }

    /// Press one button of the stock remote.
    pub async fn send_button(&self, b: Button) -> Result<(), Error> {
        self.send_buttons(&[b], Duration::ZERO).await
    }

    /// Press several buttons in order over one connection, `gap` apart.
    pub async fn send_buttons(&self, list: &[Button], gap: Duration) -> Result<(), Error> {
        // Spans carry the operation and outcome only: no host, port or button names.
        let span = info_span!(
            "ws604.send_buttons",
            operation = "button",
            button_count = list.len(),
            outcome = Empty
        );
        let result = self
            .send_buttons_inner(list, gap)
            .instrument(span.clone())
            .await;
        finish(&span, &result);
        result
    }

    async fn send_buttons_inner(&self, list: &[Button], gap: Duration) -> Result<(), Error> {
        let url = format!("ws://{}:{}/", self.host, self.ws_port);
        let limit = self.timeout + gap * list.len() as u32;
        timeout(limit, async {
            let (mut ws, _) = tokio_tungstenite::connect_async(url)
                .await
                .map_err(|e| Error::Ws(e.to_string()))?;
            for (i, b) in list.iter().enumerate() {
                if i > 0 {
                    tokio::time::sleep(gap).await;
                }
                ws.send(Message::text(b.frame()))
                    .await
                    .map_err(|e| Error::Ws(e.to_string()))?;
            }
            tokio::time::sleep(self.linger).await;
            let _ = ws.close(None).await;
            Ok(())
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    /// Set the clock to `t` (local date and time).
    pub async fn set_time(&self, t: NaiveDateTime) -> Result<(), Error> {
        self.post("set_time", "/clockSetup", &clock_setup(t)).await
    }

    pub async fn set_alarm(&self, a: &Alarm) -> Result<(), Error> {
        self.post("set_alarm", "/alarmSetup", &alarm_setup(a)?)
            .await
    }

    pub async fn set_presets(&self, p: &Presets) -> Result<(), Error> {
        self.post("set_presets", "/defaultSetup", &default_setup(p)?)
            .await
    }

    /// POST a form. Write replies are unverified on the device, so any
    /// 2xx or 3xx status counts as success; the body is never read.
    async fn post(&self, operation: &'static str, path: &str, body: &str) -> Result<(), Error> {
        let span = info_span!(
            "ws604.http_post",
            operation,
            http.status_code = Empty,
            outcome = Empty
        );
        let result = self.post_inner(path, body).instrument(span.clone()).await;
        finish(&span, &result);
        result
    }

    async fn post_inner(&self, path: &str, body: &str) -> Result<(), Error> {
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/x-www-form-urlencoded\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.host,
            body.len()
        );
        timeout(self.timeout, async {
            let mut s = TcpStream::connect((self.host.as_str(), self.http_port)).await?;
            s.write_all(request.as_bytes()).await?;
            // Only the status line matters; don't wait for the connection to close.
            let mut buf = Vec::new();
            let mut chunk = [0u8; 512];
            while !buf.windows(2).any(|w| w == b"\r\n") && buf.len() < 4096 {
                let n = s.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            let line =
                String::from_utf8_lossy(buf.split(|&b| b == b'\r').next().unwrap_or_default())
                    .into_owned();
            let status: u16 = line
                .split_whitespace()
                .nth(1)
                .and_then(|c| c.parse().ok())
                .ok_or_else(|| Error::Ws(format!("bad status line {line:?}")))?;
            Span::current().record("http.status_code", status);
            if (200..400).contains(&status) {
                Ok(())
            } else {
                Err(Error::Status(status))
            }
        })
        .await
        .map_err(|_| Error::Timeout)?
    }
}

/// Record how a request ended on its span. The daemon logs the failure once.
fn finish(span: &Span, result: &Result<(), Error>) {
    match result {
        Ok(()) => span.record("outcome", "ok"),
        Err(Error::Timeout) => span.record("outcome", "timeout"),
        Err(_) => span.record("outcome", "error"),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use streamctl_telemetry::testing::{capture, Capture};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;

    async fn ws_mock() -> (u16, oneshot::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
            use futures_util::StreamExt;
            if let Some(Ok(Message::Text(t))) = ws.next().await {
                let _ = tx.send(t.to_string());
            }
        });
        (port, rx)
    }

    /// Replies with `reply` and sends back the raw request it received.
    async fn http_mock(reply: &'static str) -> (u16, oneshot::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut got = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = s.read(&mut chunk).await.unwrap();
                got.extend_from_slice(&chunk[..n]);
                let text = String::from_utf8_lossy(&got).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(0);
                    if body.len() >= len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            s.write_all(reply.as_bytes()).await.unwrap();
            let _ = tx.send(String::from_utf8_lossy(&got).into_owned());
        });
        (port, rx)
    }

    #[tokio::test]
    async fn send_button_sends_hash_code_frame() {
        let _cap = capture(); // other tests' spans must not leak in
        let (port, rx) = ws_mock().await;
        let c = Ws604Client::new("127.0.0.1")
            .unwrap()
            .with_ports(1, port)
            .with_linger(Duration::ZERO);
        c.send_button(Button::PlayPause).await.unwrap();
        assert_eq!(rx.await.unwrap(), "#39015");
    }

    #[tokio::test]
    async fn connection_stays_open_after_the_frame() {
        let _cap = capture(); // other tests' spans must not leak in
        use futures_util::StreamExt;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
            ws.next().await; // the frame
            let got_frame = std::time::Instant::now();
            ws.next().await; // returns when the client closes
            let _ = tx.send(got_frame.elapsed());
        });
        let c = Ws604Client::new("127.0.0.1")
            .unwrap()
            .with_ports(1, port)
            .with_linger(Duration::from_millis(300));
        c.send_button(Button::M1).await.unwrap();
        assert!(rx.await.unwrap() >= Duration::from_millis(250));
    }

    #[tokio::test]
    async fn send_buttons_uses_one_connection_in_order() {
        let _cap = capture(); // other tests' spans must not leak in
        use futures_util::StreamExt;
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
            let mut got = vec![];
            while let Some(Ok(m)) = ws.next().await {
                if let Message::Text(t) = m {
                    got.push(t.to_string());
                }
            }
            let _ = tx.send(got);
        });
        let c = Ws604Client::new("127.0.0.1")
            .unwrap()
            .with_ports(1, port)
            .with_linger(Duration::ZERO);
        c.send_buttons(
            &[Button::ModePlus, Button::ModePlus, Button::PlayPause],
            Duration::from_millis(1),
        )
        .await
        .unwrap();
        assert_eq!(rx.await.unwrap(), ["#49725", "#49725", "#39015"]);
    }

    #[tokio::test]
    async fn set_time_posts_the_form() {
        let _cap = capture(); // other tests' spans must not leak in
        let (port, rx) = http_mock("HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").await;
        let c = Ws604Client::new("127.0.0.1").unwrap().with_ports(port, 1);
        let t = NaiveDate::from_ymd_opt(2026, 12, 7)
            .unwrap()
            .and_hms_opt(9, 5, 3)
            .unwrap();
        c.set_time(t).await.unwrap();
        let req = rx.await.unwrap();
        assert!(req.starts_with("POST /clockSetup HTTP/1.1\r\n"), "{req}");
        assert!(req.contains("Content-Type: application/x-www-form-urlencoded\r\n"));
        let body = "y=26&m=12&d=7&w=1&h=9&min=5&s=3&submit=";
        assert!(req.contains(&format!("Content-Length: {}\r\n", body.len())));
        assert!(req.ends_with(body));
    }

    #[tokio::test]
    async fn server_error_is_an_error_and_redirect_is_fine() {
        let _cap = capture(); // other tests' spans must not leak in
        let (port, _rx) = http_mock("HTTP/1.1 500 Oops\r\n\r\n").await;
        let c = Ws604Client::new("127.0.0.1").unwrap().with_ports(port, 1);
        let p = Presets {
            m2: (1, 1),
            m3: (1, 1),
            m4: (1, 1),
        };
        assert!(matches!(c.set_presets(&p).await, Err(Error::Status(500))));
        let (port, _rx) = http_mock("HTTP/1.1 302 Found\r\nLocation: /\r\n\r\n").await;
        let c = Ws604Client::new("127.0.0.1").unwrap().with_ports(port, 1);
        c.set_presets(&p).await.unwrap();
    }

    #[tokio::test]
    async fn silent_server_times_out() {
        let _cap = capture(); // other tests' spans must not leak in
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (_s, _) = l.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let c = Ws604Client::new("127.0.0.1")
            .unwrap()
            .with_ports(1, port)
            .with_timeout(Duration::from_millis(200));
        assert!(matches!(
            c.send_button(Button::M1).await,
            Err(Error::Timeout)
        ));
    }

    #[test]
    fn rejects_urls_as_hosts() {
        for h in ["http://clock", "clock/x", "clock:81", "", "a b"] {
            assert!(matches!(Ws604Client::new(h), Err(Error::BadHost(_))), "{h}");
        }
        assert!(Ws604Client::new("clock.example.com").is_ok());
    }

    #[tokio::test]
    async fn send_buttons_span_has_no_host_and_records_outcome() {
        let cap = capture();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            use futures_util::StreamExt;
            let (s, _) = l.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
            while ws.next().await.is_some() {}
        });
        let c = Ws604Client::new("127.0.0.1")
            .unwrap()
            .with_ports(1, port)
            .with_linger(Duration::ZERO);
        c.send_buttons(
            &[Button::ModePlus, Button::ModePlus, Button::PlayPause],
            Duration::from_millis(1),
        )
        .await
        .unwrap();
        let spans = cap.spans_named("ws604.send_buttons");
        assert_eq!(spans.len(), 1);
        assert_eq!(
            Capture::span_attr(&spans[0], "outcome").as_deref(),
            Some("ok")
        );
        assert_eq!(
            Capture::span_attr(&spans[0], "button_count").as_deref(),
            Some("3")
        );
        assert_eq!(
            Capture::span_attr(&spans[0], "operation").as_deref(),
            Some("button")
        );
        let text = cap.all_text();
        assert!(
            !text.contains("127.0.0.1")
                && !text.contains("play_pause")
                && !text.contains("PlayPause"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn http_error_span_records_status_and_error_outcome() {
        let cap = capture();
        let (port, _rx) = http_mock("HTTP/1.1 500 Oops\r\n\r\n").await;
        let c = Ws604Client::new("127.0.0.1").unwrap().with_ports(port, 1);
        let p = Presets {
            m2: (1, 1),
            m3: (1, 1),
            m4: (1, 1),
        };
        assert!(c.set_presets(&p).await.is_err());
        let spans = cap.spans_named("ws604.http_post");
        assert_eq!(spans.len(), 1);
        assert_eq!(
            Capture::span_attr(&spans[0], "http.status_code").as_deref(),
            Some("500")
        );
        assert_eq!(
            Capture::span_attr(&spans[0], "outcome").as_deref(),
            Some("error")
        );
        assert_eq!(
            Capture::span_attr(&spans[0], "operation").as_deref(),
            Some("set_presets")
        );
        assert!(
            !cap.log_bodies()
                .iter()
                .any(|b| b.contains("ws604 request failed")),
            "the daemon reports the failure once"
        );
        assert!(!cap.all_text().contains("127.0.0.1"));
    }

    #[tokio::test]
    async fn timeout_span_outcome() {
        let cap = capture();
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (_s, _) = l.accept().await.unwrap();
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let c = Ws604Client::new("127.0.0.1")
            .unwrap()
            .with_ports(1, port)
            .with_timeout(Duration::from_millis(200));
        assert!(matches!(
            c.send_button(Button::M1).await,
            Err(Error::Timeout)
        ));
        let spans = cap.spans_named("ws604.send_buttons");
        assert_eq!(
            Capture::span_attr(&spans[0], "outcome").as_deref(),
            Some("timeout")
        );
    }
}
