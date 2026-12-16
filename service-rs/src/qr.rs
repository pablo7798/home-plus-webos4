//! A QR code for a short text (a link), as a PNG (`service/qr.js`): byte mode, error correction M, versions 1-10
//! (up to 213 bytes), after Project Nayuki's QR Code generator (MIT). The PNG is greyscale.

use crate::error::{Fail, Res};
use std::io::Write;

const ECC_PER_BLOCK: [usize; 11] = [0, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26];
const BLOCKS: [usize; 11] = [0, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5];

fn raw_modules(ver: usize) -> usize {
    let mut n = (16 * ver + 128) * ver + 64;
    if ver >= 2 {
        let align = ver / 7 + 2;
        n -= (25 * align - 10) * align - 55;
        if ver >= 7 {
            n -= 36;
        }
    }
    n
}

fn data_codewords(ver: usize) -> usize {
    raw_modules(ver) / 8 - ECC_PER_BLOCK[ver] * BLOCKS[ver]
}

fn mul(x: u32, y: u32) -> u32 {
    let mut z: u32 = 0;
    for i in (0..8).rev() {
        z = (z << 1) ^ ((z >> 7) * 0x11d);
        z ^= ((y >> i) & 1) * x;
    }
    z
}

fn divisor(degree: usize) -> Vec<u32> {
    let mut r = vec![0u32; degree];
    r[degree - 1] = 1;
    let mut root = 1;
    for _ in 0..degree {
        for j in 0..r.len() {
            r[j] = mul(r[j], root);
            if j + 1 < r.len() {
                r[j] ^= r[j + 1];
            }
        }
        root = mul(root, 0x02);
    }
    r
}

fn remainder(data: &[u32], div: &[u32]) -> Vec<u32> {
    let mut r: std::collections::VecDeque<u32> = std::iter::repeat(0).take(div.len()).collect();
    for &b in data {
        let factor = b ^ r.pop_front().unwrap_or(0);
        r.push_back(0);
        for (i, &c) in div.iter().enumerate() {
            r[i] ^= mul(c, factor);
        }
    }
    r.into_iter().collect()
}

fn codewords(text: &str) -> Res<(usize, Vec<u32>)> {
    let bytes = text.as_bytes();
    let mut ver = 1;
    while ver <= 10 && 4 + (if ver < 10 { 8 } else { 16 }) + bytes.len() * 8 > data_codewords(ver) * 8 {
        ver += 1;
    }
    if ver > 10 {
        return Err(Fail::new("too long for a QR code here"));
    }
    let mut bits: Vec<u32> = vec![];
    let put = |bits: &mut Vec<u32>, v: u32, n: usize| {
        for i in (0..n).rev() {
            bits.push((v >> i) & 1);
        }
    };
    put(&mut bits, 4, 4);
    put(&mut bits, bytes.len() as u32, if ver < 10 { 8 } else { 16 });
    for &b in bytes {
        put(&mut bits, b as u32, 8);
    }
    let cap = data_codewords(ver) * 8;
    let n = 4.min(cap - bits.len());
    put(&mut bits, 0, n);
    let n = (8 - bits.len() % 8) % 8;
    put(&mut bits, 0, n);
    let mut pad = 0xec;
    while bits.len() < cap {
        put(&mut bits, pad, 8);
        pad ^= 0xec ^ 0x11;
    }
    let data: Vec<u32> = bits.chunks(8).map(|c| c.iter().fold(0, |a, &b| (a << 1) | b)).collect();

    let (nblocks, ecc, raw) = (BLOCKS[ver], ECC_PER_BLOCK[ver], raw_modules(ver) / 8);
    let nshort = nblocks - raw % nblocks;
    let short_len = raw / nblocks;
    let div = divisor(ecc);
    let mut blocks: Vec<Vec<u32>> = vec![];
    let mut k = 0;
    for i in 0..nblocks {
        let len = short_len - ecc + if i < nshort { 0 } else { 1 };
        let mut dat: Vec<u32> = data[k..(k + len).min(data.len())].to_vec();
        k += dat.len();
        let e = remainder(&dat, &div);
        if i < nshort {
            dat.push(0);
        }
        dat.extend(e);
        blocks.push(dat);
    }
    let mut out = vec![];
    for i in 0..blocks[0].len() {
        for (j, b) in blocks.iter().enumerate() {
            if i != short_len - ecc || j >= nshort {
                out.push(b[i]);
            }
        }
    }
    Ok((ver, out))
}

