//! IP blocklist enforced at the public gRPC API edge.
//!
//! Public API requests reach us behind a load balancer which sets the
//! `x-forwarded-for` header in the form `RECENT_IP,LOAD_BALANCER_IP`, where
//! `RECENT_IP` is the real client. This module rejects a request when that
//! client IP is on the blocklist (the load balancer's own IP is ignored).
//!
//! The blocklist is the union of:
//!   * a compiled-in default set (so the list survives a missing env var), and
//!   * any addresses supplied via the `NOCKCHAIN_API_IP_BLOCKLIST` environment
//!     variable (comma- or whitespace-separated).
//!
//! To change the blocklist operationally, set/extend `NOCKCHAIN_API_IP_BLOCKLIST`
//! and restart the API. It is read once at server startup.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

use tonic::metadata::MetadataMap;
use tonic::service::InterceptorLayer;
use tonic::{Request, Status};
use tracing::{info, warn};

use super::metrics::NockchainGrpcApiMetrics;

/// Environment variable holding additional blocked IPs (comma/whitespace separated).
pub const BLOCKLIST_ENV_VAR: &str = "NOCKCHAIN_API_IP_BLOCKLIST";

/// Environment variable holding trusted proxy IPs or CIDRs (comma/whitespace separated).
/// Empty by default so spoofable `x-forwarded-for` headers are ignored unless
/// the TCP peer belongs to an explicitly trusted proxy network.
pub const TRUSTED_PROXIES_ENV_VAR: &str = "NOCKCHAIN_API_TRUSTED_PROXIES";

/// Always-blocked addresses, compiled in so the list survives a missing env var.
const DEFAULT_BLOCKED_IPS: &[&str] = &["90.65.165.234"];

/// Normalized CIDR block representing a trusted reverse proxy or proxy range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IpCidr {
    network: IpAddr,
    prefix_len: u8,
    allow_v4_mapped: bool,
}

impl IpCidr {
    /// Parse a single IP address (host mask) or CIDR range (e.g. `10.0.0.0/8`).
    pub fn parse(token: &str) -> Option<Self> {
        let token = token.trim();
        if let Some((ip_part, prefix_part)) = token.split_once('/') {
            let raw_ip = ip_part
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<IpAddr>()
                .ok()?;
            let raw_prefix = prefix_part.trim().parse::<u8>().ok()?;
            let (ip, prefix_len, allow_v4_mapped) = match raw_ip {
                IpAddr::V4(v4) => {
                    if raw_prefix > 32 {
                        return None;
                    }
                    (IpAddr::V4(v4), raw_prefix, false)
                }
                IpAddr::V6(v6) => {
                    if raw_prefix > 128 {
                        return None;
                    }
                    let is_explicit_v4_mapped = v6.segments()[..6] == [0, 0, 0, 0, 0, 0xffff];
                    if let Some(v4) = v6.to_ipv4_mapped() {
                        if raw_prefix >= 96 {
                            (IpAddr::V4(v4), raw_prefix - 96, true)
                        } else {
                            (IpAddr::V6(v6), raw_prefix, is_explicit_v4_mapped)
                        }
                    } else {
                        (IpAddr::V6(v6), raw_prefix, false)
                    }
                }
            };
            Some(Self {
                network: mask_ip(ip, prefix_len),
                prefix_len,
                allow_v4_mapped,
            })
        } else {
            let ip = normalize_ip(parse_ip(token)?);
            let prefix_len = match ip {
                IpAddr::V4(_) => 32,
                IpAddr::V6(_) => 128,
            };
            Some(Self {
                network: ip,
                prefix_len,
                allow_v4_mapped: false,
            })
        }
    }

    /// Returns true if the normalized address falls within this CIDR block.
    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = normalize_ip(ip);
        match (self.network, ip) {
            (IpAddr::V4(net), IpAddr::V4(addr)) => {
                if self.prefix_len == 0 {
                    true
                } else {
                    let mask = u32::MAX << (32 - self.prefix_len);
                    (u32::from(net) & mask) == (u32::from(addr) & mask)
                }
            }
            (IpAddr::V6(net), IpAddr::V6(addr)) => {
                if self.prefix_len == 0 {
                    true
                } else {
                    let mask = u128::MAX << (128 - self.prefix_len);
                    (u128::from(net) & mask) == (u128::from(addr) & mask)
                }
            }
            (IpAddr::V6(net), IpAddr::V4(addr)) => {
                if !self.allow_v4_mapped || self.prefix_len == 0 {
                    false
                } else {
                    let mapped = addr.to_ipv6_mapped();
                    let mask = u128::MAX << (128 - self.prefix_len);
                    (u128::from(net) & mask) == (u128::from(mapped) & mask)
                }
            }
            (IpAddr::V4(_), IpAddr::V6(_)) => false,
        }
    }
}

