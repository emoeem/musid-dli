//! The lyric `ItemKey`s lofty 0.26 split apart, and which one a write targets.
//!
//! Why this is its own module instead of living beside the reader in
//! `src/local.rs`: the read side runs under `local`, the write side
//! (`src/tag_write.rs`) runs under `local` OR `download`, and `download`
//! does not imply `local` (`Cargo.toml:73`). Both features need the same two
//! answers, so the answers sit behind the same gate as `tag_write` rather
//! than behind the narrower one. Found by the feature matrix job: with
//! `--no-default-features --features download` the crate failed with
//! `error[E0433]: cannot find `local` in the crate root` at
//! `src/tag_write.rs:150` and `:221`.

use lofty::tag::ItemKey;

/// The two lyric keys lofty 0.26 can surface, most generic first.
///
/// 0.22 folded every lyrics carrier into `ItemKey::Lyrics`; 0.26 split it so
/// that ID3v2's USLT frame maps to [`ItemKey::UnsyncLyrics`] (the only one
/// ID3v2 accepts) while Vorbis `LYRICS` / `©lyr` stay on [`ItemKey::Lyrics`].
/// A reader has to look at both, otherwise every MP3 loses its lyrics.
pub(crate) const LYRIC_KEYS: [ItemKey; 2] = [ItemKey::Lyrics, ItemKey::UnsyncLyrics];

/// The lyric key a write has to target for this tag system.
///
/// ID3v2/ID3v1 reject `ItemKey::Lyrics` outright (USLT is their only text
/// carrier), so writing the generic key there drops the text silently;
/// Vorbis/APE/MP4 keep the generic key.
pub(crate) fn lyric_key_for(tag_type: lofty::tag::TagType) -> ItemKey {
    match tag_type {
        lofty::tag::TagType::Id3v2 | lofty::tag::TagType::Id3v1 => ItemKey::UnsyncLyrics,
        _ => ItemKey::Lyrics,
    }
}

#[cfg(test)]
mod tests {
    use super::{LYRIC_KEYS, lyric_key_for};
    use lofty::tag::{ItemKey, TagType};

    #[test]
    fn id3_targets_the_unsync_frame_and_every_other_system_keeps_the_generic_key() {
        assert_eq!(lyric_key_for(TagType::Id3v2), ItemKey::UnsyncLyrics);
        assert_eq!(lyric_key_for(TagType::Id3v1), ItemKey::UnsyncLyrics);
        assert_eq!(lyric_key_for(TagType::VorbisComments), ItemKey::Lyrics);
        assert_eq!(lyric_key_for(TagType::Ape), ItemKey::Lyrics);
        assert_eq!(lyric_key_for(TagType::Mp4Ilst), ItemKey::Lyrics);
    }

    /// The reader list has to contain both keys, otherwise one tag system
    /// stops being readable.
    #[test]
    fn read_keys_cover_both_carriers() {
        assert!(LYRIC_KEYS.contains(&ItemKey::Lyrics));
        assert!(LYRIC_KEYS.contains(&ItemKey::UnsyncLyrics));
    }
}
