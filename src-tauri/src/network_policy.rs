//! Pure ordering policy for the local SoundCloud transport.
use std::net::IpAddr;

/// Cover different addresses AND greeting methods before repeating one method
/// on every CDN address. A shared attempt deadline must not starve later methods.
pub fn routes(ips: &[IpAddr], cutting: bool, preferred: Option<(IpAddr, u8)>, failed: &[(IpAddr, u8)]) -> Vec<(IpAddr, u8)> {
    let methods: &[u8] = if cutting { &[0, 1, 2, 3] } else { &[3] };
    let mut out = Vec::new();
    for round in 0..methods.len() {
        for (i, ip) in ips.iter().take(4).enumerate() {
            out.push((*ip, methods[(round + i) % methods.len()]));
        }
    }
    out.sort_by_key(|route| (failed.contains(route), Some(*route) != preferred));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ips() -> Vec<IpAddr> { (1..=4).map(|i| format!("192.0.2.{i}").parse().unwrap()).collect() }
    #[test]
    fn early_attempts_cover_all_methods_and_addresses() {
        let ips = ips();
        let candidates = routes(&ips, true, None, &[]);
        assert_eq!(candidates.len(), 16);
        for method in 0..4 { assert!(candidates[..4].iter().any(|(_, m)| *m == method)); }
        for ip in ips { assert!(candidates[..4].iter().any(|(p, _)| *p == ip)); }
    }
    #[test]
    fn body_failure_overrides_handshake_preference() {
        let ips = ips();
        let route = (ips[0], 0);
        let candidates = routes(&ips, true, Some(route), &[route]);
        assert_eq!(candidates.last(), Some(&route));
        assert_eq!(routes(&ips, true, Some(route), &[])[0], route);
    }
    #[test]
    fn disabled_never_fragments_or_adds_addresses() {
        let ips = ips();
        assert_eq!(routes(&ips, false, None, &[]), ips.into_iter().map(|ip| (ip, 3)).collect::<Vec<_>>());
        assert!(routes(&[], true, None, &[]).is_empty());
    }
}
