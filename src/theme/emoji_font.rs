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

use crate::{Error, Result};
use std::borrow::Cow;

/// The size of the header that starts a font file.
const HEADER_LEN: usize = 12;

/// The size of one record in the table directory after the header.
const RECORD_LEN: usize = 16;

/// The versions a single font starts with: TrueType outlines, the same on
/// old Apple systems (`true`), and CFF outlines (`OTTO`). A collection or a
/// compressed font starts with none of them.
const SFNT_VERSIONS: [u32; 3] = [0x0001_0000, 0x7472_7565, 0x4F54_544F];

/// The character map format that covers all of Unicode in ranges, and the
/// sizes of its header and of one range.
const CMAP_RANGES: u16 = 12;
const CMAP_RANGES_HEADER_LEN: usize = 16;
const CMAP_RANGE_LEN: usize = 12;

/// One range of a character map: its first and last character, and the glyph
/// of the first. The characters after it take the glyphs after that one.
type Range = [u32; 3];

/// The name the weight axis points to. OpenType wants a font-specific name
/// number, above 255, and nothing in the text system reads the name.
const AXIS_NAME: u16 = 256;

// region:    --- Fallback copy

/// Returns a copy of the emoji `font` that GPUI keeps as a font fallback and
/// that cosmic-text picks for text of every weight.
///
/// `font` is the content of one TrueType or OpenType file, not a collection.
/// The copy is for the text system only, which checks no checksum: the
/// whole-file checksum in its `head` table is the original's.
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
    let records = usize::from(read_u16(cmap, 2)?);
    let mut mapped = cmap.to_vec();
    let mut moved: Vec<(u32, u32)> = Vec::new();
    let mut covers_unicode = false;

    for record in (0..records).map(|index| 4 + index * 8) {
        let offset = read_u32(cmap, record + 4)?;
        if read_u16(cmap, offset as usize)? != CMAP_RANGES {
            continue;
        }
        covers_unicode = true;
        let new_offset = match moved.iter().find(|(old, _)| *old == offset) {
            Some(&(_, new)) => new,
            None => {
                let Some(subtable) = ranges_with_latin_m(cmap, offset as usize)? else {
                    continue;
                };
                mapped.resize(mapped.len().next_multiple_of(4), 0);
                let new = be_len(mapped.len())?;
                mapped.extend(subtable);
                moved.push((offset, new));
                new
            }
        };
        mapped[record + 4..record + 8].copy_from_slice(&new_offset.to_be_bytes());
    }

    if !covers_unicode {
        return Err(Error::custom(
            "the emoji font has no character map that covers all of Unicode",
        ));
    }
    Ok(mapped)
}

/// Returns the subtable of ranges at `offset` in `cmap` with a range that
/// maps `m`, or `None` when the subtable maps `m` already.
///
/// `m` gets the glyph of the space, which is blank, so that the letter draws
/// nothing if text ever takes it from this font.
fn ranges_with_latin_m(cmap: &[u8], offset: usize) -> Result<Option<Vec<u8>>> {
    let mut ranges = read_ranges(cmap, offset)?;
    if glyph(&ranges, 'm').is_some() {
        return Ok(None);
    }
    let blank = glyph(&ranges, ' ').unwrap_or(1);
    let m = u32::from('m');
    let at = ranges.partition_point(|[first, ..]| *first < m);
    ranges.insert(at, [m, m, blank]);

    let len = CMAP_RANGES_HEADER_LEN + ranges.len() * CMAP_RANGE_LEN;
    let mut subtable = Vec::with_capacity(len);
    subtable.extend(CMAP_RANGES.to_be_bytes());
    subtable.extend(0_u16.to_be_bytes());
    subtable.extend(be_len(len)?.to_be_bytes());
    // The language field, which a Unicode subtable leaves at zero.
    subtable.extend(read::<4>(cmap, offset + 8)?);
    subtable.extend(be_len(ranges.len())?.to_be_bytes());
    subtable.extend(
        ranges
            .iter()
            .flatten()
            .flat_map(|value| value.to_be_bytes()),
    );
    Ok(Some(subtable))
}

/// Reads the ranges of the subtable at `offset` in `cmap`.
fn read_ranges(cmap: &[u8], offset: usize) -> Result<Vec<Range>> {
    let count = read_u32(cmap, offset + 12)? as usize;
    (0..count)
        .map(|index| {
            let range = offset + CMAP_RANGES_HEADER_LEN + index * CMAP_RANGE_LEN;
            Ok([
                read_u32(cmap, range)?,
                read_u32(cmap, range + 4)?,
                read_u32(cmap, range + 8)?,
            ])
        })
        .collect()
}

