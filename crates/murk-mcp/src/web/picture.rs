//! A picture for the agent: decoded here, made smaller and written out again, so
//! nothing of the original file but its pixels gets through.

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageFormat, ImageReader, Limits, Rgb, RgbImage};
use std::io::Cursor;

const SIDE: u32 = 16_384;
/// The decoders take several times this in bytes, whatever limit they are given.
const PIXELS: u64 = 25_000_000;
const MEMORY: u64 = 256 * 1024 * 1024;
/// Passes over a JPEG. A real one has about ten; a small file can ask for so many
/// that decoding takes minutes.
const SCANS: usize = 100;
/// Bytes of a lossless WebP image. Its decoding tables, which no limit covers, can
/// take hundreds of times as much.
const LOSSLESS: usize = 1_000_000;
/// Longest side of what the agent gets.
const SHOWN: u32 = 1024;
const QUALITY: u8 = 80;

#[derive(Clone)]
pub struct Picture {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Takes a while and a lot of memory: run it off the async threads. Of an
/// animation, only the first frame is decoded.
pub fn still(bytes: &[u8]) -> Result<Picture, String> {
    let open = || {
        let mut r = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|_| "the picture cannot be read")?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(SIDE);
        limits.max_image_height = Some(SIDE);
        limits.max_alloc = Some(MEMORY);
        r.limits(limits);
        match r.format() {
            Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP) => {
                Ok(r)
            }
            _ => Err("only png, jpeg, gif and webp pictures can be looked at"),
        }
    };
    // The size is in the header, so this decodes nothing.
    let (width, height) = open()?
        .into_dimensions()
        .map_err(|_| "the picture is damaged or far too large")?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > PIXELS {
        return Err(format!("the picture is too large: {width} by {height}"));
    }
    // Inside picture data this pair cannot occur.
    let scans = || bytes.windows(2).filter(|w| *w == [0xff, 0xda]).count();
    if (bytes.starts_with(b"RIFF") && !webp_fits(bytes, width, height))
        || (bytes.starts_with(&[0xff, 0xd8]) && scans() > SCANS)
    {
        return Err("the picture is damaged or far too large".into());
    }
    let full = open()?
        .decode()
        .map_err(|_| "the picture is damaged or far too large")?;
    let small = if width.max(height) > SHOWN {
        full.thumbnail(SHOWN, SHOWN)
    } else {
        full
    };
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, QUALITY)
        .encode_image(&on_white(&small))
        .map_err(|_| "the picture cannot be converted")?;
    Ok(Picture {
        jpeg,
        width,
        height,
    })
}

/// Whether every image inside a WebP file is within the size the file states. The
/// decoder unpacks one before it compares.
pub(super) fn webp_fits(file: &[u8], width: u32, height: u32) -> bool {
    fn chunks(mut rest: &[u8], fits: &impl Fn(u32, u32) -> bool, nested: bool) -> bool {
        while let Some((head, body)) = rest.split_at_checked(8) {
            let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
            let data = &body[..size.min(body.len())];
            let ok = match &head[..4] {
                b"VP8 " => data.get(6..10).is_none_or(|d| {
                    let side = |a, b| u32::from(u16::from_le_bytes([a, b]) & 0x3fff);
                    fits(side(d[0], d[1]), side(d[2], d[3]))
                }),
                b"VP8L" | b"ALPH" if data.len() > LOSSLESS => false,
                b"ALPH" => true,
                b"VP8L" => data.get(1..5).is_none_or(|d| {
                    let bits = u32::from_le_bytes([d[0], d[1], d[2], d[3]]);
                    fits((bits & 0x3fff) + 1, (bits >> 14 & 0x3fff) + 1)
                }),
                b"ANMF" if !nested => data.get(16..).is_none_or(|d| chunks(d, fits, true)),
                // In a frame, the decoder takes some for a picture whatever the name.
                _ => !nested,
            };
            if !ok {
                return false;
            }
            // Chunks are padded to an even length.
            rest = body.get(size.saturating_add(size & 1)..).unwrap_or(&[]);
        }
        true
    }
    let fits = |w, h| w <= width && h <= height;
    file.get(12..).is_some_and(|f| chunks(f, &fits, false))
}

fn on_white(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let over = |c: u8| {
            let (c, a) = (u32::from(c), u32::from(a));
            ((c * a + 255 * (255 - a)) / 255) as u8
        };
        Rgb([over(r), over(g), over(b)])
    })
}
