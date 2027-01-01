//! Minimal RGB PNG encoder for target-window screenshots (no extra image dependency beyond
//! the workspace `flate2` already used by archive code).

use flate2::write::ZlibEncoder;
use flate2::Compression;
use std::io::Write;

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// Encode tightly packed RGB8 pixels (width * height * 3 bytes) as a PNG.
pub fn encode_rgb_png(width: u32, height: u32, rgb: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 { return Err("empty image".into()); }
    let need = width as usize * height as usize * 3;
    if rgb.len() != need { return Err(format!("rgb length {} != {need}", rgb.len())); }
    let mut raw = Vec::with_capacity(need + height as usize);
    for y in 0..height as usize {
        raw.push(0); // filter: none
        let off = y * width as usize * 3;
        raw.extend_from_slice(&rgb[off..off + width as usize * 3]);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&raw).map_err(|e| e.to_string())?;
    let idat = enc.finish().map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(64 + idat.len());
    out.extend_from_slice(&PNG_SIG);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB, no interlace
    push_chunk(&mut out, b"IHDR", &ihdr);
    push_chunk(&mut out, b"IDAT", &idat);
    push_chunk(&mut out, b"IEND", &[]);
    Ok(out)
}

/// Convert little-endian 32-bit BGRA (top-down, as returned by GetDIBits with negative height)
/// or BGRX into RGB8.
pub fn bgra_to_rgb(pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() / 4 * 3);
    for px in pixels.chunks_exact(4) {
        out.push(px[2]);
        out.push(px[1]);
        out.push(px[0]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    fn read_chunks(png: &[u8]) -> Vec<(String, Vec<u8>)> {
        assert_eq!(&png[..8], &PNG_SIG);
        let mut pos = 8;
        let mut out = Vec::new();
        while pos + 12 <= png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            let kind = String::from_utf8(png[pos + 4..pos + 8].to_vec()).unwrap();
            let data = png[pos + 8..pos + 8 + len].to_vec();
            let crc = u32::from_be_bytes(png[pos + 8 + len..pos + 12 + len].try_into().unwrap());
            assert_eq!(crc, crc32(&png[pos + 4..pos + 8 + len]), "crc {kind}");
            out.push((kind, data));
            pos += 12 + len;
        }
        out
    }

    #[test]
    fn encodes_valid_png_with_expected_pixels_and_crcs() {
        let rgb = vec![255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
        let png = encode_rgb_png(2, 2, &rgb).unwrap();
        let chunks = read_chunks(&png);
        assert_eq!(chunks[0].0, "IHDR");
        assert_eq!(u32::from_be_bytes(chunks[0].1[0..4].try_into().unwrap()), 2);
        assert_eq!(u32::from_be_bytes(chunks[0].1[4..8].try_into().unwrap()), 2);
        let mut idat = Vec::new();
        let mut dec = ZlibDecoder::new(chunks[1].1.as_slice());
        dec.read_to_end(&mut idat).unwrap();
        assert_eq!(idat, vec![0, 255, 0, 0, 0, 255, 0, 0, 0, 0, 0, 255, 0, 255, 255, 255, 255]);
        assert_eq!(chunks[2].0, "IEND");
        assert_eq!(bgra_to_rgb(&[1, 2, 3, 255]), vec![3, 2, 1]);
        assert!(encode_rgb_png(0, 1, &[]).is_err());
        assert!(encode_rgb_png(1, 1, &[1, 2]).is_err());
    }
}
