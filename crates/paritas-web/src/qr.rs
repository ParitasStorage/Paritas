//! QR codes, for an authenticator app to read a secret from the page: bytes,
//! error correction M, versions 1 to 9 (up to 180 bytes). No more is needed,
//! and no library for it.

/// For each version from 1: error correction bytes of a block, then how many
/// blocks of how many data bytes there are.
const BLOCKS: [(usize, &[(usize, usize)]); 9] = [
    (10, &[(1, 16)]),
    (16, &[(1, 28)]),
    (26, &[(1, 44)]),
    (18, &[(2, 32)]),
    (24, &[(2, 43)]),
    (16, &[(4, 27)]),
    (18, &[(4, 31)]),
    (22, &[(2, 38), (2, 39)]),
    (22, &[(3, 36), (2, 37)]),
];

/// Where the small squares are, but for the first, at 6.
const ALIGNMENT: [&[usize]; 9] = [
    &[],
    &[18],
    &[22],
    &[26],
    &[30],
    &[34],
    &[22, 38],
    &[24, 42],
    &[26, 46],
];

/// Multiplies in the field of 256 elements that QR codes compute in.
fn times(a: u8, b: u8) -> u8 {
    let mut out = 0u8;
    for bit in (0..8).rev() {
        out = out << 1 ^ if out & 0x80 != 0 { 0x1d } else { 0 };
        if b >> bit & 1 == 1 {
            out ^= a;
        }
    }
    out
}

/// The `n` error correction bytes of `data`.
fn correction(data: &[u8], n: usize) -> Vec<u8> {
    // The generator polynomial, without its first coefficient, 1.
    let mut generator = vec![0u8; n];
    generator[n - 1] = 1;
    let mut root = 1u8;
    for _ in 0..n {
        for i in 0..n {
            generator[i] = times(generator[i], root);
            if i + 1 < n {
                generator[i] ^= generator[i + 1];
            }
        }
        root = times(root, 2);
    }
    let mut rest = vec![0u8; n];
    for b in data {
        let factor = b ^ rest.remove(0);
        rest.push(0);
        for (r, g) in rest.iter_mut().zip(&generator) {
            *r ^= times(*g, factor);
        }
    }
    rest
}

/// The squares: dark or not, and whether each is one that never changes.
struct Grid {
    size: usize,
    dark: Vec<bool>,
    fixed: Vec<bool>,
}

impl Grid {
    fn set(&mut self, x: usize, y: usize, dark: bool) {
        let at = y * self.size + x;
        self.dark[at] = dark;
        self.fixed[at] = true;
    }

    fn get(&self, x: usize, y: usize) -> bool {
        self.dark[y * self.size + x]
    }

    /// The parts every code of its version has.
    fn new(version: usize) -> Grid {
        let size = 17 + 4 * version;
        let mut g = Grid {
            size,
            dark: vec![false; size * size],
            fixed: vec![false; size * size],
        };
        for i in 0..size {
            g.set(6, i, i % 2 == 0);
            g.set(i, 6, i % 2 == 0);
        }
        // The three large squares, each with a light border.
        for (cx, cy) in [(3, 3), (size - 4, 3), (3, size - 4)] {
            for dy in -4i32..=4 {
                for dx in -4i32..=4 {
                    let (x, y) = (cx as i32 + dx, cy as i32 + dy);
                    let far = dx.abs().max(dy.abs());
                    if (0..size as i32).contains(&x) && (0..size as i32).contains(&y) {
                        g.set(x as usize, y as usize, far != 2 && far != 4);
                    }
                }
            }
        }
        let centres = [&[6][..], ALIGNMENT[version - 1]].concat();
        let last = centres[centres.len() - 1];
        if version > 1 {
            for &cy in &centres {
                for &cx in &centres {
                    // Not where the large squares are.
                    if [(6, 6), (6, last), (last, 6)].contains(&(cx, cy)) {
                        continue;
                    }
                    for y in cy - 2..=cy + 2 {
                        for x in cx - 2..=cx + 2 {
                            let far = x.abs_diff(cx).max(y.abs_diff(cy));
                            g.set(x, y, far != 1);
                        }
                    }
                }
            }
        }
        g.format(0);
        if version >= 7 {
            let mut rest = version as u32;
            for _ in 0..12 {
                rest = (rest << 1) ^ ((rest >> 11) * 0x1f25);
            }
            let bits = (version as u32) << 12 | rest;
            for i in 0..18 {
                let (a, b) = (size - 11 + i % 3, i / 3);
                let dark = bits >> i & 1 == 1;
                g.set(a, b, dark);
                g.set(b, a, dark);
            }
        }
        g
    }

