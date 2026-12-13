//! High-performance IPv4/IPv6 IP blocklist filter engine.
//!
//! Supports PeerGuardian (`.p2p`), eMule (`ipfilter.dat`), and CIDR notation.
//! Ranges are normalized into IPv6-mapped `u128` intervals, sorted, and merged
//! for `O(log N)` binary-search lookups.

use alloc::vec::Vec;
use core::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use core::sync::atomic::{AtomicU64, Ordering};

/// Coalesced IPv4/IPv6 range blocklist with atomic hit counting.
#[derive(Debug)]
pub struct IpFilter {
    /// Sorted, non-overlapping inclusive `[start, end]` intervals in IPv6-mapped `u128` space.
    ranges: Vec<(u128, u128)>,
    hits: AtomicU64,
}

impl Default for IpFilter {
    fn default() -> Self {
        Self::empty()
    }
}

impl IpFilter {
    /// Creates an empty filter that blocks nothing.
    pub fn empty() -> Self {
        Self {
            ranges: Vec::new(),
            hits: AtomicU64::new(0),
        }
    }

    /// Converts an `IpAddr` to a canonical `u128` (IPv4 is mapped via `to_ipv6_mapped`).
    #[inline]
    fn ip_to_u128(ip: IpAddr) -> u128 {
        match ip {
            IpAddr::V4(v4) => u128::from(v4.to_ipv6_mapped()),
            IpAddr::V6(v6) => u128::from(v6),
        }
    }

    /// Builds a coalesced `IpFilter` from raw inclusive `(start, end)` intervals.
    pub fn from_ranges(mut raw: Vec<(u128, u128)>) -> Self {
        if raw.is_empty() {
            return Self::empty();
        }
        for r in &mut raw {
            if r.0 > r.1 {
                core::mem::swap(&mut r.0, &mut r.1);
            }
        }
        raw.sort_unstable_by_key(|r| r.0);

        let mut merged: Vec<(u128, u128)> = Vec::with_capacity(raw.len());
        for (start, end) in raw {
            if let Some(last) = merged.last_mut() {
                if start <= last.1.saturating_add(1) {
                    if end > last.1 {
                        last.1 = end;
                    }
                    continue;
                }
            }
            merged.push((start, end));
        }

        Self {
            ranges: merged,
            hits: AtomicU64::new(0),
        }
    }

