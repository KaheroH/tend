//! `tend act game` and `tend act game lookup`: a game's details, and whether it's installed.
//!
//! Details come from Wikidata (no key), then IGDB when its credentials file exists, which adds
//! the summary and time to beat, and fills anything Wikidata lacks. `lookup` stops there.
//! The action also checks the libraries on this host: Steam's app manifests (installed games
//! only, since Steam keeps no offline list of owned ones) and Heroic's store caches (Epic, GOG,
//! Amazon: owned and installed). Nothing is bought or downloaded. Installed is `ready`;
//! anything else is `wanted`, with what was found in the summary.
//!
//! A year in parentheses picks between games of one name: `Prey (2017)`.

use std::path::{Path, PathBuf};

use color_eyre::eyre::{Result, eyre};
use serde_json::Value;
use tend::{Outcome, State, uda};

use super::http::{Http, enc};

/// What the lookups found. Every field is optional: each source fills what it has.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Meta {
    pub title: Option<String>,
    pub released: Option<i64>,
    pub developer: Vec<String>,
    pub genres: Vec<String>,
    pub platforms: Vec<String>,
    pub overview: Option<String>,
    /// Minutes to beat it, at a normal pace.
    pub length: Option<i64>,
    pub reference: Option<String>,
}

impl Meta {
    /// Fill what `self` lacks from `other`.
    fn or(mut self, other: Meta) -> Meta {
        self.title = self.title.or(other.title);
        self.released = self.released.or(other.released);
        for (mine, theirs) in [(&mut self.developer, other.developer), (&mut self.genres, other.genres), (&mut self.platforms, other.platforms)] {
            if mine.is_empty() {
                *mine = theirs;
            }
        }
        self.overview = self.overview.or(other.overview);
        self.length = self.length.or(other.length);
        self.reference = self.reference.or(other.reference);
        self
    }

    fn fields(&self, mut o: Outcome) -> Outcome {
        if let Some(y) = self.released {
            o = o.field(uda::RELEASED, y.to_string());
        }
        for (k, v) in [(uda::DEVELOPER, &self.developer), (uda::GENRES, &self.genres), (uda::PLATFORMS, &self.platforms)] {
            if !v.is_empty() {
                o = o.field(k, v.join(", "));
            }
        }
        if let Some(text) = &self.overview {
            o = o.field(uda::OVERVIEW, one_line(text, 600));
        }
        if let Some(m) = self.length {
            o = o.field(uda::LENGTH, m.to_string());
        }
        o
    }
}

/// Where a game was found on this host.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    /// `steam`, or Heroic's runner (`legendary`, `gog`, `nile`).
    pub store: String,
    pub id: String,
    pub name: String,
    pub installed: bool,
}

impl Found {
    fn store_name(&self) -> &str {
        match self.store.as_str() {
            "steam" => "Steam",
            "legendary" => "Epic (Heroic)",
            "gog" => "GOG (Heroic)",
            "nile" => "Amazon (Heroic)",
            s => s,
        }
    }
}

pub fn run(task: &Value, igdb_file: Option<&Path>, lookup_only: bool) -> Outcome {
    match act(task, igdb_file, lookup_only) {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!(error = ?e, lookup_only, "game action failed");
            Outcome::new(State::Failed, format!("{e}"))
        }
    }
}

