//! Minimal LRC timestamp-line parser and timestamp writer shared by all
//! providers.
use crate::models::LyricLine;
use std::collections::BTreeMap;

/// Parse standard `[mm:ss.xx]text` lines; metadata tags (e.g. `[ti:...]`) are skipped.
// Not every enabled feature combination ships an LRC-consuming provider.
#[allow(dead_code)]
pub(crate) fn parse_lrc(raw: &str) -> Vec<LyricLine> {
    raw.lines()
        .filter_map(|line| {
            let end = line.find(']')?;
            let tag = line.get(1..end)?;
            let (m, s) = tag.split_once(':')?;
            let minutes: u64 = m.parse().ok()?;
            let seconds: f64 = s.parse().ok()?;
            Some(LyricLine {
                start_ms: minutes
                    .saturating_mul(60_000)
                    .saturating_add((seconds * 1000.0) as u64),
                end_ms: None,
                text: line.get(end + 1..)?.to_owned(),
                translations: BTreeMap::new(),
                romanization: None,
                words: vec![],
            })
        })
        .collect()
}

/// `[mm:ss.mmm]` plain-LRC timestamp for the karaoke documents the
/// providers render. Minutes are not wrapped into hours: a song longer than
/// an hour reads `[61:00.000]`.
// Not every enabled feature combination ships a provider that renders one.
#[allow(dead_code)]
pub(crate) fn format_timestamp(millis: u64) -> String {
    let minutes = millis / 60_000;
    let seconds = (millis % 60_000) / 1_000;
    let fraction = millis % 1_000;
    format!("{minutes:02}:{seconds:02}.{fraction:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_read_mm_ss_mmm() {
        assert_eq!(format_timestamp(0), "00:00.000");
        assert_eq!(format_timestamp(1_002), "00:01.002");
        assert_eq!(format_timestamp(61_002), "01:01.002");
        assert_eq!(format_timestamp(3_661_999), "61:01.999");
    }

    #[test]
    fn parses_lrc_and_skips_metadata() {
        let l = parse_lrc("[ti:demo]\n[01:02.50]hello\n[00:00.00]start");
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].start_ms, 62500);
        assert_eq!(l[0].text, "hello");
        assert_eq!(l[1].start_ms, 0);
    }

    #[test]
    fn malformed_lines_are_dropped() {
        assert!(parse_lrc("no tags here\n[xx:yy]bad\n[[01:00]weird").is_empty());
    }
}
