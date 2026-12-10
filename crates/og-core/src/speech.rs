//! Streaming text → speakable sentences.
//!
//! Claude streams tokens; text-to-speech wants whole sentences. Speaking the first
//! sentence while the rest is still generating cuts perceived latency by ~1 s.

/// Unambiguous abbreviations: a period after them never ends a sentence (compared lowercase, without
/// the dot). Ordinary words such as "no", "in" or "min" are left out on purpose: "Dijo que no. Luego"
/// must split. Before a digit or a lowercase word the period never splits anyway ("aprox. 10", "p. ej.").
const ABBREVIATIONS: &[&str] = &[
    "approx", "aprox", "etc", "vs", "dr", "dra", "sr", "sra", "srta", "mr", "mrs", "ms", "nº", "núm", "e.g", "i.e",
    "ej", "p.ej", "fig", "cf", "u.s", "ing", "lic", "prof", "profa", "arq", "sto", "sta", "jr", "inc", "ave", "av",
    "gral", "ud", "uds", "depto", "dpto", "tel", "approx", "mt",
];

#[derive(Debug)]
pub struct SentenceSplitter {
    buf: String,
    /// Sentences shorter than this are merged with the next one ("Sí." + "Es un…").
    pub min_chars: usize,
    /// Text longer than this without a sentence end is cut at the last comma or space,
    /// so speech starts even for long unpunctuated answers.
    pub max_chars: usize,
}

impl Default for SentenceSplitter {
    fn default() -> Self {
        Self::new(12)
    }
}

impl SentenceSplitter {
    pub fn new(min_chars: usize) -> Self {
        Self { buf: String::new(), min_chars, max_chars: 160 }
    }