    /// Error correction M, and the mask used.
    fn format(&mut self, mask: u32) {
        // M is 0.
        let mut rest = mask;
        for _ in 0..10 {
            rest = (rest << 1) ^ ((rest >> 9) * 0x537);
        }
        let bits = (mask << 10 | rest) ^ 0x5412;
        let dark = |i: usize| bits >> i & 1 == 1;
        let size = self.size;
        for i in 0..6 {
            self.set(8, i, dark(i));
        }
        self.set(8, 7, dark(6));
        self.set(8, 8, dark(7));
        self.set(7, 8, dark(8));
        for i in 9..15 {
            self.set(14 - i, 8, dark(i));
        }
        for i in 0..8 {
            self.set(size - 1 - i, 8, dark(i));
        }
        for i in 8..15 {
            self.set(8, size - 15 + i, dark(i));
        }
        self.set(8, size - 8, true);
    }

    /// Puts the bytes in, in pairs of columns from the right.
    fn fill(&mut self, bytes: &[u8]) {
        let mut bit = 0;
        let mut right = self.size - 1;
        loop {
            // The column of the dotted line is left out.
            if right == 6 {
                right = 5;
            }
            for i in 0..self.size {
                let up = (right + 1) & 2 == 0;
                let y = if up { self.size - 1 - i } else { i };
                for x in [right, right - 1] {
                    let at = y * self.size + x;
                    if !self.fixed[at] && bit < bytes.len() * 8 {
                        self.dark[at] = bytes[bit / 8] >> (7 - bit % 8) & 1 == 1;
                        bit += 1;
                    }
                }
            }
            if right < 2 {
                return;
            }
            right -= 2;
        }
    }

    fn mask(&mut self, mask: u32) {
        for y in 0..self.size {
            for x in 0..self.size {
                let turn = match mask {
                    0 => (x + y) % 2 == 0,
                    1 => y % 2 == 0,
                    2 => x % 3 == 0,
                    3 => (x + y) % 3 == 0,
                    4 => (x / 3 + y / 2) % 2 == 0,
                    5 => x * y % 2 + x * y % 3 == 0,
                    6 => (x * y % 2 + x * y % 3) % 2 == 0,
                    _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
                };
                let at = y * self.size + x;
                self.dark[at] ^= turn && !self.fixed[at];
            }
        }
    }

    /// How hard it is to read: long runs, blocks, what looks like a large
    /// square, and too much of one kind.
    fn penalty(&self) -> usize {
        let n = self.size;
        let mut sum = 0;
        for turned in [false, true] {
            let at = |a: usize, b: usize| {
                if turned {
                    self.get(b, a)
                } else {
                    self.get(a, b)
                }
            };
            for b in 0..n {
                let line: Vec<bool> = (0..n).map(|a| at(a, b)).collect();
                sum += line
                    .chunk_by(|p, q| p == q)
                    .filter(|run| run.len() >= 5)
                    .map(|run| run.len() - 2)
                    .sum::<usize>();
                let square = [true, false, true, true, true, false, true];
                for i in 0..=n - 7 {
                    if line[i..i + 7] == square {
                        let light =
                            |r: std::ops::Range<usize>| r.clone().all(|k| k >= n || !line[k]);
                        if i >= 4 && light(i - 4..i) || light(i + 7..i + 11) {
                            sum += 40;
                        }
                    }
                }
            }
        }
        for y in 1..n {
            for x in 1..n {
                let c = self.get(x, y);
                if [(x - 1, y), (x, y - 1), (x - 1, y - 1)]
                    .iter()
                    .all(|(a, b)| self.get(*a, *b) == c)
                {
                    sum += 3;
                }
            }
        }
        let dark = self.dark.iter().filter(|d| **d).count();
        sum + (dark * 20 / (n * n)).abs_diff(10) * 10
    }
}

