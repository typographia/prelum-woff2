//! The embedded font: the sfnt it is built in, and the WOFF2 it compresses to.
//!
//! The tests read the files back rather than trust the writer: a directory is
//! checked for order and alignment, a charstring is decoded to points and
//! compared with the Type1 outline it came from, and the compressed body is
//! decompressed and compared with the tables it was made of.

use prelum_type1::Type1;
use prelum_woff2::{allows, open_type, subset, Char};

/// The characters of some codes: for ASCII the two numbers are the same.
fn chars(codes: &[u32]) -> Vec<Char> {
    codes
        .iter()
        .map(|code| Char {
            code: *code,
            unicode: *code,
        })
        .collect()
}

fn cmr10() -> Option<Vec<u8>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../refs/engines/texlive-source/texk/dvipdfm-x/tests/cmr10.pfb");
    std::fs::read(path).ok()
}

fn font() -> Option<Type1> {
    cmr10().map(|program| Type1::parse(&program).expect("cmr10 parses"))
}

// ----------------------------------------------------------------
// Reading an sfnt back
// ----------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Entry {
    tag: [u8; 4],
    offset: usize,
    length: usize,
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([data[at], data[at + 1]])
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

fn directory(sfnt: &[u8]) -> Vec<Entry> {
    let count = usize::from(u16_at(sfnt, 4));
    (0..count)
        .map(|index| {
            let at = 12 + 16 * index;
            Entry {
                tag: [sfnt[at], sfnt[at + 1], sfnt[at + 2], sfnt[at + 3]],
                offset: u32_at(sfnt, at + 8) as usize,
                length: u32_at(sfnt, at + 12) as usize,
            }
        })
        .collect()
}

fn table<'a>(sfnt: &'a [u8], tag: &[u8; 4]) -> &'a [u8] {
    let entry = directory(sfnt)
        .into_iter()
        .find(|entry| &entry.tag == tag)
        .expect("the table is there");
    &sfnt[entry.offset..entry.offset + entry.length]
}

