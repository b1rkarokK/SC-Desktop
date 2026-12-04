//! Bounded streaming model transfer, independent of desktop state and authentication.
use crate::error::{AppError, AppResult};
use sha2::Digest;
use std::{path::Path, time::Duration};
use tokio::io::AsyncWriteExt;

pub async fn download(
    client: &reqwest::Client,
    user_agent: &str,
    url: &str,
    path: &Path,
    expected: u64,
    mut progress: impl FnMut(u64),
) -> AppResult<String> {
    let mut resp = client
        .get(url)
        .timeout(Duration::from_secs(30 * 60))
        .header("user-agent", user_agent)
        .send()
        .await?;
    if !resp.status().is_success() {
        return Err(AppError::from_status(resp.status()));
    }
    let mut file = tokio::fs::File::create(path).await?;
    let (mut hash, mut count) = (sha2::Sha256::new(), 0u64);
    while let Some(chunk) = resp.chunk().await? {
        count += chunk.len() as u64;
        if count > expected {
            return Err(AppError::Other(
                "Файл модели превышает ожидаемый размер".into(),
            ));
        }
        hash.update(&chunk);
        file.write_all(&chunk).await?;
        progress(count);
    }
    file.flush().await?;
    if count != expected {
        return Err(AppError::Other(
            "Модель скачалась не полностью. Повторите загрузку.".into(),
        ));
    }
    Ok(hex::encode(hash.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    #[tokio::test]
    async fn checks_exact_length_and_reports_progress() {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for expected in [4u64, 3, 5] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/model", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut request = [0u8; 4096];
                let _ = s.read(&mut request).await;
                s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ngood",
                )
                .await
                .unwrap();
            });
            let path = std::env::temp_dir().join(format!(
                "scdesk-wave-download-{}-{expected}.part",
                std::process::id()
            ));
            let mut progress = Vec::new();
            let result = download(&client, "SC Desk Test", &url, &path, expected, |n| {
                progress.push(n)
            })
            .await;
            if expected == 4 {
                assert_eq!(result.unwrap(), hex::encode(sha2::Sha256::digest(b"good")));
                assert_eq!(progress.last(), Some(&4));
            } else {
                assert!(result.is_err());
            }
            server.await.unwrap();
            let _ = std::fs::remove_file(path);
        }
    }
}
