//! Which downloaded pictures are played. Decided from the file alone, without
//! making a picture of it.

/// Playing decodes every frame at full size on the window's own thread.
const MAX_PIXELS: usize = 1280 * 720;
const MAX_SIDE: usize = 4096;
const MAX_FRAMES: usize = 1000;
/// What a careless encoder may write past the end of a frame.
const SLACK: usize = 4096;

/// Whether this is a GIF of more than one frame, small enough to play. Anything
/// else, a damaged GIF included, is shown as a still picture.
pub fn moves(file: &[u8]) -> bool {
    frames(file).is_some_and(|n| (2..=MAX_FRAMES).contains(&n))
}

/// The number of frames, or `None` for what is not to be played whatever it holds.
fn frames(file: &[u8]) -> Option<usize> {
    let mut r = Reader { file, at: 0 };
    if !matches!(r.take(6)?, b"GIF87a" | b"GIF89a") {
        return None;
    }
    let (width, height) = (r.number()?, r.number()?);
    if width == 0
        || height == 0
        || width.max(height) > MAX_SIDE
        || width.saturating_mul(height) > MAX_PIXELS
    {
        return None;
    }
    let flags = r.take(3)?[0];
    r.palette(flags)?;
    let mut frames = 0;
    // Many encoders leave the closing byte out.
    while let Some(kind) = r.take(1) {
        match kind[0] {
            b'!' => {
                r.take(1)?;
                r.blocks()?;
            }
            b',' => {
                let (x, y) = (r.number()?, r.number()?);
                let (w, h) = (r.number()?, r.number()?);
                if x + w > width || y + h > height {
                    return None;
                }
                let flags = r.take(1)?[0];
                r.palette(flags)?;
                let bits = r.take(1)?[0];
                let from = r.at;
                r.blocks()?;
                if !fits(&file[from..r.at], bits, w * h) {
                    return None;
                }
                frames += 1;
                if frames > MAX_FRAMES {
                    return None;
                }
            }
            _ => break,
        }
    }
    Some(frames)
}

/// Whether a frame's data unpacks to no more than its pixels. Qt goes on unpacking
/// after the last one, and a few megabytes can hold minutes of that. Only the length
/// of what each code stands for is followed here, the way Qt reads the codes.
fn fits(blocks: &[u8], bits: u8, pixels: usize) -> bool {
    const FULL: usize = 4096;
    if !(1..=8).contains(&bits) {
        return false;
    }
    let clear = 1usize << bits;
    let mut lengths = [1usize; FULL];
    let (mut next, mut size) = (clear + 2, u32::from(bits) + 1);
    // The length of the code before, once there is one since the last reset.
    let mut before: Option<usize> = None;
    let (mut held, mut count) = (0u32, 0u32);
    let mut work = 0;
    let mut rest = blocks;
    while let Some((&n, after)) = rest.split_first() {
        let Some((data, after)) = after.split_at_checked(usize::from(n)) else {
            return false;
        };
        rest = after;
        for &byte in data {
            held |= u32::from(byte) << count;
            count += 8;
            while count >= size {
                let code = held as usize & ((1 << size) - 1);
                held >>= size;
                count -= size;
                if code == clear {
                    (next, size, before) = (clear + 2, u32::from(bits) + 1, None);
                    work += 1;
                } else if code == clear + 1 {
                    return work <= pixels + SLACK;
                } else {
                    let length = match before {
                        Some(b) if code == next => b + 1,
                        _ if code < next => lengths[code],
                        _ => return false,
                    };
                    if let Some(b) = before
                        && next < FULL
                    {
                        lengths[next] = b + 1;
                        next += 1;
                        if next == 1 << size && next < FULL {
                            size += 1;
                        }
                    }
                    before = Some(length);
                    work += length;
                }
                if work > pixels + SLACK {
                    return false;
                }
            }
        }
    }
    true
}

