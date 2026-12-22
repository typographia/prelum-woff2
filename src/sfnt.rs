//! The sfnt container, and the tables a font of text needs.
//!
//! An sfnt is a header, a directory sorted by tag, and the tables, each
//! starting on a four-byte boundary.  The directory gives a check sum per
//! table, and `head` carries the adjustment that makes the whole file sum to
//! 0xB1B0AFBA: a reader that finds any other sum knows the file was damaged
//! in transit.

use crate::cff::for_each_point;
use crate::{Glyph, EM};

/// One table, before it is placed in the file.
pub(crate) struct Table {
    /// The four-byte tag.
    pub tag: [u8; 4],
    /// The table data.
    pub data: Vec<u8>,
}

impl Table {
    pub(crate) fn new(tag: [u8; 4], data: Vec<u8>) -> Table {
        Table { tag, data }
    }
}

/// The sum an sfnt file makes when it is intact.
const MAGIC: u32 = 0xB1B0_AFBA;

/// The tables of these glyphs, unsorted.
pub(crate) fn tables(glyphs: &[Glyph], name: &[u8]) -> Vec<Table> {
    let metrics = Metrics::of(glyphs);
    vec![
        Table::new(*b"OS/2", os2(&metrics)),
        Table::new(*b"CFF ", crate::cff::build(glyphs, name)),
        Table::new(*b"cmap", cmap(glyphs)),
        Table::new(*b"head", head(&metrics)),
        Table::new(*b"hhea", hhea(glyphs, &metrics)),
        Table::new(*b"hmtx", hmtx(glyphs)),
        Table::new(*b"maxp", maxp(glyphs)),
        Table::new(*b"name", name_table(name)),
        Table::new(*b"post", post()),
    ]
}

/// The file: header, directory and tables, with `head` adjusted last.
///
/// The tables are sorted in place, so that the caller can write the same order
/// into a WOFF2 directory.
pub(crate) fn build(tables: &mut [Table]) -> Vec<u8> {
    tables.sort_by_key(|table| table.tag);
    let count = tables.len();
    let mut entries = Vec::with_capacity(count);
    let mut body = Vec::new();
    let mut offset = 12 + 16 * count;
    for table in tables.iter() {
        entries.push((table.tag, checksum(&table.data), offset, table.data.len()));
        body.extend_from_slice(&table.data);
        let pad = (4 - table.data.len() % 4) % 4;
        body.resize(body.len() + pad, 0);
        offset += table.data.len() + pad;
    }

    let mut out = Vec::with_capacity(offset);
    out.extend_from_slice(b"OTTO");
    out.extend_from_slice(&(count as u16).to_be_bytes());
    let (search_range, entry_selector, range_shift) = search(count as u16, 16);
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());
    for (tag, sum, at, len) in &entries {
        out.extend_from_slice(tag);
        out.extend_from_slice(&sum.to_be_bytes());
        out.extend_from_slice(&(*at as u32).to_be_bytes());
        out.extend_from_slice(&(*len as u32).to_be_bytes());
    }
    out.extend_from_slice(&body);

    let head = entries
        .iter()
        .position(|(tag, ..)| tag == b"head")
        .expect("the font has a head table");
    let adjustment = MAGIC.wrapping_sub(checksum(&out));
    let at = entries[head].2 + 8;
    out[at..at + 4].copy_from_slice(&adjustment.to_be_bytes());
    // The table keeps the same value, so that the bytes a WOFF2 body carries
    // are the bytes the file holds.  A decoder recomputes it either way.
    tables[head].data[8..12].copy_from_slice(&adjustment.to_be_bytes());
    out
}

/// The check sum of a table: the sum of its big-endian words, zero padded.
fn checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    for chunk in data.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum = sum.wrapping_add(u32::from_be_bytes(word));
    }
    sum
}

