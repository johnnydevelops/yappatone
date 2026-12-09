//! Google Translate's text-to-speech, using the same protocol as the Python `gTTS` library.
//!
//! The text is cut into chunks of at most [`MAX_CHUNK`] characters, each chunk is sent to
//! Translate's `batchexecute` endpoint (RPC `jQ1olc`), and the MP3 answers are decoded and
//! joined.

use std::time::Duration;

use anyhow::{Context, bail};
use base64::Engine as _;

use crate::{Cancel, Pcm, SetupHint, TtsEngine, TtsRequest, VoiceInfo, decode_audio};
use yappatone_core::params::ParamSpec;

/// Longest chunk Google accepts in one request.
pub const MAX_CHUNK: usize = 100;
const RPC: &str = "jQ1olc";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36";

/// Top-level domains of Google Translate; each gives some languages a different accent.
pub const TLDS: [&str; 13] =
    ["com", "co.uk", "com.au", "co.in", "ca", "ie", "co.za", "com.br", "pt", "fr", "es", "com.mx", "de"];

/// Languages gTTS supports: (code, name).
pub const LANGUAGES: &[(&str, &str)] = &[
    ("af", "Afrikaans"),
    ("am", "Amharic"),
    ("ar", "Arabic"),
    ("bg", "Bulgarian"),
    ("bn", "Bengali"),
    ("bs", "Bosnian"),
    ("ca", "Catalan"),
    ("cs", "Czech"),
    ("cy", "Welsh"),
    ("da", "Danish"),
    ("de", "German"),
    ("el", "Greek"),
    ("en", "English"),
    ("es", "Spanish"),
    ("et", "Estonian"),
    ("eu", "Basque"),
    ("fi", "Finnish"),
    ("fr", "French"),
    ("fr-CA", "French (Canada)"),
    ("gl", "Galician"),
    ("gu", "Gujarati"),
    ("ha", "Hausa"),
    ("hi", "Hindi"),
    ("hr", "Croatian"),
    ("hu", "Hungarian"),
    ("id", "Indonesian"),
    ("is", "Icelandic"),
    ("it", "Italian"),
    ("iw", "Hebrew"),
    ("ja", "Japanese"),
    ("jw", "Javanese"),
    ("km", "Khmer"),
    ("kn", "Kannada"),
    ("ko", "Korean"),
    ("la", "Latin"),
    ("lt", "Lithuanian"),
    ("lv", "Latvian"),
    ("ml", "Malayalam"),
    ("mr", "Marathi"),
    ("ms", "Malay"),
    ("my", "Myanmar (Burmese)"),
    ("ne", "Nepali"),
    ("nl", "Dutch"),
    ("no", "Norwegian"),
    ("pa", "Punjabi (Gurmukhi)"),
    ("pl", "Polish"),
    ("pt", "Portuguese (Brazil)"),
    ("pt-PT", "Portuguese (Portugal)"),
    ("ro", "Romanian"),
    ("ru", "Russian"),
    ("si", "Sinhala"),
    ("sk", "Slovak"),
    ("sq", "Albanian"),
    ("sr", "Serbian"),
    ("su", "Sundanese"),
    ("sv", "Swedish"),
    ("sw", "Swahili"),
    ("ta", "Tamil"),
    ("te", "Telugu"),
    ("th", "Thai"),
    ("tl", "Filipino"),
    ("tr", "Turkish"),
    ("uk", "Ukrainian"),
    ("ur", "Urdu"),
    ("vi", "Vietnamese"),
    ("yue", "Cantonese"),
    ("zh-CN", "Chinese (Simplified)"),
    ("zh-TW", "Chinese (Traditional)"),
];

pub struct Gtts {
    agent: ureq::Agent,
}

impl Default for Gtts {
    fn default() -> Self {
        Self::new()
    }
}

impl Gtts {
    pub fn new() -> Self {
        let agent = crate::http::agent_with(USER_AGENT, Duration::from_secs(20));
        Self { agent }
    }

    fn speak_chunk(&self, chunk: &str, lang: &str, slow: bool, tld: &str) -> anyhow::Result<Pcm> {
        let url = format!("https://translate.google.{tld}/_/TranslateWebserverUi/data/batchexecute");
        let body = request_body(chunk, lang, slow);
        let mut resp = self
            .agent
            .post(&url)
            .header("Content-Type", "application/x-www-form-urlencoded;charset=utf-8")
            .header("Referer", "http://translate.google.com/")
            .send(body)
            .context("couldn't reach Google Translate. Check your internet connection.")?;
        let text = resp.body_mut().read_to_string().context("couldn't read Google's answer")?;
        let audio = parse_response(&text)?;
        decode_audio(&audio).context("couldn't decode Google's audio")
    }
}

