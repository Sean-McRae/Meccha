//! A large request body that notices how fast the line to the server takes
//! it. A long talk with pictures is megabytes, sent again with every step,
//! and on a weak line that is most of the step.

use bytes::Bytes;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

const PIECE: usize = 32 * 1024;
/// The first part only fills the buffers on this side; what follows goes at
/// the pace of the line.
const BUFFERED: usize = 640 * 1024;
/// A body of this size is worth measuring.
pub const LARGE: usize = 1024 * 1024;

/// Bytes a second, once enough has gone out, and when the last of it went.
#[derive(Clone, Default)]
pub struct Pace(Arc<Mutex<Option<f64>>>, Arc<Mutex<Option<Instant>>>);

impl Pace {
    pub fn get(&self) -> Option<f64> {
        *self.0.lock().unwrap()
    }

    pub fn last(&self) -> Option<Instant> {
        *self.1.lock().unwrap()
    }
}

struct Upload {
    left: Bytes,
    gone: usize,
    /// When the buffers were full, and how much had gone by then.
    from: Option<(Instant, usize)>,
    pace: Pace,
    /// Told when the last of it is on its way.
    tell: Option<Arc<super::reach::Reach>>,
}

/// `body`, and `reach` hears when it has gone out.
pub fn told(body: Vec<u8>, reach: Arc<super::reach::Reach>) -> reqwest::Body {
    reqwest::Body::wrap(Upload { left: body.into(), gone: 0, from: None, pace: Pace::default(), tell: Some(reach) })
}

/// `body`, with its length known to the server as usual, and its pace.
pub fn measured(body: Vec<u8>) -> (reqwest::Body, Pace) {
    let pace = Pace::default();
    (reqwest::Body::wrap(Upload { left: body.into(), gone: 0, from: None, pace: pace.clone(), tell: None }), pace)
}

impl http_body::Body for Upload {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<http_body::Frame<Bytes>, Self::Error>>> {
        if self.left.is_empty() {
            return Poll::Ready(None);
        }
        let take = self.left.len().min(PIECE);
        let piece = self.left.split_to(take);
        match self.from {
            None if self.gone >= BUFFERED => self.from = Some((Instant::now(), self.gone)),
            Some((since, before)) if self.left.is_empty() => {
                let took = since.elapsed().max(Duration::from_millis(1));
                *self.pace.0.lock().unwrap() = Some((self.gone - before) as f64 / took.as_secs_f64());
            }
            _ => {}
        }
        self.gone += take;
        *self.pace.1.lock().unwrap() = Some(Instant::now());
        if self.left.is_empty() {
            if let Some(reach) = self.tell.take() {
                reach.went_out();
            }
        }
        Poll::Ready(Some(Ok(http_body::Frame::data(piece))))
    }

    fn is_end_stream(&self) -> bool {
        self.left.is_empty()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.left.len() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// A server that takes the body at `rate` bytes a second.
    async fn sent_to(rate: usize, size: usize) -> (Option<f64>, String, usize) {
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.set_recv_buffer_size(32 * 1024).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = socket.listen(1).unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
            while !head.ends_with(b"\r\n\r\n") {
                stream.read_exact(&mut byte).await.unwrap();
                head.push(byte[0]);
            }
            let (started, mut got, mut part) = (Instant::now(), 0, vec![0u8; 16 * 1024]);
            while got < size {
                got += stream.read(&mut part).await.unwrap();
                let due = Duration::from_secs_f64(got as f64 / rate as f64);
                tokio::time::sleep(due.saturating_sub(started.elapsed())).await;
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await.unwrap();
            (String::from_utf8(head).unwrap().to_lowercase(), got)
        });
        let (body, pace) = measured(vec![b'x'; size]);
        assert!(reqwest::Client::builder().no_proxy().build().unwrap().post(url).body(body).send().await.unwrap().status().is_success());
        let (head, got) = server.await.unwrap();
        (pace.get(), head, got)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_pace_of_a_slow_line_is_seen_and_the_length_is_told() {
        // Large enough that what the system itself buffers matters little.
        let (rate, size) = (8_000_000, 12_000_000);
        let (pace, head, got) = sent_to(rate, size).await;
        let pace = pace.unwrap();
        assert!(pace > rate as f64 * 0.4 && pace < rate as f64 * 2.5, "{pace}");
        assert!(head.contains(&format!("content-length: {size}")) && !head.contains("chunked"), "{head}");
        assert_eq!(got, size);
        // Too small to say anything.
        assert_eq!(sent_to(rate, 300_000).await.0, None);
    }
}
