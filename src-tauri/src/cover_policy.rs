//! Catalogs may use decentralized image hosts. Only known metadata is proxied.
pub fn public_image_url(raw:&str)->bool {
    let Ok(url)=url::Url::parse(raw) else {return false;};
    if url.scheme()!="https" || !url.username().is_empty() || url.password().is_some() || url.port_or_known_default()!=Some(443) {return false;}
    let Some(url::Host::Domain(host))=url.host() else {return false;};
    let host=host.trim_end_matches('.');
    host.contains('.') && ![".localhost",".local",".internal",".lan",".home",".test",".invalid"].iter().any(|suffix|host.ends_with(suffix))
}
pub fn soundcloud_cdn(raw:&str)->bool {
    public_image_url(raw) && url::Url::parse(raw).ok().and_then(|u|u.host_str().map(|h|h.ends_with(".sndcdn.com"))).unwrap_or(false)
}
#[cfg(test)]mod tests {
    use super::*;
    #[test]fn decentralized_https_hosts_are_valid_but_local_targets_are_not(){
        assert!(public_image_url("https://creator-node.example.org/content/cover.jpg"));
        assert!(soundcloud_cdn("https://i1.sndcdn.com/artworks-large.jpg"));
        assert!(!soundcloud_cdn("https://sndcdn.com.example.org/cover.jpg"));
        for raw in ["http://i1.sndcdn.com/a","https://localhost/a","https://127.0.0.1/a","https://[::1]/a","https://10.0.0.1/a","https://machine.local/a","https://node.example.org:8443/a","https://user:pass@node.example.org/a"] {assert!(!public_image_url(raw),"{raw}");}
    }
}