impl TtsEngine for Gtts {
    fn id(&self) -> &'static str {
        "gtts"
    }

    fn name(&self) -> &'static str {
        "Google (gTTS)"
    }

    fn check(&self) -> Result<(), SetupHint> {
        // Needs only an internet connection, which we can't cheaply check here.
        Ok(())
    }

    fn voices(&self) -> anyhow::Result<Vec<VoiceInfo>> {
        Ok(LANGUAGES
            .iter()
            .map(|(code, name)| VoiceInfo {
                id: (*code).to_string(),
                name: (*name).to_string(),
                language: Some((*code).to_string()),
                gender: None,
            })
            .collect())
    }

    fn params(&self, _voice: Option<&str>) -> Vec<ParamSpec> {
        vec![ParamSpec::toggle("slow", "Slow", false), ParamSpec::choice("tld", "Accent (domain)", &TLDS, 0)]
    }

    fn synthesize(&self, req: &TtsRequest, cancel: &Cancel) -> anyhow::Result<Pcm> {
        req.validate()?;
        let params = self.params(None);
        let slow = req.param(&params[0]) >= 0.5;
        let tld = TLDS.get(req.param(&params[1]) as usize).copied().unwrap_or("com");
        let lang = req.voice.as_deref().filter(|v| !v.is_empty()).unwrap_or("en");

        let chunks = tokenize(&req.text);
        if chunks.is_empty() {
            bail!("there's nothing to say in that text");
        }
        let mut out = Pcm::default();
        for chunk in &chunks {
            cancel.check()?;
            let pcm = self.speak_chunk(chunk, lang, slow, tld)?;
            if out.samples.is_empty() {
                out = pcm;
            } else if pcm.sample_rate == out.sample_rate && pcm.channels == out.channels {
                out.samples.extend(pcm.samples);
            } else {
                bail!("Google answered with audio in different formats");
            }
        }
        cancel.check()?;
        Ok(out)
    }
}

/// The `f.req` form body for one chunk, as gTTS builds it.
pub(crate) fn request_body(text: &str, lang: &str, slow: bool) -> String {
    let speed = if slow { serde_json::Value::Bool(true) } else { serde_json::Value::Null };
    let parameter = serde_json::json!([text, lang, speed, "null"]).to_string();
    let rpc = serde_json::json!([[[RPC, parameter, null, "generic"]]]).to_string();
    format!("f.req={}&", url_encode(&rpc))
}

/// Percent-encode everything but unreserved characters (RFC 3986).
fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Find the audio in a `batchexecute` answer and decode its base64.
pub(crate) fn parse_response(text: &str) -> anyhow::Result<Vec<u8>> {
    for line in text.lines() {
        if !line.contains(RPC) {
            continue;
        }
        if let Some(b64) = audio_from_json_line(line).or_else(|| audio_from_raw_line(line)) {
            if b64.is_empty() {
                bail!("Google returned no audio for that text");
            }
            return base64::engine::general_purpose::STANDARD
                .decode(b64.as_bytes())
                .context("Google's audio wasn't valid base64");
        }
    }
    if text.contains("\"er\"") || text.contains("error") {
        bail!("Google refused the request. The language may not be supported, or too many requests were sent.");
    }
    bail!("Google's answer had no audio in it")
}

/// The line is JSON: `[["wrb.fr","jQ1olc","[\"<base64>\"]",null,...]]`.
fn audio_from_json_line(line: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let entries = v.as_array()?;
    for entry in entries {
        let e = entry.as_array()?;
        if e.get(1).and_then(|x| x.as_str()) != Some(RPC) {
            continue;
        }
        let inner: serde_json::Value = serde_json::from_str(e.get(2)?.as_str()?).ok()?;
        return inner.get(0)?.as_str().map(str::to_string);
    }
    None
}

/// Fallback matching gTTS's regex `jQ1olc","\[\\"(.*)\\"]`.
fn audio_from_raw_line(line: &str) -> Option<String> {
    let start_pat = r#"jQ1olc","[\""#;
    let start = line.find(start_pat)? + start_pat.len();
    let rest = &line[start..];
    let end = rest.rfind(r#"\"]"#)?;
    Some(rest[..end].to_string())
}

/// Characters that end a chunk (kept with the text before them).
const PUNCTUATION: &[char] = &[
    '?', '!', '？', '！', '¡', '¿', ',', ';', ':', '…', '‥', '،', '—', '。', '，', '、', '：', '؟', '؛', '(', ')', '[', ']',
    '\n',
];

/// Split text into chunks of at most [`MAX_CHUNK`] characters, like gTTS's tokenizer:
/// cut at punctuation and line ends, cut over-long pieces at spaces, and drop pieces that
/// have nothing to say. Short neighbouring pieces are joined to save requests.
pub(crate) fn tokenize(text: &str) -> Vec<String> {
    let mut pieces: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        cur.push(c);
        // A period ends a piece only before whitespace or at the end, so "3.14" and "a.m." stay.
        let period_end = c == '.' && chars.get(i + 1).is_none_or(|n| n.is_whitespace());
        if PUNCTUATION.contains(&c) || period_end {
            pieces.push(std::mem::take(&mut cur));
        }
    }
    pieces.push(cur);

    let mut chunks: Vec<String> = Vec::new();
    for piece in pieces {
        let piece = piece.split_whitespace().collect::<Vec<_>>().join(" ");
        if !piece.chars().any(char::is_alphanumeric) {
            // Nothing to pronounce: keep the punctuation on the previous chunk if it fits.
            if let Some(last) = chunks.last_mut()
                && !piece.is_empty()
                && last.chars().count() + piece.chars().count() < MAX_CHUNK
            {
                last.push_str(&piece);
            }
            continue;
        }
        for part in minimize(&piece, MAX_CHUNK) {
            match chunks.last_mut() {
                Some(last) if last.chars().count() + 1 + part.chars().count() <= MAX_CHUNK => {
                    last.push(' ');
                    last.push_str(&part);
                }
                _ => chunks.push(part),
            }
        }
    }
    chunks
}