fn mask_ip(ip: IpAddr, prefix_len: u8) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => {
            let mask = if prefix_len == 0 {
                0
            } else {
                u32::MAX << (32 - prefix_len)
            };
            IpAddr::V4(Ipv4Addr::from(u32::from(v4) & mask))
        }
        IpAddr::V6(v6) => {
            let mask = if prefix_len == 0 {
                0
            } else {
                u128::MAX << (128 - prefix_len)
            };
            IpAddr::V6(Ipv6Addr::from(u128::from(v6) & mask))
        }
    }
}

/// Normalize IPv4-mapped IPv6 addresses (`::ffff:a.b.c.d`) onto `IpAddr::V4`.
pub fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
    }
}

/// A set of client IPs that are denied access to the public gRPC API.
///
/// Cheap to clone (the underlying sets are shared via `Arc`).
#[derive(Clone)]
pub struct IpBlocklist {
    blocked: Arc<HashSet<IpAddr>>,
    trusted_proxies: Arc<Vec<IpCidr>>,
}

impl IpBlocklist {
    /// Build the blocklist from the compiled-in defaults plus
    /// `NOCKCHAIN_API_IP_BLOCKLIST`, and optional trusted proxy CIDRs from
    /// `NOCKCHAIN_API_TRUSTED_PROXIES` (empty by default so `x-forwarded-for`
    /// is ignored unless the direct peer is trusted).
    /// Unparseable entries are logged and skipped.
    pub fn from_env_and_defaults() -> Self {
        let mut blocked = HashSet::new();

        for ip in DEFAULT_BLOCKED_IPS {
            match ip.parse::<IpAddr>() {
                Ok(addr) => {
                    blocked.insert(normalize_ip(addr));
                }
                Err(e) => warn!("Invalid compiled-in blocked IP {ip:?}: {e}"),
            }
        }

        if let Ok(raw) = std::env::var(BLOCKLIST_ENV_VAR) {
            for token in raw.split([',', ' ', '\t', '\n', '\r']) {
                let token = token.trim();
                if token.is_empty() {
                    continue;
                }
                match parse_ip(token) {
                    Some(addr) => {
                        blocked.insert(addr);
                    }
                    None => {
                        warn!("Ignoring unparseable entry {token:?} in {BLOCKLIST_ENV_VAR}")
                    }
                }
            }
        }

        let mut trusted_proxies = Vec::new();
        if let Ok(raw) = std::env::var(TRUSTED_PROXIES_ENV_VAR) {
            for token in raw.split([',', ' ', '\t', '\n', '\r']) {
                let token = token.trim();
                if token.is_empty() {
                    continue;
                }
                match IpCidr::parse(token) {
                    Some(cidr) => trusted_proxies.push(cidr),
                    None => {
                        warn!("Ignoring unparseable entry {token:?} in {TRUSTED_PROXIES_ENV_VAR}")
                    }
                }
            }
        }

        if blocked.is_empty() {
            info!("API IP blocklist is empty");
        } else {
            info!(
                "API IP blocklist active with {} address(es) and {} trusted proxy CIDR(s)",
                blocked.len(),
                trusted_proxies.len()
            );
        }

        Self {
            blocked: Arc::new(blocked),
            trusted_proxies: Arc::new(trusted_proxies),
        }
    }

    /// Return a clone configured with the supplied trusted proxy CIDRs.
    pub fn with_trusted_proxies(mut self, proxies: impl IntoIterator<Item = IpCidr>) -> Self {
        self.trusted_proxies = Arc::new(proxies.into_iter().collect());
        self
    }