fn mask(m: usize, x: usize, y: usize) -> bool {
    match m {
        0 => (x + y) % 2 == 0,
        1 => y % 2 == 0,
        2 => x % 3 == 0,
        3 => (x + y) % 3 == 0,
        4 => (x / 3 + y / 2) % 2 == 0,
        5 => (x * y) % 2 + (x * y) % 3 == 0,
        6 => ((x * y) % 2 + (x * y) % 3) % 2 == 0,
        _ => ((x + y) % 2 + (x * y) % 3) % 2 == 0,
    }
}

/// The modules (true: dark), as rows.
pub fn encode(text: &str) -> Res<Vec<Vec<bool>>> {
    let (ver, out) = codewords(text)?;
    let size = ver * 4 + 17;
    let mut grid = vec![vec![false; size]; size];
    let mut fixed = vec![vec![false; size]; size];
    fn set(grid: &mut [Vec<bool>], fixed: &mut [Vec<bool>], x: i64, y: i64, dark: bool) {
        grid[y as usize][x as usize] = dark;
        fixed[y as usize][x as usize] = true;
    }
    let s = size as i64;
    for i in 0..s {
        set(&mut grid, &mut fixed, 6, i, i % 2 == 0);
        set(&mut grid, &mut fixed, i, 6, i % 2 == 0);
    }
    for (cx, cy) in [(3, 3), (s - 4, 3), (3, s - 4)] {
        for dy in -4i64..=4 {
            for dx in -4i64..=4 {
                let (x, y) = (cx + dx, cy + dy);
                let d = dx.abs().max(dy.abs());
                if x >= 0 && x < s && y >= 0 && y < s {
                    set(&mut grid, &mut fixed, x, y, d != 2 && d != 4);
                }
            }
        }
    }
    if ver > 1 {
        let n = ver / 7 + 2;
        let step = ((ver * 4 + 4) as f64 / (n * 2 - 2) as f64).ceil() as i64 * 2;
        let mut pos: Vec<i64> = vec![6];
        let mut p = s - 7;
        while pos.len() < n {
            pos.insert(1, p);
            p -= step;
        }
        for (i, &x) in pos.iter().enumerate() {
            for (j, &y) in pos.iter().enumerate() {
                if (i == 0 && j == 0) || (i == 0 && j == n - 1) || (i == n - 1 && j == 0) {
                    continue;
                }
                for dy in -2i64..=2 {
                    for dx in -2i64..=2 {
                        set(&mut grid, &mut fixed, x + dx, y + dy, dx.abs().max(dy.abs()) != 1);
                    }
                }
            }
        }
    }
    let format = |grid: &mut Vec<Vec<bool>>, fixed: &mut Vec<Vec<bool>>, m: u32| {
        let d = m;
        let mut r = d;
        for _ in 0..10 {
            r = (r << 1) ^ ((r >> 9) * 0x537);
        }
        let bits = ((d << 10) | r) ^ 0x5412;
        let bit = |i: u32| (bits >> i) & 1 == 1;
        for i in 0..=5 {
            set(grid, fixed, 8, i as i64, bit(i));
        }
        set(grid, fixed, 8, 7, bit(6));
        set(grid, fixed, 8, 8, bit(7));
        set(grid, fixed, 7, 8, bit(8));
        for i in 9..15 {
            set(grid, fixed, 14 - i as i64, 8, bit(i));
        }
        for i in 0..8 {
            set(grid, fixed, s - 1 - i as i64, 8, bit(i));
        }
        for i in 8..15 {
            set(grid, fixed, 8, s - 15 + i as i64, bit(i));
        }
        set(grid, fixed, 8, s - 8, true);
    };
    format(&mut grid, &mut fixed, 0);
    if ver >= 7 {
        let mut r = ver as u32;
        for _ in 0..12 {
            r = (r << 1) ^ ((r >> 11) * 0x1f25);
        }
        let bits = ((ver as u32) << 12) | r;
        for i in 0..18 {
            let dark = (bits >> i) & 1 == 1;
            let (a, b) = (s - 11 + (i % 3) as i64, (i / 3) as i64);
            set(&mut grid, &mut fixed, a, b, dark);
            set(&mut grid, &mut fixed, b, a, dark);
        }
    }

    let mut i = 0usize;
    let mut right = s - 1;
    while right >= 1 {
        if right == 6 {
            right = 5;
        }
        for v in 0..s {
            for j in 0..2 {
                let x = right - j;
                let y = if ((right + 1) & 2) == 0 { s - 1 - v } else { v };
                let (xu, yu) = (x as usize, y as usize);
                if !fixed[yu][xu] && i < out.len() * 8 {
                    grid[yu][xu] = ((out[i >> 3] >> (7 - (i & 7))) & 1) == 1;
                    i += 1;
                }
            }
        }
        right -= 2;
    }

    let mut best: Option<(i64, Vec<Vec<bool>>, u32)> = None;
    for m in 0..8u32 {
        let g: Vec<Vec<bool>> = grid
            .iter()
            .enumerate()
            .map(|(y, row)| row.iter().enumerate().map(|(x, &dark)| if !fixed[y][x] && mask(m as usize, x, y) { !dark } else { dark }).collect())
            .collect();
        let mut score: i64 = 0;
        let mut dark_n: i64 = 0;
        for y in 0..size {
            for x in 0..size {
                if g[y][x] {
                    dark_n += 1;
                }
                if x < size - 1 && y < size - 1 && g[y][x] == g[y][x + 1] && g[y][x] == g[y + 1][x] && g[y][x] == g[y + 1][x + 1] {
                    score += 3;
                }
            }
        }
        for a in 0..size {
            let col: Vec<bool> = g.iter().map(|row| row[a]).collect();
            for line in [&g[a], &col] {
                let mut run = 1;
                for k in 1..=size {
                    if k < size && line[k] == line[k - 1] {
                        run += 1;
                        continue;
                    }
                    if run >= 5 {
                        score += run - 2;
                    }
                    run = 1;
                }
            }
        }
        let ss = (size * size) as i64;
        score += ((dark_n * 20 - ss * 10).abs() / ss) * 10;
        if best.as_ref().map(|b| score < b.0).unwrap_or(true) {
            best = Some((score, g, m));
        }
    }
    let (_, g, m) = best.unwrap();
    grid = g;
    format(&mut grid, &mut fixed, m);
    Ok(grid)
}