/// The check sum of a whole file: the sum of its big-endian words.
fn checksum(data: &[u8]) -> u32 {
    data.chunks(4).fold(0u32, |sum, chunk| {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

// ----------------------------------------------------------------
// Reading a CFF table back
// ----------------------------------------------------------------

/// A CFF INDEX at an offset: the objects, and where the next structure starts.
fn index(data: &[u8], at: usize) -> (Vec<&'_ [u8]>, usize) {
    let count = usize::from(u16_at(data, at));
    if count == 0 {
        return (Vec::new(), at + 2);
    }
    let size = usize::from(data[at + 2]);
    let mut offsets = Vec::with_capacity(count + 1);
    for index in 0..=count {
        let mut value = 0usize;
        for byte in &data[at + 3 + index * size..at + 3 + (index + 1) * size] {
            value = (value << 8) | usize::from(*byte);
        }
        offsets.push(value);
    }
    let base = at + 2 + (count + 1) * size;
    let objects = (0..count)
        .map(|index| &data[base + offsets[index]..base + offsets[index + 1]])
        .collect();
    (objects, base + offsets[count])
}

/// The last operand before an operator in a CFF dictionary.
fn operand(dict: &[u8], op: u8) -> Option<i32> {
    let mut operands: Vec<i32> = Vec::new();
    let mut at = 0;
    while at < dict.len() {
        let byte = dict[at];
        match byte {
            28 => {
                operands.push(i32::from(i16::from_be_bytes([dict[at + 1], dict[at + 2]])));
                at += 3;
            }
            29 => {
                operands.push(u32_at(dict, at + 1) as i32);
                at += 5;
            }
            32..=246 => {
                operands.push(i32::from(byte) - 139);
                at += 1;
            }
            247..=250 => {
                operands.push((i32::from(byte) - 247) * 256 + i32::from(dict[at + 1]) + 108);
                at += 2;
            }
            251..=254 => {
                operands.push(-(i32::from(byte) - 251) * 256 - i32::from(dict[at + 1]) - 108);
                at += 2;
            }
            _ => {
                if byte == op {
                    return operands.last().copied();
                }
                operands.clear();
                at += 1;
            }
        }
    }
    None
}

fn charstrings(cff: &[u8]) -> Vec<&'_ [u8]> {
    let (_, after_name) = index(cff, 4);
    let (top, _) = index(cff, after_name);
    let at = operand(top[0], 17).expect("the Top DICT has a CharStrings offset");
    index(cff, at as usize).0
}

/// A Type 2 charstring as points and a width: the pen, in the font's units.
fn decode(charstring: &[u8]) -> (Vec<(i32, i32)>, i32) {
    let mut points = Vec::new();
    let mut stack: Vec<i32> = Vec::new();
    let mut width = None;
    let (mut x, mut y) = (0, 0);
    let mut at = 0;
    while at < charstring.len() {
        let byte = charstring[at];
        match byte {
            28 => {
                stack.push(i32::from(i16::from_be_bytes([
                    charstring[at + 1],
                    charstring[at + 2],
                ])));
                at += 3;
            }
            32..=246 => {
                stack.push(i32::from(byte) - 139);
                at += 1;
            }
            247..=250 => {
                stack.push((i32::from(byte) - 247) * 256 + i32::from(charstring[at + 1]) + 108);
                at += 2;
            }
            251..=254 => {
                stack.push(-(i32::from(byte) - 251) * 256 - i32::from(charstring[at + 1]) - 108);
                at += 2;
            }
            255 => {
                stack.push((u32_at(charstring, at + 1) as i32) / 65_536);
                at += 5;
            }
            21 => {
                if stack.len() > 2 {
                    width = Some(stack.remove(0));
                }
                x += stack[0];
                y += stack[1];
                points.push((x, y));
                stack.clear();
                at += 1;
            }
            5 => {
                for pair in stack.chunks(2) {
                    x += pair[0];
                    y += pair[1];
                    points.push((x, y));
                }
                stack.clear();
                at += 1;
            }
            8 => {
                for curve in stack.chunks(6) {
                    x += curve[0];
                    y += curve[1];
                    points.push((x, y));
                    x += curve[2];
                    y += curve[3];
                    points.push((x, y));
                    x += curve[4];
                    y += curve[5];
                    points.push((x, y));
                }
                stack.clear();
                at += 1;
            }
            14 => {
                if stack.len() == 1 {
                    width = Some(stack[0]);
                }
                stack.clear();
                at += 1;
            }
            other => panic!("unexpected Type 2 operator {other}"),
        }
    }
    (points, width.unwrap_or(0))
}

// ----------------------------------------------------------------
// The other tables
// ----------------------------------------------------------------

fn num_glyphs(sfnt: &[u8]) -> usize {
    usize::from(u16_at(table(sfnt, b"maxp"), 4))
}

fn metrics(sfnt: &[u8], gid: usize) -> (u16, i16) {
    let hmtx = table(sfnt, b"hmtx");
    let at = 4 * gid;
    (
        u16_at(hmtx, at),
        i16::from_be_bytes([hmtx[at + 2], hmtx[at + 3]]),
    )
}

/// The glyph a character maps to, through a format 4 `cmap`.
fn gid_of(sfnt: &[u8], code: u16) -> Option<u16> {
    let cmap = table(sfnt, b"cmap");
    let at = u32_at(cmap, 8) as usize;
    let sub = &cmap[at..];
    let segments = usize::from(u16_at(sub, 6)) / 2;
    let ends = 14;
    let starts = ends + 2 * segments + 2;
    let deltas = starts + 2 * segments;
    let ranges = deltas + 2 * segments;
    for segment in 0..segments {
        let end = u16_at(sub, ends + 2 * segment);
        let start = u16_at(sub, starts + 2 * segment);
        if (start..=end).contains(&code) {
            let delta =
                i16::from_be_bytes([sub[deltas + 2 * segment], sub[deltas + 2 * segment + 1]]);
            let range = u16_at(sub, ranges + 2 * segment);
            assert_eq!(range, 0, "the writer emits no glyph id array");
            return Some(code.wrapping_add_signed(delta));
        }
    }
    None
}

// ----------------------------------------------------------------
// Reading a WOFF2 file back
// ----------------------------------------------------------------

fn base128(data: &[u8], at: &mut usize) -> u32 {
    let mut value = 0u32;
    loop {
        let byte = data[*at];
        *at += 1;
        value = (value << 7) | u32::from(byte & 0x7F);
        if byte & 0x80 == 0 {
            return value;
        }
    }
}

/// The directory's lengths, and where the compressed body starts.
fn woff2_directory(woff2: &[u8]) -> (Vec<(u8, u32)>, usize) {
    let count = usize::from(u16_at(woff2, 12));
    let mut at = 48;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let flags = woff2[at];
        at += 1;
        if flags & 0x3F == 63 {
            at += 4;
        }
        let length = base128(woff2, &mut at);
        entries.push((flags, length));
    }
    (entries, at)
}

fn decompress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut input = std::io::Cursor::new(data);
    brotli::BrotliDecompress(&mut input, &mut out).expect("the body decompresses");
    out
}

