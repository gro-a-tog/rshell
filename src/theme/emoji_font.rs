//! The colour emoji font, rebuilt so that the text system draws emoji with it
//! in text of every weight.
//!
//! GPUI 0.3.11 and cosmic-text 0.19.0 each pass over Noto Color Emoji as it
//! ships:
//!
//! - GPUI drops a font fallback whose face has no glyph for the Latin `m`
//!   (`load_family` in gpui-pre-wgpu's `cosmic_text_system.rs`), and an emoji
//!   font has no Latin letters. Without the fallback, cosmic-text's own order
//!   decides, and it tries DejaVu Sans before any emoji font.
//! - cosmic-text takes a named family only from a face of the text's exact
//!   weight, or from a variable face whose weight axis covers that weight
//!   (`FontFallbackIter` in its `font/fallback/mod.rs`). Noto Color Emoji has
//!   one weight, so bold and semibold text get the monochrome Noto Emoji,
//!   which has a face for each.
//!
//! `fallback_copy` answers both in a copy of the font. It maps `m` to the
//! blank glyph of the space, and it adds a weight axis that covers every
//! weight. The copy has no variation data, so the axis moves no glyph. Every
//! other table is the font's own, so the emoji and their colours don't
//! change.
//!
//! The font file is whatever its path holds, so nothing in it is trusted.
//! `fallback_copy_of_file` reads only a regular file of at most
//! `MAX_FILE_LEN` bytes, and `fallback_copy` returns an error for a font it
//! cannot copy within these bounds, which a well-formed font keeps:
//!
//! - The copy is at most three times the size of the font. The tables of a
//!   font share no bytes, so together they are no longer than the file, and
//!   the same holds for the subtables of its character map. A font whose
//!   tables or subtables claim more bytes than that is rejected before
//!   anything is copied.
//! - The work grows in proportion to the size of the font. Each subtable is
//!   read once, however many records name it, and a character map that
//!   repeats a record is rejected.
//! - Every offset, length, and glyph number from the file is checked, so a
//!   debug build and a release build do the same.

use crate::{Error, Result};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

/// The largest font file `fallback_copy_of_file` reads: 64 MiB, six times
/// the size of Noto Color Emoji, which is about 10 MB.
pub const MAX_FILE_LEN: u64 = 64 << 20;

/// The size of the header that starts a font file.
const HEADER_LEN: usize = 12;

/// The size of one record in the table directory after the header.
const RECORD_LEN: usize = 16;

/// The versions a single font starts with: TrueType outlines, the same on
/// old Apple systems (`true`), and CFF outlines (`OTTO`). A collection or a
/// compressed font starts with none of them.
const SFNT_VERSIONS: [u32; 3] = [0x0001_0000, 0x7472_7565, 0x4F54_544F];

/// The sizes of the header that starts a character map and of one record
/// after it, which names the subtable for a platform and an encoding.
const CMAP_HEADER_LEN: usize = 4;
const CMAP_RECORD_LEN: usize = 8;

/// The character map format that covers all of Unicode in ranges, and the
/// sizes of its header and of one range.
const CMAP_RANGES: u16 = 12;
const CMAP_RANGES_HEADER_LEN: usize = 16;
const CMAP_RANGE_LEN: usize = 12;

/// The name the weight axis points to. OpenType wants a font-specific name
/// number, above 255, and nothing in the text system reads the name.
const AXIS_NAME: u16 = 256;

// region:    --- Fallback copy

/// Returns the fallback copy of the emoji font in the file at `path`.
///
/// It reads only a regular file of at most [`MAX_FILE_LEN`] bytes. A
/// directory, a pipe, and a file above that size are refused before they
/// are opened, so none of them holds up the caller.
#[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
pub fn fallback_copy_of_file(path: &Path) -> Result<Vec<u8>> {
    let too_long = || {
        let limit = MAX_FILE_LEN >> 20;
        Error::custom(format!("{} is larger than {limit} MiB", path.display()))
    };
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_file() {
        let path = path.display();
        return Err(Error::custom(format!("{path} is not a regular file")));
    }
    if metadata.len() > MAX_FILE_LEN {
        return Err(too_long());
    }

    // The file can grow after the check, so the read stops past the limit.
    let mut font = Vec::with_capacity(metadata.len() as usize);
    std::fs::File::open(path)?
        .take(MAX_FILE_LEN + 1)
        .read_to_end(&mut font)?;
    if font.len() as u64 > MAX_FILE_LEN {
        return Err(too_long());
    }
    fallback_copy(&font)
}

/// Returns a copy of the emoji `font` that GPUI keeps as a font fallback and
/// that cosmic-text picks for text of every weight.
///
/// `font` is the content of one TrueType or OpenType file, not a collection.
/// The copy is for the text system only, which checks no checksum: the
/// whole-file checksum in its `head` table is the original's.
///
/// The copy is at most three times the size of `font`. No content of `font`
/// makes this function panic: a font it cannot copy is an error.
pub fn fallback_copy(font: &[u8]) -> Result<Vec<u8>> {
    let (version, mut tables) = read_tables(font)?;

    let cmap = tables
        .iter_mut()
        .find(|table| table.tag == *b"cmap")
        .ok_or_else(|| Error::custom("the emoji font has no character map"))?;
    cmap.data = Cow::Owned(map_latin_m(&cmap.data)?);

    if !tables.iter().any(|table| table.tag == *b"fvar") {
        // The weight class is the third field of the OS/2 table.
        let weight = tables
            .iter()
            .find(|table| table.tag == *b"OS/2")
            .and_then(|table| read_u16(&table.data, 4).ok())
            .unwrap_or(400);
        tables.push(Table {
            tag: *b"fvar",
            data: Cow::Owned(weight_axis(weight)),
        });
    }

    write_tables(version, tables)
}

