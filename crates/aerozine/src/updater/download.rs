use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use md5::{Digest, Md5};
use reqwest::header::{ACCEPT_RANGES, CONTENT_LENGTH, RANGE, RETRY_AFTER};
use reqwest::{Client, StatusCode};

const RANGE_THRESHOLD: u64 = 8 * 1024 * 1024;
const MAX_RETRIES: u32 = 3;

pub fn build_http_client() -> Result<Client, String> {
    Client::builder()
        .user_agent("Aerozine/0.2")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .pool_max_idle_per_host(12)
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_nodelay(true)
        .http2_keep_alive_interval(Duration::from_secs(30))
        .http2_keep_alive_while_idle(true)
        .build()
        .map_err(|e| format!("http client: {e}"))
}

pub fn md5_hex(bytes: &[u8]) -> String {
    let digest = Md5::digest(bytes);
    let mut out = String::with_capacity(32);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

pub async fn download_verified(
    client: &Client,
    url: &str,
    expected_md5: &str,
    expected_size: u64,
    progress: Arc<AtomicU64>,
) -> Result<Vec<u8>, String> {
    let mut last_err = String::new();
    for attempt in 0..MAX_RETRIES {
        if attempt > 0 {
            let backoff = Duration::from_millis(250 * (1u64 << (attempt - 1)));
            tokio::time::sleep(backoff).await;
        }
        let res = if expected_size >= RANGE_THRESHOLD && attempt == 0 {
            download_ranged_or_single(client, url, expected_size, progress.clone()).await
        } else {
            download_single(client, url, progress.clone()).await
        };
        match res {
            Ok(bytes) => {
                let actual = md5_hex(&bytes);
                if actual == expected_md5 {
                    return Ok(bytes);
                }
                last_err = format!("md5 mismatch for {url}: expected {expected_md5}, got {actual}");
                log::warn!("updater: {last_err} (attempt {}/{MAX_RETRIES})", attempt + 1);
            }
            Err(e) => {
                last_err = e;
                log::debug!("updater: download failed (attempt {}/{MAX_RETRIES}): {last_err}", attempt + 1);
            }
        }
    }
    Err(last_err)
}

async fn download_ranged_or_single(
    client: &Client,
    url: &str,
    expected_size: u64,
    progress: Arc<AtomicU64>,
) -> Result<Vec<u8>, String> {
    let head = client.head(url).send().await.map_err(|e| e.to_string())?;
    let accepts_ranges = head
        .headers()
        .get(ACCEPT_RANGES)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("bytes"));
    let content_len = head
        .headers()
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(expected_size);
    if !head.status().is_success() || !accepts_ranges || content_len < RANGE_THRESHOLD {
        return download_single(client, url, progress).await;
    }

    let streams: u64 = if content_len >= 48 * 1024 * 1024 { 6 } else { 4 };
    let chunk_size = content_len.div_ceil(streams);
    let mut handles = Vec::with_capacity(streams as usize);
    for i in 0..streams {
        let start = i * chunk_size;
        if start >= content_len {
            break;
        }
        let end = ((i + 1) * chunk_size - 1).min(content_len - 1);
        let client = client.clone();
        let url = url.to_owned();
        let progress = progress.clone();
        handles.push(tokio::spawn(async move { fetch_range(&client, &url, start, end, progress).await }));
    }

    let mut chunks = Vec::with_capacity(handles.len());
    let mut iter = handles.into_iter();
    while let Some(h) = iter.next() {
        match h.await {
            Ok(Ok(buf)) => chunks.push(buf),
            Ok(Err(RangeError::Unsupported)) => {
                for rest in iter {
                    rest.abort();
                }
                return download_single(client, url, progress).await;
            }
            Ok(Err(RangeError::Other(e))) => {
                for rest in iter {
                    rest.abort();
                }
                return Err(e);
            }
            Err(e) => {
                for rest in iter {
                    rest.abort();
                }
                return Err(format!("range task failed: {e}"));
            }
        }
    }
    let total: usize = chunks.iter().map(Vec::len).sum();
    if total as u64 != content_len {
        return Err(format!("truncated ranged download: got {total} of {content_len} bytes"));
    }
    let mut out = Vec::with_capacity(total);
    for c in chunks {
        out.extend_from_slice(&c);
    }
    Ok(out)
}

enum RangeError {
    Unsupported,
    Other(String),
}