// ----------------------------------------------------------------
// The rules
// ----------------------------------------------------------------

#[test]
fn rule_success_the_subset_is_an_open_type_program() {
    let Some(font) = font() else { return };
    let sfnt = open_type(&font, b"cmr10", &chars(&[0x41, 0x42])).expect("builds");
    assert_eq!(&sfnt[..4], b"OTTO");
    let entries = directory(&sfnt);
    assert_eq!(
        entries.len(),
        9,
        "the font has every table a text font needs"
    );
    for pair in entries.windows(2) {
        assert!(pair[0].tag < pair[1].tag, "the directory is sorted by tag");
    }
    for entry in &entries {
        assert_eq!(entry.offset % 4, 0, "every table starts on a word");
        assert!(entry.offset + entry.length <= sfnt.len());
    }
}

#[test]
fn the_file_sums_to_the_magic() {
    let Some(font) = font() else { return };
    let sfnt = open_type(&font, b"cmr10", &chars(&[0x41])).expect("builds");
    assert_eq!(checksum(&sfnt), 0xB1B0_AFBA);
}

#[test]
fn rule_success_a_glyph_keeps_its_outline() {
    let Some(font) = font() else { return };
    let sfnt = open_type(&font, b"cmr10", &chars(&[0x41])).expect("builds");
    let gid = usize::from(gid_of(&sfnt, 0x41).expect("A is mapped"));
    let (points, width) = decode(charstrings(table(&sfnt, b"CFF "))[gid]);

    let outline = font.outline_units(0x41).expect("draws").expect("has A");
    let mut expected = Vec::new();
    for segment in &outline.segments {
        match *segment {
            prelum_type1::Segment::MoveTo(x, y) | prelum_type1::Segment::LineTo(x, y) => {
                expected.push((x, y));
            }
            prelum_type1::Segment::CurveTo(a, b, c, d, e, f) => {
                expected.push((a, b));
                expected.push((c, d));
                expected.push((e, f));
            }
            prelum_type1::Segment::Close => {}
        }
    }
    assert_eq!(points, expected);
    assert_eq!(width, outline.width);
}

#[test]
fn a_ligature_maps_to_its_character() {
    // Code 12 is not a character; U+FB01 is.  The cmap maps the character, so
    // a page that sets `fi` asks the font for the ligature by its own name.
    let Some(font) = font() else { return };
    let chars = [Char {
        code: 0x0C,
        unicode: 0xFB01,
    }];
    let sfnt = open_type(&font, b"cmr10", &chars).expect("builds");
    let gid = gid_of(&sfnt, 0xFB01).expect("the ligature is mapped");
    assert_eq!(gid_of(&sfnt, 0x0C), None, "the code is not a character");
    let outline = font.outline_units(0x0C).expect("draws").expect("has fi");
    assert_eq!(i32::from(metrics(&sfnt, usize::from(gid)).0), outline.width);
}

