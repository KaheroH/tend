//! What a media entry carries and how progress on it is typed, shared by every app that logs
//! it (forgelink on the desktop, jot on the phone):
//!
//! - [`fields`] and [`fields_for`]: the UDAs each area holds, in display order, and [`progress`], the short line a
//!   list row shows (`p. 143/428`, `1995 · 170 min`, `5h/~20h`).
//! - [`parse_reached`], [`parse_played`], [`split_note`], [`parse_minutes`], [`parse_length`]: what a session's
//!   prompts accept (`230 45m`, `1h30m Beat the second boss`, `45m The Fremen at last`).
//! - [`days_from_text`], [`days_text`], [`chunk_days`]: open sessions' weekdays (`tend_days`).
//! - [`infer_split`]: the progress unit when the registry isn't there to say.
//!
//! forgelink has its own copies of these from before this module existed; they match.

use chrono::{Datelike, Duration, NaiveDate, Weekday};

use crate::registry::Split;

/// One field an area carries: its UDA name, a short label, whether it's a whole number, and
/// whether that number is minutes (typed and shown as `1h30m`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
    pub count: bool,
    pub minutes: bool,
}

const fn text(name: &'static str, label: &'static str) -> Field {
    Field { name, label, count: false, minutes: false }
}
const fn count(name: &'static str, label: &'static str) -> Field {
    Field { name, label, count: true, minutes: false }
}
const fn mins(name: &'static str, label: &'static str) -> Field {
    Field { name, label, count: true, minutes: true }
}

/// Books and papers, then audiobooks' own: [`fields_for`] shows one set or the other.
const READING: &[Field] = &[
    text("author", "author"),
    text("narrator", "narrator"),
    count("pages_total", "pages"),
    count("page", "page"),
    count("words_total", "words"),
    mins("length", "length"),
    mins("played", "listened"),
    count("released", "released"),
    text("venue", "venue"),
    text("doi", "doi"),
    text("asin", "asin"),
];
/// Reading fields only a printed text has, hidden on an audiobook.
const PRINT_ONLY: &[&str] = &["pages_total", "page", "words_total", "venue", "doi"];
/// Reading fields only an audiobook has, hidden on a book or paper.
const AUDIO_ONLY: &[&str] = &["narrator", "length", "played", "asin"];
const WATCHING: &[Field] = &[
    count("released", "released"),
    count("runtime", "minutes"),
    text("director", "director"),
    text("genres", "genres"),
    count("episodes_total", "episodes"),
    count("episode", "episode"),
];
const LISTENING: &[Field] = &[text("artist", "artist"), count("released", "released"), count("tracks", "tracks"), text("genres", "genres")];
const PLAYING: &[Field] = &[
    text("developer", "developer"),
    count("released", "released"),
    text("genres", "genres"),
    text("platforms", "platforms"),
    mins("played", "played"),
    mins("length", "length"),
];

/// The fields an entry of `area` shows with this progress unit: reading splits into a book's
/// (pages, words) and an audiobook's (`split = "listen"`: narrator, length, listened, ASIN).
pub fn fields_for(area: &str, split: Option<Split>) -> Vec<Field> {
    let hidden = match (area, split) {
        ("reading", Some(Split::Listen)) => PRINT_ONLY,
        ("reading", _) => AUDIO_ONLY,
        _ => &[],
    };
    fields(area).iter().filter(|f| !hidden.contains(&f.name)).copied().collect()
}

/// Every field a media area can carry, in editor and detail order. Empty for other areas.
pub fn fields(area: &str) -> &'static [Field] {
    match area {
        "reading" => READING,
        "watching" => WATCHING,
        "listening" => LISTENING,
        "playing" => PLAYING,
        _ => &[],
    }
}

/// The feelings offered on finishing a chunk or an entry, when nothing configures others: the
/// 27 categories of Cowen and Keltner, "Self-report captures 27 distinct categories of emotion
/// bridged by continuous gradients" (PNAS 114(38), 2017), in their order, lowercased.
pub const DEFAULT_FEELINGS: &[&str] = &[
    "admiration",
    "adoration",
    "aesthetic appreciation",
    "amusement",
    "anger",
    "anxiety",
    "awe",
    "awkwardness",
    "boredom",
    "calmness",
    "confusion",
    "craving",
    "disgust",
    "empathic pain",
    "entrancement",
    "excitement",
    "fear",
    "horror",
    "interest",
    "joy",
    "nostalgia",
    "relief",
    "romance",
    "sadness",
    "satisfaction",
    "sexual desire",
    "surprise",
];