struct Reader<'a> {
    file: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let part = self.file.get(self.at..self.at + n)?;
        self.at += n;
        Some(part)
    }

    fn number(&mut self) -> Option<usize> {
        let b = self.take(2)?;
        Some(usize::from(u16::from_le_bytes([b[0], b[1]])))
    }

    fn palette(&mut self, flags: u8) -> Option<()> {
        if flags & 0x80 != 0 {
            self.take(3 << ((flags & 7) + 1))?;
        }
        Some(())
    }

    /// Data blocks up to and including the empty one that ends them.
    fn blocks(&mut self) -> Option<()> {
        loop {
            let n = usize::from(self.take(1)?[0]);
            if n == 0 {
                return Some(());
            }
            self.take(n)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gif(width: u16, height: u16, frames: usize) -> Vec<u8> {
        let mut v = b"GIF89a".to_vec();
        v.extend(width.to_le_bytes());
        v.extend(height.to_le_bytes());
        // A palette of two colors.
        v.extend([0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
        for _ in 0..frames {
            v.extend([b'!', 0xF9, 4, 0, 5, 0, 0, 0]);
            v.push(b',');
            v.extend([0; 4]);
            v.extend(width.to_le_bytes());
            v.extend(height.to_le_bytes());
            v.extend([0, 2, 2, 0x44, 0x01, 0]);
        }
        v.push(b';');
        v
    }

    #[test]
    fn only_animated_gifs_move() {
        assert!(moves(&gif(200, 100, 2)));
        assert!(!moves(&gif(200, 100, 1)));
        assert!(!moves(&gif(200, 100, 0)));
        for other in [
            &b"\x89PNG\r\n\x1a\n and so on"[..],
            b"",
            b"GIF",
            b"GIF89a",
            b"<svg/>",
        ] {
            assert!(!moves(other));
        }
    }

    #[test]
    fn large_ones_stay_still() {
        assert!(moves(&gif(1280, 720, 2)));
        assert!(!moves(&gif(1280, 721, 2)));
        assert!(!moves(&gif(4097, 1, 2)));
        assert!(!moves(&gif(65535, 65535, 2)));
        assert!(!moves(&gif(0, 10, 2)));
        assert!(moves(&gif(10, 10, MAX_FRAMES)));
        assert!(!moves(&gif(10, 10, MAX_FRAMES + 1)));
    }

    /// Codes of growing size, as an encoder writes them, in blocks.
    fn pack(codes: impl Iterator<Item = usize>, bits: u32) -> Vec<u8> {
        let (clear, mut next, mut size) = (1 << bits, (1 << bits) + 1, bits + 1);
        let (mut bytes, mut held, mut count) = (Vec::new(), 0u32, 0);
        for code in codes {
            held |= (code as u32) << count;
            count += size;
            while count >= 8 {
                bytes.push(held as u8);
                held >>= 8;
                count -= 8;
            }
            if code == clear {
                (next, size) = (clear + 1, bits + 1);
            } else if next < 4096 {
                next += 1;
                if next == 1 << size && next < 4096 {
                    size += 1;
                }
            }
        }
        bytes.push(held as u8);
        let mut out = Vec::new();
        for b in bytes.chunks(255) {
            out.push(b.len() as u8);
            out.extend(b);
        }
        out.push(0);
        out
    }

    #[test]
    fn a_frame_that_unpacks_to_far_more_than_it_shows_stays_still() {
        // Each code stands for one pixel more than the one before it.
        let steep = |n: usize| [4].into_iter().chain([0]).chain(6..6 + n);
        // The reset at the start counts for one.
        let pixels = |n: usize| 2 + (2..2 + n).sum::<usize>();
        assert!(fits(&pack(steep(4000), 2), 2, pixels(4000)));
        assert!(fits(&pack(steep(4000), 2), 2, pixels(4000) - SLACK));
        assert!(!fits(&pack(steep(4000), 2), 2, pixels(4000) - SLACK - 1));
        // The longest code over and over: little to load, minutes to unpack.
        let bomb = pack(steep(4090).chain(std::iter::repeat_n(4095, 700_000)), 2);
        assert!(bomb.len() < 1_100_000);
        assert!(!fits(&bomb, 2, MAX_PIXELS));
        // Nothing but resets costs time too.
        let resets = pack(std::iter::repeat_n(4, 2_000_000), 2);
        assert!(!fits(&resets, 2, 10_000));
    }

    #[test]
    fn damaged_files_stay_still() {
        let whole = gif(10, 10, 3);
        let unclosed = &whole[..whole.len() - 1];
        assert!(moves(unclosed));
        for n in 0..unclosed.len() {
            // Never a panic, and no frame counted that is cut short.
            let counted = frames(&whole[..n]).unwrap_or(0);
            assert!(counted < 3, "{n}");
        }
        // A frame that reaches outside the picture.
        let mut outside = gif(10, 10, 2);
        let at = outside.iter().position(|b| *b == b',').unwrap();
        outside[at + 1] = 1;
        assert!(!moves(&outside));
    }
}
