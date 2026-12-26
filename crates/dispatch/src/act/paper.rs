//! `tend act paper`: resolve a paper from its arXiv id, DOI or exact title, fill in its title and
//! authors, and save an open-access PDF under `papers_dir`.
//!
//! Sources, in order: arXiv's API for arXiv ids (and `10.48550/arXiv.*` DOIs); Crossref for other
//! DOIs and for title searches; Unpaywall for a DOI's open-access PDF when `unpaywall_email` is
//! set (it requires one), else Crossref's own PDF links. A title search only counts when
//! Crossref's top hit has the same title once case and punctuation are ignored.

use std::path::{Path, PathBuf};

use color_eyre::eyre::{Result, eyre};
use regex::Regex;
use serde_json::Value;
use tend::{Outcome, State, uda};

use super::http::{Http, enc};
use crate::config::Config;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Id {
    Arxiv(String),
    Doi(String),
    Title(String),
}

/// What the subject names. Ids win over titles wherever they appear in the text.
pub fn parse(subject: &str) -> Id {
    let arxiv_new = Regex::new(r"(?i)arxiv(?:\.org/(?:abs|pdf))?[:/\s.]*(\d{4}\.\d{4,5}(?:v\d+)?)").expect("static");
    let arxiv_old = Regex::new(r"(?i)arxiv(?:\.org/(?:abs|pdf))?[:/\s]*([a-z\-]+(?:\.[a-z]{2})?/\d{7}(?:v\d+)?)").expect("static");
    let bare = Regex::new(r"^\d{4}\.\d{4,5}(?:v\d+)?$").expect("static");
    let doi = Regex::new(r#"(10\.\d{4,9}/[^\s"<>]+)"#).expect("static");
    let s = subject.trim();
    if let Some(c) = arxiv_new.captures(s).or_else(|| arxiv_old.captures(s)) {
        return Id::Arxiv(c[1].to_string());
    }
    if bare.is_match(s) {
        return Id::Arxiv(s.to_string());
    }
    if let Some(c) = doi.captures(s) {
        let d = c[1].trim_end_matches(['.', ',', ';', ')', ']']).to_string();
        if let Some(rest) = d.strip_prefix("10.48550/arXiv.").or_else(|| d.strip_prefix("10.48550/ARXIV.")) {
            return Id::Arxiv(rest.to_string());
        }
        return Id::Doi(d);
    }
    Id::Title(s.to_string())
}

#[derive(Debug, Default)]
struct Meta {
    title: String,
    authors: Vec<String>,
    year: Option<i64>,
    pdf_urls: Vec<String>,
    reference: String,
    /// The journal or proceedings (Crossref's container-title), or `arXiv cs.CL`.
    venue: Option<String>,
    doi: Option<String>,
    /// From Crossref's page range (`123-145`); otherwise counted in the saved PDF.
    pages: Option<i64>,
}

pub fn run(task: &Value, cfg: &Config) -> Outcome {
    match resolve(task, cfg) {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!(error = ?e, "paper lookup failed");
            Outcome::new(State::Failed, format!("{e}"))
        }
    }
}

