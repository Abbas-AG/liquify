//! Requests that don't hang on a dead connection: the ones kept open from before a sleep or on
//! another network can be dead without a word, and each was waited for until its timeout (12 s).

use parking_lot::Mutex;
use std::net::SocketAddr;
use std::sync::LazyLock;
use std::time::Duration;

/// An answer that takes longer than this is asked for once more.
const SLOW: Duration = Duration::from_millis(2500);

fn new() -> reqwest::Client {
    crate::http_client_builder().connect_timeout(Duration::from_secs(8)).build().unwrap_or_default()
}

/// The client in use, and how many came before it.
static NOW: LazyLock<Mutex<(u32, reqwest::Client)>> = LazyLock::new(|| Mutex::new((0, new())));

pub fn client() -> (u32, reqwest::Client) {
    NOW.lock().clone()
}

/// Client `n` didn't get an answer: all connections it kept are left, once.
pub fn renew(n: u32) -> reqwest::Client {
    let mut g = NOW.lock();
    if g.0 == n {
        *g = (n + 1, new());
    }
    g.1.clone()
}

/// Names looked up as the system does it, each IPv4 address given once more in its IPv6 form.
/// The connection library starts a second connection beside a first one that takes over 300 ms
/// only when there's an address of the other family too. Without it, a connection whose first
/// packet got lost waited 1, 3 or 7 s for the system to send another (measured at home, Dec
/// 2026: 8 in 100 connections, and most songs come from a server of their own).
pub struct Twice;

impl reqwest::dns::Resolve for Twice {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?.collect();
            Ok(Box::new(twice(found).into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn twice(mut found: Vec<SocketAddr>) -> Vec<SocketAddr> {
    // (With real IPv6 addresses among them there are two families already.)
    let v4: Vec<_> = found.iter().filter_map(|a| if let SocketAddr::V4(a) = a { Some(SocketAddr::from((a.ip().to_ipv6_mapped(), a.port()))) } else { None }).collect();
    if v4.len() == found.len() {
        found.extend(v4);
    }
    found
}

/// When a download last got anything.
static HEARD: Mutex<Option<std::time::Instant>> = Mutex::new(None);

pub fn heard() {
    *HEARD.lock() = Some(std::time::Instant::now());
}

/// Sends `req` (one that may be asked twice), and once more over a new connection when nothing
/// has come after [`SLOW`]: the first answer counts.
pub async fn send(req: reqwest::RequestBuilder) -> reqwest::Result<reqwest::Response> {
    let req = req.build()?;
    let (n, http) = client();
    let again = req.try_clone();
    let first = http.execute(req);
    tokio::pin!(first);
    let Some(again) = again else { return first.await };
    if let Ok(r) = tokio::time::timeout(SLOW, &mut first).await {
        return r;
    }
    // (A slow network that brings something else meanwhile: asking twice makes it slower.)
    if HEARD.lock().is_some_and(|at| at.elapsed() < SLOW) && let Ok(r) = tokio::time::timeout(SLOW, &mut first).await {
        return r;
    }
    let second = renew(n).execute(again);
    tokio::pin!(second);
    tokio::select! {
        r = &mut first => match r {
            Ok(r) => Ok(r),
            Err(_) => second.await,
        },
        r = &mut second => match r {
            Ok(r) => Ok(r),
            Err(_) => first.await,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn an_address_reached_two_ways() {
        let v4: SocketAddr = "1.2.3.4:0".parse().unwrap();
        let v6: SocketAddr = "[2a00::1]:0".parse().unwrap();
        assert_eq!(twice(vec![v4]), [v4, "[::ffff:1.2.3.4]:0".parse().unwrap()]);
        assert_eq!(twice(vec![v6, v4]), [v6, v4]);
        assert!(twice(vec![]).is_empty());
        // (The second form reaches an IPv4 server.)
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mapped = twice(vec![l.local_addr().unwrap()])[1];
        assert!(mapped.is_ipv6());
        tokio::net::TcpStream::connect(mapped).await.unwrap();
    }

    #[tokio::test]
    async fn a_dead_connection_is_not_waited_for() {
        crate::install_crypto_provider();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        tokio::spawn(async move {
            let mut kept = vec![];
            for n in 0.. {
                let (mut s, _) = l.accept().await.unwrap();
                let _ = s.read(&mut [0; 1024]).await;
                if n > 0 {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok").await;
                }
                kept.push(s);
            }
        });
        let at = std::time::Instant::now();
        let r = send(reqwest::Client::new().get(&url).timeout(Duration::from_secs(12))).await.unwrap();
        assert_eq!(r.text().await.unwrap(), "ok");
        assert!((SLOW..SLOW * 2).contains(&at.elapsed()), "{:?}", at.elapsed());
        // The connections kept are all left with it; only one of two who noticed does that.
        let n = client().0;
        assert!(n > 0);
        renew(n - 1);
        assert_eq!(client().0, n);
    }
}
