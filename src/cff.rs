//! The `CFF ` table: charstrings, the charset, and the dictionaries.
//!
//! A CFF font is a header, five INDEXes and two dictionaries.  The Top DICT
//! holds the offsets of everything else, so the table is written in one pass:
//! every offset is the five-byte form, which makes the dictionary the same size
//! whatever the values turn out to be.

use crate::Glyph;
use prelum_type1::Segment;

/// The first string identifier a font can use for its own names.
const CUSTOM_SID: u16 = 391;

/// Write the table for these glyphs, `.notdef` first.
pub(crate) fn build(glyphs: &[Glyph], name: &[u8]) -> Vec<u8> {
    let names: Vec<&[u8]> = glyphs.iter().skip(1).map(|g| g.name.as_ref()).collect();
    let charstrings: Vec<Vec<u8>> = glyphs.iter().map(charstring).collect();
    let charstring_refs: Vec<&[u8]> = charstrings.iter().map(Vec::as_slice).collect();

    let name_index = index(&[name]);
    // The dictionary is the same size whatever its offsets are, so its size is
    // known before they are, and the offsets can be computed in one pass.
    let top_index = index(&[&top_dict(glyphs, 0, 0, 0, 0)]);
    let string_index = index(&names);
    let global_subrs: [u8; 2] = [0, 0];
    let charset = charset(names.len());
    let encoding: [u8; 2] = [0, 0];
    let charstrings_index = index(&charstring_refs);
    let private = private_dict();

    let charset_at = 4 + name_index.len() + top_index.len() + string_index.len() + 2;
    let encoding_at = charset_at + charset.len();
    let charstrings_at = encoding_at + encoding.len();
    let private_at = charstrings_at + charstrings_index.len();

    let top_index = index(&[&top_dict(
        glyphs,
        charset_at as i32,
        encoding_at as i32,
        charstrings_at as i32,
        private_at as i32,
    )]);

    let mut out = Vec::with_capacity(private_at + private.len());
    out.extend_from_slice(&[1, 0, 4, 4]);
    out.extend_from_slice(&name_index);
    out.extend_from_slice(&top_index);
    out.extend_from_slice(&string_index);
    out.extend_from_slice(&global_subrs);
    out.extend_from_slice(&charset);
    out.extend_from_slice(&encoding);
    out.extend_from_slice(&charstrings_index);
    out.extend_from_slice(&private);
    debug_assert_eq!(out.len(), private_at + private.len());
    out
}

/// The Top DICT: the bounding box, and where the other structures are.
///
/// Every number is the five-byte form, so this is fifty bytes whatever the
/// offsets are.
fn top_dict(
    glyphs: &[Glyph],
    charset: i32,
    encoding: i32,
    charstrings: i32,
    private: i32,
) -> Vec<u8> {
    let (x_min, y_min, x_max, y_max) = bounds(glyphs);
    let mut out = Vec::with_capacity(50);
    for value in [x_min, y_min, x_max, y_max] {
        big(&mut out, value);
    }
    out.push(5);
    big(&mut out, charset);
    out.push(15);
    big(&mut out, encoding);
    out.push(16);
    big(&mut out, charstrings);
    out.push(17);
    big(&mut out, 4);
    big(&mut out, private);
    out.push(18);
    out
}

/// `defaultWidthX 0 def` and `nominalWidthX 0 def`: every charstring carries
/// its own width.
fn private_dict() -> Vec<u8> {
    vec![139, 20, 139, 21]
}

/// A charset in format 0: one string identifier per glyph after `.notdef`.
fn charset(count: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + 2 * count);
    out.push(0);
    for glyph in 0..count {
        let sid = CUSTOM_SID + glyph as u16;
        out.extend_from_slice(&sid.to_be_bytes());
    }
    out
}