    /// Parses a mixed blocklist containing PeerGuardian (`.p2p`), eMule (`.dat`),
    /// and/or CIDR lines. Comments (`#`, `//`) and malformed lines are safely skipped.
    pub fn parse(text: &str) -> Self {
        let mut raw = Vec::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
                continue;
            }
            if let Some(range) = Self::parse_line(trimmed) {
                raw.push(range);
            }
        }
        Self::from_ranges(raw)
    }

    /// Loads and parses a blocklist file from disk.
    #[cfg(feature = "std")]
    pub fn load_from_file(path: impl AsRef<std::path::Path>) -> Result<Self, std::io::Error> {
        let content = std::fs::read_to_string(path)?;
        Ok(Self::parse(&content))
    }

    fn parse_line(line: &str) -> Option<(u128, u128)> {
        // 1. CIDR notation (e.g. "10.0.0.0/8" or "2001:db8::/32")
        if let Some((ip_part, prefix_part)) = line.split_once('/') {
            let ip_str = ip_part.trim();
            let prefix_str = prefix_part.split_whitespace().next()?.trim();
            if let (Ok(ip), Ok(prefix)) = (ip_str.parse::<IpAddr>(), prefix_str.parse::<u32>()) {
                return Self::cidr_to_range(ip, prefix);
            }
        }

        // 2. PeerGuardian (.p2p): "Description:start_ip-end_ip"
        // Take the substring after the last ':' that precedes a '-' (handles IPv4 ranges)
        if let Some((_, range_part)) = line.rsplit_once(':')
            && let Some((s, e)) = range_part.split_once('-')
            && let (Ok(start), Ok(end)) = (
                Self::parse_lenient_ip(s.trim()),
                Self::parse_lenient_ip(e.trim()),
            )
        {
            return Some((Self::ip_to_u128(start), Self::ip_to_u128(end)));
        }

        // 3. eMule ipfilter.dat: "001.002.003.000 - 001.002.003.255 , 000 , Description"
        let before_comma = line.split(',').next().unwrap_or(line).trim();
        if let Some((s, e)) = before_comma.split_once('-')
            && let (Ok(start), Ok(end)) = (
                Self::parse_lenient_ip(s.trim()),
                Self::parse_lenient_ip(e.trim()),
            )
        {
            return Some((Self::ip_to_u128(start), Self::ip_to_u128(end)));
        }

        // 4. Bare single IP
        if let Ok(ip) = Self::parse_lenient_ip(before_comma) {
            let v = Self::ip_to_u128(ip);
            return Some((v, v));
        }

        None
    }

    /// Parses standard IPv4/IPv6 as well as zero-padded eMule IPv4 (`001.002.003.004`).
    fn parse_lenient_ip(s: &str) -> Result<IpAddr, ()> {
        if let Ok(ip) = s.parse::<IpAddr>() {
            return Ok(ip);
        }
        // Handle zero-padded IPv4 octets from eMule ipfilter.dat
        let mut octets = [0u8; 4];
        let mut count = 0usize;
        for part in s.split('.') {
            if count >= 4 {
                return Err(());
            }
            let val: u8 = part.parse().map_err(|_| ())?;
            octets[count] = val;
            count += 1;
        }
        if count == 4 {
            Ok(IpAddr::V4(Ipv4Addr::from(octets)))
        } else {
            Err(())
        }
    }

    fn cidr_to_range(ip: IpAddr, prefix: u32) -> Option<(u128, u128)> {
        match ip {
            IpAddr::V4(v4) => {
                if prefix > 32 {
                    return None;
                }
                let raw = u32::from(v4);
                let mask = if prefix == 0 {
                    0u32
                } else {
                    !0u32 << (32 - prefix)
                };
                let start = Ipv4Addr::from(raw & mask);
                let end = Ipv4Addr::from((raw & mask) | !mask);
                Some((
                    u128::from(start.to_ipv6_mapped()),
                    u128::from(end.to_ipv6_mapped()),
                ))
            }
            IpAddr::V6(v6) => {
                if prefix > 128 {
                    return None;
                }
                let raw = u128::from(v6);
                let mask = if prefix == 0 {
                    0u128
                } else {
                    !0u128 << (128 - prefix)
                };
                let start = Ipv6Addr::from(raw & mask);
                let end = Ipv6Addr::from((raw & mask) | !mask);
                Some((u128::from(start), u128::from(end)))
            }
        }
    }

    /// Returns `true` if `ip` falls within any blocked range (incrementing hit counter).
    pub fn is_blocked(&self, ip: IpAddr) -> bool {
        if self.ranges.is_empty() {
            return false;
        }
        let target = Self::ip_to_u128(ip);
        let idx = self.ranges.partition_point(|r| r.0 <= target);
        if idx > 0 && target <= self.ranges[idx - 1].1 {
            self.hits.fetch_add(1, Ordering::Relaxed);
            true
        } else {
            false
        }
    }

    /// Returns the number of coalesced ranges stored in the filter.
    pub fn range_count(&self) -> usize {
        self.ranges.len()
    }

    /// Returns the total number of blocked IP lookups since creation.
    pub fn blocked_hits(&self) -> u64 {
        self.hits.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_p2p_dat_and_cidr() {
        let list = "\
# Comment line
BadPeer:192.0.2.10-192.0.2.20
001.002.003.000 - 001.002.003.255 , 000 , eMule Range
198.51.100.0/24
2001:db8::/32
";
        let filter = IpFilter::parse(list);
        assert_eq!(filter.range_count(), 4);

        assert!(filter.is_blocked("192.0.2.15".parse().unwrap()));
        assert!(!filter.is_blocked("192.0.2.21".parse().unwrap()));
        assert!(filter.is_blocked("1.2.3.42".parse().unwrap()));
        assert!(filter.is_blocked("198.51.100.254".parse().unwrap()));
        assert!(filter.is_blocked("2001:db8::1234".parse().unwrap()));
        assert!(!filter.is_blocked("2001:db9::1".parse().unwrap()));
        assert_eq!(filter.blocked_hits(), 4);
    }

    #[test]
    fn test_range_coalescing() {
        let list = "\
A:10.0.0.1-10.0.0.10
B:10.0.0.11-10.0.0.20
C:10.0.0.5-10.0.0.25
";
        let filter = IpFilter::parse(list);
        assert_eq!(filter.range_count(), 1);
        assert!(filter.is_blocked("10.0.0.1".parse().unwrap()));
        assert!(filter.is_blocked("10.0.0.25".parse().unwrap()));
        assert!(!filter.is_blocked("10.0.0.26".parse().unwrap()));
    }
}
