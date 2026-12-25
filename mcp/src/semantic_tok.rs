// SPDX-License-Identifier: Apache-2.0

//! CLIP byte-pair encoder for the pinned ViT-B/32 vocabulary.
//!
//! The vocabulary and merge list are downloaded with the model. This module
//! does not fetch them.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

const SOT: i64 = 49406;
const EOT: i64 = 49407;
const CONTEXT: usize = 77;

pub struct Tokenizer {
    encoder: HashMap<String, u32>,
    ranks: HashMap<(String, String), usize>,
    bytes: [char; 256],
}

impl Tokenizer {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let vocab_bytes = fs::read(dir.join("vocab.json")).map_err(|err| err.to_string())?;
        let encoder: HashMap<String, u32> =
            serde_json::from_slice(&vocab_bytes).map_err(|err| err.to_string())?;
        let merges = fs::read_to_string(dir.join("merges.txt")).map_err(|err| err.to_string())?;
        let mut ranks = HashMap::new();
        for (rank, line) in merges.lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((left, right)) = line.split_once(' ') else {
                continue;
            };
            ranks.insert((left.to_string(), right.to_string()), rank);
        }
        Ok(Self {
            encoder,
            ranks,
            bytes: byte_encoder(),
        })
    }

    pub fn from_maps(
        encoder: HashMap<String, u32>,
        ranks: HashMap<(String, String), usize>,
    ) -> Self {
        Self {
            encoder,
            ranks,
            bytes: byte_encoder(),
        }
    }

    pub fn encode(&self, text: &str) -> Vec<u32> {
        let mut ids = Vec::new();
        for token in split_tokens(&clean(text)) {
            let encoded = self.byte_encode(&token);
            for piece in self.bpe(&encoded).split(' ') {
                if let Some(id) = self.encoder.get(piece) {
                    ids.push(*id);
                }
            }
        }
        ids
    }

    fn byte_encode(&self, token: &str) -> String {
        let mut out = String::new();
        for byte in token.as_bytes() {
            out.push(self.bytes[*byte as usize]);
        }
        out
    }

    fn bpe(&self, token: &str) -> String {
        if token.is_empty() {
            return String::new();
        }
        let chars: Vec<char> = token.chars().collect();
        let mut word = Vec::with_capacity(chars.len());
        for (index, ch) in chars.iter().enumerate() {
            if index + 1 == chars.len() {
                word.push(format!("{ch}</w>"));
            } else {
                word.push(ch.to_string());
            }
        }
        if word.len() < 2 {
            return word.pop().unwrap_or_default();
        }
        loop {
            let mut best: Option<(usize, usize)> = None;
            for index in 0..word.len() - 1 {
                let Some(rank) = self
                    .ranks
                    .get(&(word[index].clone(), word[index + 1].clone()))
                else {
                    continue;
                };
                let take = match best {
                    Some((best_rank, _)) if *rank < best_rank => true,
                    None => true,
                    _ => false,
                };
                if take {
                    best = Some((*rank, index));
                }
            }
            let Some((_, index)) = best else {
                break;
            };
            let merged = format!("{}{}", word[index], word[index + 1]);
            word[index] = merged;
            word.remove(index + 1);
            if word.len() < 2 {
                break;
            }
        }
        word.join(" ")
    }
}

/// Start token, the text, and the end token, padded to the CLIP context.
pub fn clip_ids(tokenizer: &Tokenizer, text: &str) -> [i64; CONTEXT] {
    let mut ids = [0i64; CONTEXT];
    ids[0] = SOT;
    let tokens = tokenizer.encode(text);
    let take = tokens.len().min(CONTEXT - 2);
    for (index, id) in tokens.iter().take(take).enumerate() {
        ids[index + 1] = i64::from(*id);
    }
    ids[1 + take] = EOT;
    ids
}

fn clean(text: &str) -> String {
    let lower = text
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .to_lowercase();
    let mut out = String::new();
    let mut pending_space = false;
    for ch in lower.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
    }
    out
}

fn split_tokens(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    let mut tokens = Vec::new();
    while index < chars.len() {
        if let Some(len) = contraction_len(&chars[index..]) {
            tokens.push(chars[index..index + len].iter().collect());
            index += len;
            continue;
        }
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if ch.is_alphabetic() {
            let start = index;
            index += 1;
            while index < chars.len() && chars[index].is_alphabetic() {
                index += 1;
            }
            tokens.push(chars[start..index].iter().collect());
            continue;
        }
        if ch.is_numeric() {
            tokens.push(ch.to_string());
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < chars.len() {
            let next = chars[index];
            if next.is_whitespace() || next.is_alphabetic() || next.is_numeric() {
                break;
            }
            index += 1;
        }
        tokens.push(chars[start..index].iter().collect());
    }
    tokens
}

fn contraction_len(chars: &[char]) -> Option<usize> {
    let tails: [&str; 7] = ["'s", "'t", "'re", "'ve", "'m", "'ll", "'d"];
    let text: String = chars.iter().take(3).collect();
    tails
        .iter()
        .find(|tail| text.starts_with(*tail))
        .map(|tail| tail.chars().count())
}

fn byte_encoder() -> [char; 256] {
    let mut codes = ['\u{0}'; 256];
    let mut extra = 256u32;
    for byte in 0..256u32 {
        let printable = (0x21..=0x7E).contains(&byte)
            || (0xA1..=0xAC).contains(&byte)
            || (0xAE..=0xFF).contains(&byte);
        let code = if printable {
            byte
        } else {
            let code = extra;
            extra += 1;
            code
        };
        codes[byte as usize] = char::from_u32(code).unwrap_or('\u{0}');
    }
    codes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_uses_the_end_marker() {
        let mut encoder = HashMap::new();
        encoder.insert("a</w>".to_string(), 320);
        let tokenizer = Tokenizer::from_maps(encoder, HashMap::new());
        assert_eq!(tokenizer.encode("A"), vec![320]);
        let ids = clip_ids(&tokenizer, "A");
        assert_eq!(ids[0], SOT);
        assert_eq!(ids[1], 320);
        assert_eq!(ids[2], EOT);
        assert_eq!(ids[3], 0);
    }

    #[test]
    fn one_merge_joins_a_pair() {
        let mut encoder = HashMap::new();
        encoder.insert("ab</w>".to_string(), 7);
        let mut ranks = HashMap::new();
        ranks.insert(("a".to_string(), "b</w>".to_string()), 0);
        let tokenizer = Tokenizer::from_maps(encoder, ranks);
        assert_eq!(tokenizer.encode("ab"), vec![7]);
    }

    #[test]
    fn load_reads_a_vocab_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("vocab.json"), br#"{"a</w>":320}"#).unwrap();
        std::fs::write(dir.path().join("merges.txt"), b"#version: 0.2\n").unwrap();
        let tokenizer = Tokenizer::load(dir.path()).unwrap();
        assert_eq!(tokenizer.encode("a"), vec![320]);
    }
}