#[tracing::instrument(skip_all, fields(lookup_only, title = tracing::field::Empty), err(Display))]
fn act(task: &Value, igdb_file: Option<&Path>, lookup_only: bool) -> Result<Outcome> {
    let subject = super::subject(task);
    let subject = subject.strip_prefix("game:").unwrap_or(&subject).trim().to_string();
    let (title, year) = split_year(&subject);
    tracing::Span::current().record("title", title.as_str());
    let http = Http::new();
    let (wiki, wiki_note) = match wikidata(&http, &title, year) {
        Ok(m) => (m, None),
        Err(e) => {
            tracing::warn!(error = %e, "Wikidata lookup failed: carrying on with IGDB and the library");
            (None, Some(format!("Wikidata failed: {e}")))
        }
    };
    let (igdb, igdb_note) = match igdb_file.filter(|p| p.exists()) {
        None => {
            let why = match igdb_file {
                Some(p) => format!("IGDB skipped: no credentials at {}", p.display()),
                None => "IGDB skipped: no igdb_file set".to_string(),
            };
            tracing::info!(reason = %why, "IGDB not consulted: Wikidata only");
            (None, Some(why))
        }
        Some(p) => match igdb(&http, p, &title, year) {
            Ok(m) => (m, None),
            Err(e) => {
                tracing::warn!(error = %e, "IGDB lookup failed: Wikidata only");
                (None, Some(format!("IGDB failed: {e}")))
            }
        },
    };
    // IGDB first where both have a field: its genres and platforms are game-specific terms.
    let meta = match (igdb, wiki) {
        (Some(i), Some(w)) => Some(i.or(w)),
        (i, w) => i.or(w),
    }
    // A source with no English label (Clair Obscur on Wikidata) still names the game as typed.
    .map(|m| Meta { title: m.title.filter(|t| !t.is_empty()).or_else(|| Some(title.clone())), ..m });
    let about = meta.as_ref().map(describe).unwrap_or_else(|| format!("no details found for {title:?}"));
    let note: String = [wiki_note, igdb_note].into_iter().flatten().map(|n| format!("; {n}")).collect();
    if lookup_only {
        let Some(m) = meta else { return Err(eyre!("no Wikidata or IGDB match for {title:?}{note}")) };
        let mut o = m.fields(Outcome::new(State::Ready, format!("{about}{note}")));
        if let Some(r) = &m.reference {
            o = o.field(uda::REF, r.clone());
        }
        return Ok(o);
    }
    let found = library(&steam_roots(), &heroic_root(), meta.as_ref().and_then(|m| m.title.as_deref()).unwrap_or(&title), &title);
    let installed = found.iter().find(|f| f.installed);
    let (state, place) = match (installed, found.first()) {
        (Some(f), _) => (State::Ready, format!("installed on {}", f.store_name())),
        (None, Some(f)) => (State::Wanted, format!("owned on {}, not installed", f.store_name())),
        (None, None) => (State::Wanted, "not installed on Steam, and not in Heroic's libraries".to_string()),
    };
    tracing::info!(state = %state, found = found.len(), installed = installed.is_some(), "library checked: installed anywhere is ready, otherwise wanted");
    let mut o = Outcome::new(state, format!("{place} · {about}{note}"));
    if let Some(m) = &meta {
        o = m.fields(o);
    }
    let reference = installed.or(found.first()).map(|f| format!("{}:{}", f.store, f.id)).or_else(|| meta.and_then(|m| m.reference));
    if let Some(r) = reference {
        o = o.field(uda::REF, r);
    }
    Ok(o)
}

/// `Hades (2020), Supergiant Games, ~22h to beat`.
fn describe(m: &Meta) -> String {
    let mut s = m.title.clone().unwrap_or_default();
    if let Some(y) = m.released {
        s.push_str(&format!(" ({y})"));
    }
    if !m.developer.is_empty() {
        s.push_str(&format!(", {}", m.developer.join(", ")));
    }
    if let Some(l) = m.length {
        s.push_str(&format!(", ~{} to beat", tend::registry::minutes(l as u32)));
    }
    s
}

/// `("Prey", Some(2017))` from `Prey (2017)`.
pub fn split_year(s: &str) -> (String, Option<i64>) {
    let t = s.trim();
    if let Some(open) = t.rfind(" (")
        && let Some(inner) = t[open + 2..].strip_suffix(')')
        && let Ok(y) = inner.parse::<i64>()
        && (1950..=2100).contains(&y)
    {
        return (t[..open].trim().to_string(), Some(y));
    }
    (t.to_string(), None)
}

/// Lowercase letters and digits only: `Baldur's Gate 3` and `Baldurs Gate 3™` compare equal.
pub fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn one_line(s: &str, max: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &flat[..i]),
        None => flat,
    }
}

const VIDEO_GAME: &str = "Q7889";
const EARLY_ACCESS: &str = "Q17042291";

