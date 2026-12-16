//! A WOFF2 decoder for the annotation fonts this crate bundles, which are WOFF2 files written
//! with the **null transform** (fontTools `woff2.compress(..., transform_tables=set())`; see
//! `assets/fonts/README.md`).
//!
//! fontdb (resvg's font database) reads only TrueType/OpenType, so a WOFF2 font is turned back
//! into an sfnt once, when the annotation fonts are first loaded. A WOFF2 file is a header, a
//! table directory, and the tables concatenated into one Brotli stream. With the null transform
//! the decompressed tables are the original tables, so decoding is: decompress, cut the stream
//! at the directory's lengths, and write an sfnt header and table records in front. A font
//! whose `glyf`/`loca` (or `hmtx`) are *transformed* (what `woff2_compress` and fontTools
//! write by default — about 15 % smaller) would need the glyph reconstruction of the spec's
//! section 5; that is refused with an error instead, as are font collections. Never
//! garbage: every length and offset is checked, the table lengths must add up to the
//! decompressed size exactly, and nothing larger than `MAX_SFNT_SIZE` (64 MiB) is
//! decompressed or accepted as the header's declared size.

use std::io::Read;

/// The WOFF2 known-table tags, by the index a directory entry's flags carry (spec 4.1).
const KNOWN_TAGS: [&[u8; 4]; 63] = [
    b"cmap", b"head", b"hhea", b"hmtx", b"maxp", b"name", b"OS/2", b"post", b"cvt ", b"fpgm",
    b"glyf", b"loca", b"prep", b"CFF ", b"VORG", b"EBDT", b"EBLC", b"gasp", b"hdmx", b"kern",
    b"LTSH", b"PCLT", b"VDMX", b"vhea", b"vmtx", b"BASE", b"GDEF", b"GPOS", b"GSUB", b"EBSC",
    b"JSTF", b"MATH", b"CBDT", b"CBLC", b"COLR", b"CPAL", b"SVG ", b"sbix", b"acnt", b"avar",
    b"bdat", b"bloc", b"bsln", b"cvar", b"fdsc", b"feat", b"fmtx", b"fvar", b"gvar", b"hsty",
    b"just", b"lcar", b"mort", b"morx", b"opbd", b"prop", b"trak", b"Zapf", b"Silf", b"Glat",
    b"Gloc", b"Feat", b"Sill",
];

/// The largest font this decodes (the bundled ones are about 0.4 MB).
const MAX_SFNT_SIZE: u32 = 64 << 20;

