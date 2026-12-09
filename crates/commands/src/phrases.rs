//! Spoken-phrase grammar and matching what was heard to a command.
//!
//! Phrases are plain words plus two kinds of group:
//! * `[the]` — optional words,
//! * `(demon|robot|alien)` — one of several alternatives.
//!
//! Groups nest: `switch to [the] (demon|evil (robot|clown)) voice`.

use std::collections::{BTreeSet, HashMap};
use std::fmt;

use crate::model::CommandSet;

/// How many spoken variants one phrase may expand to.
pub const MAX_EXPANSIONS: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhraseError {
    /// A bracket or parenthesis isn't closed (or is closed without being opened).
    Unbalanced(String),
    /// The phrase has more than [`MAX_EXPANSIONS`] variants.
    TooMany(String),
    Empty,
}

impl fmt::Display for PhraseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PhraseError::Unbalanced(p) => write!(f, "brackets don't match in \"{p}\""),
            PhraseError::TooMany(p) => write!(f, "\"{p}\" has more than {MAX_EXPANSIONS} variants; split it into several phrases"),
            PhraseError::Empty => f.write_str("the phrase is empty"),
        }
    }
}

impl std::error::Error for PhraseError {}

/// Lowercase, drop punctuation (apostrophes inside words are kept), collapse whitespace.
pub fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
        } else if c == '\'' && i > 0 && i + 1 < chars.len() && chars[i - 1].is_alphanumeric() && chars[i + 1].is_alphanumeric() {
            out.push('\'');
        } else {
            out.push(' ');
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[derive(Debug, Clone)]
enum Node {
    Word(String),
    /// One of the alternatives; `optional` adds the empty alternative.
    Group { alts: Vec<Vec<Node>>, optional: bool },
}

struct Parser<'a> {
    chars: Vec<char>,
    pos: usize,
    src: &'a str,
}

impl Parser<'_> {
    /// Parse a sequence until `close` (or the end when `close` is None).
    fn seq(&mut self, close: Option<char>) -> Result<Vec<Vec<Node>>, PhraseError> {
        let mut alts = vec![Vec::new()];
        let mut word = String::new();
        let flush = |word: &mut String, alts: &mut Vec<Vec<Node>>| {
            if !word.trim().is_empty() {
                for w in word.split_whitespace() {
                    alts.last_mut().unwrap().push(Node::Word(w.to_string()));
                }
            }
            word.clear();
        };
        while self.pos < self.chars.len() {
            let c = self.chars[self.pos];
            self.pos += 1;
            match c {
                '[' | '(' => {
                    flush(&mut word, &mut alts);
                    let inner = self.seq(Some(if c == '[' { ']' } else { ')' }))?;
                    alts.last_mut().unwrap().push(Node::Group { alts: inner, optional: c == '[' });
                }
                ']' | ')' => {
                    if Some(c) != close {
                        return Err(PhraseError::Unbalanced(self.src.to_string()));
                    }
                    flush(&mut word, &mut alts);
                    return Ok(alts);
                }
                '|' => {
                    flush(&mut word, &mut alts);
                    alts.push(Vec::new());
                }
                _ => word.push(c),
            }
        }
        if close.is_some() {
            return Err(PhraseError::Unbalanced(self.src.to_string()));
        }
        flush(&mut word, &mut alts);
        Ok(alts)
    }
}

fn expand_seq(seq: &[Node], limit: usize) -> Option<Vec<Vec<String>>> {
    let mut acc: Vec<Vec<String>> = vec![Vec::new()];
    for node in seq {
        let options: Vec<Vec<String>> = match node {
            Node::Word(w) => vec![vec![w.clone()]],
            Node::Group { alts, optional } => {
                let mut v = Vec::new();
                if *optional {
                    v.push(Vec::new());
                }
                for alt in alts {
                    v.extend(expand_seq(alt, limit)?);
                    if v.len() > limit {
                        return None;
                    }
                }
                v
            }
        };
        let mut next = Vec::with_capacity(acc.len() * options.len());
        for a in &acc {
            for o in &options {
                let mut x = a.clone();
                x.extend(o.iter().cloned());
                next.push(x);
                if next.len() > limit {
                    return None;
                }
            }
        }
        acc = next;
    }
    Some(acc)
}

/// Every way of saying `phrase`, normalized and de-duplicated.
pub fn expand(phrase: &str) -> Result<Vec<String>, PhraseError> {
    let mut p = Parser { chars: phrase.chars().collect(), pos: 0, src: phrase };
    let alts = p.seq(None)?;
    let mut out = BTreeSet::new();
    let mut total = 0;
    for alt in &alts {
        let variants = expand_seq(alt, MAX_EXPANSIONS).ok_or_else(|| PhraseError::TooMany(phrase.to_string()))?;
        total += variants.len();
        if total > MAX_EXPANSIONS {
            return Err(PhraseError::TooMany(phrase.to_string()));
        }
        for v in variants {
            let n = normalize(&v.join(" "));
            if !n.is_empty() {
                out.insert(n);
            }
        }
    }
    if out.is_empty() {
        return Err(PhraseError::Empty);
    }
    Ok(out.into_iter().collect())
}