    #[cfg(test)]
    pub fn from_ips(ips: impl IntoIterator<Item = IpAddr>) -> Self {
        Self {
            blocked: Arc::new(ips.into_iter().map(normalize_ip).collect()),
            trusted_proxies: Arc::new(Vec::new()),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.blocked.is_empty()
    }

    pub fn is_trusted_proxy(&self, ip: IpAddr) -> bool {
        let ip = normalize_ip(ip);
        self.trusted_proxies.iter().any(|cidr| cidr.contains(ip))
    }

    /// Extract the effective normalized client IP for a request.
    ///
    /// `x-forwarded-for` headers are only consulted when the direct TCP peer
    /// (`remote_addr`) belongs to `trusted_proxies`. When trusted, all
    /// `x-forwarded-for` header values are traversed from right to left across
    /// comma-separated tokens, skipping entries in `trusted_proxies` and
    /// returning the first untrusted client IP. If absent, all hops are
    /// trusted, or a malformed token is hit on the right before reaching an
    /// untrusted IP, the normalized TCP peer IP is returned (never `None` when
    /// `remote_addr` is present).
    pub fn extract_client_ip(
        &self,
        remote_addr: Option<SocketAddr>,
        metadata: &MetadataMap,
    ) -> Option<IpAddr> {
        let peer_ip = normalize_ip(remote_addr?.ip());
        if !self.is_trusted_proxy(peer_ip) {
            return Some(peer_ip);
        }

        let headers: Vec<_> = metadata.get_all("x-forwarded-for").iter().collect();
        for value in headers.into_iter().rev() {
            // Split on raw comma bytes from right to left before UTF-8 validation
            // so attacker-controlled non-ASCII obs-text bytes on the left of a
            // proxy-appended XFF header cannot force a fallback to `peer_ip`.
            for raw_token in value.as_bytes().rsplit(|&b| b == b',') {
                let Ok(token) = std::str::from_utf8(raw_token) else {
                    return Some(peer_ip);
                };
                let token = token.trim();
                if token.is_empty() {
                    return Some(peer_ip);
                }
                let Some(ip) = parse_ip(token) else {
                    return Some(peer_ip);
                };
                if !self.is_trusted_proxy(ip) {
                    return Some(ip);
                }
            }
        }

        Some(peer_ip)
    }

    /// Returns the normalized effective client IP when it is on the blocklist.
    pub fn blocked_client_ip(
        &self,
        remote_addr: Option<SocketAddr>,
        metadata: &MetadataMap,
    ) -> Option<IpAddr> {
        let client_ip = self.extract_client_ip(remote_addr, metadata)?;
        self.blocked.contains(&client_ip).then_some(client_ip)
    }

    /// Checks a single `x-forwarded-for` header value from right to left,
    /// stripping configured `trusted_proxies`. Returns `None` when no trusted
    /// proxies are configured so unverified forwarded headers are never trusted.
    pub fn blocked_in_xff(&self, xff: &str) -> Option<IpAddr> {
        if self.trusted_proxies.is_empty() {
            return None;
        }
        for token in xff.rsplit(',') {
            let token = token.trim();
            if token.is_empty() {
                return None;
            }
            let ip = parse_ip(token)?;
            if !self.is_trusted_proxy(ip) {
                return self.blocked.contains(&ip).then_some(ip);
            }
        }
        None
    }
}

/// Parse and normalize an IP from an XFF token, tolerating an optional `:port`,
/// `[v6]:port`, or bracketed `[v6]` form that some proxies emit.
fn parse_ip(token: &str) -> Option<IpAddr> {
    if let Ok(ip) = token.parse::<IpAddr>() {
        return Some(normalize_ip(ip));
    }
    if let Ok(sa) = token.parse::<SocketAddr>() {
        return Some(normalize_ip(sa.ip()));
    }
    let unbracketed = token.trim_start_matches('[').trim_end_matches(']');
    unbracketed.parse::<IpAddr>().ok().map(normalize_ip)
}

/// A tonic layer that rejects requests whose effective client IP is blocked,
/// before they reach any service handler.
///
/// Applied server-wide via `Server::builder().layer(..)`, so it also guards the
/// health, reflection and block-explorer/metrics services. `x-forwarded-for` is
/// only honored when `remote_addr` matches a configured trusted proxy CIDR.
pub fn blocklist_layer(
    blocklist: IpBlocklist,
    metrics: Arc<NockchainGrpcApiMetrics>,
) -> InterceptorLayer<impl FnMut(Request<()>) -> Result<Request<()>, Status> + Clone> {
    InterceptorLayer::new(move |req: Request<()>| {
        if let Some(blocked) = blocklist.blocked_client_ip(req.remote_addr(), req.metadata()) {
            metrics.api_request_blocked.increment();
            warn!(
                "Rejecting blocked client IP {blocked} (remote_addr: {:?})",
                req.remote_addr()
            );
            return Err(Status::permission_denied("client IP is blocked"));
        }
        Ok(req)
    })
}

#[cfg(test)]
mod tests {
    use tonic::metadata::MetadataValue;

    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn sock(s: &str) -> SocketAddr {
        SocketAddr::new(ip(s), 44321)
    }

