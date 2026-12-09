//! Finding sounds online: Myinstants (public search page) and Freesound (official API, needs
//! the user's own API key).

use std::io::Read;

use anyhow::{Context, anyhow};

#[derive(Debug, Clone, PartialEq)]
pub struct OnlineSound {
    pub name: String,
    pub detail: String,
    pub url: String,
}

pub const PROVIDERS: [&str; 2] = ["Myinstants", "Freesound"];
const MAX_DOWNLOAD: u64 = 20 * 1024 * 1024;

pub fn search(provider: usize, query: &str, freesound_key: &str) -> anyhow::Result<Vec<OnlineSound>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    match provider {
        0 => myinstants(query),
        _ => freesound(query, freesound_key),
    }
}

fn get_text(url: &str) -> anyhow::Result<String> {
    let mut resp = yappatone_tts::http::agent().get(url).call().context("couldn't reach the site (are you online?)")?;
    Ok(resp.body_mut().with_config().limit(8 * 1024 * 1024).read_to_string()?)
}

fn encode(q: &str) -> String {
    let mut out = String::new();
    for b in q.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn myinstants(query: &str) -> anyhow::Result<Vec<OnlineSound>> {
    let html = get_text(&format!("https://www.myinstants.com/en/search/?name={}", encode(query)))?;
    Ok(parse_myinstants(&html))
}

/// Each result has a `play('/media/sounds/x.mp3', …)` button followed by its `instant-link` title.
fn parse_myinstants(html: &str) -> Vec<OnlineSound> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find("onclick=\"play('") {
        rest = &rest[i + 15..];
        let Some(end) = rest.find('\'') else { break };
        let path = &rest[..end];
        let name = rest
            .find("class=\"instant-link")
            .and_then(|j| {
                let after = &rest[j..];
                let start = after.find('>')? + 1;
                let stop = after[start..].find('<')?;
                Some(decode_entities(after[start..start + stop].trim()))
            })
            .unwrap_or_else(|| "Sound".into());
        if path.starts_with("/media/") && path.ends_with(".mp3") && !out.iter().any(|s: &OnlineSound| s.url.ends_with(path)) {
            out.push(OnlineSound { name, detail: "myinstants.com".into(), url: format!("https://www.myinstants.com{path}") });
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    s.replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&lt;", "<").replace("&gt;", ">")
}

fn freesound(query: &str, key: &str) -> anyhow::Result<Vec<OnlineSound>> {
    if key.trim().is_empty() {
        return Err(anyhow!("Freesound needs an API key. Get one for free at freesound.org/apiv2/apply and paste it in Setup."));
    }
    let url = format!(
        "https://freesound.org/apiv2/search/text/?query={}&fields=name,duration,username,previews&page_size=40&token={}",
        encode(query),
        encode(key.trim())
    );
    let body = get_text(&url)?;
    let v: serde_json::Value = serde_json::from_str(&body)?;
    if let Some(detail) = v.get("detail").and_then(|d| d.as_str()) {
        return Err(anyhow!("Freesound: {detail}"));
    }
    Ok(v["results"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| {
                    let url = r["previews"]["preview-hq-mp3"].as_str()?.to_string();
                    Some(OnlineSound {
                        name: r["name"].as_str().unwrap_or("Sound").to_string(),
                        detail: format!("{:.1} s by {}", r["duration"].as_f64().unwrap_or(0.0), r["username"].as_str().unwrap_or("?")),
                        url,
                    })
                })
                .collect()
        })
        .unwrap_or_default())
}

/// Download a sound (with a size cap).
pub fn download(url: &str) -> anyhow::Result<Vec<u8>> {
    let resp = yappatone_tts::http::agent().get(url).call().context("download failed")?;
    let mut bytes = Vec::new();
    resp.into_body().into_reader().take(MAX_DOWNLOAD).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_myinstants_results() {
        let html = r#"<div class="instant"><button onclick="play('/media/sounds/vine-boom.mp3', 'loader-1', 'x')"></button>
            <a href="/en/instant/x/" class="instant-link link-secondary">VINE BOOM &amp; more</a></div>
            <div class="instant"><button onclick="play('/media/sounds/bruh.mp3', 'loader-2', 'y')"></button>
            <a class="instant-link link-secondary">Bruh</a></div>"#;
        let r = parse_myinstants(html);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].name, "VINE BOOM & more");
        assert_eq!(r[0].url, "https://www.myinstants.com/media/sounds/vine-boom.mp3");
        assert_eq!(r[1].name, "Bruh");
    }

    #[test]
    fn encodes_queries() {
        assert_eq!(encode("vine boom&x"), "vine+boom%26x");
    }
}
