//! How bright a picture from the TV's capture service is, over a part of it (`service/png.js`): PNG, 8-bit RGB or
//! RGBA, as the capture service writes it.

use crate::error::{Fail, Res};
use std::io::Read;

fn paeth(a: i32, b: i32, c: i32) -> i32 {
    let p = a + b - c;
    let (pa, pb, pc) = ((p - a).abs(), (p - b).abs(), (p - c).abs());
    if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c }
}

fn u32be(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The mean brightness (0-255, as luma) over x0..x1, y0..y1, given as fractions of the picture.
pub fn brightness(png: &[u8], x0: f64, y0: f64, x1: f64, y1: f64) -> Res<f64> {
    if png.len() < 33 || u32be(png, 0) != 0x89504e47 || &png[12..16] != b"IHDR" {
        return Err(Fail::new("not a PNG"));
    }
    let (w, h) = (u32be(png, 16) as usize, u32be(png, 20) as usize);
    let bpp = match png[25] { 2 => 3, 6 => 4, _ => 0 };
    if png[24] != 8 || bpp == 0 || png[28] != 0 {
        return Err(Fail::new(format!("a PNG it doesn't read (depth {}, colour type {}, interlace {})", png[24], png[25], png[28])));
    }
    let mut idat = vec![];
    let mut at = 8;
    while at + 8 <= png.len() {
        let len = u32be(png, at) as usize;
        let kind = &png[at + 4..at + 8];
        if kind == b"IDAT" {
            idat.extend_from_slice(&png[at + 8..(at + 8 + len).min(png.len())]);
        }
        if kind == b"IEND" {
            break;
        }
        at += 12 + len;
    }
    let mut raw = vec![];
    flate2::read::ZlibDecoder::new(&idat[..]).read_to_end(&mut raw).map_err(|e| Fail::new(e.to_string()))?;
    let stride = w * bpp;
    if raw.len() < h * (stride + 1) {
        return Err(Fail::new("a PNG cut short"));
    }
    let left = (x0 * w as f64).floor() as usize;
    let right = (x1 * w as f64).ceil() as usize;
    let top = (y0 * h as f64).floor() as usize;
    let bottom = (y1 * h as f64).ceil() as usize;
    let (mut sum, mut n) = (0f64, 0u64);
    for y in 0..bottom.min(h) {
        let at = y * (stride + 1) + 1;
        let filter = raw[at - 1];
        if filter > 4 {
            return Err(Fail::new(format!("a PNG row with filter {filter}")));
        }
        if filter != 0 {
            for i in 0..stride {
                let a = if i >= bpp { raw[at + i - bpp] as i32 } else { 0 };
                let b = if y > 0 { raw[at + i - stride - 1] as i32 } else { 0 };
                let c = if y > 0 && i >= bpp { raw[at + i - stride - 1 - bpp] as i32 } else { 0 };
                let add = match filter { 1 => a, 2 => b, 3 => (a + b) >> 1, _ => paeth(a, b, c) };
                raw[at + i] = raw[at + i].wrapping_add(add as u8);
            }
        }
        if y >= top {
            for x in left..right.min(w) {
                let p = at + x * bpp;
                sum += 0.299 * raw[p] as f64 + 0.587 * raw[p + 1] as f64 + 0.114 * raw[p + 2] as f64;
                n += 1;
            }
        }
    }
    Ok(if n > 0 { sum / n as f64 } else { 0.0 })
}