/// Returns the character map `cmap` with `m` mapped to a glyph in each
/// subtable that covers all of Unicode.
///
/// A changed subtable goes after the others, so that no other subtable
/// moves, and the records that named it name the new one.
fn map_latin_m(cmap: &[u8]) -> Result<Vec<u8>> {
    let count = usize::from(read_u16(cmap, 2)?);
    let (records, _) = cmap
        .get(CMAP_HEADER_LEN..CMAP_HEADER_LEN + count * CMAP_RECORD_LEN)
        .ok_or_else(cut_short)?
        .as_chunks::<CMAP_RECORD_LEN>();
    if repeats(records) {
        return Err(Error::custom(
            "the emoji font's character map repeats a record",
        ));
    }

    // Where the copy of each subtable of ranges goes, by the offset of the
    // subtable. `None` is a subtable that maps `m` already, which stays.
    let mut copies = BTreeMap::new();
    // The offset of each subtable to copy, and the glyph `m` gets in it.
    let mut changed = Vec::new();
    // The subtables share no bytes, so together they are no longer than
    // what follows the records.
    let mut room = cmap.len() - CMAP_HEADER_LEN - records.len() * CMAP_RECORD_LEN;
    let mut len = cmap.len();
    for record in records {
        let offset = read_u32(record, 4)?;
        if copies.contains_key(&offset) || read_u16(cmap, offset as usize)? != CMAP_RANGES {
            continue;
        }
        let ranges = Ranges::read(cmap, offset as usize)?;
        room = room.checked_sub(ranges.len()).ok_or_else(|| {
            Error::custom("the emoji font's character map has subtables that overlap")
        })?;
        let copy = match ranges.glyph('m')? {
            Some(_) => None,
            None => {
                // `m` gets the glyph of the space, which is blank, so that
                // the letter draws nothing if text ever takes it from this
                // font.
                let blank = ranges.glyph(' ')?.unwrap_or(1);
                let copy = len.checked_next_multiple_of(4).ok_or_else(too_large)?;
                len = copy
                    .checked_add(ranges.len() + CMAP_RANGE_LEN)
                    .ok_or_else(too_large)?;
                changed.push((offset as usize, blank));
                Some(be_len(copy)?)
            }
        };
        copies.insert(offset, copy);
    }
    if copies.is_empty() {
        return Err(Error::custom(
            "the emoji font has no character map that covers all of Unicode",
        ));
    }

    let mut mapped = Vec::with_capacity(len);
    mapped.extend_from_slice(cmap);
    for (offset, blank) in changed {
        mapped.resize(mapped.len().next_multiple_of(4), 0);
        Ranges::read(cmap, offset)?.write_with_latin_m(blank, &mut mapped)?;
    }
    let (records, _) = mapped[CMAP_HEADER_LEN..].as_chunks_mut::<CMAP_RECORD_LEN>();
    for record in records.iter_mut().take(count) {
        let offset = &mut record[4..];
        if let Some(Some(copy)) = copies.get(&read_u32(offset, 0)?) {
            offset.copy_from_slice(&copy.to_be_bytes());
        }
    }
    Ok(mapped)
}

/// Whether `records` of a character map hold one record twice.
///
/// OpenType lets each combination of platform, encoding, and language appear
/// once, and the language is the subtable's, so two equal records break
/// that rule.
fn repeats(records: &[[u8; CMAP_RECORD_LEN]]) -> bool {
    let mut sorted = records.to_vec();
    sorted.sort_unstable();
    sorted.windows(2).any(|pair| pair[0] == pair[1])
}

/// A subtable of ranges, as it lies in a character map.
struct Ranges<'a> {
    /// The language field, which a Unicode subtable leaves at zero.
    language: [u8; 4],

    /// Each range: its first and last character, and the glyph of the
    /// first. The characters after it take the glyphs after that one.
    ranges: &'a [[[u8; 4]; 3]],
}

impl<'a> Ranges<'a> {
    /// Reads the subtable at `offset` in `cmap`.
    fn read(cmap: &'a [u8], offset: usize) -> Result<Self> {
        let subtable = cmap.get(offset..).ok_or_else(cut_short)?;
        let count = read_u32(subtable, 12)? as usize;
        let (fields, _) = count
            .checked_mul(CMAP_RANGE_LEN)
            .and_then(|len| subtable.get(CMAP_RANGES_HEADER_LEN..)?.get(..len))
            .ok_or_else(cut_short)?
            .as_chunks();
        let (ranges, _) = fields.as_chunks();
        Ok(Self {
            language: read(subtable, 8)?,
            ranges,
        })
    }

    /// The size of the subtable in bytes.
    fn len(&self) -> usize {
        CMAP_RANGES_HEADER_LEN + self.ranges.len() * CMAP_RANGE_LEN
    }

    /// The glyph that the subtable maps `character` to.
    fn glyph(&self, character: char) -> Result<Option<u32>> {
        let code = u32::from(character);
        self.ranges
            .iter()
            .map(|range| range.map(u32::from_be_bytes))
            .find(|[first, last, _]| (*first..=*last).contains(&code))
            .map(|[first, _, glyph]| {
                glyph.checked_add(code - first).ok_or_else(|| {
                    Error::custom("the emoji font's character map names a glyph past the last one")
                })
            })
            .transpose()
    }

    /// Appends the subtable to `cmap` with one more range, which maps `m`
    /// to the glyph `blank`.
    fn write_with_latin_m(&self, blank: u32, cmap: &mut Vec<u8>) -> Result<()> {
        let m = u32::from('m');
        let at = self
            .ranges
            .partition_point(|[first, ..]| u32::from_be_bytes(*first) < m);
        let (before, after) = self.ranges.split_at(at);

        cmap.extend(CMAP_RANGES.to_be_bytes());
        cmap.extend(0_u16.to_be_bytes());
        cmap.extend(be_len(self.len() + CMAP_RANGE_LEN)?.to_be_bytes());
        cmap.extend(self.language);
        cmap.extend(be_len(self.ranges.len() + 1)?.to_be_bytes());
        cmap.extend_from_slice(before.as_flattened().as_flattened());
        cmap.extend([m, m, blank].iter().flat_map(|value| value.to_be_bytes()));
        cmap.extend_from_slice(after.as_flattened().as_flattened());
        Ok(())
    }
}

/// Returns a font variations table (`fvar`) whose one axis is weight, from 1
/// to 1000, which is every weight OpenType has. `default` is the weight the
/// font was drawn at.
fn weight_axis(default: u16) -> Vec<u8> {
    let fixed = |value: u16| (u32::from(value) << 16).to_be_bytes();
    // The header: version 1.0, the offset of the axis, a reserved 2, one
    // axis of 20 bytes, and no named instance, whose size would be 8.
    let header = [1_u16, 0, 16, 2, 1, 20, 0, 8];

    let mut table = Vec::with_capacity(36);
    table.extend(header.iter().flat_map(|field| field.to_be_bytes()));
    table.extend(*b"wght");
    table.extend(fixed(1));
    table.extend(fixed(default.clamp(1, 1000)));
    table.extend(fixed(1000));
    table.extend(0_u16.to_be_bytes());
    table.extend(AXIS_NAME.to_be_bytes());
    table
}

