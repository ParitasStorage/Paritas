//! Random words for a passphrase: what a program finds last, and people can type.
//!
//! `words.txt` is the English list of BIP 39, 2048 common words of which no two
//! begin with the same four letters. It is under the MIT license:
//!
//! > Copyright (c) 2013 Marek Palatinus, Pavol Rusnak, Aaron Voisine, Sean Bowe
//! >
//! > Permission is hereby granted, free of charge, to any person obtaining a copy of
//! > this software and associated documentation files (the "Software"), to deal in
//! > the Software without restriction, including without limitation the rights to
//! > use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
//! > the Software, and to permit persons to whom the Software is furnished to do so,
//! > subject to the following conditions:
//! >
//! > The above copyright notice and this permission notice shall be included in all
//! > copies or substantial portions of the Software.
//! >
//! > THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
//! > IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
//! > FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
//! > COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN
//! > AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION
//! > WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

const WORDS: &str = include_str!("words.txt");

/// How many words make a passphrase: each is worth 11 bits, and a guess takes the
/// fastest computer a good part of a second (see [`crate::crypt`]).
const MANY: usize = 6;

/// A passphrase of random words, with spaces between them.
pub fn passphrase() -> String {
    let words: Vec<&str> = WORDS.lines().collect();
    let mut random = [0; 2 * MANY];
    getrandom::fill(&mut random).expect("the system's randomness");
    let numbers = random.chunks_exact(2);
    // 2048 goes into 65536 without a rest: each word is as likely as any.
    let chosen =
        numbers.map(|n| words[usize::from(u16::from_le_bytes([n[0], n[1]])) % words.len()]);
    chosen.collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_whole() {
        let words: Vec<&str> = WORDS.lines().collect();
        assert_eq!(words.len(), 2048);
        assert!(words.windows(2).all(|w| w[0] < w[1]));
        let plain = |w: &&str| w.len() > 2 && w.bytes().all(|b| b.is_ascii_lowercase());
        assert!(words.iter().all(plain));
    }

    #[test]
    fn passphrases_are_good_enough_and_differ() {
        let first = passphrase();
        assert_eq!(first.split(' ').count(), MANY);
        assert_ne!(first, passphrase());
        for _ in 0..200 {
            let one = passphrase();
            assert_eq!(crate::crypt::check(&one), Ok(()), "{one}");
        }
    }
}
