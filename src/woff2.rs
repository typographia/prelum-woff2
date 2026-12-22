//! The WOFF2 container: an sfnt's tables in one Brotli stream.
//!
//! A WOFF2 file is a header, a directory that says what the tables are and how
//! long they are, and the tables themselves concatenated in that order and
//! compressed once.  The directory carries no offsets because there is nothing
//! to point at: the data begins where the directory ends, and each table
//! begins where the one before it stopped.

use crate::sfnt::Table;
use crate::Error;

/// The tags a directory entry can name in six bits, in the order the format
/// numbers them.  A tag that is not here is written out in full.
const KNOWN: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm",
    b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern",
    b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC",
    b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar",
    b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty",
    b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat",
    b"Gloc", b"Feat", b"Sill",
];

/// The signature of a WOFF2 file.
const SIGNATURE: u32 = 0x774F_4632;

/// The sfnt version of a CFF font.
const OTTO: u32 = 0x4F54_544F;

/// Compress the tables, in the order they are given.
pub(crate) fn compress(tables: &[Table], sfnt_size: usize) -> Result<Vec<u8>, Error> {
    let mut directory = Vec::new();
    let body_length: usize = tables.iter().map(|table| table.data.len()).sum();
    let mut body = Vec::with_capacity(body_length);
    for table in tables {
        match KNOWN.iter().position(|tag| *tag == &table.tag) {
            Some(index) => directory.push(index as u8),
            None => {
                directory.push(63);
                directory.extend_from_slice(&table.tag);
            }
        }
        base128(&mut directory, table.data.len() as u32);
        body.extend_from_slice(&table.data);
    }
    let compressed = brotli(&body)?;
    let length = 48 + directory.len() + compressed.len();

    let mut out = Vec::with_capacity(length);
    out.extend_from_slice(&SIGNATURE.to_be_bytes());
    out.extend_from_slice(&OTTO.to_be_bytes());
    out.extend_from_slice(&(length as u32).to_be_bytes());
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(sfnt_size as u32).to_be_bytes());
    out.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    for _ in 0..5 {
        out.extend_from_slice(&0u32.to_be_bytes());
    }
    out.extend_from_slice(&directory);
    out.extend_from_slice(&compressed);
    debug_assert_eq!(out.len(), length);
    Ok(out)
}

/// A `UIntBase128`: seven bits a byte, high bit set on all but the last.
fn base128(out: &mut Vec<u8>, value: u32) {
    let mut buffer = [0u8; 5];
    let mut at = 4;
    buffer[at] = (value & 0x7F) as u8;
    let mut rest = value >> 7;
    while rest > 0 {
        at -= 1;
        buffer[at] = (rest & 0x7F) as u8 | 0x80;
        rest >>= 7;
    }
    out.extend_from_slice(&buffer[at..]);
}

/// One Brotli stream over the concatenated tables.
fn brotli(data: &[u8]) -> Result<Vec<u8>, Error> {
    let params = brotli::enc::BrotliEncoderParams {
        quality: 11,
        lgwin: 22,
        ..brotli::enc::BrotliEncoderParams::default()
    };
    let mut input = std::io::Cursor::new(data);
    let mut out = Vec::new();
    brotli::BrotliCompress(&mut input, &mut out, &params).map_err(|_| Error::Compress)?;
    Ok(out)
}
