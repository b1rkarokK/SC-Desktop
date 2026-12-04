//! Lossless ClientHello fragmentation. TCP reads are not TLS record boundaries.
use tokio::io::{AsyncRead, AsyncReadExt};

pub async fn read_greeting(reader: &mut (impl AsyncRead + Unpin)) -> std::io::Result<Vec<u8>> {
    let mut header = [0u8; 5];
    reader.read_exact(&mut header).await?;
    // Only a TLS handshake is inspected; other protocols retain their first bytes.
    if header[0] != 0x16 {
        return Ok(header.to_vec());
    }
    let length = u16::from_be_bytes([header[3], header[4]]) as usize;
    if length == 0 || length > 18_432 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid TLS record length"));
    }
    let mut data = vec![0; 5 + length];
    data[..5].copy_from_slice(&header);
    reader.read_exact(&mut data[5..]).await?;
    Ok(data)
}

/// 0: two TLS records; 1: TCP split inside SNI; 2: tiny initial TCP packet; 3: unchanged.
pub fn plan(data: &[u8], name: &[u8], strategy: u8) -> Vec<Vec<u8>> {
    if data.len() < 6 || data[0] != 0x16 || name.is_empty() {
        return vec![data.to_vec()];
    }
    let len = u16::from_be_bytes([data[3], data[4]]) as usize;
    if len < 2 || data.len() < 5 + len {
        return vec![data.to_vec()];
    }
    let body = &data[5..5 + len];
    let at = body
        .windows(name.len())
        .position(|w| w == name)
        .map_or(len / 2, |p| p + (name.len() / 2).max(1))
        .clamp(1, len - 1);
    match strategy {
        0 => {
            let record = |part: &[u8]| {
                let mut r = Vec::with_capacity(5 + part.len());
                r.extend_from_slice(&data[..3]);
                r.extend_from_slice(&(part.len() as u16).to_be_bytes());
                r.extend_from_slice(part);
                r
            };
            let mut parts = vec![record(&body[..at]), record(&body[at..])];
            if data.len() > 5 + len {
                parts.push(data[5 + len..].to_vec());
            }
            parts
        }
        1 => vec![data[..5 + at].to_vec(), data[5 + at..].to_vec()],
        2 => vec![data[..1].to_vec(), data[1..].to_vec()],
        _ => vec![data.to_vec()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hello() -> Vec<u8> {
        let body = b"\x01\0\0\x30prefix-api-v2.soundcloud.com-suffix";
        [vec![0x16, 3, 1], (body.len() as u16).to_be_bytes().to_vec(), body.to_vec()].concat()
    }
    #[tokio::test]
    async fn a_greeting_arriving_in_separate_tcp_reads_is_read_whole() {
        use tokio::io::AsyncWriteExt;
        let data = hello();
        let expected = data.clone();
        let (mut tx, mut rx) = tokio::io::duplex(8);
        let task = tokio::spawn(async move {
            for byte in data {
                tx.write_all(&[byte]).await.unwrap();
                tokio::task::yield_now().await;
            }
        });
        assert_eq!(read_greeting(&mut rx).await.unwrap(), expected);
        task.await.unwrap();
    }
    #[test]
    fn every_strategy_preserves_the_hello_and_following_records() {
        let first = hello();
        let mut data = first.clone();
        data.extend_from_slice(b"\x14\x03\x03\0\x01\x01");
        for strategy in 0..4 {
            let parts = plan(&data, b"api-v2.soundcloud.com", strategy);
            if strategy == 0 {
                assert_eq!([parts[0][5..].to_vec(), parts[1][5..].to_vec()].concat(), first[5..]);
                assert_eq!(parts[2], data[first.len()..]);
                assert!(parts[..2].iter().all(|p| !p.windows(20).any(|w| w == b"api-v2.soundcloud.com")));
            } else {
                assert_eq!(parts.concat(), data);
            }
        }
    }
    #[tokio::test]
    async fn truncated_or_oversized_records_are_rejected() {
        assert!(read_greeting(&mut &b"\x16\x03\x01\xFF\xFF"[..]).await.is_err());
        assert!(read_greeting(&mut &b"\x16\x03\x01\0\x06short"[..]).await.is_err());
    }
}
