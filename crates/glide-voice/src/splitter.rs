//! Turns a stream of reply text into complete, speakable sentences.

const MAX_SENTENCE_CHARS: usize = 200;
const LONG_PATH_CHARS: usize = 25;

#[derive(Debug, Default)]
pub struct SentenceSplitter {
    buf: String,
    in_code: bool,
    /// Text of the current line seen so far, used to detect ``` fences.
    line: String,
}

impl SentenceSplitter {
    /// Feed a text delta; returns every sentence it completed.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        let mut out = Vec::new();
        for ch in delta.chars() {
            self.line.push(ch);
            if ch == '\n' {
                let fence = self.line.trim_start().starts_with("```");
                self.line.clear();
                if fence {
                    // Remove the fence marker text already added to buf (when entering code).
                    if !self.in_code {
                        if let Some(i) = self.buf.rfind("```") {
                            self.buf.truncate(i);
                        }
                        self.emit(&mut out);
                    }
                    self.in_code = !self.in_code;
                    continue;
                }
                if !self.in_code {
                    self.emit(&mut out);
                }
                continue;
            }
            if self.in_code {
                continue;
            }
            self.buf.push(ch);
            if ch.is_whitespace() && ends_sentence(&self.buf) {
                self.emit(&mut out);
            } else if self.buf.chars().count() >= MAX_SENTENCE_CHARS {
                self.cut_long(&mut out);
            }
        }
        out
    }

    /// End of reply: returns whatever is left.
    pub fn flush(&mut self) -> Option<String> {
        self.line.clear();
        self.in_code = false;
        let rest = std::mem::take(&mut self.buf);
        clean_for_speech(&rest)
    }

    fn emit(&mut self, out: &mut Vec<String>) {
        let s = std::mem::take(&mut self.buf);
        out.extend(clean_for_speech(&s));
    }

    fn cut_long(&mut self, out: &mut Vec<String>) {
        let cut = match self.buf.rfind(", ") {
            Some(i) if i > 0 => i + 1,
            _ => self.buf.len(),
        };
        let rest = self.buf.split_off(cut);
        self.emit(out);
        self.buf = rest.trim_start().to_string();
    }
}

/// The buffer ends with sentence punctuation followed by the whitespace just pushed.
fn ends_sentence(buf: &str) -> bool {
    let mut it = buf.chars().rev();
    it.next(); // the whitespace
    matches!(it.next(), Some('.' | '!' | '?'))
}

/// Strips markdown and noise so text sounds natural. `None` if nothing speakable is left.
pub fn clean_for_speech(s: &str) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    for (i, tok) in s.split_whitespace().enumerate() {
        if i == 0 && is_list_marker(tok) {
            continue;
        }
        let tok = shorten_path(tok);
        let cleaned: String = tok
            .chars()
            .filter(|c| !matches!(c, '`' | '*' | '#'))
            .collect();
        let cleaned = cleaned.trim_matches('_').to_string();
        if !cleaned.is_empty() {
            words.push(cleaned);
        }
    }
    let out = words.join(" ");
    if out.chars().any(char::is_alphanumeric) {
        Some(out)
    } else {
        None
    }
}

fn is_list_marker(tok: &str) -> bool {
    matches!(tok, "-" | "*" | ">" | "•" | "+")
        || tok.chars().all(|c| c == '#')
        || (tok.ends_with('.') && tok.len() <= 4 && tok[..tok.len() - 1].chars().all(|c| c.is_ascii_digit()) && tok.len() > 1)
}

fn shorten_path(tok: &str) -> String {
    let bare = tok.trim_matches(|c: char| matches!(c, '`' | '"' | '\'' | '(' | ')' | ',' | '*'));
    if bare.contains('/') && bare.chars().count() > LONG_PATH_CHARS {
        if let Some(last) = bare.split('/').filter(|p| !p.is_empty()).last() {
            return tok.replace(bare, last);
        }
    }
    tok.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(deltas: &[&str]) -> Vec<String> {
        let mut s = SentenceSplitter::default();
        let mut out: Vec<String> = deltas.iter().flat_map(|d| s.push(d)).collect();
        out.extend(s.flush());
        out
    }

    #[test]
    fn splits_across_deltas() {
        assert_eq!(
            all(&["Hello there. How", " are you?", " Fine"]),
            vec!["Hello there.", "How are you?", "Fine"]
        );
    }

    #[test]
    fn no_split_inside_numbers_or_filenames() {
        assert_eq!(
            all(&["Version 3.5 is in note.txt now."]),
            vec!["Version 3.5 is in note.txt now."]
        );
    }

    #[test]
    fn drops_code_blocks() {
        assert_eq!(
            all(&["Run this:\n```\nls -la\n", "```\nDone."]),
            vec!["Run this:", "Done."]
        );
    }

    #[test]
    fn drops_code_block_with_language_tag_split_across_deltas() {
        assert_eq!(
            all(&["Here:\n``", "`bash\nrm -rf x\n``", "`\nOk."]),
            vec!["Here:", "Ok."]
        );
    }

    #[test]
    fn newline_is_boundary_and_markdown_cleaned() {
        assert_eq!(
            all(&["## Files\n- **a.txt**\n- `b.txt`\n1. third\n"]),
            vec!["Files", "a.txt", "b.txt", "third"]
        );
    }

    #[test]
    fn long_paths_shortened() {
        assert_eq!(
            clean_for_speech("Saved in /tmp/claude-1000/s/1787/scratchpad/fx/ ok").unwrap(),
            "Saved in fx ok"
        );
        assert_eq!(clean_for_speech("Open /etc/hosts now").unwrap(), "Open /etc/hosts now");
    }

    #[test]
    fn long_run_on_hard_cut_without_comma() {
        let s = "word ".repeat(60);
        let out = all(&[&s]);
        assert!(out.len() >= 2);
        assert!(out.iter().all(|o| o.chars().count() <= MAX_SENTENCE_CHARS));
    }

    #[test]
    fn long_run_on_cut_at_comma_before_limit() {
        let s = format!("{}, {}", "alpha ".repeat(20).trim_end(), "beta ".repeat(30));
        let out = all(&[&s]);
        assert!(out[0].ends_with("alpha,"), "{:?}", out[0]);
        assert!(out[1].starts_with("beta"));
    }

    #[test]
    fn multibyte_text_does_not_panic_at_limit() {
        let s = "café—naïve’s … ".repeat(40);
        let out = all(&[&s]);
        assert!(!out.is_empty());
    }

    #[test]
    fn symbols_only_dropped() {
        assert_eq!(clean_for_speech("---"), None);
        assert_eq!(clean_for_speech("**"), None);
    }
}
