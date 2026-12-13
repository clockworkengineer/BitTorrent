//! Torznab / Jackett / Prowlarr pluggable torrent search client.

use crate::rss::{decode_xml_text, extract_xml_attr, extract_xml_tag};

/// Configuration for a Torznab-compatible search provider (e.g. Jackett or Prowlarr).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SearchProvider {
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub enabled: bool,
}

/// Normalized search result returned by a Torznab indexer.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SearchResult {
    pub title: String,
    pub link: String,
    pub magnet: Option<String>,
    pub size_bytes: u64,
    pub seeders: u32,
    pub leechers: u32,
    pub indexer: String,
    pub publish_date: String,
}

/// Builds a Torznab `?t=search&apikey=...&q=...` request URL.
pub fn build_torznab_search_url(
    provider: &SearchProvider,
    query: &str,
    category: Option<&str>,
) -> String {
    let base = provider.base_url.trim_end_matches('/');
    let encoded_q = percent_encode_query(query.trim());
    let encoded_key = percent_encode_query(provider.api_key.trim());
    let mut url = format!("{}?t=search&apikey={}&q={}", base, encoded_key, encoded_q);
    if let Some(cat) = category
        && !cat.trim().is_empty()
    {
        url.push_str("&cat=");
        url.push_str(&percent_encode_query(cat.trim()));
    }
    url
}

/// Parses a Torznab RSS XML response into normalized [`SearchResult`] items sorted by seeders descending.
pub fn parse_torznab_xml(xml: &str, indexer_name: &str) -> Vec<SearchResult> {
    let mut results = Vec::new();
    let mut cursor = xml;
    while let Some(start) = cursor.find("<item") {
        let rest = &cursor[start..];
        let Some(end) = rest.find("</item>") else {
            break;
        };
        let block = &rest[..end + 7];
        cursor = &rest[end + 7..];

        let title = extract_xml_tag(block, "title").unwrap_or_default();
        let link = extract_xml_attr(block, "enclosure", "url")
            .or_else(|| extract_xml_tag(block, "link"))
            .unwrap_or_default();
        let size_bytes = extract_xml_tag(block, "size")
            .or_else(|| extract_xml_attr(block, "enclosure", "length"))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let publish_date = extract_xml_tag(block, "pubDate").unwrap_or_default();

        let seeders = extract_torznab_attr(block, "seeders")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let peers = extract_torznab_attr(block, "peers")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let leechers = peers.saturating_sub(seeders);
        let magnet = extract_torznab_attr(block, "magneturl").or_else(|| {
            if link.starts_with("magnet:?") {
                Some(link.clone())
            } else {
                None
            }
        });

        if !title.is_empty() && (!link.is_empty() || magnet.is_some()) {
            results.push(SearchResult {
                title,
                link,
                magnet,
                size_bytes,
                seeders,
                leechers,
                indexer: indexer_name.to_string(),
                publish_date,
            });
        }
    }
    results.sort_by(|a, b| b.seeders.cmp(&a.seeders));
    results
}

fn extract_torznab_attr(block: &str, attr_name: &str) -> Option<String> {
    let mut cursor = block;
    while let Some(pos) = cursor.find("<torznab:attr") {
        let rest = &cursor[pos..];
        let Some(gt) = rest.find('>') else {
            break;
        };
        let tag = &rest[..gt + 1];
        cursor = &rest[gt + 1..];
        let needle_dq = format!("name=\"{}\"", attr_name);
        let needle_sq = format!("name='{}'", attr_name);
        if tag.contains(&needle_dq) || tag.contains(&needle_sq) {
            if let Some(val_pos) = tag.find("value=") {
                let val_rest = &tag[val_pos + 6..];
                let q = val_rest.as_bytes().first().copied()?;
                if q == b'"' || q == b'\'' {
                    let inner = &val_rest[1..];
                    if let Some(end_q) = inner.find(q as char) {
                        return Some(decode_xml_text(&inner[..end_q]));
                    }
                }
            }
        }
    }
    None
}

fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push_str("%20");
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_torznab_url_and_xml_parsing() {
        let prov = SearchProvider {
            name: "Prowlarr".into(),
            base_url: "http://127.0.0.1:9696/1/api".into(),
            api_key: "secret123".into(),
            enabled: true,
        };
        let url = build_torznab_search_url(&prov, "debian iso", Some("4000"));
        assert_eq!(
            url,
            "http://127.0.0.1:9696/1/api?t=search&apikey=secret123&q=debian%20iso&cat=4000"
        );

        let xml = r#"
        <rss><channel>
          <item>
            <title>Debian 12.8 netinst</title>
            <link>https://example.org/debian.torrent</link>
            <size>650000000</size>
            <torznab:attr name="seeders" value="42"/>
            <torznab:attr name="peers" value="50"/>
          </item>
          <item>
            <title>Debian 12.8 DVD</title>
            <link>https://example.org/debian-dvd.torrent</link>
            <size>4000000000</size>
            <torznab:attr name="seeders" value="120"/>
            <torznab:attr name="peers" value="135"/>
            <torznab:attr name="magneturl" value="magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"/>
          </item>
        </channel></rss>"#;

        let res = parse_torznab_xml(xml, "Prowlarr");
        assert_eq!(res.len(), 2);
        // Sorted by seeders descending
        assert_eq!(res[0].title, "Debian 12.8 DVD");
        assert_eq!(res[0].seeders, 120);
        assert_eq!(res[0].leechers, 15);
        assert!(res[0].magnet.as_deref().unwrap().starts_with("magnet:?"));
        assert_eq!(res[1].seeders, 42);
    }
}