    fn cidr(s: &str) -> IpCidr {
        IpCidr::parse(s).unwrap()
    }

    fn xff_metadata(values: &[&str]) -> MetadataMap {
        let mut map = MetadataMap::new();
        for value in values {
            map.append(
                "x-forwarded-for",
                MetadataValue::try_from(*value).expect("valid ascii header"),
            );
        }
        map
    }

    #[test]
    fn default_bad_ip_is_blocked_directly_and_via_trusted_proxy() {
        let direct = IpBlocklist::from_env_and_defaults();
        assert_eq!(
            direct.blocked_client_ip(Some(sock("90.65.165.234")), &MetadataMap::new()),
            Some(ip("90.65.165.234"))
        );

        let behind_lb = direct.with_trusted_proxies([cidr("10.0.0.0/8")]);
        assert_eq!(
            behind_lb.blocked_client_ip(Some(sock("10.0.0.2")), &xff_metadata(&["90.65.165.234"])),
            Some(ip("90.65.165.234"))
        );
    }

    #[test]
    fn untrusted_peer_cannot_spoof_xff() {
        let bl = IpBlocklist::from_ips([ip("90.65.165.234")]);
        // Blocked peer spoofing a clean x-forwarded-for is still attributed to its socket IP.
        let meta = xff_metadata(&["1.2.3.4"]);
        assert_eq!(
            bl.extract_client_ip(Some(sock("90.65.165.234")), &meta),
            Some(ip("90.65.165.234"))
        );
        assert_eq!(
            bl.blocked_client_ip(Some(sock("90.65.165.234")), &meta),
            Some(ip("90.65.165.234"))
        );

        // Clean untrusted peer spoofing a blocked x-forwarded-for resolves to its own socket IP.
        let spoofed_blocked = xff_metadata(&["90.65.165.234"]);
        assert_eq!(
            bl.extract_client_ip(Some(sock("198.51.100.7")), &spoofed_blocked),
            Some(ip("198.51.100.7"))
        );
        assert_eq!(
            bl.blocked_client_ip(Some(sock("198.51.100.7")), &spoofed_blocked),
            None
        );
        assert_eq!(bl.blocked_in_xff("90.65.165.234"), None);
    }

    #[test]
    fn trusted_proxy_strips_rightmost_trusted_hops_across_multiple_headers() {
        let bl = IpBlocklist::from_ips([ip("90.65.165.234")])
            .with_trusted_proxies([cidr("10.0.0.0/8"), cidr("192.168.1.10/32")]);
        // Attacker prepended a spoofed clean IP and invalid token on the left.
        let meta = xff_metadata(&["garbage, 1.2.3.4, 90.65.165.234", "10.1.2.3, 192.168.1.10"]);
        assert_eq!(
            bl.extract_client_ip(Some(sock("10.0.0.1")), &meta),
            Some(ip("90.65.165.234"))
        );
        assert_eq!(
            bl.blocked_client_ip(Some(sock("10.0.0.1")), &meta),
            Some(ip("90.65.165.234"))
        );
    }

    #[test]
    fn ignores_load_balancer_ip_and_allows_clean_client() {
        let bl = IpBlocklist::from_ips([ip("10.0.0.1"), ip("90.65.165.234")])
            .with_trusted_proxies([cidr("10.0.0.0/8")]);
        assert_eq!(
            bl.blocked_client_ip(
                Some(sock("10.0.0.2")),
                &xff_metadata(&["1.2.3.4, 10.0.0.1"]),
            ),
            None
        );
    }

    #[test]
    fn malformed_rightmost_xff_falls_back_to_peer_ip() {
        let bl = IpBlocklist::from_ips([ip("10.0.0.2")]).with_trusted_proxies([cidr("10.0.0.0/8")]);
        assert_eq!(
            bl.extract_client_ip(
                Some(sock("10.0.0.2")),
                &xff_metadata(&["1.2.3.4, not-an-ip"])
            ),
            Some(ip("10.0.0.2"))
        );
        assert_eq!(
            bl.extract_client_ip(Some(sock("10.0.0.2")), &MetadataMap::new()),
            Some(ip("10.0.0.2"))
        );
    }