// endregion: --- Fallback copy

// region:    --- Font file

/// One table of a font file.
struct Table<'a> {
    tag: [u8; 4],
    data: Cow<'a, [u8]>,
}

/// Reads the version and the tables of the font file `font`.
fn read_tables(font: &[u8]) -> Result<(u32, Vec<Table<'_>>)> {
    let version = read_u32(font, 0)?;
    if !SFNT_VERSIONS.contains(&version) {
        return Err(Error::custom(
            "the emoji font is not a single TrueType or OpenType font",
        ));
    }
    let count = usize::from(read_u16(font, 4)?);
    let (records, _) = font
        .get(HEADER_LEN..HEADER_LEN + count * RECORD_LEN)
        .ok_or_else(cut_short)?
        .as_chunks::<RECORD_LEN>();

    // The tables share no bytes with each other or with the directory, so
    // together they are no longer than what follows the directory.
    let mut room = font.len() - HEADER_LEN - records.len() * RECORD_LEN;
    // One more than the font has, for the table `fallback_copy` adds.
    let mut tables = Vec::with_capacity(records.len() + 1);
    for record in records {
        let offset = read_u32(record, 8)? as usize;
        let len = read_u32(record, 12)? as usize;
        let data = offset
            .checked_add(len)
            .and_then(|end| font.get(offset..end))
            .ok_or_else(cut_short)?;
        room = room
            .checked_sub(len)
            .ok_or_else(|| Error::custom("the emoji font has tables that overlap"))?;
        tables.push(Table {
            tag: read(record, 0)?,
            data: Cow::Borrowed(data),
        });
    }

    // A reader takes either table of one tag, and the copy changes only one.
    let mut tags = tables.iter().map(|table| table.tag).collect::<Vec<_>>();
    tags.sort_unstable();
    if tags.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Error::custom("the emoji font has two tables of one tag"));
    }
    Ok((version, tables))
}

/// Writes a font file of `version` that holds `tables`, in the order of
/// their tags and each padded to four bytes, as OpenType asks.
fn write_tables(version: u32, mut tables: Vec<Table<'_>>) -> Result<Vec<u8>> {
    tables.sort_unstable_by_key(|table| table.tag);
    // The directory names its own size in 16-bit fields.
    let count = u16::try_from(tables.len())
        .ok()
        .filter(|count| *count < 0x1000)
        .ok_or_else(|| Error::custom("the emoji font has too many tables"))?;
    let directory_len = HEADER_LEN + tables.len() * RECORD_LEN;
    let padded = |table: &Table<'_>| table.data.len().next_multiple_of(4);
    let len = tables
        .iter()
        .try_fold(directory_len, |len, table| len.checked_add(padded(table)))
        .ok_or_else(too_large)?;

    // The header ends with three fields for a binary search of the directory:
    // the largest power of two within the count, as a size and as an
    // exponent, and the size of the rest.
    let exponent = count.checked_ilog2().unwrap_or(0);
    let search_range = (1_u16 << exponent) * 16;
    let mut font = Vec::with_capacity(len);
    font.extend(version.to_be_bytes());
    font.extend(count.to_be_bytes());
    font.extend(search_range.to_be_bytes());
    font.extend((exponent as u16).to_be_bytes());
    font.extend((count * 16 - search_range).to_be_bytes());

    let mut offset = directory_len;
    for table in &tables {
        font.extend(table.tag);
        font.extend(checksum(&table.data).to_be_bytes());
        font.extend(be_len(offset)?.to_be_bytes());
        font.extend(be_len(table.data.len())?.to_be_bytes());
        offset += padded(table);
    }
    for table in &tables {
        font.extend_from_slice(&table.data);
        font.resize(font.len().next_multiple_of(4), 0);
    }
    Ok(font)
}

/// The checksum of a table: the sum of its bytes as big-endian 32-bit words,
/// the last one padded with zeros.
fn checksum(table: &[u8]) -> u32 {
    let (words, rest) = table.as_chunks::<4>();
    let mut last = [0; 4];
    last[..rest.len()].copy_from_slice(rest);
    words
        .iter()
        .chain(std::iter::once(&last))
        .fold(0, |sum, word| sum.wrapping_add(u32::from_be_bytes(*word)))
}

// endregion: --- Font file

// region:    --- Support

/// Reads `N` bytes of `data` at `offset`.
fn read<const N: usize>(data: &[u8], offset: usize) -> Result<[u8; N]> {
    data.get(offset..)
        .and_then(|rest| rest.first_chunk())
        .copied()
        .ok_or_else(cut_short)
}

fn read_u16(data: &[u8], offset: usize) -> Result<u16> {
    read(data, offset).map(u16::from_be_bytes)
}

fn read_u32(data: &[u8], offset: usize) -> Result<u32> {
    read(data, offset).map(u32::from_be_bytes)
}

/// A length or an offset as the 32 bits a font file stores it in.
fn be_len(len: usize) -> Result<u32> {
    u32::try_from(len).map_err(|_| too_large())
}

fn too_large() -> Error {
    Error::custom("the emoji font is larger than a font file can be")
}

fn cut_short() -> Error {
    Error::custom("the emoji font file is cut short")
}

// endregion: --- Support

// region:    --- Tests

#[cfg(test)]
mod tests {
    type Result<T> = core::result::Result<T, Box<dyn std::error::Error>>;

    use super::*;
    use crate::services::test_log::{Logged, logged_during};
    use crate::theme::materials::EMOJI_FONT_FAMILY;
    use gpui_kit::{FontFallbacks, FontWeight, TextRun, TextSystem, WindowTextSystem, font, px};
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const UI_FAMILY: &str = "Shell Sans";

    /// Regular, semibold, and bold: the weights shell text is drawn in.
    const WEIGHTS: [u16; 3] = [400, 600, 700];

    /// An emoji DejaVu Sans draws too, and one only the emoji fonts have.
    const GRIN: char = '😀';
    const ROCKET: char = '🚀';

    /// The copy is at most this many times the size of its font.
    const COPY_GROWTH: usize = 3;

    /// A font the copy cannot handle is rejected well within this time.
    const REJECTED_WITHIN: Duration = Duration::from_secs(1);

    // -- Text system