/// `searchRange`, `entrySelector` and `rangeShift` for a power-of-two search.
fn search(count: u16, unit: u16) -> (u16, u16, u16) {
    let mut power = 1u16;
    let mut log = 0u16;
    while power * 2 <= count {
        power *= 2;
        log += 1;
    }
    let range = power * unit;
    (range, log, count * unit - range)
}

/// What every table that describes the font as a whole needs to know.
struct Metrics {
    x_min: i16,
    y_min: i16,
    x_max: i16,
    y_max: i16,
    advance_max: u16,
    lsb_min: i16,
    rsb_min: i16,
    extent_max: i16,
    first: u16,
    last: u16,
}

impl Metrics {
    fn of(glyphs: &[Glyph]) -> Metrics {
        let mut metrics = Metrics {
            x_min: i16::MAX,
            y_min: i16::MAX,
            x_max: i16::MIN,
            y_max: i16::MIN,
            advance_max: 0,
            lsb_min: i16::MAX,
            rsb_min: i16::MAX,
            extent_max: i16::MIN,
            first: 0xFFFF,
            last: 0,
        };
        for glyph in glyphs {
            let (x_min, y_min, x_max, y_max) = bounds(glyph);
            metrics.x_min = metrics.x_min.min(x_min);
            metrics.y_min = metrics.y_min.min(y_min);
            metrics.x_max = metrics.x_max.max(x_max);
            metrics.y_max = metrics.y_max.max(y_max);
            let advance = clamp_i16(glyph.path.width);
            metrics.advance_max = metrics.advance_max.max(advance.max(0) as u16);
            metrics.lsb_min = metrics.lsb_min.min(x_min);
            metrics.rsb_min = metrics.rsb_min.min(advance - x_max);
            metrics.extent_max = metrics.extent_max.max(x_max);
            for unicode in &glyph.unicodes {
                let unicode = clamp_u16(*unicode);
                metrics.first = metrics.first.min(unicode);
                metrics.last = metrics.last.max(unicode);
            }
        }
        metrics
    }
}

/// A glyph's ink, in the em's units.
fn bounds(glyph: &Glyph) -> (i16, i16, i16, i16) {
    let (mut x_min, mut y_min, mut x_max, mut y_max) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for_each_point(&glyph.path.segments, |x, y| {
        x_min = x_min.min(x);
        y_min = y_min.min(y);
        x_max = x_max.max(x);
        y_max = y_max.max(y);
    });
    if x_min > x_max {
        return (0, 0, 0, 0);
    }
    (
        clamp_i16(x_min),
        clamp_i16(y_min),
        clamp_i16(x_max),
        clamp_i16(y_max),
    )
}

