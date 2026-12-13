//! Pure-Rust RSS 2.0 / Atom feed parser and automated torrent download rule engine.

use std::collections::BTreeSet;

/// Configured RSS/Atom feed subscription.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RssFeed {
    pub id: String,
    pub url: String,
    pub title: String,
    pub refresh_interval_mins: u32,
    pub enabled: bool,
}

/// Single parsed item from an RSS 2.0 or Atom feed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RssItem {
    pub title: String,
    pub link: String,
    pub guid: String,
    pub size_bytes: Option<u64>,
}

/// Automated matching rule evaluated against incoming RSS items.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RssRule {
    pub name: String,
    pub enabled: bool,
    /// Case-insensitive substring or wildcard (`*`) pattern that must match the title.
    pub must_contain: String,
    /// Optional case-insensitive substring/wildcard pattern that must NOT match.
    #[serde(default)]
    pub must_not_contain: String,
    /// Optional minimum content size in bytes.
    pub min_size_bytes: Option<u64>,
    /// Optional maximum content size in bytes.
    pub max_size_bytes: Option<u64>,
    /// Target category for matched downloads.
    pub category: Option<String>,
    /// Target save path override.
    pub save_path: Option<String>,
    #[serde(default)]
    pub start_paused: bool,
}

/// Persistent RSS manager state with deduplication history.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct RssState {
    pub feeds: Vec<RssFeed>,
    pub rules: Vec<RssRule>,
    /// Set of GUIDs / links already downloaded by rules.
    #[serde(default)]
    pub downloaded_guids: BTreeSet<String>,
}

/// Evaluates wildcard (`*`) case-insensitive matching against `haystack`.
pub fn wildcard_match_ci(pattern: &str, haystack: &str) -> bool {
    let pat = pattern.trim().to_ascii_lowercase();
    if pat.is_empty() {
        return true;
    }
    let hay = haystack.to_ascii_lowercase();
    if !pat.contains('*') {
        return hay.contains(&pat);
    }
    let parts: Vec<&str> = pat.split('*').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return true;
    }
    let mut pos = 0usize;
    for part in parts {
        if let Some(found) = hay[pos..].find(part) {
            pos += found + part.len();
        } else {
            return false;
        }
    }
    true
}

/// Returns `true` if `item` satisfies all active constraints of `rule`.
pub fn rule_matches(rule: &RssRule, item: &RssItem) -> bool {
    if !rule.enabled || item.link.trim().is_empty() {
        return false;
    }
    if !rule.must_contain.trim().is_empty() && !wildcard_match_ci(&rule.must_contain, &item.title) {
        return false;
    }
    if !rule.must_not_contain.trim().is_empty()
        && wildcard_match_ci(&rule.must_not_contain, &item.title)
    {
        return false;
    }
    if let (Some(min_b), Some(sz)) = (rule.min_size_bytes, item.size_bytes)
        && sz < min_b
    {
        return false;
    }
    if let (Some(max_b), Some(sz)) = (rule.max_size_bytes, item.size_bytes)
        && sz > max_b
    {
        return false;
    }
    true
}

/// Evaluates all enabled rules against `items`, skipping already-downloaded GUIDs,
/// and returns `(item, matched_rule_index)` pairs while recording newly matched GUIDs.
pub fn evaluate_rss_rules(state: &mut RssState, items: &[RssItem]) -> Vec<(RssItem, usize)> {
    let mut matched = Vec::new();
    for item in items {
        let dedup_key = if !item.guid.is_empty() {
            item.guid.clone()
        } else {
            item.link.clone()
        };
        if state.downloaded_guids.contains(&dedup_key) {
            continue;
        }
        if let Some((rule_idx, _)) = state
            .rules
            .iter()
            .enumerate()
            .find(|(_, r)| rule_matches(r, item))
        {
            state.downloaded_guids.insert(dedup_key);
            matched.push((item.clone(), rule_idx));
        }
    }
    matched
}