    #[test]
    fn test_theme_emoji_font_fallback_copy_draws_emoji_in_colour_at_every_weight() -> Result<()> {
        // -- Setup & Fixtures
        let text_system = text_system_with_monochrome_fonts()?;
        let font_file = TempPath::new("every-weight").with_font(&emoji_font()?)?;

        // -- Exec
        let loaded = crate::cli::load_emoji_fallback(&text_system, &[], Some(&font_file.0));

        // -- Check
        assert!(loaded);
        for weight in WEIGHTS {
            for emoji in [GRIN, ROCKET] {
                assert!(
                    draws_in_colour(&text_system, weight, emoji)?,
                    "{emoji} at weight {weight} should come from the colour font"
                );
            }
        }

        Ok(())
    }

    /// The defects `fallback_copy` answers. When this test fails, GPUI and
    /// cosmic-text pick the emoji font as it ships, and the copy can go.
    #[test]
    fn test_theme_emoji_font_fallback_copy_is_needed_for_font_as_shipped() -> Result<()> {
        // -- Setup & Fixtures
        let text_system = text_system_with_monochrome_fonts()?;

        // -- Exec
        text_system.add_fonts(vec![emoji_font()?.into()])?;

        // -- Check
        // GPUI drops the fallback, so DejaVu Sans comes first.
        assert!(!draws_in_colour(&text_system, 400, GRIN)?);
        // cosmic-text wants the exact weight, which Noto Emoji has.
        assert!(draws_in_colour(&text_system, 400, ROCKET)?);
        assert!(!draws_in_colour(&text_system, 600, ROCKET)?);
        assert!(!draws_in_colour(&text_system, 700, ROCKET)?);

        Ok(())
    }

    #[test]
    fn test_theme_emoji_font_fallback_copy_absent_leaves_monochrome_emoji() -> Result<()> {
        // -- Setup & Fixtures
        let text_system = text_system_with_monochrome_fonts()?;
        let missing = std::env::temp_dir().join("rshell-no-emoji-font.ttf");

        // -- Exec
        let loaded = crate::cli::load_emoji_fallback(&text_system, &[], Some(&missing));

        // -- Check
        assert!(!loaded);
        for weight in WEIGHTS {
            let glyph = emoji_glyph(&text_system, weight, GRIN)?;
            assert!(!glyph.is_emoji);
            assert_ne!(glyph.id.0, 0, "a monochrome font should draw the emoji");
        }

        Ok(())
    }

    /// Production has the installed font and its copy under one family
    /// name. Only the copy has the semibold and bold weights.
    #[test]
    fn test_theme_emoji_font_fallback_copy_beside_installed_font_draws_emoji_in_colour()
    -> Result<()> {
        // -- Setup & Fixtures
        let text_system = text_system_with_monochrome_fonts()?;
        text_system.add_fonts(vec![emoji_font()?.into()])?;
        let installed = text_system.all_font_names();
        assert!(installed.iter().any(|family| family == EMOJI_FONT_FAMILY));
        let font_file = TempPath::new("beside-installed").with_font(&emoji_font()?)?;

        // -- Exec
        let loaded = crate::cli::load_emoji_fallback(&text_system, &installed, Some(&font_file.0));

        // -- Check
        assert!(loaded);
        for weight in WEIGHTS {
            for emoji in [GRIN, ROCKET] {
                assert!(
                    draws_in_colour(&text_system, weight, emoji)?,
                    "{emoji} at weight {weight} should come from the copy"
                );
            }
        }

        Ok(())
    }

    /// Runs where `RSHELL_EMOJI_FONT` names the font, as the Nix shell and
    /// CI do. Elsewhere it says in the output of the test run that it was
    /// skipped.
    #[test]
    fn test_theme_emoji_font_fallback_copy_of_rshell_emoji_font_draws_in_colour() -> Result<()> {
        // -- Setup & Fixtures
        let Some(font_file) = std::env::var_os("RSHELL_EMOJI_FONT").map(PathBuf::from) else {
            say(
                "skipped test_theme_emoji_font_fallback_copy_of_rshell_emoji_font_draws_in_colour: \
                 RSHELL_EMOJI_FONT names no font file",
            );
            return Ok(());
        };
        let text_system = text_system_with_monochrome_fonts()?;

        // -- Exec
        let loaded = crate::cli::load_emoji_fallback(&text_system, &[], Some(&font_file));

        // -- Check
        assert!(loaded);
        for weight in WEIGHTS {
            for emoji in [GRIN, ROCKET] {
                assert!(
                    draws_in_colour(&text_system, weight, emoji)?,
                    "{emoji} at weight {weight} should come from the colour font"
                );
            }
        }

        Ok(())
    }

    // -- Font file