/// A WOFF2 file as an sfnt (TrueType/OpenType bytes).
pub(crate) fn decode(woff2: &[u8]) -> Result<Vec<u8>, String> {
    let mut input = Cursor {
        bytes: woff2,
        at: 0,
    };
    if input.take(4)? != b"wOF2" {
        return Err("not a WOFF2 file (no wOF2 signature)".into());
    }
    let flavor = input.u32()?;
    if flavor == u32::from_be_bytes(*b"ttcf") {
        return Err("WOFF2 font collections are not supported".into());
    }
    let length = input.u32()?;
    if length as usize != woff2.len() {
        return Err(format!(
            "WOFF2 header says {length} bytes, the file has {}",
            woff2.len()
        ));
    }
    let num_tables = input.u16()?;
    input.u16()?; // reserved
    let total_sfnt_size = input.u32()?;
    let compressed_size = input.u32()?;
    input.take(4 + 4 * 5)?; // version, metadata and private-data blocks: not needed
    // 4095 keeps the sfnt header's `numTables * 16` inside a u16; real fonts have ~20.
    if num_tables == 0 || num_tables > 4095 || total_sfnt_size > MAX_SFNT_SIZE {
        return Err(format!(
            "implausible WOFF2 header: {num_tables} tables, {total_sfnt_size} bytes"
        ));
    }

    let mut tables = Vec::with_capacity(num_tables.into());
    for _ in 0..num_tables {
        let flags = input.u8()?;
        let tag = match usize::from(flags & 0x3f) {
            63 => <[u8; 4]>::try_from(input.take(4)?).map_err(|_| "short tag")?,
            known => *KNOWN_TAGS[known],
        };
        let transform = flags >> 6;
        let length = input.base128()?;
        // The null transform is version 3 for glyf/loca and version 0 for every other table.
        let null = if &tag == b"glyf" || &tag == b"loca" {
            transform == 3
        } else {
            transform == 0
        };
        if !null {
            return Err(format!(
                "WOFF2 table {} is transformed (version {transform}); only null-transformed \
                 fonts are supported (compress with fontTools' transform_tables=set())",
                String::from_utf8_lossy(&tag)
            ));
        }
        tables.push((tag, length));
    }

    let stream = input.take(compressed_size as usize)?;
    let mut data = Vec::new();
    brotli_decompressor::Decompressor::new(stream, 4096)
        .take(u64::from(MAX_SFNT_SIZE))
        .read_to_end(&mut data)
        .map_err(|error| format!("WOFF2 data does not decompress: {error}"))?;
    let expected: u64 = tables.iter().map(|(_, length)| u64::from(*length)).sum();
    if data.len() as u64 != expected {
        return Err(format!(
            "WOFF2 tables total {expected} bytes, the data decompresses to {}",
            data.len()
        ));
    }

    // The sfnt: offset table, table records (sorted by tag), then each table 4-byte aligned.
    let mut order: Vec<usize> = (0..tables.len()).collect();
    order.sort_by_key(|&index| tables[index].0);
    let header_size = 12 + 16 * tables.len();
    let mut out = Vec::with_capacity(header_size + data.len() + 4 * tables.len());
    let entry_selector = 15 - num_tables.leading_zeros() as u16; // floor(log2(n))
    let search_range = 16u16 << entry_selector;
    out.extend_from_slice(&flavor.to_be_bytes());
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&(num_tables * 16 - search_range).to_be_bytes());
    let mut starts = Vec::with_capacity(tables.len());
    let mut start = 0usize;
    for (_, length) in &tables {
        starts.push(start);
        start += *length as usize;
    }
    let mut offset = header_size;
    let mut body = Vec::with_capacity(data.len() + 4 * tables.len());
    for &index in &order {
        let (tag, length) = tables[index];
        let table = &data[starts[index]..starts[index] + length as usize];
        out.extend_from_slice(&tag);
        out.extend_from_slice(&checksum(table).to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&length.to_be_bytes());
        body.extend_from_slice(table);
        let padded = table.len().next_multiple_of(4);
        body.resize(body.len() + padded - table.len(), 0);
        offset += padded;
    }
    out.extend_from_slice(&body);
    Ok(out)
}

/// The OpenType table checksum: the sum of the table as big-endian u32s, zero-padded.
fn checksum(table: &[u8]) -> u32 {
    table.chunks(4).fold(0u32, |sum, chunk| {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sum.wrapping_add(u32::from_be_bytes(word))
    })
}