#[tracing::instrument(skip_all, fields(id = tracing::field::Empty), err(Display))]
fn resolve(task: &Value, cfg: &Config) -> Result<Outcome> {
    let http = Http::new();
    let subject = super::subject(task);
    let id = parse(&subject);
    tracing::Span::current().record("id", tracing::field::debug(&id));
    tracing::info!(?id, "subject parsed: an arXiv id or DOI anywhere in it wins over treating it as a title");
    let meta = match &id {
        Id::Arxiv(a) => arxiv(&http, a)?,
        Id::Doi(d) => crossref_doi(&http, d, cfg)?,
        Id::Title(t) => crossref_title(&http, t, cfg)?,
    };
    let mut o = Outcome::new(State::Failed, "").field(uda::REF, meta.reference.clone());
    if !meta.authors.is_empty() {
        let author = if meta.authors.len() > 1 { format!("{} et al.", meta.authors[0]) } else { meta.authors[0].clone() };
        o = o.field("author", author);
    }
    // A bare id makes a poor description; the title reads better in every list.
    if !matches!(id, Id::Title(_)) && !meta.title.is_empty() {
        o = o.field("description", meta.title.clone());
    }
    if let Some(y) = meta.year {
        o = o.field(uda::RELEASED, y.to_string());
    }
    if let Some(v) = meta.venue.as_ref().filter(|v| !v.is_empty()) {
        o = o.field(uda::VENUE, v.clone());
    }
    if let Some(d) = &meta.doi {
        o = o.field(uda::DOI, d.clone());
    }
    if let Some(p) = meta.pages {
        o = o.field(uda::PAGES_TOTAL, p.to_string());
    }
    let year = meta.year.map(|y| format!(" ({y})")).unwrap_or_default();
    match download(&http, &meta, &cfg.papers_dir) {
        Ok(Some(path)) => {
            o.state = State::Ready;
            o.summary = format!("{}{year}: PDF at {}", meta.title, path.display());
            o = o.field(uda::FILE, path.display().to_string());
            match pdf_counts(&path) {
                Ok((pages, words)) => {
                    if meta.pages.is_none() {
                        tracing::info!(pages, "no page range from the metadata: counted the PDF's pages");
                        o = o.field(uda::PAGES_TOTAL, pages.to_string());
                    }
                    if words > 0 {
                        o = o.field(uda::WORDS_TOTAL, words.to_string());
                    } else {
                        tracing::warn!(path = %path.display(), "the PDF has no extractable text (a scan?): words_total left unset, so reading time uses words per page");
                    }
                }
                Err(e) => tracing::warn!(error = %e, path = %path.display(), "couldn't read the PDF: its pages and words are left unset"),
            }
        }
        Ok(None) => {
            let unpaywall = if cfg.unpaywall_email.is_some() { "" } else { "; Unpaywall skipped (unpaywall_email unset)" };
            o.summary = format!("{}{year}: no open-access PDF from {} source(s){unpaywall}", meta.title, meta.pdf_urls.len());
        }
        Err(e) => o.summary = format!("{}{year}: saving the PDF failed: {e}", meta.title),
    }
    Ok(o)
}