#[test]
fn rule_success_the_advance_is_the_glyphs_width() {
    let Some(font) = font() else { return };
    let sfnt = open_type(&font, b"cmr10", &chars(&[0x41])).expect("builds");
    let gid = usize::from(gid_of(&sfnt, 0x41).expect("A is mapped"));
    let outline = font.outline_units(0x41).expect("draws").expect("has A");
    let x_min = outline
        .segments
        .iter()
        .filter_map(|segment| match *segment {
            prelum_type1::Segment::MoveTo(x, _) | prelum_type1::Segment::LineTo(x, _) => Some(x),
            prelum_type1::Segment::CurveTo(a, ..) => Some(a),
            prelum_type1::Segment::Close => None,
        })
        .min()
        .expect("A has points");
    let (advance, lsb) = metrics(&sfnt, gid);
    assert_eq!(i32::from(advance), outline.width);
    assert_eq!(i32::from(lsb), x_min);
}

#[test]
fn rule_success_a_character_maps_to_its_glyph() {
    let Some(font) = font() else { return };
    let sfnt = open_type(&font, b"cmr10", &chars(&[0x41, 0x42])).expect("builds");
    for code in [0x41u16, 0x42] {
        let gid = gid_of(&sfnt, code).expect("the code is mapped");
        let (advance, _) = metrics(&sfnt, usize::from(gid));
        let outline = font
            .outline_units(u32::from(code))
            .expect("draws")
            .expect("has a glyph");
        assert_eq!(i32::from(advance), outline.width);
    }
    assert_eq!(
        gid_of(&sfnt, 0x5A),
        None,
        "a code outside the subset is not mapped"
    );
}

#[test]
fn rule_success_only_the_used_glyphs_are_embedded() {
    let Some(font) = font() else { return };
    let sfnt = open_type(&font, b"cmr10", &chars(&[0x41, 0x42, 0x41, 0x41])).expect("builds");
    assert_eq!(num_glyphs(&sfnt), 3, ".notdef, A and B");
    assert_eq!(charstrings(table(&sfnt, b"CFF ")).len(), 3);
}

#[test]
fn rule_success_the_body_is_one_brotli_stream() {
    let Some(font) = font() else { return };
    let chars = chars(&[0x41, 0x42]);
    let sfnt = open_type(&font, b"cmr10", &chars).expect("builds");
    let woff2 = subset(&font, b"cmr10", &chars).expect("compresses");

    assert_eq!(&woff2[..4], b"wOF2");
    assert_eq!(&woff2[4..8], b"OTTO");
    assert_eq!(u32_at(&woff2, 8) as usize, woff2.len());
    assert_eq!(u32_at(&woff2, 16) as usize, sfnt.len());

    let (entries, body_at) = woff2_directory(&woff2);
    let entries_len = entries.len();
    assert_eq!(entries_len, directory(&sfnt).len());
    let compressed = &woff2[body_at..];
    assert_eq!(u32_at(&woff2, 20) as usize, compressed.len());

    let body = decompress(compressed);
    let expected: Vec<u8> = directory(&sfnt)
        .into_iter()
        .flat_map(|entry| sfnt[entry.offset..entry.offset + entry.length].to_vec())
        .collect();
    assert_eq!(body, expected);
    let declared: u32 = entries.iter().map(|(_, length)| *length).sum();
    assert_eq!(declared as usize, body.len());
}