fn clamp_i16(value: i32) -> i16 {
    value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

fn clamp_u16(value: u32) -> u16 {
    value.min(u32::from(u16::MAX)) as u16
}

/// `head`: the size of the em and the box the font draws in.
fn head(metrics: &Metrics) -> Vec<u8> {
    let mut out = Out::new();
    out.u32(0x0001_0000);
    out.u32(0x0001_0000);
    out.u32(0);
    out.u32(0x5F0F_3CF5);
    out.u16(0x080B);
    out.u16(EM as u16);
    out.u32(0);
    out.u32(0);
    out.u32(0);
    out.u32(0);
    out.i16(metrics.x_min);
    out.i16(metrics.y_min);
    out.i16(metrics.x_max);
    out.i16(metrics.y_max);
    out.u16(0);
    out.u16(8);
    out.i16(2);
    out.i16(0);
    out.i16(0);
    out.done()
}

/// `hhea`: the line, and the extremes of the metrics.
fn hhea(glyphs: &[Glyph], metrics: &Metrics) -> Vec<u8> {
    let mut out = Out::new();
    out.u32(0x0001_0000);
    out.i16(metrics.y_max);
    out.i16(metrics.y_min);
    out.i16(0);
    out.u16(metrics.advance_max);
    out.i16(metrics.lsb_min);
    out.i16(metrics.rsb_min);
    out.i16(metrics.extent_max);
    out.i16(1);
    out.i16(0);
    out.i16(0);
    for _ in 0..4 {
        out.i16(0);
    }
    out.i16(0);
    out.u16(glyphs.len() as u16);
    out.done()
}

/// `hmtx`: one advance and one left side bearing per glyph.
fn hmtx(glyphs: &[Glyph]) -> Vec<u8> {
    let mut out = Out::new();
    for glyph in glyphs {
        let (x_min, ..) = bounds(glyph);
        out.u16(clamp_i16(glyph.path.width) as u16);
        out.i16(x_min);
    }
    out.done()
}

/// `maxp`, version 0.5: a CFF font has nothing else to declare.
fn maxp(glyphs: &[Glyph]) -> Vec<u8> {
    let mut out = Out::new();
    out.u32(0x0000_5000);
    out.u16(glyphs.len() as u16);
    out.done()
}

/// `post`, version 3.0: no glyph names, because the charset has them.
fn post() -> Vec<u8> {
    let mut out = Out::new();
    out.u32(0x0003_0000);
    out.u32(0);
    out.i16(-100);
    out.i16(50);
    out.u32(0);
    out.u32(0);
    out.u32(0);
    out.u32(0);
    out.u32(0);
    out.done()
}

/// `cmap`, format 4 for the BMP and format 12 when a character needs it.
fn cmap(glyphs: &[Glyph]) -> Vec<u8> {
    let mut pairs: Vec<(u32, u16)> = Vec::new();
    for (gid, glyph) in glyphs.iter().enumerate() {
        let gid = u16::try_from(gid).unwrap_or(u16::MAX);
        for &unicode in &glyph.unicodes {
            if char::from_u32(unicode).is_some() {
                pairs.push((unicode, gid));
            }
        }
    }
    pairs.sort_unstable();
    pairs.dedup_by_key(|(code, _)| *code);

    let format4 = cmap_format4(
        pairs
            .iter()
            .filter(|(code, _)| *code < 0xFFFF)
            .map(|(code, gid)| (u16::try_from(*code).expect("BMP code"), *gid)),
    );
    let wide = pairs.iter().any(|(code, _)| *code >= 0xFFFF);
    let format12 = wide.then(|| cmap_format12(&pairs));

    let mut out = Out::new();
    out.u16(0);
    if let Some(format12) = format12 {
        out.u16(2);
        out.u16(3);
        out.u16(1);
        out.u32(20);
        out.u16(3);
        out.u16(10);
        out.u32(20 + u32::try_from(format4.len()).expect("cmap format 4 length"));
        out.bytes(&format4);
        out.bytes(&format12);
    } else {
        out.u16(1);
        out.u16(3);
        out.u16(1);
        out.u32(12);
        out.bytes(&format4);
    }
    out.done()
}

/// A format 4 subtable: the BMP characters, in runs of one delta.
fn cmap_format4(pairs: impl Iterator<Item = (u16, u16)>) -> Vec<u8> {
    let mut runs: Vec<(u16, u16, i16)> = Vec::new();
    for (code, gid) in pairs {
        let delta = gid.wrapping_sub(code) as i16;
        match runs.last_mut() {
            Some((_, end, last)) if *end + 1 == code && *last == delta => *end = code,
            _ => runs.push((code, code, delta)),
        }
    }
    runs.push((0xFFFF, 0xFFFF, 1));

    let count = runs.len() as u16;
    let length = 16 + 8 * count;
    let (search_range, entry_selector, range_shift) = search(count, 2);
    let mut table = Out::new();
    table.u16(4);
    table.u16(length);
    table.u16(0);
    table.u16(count * 2);
    table.u16(search_range);
    table.u16(entry_selector);
    table.u16(range_shift);
    for (_, end, _) in &runs {
        table.u16(*end);
    }
    table.u16(0);
    for (start, ..) in &runs {
        table.u16(*start);
    }
    for (.., delta) in &runs {
        table.i16(*delta);
    }
    for _ in &runs {
        table.u16(0);
    }
    table.done()
}

/// A format 12 subtable: all characters, grouped where glyph ids run
/// consecutively after the character codes.
fn cmap_format12(pairs: &[(u32, u16)]) -> Vec<u8> {
    let mut groups: Vec<(u32, u32, u32)> = Vec::new();
    for &(code, gid) in pairs {
        let gid = u32::from(gid);
        match groups.last_mut() {
            Some((start, end, start_gid))
                if *end + 1 == code && *start_gid + (code - *start) == gid =>
            {
                *end = code;
            }
            _ => groups.push((code, code, gid)),
        }
    }
    let length = 16 + 12 * groups.len();
    let mut table = Out::new();
    table.u16(12);
    table.u16(0);
    table.u32(u32::try_from(length).expect("cmap format 12 length"));
    table.u32(0);
    table.u32(u32::try_from(groups.len()).expect("cmap group count"));
    for (start, end, gid) in groups {
        table.u32(start);
        table.u32(end);
        table.u32(gid);
    }
    table.done()
}

/// `OS/2`, version 4: the weights, the licence bits and the vertical metrics.
fn os2(metrics: &Metrics) -> Vec<u8> {
    let mut out = Out::new();
    out.u16(4);
    out.i16(0);
    out.u16(400);
    out.u16(5);
    out.u16(0);
    out.i16(650);
    out.i16(600);
    out.i16(0);
    out.i16(75);
    out.i16(650);
    out.i16(600);
    out.i16(0);
    out.i16(350);
    out.i16(50);
    out.i16(250);
    out.i16(0);
    out.bytes(&[0; 10]);
    let latin = u32::from(metrics.first < 0x80);
    out.u32(latin);
    out.u32(0);
    out.u32(0);
    out.u32(0);
    out.bytes(b"PREL");
    out.u16(0x0040);
    out.u16(metrics.first);
    out.u16(metrics.last);
    out.i16(metrics.y_max);
    out.i16(metrics.y_min);
    out.i16(0);
    out.u16(metrics.y_max.max(0) as u16);
    out.u16(metrics.y_min.min(0).unsigned_abs());
    out.u32(1);
    out.u32(0);
    out.i16(0);
    out.i16(0);
    out.u16(0);
    out.u16(32);
    out.u16(1);
    out.done()
}

/// `name`: the family, the style and the PostScript name.
fn name_table(family: &[u8]) -> Vec<u8> {
    let family = String::from_utf8_lossy(family).into_owned();
    let records: [(u16, String); 4] = [
        (1, family.clone()),
        (2, "Regular".to_string()),
        (4, family.clone()),
        (6, family),
    ];
    let strings: Vec<Vec<u8>> = records.iter().map(|(_, text)| utf16(text)).collect();
    let count = records.len() as u16;
    let mut out = Out::new();
    out.u16(0);
    out.u16(count);
    out.u16(6 + 12 * count);
    let mut at = 0u16;
    for ((id, _), string) in records.iter().zip(&strings) {
        out.u16(3);
        out.u16(1);
        out.u16(0x0409);
        out.u16(*id);
        out.u16(string.len() as u16);
        out.u16(at);
        at += string.len() as u16;
    }
    for string in &strings {
        out.bytes(string);
    }
    out.done()
}

/// A string as UTF-16, big endian.
fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

/// A big-endian byte sink.
struct Out(Vec<u8>);

impl Out {
    fn new() -> Out {
        Out(Vec::new())
    }

    fn u16(&mut self, value: u16) {
        self.0.extend_from_slice(&value.to_be_bytes());
    }

    fn i16(&mut self, value: i16) {
        self.0.extend_from_slice(&value.to_be_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_be_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn done(self) -> Vec<u8> {
        self.0
    }
}