/// A bounds-checked reader over the WOFF2 bytes.
struct Cursor<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len())
            .ok_or("WOFF2 file is truncated")?;
        let slice = &self.bytes[self.at..end];
        self.at = end;
        Ok(slice)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
    /// UIntBase128 (spec 2.1): at most five bytes, no leading zeros, no overflow.
    fn base128(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for i in 0..5 {
            let byte = self.u8()?;
            if i == 0 && byte == 0x80 {
                return Err("WOFF2 UIntBase128 with a leading zero".into());
            }
            if value & 0xfe00_0000 != 0 {
                return Err("WOFF2 UIntBase128 overflows".into());
            }
            value = (value << 7) | u32::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("WOFF2 UIntBase128 longer than five bytes".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transformed_and_truncated_files_are_refused() {
        assert!(decode(b"").unwrap_err().contains("truncated"));
        assert!(decode(b"wOFF\0\0\0\0").unwrap_err().contains("signature"));
        // A header for one `glyf` table with transform version 0 (the default, transformed).
        let mut file = b"wOF2\0\x01\0\0".to_vec();
        file.extend_from_slice(&[0; 4]); // length: patched below
        file.extend_from_slice(&[0, 1, 0, 0]); // one table, reserved
        file.extend_from_slice(&[0, 0, 1, 0, 0, 0, 0, 0]); // sfnt size 256, compressed 0
        file.extend_from_slice(&[0; 24]);
        file.extend_from_slice(&[10, 0x81, 0x00, 0x10]); // glyf, length 128, transformLength 16
        let length = file.len() as u32;
        file[8..12].copy_from_slice(&length.to_be_bytes());
        let error = decode(&file).unwrap_err();
        assert!(error.contains("glyf is transformed"), "{error}");
    }

    /// What `assets/fonts/README.md` promises: the family, the weight, the subset's coverage,
    /// and every advance exactly 0.5 em (combining marks: 0), so labels can be sized by count.
    #[test]
    fn the_bundled_fonts_decode_to_the_monospace_subset() {
        let fonts: [(&[u8], u16); 2] = [
            (
                include_bytes!("../assets/fonts/IosevkaSlabMonoFixed-Regular.woff2"),
                400,
            ),
            (
                include_bytes!("../assets/fonts/IosevkaSlabMonoFixed-Bold.woff2"),
                700,
            ),
        ];
        for (woff2, weight) in fonts {
            let font = decode(woff2).unwrap();
            let face = ttf_parser::Face::parse(&font, 0).unwrap();
            assert_eq!(face.number_of_glyphs(), 4885);
            assert_eq!(face.units_per_em(), 1000);
            assert_eq!(face.weight().to_number(), weight);
            let family = face
                .names()
                .into_iter()
                .find(|name| name.name_id == ttf_parser::name_id::FAMILY)
                .and_then(|name| name.to_string());
            assert_eq!(family.as_deref(), Some("Iosevka Slab Mono Fixed"));
            for c in "AzÆœΩλЖжѢ→⇒∑≠⌘①■●✓✗★⚠─│┌┼╬▀█⠿🬀€№½ ".chars()
            {
                let glyph = face
                    .glyph_index(c)
                    .unwrap_or_else(|| panic!("{c:?} (U+{:04X}) is in the subset", c as u32));
                assert_eq!(face.glyph_hor_advance(glyph), Some(500), "{c:?}");
            }
            let combining = face.glyph_index('\u{0301}').unwrap();
            assert_eq!(face.glyph_hor_advance(combining), Some(0));
            for absent in ['中', '😀'] {
                assert!(
                    face.glyph_index(absent).is_none(),
                    "{absent:?} is outside the subset"
                );
            }
            // The sfnt checksums are right (fontTools would warn, browsers may refuse).
            let tables = face.raw_face().table_records;
            for record in tables {
                let start = record.offset as usize;
                let table = &font[start..start + record.length as usize];
                if &record.tag.to_bytes() != b"head" {
                    assert_eq!(checksum(table), record.check_sum, "{}", record.tag);
                }
            }
        }
    }

    #[test]
    fn base128_follows_the_spec() {
        let read = |bytes: &[u8]| Cursor { bytes, at: 0 }.base128();
        assert_eq!(read(&[0x3f]), Ok(63));
        assert_eq!(read(&[0x81, 0x00]), Ok(128));
        assert_eq!(read(&[0x8f, 0xff, 0xff, 0xff, 0x7f]), Ok(u32::MAX));
        assert!(read(&[0x80, 0x01]).is_err(), "leading zero");
        assert!(read(&[0x90, 0x80, 0x80, 0x80, 0x00]).is_err(), "overflow");
        assert!(
            read(&[0x81, 0x81, 0x81, 0x81, 0x81, 0x01]).is_err(),
            "six bytes"
        );
    }
}