pub fn crc32(buf: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let t = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (n, e) in t.iter_mut().enumerate() {
            let mut c = n as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb88320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    });
    let mut c = 0xffffffffu32;
    for &b in buf {
        c = t[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    c ^ 0xffffffff
}

pub fn chunk(kind: &str, data: &[u8]) -> Vec<u8> {
    let mut td = kind.as_bytes().to_vec();
    td.extend_from_slice(data);
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend_from_slice(&td);
    out.extend_from_slice(&crc32(&td).to_be_bytes());
    out
}

pub fn deflate(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = e.write_all(data);
    e.finish().unwrap_or_default()
}

/// The QR code as a PNG: dark modules on white, `scale` pixels each, with the standard's 4-module margin.
pub fn png(text: &str, scale: usize) -> Res<Vec<u8>> {
    let grid = encode(text)?;
    let n = grid.len() + 8;
    let px = n * scale;
    let mut rows = Vec::with_capacity(px * (px + 1));
    for y in 0..px {
        let mut row = vec![255u8; px + 1];
        row[0] = 0;
        let gy = (y / scale) as i64 - 4;
        for x in 0..px {
            let gx = (x / scale) as i64 - 4;
            if gy >= 0 && (gy as usize) < grid.len() && gx >= 0 && (gx as usize) < grid.len() && grid[gy as usize][gx as usize] {
                row[x + 1] = 0;
            }
        }
        rows.extend(row);
    }
    let mut ihdr = vec![0u8; 13];
    ihdr[0..4].copy_from_slice(&(px as u32).to_be_bytes());
    ihdr[4..8].copy_from_slice(&(px as u32).to_be_bytes());
    ihdr[8] = 8;
    let mut out = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    out.extend(chunk("IHDR", &ihdr));
    out.extend(chunk("IDAT", &deflate(&rows)));
    out.extend(chunk("IEND", &[]));
    Ok(out)
}