    #[test]
    fn test_theme_emoji_font_fallback_copy_changes_only_character_map_and_axis() -> Result<()> {
        // -- Setup & Fixtures
        let font = emoji_font()?;

        // -- Exec
        let copy = fallback_copy(&font)?;

        // -- Check
        let (version, original) = read_tables(&font)?;
        let (copy_version, copied) = read_tables(&copy)?;
        assert_eq!(copy_version, version);
        for table in original.iter().filter(|table| table.tag != *b"cmap") {
            let kept = copied.iter().find(|copy| copy.tag == table.tag);
            assert_eq!(kept.map(|copy| &copy.data), Some(&table.data));
        }
        let tags = |tables: &[Table<'_>]| tables.iter().map(|table| table.tag).collect::<Vec<_>>();
        let mut expected = tags(&original);
        expected.push(*b"fvar");
        expected.sort_unstable();
        assert_eq!(tags(&copied), expected);

        let axis = copied
            .iter()
            .find(|table| table.tag == *b"fvar")
            .ok_or("Should have a variations table")?;
        assert_eq!(read::<4>(&axis.data, 16)?, *b"wght");
        let fixed = |offset| read_u32(&axis.data, offset).map(|value| value >> 16);
        assert_eq!((fixed(20)?, fixed(24)?, fixed(28)?), (1, 400, 1000));

        Ok(())
    }

    #[test]
    fn test_theme_emoji_font_fallback_copy_maps_m_to_blank_glyph() -> Result<()> {
        // -- Setup & Fixtures
        let font = emoji_font()?;
        assert_eq!(glyph_of(&font, 'm')?, None);

        // -- Exec
        let copy = fallback_copy(&font)?;

        // -- Check
        assert_eq!(glyph_of(&copy, 'm')?, glyph_of(&font, ' ')?);
        for character in [' ', GRIN, ROCKET] {
            assert_eq!(glyph_of(&copy, character)?, glyph_of(&font, character)?);
        }

        Ok(())
    }

    #[test]
    fn test_theme_emoji_font_fallback_copy_of_copy_is_same_font() -> Result<()> {
        // -- Setup & Fixtures
        let copy = fallback_copy(&emoji_font()?)?;

        // -- Exec & Check
        assert_eq!(fallback_copy(&copy)?, copy);

        Ok(())
    }

    #[test]
    fn test_theme_emoji_font_fallback_copy_rejects_what_is_not_one_whole_font() -> Result<()> {
        // -- Setup & Fixtures
        let font = emoji_font()?;
        let mut collection = font.clone();
        collection[..4].copy_from_slice(b"ttcf");
        let cut_short = &font[..font.len() - 8];
        let (version, mut tables) = read_tables(&font)?;
        tables.retain(|table| table.tag != *b"cmap");
        let unmapped = write_tables(version, tables)?;

        // -- Exec & Check
        for (font, problem) in [
            (collection.as_slice(), "not a single TrueType"),
            (cut_short, "cut short"),
            (unmapped.as_slice(), "no character map"),
        ] {
            let error = rejection(font)?;
            assert!(error.contains(problem), "{error}");
        }

        Ok(())
    }

    // -- Untrusted font

    #[test]
    fn test_theme_emoji_font_fallback_copy_rejects_tables_that_span_the_file() -> Result<()> {
        // -- Setup & Fixtures
        // A copy of each of these tables would hold 4 GB in all.
        let font = font_with_tables_spanning_file(4094, 1 << 20)?;

        // -- Exec
        let error = rejection(&font)?;

        // -- Check
        assert!(error.contains("tables that overlap"), "{error}");

        Ok(())
    }

    #[test]
    fn test_theme_emoji_font_fallback_copy_rejects_subtables_that_overlap() -> Result<()> {
        // -- Setup & Fixtures
        // A copy of each of these subtables would hold 12 GB in all.
        let cmap = character_map_of_overlapping_subtables(u16::MAX, 16384)?;
        assert_eq!(cmap.len(), 1_769_468);
        let font = font_with_character_map(cmap)?;

        // -- Exec
        let error = rejection(&font)?;

        // -- Check
        assert!(error.contains("subtables that overlap"), "{error}");

        Ok(())
    }

    #[test]
    fn test_theme_emoji_font_fallback_copy_rejects_glyph_number_past_the_last() -> Result<()> {
        // -- Setup & Fixtures
        // The glyph of `m` in the first, and of the space in the second,
        // is past what 32 bits hold.
        let covers_m = vec![[0x20, 0x7E, u32::MAX]];
        let covers_space = vec![[0x10, 0x30, 0xFFFF_FFF0], [0x1F600, 0x1F600, 4]];

        for ranges in [covers_m, covers_space] {
            let cmap = character_map(&[(3, 10, 0)], &[ranges_subtable(&ranges)?])?;
            let font = font_with_character_map(cmap)?;

            // -- Exec
            let error = rejection(&font)?;

            // -- Check
            assert!(error.contains("glyph past the last one"), "{error}");
        }

        Ok(())
    }

    #[test]
    fn test_theme_emoji_font_fallback_copy_rejects_character_map_that_repeats_a_record()
    -> Result<()> {
        // -- Setup & Fixtures
        // 65,535 records that name one subtable, which maps `m` already.
        let ranges = (0..8000)
            .map(|index| [0x6D + 2 * index, 0x6D + 2 * index, 1])
            .collect::<Vec<_>>();
        let records = vec![(3, 10, 0); usize::from(u16::MAX)];
        let font = font_with_character_map(character_map(&records, &[ranges_subtable(&ranges)?])?)?;
        assert_eq!(font.len(), 620_328);

        // -- Exec
        let error = rejection(&font)?;

        // -- Check
        assert!(error.contains("repeats a record"), "{error}");

        Ok(())
    }

    #[test]
    fn test_theme_emoji_font_fallback_copy_reads_shared_subtable_once() -> Result<()> {
        // -- Setup & Fixtures
        // 65,535 records, each for another encoding, that name one subtable.
        let ranges = (0..8000)
            .map(|index| [0x1F600 + 2 * index, 0x1F600 + 2 * index, 1])
            .collect::<Vec<_>>();
        let records = (0..u16::MAX)
            .map(|encoding| (3, encoding, 0))
            .collect::<Vec<_>>();
        let font = font_with_character_map(character_map(&records, &[ranges_subtable(&ranges)?])?)?;

        // -- Exec
        let started = Instant::now();
        let copy = fallback_copy(&font)?;
        let taken = started.elapsed();

        // -- Check
        assert!(taken < REJECTED_WITHIN, "the copy took {taken:?}");
        assert!(copy.len() <= COPY_GROWTH * font.len());
        assert_eq!(glyph_of(&copy, 'm')?, Some(1));
        let (_, tables) = read_tables(&copy)?;
        let cmap = &tables.first().ok_or("Should have a character map")?.data;
        let (records, _) = cmap[CMAP_HEADER_LEN..].as_chunks::<CMAP_RECORD_LEN>();
        let subtable = read_u32(cmap, CMAP_HEADER_LEN + 4)?;
        let named = |record: &[u8; CMAP_RECORD_LEN]| read_u32(record, 4).ok() == Some(subtable);
        assert!(records.iter().take(usize::from(u16::MAX)).all(named));

        Ok(())
    }

    /// A few thousand changes to the fonts of these tests, the same in
    /// every run: none makes the copy panic or outgrow its bound.
    #[test]
    fn test_theme_emoji_font_fallback_copy_of_changed_fonts_stays_within_bounds() -> Result<()> {
        // -- Setup & Fixtures
        let shared = ranges_subtable(&[[0x20, 0x7E, 3], [0x1F600, 0x1F64F, 99]])?;
        let lone = ranges_subtable(&[[0x1F680, 0x1F6FF, 7]])?;
        let fonts = [
            emoji_font()?,
            fallback_copy(&emoji_font()?)?,
            font_with_character_map(character_map(
                &[(0, 4, 0), (3, 1, 1), (3, 10, 0)],
                &[shared, lone],
            )?)?,
        ];
        let mut random = Random(0x5EED_F047_E071_0F0E);
        let (mut copied, mut rejected) = (0, 0);

        // -- Exec & Check
        for change in 0..6000 {
            let mut font = fonts[random.below(fonts.len())].clone();
            random.change(&mut font);
            match fallback_copy(&font) {
                Ok(copy) => {
                    copied += 1;
                    assert!(
                        copy.len() <= COPY_GROWTH * font.len(),
                        "change {change}: a copy of {} bytes from {} bytes",
                        copy.len(),
                        font.len()
                    );
                }
                Err(_) => rejected += 1,
            }
        }
        assert!(copied > 1000, "{copied} fonts were copied");
        assert!(rejected > 1000, "{rejected} fonts were rejected");

        Ok(())
    }

    // -- Font file on disk

    #[test]
    fn test_theme_emoji_font_fallback_copy_of_file_refuses_directory() -> Result<()> {
        // -- Setup & Fixtures
        let directory = TempPath::new("directory");
        std::fs::create_dir(&directory.0)?;

        // -- Exec
        let (loaded, logged) = load_logged(&directory)?;

        // -- Check
        assert!(!loaded);
        assert_eq!(warning(&logged)?, "is not a regular file");

        Ok(())
    }

    /// Nothing writes to the pipe, so opening it would never return.
    #[test]
    fn test_theme_emoji_font_fallback_copy_of_file_refuses_pipe_without_opening_it() -> Result<()> {
        // -- Setup & Fixtures
        let pipe = TempPath::new("pipe");
        let mode = rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR;
        rustix::fs::mkfifoat(rustix::fs::CWD, &pipe.0, mode)?;

        // -- Exec
        let (loaded, logged) = load_logged(&pipe)?;

        // -- Check
        assert!(!loaded);
        assert_eq!(warning(&logged)?, "is not a regular file");

        Ok(())
    }

    /// A file that was read would be rejected for what it holds, which is
    /// no font, instead of for its size.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn test_theme_emoji_font_fallback_copy_of_file_refuses_oversized_file_without_reading_it()
    -> Result<()> {
        // -- Setup & Fixtures
        let sparse = TempPath::new("oversized");
        std::fs::File::create(&sparse.0)?.set_len(MAX_FILE_LEN + 1)?;

        // -- Exec
        let (loaded, logged) = load_logged(&sparse)?;

        // -- Check
        assert!(!loaded);
        assert_eq!(warning(&logged)?, "is larger than 64 MiB");

        Ok(())
    }

    #[test]
    fn test_theme_emoji_font_fallback_copy_of_file_skips_font_it_cannot_copy() -> Result<()> {
        // -- Setup & Fixtures
        let font = font_with_tables_spanning_file(4094, 1 << 20)?;
        let font_file = TempPath::new("spanning").with_font(&font)?;

        // -- Exec
        let (loaded, logged) = load_logged(&font_file)?;

        // -- Check
        assert!(!loaded);
        assert_eq!(warning(&logged)?, "the emoji font has tables that overlap");

        Ok(())
    }

    // -- Test Support

    /// A text system with the fonts of a setup that draws emoji in
    /// monochrome: a UI font in each weight, DejaVu Sans, which cosmic-text
    /// tries before any emoji font, and Noto Emoji in each weight.
    fn text_system_with_monochrome_fonts() -> Result<Arc<TextSystem>> {
        let mut fonts = Vec::new();
        for weight in WEIGHTS {
            fonts.push(font_file(UI_FAMILY, "ShellSans", weight, &['a', 'm'])?);
            fonts.push(font_file(
                "Noto Emoji",
                "NotoEmoji",
                weight,
                &[GRIN, ROCKET],
            )?);
        }
        for weight in [400, 700] {
            fonts.push(font_file(
                "DejaVu Sans",
                "DejaVuSans",
                weight,
                &['a', 'm', GRIN],
            )?);
        }
        let text_system = TextSystem::new(Arc::new(
            gpui_wgpu::CosmicTextSystem::new_without_system_fonts(UI_FAMILY),
        ));
        text_system.add_fonts(fonts.into_iter().map(Into::into).collect())?;
        Ok(Arc::new(text_system))
    }

    /// The emoji font as it ships: one weight, no Latin letters, and the
    /// name GPUI draws in colour. As in Noto Color Emoji, the space is glyph
    /// 3, which GPUI never draws from an emoji font.
    fn emoji_font() -> Result<Vec<u8>> {
        let characters = ['\0', '\r', ' ', GRIN, ROCKET];
        font_file(EMOJI_FONT_FAMILY, "NotoColorEmoji", 400, &characters)
    }

    /// Whether `emoji` in text of `weight` comes from the colour emoji font.
    fn draws_in_colour(text_system: &Arc<TextSystem>, weight: u16, emoji: char) -> Result<bool> {
        Ok(emoji_glyph(text_system, weight, emoji)?.is_emoji)
    }

    /// The glyph of `emoji` after a Latin letter, in UI text of `weight`
    /// that names the emoji family as its fallback, as `ui_font` does.
    fn emoji_glyph(
        text_system: &Arc<TextSystem>,
        weight: u16,
        emoji: char,
    ) -> Result<gpui_kit::ShapedGlyph> {
        let mut font = font(UI_FAMILY);
        font.weight = FontWeight(f32::from(weight));
        font.fallbacks = Some(FontFallbacks::from_fonts(vec![
            EMOJI_FONT_FAMILY.to_owned(),
        ]));
        let text = format!("a{emoji}");
        let run = TextRun {
            len: text.len(),
            font,
            color: gpui_kit::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = WindowTextSystem::new(Arc::clone(text_system)).layout_line(
            &text,
            px(14.),
            &[run],
            None,
        );
        let glyph = line
            .runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .find(|glyph| glyph.index == 1)
            .ok_or("Should shape the emoji")?;
        Ok(glyph.clone())
    }

    /// The glyph that the first character map of `font` gives `character`.
    fn glyph_of(font: &[u8], character: char) -> Result<Option<u32>> {
        let (_, tables) = read_tables(font)?;
        let cmap = tables
            .iter()
            .find(|table| table.tag == *b"cmap")
            .ok_or("Should have a character map")?;
        let offset = read_u32(&cmap.data, 8)? as usize;
        Ok(Ranges::read(&cmap.data, offset)?.glyph(character)?)
    }

    /// The message of the error that `fallback_copy` returns for `font`,
    /// which it must return within `REJECTED_WITHIN`.
    fn rejection(font: &[u8]) -> Result<String> {
        let started = Instant::now();
        let copy = fallback_copy(font);
        let taken = started.elapsed();
        assert!(taken < REJECTED_WITHIN, "the font took {taken:?}");
        Ok(copy.err().ok_or("Should reject the font")?.to_string())
    }

    /// Loads the emoji fallback from `path` into a text system that lacks
    /// the family. Returns whether the family can be used, and what the
    /// load logged.
    fn load_logged(path: &TempPath) -> Result<(bool, Vec<Logged>)> {
        let text_system = text_system_with_monochrome_fonts()?;
        Ok(logged_during(|| {
            crate::cli::load_emoji_fallback(&text_system, &[], Some(&path.0))
        }))
    }

    /// The reason in the one warning of `logged`: what follows the path of
    /// the font file, or all of it where it names no path.
    fn warning(logged: &[Logged]) -> Result<&str> {
        let [warning] = logged else {
            return Err(format!("Should log one warning, not {logged:?}").into());
        };
        assert_eq!(warning.level, log::Level::Warn);
        let reason = warning
            .text
            .strip_prefix("could not load the emoji font: ")
            .ok_or("Should say that the emoji font did not load")?;
        let temporary = std::env::temp_dir();
        Ok(match reason.strip_prefix(&*temporary.to_string_lossy()) {
            Some(path) => path.split_once(' ').ok_or("Should give a reason")?.1,
            None => reason,
        })
    }

    /// Writes `line` to the output of the test run. The test harness shows
    /// what a passing test prints only on request, so this goes around it:
    /// a skipped test says so in the output of the test run, which shows no
    /// log record.
    #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
    fn say(line: &str) {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "{line}");
    }

    /// The same numbers in every run, from a xorshift generator.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }

        /// A number below `limit`, or 0 when `limit` is 0.
        fn below(&mut self, limit: usize) -> usize {
            (self.next() % limit.max(1) as u64) as usize
        }

        /// A number that the copy computes with: an edge of what a field
        /// holds, a size near `len`, or an offset within `len`.
        fn field(&mut self, len: usize) -> u32 {
            const EDGES: [u32; 26] = [
                0,
                1,
                2,
                3,
                4,
                8,
                12,
                13,
                16,
                0x20,
                0x6C,
                0x6D,
                0x6E,
                0xFF,
                0x100,
                0xFFF,
                0x1000,
                0xFFFF,
                0x1_0000,
                0x000C_0000,
                0x7FFF_FFFF,
                0x8000_0000,
                0xFFFF_FF92,
                0xFFFF_FFF0,
                0xFFFF_FFFC,
                0xFFFF_FFFF,
            ];
            let len = len as u32;
            match self.below(4) {
                0 | 1 => EDGES[self.below(EDGES.len())],
                2 => len.wrapping_add(self.below(6) as u32).wrapping_sub(4),
                _ => self.below(len as usize + 64) as u32,
            }
        }

        /// Changes `font` in one to four places. A change sets a field of
        /// four or two bytes, flips a bit, cuts the file short, appends
        /// bytes, or copies some bytes over others.
        fn change(&mut self, font: &mut Vec<u8>) {
            for _ in 0..=self.below(4) {
                let len = font.len();
                let at = self.below(len);
                let field = self.field(len).to_be_bytes();
                match self.below(10) {
                    0..=3 => {
                        let at = at & !3;
                        if let Some(bytes) = font.get_mut(at..at + 4) {
                            bytes.copy_from_slice(&field);
                        }
                    }
                    4 | 5 => {
                        let at = at & !1;
                        if let Some(bytes) = font.get_mut(at..at + 2) {
                            bytes.copy_from_slice(&field[2..]);
                        }
                    }
                    6 | 7 => {
                        if let Some(byte) = font.get_mut(at) {
                            *byte ^= 1 << self.below(8);
                        }
                    }
                    8 => match self.below(2) {
                        0 => font.truncate(at),
                        _ => font.extend((0..self.below(64)).map(|_| field[3])),
                    },
                    _ => {
                        let run = self.below(32).min(len - at);
                        let to = self.below(len - run + 1);
                        font.copy_within(at..at + run, to);
                    }
                }
            }
        }
    }

