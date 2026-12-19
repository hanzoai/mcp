//! Bounded streaming into a sibling temporary file. Failed downloads never replace a good artifact.
use super::FetchToolArgs;
use anyhow::{anyhow, ensure, Result};
use reqwest::{header, Client, StatusCode};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;
use tokio::io::AsyncWriteExt;

fn window(value: &str) -> Result<(u64, u64)> {
    let (lo, hi) = value
        .trim()
        .strip_prefix("bytes=")
        .and_then(|v| v.split_once('-'))
        .ok_or_else(|| anyhow!("expected Range: bytes=start-end"))?;
    ensure!(
        [lo, hi]
            .iter()
            .all(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())),
        "download needs one closed byte range"
    );
    let (lo, hi) = (lo.parse::<u64>()?, hi.parse::<u64>()?);
    ensure!(lo <= hi && hi < u64::MAX, "invalid range bounds");
    Ok((lo, hi))
}

fn content_range(value: &str, lo: u64, hi: u64) -> Result<u64> {
    let (range, total) = value
        .trim()
        .split_once('/')
        .ok_or_else(|| anyhow!("missing size in Content-Range"))?;
    let total = total.parse::<u64>()?;
    ensure!(
        range == format!("bytes {lo}-{hi}") && total > hi,
        "Content-Range mismatch"
    );
    Ok(total)
}

fn budget_delay(bytes: u64, rate: u64, timeout_ms: u64) -> Result<std::time::Duration> {
    ensure!(rate != 0, "max_bytes_per_second must be positive");
    let ns = (u128::from(bytes) * 1_000_000_000).div_ceil(u128::from(rate));
    ensure!(
        ns <= u128::from(timeout_ms) * 1_000_000,
        "rate limit exceeds download timeout"
    );
    Ok(std::time::Duration::from_nanos(ns.try_into()?))
}

