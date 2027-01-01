//! One HTTPS agent for the built-in actions. The User-Agent names the tool only, no contact
//! details.

use std::{io::Read as _, time::Instant};

use color_eyre::eyre::{Result, eyre};

pub struct Http {
    agent: ureq::Agent,
}

impl Http {
    pub fn new() -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(60)))
            .user_agent(concat!("tend/", env!("CARGO_PKG_VERSION"), " (personal paper, book, audiobook and game lookup)"))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Self { agent }
    }

    /// GET `url`, returning (status, body). `peer` names the service for the flow view.
    #[tracing::instrument(skip(self), fields(peer = %peer, status = tracing::field::Empty, bytes = tracing::field::Empty, elapsed_ms = tracing::field::Empty), err(Display))]
    pub fn get(&self, peer: &str, url: &str) -> Result<(u16, Vec<u8>)> {
        let started = Instant::now();
        let mut resp = self.agent.get(url).call().map_err(|e| eyre!("GET {url}: {e}"))?;
        let mut status = resp.status().as_u16();
        if matches!(status, 429 | 503) {
            let wait = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(5).min(30);
            tracing::warn!(status, wait_s = wait, "rate limited or unavailable: waiting the server's Retry-After (5 s when it gives none, 30 s at most), then trying once more");
            std::thread::sleep(std::time::Duration::from_secs(wait));
            resp = self.agent.get(url).call().map_err(|e| eyre!("GET {url}: {e}"))?;
            status = resp.status().as_u16();
        }
        let mut body = Vec::new();
        resp.body_mut().as_reader().take(64 * 1024 * 1024).read_to_end(&mut body).map_err(|e| eyre!("reading {url}: {e}"))?;
        let span = tracing::Span::current();
        span.record("status", status);
        span.record("bytes", body.len());
        span.record("elapsed_ms", started.elapsed().as_millis() as u64);
        Ok((status, body))
    }

    /// POST `body` to `url` with these headers, returning (status, body).
    #[tracing::instrument(skip(self, headers, body), fields(peer = %peer, status = tracing::field::Empty, bytes = tracing::field::Empty, elapsed_ms = tracing::field::Empty), err(Display))]
    pub fn post(&self, peer: &str, url: &str, headers: &[(&str, &str)], body: &str) -> Result<(u16, Vec<u8>)> {
        let started = Instant::now();
        // The URL can carry a client secret (Twitch's token endpoint), so errors name the host only.
        let host = url.split('/').nth(2).unwrap_or(url).to_string();
        let mut req = self.agent.post(url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut resp = req.send(body).map_err(|e| eyre!("POST {host}: {e}"))?;
        let status = resp.status().as_u16();
        let mut out = Vec::new();
        resp.body_mut().as_reader().take(16 * 1024 * 1024).read_to_end(&mut out).map_err(|e| eyre!("reading {host}: {e}"))?;
        let span = tracing::Span::current();
        span.record("status", status);
        span.record("bytes", out.len());
        span.record("elapsed_ms", started.elapsed().as_millis() as u64);
        Ok((status, out))
    }

    pub fn json(&self, peer: &str, url: &str) -> Result<(u16, serde_json::Value)> {
        let (status, body) = self.get(peer, url)?;
        if status != 200 {
            return Ok((status, serde_json::Value::Null));
        }
        Ok((status, serde_json::from_slice(&body).map_err(|e| eyre!("{url}: not JSON: {e}"))?))
    }
}

/// Percent-encode a query value.
pub fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