    #[test]
    fn normalizes_ipv4_mapped_ipv6_and_tolerates_port_and_brackets() {
        let bl = IpBlocklist::from_ips([ip("1.2.3.4"), ip("::ffff:5.6.7.8"), ip("2001:db8::1")])
            .with_trusted_proxies([cidr("10.0.0.0/8")]);
        assert_eq!(
            bl.blocked_client_ip(Some(sock("::ffff:1.2.3.4")), &MetadataMap::new()),
            Some(ip("1.2.3.4"))
        );
        assert_eq!(
            bl.blocked_client_ip(Some(sock("5.6.7.8")), &MetadataMap::new()),
            Some(ip("5.6.7.8"))
        );
        assert_eq!(
            bl.blocked_client_ip(
                Some(sock("::ffff:10.0.0.5")),
                &xff_metadata(&["[::ffff:1.2.3.4]:54321"]),
            ),
            Some(ip("1.2.3.4"))
        );
        assert_eq!(
            bl.blocked_client_ip(Some(sock("10.0.0.5")), &xff_metadata(&["[2001:db8::1]"])),
            Some(ip("2001:db8::1"))
        );
    }

    #[test]
    fn ipv6_cidr_matches_ipv4_mapped_prefix_without_wildcarding_ipv4() {
        let mapped_wide = cidr("::ffff:0:0/80");
        assert!(mapped_wide.contains(ip("::ffff:10.0.0.1")));
        assert!(mapped_wide.contains(ip("10.0.0.1")));

        let mapped_v4_subnet = cidr("::ffff:10.0.0.0/104");
        assert!(mapped_v4_subnet.contains(ip("::ffff:10.1.2.3")));
        assert!(!mapped_v4_subnet.contains(ip("::ffff:11.0.0.1")));

        let global_v6 = cidr("2001:db8::/32");
        assert!(!global_v6.contains(ip("10.0.0.1")));

        let all_v6 = cidr("::/0");
        assert!(all_v6.contains(ip("2001:db8::1")));
        assert!(!all_v6.contains(ip("10.0.0.1")));
        assert!(!all_v6.contains(ip("::ffff:10.0.0.1")));

        for prefix in ["::/1", "::/64", "::/80"] {
            let unmapped = cidr(prefix);
            assert!(
                !unmapped.contains(ip("1.2.3.4")),
                "{prefix} must not match IPv4"
            );
            assert!(
                !unmapped.contains(ip("::ffff:1.2.3.4")),
                "{prefix} must not match normalized IPv4-mapped IPv6"
            );
        }
    }

    #[test]
    fn non_ascii_obs_text_on_left_of_xff_does_not_bypass_blocklist() {
        let bl =
            IpBlocklist::from_ips([ip("203.0.113.5")]).with_trusted_proxies([cidr("10.0.0.0/8")]);

        // Reverse proxy appended the blocked client IP and trusted proxy hop to
        // an attacker-supplied header value containing HTTP/1.1 obs-text (0x80).
        let mut headers = tonic::codegen::http::HeaderMap::new();
        headers.append(
            "x-forwarded-for",
            tonic::codegen::http::HeaderValue::from_bytes(b"\x80, 203.0.113.5, 10.0.0.2")
                .expect("valid HTTP header bytes with obs-text"),
        );
        let meta = MetadataMap::from_headers(headers);
        assert_eq!(
            bl.extract_client_ip(Some(sock("10.0.0.1")), &meta),
            Some(ip("203.0.113.5"))
        );
        assert_eq!(
            bl.blocked_client_ip(Some(sock("10.0.0.1")), &meta),
            Some(ip("203.0.113.5"))
        );

        // Non-UTF-8 obs-text on the rightmost (proxy-owned) hop still fails closed to peer_ip.
        let mut right_bad = tonic::codegen::http::HeaderMap::new();
        right_bad.append(
            "x-forwarded-for",
            tonic::codegen::http::HeaderValue::from_bytes(b"203.0.113.5, \x80")
                .expect("valid HTTP header bytes"),
        );
        let right_bad_meta = MetadataMap::from_headers(right_bad);
        assert_eq!(
            bl.extract_client_ip(Some(sock("10.0.0.1")), &right_bad_meta),
            Some(ip("10.0.0.1"))
        );
    }
}
