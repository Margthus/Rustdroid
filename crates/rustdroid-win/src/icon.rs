use crate::{Result, WinError};

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// Wraps a PNG image directly into a valid Windows `.ico` file (Vista+ PNG-in-ICO format).
pub fn png_to_ico(png_bytes: &[u8]) -> Result<Vec<u8>> {
    if png_bytes.len() < 24 || png_bytes[..8] != PNG_MAGIC {
        return Err(WinError::InvalidPng);
    }

    // Parse PNG IHDR width & height (big-endian u32 at offset 16 and 20).
    let width = u32::from_be_bytes([png_bytes[16], png_bytes[17], png_bytes[18], png_bytes[19]]);
    let height = u32::from_be_bytes([png_bytes[20], png_bytes[21], png_bytes[22], png_bytes[23]]);

    // In ICO directory entries, 0 represents 256px (or larger).
    let ico_w = if width >= 256 { 0 } else { width as u8 };
    let ico_h = if height >= 256 { 0 } else { height as u8 };

    let mut out = Vec::with_capacity(22 + png_bytes.len());
    // ICONDIR (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = ICO
    out.extend_from_slice(&1u16.to_le_bytes()); // count = 1

    // ICONDIRENTRY (16 bytes)
    out.push(ico_w);
    out.push(ico_h);
    out.push(0); // color count
    out.push(0); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // color planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    out.extend_from_slice(&(png_bytes.len() as u32).to_le_bytes()); // image size
    out.extend_from_slice(&22u32.to_le_bytes()); // offset (6 + 16)

    out.extend_from_slice(png_bytes);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_png_into_valid_ico_header() {
        let mut fake_png = Vec::new();
        fake_png.extend_from_slice(&PNG_MAGIC);
        fake_png.extend_from_slice(&13u32.to_be_bytes()); // IHDR length
        fake_png.extend_from_slice(b"IHDR");
        fake_png.extend_from_slice(&192u32.to_be_bytes()); // width
        fake_png.extend_from_slice(&192u32.to_be_bytes()); // height

        let ico = png_to_ico(&fake_png).expect("valid ico");
        assert_eq!(&ico[0..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(ico[6], 192);
        assert_eq!(ico[7], 192);
        assert_eq!(&ico[22..], fake_png.as_slice());
    }
}
