//! Bounded decoding for slicer previews. Store premultiplied BGRA so invisible
//! RGB values cannot bleed into a scaled image. Shell receives opaque BGRA.
use crate::background;
use fast_image_resize::{
    FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer,
    images::{CroppedImageMut, Image, ImageRef},
};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;

pub(crate) const MAX_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const MAX_PICTURES: usize = 8;
const SIDE: u32 = 4096;
const PIXELS: u64 = 4 * 1024 * 1024;

pub(crate) struct Picture {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
    opaque: bool,
}

pub(crate) fn valid_size(w: u32, h: u32) -> bool {
    (1..=SIDE).contains(&w) && (1..=SIDE).contains(&h) && u64::from(w) * u64::from(h) <= PIXELS
}

// Shared by all the candidates of a document, including corrupt pictures.
pub(crate) struct Decoder {
    pixels_left: u64,
    attempts: usize,
}

impl Default for Decoder {
    fn default() -> Self {
        Self {
            pixels_left: PIXELS * 2,
            attempts: MAX_PICTURES,
        }
    }
}

impl Decoder {
    pub(crate) fn decode(&mut self, data: &[u8]) -> Option<Picture> {
        self.attempts = self.attempts.checked_sub(1)?;
        if data.is_empty() || data.len() > MAX_BYTES {
            return None;
        }
        // Some decoders tolerate truncated scans. An end marker inside
        // an EXIF thumbnail does not terminate the main JPEG.
        let end = data
            .iter()
            .rposition(|b| *b != 0 && !b.is_ascii_whitespace())?;
        let data = &data[..=end];
        let format = match image::guess_format(data).ok()? {
            ImageFormat::Png if data.ends_with(b"\0\0\0\0IEND\xaeB\x60\x82") => ImageFormat::Png,
            ImageFormat::Jpeg if data.ends_with(&[0xff, 0xd9]) => ImageFormat::Jpeg,
            _ => return None,
        };
        let mut reader = ImageReader::with_format(Cursor::new(data), format);
        let mut limits = Limits::default();
        limits.max_image_width = Some(SIDE);
        limits.max_image_height = Some(SIDE);
        limits.max_alloc = Some(48 * 1024 * 1024);
        reader.limits(limits);
        let mut decoder = reader.into_decoder().ok()?;
        let (w, h) = decoder.dimensions();
        if !valid_size(w, h) || decoder.total_bytes() > PIXELS * 8 {
            return None;
        }
        self.pixels_left = self.pixels_left.checked_sub(u64::from(w) * u64::from(h))?;
        let orientation = if format == ImageFormat::Jpeg {
            decoder.orientation().ok()
        } else {
            None
        };
        let mut image = DynamicImage::from_decoder(decoder).ok()?;
        if let Some(orientation) = orientation {
            image.apply_orientation(orientation);
        }
        let mut rgba = image.into_rgba8();
        let mut visible = false;
        let mut opaque = true;
        for pixel in rgba.pixels_mut() {
            let alpha = pixel.0[3];
            if alpha == 0 {
                opaque = false;
                pixel.0 = [0; 4];
                continue;
            }
            visible = true;
            pixel.0.swap(0, 2);
            if alpha != 255 {
                opaque = false;
                for channel in &mut pixel.0[..3] {
                    *channel = multiply(*channel, alpha);
                }
            }
        }
        visible.then_some(Picture {
            width: rgba.width(),
            height: rgba.height(),
            bgra: rgba.into_raw(),
            opaque,
        })
    }
}

#[inline]
fn multiply(channel: u8, alpha: u8) -> u8 {
    ((u16::from(channel) * u16::from(alpha) + 127) / 255) as u8
}

impl Picture {
    #[cfg(windows)]
    pub(crate) fn bytes(&self) -> usize {
        self.bgra.capacity()
    }

    pub(crate) fn area(&self) -> u32 {
        self.width * self.height
    }

    pub(crate) fn render(&self, size: usize) -> Result<Vec<u8>, &'static str> {
        let (w, h) = (self.width, self.height);
        let max = w.max(h);
        let fit = |dim: u32| ((dim * size as u32 + max / 2) / max).max(1);
        let (width, height) = (fit(w), fit(h));
        if self.opaque && w == size as u32 && h == size as u32 {
            return Ok(self.bgra.clone());
        }

        // Write into the centred rectangle of the final frame. A separate
        // scaled copy would cost another 4 MiB at 1024 px for transparent PNGs.
        let left = (size as u32 - width) / 2;
        let top = (size as u32 - height) / 2;
        let input = ImageRef::new(w, h, &self.bgra, PixelType::U8x4)
            .map_err(|_| "Invalid embedded image buffer")?;
        let mut frame = Image::new(size as u32, size as u32, PixelType::U8x4);
        let mut dest = CroppedImageMut::new(&mut frame, left, top, width, height)
            .map_err(|_| "Invalid embedded image bounds")?;
        // Resize premultiplied channels together. The resizer copies
        // matching dimensions without interpolation.
        let options = ResizeOptions::new()
            .use_alpha(false)
            .resize_alg(ResizeAlg::Convolution(FilterType::Bilinear));
        Resizer::new()
            .resize(&input, &mut dest, &options)
            .map_err(|_| "Cannot scale embedded image")?;
        let mut out = frame.into_vec();
        if self.opaque && width == height {
            return Ok(out);
        }