/// A CFF INDEX: a count, an offset size, the offsets, then the objects.
fn index(objects: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(objects.len() as u16).to_be_bytes());
    if objects.is_empty() {
        return out;
    }
    let mut offsets = vec![1u32];
    for object in objects {
        let last = offsets[offsets.len() - 1];
        offsets.push(last + object.len() as u32);
    }
    let end = offsets[offsets.len() - 1];
    let size = if end < 0x100 {
        1
    } else if end < 0x1_0000 {
        2
    } else if end < 0x100_0000 {
        3
    } else {
        4
    };
    out.push(size);
    for offset in offsets {
        out.extend_from_slice(&offset.to_be_bytes()[4 - size as usize..]);
    }
    for object in objects {
        out.extend_from_slice(object);
    }
    out
}

/// One glyph as a Type 2 charstring.
///
/// The width comes first, then the pen: `rmoveto` starts a contour, `rlineto`
/// and `rrcurveto` draw, and `endchar` closes the last one, which is why a
/// Type 1 `closepath` has nothing to write.
fn charstring(glyph: &Glyph) -> Vec<u8> {
    let mut out = Vec::new();
    number(&mut out, glyph.path.width);
    let (mut x, mut y) = (0, 0);
    for segment in &glyph.path.segments {
        match *segment {
            Segment::MoveTo(to_x, to_y) => {
                number(&mut out, to_x - x);
                number(&mut out, to_y - y);
                out.push(21);
                x = to_x;
                y = to_y;
            }
            Segment::LineTo(to_x, to_y) => {
                number(&mut out, to_x - x);
                number(&mut out, to_y - y);
                out.push(5);
                x = to_x;
                y = to_y;
            }
            Segment::CurveTo(a, b, c, d, e, f) => {
                number(&mut out, a - x);
                number(&mut out, b - y);
                number(&mut out, c - a);
                number(&mut out, d - b);
                number(&mut out, e - c);
                number(&mut out, f - d);
                out.push(8);
                x = e;
                y = f;
            }
            Segment::Close => {}
        }
    }
    out.push(14);
    out
}

/// A charstring number: 32..246 for the small values, 247..254 for the next
/// range, 28 for a 16-bit integer and 255 for 16.16 fixed point.
fn number(out: &mut Vec<u8>, value: i32) {
    if (-107..=107).contains(&value) {
        out.push((value + 139) as u8);
    } else if (108..=1131).contains(&value) {
        let rest = value - 108;
        out.push((247 + rest / 256) as u8);
        out.push((rest % 256) as u8);
    } else if (-1131..=-108).contains(&value) {
        let rest = -value - 108;
        out.push((251 + rest / 256) as u8);
        out.push((rest % 256) as u8);
    } else if (-32_768..=32_767).contains(&value) {
        out.push(28);
        out.extend_from_slice(&(value as i16).to_be_bytes());
    } else {
        let fixed = i64::from(value) * 65_536;
        let clamped = fixed.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
        out.push(255);
        out.extend_from_slice(&clamped.to_be_bytes());
    }
}

/// A dictionary operand in the five-byte form.
fn big(out: &mut Vec<u8>, value: i32) {
    out.push(29);
    out.extend_from_slice(&value.to_be_bytes());
}

/// The font bounding box over every glyph, control points included.
fn bounds(glyphs: &[Glyph]) -> (i32, i32, i32, i32) {
    let mut x_min = i32::MAX;
    let mut y_min = i32::MAX;
    let mut x_max = i32::MIN;
    let mut y_max = i32::MIN;
    for glyph in glyphs {
        for_each_point(&glyph.path.segments, |x, y| {
            x_min = x_min.min(x);
            y_min = y_min.min(y);
            x_max = x_max.max(x);
            y_max = y_max.max(y);
        });
    }
    if x_min > x_max {
        return (0, 0, 0, 0);
    }
    (x_min, y_min, x_max, y_max)
}

/// Every coordinate a segment names, control points included.
pub(crate) fn for_each_point(segments: &[Segment], mut each: impl FnMut(i32, i32)) {
    for segment in segments {
        match *segment {
            Segment::MoveTo(x, y) | Segment::LineTo(x, y) => each(x, y),
            Segment::CurveTo(a, b, c, d, e, f) => {
                each(a, b);
                each(c, d);
                each(e, f);
            }
            Segment::Close => {}
        }
    }
}