#[tracing::instrument(skip(http), fields(peer = "wikidata", picked = tracing::field::Empty), err(Display))]
fn wikidata(http: &Http, title: &str, year: Option<i64>) -> Result<Option<Meta>> {
    let api = "https://www.wikidata.org/w/api.php";
    let search = format!("{api}?action=query&list=search&srsearch={}&srlimit=10&format=json", enc(&format!("{title} haswbstatement:P31={VIDEO_GAME}")));
    let (status, v) = http.json("wikidata", &search)?;
    if status != 200 {
        return Err(eyre!("Wikidata search answered HTTP {status}"));
    }
    let ids: Vec<String> = v["query"]["search"].as_array().into_iter().flatten().filter_map(|h| h["title"].as_str().map(String::from)).collect();
    if ids.is_empty() {
        tracing::info!("no Wikidata video game by that name");
        return Ok(None);
    }
    let url = format!("{api}?action=wbgetentities&ids={}&props=labels|claims&languages=en&format=json", ids.join("|"));
    let (status, ents) = http.json("wikidata", &url)?;
    if status != 200 {
        return Err(eyre!("Wikidata entities answered HTTP {status}"));
    }
    let Some((id, e)) = pick_entity(&ids, &ents["entities"], title, year) else { return Ok(None) };
    tracing::Span::current().record("picked", id.as_str());
    let refs = |p: &str| -> Vec<String> {
        e["claims"][p].as_array().into_iter().flatten().filter_map(|c| c["mainsnak"]["datavalue"]["value"]["id"].as_str().map(String::from)).collect()
    };
    let (dev, genre, plat) = (refs("P178"), refs("P136"), refs("P400"));
    let wanted: Vec<&String> = dev.iter().chain(&genre).chain(&plat).take(50).collect();
    let labels = if wanted.is_empty() {
        Value::Null
    } else {
        let url = format!("{api}?action=wbgetentities&ids={}&props=labels&languages=en&format=json", wanted.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("|"));
        http.json("wikidata", &url)?.1
    };
    let named = |ids: &[String]| -> Vec<String> { ids.iter().filter_map(|i| labels["entities"][i]["labels"]["en"]["value"].as_str().map(String::from)).collect() };
    let m = Meta {
        title: e["labels"]["en"]["value"].as_str().map(String::from),
        released: release_year(&e["claims"]["P577"]),
        developer: named(&dev),
        genres: named(&genre),
        platforms: named(&plat),
        reference: Some(format!("wikidata:{id}")),
        ..Meta::default()
    };
    tracing::info!(id = %id, released = ?m.released, developers = m.developer.len(), genres = m.genres.len(), platforms = m.platforms.len(), "Wikidata game picked: the first hit whose label is the title (and year, if given), else the first hit");
    Ok(Some(m))
}

/// The first search hit whose English label is the title (and, given a year, came out then),
/// else the first hit with that year, else the first hit.
pub fn pick_entity<'a>(ids: &[String], entities: &'a Value, title: &str, year: Option<i64>) -> Option<(String, &'a Value)> {
    let want = norm(title);
    let hits: Vec<(&String, &Value)> = ids.iter().filter_map(|i| entities.get(i).map(|e| (i, e))).collect();
    let year_ok = |e: &Value| year.is_none_or(|y| release_year(&e["claims"]["P577"]) == Some(y));
    let label = |e: &Value| e["labels"]["en"]["value"].as_str().map(norm).unwrap_or_default();
    hits.iter()
        .find(|(_, e)| label(e) == want && year_ok(e))
        .or_else(|| hits.iter().find(|(_, e)| year.is_some() && year_ok(e)))
        .or(hits.first())
        .map(|(i, e)| ((*i).clone(), *e))
}

/// The release year from P577 claims: the preferred one, else the earliest that isn't an early
/// access release.
pub fn release_year(claims: &Value) -> Option<i64> {
    let list = claims.as_array()?;
    let year = |c: &Value| c["mainsnak"]["datavalue"]["value"]["time"].as_str().and_then(|t| t.get(1..5)).and_then(|y| y.parse::<i64>().ok());
    let early = |c: &Value| c["qualifiers"]["P3831"].as_array().is_some_and(|q| q.iter().any(|q| q["datavalue"]["value"]["id"] == EARLY_ACCESS));
    list.iter()
        .filter(|c| c["rank"] == "preferred")
        .find_map(year)
        .or_else(|| list.iter().filter(|c| !early(c)).filter_map(year).min())
        .or_else(|| list.iter().filter_map(year).min())
}