#[test]
fn rule_success_a_restricted_font_is_not_embedded() {
    let Some(program) = cmr10() else { return };
    let font = Type1::parse(&program).expect("parses");
    let sfnt = open_type(&font, b"cmr10", &chars(&[0x41])).expect("builds");
    assert!(allows(&sfnt), "a font this crate builds is unrestricted");
    assert!(allows(&program), "a Type1 program has no OS/2 to read");

    let mut restricted = sfnt.clone();
    let os2 = directory(&sfnt)
        .into_iter()
        .find(|entry| &entry.tag == b"OS/2")
        .expect("the font has an OS/2")
        .offset;
    restricted[os2 + 8..os2 + 10].copy_from_slice(&2u16.to_be_bytes());
    assert!(!allows(&restricted), "fsType bit 1 forbids embedding");
}

#[test]
fn rule_success_a_subset_is_deterministic_and_order_independent() {
    let Some(font) = font() else { return };
    let one = subset(&font, b"cmr10", &chars(&[0x41, 0x42, 0x41])).expect("compresses");
    let two = subset(&font, b"cmr10", &chars(&[0x42, 0x41])).expect("compresses");
    let again = subset(&font, b"cmr10", &chars(&[0x41, 0x42])).expect("compresses");
    assert_eq!(one, two);
    assert_eq!(one, again);
}

fn gid_of_format12(cmap: &[u8], code: u32) -> Option<u16> {
    let count = usize::from(u16_at(cmap, 2));
    for index in 0..count {
        let record = 4 + 8 * index;
        if u16_at(cmap, record) == 3 && u16_at(cmap, record + 2) == 10 {
            let at = u32_at(cmap, record + 4) as usize;
            let sub = &cmap[at..];
            assert_eq!(u16_at(sub, 0), 12);
            let groups = u32_at(sub, 12) as usize;
            for group in 0..groups {
                let entry = 16 + 12 * group;
                let start = u32_at(sub, entry);
                let end = u32_at(sub, entry + 4);
                if (start..=end).contains(&code) {
                    let glyph = u32_at(sub, entry + 8) + (code - start);
                    return u16::try_from(glyph).ok();
                }
            }
            return None;
        }
    }
    None
}

#[test]
fn a_non_bmp_character_is_in_a_format_12_cmap() {
    let Some(font) = font() else { return };
    let chars = [
        Char {
            code: 0x41,
            unicode: 0x41,
        },
        Char {
            code: 0x42,
            unicode: 0x1F600,
        },
    ];
    let sfnt = open_type(&font, b"cmr10", &chars).expect("builds");
    let cmap = table(&sfnt, b"cmap");
    assert_eq!(u16_at(cmap, 2), 2, "BMP and full-repertoire subtables");
    assert_eq!(gid_of(&sfnt, 0x41), Some(1));
    assert_eq!(gid_of_format12(cmap, 0x41), Some(1));
    assert_eq!(gid_of_format12(cmap, 0x1F600), Some(2));
    assert_eq!(gid_of_format12(cmap, 0x1F601), None);

    let woff2 = subset(&font, b"cmr10", &chars).expect("compresses");
    let (entries, body_at) = woff2_directory(&woff2);
    assert_eq!(entries.len(), directory(&sfnt).len());
    let body = decompress(&woff2[body_at..]);
    assert_eq!(
        body.len(),
        entries.iter().map(|(_, len)| *len as usize).sum::<usize>()
    );
}

#[test]
fn a_subset_is_order_independent_when_a_code_has_unicode_aliases() {
    let Some(font) = font() else { return };
    let first = [
        Char {
            code: 0x41,
            unicode: 0x41,
        },
        Char {
            code: 0x41,
            unicode: 0x0391,
        },
    ];
    let second = [first[1], first[0]];
    let one = subset(&font, b"cmr10", &first).expect("compresses");
    let two = subset(&font, b"cmr10", &second).expect("compresses");
    assert_eq!(one, two);

    let sfnt = open_type(&font, b"cmr10", &first).expect("builds");
    let cmap = table(&sfnt, b"cmap");
    assert_eq!(gid_of(&sfnt, 0x41), Some(1));
    assert_eq!(gid_of(&sfnt, 0x0391), Some(1), "the alias maps too");
    assert_eq!(gid_of_format12(cmap, 0x41), None, "BMP only needs format 4");
}
