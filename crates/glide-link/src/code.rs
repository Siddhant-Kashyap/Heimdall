//! The four-word pairing code (44 bits). Both sides stretch it into the same temporary
//! key, so the phone can work out where to connect, and a shared proof.

use anyhow::{bail, Result};
use iroh::SecretKey;

/// The BIP-39 English list: 2048 words that differ in their first four letters.
const WORDS: &str = include_str!("words.txt");

#[derive(Clone, PartialEq, Eq)]
pub struct Code([&'static str; 4]);

/// What a code turns into. Slow to compute on purpose: guessing codes must stay expensive.
pub struct Keys {
    /// The laptop's identity while it waits for the phone.
    pub meeting: SecretKey,
    /// Shows that the phone knows the code, not just the address.
    pub proof: [u8; 32],
}

impl Code {
    pub fn random() -> Result<Code> {
        let list: Vec<&'static str> = WORDS.lines().collect();
        let mut b = [0u8; 8];
        getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
        // 2048 divides 65536, so every word is equally likely.
        Ok(Code(std::array::from_fn(|i| list[u16::from_le_bytes([b[2 * i], b[2 * i + 1]]) as usize % list.len()])))
    }

    /// Forgiving about capitals, separators and word endings.
    pub fn parse(text: &str) -> Result<Code> {
        let typed: Vec<String> =
            text.split(|c: char| !c.is_ascii_alphabetic()).filter(|w| !w.is_empty()).map(str::to_ascii_lowercase).collect();
        if typed.len() != 4 {
            bail!("The code is four words, like the ones on your laptop.");
        }
        let mut out = [""; 4];
        for (slot, w) in out.iter_mut().zip(&typed) {
            let exact = WORDS.lines().find(|l| l == w);
            let start = || WORDS.lines().find(|l| w.len() >= 4 && l.len() >= 4 && l[..4] == w[..4]);
            match exact.or_else(start) {
                Some(l) => *slot = l,
                None => bail!("“{w}” isn't one of the code words. Check the spelling."),
            }
        }
        Ok(Code(out))
    }

    pub fn keys(&self) -> Result<Keys> {
        let params = argon2::Params::new(64 * 1024, 3, 1, Some(64)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let mut out = [0u8; 64];
        argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
            .hash_password_into(self.to_string().as_bytes(), b"glide-pair-v1", &mut out)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        let (a, b) = out.split_at(32);
        Ok(Keys { meeting: SecretKey::from_bytes(a.try_into()?), proof: b.try_into()? })
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0.join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_loosely() {
        let c = Code::parse("abandon ability able about").unwrap();
        assert_eq!(Code::parse(" Abandon, ABILITY-able  about. ").unwrap().to_string(), c.to_string());
        assert_eq!(Code::parse("abandoned abil able abou").unwrap().to_string(), c.to_string());
        assert!(Code::parse("abandon ability able").is_err());
        assert!(Code::parse("abandon ability able xylophonez").is_err());
        let r = Code::random().unwrap();
        assert!(Code::parse(&r.to_string()).unwrap() == r);
    }
}