/// The glyph that `ranges` map `character` to.
fn glyph(ranges: &[Range], character: char) -> Option<u32> {
    let code = u32::from(character);
    ranges
        .iter()
        .find(|[first, last, _]| (*first..=*last).contains(&code))
        .map(|[first, _, glyph]| glyph + (code - first))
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
    let tables = (0..count)
        .map(|index| {
            let record = HEADER_LEN + index * RECORD_LEN;
            let offset = read_u32(font, record + 8)? as usize;
            let len = read_u32(font, record + 12)? as usize;
            let data = offset
                .checked_add(len)
                .and_then(|end| font.get(offset..end))
                .ok_or_else(cut_short)?;
            Ok(Table {
                tag: read(font, record)?,
                data: Cow::Borrowed(data),
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok((version, tables))
}

/// Writes a font file of `version` that holds `tables`, in the order of
/// their tags and each padded to four bytes, as OpenType asks.
fn write_tables(version: u32, mut tables: Vec<Table<'_>>) -> Result<Vec<u8>> {
    tables.sort_by_key(|table| table.tag);
    // The directory names its own size in 16-bit fields.
    let count = u16::try_from(tables.len())
        .ok()
        .filter(|count| *count < 0x1000)
        .ok_or_else(|| Error::custom("the emoji font has too many tables"))?;
    let directory_len = HEADER_LEN + tables.len() * RECORD_LEN;
    let padded = |table: &Table<'_>| table.data.len().next_multiple_of(4);
    let len = directory_len + tables.iter().map(padded).sum::<usize>();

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
    u32::try_from(len)
        .map_err(|_| Error::custom("the emoji font is larger than a font file can be"))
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
    use crate::theme::materials::EMOJI_FONT_FAMILY;
    use gpui_kit::{FontFallbacks, FontWeight, TextRun, TextSystem, WindowTextSystem, font, px};
    use std::path::PathBuf;
    use std::sync::Arc;

    const UI_FAMILY: &str = "Shell Sans";

    /// Regular, semibold, and bold: the weights shell text is drawn in.
    const WEIGHTS: [u16; 3] = [400, 600, 700];

    /// An emoji DejaVu Sans draws too, and one only the emoji fonts have.
    const GRIN: char = '😀';
    const ROCKET: char = '🚀';

    // -- Text system

    #[test]
    fn test_theme_emoji_font_fallback_copy_draws_emoji_in_colour_at_every_weight() -> Result<()> {
        // -- Setup & Fixtures
        let text_system = text_system_with_monochrome_fonts()?;
        let font_file = FontFile::new("every-weight", &emoji_font()?)?;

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

    /// Runs where `RSHELL_EMOJI_FONT` names the font, as the Nix shell and
    /// CI do.
    #[test]
    fn test_theme_emoji_font_fallback_copy_of_rshell_emoji_font_draws_in_colour() -> Result<()> {
        // -- Setup & Fixtures
        let Some(font_file) = std::env::var_os("RSHELL_EMOJI_FONT").map(PathBuf::from) else {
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
            let error = fallback_copy(font).err().ok_or("Should reject the font")?;
            assert!(error.to_string().contains(problem), "{error}");
        }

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
        Ok(glyph(&read_ranges(&cmap.data, offset)?, character))
    }

    /// A font file in the temporary directory, removed when dropped.
    struct FontFile(PathBuf);

    impl FontFile {
        fn new(name: &str, font: &[u8]) -> Result<Self> {
            let file = format!("rshell-emoji-font-{name}-{}.ttf", std::process::id());
            let path = std::env::temp_dir().join(file);
            std::fs::write(&path, font)?;
            Ok(Self(path))
        }
    }

    impl Drop for FontFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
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
        let mut cmap = Vec::new();
        cmap.extend(
            [0_u16, 1, 3, 10]
                .iter()
                .flat_map(|field| field.to_be_bytes()),
        );
        cmap.extend(12_u32.to_be_bytes());
        cmap.extend(
            [CMAP_RANGES, 0]
                .iter()
                .flat_map(|field| field.to_be_bytes()),
        );
        let len = CMAP_RANGES_HEADER_LEN + codes.len() * CMAP_RANGE_LEN;
        cmap.extend(be_len(len)?.to_be_bytes());
        cmap.extend(0_u32.to_be_bytes());
        cmap.extend(be_len(codes.len())?.to_be_bytes());
        for (code, glyph) in codes.iter().zip(1_u32..) {
            cmap.extend(
                [*code, *code, glyph]
                    .iter()
                    .flat_map(|value| value.to_be_bytes()),
            );
        }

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