pub(super) async fn download(client: Client, args: &FetchToolArgs) -> Result<Value> {
    let url = args.url.as_deref().ok_or_else(|| anyhow!("url required"))?;
    let output = args
        .output
        .as_deref()
        .ok_or_else(|| anyhow!("output path required"))?;
    let target = Path::new(output);
    ensure!(target.file_name().is_some(), "invalid file name");
    if let Some(expected) = &args.expected_sha256 {
        ensure!(
            expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
            "expected_sha256 must be 64 hex digits"
        );
    }
    let mut limit = args.max_bytes.unwrap_or(u64::MAX);
    let mut request = client.get(url).header(header::ACCEPT_ENCODING, "identity");
    let mut requested = None;
    for (key, value) in args.headers.iter().flatten() {
        if key.eq_ignore_ascii_case("range") {
            ensure!(requested.is_none(), "duplicate Range");
            let (lo, hi) = window(value)?;
            let len = hi - lo + 1;
            ensure!(len <= limit, "requested range exceeds max_bytes");
            requested = Some((lo, hi));
            limit = len;
            request = request.header(header::RANGE, value);
        } else if key.eq_ignore_ascii_case("if-range") {
            request = request.header(header::IF_RANGE, value);
        } else {
            return Err(anyhow!("download accepts only Range and If-Range headers"));
        }
    }
    let timeout = args.timeout.unwrap_or(60_000);
    if let Some(rate) = args.max_bytes_per_second {
        budget_delay(requested.map_or(0, |_| limit), rate, timeout)?;
    }
    let mut response = request.send().await?;
    if !response.status().is_success() {
        return Ok(json!({
            "ok": false, "data": null,
            "error": { "code": "HTTP_ERROR", "message": response.status().to_string() },
            "meta": { "tool": "fetch", "action": "download" }
        }));
    }
    let declared = response.content_length();
    if let (Some(bytes), Some(rate)) = (declared, args.max_bytes_per_second) {
        budget_delay(bytes, rate, timeout)?;
    }
    ensure!(declared.unwrap_or(0) <= limit, "response exceeds max_bytes");
    let resource_size = if let Some((lo, hi)) = requested {
        ensure!(
            response.status() == StatusCode::PARTIAL_CONTENT,
            "server ignored Range"
        );
        let header = response
            .headers()
            .get(header::CONTENT_RANGE)
            .ok_or_else(|| anyhow!("missing Content-Range"))?;
        Some(content_range(header.to_str()?, lo, hi)?)
    } else {
        ensure!(
            response.status() != StatusCode::PARTIAL_CONTENT,
            "unexpected partial response"
        );
        declared
    };

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    tokio::fs::create_dir_all(parent).await?;
    let scratch = tempfile::NamedTempFile::new_in(parent)?;
    let (file, path) = scratch.into_parts();
    let mut file = tokio::fs::File::from_std(file);
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let start = tokio::time::Instant::now();
    while let Some(chunk) = response.chunk().await? {
        size = size
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| anyhow!("byte count overflow"))?;
        ensure!(size <= limit, "response exceeds max_bytes");
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
        if let Some(rate) = args.max_bytes_per_second {
            let deadline = start
                .checked_add(budget_delay(size, rate, timeout)?)
                .ok_or_else(|| anyhow!("invalid download deadline"))?;
            if deadline > tokio::time::Instant::now() {
                tokio::time::sleep_until(deadline).await;
            }
        }
    }
    if requested.is_some() {
        ensure!(size == limit, "short range response");
    }
    ensure!(
        declared.is_none_or(|n| n == size),
        "content length mismatch"
    );
    let digest = format!("{:x}", hasher.finalize());
    if let Some(expected) = &args.expected_sha256 {
        ensure!(digest.eq_ignore_ascii_case(expected), "SHA-256 mismatch");
    }
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    path.persist(target)?;

    Ok(json!({
        "ok": true,
        "data": { "url": url, "output": output, "size": size, "sha256": digest,
                  "resource_size": resource_size.unwrap_or(size) },
        "error": null,
        "meta": { "tool": "fetch", "action": "download" }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    async fn fixture(
        http: &str,
        range: bool,
        bound: u64,
        digest: Option<&str>,
    ) -> (Result<Value>, Vec<u8>) {
        let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join("artifact");
        tokio::fs::write(&dest, b"old").await.unwrap();
        let response = format!("HTTP/1.1 {http}");
        let handle = tokio::spawn(async move {
            let (mut s, _) = socket.accept().await.unwrap();
            let mut req = Vec::new();
            while !req.ends_with(b"\r\n\r\n") {
                assert!(req.len() < 8192);
                req.push(s.read_u8().await.unwrap());
            }
            assert_eq!(
                String::from_utf8(req)
                    .unwrap()
                    .to_ascii_lowercase()
                    .contains("range: bytes=2-4\r\n"),
                range
            );
            s.write_all(response.as_bytes()).await.unwrap();
        });
        let args = FetchToolArgs {
            url: Some(format!("http://{addr}/test")),
            output: Some(dest.to_str().unwrap().into()),
            headers: range.then(|| [("rAnGe".into(), "bytes=2-4".into())].into()),
            max_bytes: Some(bound),
            expected_sha256: digest.map(str::to_owned),
            ..Default::default()
        };
        let client = Client::builder().no_proxy().build().unwrap();
        let result = download(client, &args).await;
        handle.await.unwrap();
        assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
        (result, tokio::fs::read(dest).await.unwrap())
    }

    #[test]
    fn limits_cover_network_time_and_invalid_inputs() {
        assert_eq!(budget_delay(12, 4, 3_000).unwrap().as_millis(), 3_000);
        assert_eq!(budget_delay(1, 3, 900).unwrap().as_nanos(), 333333334);
        assert!(budget_delay(12, 0, 30).is_err());
        assert!(budget_delay(12, 4, 2999).is_err());
        assert!(budget_delay(u64::MAX, 1, u64::MAX).is_err());
    }

    #[test]
    fn closed_ranges_only() {
        for bad in [
            "bytes=5-2",
            "bytes=-9",
            "bytes=0-",
            "chars=1-2",
            "bytes=0-1,2-3",
            "bytes=0-18446744073709551615",
        ] {
            assert!(window(bad).is_err(), "{bad}");
        }
        assert_eq!(window("bytes=0-0").unwrap(), (0, 0));
        assert!(content_range("bytes 2-4/4", 2, 4).is_err());
    }

    #[tokio::test]
    async fn honors_valid_range() {
        let (v, data) = fixture(
            "206 Partial Content\r\nContent-Range: bytes 2-4/17\r\nContent-Length: 3\r\n\r\nabc",
            true,
            3,
            Some(ABC),
        )
        .await;
        let x = v.unwrap();
        assert_eq!(x["data"]["resource_size"], 17);
        assert_eq!(x["data"]["sha256"], ABC);
        assert_eq!(data, b"abc");
    }

    #[tokio::test]
    async fn rejects_wrong_or_ignored_range() {
        for wire in [
            "200 OK\r\nContent-Length: 3\r\n\r\nabc",
            "206 Partial Content\r\nContent-Length: 3\r\n\r\nabc",
            "206 Partial Content\r\nContent-Range: bytes 1-3/10\r\nContent-Length: 3\r\n\r\nabc",
            "206 Partial Content\r\nContent-Range: bytes 2-4/10\r\nContent-Length: 2\r\n\r\nab",
        ] {
            let (v, data) = fixture(wire, true, 3, None).await;
            assert!(v.is_err());
            assert_eq!(data, b"old");
        }
    }

    #[tokio::test]
    async fn bad_digest_and_chunked_overflow_preserve_destination() {
        let wire = "200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nab\r\n1\r\nc\r\n0\r\n\r\n";
        for (n, digest) in [(2, ABC.to_owned()), (3, "0".repeat(64))] {
            let (v, data) = fixture(wire, false, n, Some(&digest)).await;
            assert!(v.is_err());
            assert_eq!(data, b"old");
        }
        let (v, data) = fixture(wire, false, 3, Some(ABC)).await;
        assert!(v.unwrap()["ok"].as_bool().unwrap());
        assert_eq!(data, b"abc");
    }

    #[tokio::test]
    async fn preserve_error_contract() {
        let (v, data) = fixture("404 Not Found\r\nContent-Length: 0\r\n\r\n", false, 3, None).await;
        assert_eq!(v.unwrap()["error"]["code"], "HTTP_ERROR");
        assert_eq!(data, b"old");
    }
}
