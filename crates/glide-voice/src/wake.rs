//! User-defined wake words with sherpa-onnx keyword spotting.
//! Phrases are plain text ("hey glide"); no training needed.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use sherpa_onnx::{KeywordSpotter, KeywordSpotterConfig, OnlineModelConfig, OnlineStream, OnlineTransducerModelConfig};

use crate::stt::SAMPLE_RATE;

pub struct WakeWords {
    kws: KeywordSpotter,
    stream: OnlineStream,
}

impl WakeWords {
    /// `sensitivity` 0..1: higher triggers more easily.
    pub fn load(model_dir: &Path, phrases: &[String], sensitivity: f32) -> Result<WakeWords> {
        if phrases.is_empty() {
            bail!("no wake words configured");
        }
        let vocab = load_vocab(&ensure_bpe_vocab(model_dir)?)?;
        let pick = |prefix: &str| -> Result<String> {
            let mut found: Vec<PathBuf> = std::fs::read_dir(model_dir)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| {
                    let n = p.file_name().unwrap().to_string_lossy();
                    n.starts_with(prefix) && n.ends_with(".onnx")
                })
                .collect();
            // Prefer int8 models: smaller and faster.
            found.sort_by_key(|p| !p.to_string_lossy().contains("int8"));
            found.first().map(|p| p.display().to_string()).with_context(|| format!("{prefix}*.onnx missing in {}", model_dir.display()))
        };
        let s = sensitivity.clamp(0.0, 1.0);
        let mut lines = Vec::new();
        for p in phrases {
            let text = p.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase();
            let tokens = bpe_encode(&text, &vocab)
                .with_context(|| format!("wake word \"{p}\" uses characters the model does not know"))?;
            lines.push(format!("{} @{}", tokens.join(" "), text.replace(' ', "_")));
        }
        let keywords = lines.join("\n");
        let config = KeywordSpotterConfig {
            model_config: OnlineModelConfig {
                transducer: OnlineTransducerModelConfig {
                    encoder: Some(pick("encoder")?),
                    decoder: Some(pick("decoder")?),
                    joiner: Some(pick("joiner")?),
                },
                tokens: Some(model_dir.join("tokens.txt").display().to_string()),
                num_threads: 1,
                ..Default::default()
            },
            max_active_paths: 4,
            num_trailing_blanks: 1,
            // Map sensitivity to boosting score and detection threshold.
            keywords_score: 1.0 + 2.0 * s,
            keywords_threshold: 0.45 - 0.35 * s,
            keywords_buf: Some(keywords),
            ..Default::default()
        };
        let kws = KeywordSpotter::create(&config).context("could not load the wake word model")?;
        let stream = kws.create_stream();
        Ok(WakeWords { kws, stream })
    }

    /// Feed 16 kHz audio; returns the detected phrase, if any.
    pub fn feed(&mut self, samples: &[f32]) -> Option<String> {
        self.stream.accept_waveform(SAMPLE_RATE, samples);
        let mut hit = None;
        while self.kws.is_ready(&self.stream) {
            self.kws.decode(&self.stream);
            if let Some(r) = self.kws.get_result(&self.stream) {
                if !r.keyword.is_empty() {
                    hit = Some(r.keyword.replace('_', " ").to_lowercase());
                    self.kws.reset(&self.stream);
                }
            }
        }
        hit
    }
}

fn load_vocab(path: &Path) -> Result<std::collections::HashMap<String, f32>> {
    Ok(std::fs::read_to_string(path)?
        .lines()
        .filter_map(|l| {
            let (p, s) = l.split_once('\t')?;
            Some((p.to_string(), s.parse().ok()?))
        })
        .collect())
}

/// SentencePiece encoding (unigram / Viterbi): split the text into vocabulary pieces
/// with the highest total score. Works for the BPE-named models sherpa ships, whose
/// vocab lacks merge intermediates. `None` if some character cannot be covered.
pub fn bpe_encode(text: &str, vocab: &std::collections::HashMap<String, f32>) -> Option<Vec<String>> {
    let normalized = format!("▁{}", text.trim().replace(' ', "▁"));
    let chars: Vec<char> = normalized.chars().collect();
    let n = chars.len();
    let max_len = vocab.keys().map(|k| k.chars().count()).max().unwrap_or(1);
    // best[i] = (score, start of last piece) for the prefix of length i
    let mut best: Vec<Option<(f32, usize)>> = vec![None; n + 1];
    best[0] = Some((0.0, 0));
    for end in 1..=n {
        for start in end.saturating_sub(max_len)..end {
            let Some((prev, _)) = best[start] else { continue };
            let piece: String = chars[start..end].iter().collect();
            if piece.starts_with('<') {
                continue;
            }
            if let Some(&score) = vocab.get(&piece) {
                let total = prev + score;
                if best[end].is_none_or(|(b, _)| total > b) {
                    best[end] = Some((total, start));
                }
            }
        }
    }
    best[n]?;
    let mut pieces = Vec::new();
    let mut end = n;
    while end > 0 {
        let (_, start) = best[end]?;
        pieces.push(chars[start..end].iter().collect::<String>());
        end = start;
    }
    pieces.reverse();
    Some(pieces)
}