/// The short line a list row shows for an entry of `area`, from `get` (a field's value as
/// stored): `p. 143/428`, `ep. 3/10`, `1995 · 170 min`, `Radiohead · 1997`, `5h/~20h`.
pub fn progress(area: &str, get: impl Fn(&str) -> Option<String>) -> Option<String> {
    let n = |k: &str| get(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v >= 0.0).map(|v| v as u32);
    let join = |parts: Vec<Option<String>>| {
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        (!parts.is_empty()).then(|| parts.join(" · "))
    };
    match area {
        // An audiobook: its position against its running time.
        "reading" if n("length").is_some() => {
            Some(format!("{}/{}", crate::registry::position(n("played").unwrap_or(0)), crate::registry::minutes(n("length")?)))
        }
        "reading" => match (n("page"), n("pages_total")) {
            (None, None) => None,
            (Some(p), None) => Some(format!("p. {p}")),
            (p, Some(t)) => Some(format!("p. {}/{t}", p.unwrap_or(0))),
        },
        "watching" => match (n("episode"), n("episodes_total")) {
            (e, Some(t)) => Some(format!("ep. {}/{t}", e.unwrap_or(0))),
            (Some(e), None) => Some(format!("ep. {e}")),
            (None, None) => join(vec![n("released").map(|y| y.to_string()), n("runtime").map(|m| format!("{m} min"))]),
        },
        "listening" => join(vec![get("artist"), n("released").map(|y| y.to_string())]),
        "playing" => match (n("played"), n("length")) {
            (p, Some(l)) => Some(format!("{}/~{}", crate::registry::minutes(p.unwrap_or(0)), crate::registry::minutes(l))),
            (Some(p), None) => Some(format!("{} played", crate::registry::minutes(p))),
            (None, None) => join(vec![n("released").map(|y| y.to_string()), get("developer")]),
        },
        _ => None,
    }
}

/// The progress unit for an entry whose type the registry doesn't describe: pages for
/// reading, time for playing, episodes for watching when it has an episode count, else none.
pub fn infer_split(area: &str, has_episodes_total: bool) -> Option<Split> {
    match area {
        "reading" => Some(Split::Pages),
        "playing" => Some(Split::Time),
        "watching" if has_episodes_total => Some(Split::Episodes),
        _ => None,
    }
}

/// A value for a minutes field as typed: `702`, `45m`, `11h42m`, `11:42` or `11:42:10` (seconds
/// dropped), as whole minutes.
pub fn parse_length(word: &str) -> Option<u32> {
    let w = word.trim();
    if let Ok(n) = w.parse::<u32>() {
        return Some(n);
    }
    if w.contains(':') {
        let parts: Vec<u32> = w.split(':').map(|p| p.parse::<u32>().ok()).collect::<Option<_>>()?;
        return match parts[..] {
            [h, m] | [h, m, _] if m < 60 => Some(h * 60 + m),
            _ => None,
        };
    }
    parse_minutes(w)
}

/// `45m`, `1h`, `1h30m`, `90min`: minutes, for a session's time.
pub fn parse_minutes(word: &str) -> Option<u32> {
    let w = word.to_lowercase();
    let (hours, rest) = match w.split_once('h') {
        Some((h, rest)) => (h.parse::<u32>().ok()?, rest),
        None => (0, w.as_str()),
    };
    let rest = rest.trim_end_matches("min").trim_end_matches('m');
    let minutes = if rest.is_empty() {
        if !w.contains('h') {
            return None;
        }
        0
    } else {
        if !w.ends_with('m') && !w.ends_with("min") {
            return None;
        }
        rest.parse::<u32>().ok()?
    };
    Some(hours * 60 + minutes).filter(|m| *m > 0)
}

