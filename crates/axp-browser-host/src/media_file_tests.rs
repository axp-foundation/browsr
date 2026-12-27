use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use axp_browser_net::CookieJar;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

use super::*;
use crate::socket_adapter::net_bridge::build_network_client_with_options;

#[derive(Clone, Copy, PartialEq)]
enum Server {
    Ranges,
    /// Ranges, but the second request ends without an answer.
    BreaksOnce,
    NoRanges,
    NotFound,
    /// The length in `Content-Range` changes after the first answer.
    Shifting,
}

fn file_bytes(len: usize) -> Vec<u8> {
    (0..len).map(|at| (at / 7 % 251) as u8).collect()
}

/// Serve `file` and count the requests.
async fn serve(file: Vec<u8>, server: Server) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let url = format!("http://{}/clip.mp4", listener.local_addr().expect("addr"));
    let count = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&count);
    let file = Arc::new(file);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let number = counter.fetch_add(1, Ordering::SeqCst);
            let file = Arc::clone(&file);
            tokio::spawn(async move {
                let mut request = Vec::new();
                while !request.windows(4).any(|end| end == b"\r\n\r\n") {
                    let mut buf = [0u8; 2048];
                    let read = stream.read(&mut buf).await.unwrap_or(0);
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&buf[..read]);
                }
                if server == Server::BreaksOnce && number == 1 {
                    return;
                }
                let text = String::from_utf8_lossy(&request).to_ascii_lowercase();
                let range = text
                    .lines()
                    .find_map(|line| line.strip_prefix("range: bytes="))
                    .and_then(|range| range.trim().split_once('-'))
                    .expect("every request asks for a range");
                let start: usize = range.0.parse().expect("start");
                let end = range.1.parse::<usize>().expect("end").min(file.len() - 1);
                let (head, body) = match server {
                    Server::NoRanges => ("200 OK".to_owned(), &file[..]),
                    Server::NotFound => ("404 Not Found".to_owned(), &b"no"[..]),
                    _ => {
                        let grown = usize::from(server == Server::Shifting) * number;
                        let len = file.len() + grown;
                        (
                            format!(
                                "206 Partial Content\r\nContent-Range: bytes {start}-{end}/{len}"
                            ),
                            &file[start..=end],
                        )
                    }
                };
                let head = format!(
                    "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(body).await;
            });
        }
    });
    (url, count)
}

fn network() -> MediaNetwork {
    let jar = Arc::new(Mutex::new(CookieJar::new()));
    MediaNetwork {
        client: build_network_client_with_options(true, None, false, jar).expect("client"),
        cookie_context: ("default".to_owned(), "http://127.0.0.1".to_owned()),
    }
}

#[tokio::test]
async fn reads_any_part_of_a_file_in_ranges() {
    let block = MAX_MEDIA_READ_BYTES;
    let bytes = file_bytes(block * 2 + 1234);
    for server in [Server::Ranges, Server::BreaksOnce] {
        let (url, _) = serve(bytes.clone(), server).await;
        let mut file = MediaFile::open(network(), url).await.expect("open");
        assert_eq!(file.len(), bytes.len() as u64);
        for (offset, len) in [
            (0, 100),
            (block - 10, 100),
            (block, 5000),
            (block * 2, 9999),
            (7, 300),
        ] {
            let got = file.read(offset as u64, len as u32).await.expect("read");
            assert!(!got.is_empty() && got.len() <= len);
            assert_eq!(got, bytes[offset..offset + got.len()], "at {offset}");
        }
        assert_eq!(file.read(bytes.len() as u64, 10).await, Ok(Vec::new()));
        assert_eq!(file.read(u64::MAX, 10).await, Ok(Vec::new()));
    }
}

#[tokio::test]
async fn repeated_reads_load_each_block_once() {
    let bytes = file_bytes(MAX_MEDIA_READ_BYTES * 3);
    let (url, count) = serve(bytes.clone(), Server::Ranges).await;
    let mut file = MediaFile::open(network(), url).await.expect("open");
    for _ in 0..2 {
        let mut at = 0;
        while at < bytes.len() {
            let got = file.read(at as u64, 100_000).await.expect("read");
            assert_eq!(got, bytes[at..at + got.len()]);
            at += got.len();
        }
    }
    assert_eq!(count.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn servers_without_ranges_send_the_whole_file() {
    let bytes = file_bytes(MAX_MEDIA_READ_BYTES + 99);
    let (url, count) = serve(bytes.clone(), Server::NoRanges).await;
    let mut file = MediaFile::open(network(), url).await.expect("open");
    let at = MAX_MEDIA_READ_BYTES + 90;
    assert_eq!(file.read(at as u64, 50).await.as_deref(), Ok(&bytes[at..]));
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn missing_and_changing_files_give_errors() {
    let (url, _) = serve(file_bytes(10), Server::NotFound).await;
    let err = MediaFile::open(network(), url).await.err().expect("error");
    assert!(err.contains("404"), "{err}");

    let (url, _) = serve(file_bytes(MAX_MEDIA_READ_BYTES * 2), Server::Shifting).await;
    let mut file = MediaFile::open(network(), url).await.expect("open");
    assert!(file.read(MAX_MEDIA_READ_BYTES as u64, 10).await.is_err());
}

#[tokio::test]
async fn private_addresses_stay_blocked() {
    let (url, count) = serve(file_bytes(10), Server::Ranges).await;
    let jar = Arc::new(Mutex::new(CookieJar::new()));
    let public_only = MediaNetwork {
        client: build_network_client_with_options(false, None, false, jar).expect("client"),
        cookie_context: ("default".to_owned(), "https://a.test".to_owned()),
    };
    assert!(MediaFile::open(public_only, url).await.is_err());
    assert_eq!(count.load(Ordering::SeqCst), 0);
}