/// `text` as a QR code: its rows, `1` for a dark square. `None` if it is too
/// long.
pub fn encode(text: &str) -> Option<Vec<String>> {
    let bytes = text.as_bytes();
    let room = |v: &(usize, &[(usize, usize)])| v.1.iter().map(|(n, d)| n * d).sum::<usize>();
    // The mode and the length take 12 bits.
    let version = 1 + BLOCKS
        .iter()
        .position(|v| room(v) * 8 >= bytes.len() * 8 + 12)?;
    let (n_correction, groups) = BLOCKS[version - 1];

    // Mode 4 (bytes), the length, the text, and zeros to end it.
    let mut data = vec![0x40 | (bytes.len() >> 4) as u8, (bytes.len() << 4) as u8];
    for b in bytes {
        *data.last_mut()? |= b >> 4;
        data.push(b << 4);
    }
    data.truncate(room(&BLOCKS[version - 1]));
    let mut pad = [0xec, 0x11].iter().cycle();
    while data.len() < room(&BLOCKS[version - 1]) {
        data.push(*pad.next()?);
    }

    let mut blocks: Vec<&[u8]> = Vec::new();
    let mut rest = &data[..];
    for (n, len) in groups {
        for _ in 0..*n {
            let (block, more) = rest.split_at(*len);
            blocks.push(block);
            rest = more;
        }
    }
    let checks: Vec<Vec<u8>> = blocks.iter().map(|b| correction(b, n_correction)).collect();
    let longest = blocks.iter().map(|b| b.len()).max()?;
    let mut all: Vec<u8> = Vec::new();
    for i in 0..longest {
        all.extend(blocks.iter().filter_map(|b| b.get(i)));
    }
    for i in 0..n_correction {
        all.extend(checks.iter().map(|c| c[i]));
    }

    let best = (0..8)
        .map(|mask| {
            let mut g = Grid::new(version);
            g.fill(&all);
            g.mask(mask);
            g.format(mask);
            g
        })
        .min_by_key(Grid::penalty)?;
    Some(
        (0..best.size)
            .map(|y| {
                (0..best.size)
                    .map(|x| if best.get(x, y) { '1' } else { '0' })
                    .collect()
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of the standard: `01234567` at version 1-M has these
    /// error correction bytes.
    #[test]
    fn the_standards_error_correction() {
        let data = [
            0x10, 0x20, 0x0c, 0x56, 0x61, 0x80, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11,
            0xec, 0x11,
        ];
        let want = [0xa5, 0x24, 0xd4, 0xc1, 0xed, 0x36, 0xc7, 0x87, 0x2c, 0x55];
        assert_eq!(correction(&data, 10), want);
    }

    #[test]
    fn sizes() {
        for (len, size) in [(1, 21), (14, 21), (15, 25), (62, 33), (84, 37), (180, 53)] {
            let rows = encode(&"a".repeat(len)).unwrap();
            assert_eq!(rows.len(), size, "{len} bytes");
            assert!(rows.iter().all(|r| r.len() == size));
            assert!(rows[0].starts_with("1111111"), "a large square");
        }
        assert!(encode(&"a".repeat(181)).is_none());
    }

    /// Writes codes for another program to read (tried with OpenCV: it reads them all).
    #[test]
    #[ignore = "for checking with another program"]
    fn for_another_reader() {
        for len in 1..=180 {
            let text: String = (0..len)
                .map(|i| char::from(33 + (i * 7 + len) as u8 % 90))
                .collect();
            println!("QR {text} {}", encode(&text).unwrap().join("/"));
        }
    }
}