        let (left, top) = (left as usize, top as usize);
        let right = left + width as usize;
        for (y, line) in out.chunks_exact_mut(size * 4).enumerate() {
            let bg = background(y, size);
            let line = line.as_chunks_mut::<4>().0;
            if !(top..top + height as usize).contains(&y) {
                line.fill(bg);
                continue;
            }
            line[..left].fill(bg);
            line[right..].fill(bg);
            if self.opaque {
                continue;
            }
            for p in &mut line[left..right] {
                match *p {
                    [_, _, _, 255] => (),
                    [_, _, _, 0] => *p = bg,
                    [b, g, r, a] => {
                        let inv = 255 - a;
                        *p = [
                            b.saturating_add(multiply(bg[0], inv)),
                            g.saturating_add(multiply(bg[1], inv)),
                            r.saturating_add(multiply(bg[2], inv)),
                            255,
                        ];
                    }
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) fn encoded(w: u32, h: u32, color: [u8; 4], jpeg: bool) -> Vec<u8> {
    let image = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(w, h, image::Rgba(color)));
    let mut data = Cursor::new(Vec::new());
    if jpeg {
        DynamicImage::ImageRgb8(image.into_rgb8())
            .write_to(&mut data, ImageFormat::Jpeg)
            .unwrap();
    } else {
        image.write_to(&mut data, ImageFormat::Png).unwrap();
    }
    data.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_aspect_alpha_and_original_colours() {
        let red = encoded(80, 40, [247, 10, 9, 255], false);
        let mut decoder = Decoder::default();
        let picture = decoder.decode(&red).unwrap();
        let pixels = picture.render(80).unwrap();
        let p = pixels.as_chunks::<4>().0;
        assert_eq!(p[19 * 80], background(19, 80));
        assert_eq!(p[20 * 80], [9, 10, 247, 255]);
        assert_eq!(p[60 * 80], background(60, 80));
        let mixed = decoder
            .decode(&encoded(8, 8, [240, 0, 20, 128], false))
            .unwrap()
            .render(32)
            .unwrap();
        let bg = background(0, 32);
        assert!(mixed[2].abs_diff(120 + bg[2] / 2) <= 1);
        assert_eq!(mixed[3], 255);
        let jpeg = encoded(65, 30, [10, 210, 35, 255], true);
        let green = decoder.decode(&jpeg).unwrap().render(256).unwrap();
        assert!(green[4 * 128 * 256 + 1].abs_diff(210) < 5);
        assert!(decoder.decode(&jpeg[..jpeg.len() / 2]).is_none());
    }
    #[test]
    fn fits_odd_sizes_and_one_pixel_strips_without_touching_padding() {
        for (w, h) in [(9, 27), (27, 9), (1, 4096), (4096, 1), (73, 73)] {
            let data = encoded(w, h, [197, 50, 3, 170], false);
            let picture = Decoder::default().decode(&data).unwrap();
            for (size, third) in [(32, 11), (99, 33), (127, 42)] {
                let frame = picture.render(size).unwrap();
                let pixels = frame.as_chunks::<4>().0;
                let fit = |dim: u32| match dim {
                    1 => 1,
                    9 => third,
                    _ => size,
                };
                let left = (size - fit(w)) / 2;
                let top = (size - fit(h)) / 2;
                for (i, p) in pixels.iter().enumerate() {
                    let (x, y) = (i % size, i / size);
                    let bg = background(y, size);
                    if (left..left + fit(w)).contains(&x) && (top..top + fit(h)).contains(&y) {
                        let expected = [3, 50, 197].map(|v| multiply(v, 170));
                        for j in 0..3 {
                            assert!(p[j].abs_diff(expected[j] + multiply(bg[j], 85)) <= 1);
                        }
                        assert_eq!(p[3], 255);
                    } else {
                        assert_eq!(*p, bg);
                    }
                }
            }
        }
    }

    #[test]
    fn skips_blank_corrupt_and_excessive_pictures() {
        let mut decoder = Decoder::default();
        assert!(decoder.decode(&encoded(9, 9, [0; 4], false)).is_none());
        assert!(decoder.decode(b"\x89PNG\r\n\x1a\n").is_none());
        let png = encoded(32, 32, [200; 4], false);
        assert!(decoder.decode(&png[..png.len() - 1]).is_none());
        assert!(!valid_size(u32::MAX, u32::MAX));
        assert!(!valid_size(3000, 3000));
        assert!(decoder.decode(&encoded(4097, 1, [255; 4], false)).is_none());
    }
}