/// Lightweight zero-dependency RSS 2.0 / Atom XML parser extracting `<item>` / `<entry>` blocks.
pub fn parse_rss_xml(xml: &str) -> Vec<RssItem> {
    let mut items = Vec::new();
    let tag_pair = if xml.contains("<item") {
        ("<item", "</item>")
    } else {
        ("<entry", "</entry>")
    };

    let mut cursor = xml;
    while let Some(start) = cursor.find(tag_pair.0) {
        let rest = &cursor[start..];
        let Some(end) = rest.find(tag_pair.1) else {
            break;
        };
        let block = &rest[..end + tag_pair.1.len()];
        cursor = &rest[end + tag_pair.1.len()..];

        let title = extract_xml_tag(block, "title").unwrap_or_default();
        let enclosure_url = extract_xml_attr(block, "enclosure", "url");
        let enclosure_len =
            extract_xml_attr(block, "enclosure", "length").and_then(|s| s.parse::<u64>().ok());
        let link = enclosure_url
            .or_else(|| extract_xml_attr(block, "link", "href"))
            .or_else(|| extract_xml_tag(block, "link"))
            .unwrap_or_default();
        let guid = extract_xml_tag(block, "guid")
            .or_else(|| extract_xml_tag(block, "id"))
            .unwrap_or_else(|| link.clone());

        if !title.is_empty() || !link.is_empty() {
            items.push(RssItem {
                title,
                link,
                guid,
                size_bytes: enclosure_len,
            });
        }
    }
    items
}

pub(crate) fn extract_xml_tag(block: &str, tag: &str) -> Option<String> {
    let open_prefix = format!("<{}", tag);
    let close_tag = format!("</{}>", tag);
    let start = block.find(&open_prefix)?;
    let after_open = &block[start + open_prefix.len()..];
    let gt = after_open.find('>')?;
    let content_start = &after_open[gt + 1..];
    let end = content_start.find(&close_tag)?;
    let raw = content_start[..end].trim();
    Some(decode_xml_text(raw))
}

pub(crate) fn extract_xml_attr(block: &str, tag: &str, attr: &str) -> Option<String> {
    let open_prefix = format!("<{}", tag);
    let start = block.find(&open_prefix)?;
    let after_open = &block[start + open_prefix.len()..];
    let gt = after_open.find('>')?;
    let attrs = &after_open[..gt];
    let needle = format!("{}=", attr);
    let attr_pos = attrs.find(&needle)?;
    let val_rest = attrs[attr_pos + needle.len()..].trim_start();
    let quote = val_rest.as_bytes().first().copied()?;
    if quote != b'"' && quote != b'\'' {
        return None;
    }
    let inner = &val_rest[1..];
    let end_q = inner.find(quote as char)?;
    Some(decode_xml_text(&inner[..end_q]))
}

pub(crate) fn decode_xml_text(raw: &str) -> String {
    let stripped = raw
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
        .unwrap_or(raw);
    stripped
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_rss_and_rule_matching_dedup() {
        let xml = r#"
        <rss version="2.0"><channel>
          <item>
            <title><![CDATA[Ubuntu 24.04.1 LTS Desktop amd64]]></title>
            <guid>ubuntu-2404</guid>
            <enclosure url="https://releases.ubuntu.com/24.04/ubuntu.torrent" length="6000000000" type="application/x-bittorrent"/>
          </item>
          <item>
            <title>Ubuntu 24.04.1 Beta Server</title>
            <guid>ubuntu-beta</guid>
            <link>magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567</link>
          </item>
        </channel></rss>"#;

        let items = parse_rss_xml(xml);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].size_bytes, Some(6_000_000_000));

        let mut state = RssState {
            feeds: vec![],
            rules: vec![RssRule {
                name: "Ubuntu LTS".into(),
                enabled: true,
                must_contain: "Ubuntu*LTS".into(),
                must_not_contain: "Beta".into(),
                min_size_bytes: Some(1_000_000_000),
                max_size_bytes: None,
                category: Some("Linux".into()),
                save_path: None,
                start_paused: false,
            }],
            downloaded_guids: BTreeSet::new(),
        };

        let first = evaluate_rss_rules(&mut state, &items);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].0.guid, "ubuntu-2404");

        // Second pass deduplicates
        let second = evaluate_rss_rules(&mut state, &items);
        assert!(second.is_empty());
    }
}