    /// Feed a streamed chunk; returns the sentences that are now complete.
    pub fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buf.push_str(chunk);
        let mut out = Vec::new();
        while let Some(end) = self.boundary().or_else(|| self.soft_cut()) {
            let sentence: String = self.buf.drain(..end).collect();
            let s = sentence.trim();
            if !s.is_empty() {
                out.push(s.to_string());
            }
        }
        out
    }

    /// End of stream: whatever is left.
    pub fn finish(&mut self) -> Option<String> {
        let s = self.buf.trim().to_string();
        self.buf.clear();
        (!s.is_empty()).then_some(s)
    }

    fn long_enough(&self, end: usize) -> bool {
        self.buf[..end].trim().chars().count() >= self.min_chars
    }

    /// Byte index just after a sentence end, once the sentence is at least `min_chars` long.
    fn boundary(&self) -> Option<usize> {
        let chars: Vec<(usize, char)> = self.buf.char_indices().collect();
        for (k, &(i, c)) in chars.iter().enumerate() {
            let end = i + c.len_utf8();
            let next = chars.get(k + 1).map(|&(_, n)| n);
            match c {
                // CJK full-width terminals end a sentence without a following space.
                '。' | '！' | '？' => {
                    if self.long_enough(end) {
                        return Some(end);
                    }
                }
                '\n' => {
                    // "aprox.\n10": a newline right after an abbreviation's period is not a sentence end.
                    let before = self.buf[..i].trim_end_matches([' ', '\t']);
                    if before.ends_with('.') && self.is_abbreviation(before.len() - 1) {
                        continue;
                    }
                    if self.long_enough(end) {
                        return Some(end);
                    }
                }
                '!' | '?' | '…' => {
                    if next.is_some_and(char::is_whitespace) && self.long_enough(end) {
                        return Some(end);
                    }
                }
                '.' => {
                    if !next.is_some_and(char::is_whitespace) || !self.long_enough(end) {
                        continue; // "3.5", "v1.2", or too short yet
                    }
                    // Need the next visible character to rule out "approx. 10" and "p. ej. algo".
                    let Some(after) = chars[k + 1..].iter().map(|&(_, n)| n).find(|n| !n.is_whitespace()) else {
                        return None; // wait for more text
                    };
                    if after.is_lowercase() || after.is_ascii_digit() || self.is_abbreviation(i) {
                        continue;
                    }
                    return Some(end);
                }
                _ => {}
            }
        }
        None
    }

    /// The word right before the period at byte `dot` is a known abbreviation.
    fn is_abbreviation(&self, dot: usize) -> bool {
        let word: String = self.buf[..dot]
            .chars()
            .rev()
            .take_while(|c| !c.is_whitespace() && *c != '(' && *c != '"')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>()
            .to_lowercase();
        ABBREVIATIONS.contains(&word.as_str())
    }

    /// No sentence end within `max_chars`: cut at the last comma/semicolon/colon, else the last space.
    fn soft_cut(&self) -> Option<usize> {
        let max = self.max_chars.max(1);
        if self.buf.chars().count() <= max {
            return None;
        }
        let limit = self.buf.char_indices().nth(max).map(|(i, _)| i).unwrap_or(self.buf.len());
        let head = &self.buf[..limit];
        head.rfind([',', ';', ':', '，', '、'])
            .map(|i| i + head[i..].chars().next().map(char::len_utf8).unwrap_or(1))
            .or_else(|| head.rfind(char::is_whitespace))
            .filter(|&i| i > 0)
            .or(Some(limit))
            .filter(|&i| i > 0) // every cut drains at least one character
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_streamed_sentences() {
        let mut s = SentenceSplitter::new(10);
        assert!(s.push("Es un tornillo ").is_empty());
        assert!(s.push("hexagonal.").is_empty()); // could still become "hexagonal.5"
        assert!(s.push(" ").is_empty()); // next word unknown yet
        assert_eq!(s.push("Mide unos 10 mm."), vec!["Es un tornillo hexagonal.".to_string()]);
        assert_eq!(s.finish(), Some("Mide unos 10 mm.".to_string()));
    }

    #[test]
    fn merges_short_sentences_and_keeps_decimals() {
        let mut s = SentenceSplitter::new(10);
        let out = s.push("Sí. Son 3.5 metros de largo. Listo");
        assert_eq!(out, vec!["Sí. Son 3.5 metros de largo.".to_string()]);
    }

    #[test]
    fn abbreviations_do_not_split() {
        let mut s = SentenceSplitter::new(5);
        let out = s.push("Mide aprox. 10 cm y pesa unos 2 kg. Es de acero. ");
        assert_eq!(out, vec!["Mide aprox. 10 cm y pesa unos 2 kg.".to_string()]);
        let out = s.push("Ver p. ej. la etiqueta. Fin");
        assert_eq!(out, vec!["Es de acero.".to_string(), "Ver p. ej. la etiqueta.".to_string()]);
    }

    #[test]
    fn ordinary_words_and_titles() {
        let mut s = SentenceSplitter::new(5);
        assert_eq!(s.push("Plug the cable in. Then press it. "), vec!["Plug the cable in.".to_string()]);
        let mut s = SentenceSplitter::new(5);
        assert!(s.push("Llame al Ing. Pérez hoy").is_empty());
        let mut s = SentenceSplitter::new(5);
        assert!(s.push("Mide aprox.\n10 cm").is_empty());
    }

    #[test]
    fn zero_max_chars_never_hangs() {
        let mut s = SentenceSplitter::new(10);
        s.max_chars = 0;
        let out = s.push("hola mundo");
        assert!(out.join("").chars().count() <= "hola mundo".len());
    }

    #[test]
    fn cjk_without_spaces() {
        let mut s = SentenceSplitter::new(2);
        let out = s.push("这是一个螺丝。它大约十毫米长。很好");
        assert_eq!(out, vec!["这是一个螺丝。".to_string(), "它大约十毫米长。".to_string()]);
    }

    #[test]
    fn long_text_without_punctuation_is_cut() {
        let mut s = SentenceSplitter::new(10);
        let text = "palabra ".repeat(50); // 400 chars, no sentence end
        let out = s.push(&text);
        assert!(!out.is_empty());
        assert!(out.iter().all(|x| x.chars().count() <= 160));
    }
}
