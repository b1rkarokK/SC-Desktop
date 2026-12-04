//! Local anonymous diagnostic using the exact desktop HTTP, DNS and bypass code.
//! No account, keyring, settings changes or listener-supplied URLs.
#![allow(dead_code)]
pub use sc_desk::{error, tls_fragment, wave_download};
#[path = "../src/net/bypass.rs"]
pub mod bypass;
#[path = "../src/net/client.rs"]
pub mod client;
#[path = "../src/net/doh.rs"]
pub mod doh;
#[path = "../src/api/proxy.rs"]
pub mod proxy;
pub mod api {
    pub use crate::proxy;
}
pub mod net {
    pub use crate::client::{HttpClient, Profile};
    pub use crate::{bypass, doh};
}
pub mod vpn {
    pub fn port() -> u16 {
        0
    }
}
pub mod config {
    pub struct AppConfig {
        pub ui: serde_json::Value,
        pub chrome_version: u32,
    }
    impl Default for AppConfig {
        fn default() -> Self {
            Self {
                ui: serde_json::json!({}),
                chrome_version: 152,
            }
        }
    }
    impl AppConfig {
        pub fn active_proxy(&self) -> Option<&str> {
            None
        }
    }
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter("warn,bypass_probe::bypass=debug")
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
    for mode in ["off", "on"] {
        let cfg = config::AppConfig {
            ui: serde_json::json!({"scBypass":mode}),
            ..Default::default()
        };
        let http = net::HttpClient::new(&cfg).expect("HTTP client");
        for host in ["soundcloud.com", "api-v2.soundcloud.com", "playback.media-streaming.soundcloud.cloud"] {
            let started = std::time::Instant::now();
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(26),
                http.get(&format!("https://{host}/"), net::Profile::Document, None),
            )
            .await;
            let (reachable, status) = match result {
                Ok(Ok(r)) => (true, Some(r.status().as_u16())),
                Ok(Err(error::AppError::AuthExpired)) => (true, Some(401)),
                Ok(Err(error::AppError::Forbidden)) => (true, Some(403)),
                Ok(Err(error::AppError::NotFound)) => (true, Some(404)),
                Ok(Err(error::AppError::Http(status))) => (true, Some(status)),
                _ => (false, None),
            };
            println!(
                "{}",
                serde_json::json!({"mode":mode,"host":host,"tls_http_reachable":reachable,"status":status,"ms":started.elapsed().as_millis() as u64})
            );
        }
    }
}
