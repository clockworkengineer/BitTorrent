//! Subtitle auto-discovery and SRT -> WebVTT conversion for HTML5 media streaming.

use std::path::Path;

/// Returns `true` if `path` has a supported subtitle extension (`.srt` or `.vtt`).
pub fn is_subtitle_filename(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".srt") || lower.ends_with(".vtt")
}

/// Finds subtitle file indices matching a media file's stem or residing in the same directory.
pub fn find_matching_subtitles<'a, I>(media_path: &str, files: I) -> Vec<usize>
where
    I: IntoIterator<Item = (usize, &'a str)>,
{
    let media_p = Path::new(media_path);
    let media_stem = media_p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let media_parent = media_p.parent();

    let mut exact = Vec::new();
    let mut sibling = Vec::new();

    for (idx, path) in files {
        if !is_subtitle_filename(path) {
            continue;
        }
        let sub_p = Path::new(path);
        let sub_stem = sub_p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !media_stem.is_empty() && sub_stem.starts_with(&media_stem) {
            exact.push(idx);
        } else if sub_p.parent() == media_parent {
            sibling.push(idx);
        }
    }
    exact.extend(sibling);
    exact
}

/// Converts a SubRip (`.srt`) subtitle string into an HTML5 `<track>`-compatible WebVTT string.
pub fn srt_to_webvtt(srt: &str) -> String {
    let mut out = String::with_capacity(srt.len() + 16);
    out.push_str("WEBVTT\n\n");
    for line in srt.replace("\r\n", "\n").lines() {
        let trimmed = line.trim_end();
        if trimmed.contains("-->") {
            // Convert SRT comma milliseconds (`00:01:02,345 --> 00:01:05,678`) to VTT dot format
            out.push_str(&trimmed.replace(',', "."));
        } else {
            out.push_str(trimmed);
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_srt_to_webvtt_conversion() {
        let srt = "1\r\n00:00:01,500 --> 00:00:04,250\r\nHello, world!\r\n";
        let vtt = srt_to_webvtt(srt);
        assert!(vtt.starts_with("WEBVTT\n\n"));
        assert!(vtt.contains("00:00:01.500 --> 00:00:04.250"));
        assert!(vtt.contains("Hello, world!"));
    }

    #[test]
    fn test_find_matching_subtitles() {
        let files = [
            (0, "Season1/Episode01.mkv"),
            (1, "Season1/Episode01.en.srt"),
            (2, "Season1/other.vtt"),
            (3, "Season2/Episode02.srt"),
        ];
        let matched = find_matching_subtitles("Season1/Episode01.mkv", files);
        assert_eq!(matched, vec![1, 2]);
    }
}