/// A session's `230` or `230 45m`: where you stopped, past `done` and no further than `total`,
/// and optionally how long it took. For time, see [`parse_played`].
pub fn parse_reached(input: &str, done: u32, total: Option<u32>, split: Split) -> Result<(u32, Option<u32>), String> {
    if split == Split::Time {
        let (reached, minutes, _) = parse_played(input, done)?;
        return Ok((reached, Some(minutes)));
    }
    let mut words = input.split_whitespace();
    let place = split.place();
    let example = if split == Split::Listen { "5h10m 45m" } else { "230 45m" };
    let first = words.next().ok_or_else(|| format!("Give the {place} you reached, and the time if you like: `{example}`"))?;
    let reached: u32 = if split == Split::Listen {
        parse_length(first).ok_or_else(|| format!("{first:?} isn't a position: `5h10m` or `5:10`"))?
    } else {
        first.parse().map_err(|_| format!("{first:?} isn't a {place} number"))?
    };
    if reached <= done {
        return Err(format!("You were already at {place} {}: give one past it", split.amount(done)));
    }
    if let Some(t) = total
        && reached > t
    {
        return Err(format!("It ends at {place} {}", split.amount(t)));
    }
    let minutes = match words.next() {
        None => None,
        Some(w) => Some(parse_minutes(w).ok_or_else(|| format!("{w:?} isn't a time: `45m`, `1h`, `1h30m`"))?),
    };
    if let Some(extra) = words.next() {
        return Err(format!("{extra:?} wasn't expected: give the {place}, then the time"));
    }
    Ok((reached, minutes))
}

/// A timed session's `1h30m Beat the second boss`: (progress after it, minutes played, note).
/// There's no end: playing past the time to beat is fine.
pub fn parse_played(input: &str, done: u32) -> Result<(u32, u32, Option<String>), String> {
    let mut words = input.split_whitespace();
    let first = words.next().ok_or("How long did you play? `1h30m`, then a note if you like")?;
    let minutes = parse_minutes(first).ok_or_else(|| format!("{first:?} isn't a time: `45m`, `1h`, `1h30m`"))?;
    let note = words.collect::<Vec<_>>().join(" ");
    Ok((done + minutes, minutes, Some(note).filter(|n| !n.is_empty())))
}

/// A chunk's note with an optional time first: `45m The Fremen at last`.
pub fn split_note(text: &str) -> (Option<u32>, Option<String>) {
    let text = text.trim();
    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    match parse_minutes(first) {
        Some(m) => (Some(m), Some(rest.trim().to_string()).filter(|r| !r.is_empty())),
        None => (None, Some(text.to_string()).filter(|t| !t.is_empty())),
    }
}

/// `sat,sun`, or `daily` when no days were named: how `tend_days` stores them.
pub fn days_text(days: &[Weekday]) -> String {
    if days.is_empty() { "daily".into() } else { days.iter().map(|d| d.to_string().to_lowercase()).collect::<Vec<_>>().join(",") }
}

/// `tend_days` back into weekdays; `daily` (or anything unreadable) is every day.
pub fn days_from_text(text: &str) -> Vec<Weekday> {
    text.split(',').filter_map(weekday).collect()
}

fn weekday(word: &str) -> Option<Weekday> {
    let w = word.trim().to_lowercase();
    if w.len() < 3 {
        return None;
    }
    [
        ("monday", Weekday::Mon),
        ("tuesday", Weekday::Tue),
        ("wednesday", Weekday::Wed),
        ("thursday", Weekday::Thu),
        ("friday", Weekday::Fri),
        ("saturday", Weekday::Sat),
        ("sunday", Weekday::Sun),
    ]
    .into_iter()
    .find(|(name, _)| name.starts_with(&w))
    .map(|(_, d)| d)
}

