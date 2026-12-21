//! QR codes for the short Pharos codes (`pharos-relay:…`, `pharos-pair:…`).
//!
//! Drawing ([`Qr`], [`png`], [`terminal`]) is always here; Relay uses it for
//! its page and for `relay code`. Reading a code back from an image file or a
//! camera frame ([`read_image`], [`read_grey`]) is behind the `read` feature,
//! which only Enigma turns on.
//!
//! A contact card or a reply does not fit a QR code (see PROTOCOL.md,
//! "Pairing"); [`Qr::new`] refuses a text that is too long.

use anyhow::{anyhow, Result};

/// Pixels per module in [`png`].
pub const SCALE: usize = 10;
/// Quiet zone around the code in [`png`], in modules.
pub const QUIET: usize = 4;

/// A QR code as a square of modules.
pub struct Qr {
    side: usize,
    dark: Vec<bool>,
}

impl Qr {
    pub fn new(text: &str) -> Result<Self> {
        let q = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).map_err(|e| anyhow!("QR code: {e:?}"))?;
        let side = q.size() as usize;
        let dark = (0..side * side).map(|i| q.get_module((i % side) as i32, (i / side) as i32)).collect();
        Ok(Qr { side, dark })
    }

    /// Modules per side, without a quiet zone.
    pub fn side(&self) -> usize {
        self.side
    }

    /// Whether the module is dark; anything outside the code is light.
    pub fn dark(&self, x: i64, y: i64) -> bool {
        let n = self.side as i64;
        (0..n).contains(&x) && (0..n).contains(&y) && self.dark[(y * n + x) as usize]
    }

    /// Greyscale pixels (0 dark, 255 light), `scale` pixels per module with a
    /// quiet zone of `quiet` modules. Returns the side in pixels and the pixels.
    pub fn grey(&self, scale: usize, quiet: usize) -> (usize, Vec<u8>) {
        let side = (self.side + 2 * quiet) * scale;
        let mut px = vec![255u8; side * side];
        for y in 0..self.side {
            for x in 0..self.side {
                if self.dark[y * self.side + x] {
                    for dy in 0..scale {
                        let at = ((y + quiet) * scale + dy) * side + (x + quiet) * scale;
                        px[at..at + scale].fill(0);
                    }
                }
            }
        }
        (side, px)
    }
}

/// The QR code as a greyscale PNG, black on white with a quiet zone.
pub fn png(text: &str) -> Result<Vec<u8>> {
    let (side, px) = Qr::new(text)?.grey(SCALE, QUIET);
    let mut out = Vec::new();
    {
        let mut e = ::png::Encoder::new(&mut out, side as u32, side as u32);
        e.set_color(::png::ColorType::Grayscale);
        e.set_depth(::png::BitDepth::Eight);
        e.write_header()?.write_image_data(&px)?;
    }
    Ok(out)
}