/// Writes `bpe.vocab` (piece<TAB>score per line) from the SentencePiece `bpe.model` if missing.
pub fn ensure_bpe_vocab(model_dir: &Path) -> Result<PathBuf> {
    let vocab = model_dir.join("bpe.vocab");
    if vocab.exists() {
        return Ok(vocab);
    }
    let model = std::fs::read(model_dir.join("bpe.model")).context("bpe.model missing")?;
    let pieces = sentencepiece_pieces(&model).context("could not read bpe.model")?;
    let text: String = pieces.iter().map(|(p, s)| format!("{p}\t{s}\n")).collect();
    std::fs::write(&vocab, text)?;
    Ok(vocab)
}

/// Minimal protobuf reader: ModelProto.pieces (field 1) → SentencePiece { piece = 1, score = 2 }.
fn sentencepiece_pieces(buf: &[u8]) -> Option<Vec<(String, f32)>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < buf.len() {
        let (key, n) = varint(&buf[i..])?;
        i += n;
        let (field, wire) = (key >> 3, key & 7);
        match wire {
            0 => i += varint(&buf[i..])?.1,
            1 => i += 8,
            5 => i += 4,
            2 => {
                let (len, n) = varint(&buf[i..])?;
                i += n;
                let body = buf.get(i..i + len as usize)?;
                i += len as usize;
                if field == 1 {
                    out.push(parse_piece(body)?);
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

fn parse_piece(buf: &[u8]) -> Option<(String, f32)> {
    let (mut piece, mut score) = (String::new(), 0.0f32);
    let mut i = 0;
    while i < buf.len() {
        let (key, n) = varint(&buf[i..])?;
        i += n;
        match (key >> 3, key & 7) {
            (1, 2) => {
                let (len, n) = varint(&buf[i..])?;
                i += n;
                piece = String::from_utf8_lossy(buf.get(i..i + len as usize)?).into_owned();
                i += len as usize;
            }
            (2, 5) => {
                score = f32::from_le_bytes(buf.get(i..i + 4)?.try_into().ok()?);
                i += 4;
            }
            (_, 0) => i += varint(&buf[i..])?.1,
            (_, 1) => i += 8,
            (_, 5) => i += 4,
            (_, 2) => {
                let (len, n) = varint(&buf[i..])?;
                i += n + len as usize;
            }
            _ => return None,
        }
    }
    Some((piece, score))
}

fn varint(b: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for (i, byte) in b.iter().enumerate().take(10) {
        v |= ((byte & 0x7f) as u64) << (7 * i);
        if byte & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varints() {
        assert_eq!(varint(&[0x96, 0x01]), Some((150, 2)));
        assert_eq!(varint(&[0x05]), Some((5, 1)));
    }

    /// Reference encodings shipped with the model (made by real SentencePiece).
    #[test]
    #[ignore = "needs models"]
    fn bpe_matches_sentencepiece() {
        let dir = PathBuf::from(std::env::var("HOME").unwrap())
            .join(".local/share/glide/models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01");
        let vocab = load_vocab(&ensure_bpe_vocab(&dir).unwrap()).unwrap();
        for (text, want) in [
            ("LIGHT UP", "▁ L IGHT ▁UP"),
            ("LOVELY CHILD", "▁LOVE LY ▁CHI L D"),
            ("FOREVER", "▁FOR E VER"),
            ("HELLO WORLD", "▁HE LL O ▁WORLD"),
            ("HI GOOGLE", "▁HI ▁GO O G LE"),
            ("HEY SIRI", "▁HE Y ▁S I RI"),
            ("ALEXA", "▁A LE X A"),
            ("LOVE AND PEACE", "▁LOVE ▁AND ▁P E A CE"),
        ] {
            assert_eq!(bpe_encode(text, &vocab).unwrap().join(" "), want, "{text}");
        }
    }
}