#[tracing::instrument(skip(http, creds), fields(peer = "igdb"), err(Display))]
fn igdb(http: &Http, creds: &Path, title: &str, year: Option<i64>) -> Result<Option<Meta>> {
    let c: Value = serde_json::from_slice(&std::fs::read(creds).map_err(|e| eyre!("reading {}: {e}", creds.display()))?)
        .map_err(|e| eyre!("{}: not JSON: {e}", creds.display()))?;
    let (Some(id), Some(secret)) = (c["client_id"].as_str(), c["client_secret"].as_str()) else {
        return Err(eyre!("{} needs client_id and client_secret", creds.display()));
    };
    let token_url = format!("https://id.twitch.tv/oauth2/token?client_id={}&client_secret={}&grant_type=client_credentials", enc(id), enc(secret));
    let (status, body) = http.post("twitch", &token_url, &[], "")?;
    if status != 200 {
        return Err(eyre!("Twitch token answered HTTP {status}"));
    }
    let token: Value = serde_json::from_slice(&body).map_err(|e| eyre!("Twitch token: not JSON: {e}"))?;
    let bearer = format!("Bearer {}", token["access_token"].as_str().ok_or_else(|| eyre!("Twitch token reply has no access_token"))?);
    let headers = [("Client-ID", id), ("Authorization", bearer.as_str())];
    let query = format!(
        "search \"{}\"; fields name,first_release_date,summary,genres.name,platforms.name,involved_companies.developer,involved_companies.company.name; limit 10;",
        title.replace('"', "")
    );
    let (status, body) = http.post("igdb", "https://api.igdb.com/v4/games", &headers, &query)?;
    if status != 200 {
        return Err(eyre!("IGDB games answered HTTP {status}"));
    }
    let games: Value = serde_json::from_slice(&body).map_err(|e| eyre!("IGDB games: not JSON: {e}"))?;
    let Some(g) = pick_igdb(&games, title, year) else {
        tracing::info!("no IGDB game by that name");
        return Ok(None);
    };
    let gid = g["id"].as_i64().unwrap_or_default();
    let ttb = format!("fields normally; where game_id = {gid};");
    let length = match http.post("igdb", "https://api.igdb.com/v4/game_time_to_beats", &headers, &ttb) {
        Ok((200, body)) => serde_json::from_slice::<Value>(&body).ok().and_then(|v| v[0]["normally"].as_i64()).map(|s| (s + 59) / 60),
        Ok((status, _)) => {
            tracing::warn!(status, "IGDB time to beat refused: no length");
            None
        }
        Err(e) => {
            tracing::warn!(error = %e, "IGDB time to beat failed: no length");
            None
        }
    };
    let m = igdb_meta(g, length);
    tracing::info!(id = gid, released = ?m.released, length = ?m.length, "IGDB game picked: the first whose name is the title (and year, if given), else the first result");
    Ok(Some(m))
}

pub fn pick_igdb<'a>(games: &'a Value, title: &str, year: Option<i64>) -> Option<&'a Value> {
    let list = games.as_array()?;
    let want = norm(title);
    let year_of = |g: &Value| g["first_release_date"].as_i64().and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| i64::from(chrono::Datelike::year(&d)));
    let year_ok = |g: &Value| year.is_none_or(|y| year_of(g) == Some(y));
    list.iter()
        .find(|g| g["name"].as_str().map(norm).as_deref() == Some(want.as_str()) && year_ok(g))
        .or_else(|| list.iter().find(|g| year.is_some() && year_ok(g)))
        .or(list.first())
}

pub fn igdb_meta(g: &Value, length: Option<i64>) -> Meta {
    let names = |k: &str| -> Vec<String> { g[k].as_array().into_iter().flatten().filter_map(|x| x["name"].as_str().map(String::from)).collect() };
    let developer = g["involved_companies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["developer"].as_bool() == Some(true))
        .filter_map(|c| c["company"]["name"].as_str().map(String::from))
        .collect();
    Meta {
        title: g["name"].as_str().map(String::from),
        released: g["first_release_date"].as_i64().and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|d| i64::from(chrono::Datelike::year(&d))),
        developer,
        genres: names("genres"),
        platforms: names("platforms"),
        overview: g["summary"].as_str().map(String::from),
        length,
        reference: g["id"].as_i64().map(|i| format!("igdb:{i}")),
    }
}

/// Steam's library roots: `~/.local/share/Steam` and `~/.steam/steam`, plus every path its
/// `libraryfolders.vdf` lists.
pub fn steam_roots() -> Vec<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    let mut roots: Vec<PathBuf> = vec![home.join(".local/share/Steam"), home.join(".steam/steam")];
    for r in roots.clone() {
        if let Ok(text) = std::fs::read_to_string(r.join("steamapps/libraryfolders.vdf")) {
            roots.extend(vdf_values(&text, "path").into_iter().map(PathBuf::from));
        }
    }
    let mut seen = Vec::new();
    roots.retain(|r| {
        let key = std::fs::canonicalize(r).unwrap_or_else(|_| r.clone());
        let fresh = r.join("steamapps").is_dir() && !seen.contains(&key);
        seen.push(key);
        fresh
    });
    roots
}