/// The QR code drawn with half blocks, two module rows per text line, for a
/// terminal with a dark background (light modules are drawn, as `qrencode -t
/// UTF8` does).
pub fn terminal(text: &str) -> Result<String> {
    let q = Qr::new(text)?;
    let n = q.side() as i64;
    let quiet = 2;
    let mut s = String::new();
    let mut y = -quiet;
    while y < n + quiet {
        for x in -quiet..n + quiet {
            s.push(match (!q.dark(x, y), !q.dark(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        s.push('\n');
        y += 2;
    }
    Ok(s)
}

/// The largest picture side read as it is; a bigger one is shrunk first (a
/// phone photo of a QR code has far more pixels than the code needs).
#[cfg(feature = "read")]
const READ_SIDE: u32 = 1600;

/// The text of the one QR code in greyscale pixels (`w * h` bytes, row by row).
#[cfg(feature = "read")]
pub fn read_grey(w: usize, h: usize, px: &[u8]) -> Result<String> {
    if px.len() != w * h || w == 0 || h == 0 {
        return Err(anyhow!("the picture is not whole"));
    }
    let mut img = rqrr::PreparedImage::prepare_from_greyscale(w, h, |x, y| px[y * w + x]);
    let mut found = Vec::new();
    for g in img.detect_grids() {
        if let Ok((_, text)) = g.decode() {
            if !found.contains(&text) {
                found.push(text);
            }
        }
    }
    match found.len() {
        0 => Err(anyhow!("no QR code found in the picture")),
        1 => Ok(found.remove(0)),
        _ => Err(anyhow!("more than one QR code in the picture; show only one")),
    }
}

/// The text of the one QR code in a PNG, JPEG or WebP file.
#[cfg(feature = "read")]
pub fn read_image(bytes: &[u8]) -> Result<String> {
    let img = image::load_from_memory(bytes).map_err(|_| anyhow!("not a PNG, JPEG or WebP picture"))?;
    let img = if img.width().max(img.height()) > READ_SIDE { img.thumbnail(READ_SIDE, READ_SIDE) } else { img };
    let g = img.to_luma8();
    read_grey(g.width() as usize, g.height() as usize, g.as_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_terminal_qr_is_square_and_quiet_zoned() {
        let t = terminal("pharos-relay:TEST").unwrap();
        let lines: Vec<&str> = t.lines().collect();
        let w = lines[0].chars().count();
        assert!(lines.iter().all(|l| l.chars().count() == w));
        assert!(lines[0].chars().all(|c| c == '█' || c == '▀'), "the top edge is quiet zone");
        assert!((w + 1) / 2 <= lines.len() + 1 && lines.len() <= (w + 1) / 2 + 1);
    }

    #[test]
    fn a_text_too_long_for_a_qr_code_is_refused() {
        assert!(Qr::new(&"A".repeat(3000)).is_ok_and(|q| q.side() > 100));
        assert!(Qr::new(&"a".repeat(8000)).is_err());
    }

    #[cfg(feature = "read")]
    mod read {
        use super::super::*;

        const CODE: &str = "pharos-pair:AEBAGBAFAYDQQCIKBMGA2DQPCAIREEYUCULBOGAZDINRYHI6D4QCCIRDEQSSMJZIFEVCWLBNFYXTAMJS";

        #[test]
        fn a_drawn_code_reads_back_from_png_jpeg_and_webp() {
            let png = png(CODE).unwrap();
            assert_eq!(read_image(&png).unwrap(), CODE);
            let img = image::load_from_memory(&png).unwrap();
            for format in [image::ImageFormat::Jpeg, image::ImageFormat::WebP] {
                let mut out = std::io::Cursor::new(Vec::new());
                img.to_rgb8().write_to(&mut out, format).unwrap();
                assert_eq!(read_image(out.get_ref()).unwrap(), CODE, "{format:?}");
            }
        }

        #[test]
        fn a_large_photo_is_shrunk_and_still_reads() {
            // A screenshot-sized picture with the code somewhere in it.
            let (side, px) = Qr::new(CODE).unwrap().grey(12, 4);
            let code = image::GrayImage::from_raw(side as u32, side as u32, px).unwrap();
            let mut photo = image::GrayImage::from_pixel(3000, 4000, image::Luma([200]));
            image::imageops::overlay(&mut photo, &code, 900, 1500);
            let mut out = std::io::Cursor::new(Vec::new());
            photo.write_to(&mut out, image::ImageFormat::Png).unwrap();
            assert_eq!(read_image(out.get_ref()).unwrap(), CODE);
        }

        #[test]
        fn what_is_not_one_code_is_said_plainly() {
            assert!(read_image(b"not a picture").unwrap_err().to_string().contains("not a PNG"));
            let blank = image::GrayImage::from_pixel(300, 300, image::Luma([255]));
            let mut out = std::io::Cursor::new(Vec::new());
            blank.write_to(&mut out, image::ImageFormat::Png).unwrap();
            assert!(read_image(out.get_ref()).unwrap_err().to_string().contains("no QR code"));

            let (side, px) = Qr::new(CODE).unwrap().grey(6, 4);
            let a = image::GrayImage::from_raw(side as u32, side as u32, px).unwrap();
            let (side2, px2) = Qr::new("pharos-relay:OTHER").unwrap().grey(6, 4);
            let b = image::GrayImage::from_raw(side2 as u32, side2 as u32, px2).unwrap();
            let mut two = image::GrayImage::from_pixel(side as u32 + side2 as u32 + 40, side as u32 + 20, image::Luma([255]));
            image::imageops::overlay(&mut two, &a, 0, 0);
            image::imageops::overlay(&mut two, &b, side as i64 + 40, 0);
            let mut out = std::io::Cursor::new(Vec::new());
            two.write_to(&mut out, image::ImageFormat::Png).unwrap();
            assert!(read_image(out.get_ref()).unwrap_err().to_string().contains("more than one"));
        }
    }
}