/// The JSON grammar Vosk takes: every expansion of `phrases` plus "[unk]" for anything else.
/// Phrases that fail to expand are skipped.
pub fn vosk_grammar(phrases: &[String]) -> String {
    let mut all: BTreeSet<String> = BTreeSet::new();
    for p in phrases {
        if let Ok(v) = expand(p) {
            all.extend(v);
        }
    }
    let mut list: Vec<String> = all.into_iter().collect();
    list.push("[unk]".into());
    serde_json::to_string(&list).unwrap_or_else(|_| "[\"[unk]\"]".into())
}

/// Every distinct word in `phrases` (useful to check them against a model's vocabulary).
pub fn vocabulary(phrases: &[String]) -> Vec<String> {
    let mut words = BTreeSet::new();
    for p in phrases {
        if let Ok(v) = expand(p) {
            for e in v {
                words.extend(e.split(' ').map(str::to_string));
            }
        }
    }
    words.into_iter().collect()
}

/// If `text` starts with the wake word(s), the rest of it.
pub fn strip_wake_word(text: &str, wake: &str) -> Option<String> {
    let text = normalize(text);
    let wake = normalize(wake);
    if wake.is_empty() {
        return Some(text);
    }
    let t: Vec<&str> = text.split(' ').collect();
    let w: Vec<&str> = wake.split(' ').collect();
    if t.len() < w.len() || !t.iter().zip(&w).all(|(a, b)| word_similarity(a, b) >= 0.75) {
        return None;
    }
    Some(t[w.len()..].join(" "))
}

/// How to match heard text against phrases.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MatchOptions {
    /// Accept extra words around a phrase ("please switch to demon voice now").
    pub allow_extra_words: bool,
    /// Minimum similarity (0..1) for a fuzzy match.
    pub threshold: f32,
}

impl Default for MatchOptions {
    fn default() -> Self {
        Self { allow_extra_words: true, threshold: 0.8 }
    }
}

/// A command that matched.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    pub command_id: String,
    /// The phrase variant that matched.
    pub phrase: String,
    /// 1.0 for an exact match.
    pub score: f32,
}

/// Maps heard text to commands.
#[derive(Debug, Clone, Default)]
pub struct Matcher {
    exact: HashMap<String, String>,
    entries: Vec<(Vec<String>, String, String)>,
    options: MatchOptions,
    /// Problems found while building (bad phrases).
    pub warnings: Vec<String>,
}

impl Matcher {
    pub fn new(options: MatchOptions) -> Self {
        Self { options, ..Default::default() }
    }

    /// Build from the active commands of a set.
    pub fn from_commands(set: &CommandSet, options: MatchOptions) -> Self {
        let mut m = Self::new(options);
        for c in set.active() {
            for p in &c.phrases {
                if let Err(e) = m.add(p, &c.id) {
                    m.warnings.push(format!("{}: {e}", c.name));
                }
            }
        }
        m
    }