/// Cut `s` into parts of at most `max` characters, at spaces where possible.
fn minimize(s: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest: Vec<char> = s.trim().chars().collect();
    while rest.len() > max {
        let cut = rest[..=max].iter().rposition(|c| *c == ' ').filter(|&i| i > 0).unwrap_or(max);
        let (head, tail) = rest.split_at(cut);
        let head: String = head.iter().collect();
        if !head.trim().is_empty() {
            out.push(head.trim().to_string());
        }
        rest = tail.iter().collect::<String>().trim().chars().collect();
    }
    if !rest.is_empty() {
        out.push(rest.into_iter().collect());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_matches_gtts() {
        let body = request_body("Hi \"you\"", "en", false);
        let encoded = body.strip_prefix("f.req=").unwrap().strip_suffix('&').unwrap();
        let decoded = percent_decode(encoded);
        assert_eq!(decoded, r#"[[["jQ1olc","[\"Hi \\\"you\\\"\",\"en\",null,\"null\"]",null,"generic"]]]"#);
        let slow = percent_decode(request_body("a", "fr", true).strip_prefix("f.req=").unwrap().strip_suffix('&').unwrap());
        assert!(slow.contains(r#"\"fr\",true,\"null\""#), "{slow}");
    }

    fn percent_decode(s: &str) -> String {
        let b = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    fn words(s: &str) -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
    }

    #[test]
    fn chunks_are_short_and_lose_nothing() {
        let text = "Hello there, this is a test of the tokenizer! It has many words, and some punctuation; \
                    it also has a very long sentence without any punctuation that keeps going and going well past one hundred characters so it must be cut at spaces \
                    and pi is 3.14 isn't it? Yes.\nNew line here";
        let chunks = tokenize(text);
        assert!(chunks.iter().all(|c| c.chars().count() <= MAX_CHUNK), "{chunks:#?}");
        assert!(chunks.iter().all(|c| !c.trim().is_empty()));
        assert_eq!(words(&chunks.join(" ")), words(text));
        assert!(chunks.iter().any(|c| c.contains("3.14")));
    }

    #[test]
    fn long_word_is_hard_cut() {
        let text = "x".repeat(250);
        let chunks = tokenize(&text);
        assert_eq!(chunks.len(), 3);
        assert!(chunks.iter().all(|c| c.chars().count() <= MAX_CHUNK));
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn punctuation_only_is_dropped() {
        assert!(tokenize("?!... ,,").is_empty());
        assert_eq!(tokenize("Hi!!!"), vec!["Hi!!!".to_string()]);
    }

    #[test]
    fn multibyte_text() {
        let text = "日本語のテキスト。".repeat(30);
        let chunks = tokenize(&text);
        assert!(chunks.iter().all(|c| c.chars().count() <= MAX_CHUNK));
        assert_eq!(chunks.concat().replace(' ', ""), text);
    }

    #[test]
    fn parses_answer() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"ID3fake");
        let line = serde_json::json!([["wrb.fr", "jQ1olc", format!("[\"{b64}\"]"), null, null, null, "generic"]]).to_string();
        let answer = format!(")]}}'\n\n123\n{line}\n57\n[[\"di\",42]]\n");
        assert_eq!(parse_response(&answer).unwrap(), b"ID3fake");
        // The regex fallback handles lines that aren't valid JSON on their own.
        let broken = format!("[[\"wrb.fr\",\"jQ1olc\",\"[\\\"{b64}\\\"]\",null");
        assert_eq!(parse_response(&broken).unwrap(), b"ID3fake");
        assert!(parse_response("[[\"wrb.fr\",\"other\"]]").is_err());
    }

    #[test]
    #[ignore = "needs the internet"]
    fn gtts_live() {
        let pcm = Gtts::new().synthesize(&TtsRequest::new("Hello from Yappatone"), &Cancel::new()).unwrap();
        assert!(pcm.sample_rate > 0);
        assert!(pcm.duration_secs() > 0.5, "{} s", pcm.duration_secs());
    }
}
