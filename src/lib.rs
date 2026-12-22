//! The embedded font: a Type1 program as an OpenType/CFF subset, compressed
//! to WOFF2.
//!
//! A TFM says how wide a glyph is and a Type1 program says what it looks like,
//! but neither is something a browser can use.  This crate writes the third
//! thing: an OpenType font, which is a container a renderer reads, and then
//! compresses it to WOFF2, which is the only format worth carrying inside an
//! SVG data URI.
//!
//! The subset is what a page needs, not the whole font: `.notdef` and the
//! glyphs the page actually sets.  A page of text asks for a hundred glyphs
//! at most, and a subset that holds them is a tenth of the program.
//!
//! The shapes are the Type1 charstrings rewritten as Type 2 charstrings, in
//! the font's own units.  No size is applied: a font program is size-free, and
//! the size the document chose lives in the scene.
//!
//! Reference: `docs/07-spec.md` 8.2, which is where embedding is required and
//! where the `OS/2.fsType` restriction comes from.

mod cff;
mod sfnt;
mod woff2;

use core::fmt;
use std::collections::BTreeMap;

use prelum_type1::{Path, Type1};

/// The em every subset is built in.
///
/// OpenType's `unitsPerEm` and CFF's default `FontMatrix` agree on a thousand
/// units to the em, so a program in any other units is scaled into these.
pub const EM: i32 = 1000;

/// Why a subset could not be built.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Error {
    /// The font program does not encode a code the subset was asked for.
    NoGlyph {
        /// The code with no glyph.
        code: u32,
    },
    /// The font program could not draw a glyph.
    Outline(prelum_type1::Error),
    /// The tables did not compress.
    Compress,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NoGlyph { code } => write!(f, "the font does not encode character {code}"),
            Error::Outline(error) => write!(f, "the font program failed: {error}"),
            Error::Compress => f.write_str("the font does not compress"),
        }
    }
}

impl std::error::Error for Error {}

impl From<prelum_type1::Error> for Error {
    fn from(error: prelum_type1::Error) -> Error {
        Error::Outline(error)
    }
}

/// One character of a subset: the code the page sets, and what it stands for.
///
/// The two are not the same number, and the difference is the point: a code is
/// a slot in the font's encoding, and the character is what a reader sees.
/// Code 12 is the `fi` ligature, whose character is U+FB01.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Char {
    /// The font code the page sets.
    pub code: u32,
    /// The character it stands for.
    pub unicode: u32,
}

/// One glyph of a subset.
pub(crate) struct Glyph {
    /// The glyph name, which is the charset's string.
    pub name: Box<[u8]>,
    /// The characters that reach it; more than one when two codes name it.
    pub unicodes: Vec<u32>,
    /// The outline in the em's units.
    pub path: Path,
}

/// Whether a font program may be embedded in the output.
///
/// `OS/2.fsType` bit 1 marks a font as restricted, and a restricted font is
/// never embedded: it is a licence violation, and it is the one licence
/// question that emitting text adds.  A Type1 program has no `OS/2` table, so
/// it carries no restriction a machine can read, and it is allowed.
#[must_use]
pub fn allows(program: &[u8]) -> bool {
    match fs_type(program) {
        Some(fs_type) => fs_type & 0x0002 == 0,
        None => true,
    }
}

/// The embedding bits of an sfnt, if the program is one.
fn fs_type(program: &[u8]) -> Option<u16> {
    let version = program.get(..4)?;
    if version != b"\x00\x01\x00\x00"
        && version != b"OTTO"
        && version != b"true"
        && version != b"typ1"
    {
        return None;
    }
    let count = u16::from_be_bytes(program.get(4..6)?.try_into().ok()?);
    for index in 0..usize::from(count) {
        let at = 12 + 16 * index;
        let entry = program.get(at..at + 16)?;
        if entry.get(..4)? == b"OS/2" {
            let offset = u32::from_be_bytes(entry.get(8..12)?.try_into().ok()?) as usize;
            let length = u32::from_be_bytes(entry.get(12..16)?.try_into().ok()?) as usize;
            if length < 10 {
                return None;
            }
            let table = program.get(offset..offset.checked_add(length)?)?;
            return Some(u16::from_be_bytes(table.get(8..10)?.try_into().ok()?));
        }
    }
    None
}

/// A subset of a font program as WOFF2: `.notdef` and the characters asked
/// for.
///
/// The characters are the ones the page sets.  A code the program does not
/// encode is an error, not a gap: the page would draw a character the font
/// has no shape for, at a width the layout chose for a shape it does.
///
/// # Errors
///
/// Fails when a code has no glyph, when a charstring uses an operator the
/// interpreter does not implement, or when the tables do not compress.
pub fn subset(font: &Type1, name: &[u8], chars: &[Char]) -> Result<Vec<u8>, Error> {
    let (tables, sfnt) = program(font, name, chars)?;
    woff2::compress(&tables, sfnt.len())
}

/// The same subset as an OpenType font, uncompressed.
///
/// This is what `subset` compresses, and what a test can read table by table.
///
/// # Errors
///
/// Fails when a code has no glyph or when a charstring uses an operator the
/// interpreter does not implement.
pub fn open_type(font: &Type1, name: &[u8], chars: &[Char]) -> Result<Vec<u8>, Error> {
    Ok(program(font, name, chars)?.1)
}

/// The tables and the file they make, the tables left in directory order.
fn program(
    font: &Type1,
    name: &[u8],
    chars: &[Char],
) -> Result<(Vec<sfnt::Table>, Vec<u8>), Error> {
    let glyphs = collect(font, chars)?;
    let mut tables = sfnt::tables(&glyphs, name);
    let file = sfnt::build(&mut tables);
    Ok((tables, file))
}

/// `.notdef` and one glyph per distinct name among the characters.
fn collect(font: &Type1, chars: &[Char]) -> Result<Vec<Glyph>, Error> {
    let mut glyphs = vec![Glyph {
        name: Box::from(&b".notdef"[..]),
        unicodes: Vec::new(),
        path: Path::default(),
    }];
    let mut ordered = chars.to_vec();
    ordered.sort_unstable_by_key(|ch| (ch.code, ch.unicode));
    let mut taken: BTreeMap<&[u8], usize> = BTreeMap::new();
    for ch in ordered {
        let code = ch.code;
        let Some(name) = font.glyph_name(code) else {
            return Err(Error::NoGlyph { code });
        };
        if let Some(&index) = taken.get(&name) {
            let glyph = &mut glyphs[index];
            if !glyph.unicodes.contains(&ch.unicode) {
                glyph.unicodes.push(ch.unicode);
            }
            continue;
        }
        let outline = font.outline_units(code)?.ok_or(Error::NoGlyph { code })?;
        let index = glyphs.len();
        glyphs.push(Glyph {
            name: name.into(),
            unicodes: vec![ch.unicode],
            path: outline.at(EM, font.units_per_em()),
        });
        taken.insert(name, index);
    }
    Ok(glyphs)
}