fn arxiv(http: &Http, id: &str) -> Result<Meta> {
    let (status, body) = http.get("arxiv", &format!("https://export.arxiv.org/api/query?id_list={}", enc(id)))?;
    if status != 200 {
        return Err(eyre!("arXiv answered HTTP {status} for {id}"));
    }
    let xml = String::from_utf8_lossy(&body);
    let entry = Regex::new(r"(?s)<entry>(.*?)</entry>").expect("static").captures(&xml).map(|c| c[1].to_string());
    let Some(entry) = entry else {
        return Err(eyre!("arXiv has no entry for {id}"));
    };
    let tag = |name: &str| {
        Regex::new(&format!(r"(?s)<{name}[^>]*>(.*?)</{name}>")).expect("static").captures(&entry).map(|c| squash(&c[1]))
    };
    let title = tag("title").unwrap_or_default();
    if title.is_empty() || title == "Error" {
        return Err(eyre!("arXiv has no paper {id}"));
    }
    let authors = Regex::new(r"(?s)<name>(.*?)</name>").expect("static").captures_iter(&entry).map(|c| squash(&c[1])).collect();
    let year = tag("published").and_then(|p| p.get(..4).and_then(|y| y.parse().ok()));
    let category = Regex::new(r#"<arxiv:primary_category[^>]*term="([^"]+)""#).expect("static").captures(&entry).map(|c| c[1].to_string());
    let venue = Some(category.map_or_else(|| "arXiv".to_string(), |c| format!("arXiv {c}")));
    let doi = tag("arxiv:doi");
    Ok(Meta {
        title,
        authors,
        year,
        pdf_urls: vec![format!("https://arxiv.org/pdf/{id}")],
        reference: format!("arxiv:{id}"),
        venue,
        doi,
        pages: None,
    })
}

fn crossref_doi(http: &Http, doi: &str, cfg: &Config) -> Result<Meta> {
    let (status, v) = http.json("crossref", &format!("https://api.crossref.org/works/{}", enc(doi)))?;
    if status != 200 {
        return Err(eyre!("Crossref answered HTTP {status} for doi:{doi}"));
    }
    let mut m = crossref_meta(&v["message"]);
    m.reference = format!("doi:{doi}");
    prepend_unpaywall(http, doi, cfg, &mut m);
    Ok(m)
}

fn crossref_title(http: &Http, title: &str, cfg: &Config) -> Result<Meta> {
    let url = format!("https://api.crossref.org/works?rows=1&query.bibliographic={}", enc(title));
    let (status, v) = http.json("crossref", &url)?;
    if status != 200 {
        return Err(eyre!("Crossref answered HTTP {status} to the title search"));
    }
    let Some(hit) = v["message"]["items"].get(0) else {
        return Err(eyre!("Crossref has no match for this title; add a DOI or arXiv id"));
    };
    let m = crossref_meta(hit);
    if norm(&m.title) != norm(title) {
        tracing::info!(found = %m.title, "top Crossref hit has a different title: not taken, since a wrong paper is worse than none");
        return Err(eyre!("no exact title match (Crossref's top hit: {:?}); add a DOI or arXiv id", m.title));
    }
    let doi = hit["DOI"].as_str().unwrap_or_default().to_string();
    let mut m = m;
    m.reference = format!("doi:{doi}");
    prepend_unpaywall(http, &doi, cfg, &mut m);
    Ok(m)
}

fn crossref_meta(w: &Value) -> Meta {
    let title = w["title"].get(0).and_then(Value::as_str).map(squash).unwrap_or_default();
    let authors = w["author"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|p| format!("{} {}", p["given"].as_str().unwrap_or(""), p["family"].as_str().unwrap_or("")).trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let year = w["issued"]["date-parts"][0][0].as_i64();
    let pdf_urls = w["link"]
        .as_array()
        .map(|l| {
            l.iter()
                .filter(|x| x["content-type"].as_str() == Some("application/pdf"))
                .filter_map(|x| x["URL"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let venue = w["container-title"].get(0).and_then(Value::as_str).map(squash);
    let doi = w["DOI"].as_str().map(str::to_string);
    let pages = w["page"].as_str().and_then(page_range);
    Meta { title, authors, year, pdf_urls, reference: String::new(), venue, doi, pages }
}

/// `123-145` (or `123–145`) as 23 pages. A lone page or a non-numeric range gives `None`.
fn page_range(s: &str) -> Option<i64> {
    let (a, b) = s.split_once(['-', '–'])?;
    let (a, b): (i64, i64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (b >= a).then_some(b - a + 1)
}

/// Pages in a saved PDF, read with lopdf.
/// The PDF's page count, and the words in its text (references and all), for reading time.
/// A page whose text doesn't extract counts no words rather than failing the rest.
#[tracing::instrument(fields(path = %path.display()), ret, err(Display))]
fn pdf_counts(path: &std::path::Path) -> Result<(usize, usize)> {
    let doc = lopdf::Document::load(path).map_err(|e| eyre!("reading {}: {e}", path.display()))?;
    let pages: Vec<u32> = doc.get_pages().keys().copied().collect();
    let mut failed = 0;
    let words = doc
        .extract_text_chunks(&pages)
        .into_iter()
        .map(|chunk| match chunk {
            Ok(text) => count_words(&text),
            Err(_) => {
                failed += 1;
                0
            }
        })
        .sum();
    if failed > 0 {
        tracing::warn!(failed, pages = pages.len(), "some pages' text didn't extract: their words aren't counted");
    }
    Ok((pages.len(), words))
}

/// Whitespace-separated words with a letter or digit in them, so stray punctuation and
/// hyphenation marks don't count.
fn count_words(text: &str) -> usize {
    text.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count()
}

/// Unpaywall's best open-access PDF goes first: publisher links in Crossref are often paywalled.
fn prepend_unpaywall(http: &Http, doi: &str, cfg: &Config, m: &mut Meta) {
    let Some(email) = cfg.unpaywall_email.as_deref().filter(|e| !e.is_empty()) else {
        tracing::info!("unpaywall_email unset: Unpaywall skipped, only Crossref's PDF links are tried");
        return;
    };
    match http.json("unpaywall", &format!("https://api.unpaywall.org/v2/{}?email={}", enc(doi), enc(email))) {
        Ok((200, v)) => {
            if let Some(u) = v["best_oa_location"]["url_for_pdf"].as_str() {
                m.pdf_urls.insert(0, u.to_string());
            } else {
                tracing::info!(is_oa = ?v["is_oa"].as_bool(), "Unpaywall has no open-access PDF for this DOI");
            }
        }
        Ok((status, _)) => tracing::warn!(status, "Unpaywall answered non-200"),
        Err(e) => tracing::warn!(error = %e, "Unpaywall unreachable"),
    }
}

/// Try each URL; keep the first that returns a real PDF. Written to a temp name, then renamed.
fn download(http: &Http, m: &Meta, dir: &Path) -> Result<Option<PathBuf>> {
    for url in &m.pdf_urls {
        let (status, body) = match http.get("pdf host", url) {
            Ok(r) => r,
            Err(e) => {
                tracing::info!(%url, error = %e, "PDF source unreachable: trying the next");
                continue;
            }
        };
        if status != 200 || !body.starts_with(b"%PDF") {
            tracing::info!(%url, status, bytes = body.len(), "not a PDF (paywall or landing page): trying the next");
            continue;
        }
        std::fs::create_dir_all(dir).map_err(|e| eyre!("creating {}: {e}", dir.display()))?;
        let id = m.reference.split_once(':').map_or("", |(_, r)| r);
        let name = format!("{}-{}.pdf", tend::slug(&m.title), tend::slug(id));
        let path = dir.join(name);
        let tmp = path.with_extension("pdf.part");
        std::fs::write(&tmp, &body).map_err(|e| eyre!("writing {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path).map_err(|e| eyre!("renaming to {}: {e}", path.display()))?;
        tracing::info!(path = %path.display(), bytes = body.len(), %url, "PDF saved");
        return Ok(Some(path));
    }
    Ok(None)
}

/// Whitespace runs to one space (arXiv titles wrap across lines).
fn squash(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn words_need_a_letter_or_digit() {
        assert_eq!(super::count_words("Attention is all  you need. — 2017 ( )"), 6);
    }

    #[test]
    fn page_ranges_count_both_ends() {
        assert_eq!(super::page_range("123-145"), Some(23));
        assert_eq!(super::page_range("7–7"), Some(1));
        assert_eq!(super::page_range("e1234"), None);
        assert_eq!(super::page_range("20-10"), None);
    }

    use super::*;

    #[test]
    fn parses_ids_wherever_they_are() {
        assert_eq!(parse("arXiv:2401.12345"), Id::Arxiv("2401.12345".into()));
        assert_eq!(parse("https://arxiv.org/abs/1706.03762v7"), Id::Arxiv("1706.03762v7".into()));
        assert_eq!(parse("2401.12345"), Id::Arxiv("2401.12345".into()));
        assert_eq!(parse("arxiv hep-th/9901001"), Id::Arxiv("hep-th/9901001".into()));
        assert_eq!(parse("see 10.1145/3290605.3300857."), Id::Doi("10.1145/3290605.3300857".into()));
        assert_eq!(parse("https://doi.org/10.48550/arXiv.1706.03762"), Id::Arxiv("1706.03762".into()));
        assert_eq!(parse("Attention Is All You Need"), Id::Title("Attention Is All You Need".into()));
    }

    #[test]
    fn title_match_ignores_case_and_punctuation() {
        assert_eq!(norm("Attention is all you need."), norm("ATTENTION IS ALL YOU NEED"));
        assert_ne!(norm("Attention is all you need"), norm("Attention is not all you need"));
    }
}