pub fn heroic_root() -> PathBuf {
    dirs::config_dir().unwrap_or_default().join("heroic")
}

/// Every `"key"  "value"` pair with this key in a Valve KeyValues text file.
pub fn vdf_values(text: &str, key: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let parts: Vec<&str> = l.split('"').collect();
            // `\t"key"\t\t"value"` splits into ["\t", key, "\t\t", value, ""].
            (parts.len() >= 5 && parts[1] == key).then(|| parts[3].replace("\\\\", "\\"))
        })
        .collect()
}

/// The games on this host whose name is `title` or `alt` (letters and digits compared, and a
/// name's part before `:` or ` - ` counts too: `Hades: Deluxe` is Hades).
#[tracing::instrument(skip(steam, heroic), fields(peer = "game_libraries", steam_roots = steam.len(), found = tracing::field::Empty))]
pub fn library(steam: &[PathBuf], heroic: &Path, title: &str, alt: &str) -> Vec<Found> {
    let wants = [norm(title), norm(alt)];
    let matches = |name: &str| {
        let base = name.split([':', '–']).next().unwrap_or(name).split(" - ").next().unwrap_or(name);
        [norm(name), norm(base)].iter().any(|n| !n.is_empty() && wants.contains(n))
    };
    let mut found = Vec::new();
    for root in steam {
        let Ok(dir) = std::fs::read_dir(root.join("steamapps")) else { continue };
        for entry in dir.flatten() {
            let path = entry.path();
            let is_manifest = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("appmanifest_") && n.ends_with(".acf"));
            let Some(text) = is_manifest.then(|| std::fs::read_to_string(&path).ok()).flatten() else { continue };
            let (Some(name), Some(id)) = (vdf_values(&text, "name").into_iter().next(), vdf_values(&text, "appid").into_iter().next()) else { continue };
            if matches(&name) {
                let flags = vdf_values(&text, "StateFlags").into_iter().next().and_then(|f| f.parse::<u32>().ok()).unwrap_or(0);
                found.push(Found { store: "steam".into(), id, name, installed: flags & 4 != 0 });
            }
        }
    }
    for (runner, file) in [("legendary", "legendary_library.json"), ("gog", "gog_library.json"), ("nile", "nile_library.json")] {
        let path = heroic.join("store_cache").join(file);
        let Some(v) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else { continue };
        let list = v["library"].as_array().or_else(|| v["games"].as_array()).cloned().unwrap_or_default();
        for g in list {
            let Some(name) = g["title"].as_str() else { continue };
            if matches(name) {
                let id = g["app_name"].as_str().unwrap_or_default().to_string();
                found.push(Found { store: runner.into(), id, name: name.into(), installed: g["is_installed"].as_bool() == Some(true) });
            }
        }
    }
    tracing::Span::current().record("found", found.len());
    tracing::info!(found = ?found.iter().map(|f| format!("{}:{}{}", f.store, f.name, if f.installed { " (installed)" } else { "" })).collect::<Vec<_>>(), "searched Steam manifests and Heroic's store caches by name");
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn years_pick_between_games_of_one_name() {
        assert_eq!(split_year("Prey (2017)"), ("Prey".into(), Some(2017)));
        assert_eq!(split_year("Hades"), ("Hades".into(), None));
        assert_eq!(split_year("Persona 5 (Royal)"), ("Persona 5 (Royal)".into(), None));
    }

    #[test]
    fn the_release_is_the_preferred_date_else_the_first_not_early_access() {
        let claims = json!([
            {"rank": "normal", "mainsnak": {"datavalue": {"value": {"time": "+2018-12-06T00:00:00Z"}}}, "qualifiers": {"P3831": [{"datavalue": {"value": {"id": EARLY_ACCESS}}}]}},
            {"rank": "preferred", "mainsnak": {"datavalue": {"value": {"time": "+2020-09-17T00:00:00Z"}}}}
        ]);
        assert_eq!(release_year(&claims), Some(2020));
        let no_pref = json!([
            {"rank": "normal", "mainsnak": {"datavalue": {"value": {"time": "+2018-12-06T00:00:00Z"}}}, "qualifiers": {"P3831": [{"datavalue": {"value": {"id": EARLY_ACCESS}}}]}},
            {"rank": "normal", "mainsnak": {"datavalue": {"value": {"time": "+2021-08-13T00:00:00Z"}}}},
            {"rank": "normal", "mainsnak": {"datavalue": {"value": {"time": "+2020-09-17T00:00:00Z"}}}}
        ]);
        assert_eq!(release_year(&no_pref), Some(2020));
    }

    #[test]
    fn the_hit_named_as_the_title_beats_the_top_hit() {
        let ids: Vec<String> = ["Q2", "Q1"].map(String::from).to_vec();
        let ents = json!({
            "Q2": {"labels": {"en": {"value": "Hades II"}}, "claims": {}},
            "Q1": {"labels": {"en": {"value": "Hades"}}, "claims": {}}
        });
        assert_eq!(pick_entity(&ids, &ents, "Hades", None).unwrap().0, "Q1");
        assert_eq!(pick_entity(&ids, &ents, "Celeste", None).unwrap().0, "Q2", "no name match: the top hit");
    }

    #[test]
    fn igdb_results_read_into_fields() {
        let games = json!([
            {"id": 2, "name": "Hades II", "first_release_date": 1715212800},
            {"id": 1, "name": "Hades", "first_release_date": 1600300800, "summary": "Defy the god\n of the dead.",
             "genres": [{"name": "Role-playing (RPG)"}], "platforms": [{"name": "PC (Microsoft Windows)"}],
             "involved_companies": [{"developer": true, "company": {"name": "Supergiant Games"}}, {"developer": false, "company": {"name": "Publisher"}}]}
        ]);
        let g = pick_igdb(&games, "Hades", None).unwrap();
        let m = igdb_meta(g, Some(1320));
        assert_eq!(m.released, Some(2020));
        assert_eq!(m.developer, ["Supergiant Games"]);
        assert_eq!(m.reference.as_deref(), Some("igdb:1"));
        let o = m.fields(Outcome::new(State::Ready, ""));
        assert!(o.fields.iter().any(|(k, v)| k == "overview" && v == "Defy the god of the dead."));
        assert!(o.fields.iter().any(|(k, v)| k == "length" && v == "1320"));
        assert_eq!(describe(&m), "Hades (2020), Supergiant Games, ~22h to beat");
    }

    #[test]
    fn libraries_are_matched_by_name() {
        let dir = std::env::temp_dir().join(format!("tend-games-{}", std::process::id()));
        let apps = dir.join("steam/steamapps");
        std::fs::create_dir_all(&apps).unwrap();
        std::fs::write(apps.join("appmanifest_1145360.acf"), "\"AppState\"\n{\n\t\"appid\"\t\t\"1145360\"\n\t\"name\"\t\t\"Hades\"\n\t\"StateFlags\"\t\t\"4\"\n}\n").unwrap();
        std::fs::write(apps.join("appmanifest_1.acf"), "\"AppState\"\n{\n\t\"appid\"\t\t\"1\"\n\t\"name\"\t\t\"Hades II\"\n\t\"StateFlags\"\t\t\"4\"\n}\n").unwrap();
        let heroic = dir.join("heroic");
        std::fs::create_dir_all(heroic.join("store_cache")).unwrap();
        std::fs::write(
            heroic.join("store_cache/legendary_library.json"),
            r#"{"library": [{"title": "Celeste: Farewell", "app_name": "abc", "is_installed": false}]}"#,
        )
        .unwrap();
        let steam = vec![dir.join("steam")];
        let hades = library(&steam, &heroic, "Hades", "Hades");
        assert_eq!(hades, [Found { store: "steam".into(), id: "1145360".into(), name: "Hades".into(), installed: true }]);
        let celeste = library(&steam, &heroic, "Celeste", "celeste");
        assert_eq!(celeste.len(), 1);
        assert!(!celeste[0].installed && celeste[0].store == "legendary");
        assert!(library(&steam, &heroic, "Hollow Knight", "Hollow Knight").is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn vdf_pairs_are_read_by_key() {
        let t = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"/home/k/.local/share/Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"/mnt/games\"\n\t}\n}\n";
        assert_eq!(vdf_values(t, "path"), ["/home/k/.local/share/Steam", "/mnt/games"]);
    }
}