async fn fetch_range(
    client: &Client,
    url: &str,
    start: u64,
    end: u64,
    progress: Arc<AtomicU64>,
) -> Result<Vec<u8>, RangeError> {
    let expected = (end - start + 1) as usize;
    let range_hdr = format!("bytes={start}-{end}");
    let mut last = String::new();
    for attempt in 0..MAX_RETRIES {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(200 * (1u64 << (attempt - 1)))).await;
        }
        let resp = match client.get(url).header(RANGE, &range_hdr).send().await {
            Ok(r) => r,
            Err(e) => {
                last = e.to_string();
                continue;
            }
        };
        match resp.status() {
            StatusCode::PARTIAL_CONTENT => {
                let mut buf = Vec::with_capacity(expected);
                let mut resp = resp;
                let mut ok = true;
                while let Some(chunk) = match resp.chunk().await {
                    Ok(c) => c,
                    Err(e) => {
                        last = e.to_string();
                        ok = false;
                        None
                    }
                } {
                    if buf.len().saturating_add(chunk.len()) > expected {
                        last = format!("range {range_hdr} exceeded expected {expected} bytes");
                        ok = false;
                        break;
                    }
                    progress.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                    buf.extend_from_slice(&chunk);
                }
                if ok {
                    if buf.len() == expected {
                        return Ok(buf);
                    }
                    last = format!("range {range_hdr} got {} of {expected} bytes", buf.len());
                }
            }
            StatusCode::OK | StatusCode::RANGE_NOT_SATISFIABLE => return Err(RangeError::Unsupported),
            StatusCode::TOO_MANY_REQUESTS => {
                let wait = retry_after_delay(&resp);
                tokio::time::sleep(wait).await;
                last = "HTTP 429".into();
            }
            s if s.is_server_error() => {
                last = format!("HTTP {}", s.as_u16());
            }
            s => return Err(RangeError::Other(format!("HTTP {}", s.as_u16()))),
        }
    }
    Err(RangeError::Other(last))
}

async fn download_single(client: &Client, url: &str, progress: Arc<AtomicU64>) -> Result<Vec<u8>, String> {
    let mut last = String::new();
    for attempt in 0..MAX_RETRIES {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(250 * (1u64 << (attempt - 1)))).await;
        }
        let resp = match client.get(url).send().await {
            Ok(r) => r,
            Err(e) => {
                last = e.to_string();
                continue;
            }
        };
        if resp.status() == StatusCode::TOO_MANY_REQUESTS {
            let wait = retry_after_delay(&resp);
            tokio::time::sleep(wait).await;
            last = "HTTP 429".into();
            continue;
        }
        if resp.status().is_server_error() {
            last = format!("HTTP {}", resp.status().as_u16());
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("HTTP {} for {url}", resp.status().as_u16()));
        }
        let cap = resp.content_length().unwrap_or(0).min(256 * 1024 * 1024) as usize;
        let mut out = Vec::with_capacity(cap);
        let mut resp = resp;
        let mut ok = true;
        while let Some(chunk) = match resp.chunk().await {
            Ok(c) => c,
            Err(e) => {
                last = e.to_string();
                ok = false;
                None
            }
        } {
            progress.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            out.extend_from_slice(&chunk);
        }
        if ok {
            return Ok(out);
        }
    }
    Err(last)
}

fn retry_after_delay(resp: &reqwest::Response) -> Duration {
    let secs = resp
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(1)
        .clamp(1, 5);
    Duration::from_secs(secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn serve_bytes(payload: Arc<Vec<u8>>, allow_range: bool) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let h = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else { break };
                let payload = payload.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 2048];
                    let Ok(n) = s.read(&mut buf).await else { return };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first = req.lines().next().unwrap_or_default();
                    let method = first.split_whitespace().next().unwrap_or("GET");
                    let range = req.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("range").then(|| v.trim().to_owned())
                    });
                    let ar = if allow_range { "Accept-Ranges: bytes\r\n" } else { "" };
                    if method == "HEAD" {
                        let hdr = format!("HTTP/1.1 200 OK\r\n{ar}Content-Length: {}\r\nConnection: close\r\n\r\n", payload.len());
                        let _ = s.write_all(hdr.as_bytes()).await;
                        return;
                    }
                    if allow_range
                        && let Some(r) = range.and_then(|r| r.strip_prefix("bytes=").map(str::to_owned))
                        && let Some((a, b)) = r.split_once('-')
                        && let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>())
                        && b < payload.len()
                        && a <= b
                    {
                        let slice = &payload[a..=b];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload.len(),
                            slice.len()
                        );
                        let _ = s.write_all(hdr.as_bytes()).await;
                        let _ = s.write_all(slice).await;
                        return;
                    }
                    let hdr = format!("HTTP/1.1 200 OK\r\n{ar}Content-Length: {}\r\nConnection: close\r\n\r\n", payload.len());
                    let _ = s.write_all(hdr.as_bytes()).await;
                    let _ = s.write_all(&payload).await;
                });
            }
        });
        (format!("http://{addr}/blob.zip"), h)
    }

    #[tokio::test]
    async fn parallel_range_and_single_stream_fallback_both_verify_md5() {
        let data = Arc::new((0..(9 * 1024 * 1024)).map(|i| (i * 31 % 251) as u8).collect::<Vec<_>>());
        let expected_md5 = md5_hex(&data);
        let client = build_http_client().unwrap();

        let (url_r, h1) = serve_bytes(data.clone(), true).await;
        let got_r = download_verified(&client, &url_r, &expected_md5, data.len() as u64, Arc::new(AtomicU64::new(0))).await.unwrap();
        assert_eq!(got_r.len(), data.len());
        assert_eq!(got_r, *data);
        h1.abort();

        let (url_s, h2) = serve_bytes(data.clone(), false).await;
        let got_s = download_verified(&client, &url_s, &expected_md5, data.len() as u64, Arc::new(AtomicU64::new(0))).await.unwrap();
        assert_eq!(got_s, *data);
        h2.abort();
    }
}
