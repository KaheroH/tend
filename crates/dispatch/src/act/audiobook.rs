//! `tend act audiobook`: fill in an audiobook's author, narrator, running time and release year
//! from Audnexus (api.audnex.us, a public mirror of Audible's catalogue). Nothing is bought or
//! downloaded, so "ready" here means the fields are filled in, as for a book.
//!
//! Audnexus looks books up by ASIN only, with no title search. The ASIN comes from the entry's
//! `asin` field, or else from the title: a bare ASIN (`B08G9PRS1K`), one inside an Audible URL,
//! or one beside the title (`Project Hail Mary B08G9PRS1K`). An ASIN taken from the title also
//! renames the entry to the book's title as Audible has it, and moves the ASIN to `asin`.

use color_eyre::eyre::{Result, eyre};
use serde_json::Value;
use tend::{Outcome, State, uda};

use super::http::{Http, enc};

pub fn run(task: &Value, region: &str) -> Outcome {
    match lookup(task, region) {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!(error = ?e, "audiobook lookup failed");
            Outcome::new(State::Failed, format!("{e}"))
        }
    }
}

/// An Audible ASIN: ten letters and digits, either `B0` and eight more, or ten digits (the
/// ISBN-10 form older titles have). Upper-cased.
fn is_asin(word: &str) -> bool {
    word.len() == 10
        && word.chars().all(|c| c.is_ascii_alphanumeric())
        && (word.to_ascii_uppercase().starts_with("B0") || word.chars().all(|c| c.is_ascii_digit()))
}

/// The first ASIN in `subject`: a word of its own, or part of one (an Audible URL).
pub fn asin_in(subject: &str) -> Option<String> {
    subject.split(|c: char| !c.is_ascii_alphanumeric()).find(|part| is_asin(part)).map(str::to_ascii_uppercase)
}

/// Names from Audnexus's `[{"name": …}]` lists, comma-separated.
fn names(list: &Value) -> Option<String> {
    let names: Vec<&str> = list.as_array()?.iter().filter_map(|p| p["name"].as_str()).collect();
    (!names.is_empty()).then(|| names.join(", "))
}

#[tracing::instrument(skip(task), fields(asin = tracing::field::Empty, from_title = tracing::field::Empty), err(Display))]
fn lookup(task: &Value, region: &str) -> Result<Outcome> {
    let subject = super::subject(task);
    let subject = subject.strip_prefix("audiobook:").unwrap_or(&subject).trim().to_string();
    let field = crate::taskw::s(task, uda::ASIN).trim().to_ascii_uppercase();
    let (asin, rename) = if is_asin(&field) {
        (field, false)
    } else if let Some(asin) = asin_in(&subject) {
        (asin, true)
    } else {
        return Err(eyre!("no ASIN for {subject:?}: set asin (the B0… id in the book's Audible URL), or put it in the title"));
    };
    let span = tracing::Span::current();
    span.record("asin", asin.as_str());
    span.record("from_title", rename);
    tracing::info!("querying Audnexus by ASIN: the asin field when it holds one, else an ASIN found in the title (which then renames the entry)");
    let url = format!("https://api.audnex.us/books/{}?region={}", enc(&asin), enc(region));
    let (status, v) = Http::new().json("audnexus", &url)?;
    match status {
        200 => {}
        404 => return Err(eyre!("Audnexus has no {asin} in the {region} region")),
        s => return Err(eyre!("Audnexus answered HTTP {s} for {asin}")),
    }
    let title = v["title"].as_str().unwrap_or_default();
    let author = names(&v["authors"]);
    let narrator = names(&v["narrators"]);
    let minutes = v["runtimeLengthMin"].as_u64().filter(|m| *m > 0);
    let year = v["releaseDate"].as_str().and_then(|d| d.get(..4)).filter(|y| y.chars().all(|c| c.is_ascii_digit()));
    let genres: Vec<&str> = v["genres"].as_array().into_iter().flatten().filter(|g| g["type"] == "genre").filter_map(|g| g["name"].as_str()).collect();
    tracing::info!(title, author = ?author, narrator = ?narrator, minutes = ?minutes, year = ?year, genres = genres.len(), "Audnexus found the book");

    let mut o = Outcome::new(State::Ready, "").field(uda::REF, format!("audible:{asin}")).field(uda::ASIN, asin.clone());
    if rename && !title.is_empty() {
        o = o.field("description", title);
    }
    for (k, val) in [(uda::AUTHOR, &author), (uda::NARRATOR, &narrator)] {
        if let Some(val) = val {
            o = o.field(k, val.clone());
        }
    }
    if let Some(m) = minutes {
        o = o.field(uda::LENGTH, m.to_string());
    }
    if let Some(y) = year {
        o = o.field(uda::RELEASED, y);
    }
    if !genres.is_empty() {
        o = o.field(uda::GENRES, genres.join(", "));
    }
    if let Some(d) = v["description"].as_str().filter(|d| !d.trim().is_empty()) {
        o = o.field(uda::OVERVIEW, d.trim());
    }
    o.summary = format!(
        "Audnexus: {title}{}{}{}{}; no download",
        author.as_deref().map(|a| format!(" by {a}")).unwrap_or_default(),
        narrator.as_deref().map(|n| format!(", read by {n}")).unwrap_or_default(),
        year.map(|y| format!(" ({y})")).unwrap_or_default(),
        minutes.map(|m| format!(", {}", tend::registry::minutes(m as u32))).unwrap_or_default(),
    );
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_an_asin_bare_in_a_url_or_after_the_title() {
        let hail_mary = Some("B08G9PRS1K".to_string());
        assert_eq!(asin_in("B08G9PRS1K"), hail_mary);
        assert_eq!(asin_in("b08g9prs1k"), hail_mary);
        assert_eq!(asin_in("https://www.audible.com/pd/Project-Hail-Mary-Audiobook/B08G9PRS1K?ref=x"), hail_mary);
        assert_eq!(asin_in("Project Hail Mary B08G9PRS1K"), hail_mary);
        assert_eq!(asin_in("Middlemarch"), None);
        assert_eq!(asin_in("Catch 1234567890abc"), None, "too long to be one");
        assert!(!is_asin("HAILMARYXX"), "letters only, not B0");
    }

    #[test]
    fn needs_an_asin() {
        let e = lookup(&serde_json::json!({"description": "Project Hail Mary"}), "us").unwrap_err();
        assert!(e.to_string().contains("no ASIN"), "{e}");
    }
}
