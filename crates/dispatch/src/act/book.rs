//! `tend act book`: fill in a book's author and page count from Open Library. Nothing is
//! downloaded: there's no book service on htpc (Readarr is retired), so "ready" here means the
//! book's fields are filled in.
//!
//! "Title by Author" searches both fields; anything else searches Open Library's general query.

use color_eyre::eyre::{Result, eyre};
use serde_json::Value;
use tend::{Outcome, State, uda};

use super::http::{Http, enc};

pub fn run(task: &Value) -> Outcome {
    match lookup(task) {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!(error = ?e, "book lookup failed");
            Outcome::new(State::Failed, format!("{e}"))
        }
    }
}

/// `("Dune", Some("Frank Herbert"))` from "Dune by Frank Herbert".
pub fn split(subject: &str) -> (String, Option<String>) {
    match subject.rsplit_once(" by ") {
        Some((t, a)) if !t.trim().is_empty() && !a.trim().is_empty() => (t.trim().into(), Some(a.trim().into())),
        _ => (subject.trim().into(), None),
    }
}

#[tracing::instrument(skip_all, err(Display))]
fn lookup(task: &Value) -> Result<Outcome> {
    let http = Http::new();
    let (title, author) = split(&super::subject(task));
    let fields = "key,title,author_name,number_of_pages_median,first_publish_year";
    let url = match &author {
        Some(a) => format!("https://openlibrary.org/search.json?limit=1&fields={fields}&title={}&author={}", enc(&title), enc(a)),
        None => format!("https://openlibrary.org/search.json?limit=1&fields={fields}&q={}", enc(&title)),
    };
    tracing::info!(by_author = author.is_some(), "searching Open Library: title and author fields when the subject reads \"T by A\", else the general query");
    let (status, v) = http.json("openlibrary", &url)?;
    if status != 200 {
        return Err(eyre!("Open Library answered HTTP {status}"));
    }
    let Some(doc) = v["docs"].get(0) else {
        return Err(eyre!("no Open Library match for {title:?}"));
    };
    let found = doc["title"].as_str().unwrap_or_default();
    let by = doc["author_name"].get(0).and_then(Value::as_str);
    let pages = doc["number_of_pages_median"].as_i64();
    let year = doc["first_publish_year"].as_i64();
    let mut o = Outcome::new(State::Ready, "").field(uda::REF, format!("openlibrary:{}", doc["key"].as_str().unwrap_or_default()));
    if let Some(a) = by {
        o = o.field("author", a);
    }
    if let Some(p) = pages {
        o = o.field("pages_total", p.to_string());
    }
    if let Some(y) = year {
        o = o.field(uda::RELEASED, y.to_string());
    }
    o.summary = format!(
        "Open Library: {found}{}{}{}; no download",
        by.map(|a| format!(" by {a}")).unwrap_or_default(),
        year.map(|y| format!(" ({y})")).unwrap_or_default(),
        pages.map(|p| format!(", {p} pages")).unwrap_or_default()
    );
    Ok(o)
}

#[cfg(test)]
mod tests {
    #[test]
    fn splits_on_the_last_by() {
        assert_eq!(super::split("Dune by Frank Herbert"), ("Dune".into(), Some("Frank Herbert".into())));
        assert_eq!(super::split("Stand by Me by Stephen King"), ("Stand by Me".into(), Some("Stephen King".into())));
        assert_eq!(super::split("Middlemarch"), ("Middlemarch".into(), None));
    }
}