    /// A path in the temporary directory, removed when dropped.
    struct TempPath(PathBuf);

    impl TempPath {
        /// The path for `name`. Nothing is there until a test puts it there.
        fn new(name: &str) -> Self {
            let file = format!("rshell-emoji-font-{name}-{}", std::process::id());
            Self(std::env::temp_dir().join(file))
        }

        /// Writes `font` to the path.
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
        fn with_font(self, font: &[u8]) -> Result<Self> {
            std::fs::write(&self.0, font)?;
            Ok(self)
        }
    }

    impl Drop for TempPath {
        #[expect(clippy::disallowed_methods, reason = "legacy: lane 8")]
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0).or_else(|_| std::fs::remove_dir(&self.0));
        }
    }

    /// A subtable of `ranges`.
    fn ranges_subtable(ranges: &[[u32; 3]]) -> Result<Vec<u8>> {
        let len = CMAP_RANGES_HEADER_LEN + ranges.len() * CMAP_RANGE_LEN;
        let mut subtable = Vec::with_capacity(len);
        subtable.extend(
            [CMAP_RANGES, 0]
                .iter()
                .flat_map(|field| field.to_be_bytes()),
        );
        subtable.extend(be_len(len)?.to_be_bytes());
        subtable.extend(0_u32.to_be_bytes());
        subtable.extend(be_len(ranges.len())?.to_be_bytes());
        subtable.extend(
            ranges
                .iter()
                .flatten()
                .flat_map(|value| value.to_be_bytes()),
        );
        Ok(subtable)
    }

    /// A character map whose `records` each name a platform, an encoding,
    /// and one of `subtables` by its place among them.
    fn character_map(records: &[(u16, u16, usize)], subtables: &[Vec<u8>]) -> Result<Vec<u8>> {
        let mut offset = CMAP_HEADER_LEN + records.len() * CMAP_RECORD_LEN;
        let mut offsets = Vec::new();
        for subtable in subtables {
            offsets.push(be_len(offset)?);
            offset += subtable.len();
        }

        let mut cmap = Vec::with_capacity(offset);
        cmap.extend(0_u16.to_be_bytes());
        cmap.extend(u16::try_from(records.len())?.to_be_bytes());
        for (platform, encoding, subtable) in records {
            let offset = offsets.get(*subtable).ok_or("Should name a subtable")?;
            cmap.extend(platform.to_be_bytes());
            cmap.extend(encoding.to_be_bytes());
            cmap.extend(offset.to_be_bytes());
        }
        cmap.extend(subtables.concat());
        Ok(cmap)
    }

    /// A character map of `records` records that each name a subtable of
    /// their own. A subtable starts every 16 bytes and counts `ranges`
    /// ranges in what follows it, so the subtables overlap. No range holds
    /// `m`, so each subtable would be copied.
    fn character_map_of_overlapping_subtables(records: u16, ranges: u32) -> Result<Vec<u8>> {
        let records = usize::from(records);
        let start = CMAP_HEADER_LEN + records * CMAP_RECORD_LEN;
        let mut cmap = Vec::new();
        cmap.extend(0_u16.to_be_bytes());
        cmap.extend(u16::try_from(records)?.to_be_bytes());
        for index in 0..records {
            cmap.extend([3_u16, 10].iter().flat_map(|field| field.to_be_bytes()));
            cmap.extend(be_len(start + index * CMAP_RANGES_HEADER_LEN)?.to_be_bytes());
        }
        // The header of a subtable: its format, a length, a language, and
        // the number of its ranges. Read as ranges, these start above `m`.
        let header = [
            u32::from(CMAP_RANGES) << 16,
            0x0001_0000,
            0x0001_0000,
            ranges,
        ];
        let headers = records + (ranges as usize * CMAP_RANGE_LEN).div_ceil(16) + 1;
        for _ in 0..headers {
            cmap.extend(header.iter().flat_map(|field| field.to_be_bytes()));
        }
        Ok(cmap)
    }

    /// A font file whose only table is the character map `cmap`.
    fn font_with_character_map(cmap: Vec<u8>) -> Result<Vec<u8>> {
        let tables = vec![Table {
            tag: *b"cmap",
            data: Cow::Owned(cmap),
        }];
        Ok(write_tables(SFNT_VERSIONS[0], tables)?)
    }

    /// A font file of `len` bytes with `count` tables: a small character
    /// map, and tables that each name the whole file as theirs.
    fn font_with_tables_spanning_file(count: u16, len: usize) -> Result<Vec<u8>> {
        let cmap = character_map(&[(3, 10, 0)], &[ranges_subtable(&[[0x20, 0x20, 3]])?])?;
        let directory_len = HEADER_LEN + usize::from(count) * RECORD_LEN;
        let record = |tag: &[u8], offset: usize, len: usize| -> Result<Vec<u8>> {
            let fields = [0, be_len(offset)?, be_len(len)?];
            let fields = fields.iter().flat_map(|field| field.to_be_bytes());
            Ok(tag.iter().copied().chain(fields).collect())
        };

        let mut font = Vec::with_capacity(len);
        font.extend(SFNT_VERSIONS[0].to_be_bytes());
        font.extend(count.to_be_bytes());
        font.extend([0; 6]);
        font.extend(record(b"cmap", directory_len, cmap.len())?);
        for index in 1..count {
            font.extend(record(format!("{index:04}").as_bytes(), 0, len)?);
        }
        font.extend(cmap);
        font.resize(len, 0);
        Ok(font)
    }

    /// Returns a font file with what the text system reads to choose a
    /// font: its names, its weight, and a glyph for each of `characters`.
    /// The glyphs have no outlines.
    fn font_file(
        family: &str,
        post_script_name: &str,
        weight: u16,
        characters: &[char],
    ) -> Result<Vec<u8>> {
        // Glyph 0 stands for a character the font lacks.
        let glyphs = u16::try_from(characters.len() + 1)?;
        let put = |table: &mut [u8], offset: usize, value: &[u8]| {
            table[offset..offset + value.len()].copy_from_slice(value);
        };

        // The version, the magic number, and the units of the em square.
        let mut head = vec![0; 54];
        put(&mut head, 0, &0x0001_0000_u32.to_be_bytes());
        put(&mut head, 12, &0x5F0F_3CF5_u32.to_be_bytes());
        put(&mut head, 18, &1000_u16.to_be_bytes());

        // The version, the ascent and descent, and the number of advances.
        let mut hhea = vec![0; 36];
        put(&mut hhea, 0, &0x0001_0000_u32.to_be_bytes());
        put(&mut hhea, 4, &800_i16.to_be_bytes());
        put(&mut hhea, 6, &(-200_i16).to_be_bytes());
        put(&mut hhea, 34, &glyphs.to_be_bytes());

        let mut maxp = vec![0; 32];
        put(&mut maxp, 0, &0x0001_0000_u32.to_be_bytes());
        put(&mut maxp, 4, &glyphs.to_be_bytes());

        // An advance and a left side bearing for each glyph.
        let hmtx = [600_u16, 0]
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .cycle()
            .take(4 * usize::from(glyphs))
            .collect::<Vec<_>>();

        // The weight class, and the width class of a normal width.
        let mut os2 = vec![0; 78];
        put(&mut os2, 4, &weight.to_be_bytes());
        put(&mut os2, 6, &5_u16.to_be_bytes());

        let mut post = vec![0; 32];
        put(&mut post, 0, &0x0003_0000_u32.to_be_bytes());

        // The family, the style, and the PostScript name, as Windows
        // Unicode strings in US English.
        let names = [(1_u16, family), (2, "Regular"), (6, post_script_name)];
        let mut records = Vec::new();
        let mut strings = Vec::new();
        for (id, name) in names {
            let string = name
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect::<Vec<_>>();
            let fields = [
                3,
                1,
                0x409,
                id,
                u16::try_from(string.len())?,
                u16::try_from(strings.len())?,
            ];
            records.extend(fields.iter().flat_map(|field| field.to_be_bytes()));
            strings.extend(string);
        }
        let mut name = Vec::new();
        let header = [0, u16::try_from(names.len())?, 6 + 12 * 3];
        name.extend(header.iter().flat_map(|field: &u16| field.to_be_bytes()));
        name.extend(records);
        name.extend(strings);

        // One subtable of ranges, for Windows with all of Unicode.
        let mut codes = characters
            .iter()
            .map(|ch| u32::from(*ch))
            .collect::<Vec<_>>();
        codes.sort_unstable();
        let ranges = codes
            .iter()
            .zip(1_u32..)
            .map(|(code, glyph)| [*code, *code, glyph])
            .collect::<Vec<_>>();
        let cmap = character_map(&[(3, 10, 0)], &[ranges_subtable(&ranges)?])?;

        let tables = [
            (*b"head", head),
            (*b"hhea", hhea),
            (*b"maxp", maxp),
            (*b"hmtx", hmtx),
            (*b"OS/2", os2),
            (*b"post", post),
            (*b"name", name),
            (*b"cmap", cmap),
        ]
        .into_iter()
        .map(|(tag, data)| Table {
            tag,
            data: Cow::Owned(data),
        })
        .collect();
        Ok(write_tables(SFNT_VERSIONS[0], tables)?)
    }
}

// endregion: --- Tests