/// The days `n` chunks go on: from `today` (included), every day, or only the `weekdays`.
pub fn chunk_days(today: NaiveDate, n: usize, weekdays: &[Weekday]) -> Vec<NaiveDate> {
    (0..).map(|i| today + Duration::days(i)).filter(|d| weekdays.is_empty() || weekdays.contains(&d.weekday())).take(n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_with_a_unit() {
        assert_eq!(parse_minutes("45m"), Some(45));
        assert_eq!(parse_minutes("90min"), Some(90));
        assert_eq!(parse_minutes("1h"), Some(60));
        assert_eq!(parse_minutes("1h30m"), Some(90));
        assert_eq!(parse_minutes("45"), None);
        assert_eq!(parse_minutes("moved"), None);
        assert_eq!(parse_minutes("0m"), None);
        assert_eq!(split_note("45m The Fremen at last"), (Some(45), Some("The Fremen at last".into())));
        assert_eq!(split_note("1h"), (Some(60), None));
        assert_eq!(split_note("Mostly the desert"), (None, Some("Mostly the desert".into())));
        assert_eq!(split_note(""), (None, None));
    }

    #[test]
    fn where_a_session_stopped_is_past_the_last_and_within_the_end() {
        let p = Split::Pages;
        assert_eq!(parse_reached("230", 142, Some(604), p), Ok((230, None)));
        assert_eq!(parse_reached("604 1h30m", 142, Some(604), p), Ok((604, Some(90))));
        assert!(parse_reached("142", 142, Some(604), p).is_err());
        assert!(parse_reached("605", 142, Some(604), p).is_err());
        assert!(parse_reached("230 soon", 142, Some(604), p).is_err());
        assert!(parse_reached("", 142, Some(604), p).is_err());
        assert_eq!(parse_reached("9", 6, None, Split::Episodes), Ok((9, None)));
    }

    #[test]
    fn an_audiobook_session_gives_a_position_within_its_length() {
        let l = Split::Listen;
        assert_eq!(parse_reached("5h10m", 120, Some(702), l), Ok((310, None)));
        assert_eq!(parse_reached("5:10:42 40m", 120, Some(702), l), Ok((310, Some(40))));
        assert_eq!(parse_reached("1h", 120, Some(702), l), Err("You were already at position 2h: give one past it".into()));
        assert_eq!(parse_reached("12h", 120, Some(702), l), Err("It ends at position 11h42m".into()));
        assert_eq!((parse_length("702"), parse_length("11h42m"), parse_length("11:42")), (Some(702), Some(702), Some(702)));
        assert_eq!((parse_length("11:75"), parse_length("soon")), (None, None));
    }

    #[test]
    fn a_game_session_is_a_time_and_a_note() {
        assert_eq!(parse_played("1h30m Beat the second boss", 200), Ok((290, 90, Some("Beat the second boss".into()))));
        assert_eq!(parse_played("45m", 0), Ok((45, 45, None)));
        assert!(parse_played("Beat the boss", 0).is_err());
        assert!(parse_played("", 0).is_err());
        assert_eq!(parse_reached("2h", 1300, Some(1320), Split::Time), Ok((1420, Some(120))));
    }

    #[test]
    fn days_round_trip_and_chunk_days_repeat_weekly() {
        use chrono::Weekday::*;
        assert_eq!(days_text(&[Sat, Sun]), "sat,sun");
        assert_eq!(days_text(&[]), "daily");
        assert_eq!(days_from_text("sat,sun"), [Sat, Sun]);
        assert_eq!(days_from_text("daily"), []);
        let thu = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap();
        let d = |m, day| NaiveDate::from_ymd_opt(2026, m, day).unwrap();
        assert_eq!(chunk_days(thu, 3, &[]), [thu, d(12, 25), d(12, 26)]);
        assert_eq!(chunk_days(thu, 2, &[Wed]), [d(12, 30), NaiveDate::from_ymd_opt(2027, 1, 6).unwrap()]);
    }

    #[test]
    fn progress_lines_match_forgelinks() {
        let get = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
        assert_eq!(progress("reading", get(&[("page", "143"), ("pages_total", "428")])), Some("p. 143/428".into()));
        assert_eq!(progress("watching", get(&[("released", "1995"), ("runtime", "170")])), Some("1995 · 170 min".into()));
        assert_eq!(progress("watching", get(&[("episodes_total", "10")])), Some("ep. 0/10".into()));
        assert_eq!(progress("playing", get(&[("played", "300"), ("length", "1200")])), Some("5h/~20h".into()));
        assert_eq!(progress("reading", get(&[("length", "702")])), Some("0m/11h42m".into()));
        assert_eq!(progress("reading", get(&[("played", "310"), ("length", "702"), ("pages_total", "400")])), Some("5h10m/11h42m".into()));
        let names = |split| fields_for("reading", split).iter().map(|f| f.name).collect::<Vec<_>>();
        assert_eq!(names(Some(Split::Listen)), ["author", "narrator", "length", "played", "released", "asin"]);
        assert_eq!(names(Some(Split::Pages)), ["author", "pages_total", "page", "words_total", "released", "venue", "doi"]);
        assert_eq!(progress("listening", get(&[("artist", "Radiohead"), ("released", "1997")])), Some("Radiohead · 1997".into()));
        assert_eq!(progress("cooking", get(&[])), None);
        assert_eq!(infer_split("watching", false), None);
        assert_eq!(infer_split("watching", true), Some(Split::Episodes));
    }
}