    pub fn add(&mut self, phrase: &str, command_id: &str) -> Result<(), PhraseError> {
        for v in expand(phrase)? {
            self.exact.entry(v.clone()).or_insert_with(|| command_id.to_string());
            let words = v.split(' ').map(str::to_string).collect();
            self.entries.push((words, v, command_id.to_string()));
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every phrase variant, for the recognizer's grammar.
    pub fn variants(&self) -> Vec<String> {
        let mut v: Vec<String> = self.exact.keys().cloned().collect();
        v.sort();
        v
    }

    /// The best command for `heard`, if any is close enough.
    pub fn find(&self, heard: &str) -> Option<Match> {
        let text = normalize(heard);
        if text.is_empty() {
            return None;
        }
        if let Some(id) = self.exact.get(&text) {
            return Some(Match { command_id: id.clone(), phrase: text, score: 1.0 });
        }
        let heard_words: Vec<&str> = text.split(' ').filter(|w| *w != "[unk]" && *w != "unk").collect();
        let mut best: Option<Match> = None;
        for (words, phrase, id) in &self.entries {
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            let mut score = sequence_similarity(&heard_words, &words);
            if self.options.allow_extra_words {
                score = score.max(subsequence_score(&heard_words, &words));
            }
            if score >= self.options.threshold && best.as_ref().is_none_or(|b| score > b.score) {
                best = Some(Match { command_id: id.clone(), phrase: phrase.clone(), score });
            }
        }
        best
    }
}

fn levenshtein<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for (i, x) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + usize::from(x != y));
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

/// 0..1 similarity of two words by edit distance on characters.
fn word_similarity(a: &str, b: &str) -> f32 {
    if a == b {
        return 1.0;
    }
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let max = a.len().max(b.len()).max(1);
    1.0 - levenshtein(&a, &b) as f32 / max as f32
}

/// 0..1 similarity of two word sequences (edit distance on words, near-identical words count as equal).
fn sequence_similarity(a: &[&str], b: &[&str]) -> f32 {
    let fuzzy: Vec<&str> = a.iter().map(|w| b.iter().find(|p| word_similarity(w, p) >= 0.8).copied().unwrap_or(w)).collect();
    let max = a.len().max(b.len()).max(1);
    1.0 - levenshtein(&fuzzy, b) as f32 / max as f32
}

/// How well `phrase` appears, in order, inside `heard` with extra words allowed around and between.
/// Every phrase word must be found; extra words cost a little.
fn subsequence_score(heard: &[&str], phrase: &[&str]) -> f32 {
    if phrase.is_empty() || heard.len() < phrase.len() {
        return 0.0;
    }
    let mut i = 0;
    let mut sim_total = 0.0;
    for p in phrase {
        let mut found = false;
        while i < heard.len() {
            let s = word_similarity(heard[i], p);
            i += 1;
            if s >= 0.8 {
                sim_total += s;
                found = true;
                break;
            }
        }
        if !found {
            return 0.0;
        }
    }
    let extra = (heard.len() - phrase.len()) as f32;
    (sim_total / phrase.len() as f32) * (1.0 - 0.03 * extra).max(0.8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Command, Profile};

    #[test]
    fn expansion() {
        assert_eq!(expand("open [the] map").unwrap(), vec!["open map", "open the map"]);
        assert_eq!(expand("(red|blue) team").unwrap(), vec!["blue team", "red team"]);
        let v = expand("switch to [the] (demon|evil (robot|clown)) voice").unwrap();
        assert_eq!(v.len(), 6);
        assert!(v.contains(&"switch to the evil clown voice".to_string()));
        assert_eq!(expand("  Hello,   WORLD!  ").unwrap(), vec!["hello world"]);
        assert_eq!(expand("don't stop").unwrap(), vec!["don't stop"]);
        assert!(matches!(expand("open (the map"), Err(PhraseError::Unbalanced(_))));
        assert!(matches!(expand("open the] map"), Err(PhraseError::Unbalanced(_))));
        assert!(matches!(expand("[]"), Err(PhraseError::Empty)));
        // 4^5 = 1024 variants.
        assert!(matches!(expand("(a|b|c|d) (a|b|c|d) (a|b|c|d) (a|b|c|d) (a|b|c|d)"), Err(PhraseError::TooMany(_))));
        // Top-level alternatives.
        assert_eq!(expand("yes|no").unwrap(), vec!["no", "yes"]);
    }

    fn matcher() -> Matcher {
        let mut set = CommandSet { profiles: vec![Profile { name: "t".into(), enabled: true, commands: vec![] }] };
        let mk = |id: &str, phrases: &[&str]| Command { id: id.into(), phrases: phrases.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        set.profiles[0].commands.push(mk("demon", &["switch to [the] demon voice"]));
        set.profiles[0].commands.push(mk("map", &["open [the] map"]));
        set.profiles[0].commands.push(mk("horn", &["(play|hit) [the] air horn"]));
        Matcher::from_commands(&set, MatchOptions::default())
    }

    #[test]
    fn exact_and_fuzzy() {
        let m = matcher();
        assert_eq!(m.find("Open the map").unwrap().command_id, "map");
        assert_eq!(m.find("open the map").unwrap().score, 1.0);
        let fuzzy = m.find("please switch to the demon voice now").unwrap();
        assert_eq!(fuzzy.command_id, "demon");
        assert!(fuzzy.score < 1.0);
        assert_eq!(m.find("hit the airhorn").map(|m| m.command_id), None, "joined words differ too much");
        assert_eq!(m.find("hit the air horns").unwrap().command_id, "horn");
        assert!(m.find("what's for dinner tonight").is_none());
        assert!(m.find("open").is_none());
        assert!(m.find("").is_none());
        assert!(m.find("[unk]").is_none());
    }

    #[test]
    fn no_extra_words_when_disabled() {
        let mut m = matcher();
        m.options.allow_extra_words = false;
        assert!(m.find("please could you switch to the demon voice right now thanks").is_none());
    }

    #[test]
    fn wake_word() {
        assert_eq!(strip_wake_word("Computer, open the map", "computer").as_deref(), Some("open the map"));
        assert_eq!(strip_wake_word("hey yapper open map", "hey yapper").as_deref(), Some("open map"));
        assert_eq!(strip_wake_word("open the map", "computer"), None);
    }

    #[test]
    fn grammar_json() {
        let g = vosk_grammar(&["open [the] map".into(), "bad (".into()]);
        let v: Vec<String> = serde_json::from_str(&g).unwrap();
        assert_eq!(v, vec!["open map", "open the map", "[unk]"]);
        assert_eq!(vocabulary(&["open [the] map".into()]), vec!["map", "open", "the"]);
    }
}
