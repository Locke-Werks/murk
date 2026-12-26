//! A picture for the agent: decoded here, made smaller and written out again, so
//! nothing of the original file but its pixels gets through.

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageFormat, ImageReader, Limits, Rgb, RgbImage};
use std::io::Cursor;

const SIDE: u32 = 16_384;
const PIXELS: u64 = 50_000_000;
const MEMORY: u64 = 256 * 1024 * 1024;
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
