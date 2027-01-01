//! Logging something ad hoc, as forgelink's `J` and jot's Log new do: a day after `@`
//! (`Heat @ yesterday`), and what a new entry got to before it was logged (`120 40m`, `5h10m`,
//! `20h done`, or nothing for all of it). Shared so both apps read the same line the same way.

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, NaiveTime, Utc, Weekday};

/// `Heat @ yesterday` → (`Heat`, yesterday). No `@`: today.
pub fn split_day(text: &str, today: NaiveDate) -> Result<(String, NaiveDate), String> {
    match text.rsplit_once('@') {
        None => Ok((text.trim().to_string(), today)),
        Some((rest, day)) => Ok((rest.trim().to_string(), past_day(day, today)?)),
    }
}

/// A day on or before `today`: `today`, `yesterday`, a weekday (its latest, today counting),
/// `dec 20` or `20 december` (this year's, else last year's), or `2026-12-20`.
pub fn past_day(text: &str, today: NaiveDate) -> Result<NaiveDate, String> {
    let t = text.trim().to_lowercase();
    let refuse = || format!("`{}` isn't a day: try yesterday, mon, dec 20 or 2026-12-20", text.trim());
    match t.as_str() {
        "" => return Err(refuse()),
        "today" => return Ok(today),
        "yesterday" => return Ok(today - Duration::days(1)),
        _ => {}
    }
    if let Some(day) = weekday(&t) {
        let back = (7 + today.weekday().num_days_from_monday() - day.num_days_from_monday()) % 7;
        return Ok(today - Duration::days(back.into()));
    }
    if let Ok(d) = NaiveDate::parse_from_str(&t, "%Y-%m-%d") {
        return if d > today { Err(format!("{d} hasn't happened yet")) } else { Ok(d) };
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    let (m, d) = match words.as_slice() {
        [a, b] => match (month(a), b.parse::<u32>(), month(b), a.parse::<u32>()) {
            (Some(m), Ok(d), _, _) | (_, _, Some(m), Ok(d)) => (m, d),
            _ => return Err(refuse()),
        },
        _ => return Err(refuse()),
    };
    let this = NaiveDate::from_ymd_opt(today.year(), m, d).ok_or_else(refuse)?;
    if this <= today {
        Ok(this)
    } else {
        NaiveDate::from_ymd_opt(today.year() - 1, m, d).ok_or_else(refuse)
    }
}

/// `mon`, `thurs`, `saturday`: three letters or more of the name.
fn weekday(word: &str) -> Option<Weekday> {
    use Weekday::*;
    [Mon, Tue, Wed, Thu, Fri, Sat, Sun].into_iter().find(|d| {
        let name = match d {
            Mon => "monday",
            Tue => "tuesday",
            Wed => "wednesday",
            Thu => "thursday",
            Fri => "friday",
            Sat => "saturday",
            Sun => "sunday",
        };
        word.len() >= 3 && name.starts_with(word)
    })
}

fn month(word: &str) -> Option<u32> {
    const NAMES: [&str; 12] =
        ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
    NAMES.iter().position(|n| word.len() >= 3 && n.starts_with(word)).map(|i| i as u32 + 1)
}

/// Where a new entry got to, typed after its title: empty or a bare time (`3h`) is all of it;
/// otherwise the page or episode it stopped at, then optionally the time (`120 40m`).
pub fn parse_new_reached(input: &str) -> Result<(Option<u32>, Option<u32>), String> {
    let words: Vec<&str> = input.split_whitespace().collect();
    match words.as_slice() {
        [] => Ok((None, None)),
        [one] if crate::media::parse_minutes(one).is_some() => Ok((None, crate::media::parse_minutes(one))),
        [n, rest @ ..] => {
            let reached = n.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| format!("`{n}` isn't a page or episode number"))?;
            match rest {
                [] => Ok((Some(reached), None)),
                [t] => crate::media::parse_minutes(t).map(|m| (Some(reached), Some(m))).ok_or_else(|| format!("`{t}` isn't a time like 45m or 1h30m")),
                _ => Err("the number, then the time if you like: `120 40m`".into()),
            }
        }
    }
}

/// A new audiobook's line: the position it stopped at (`5h10m`, `5:10`), then the time it
/// took if you like (`5h10m 40m`), or empty if it's finished. (part reached, minutes) as
/// `parse_new_reached` gives them.
pub fn parse_new_listened(input: &str) -> Result<(Option<u32>, Option<u32>), String> {
    let words: Vec<&str> = input.split_whitespace().collect();
    let position = |w: &str| crate::media::parse_length(w).filter(|m| *m > 0).ok_or_else(|| format!("`{w}` isn't a position like 5h10m or 5:10"));
    match words.as_slice() {
        [] => Ok((None, None)),
        [p] => Ok((Some(position(p)?), None)),
        [p, t] => Ok((Some(position(p)?), Some(crate::media::parse_minutes(t).ok_or_else(|| format!("`{t}` isn't a time like 45m or 1h30m"))?))),
        _ => Err("the position, then the time if you like: `5h10m 40m`".into()),
    }
}

/// A new game's line: `1h30m` played so far (still playing), or `done` after it (`20h done`), or
/// empty, if it's finished. (part reached, minutes) as `parse_new_reached` gives them.
pub fn parse_new_played(input: &str) -> Result<(Option<u32>, Option<u32>), String> {
    let words: Vec<&str> = input.split_whitespace().collect();
    let time = |w: &str| crate::media::parse_minutes(w).ok_or_else(|| format!("`{w}` isn't a time like 45m or 1h30m"));
    match words.as_slice() {
        [] | ["done"] => Ok((None, None)),
        [t, "done"] => Ok((None, Some(time(t)?))),
        [t] => {
            let m = time(t)?;
            Ok((Some(m), Some(m)))
        }
        _ => Err("the time played (`1h30m`), with `done` after it if you finished: `20h done`".into()),
    }
}

/// When it happened: now for today, else midday that day (only the day shows anywhere).
pub fn moment(day: NaiveDate, today: NaiveDate) -> DateTime<Utc> {
    if day == today {
        return Utc::now();
    }
    day.and_time(NaiveTime::from_hms_opt(12, 0, 0).expect("a valid time"))
        .and_local_timezone(Local)
        .earliest()
        .map_or_else(Utc::now, |t| t.with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn a_day_after_the_at_is_on_or_before_today() {
        let fri = d("2026-12-25");
        assert_eq!(split_day("Heat", fri), Ok(("Heat".into(), fri)));
        assert_eq!(split_day("Heat @ yesterday", fri), Ok(("Heat".into(), d("2026-12-24"))));
        assert_eq!(split_day("Heat@mon", fri), Ok(("Heat".into(), d("2026-12-21"))));
        assert_eq!(past_day("fri", fri), Ok(fri), "today counts");
        assert_eq!(past_day("Saturday", fri), Ok(d("2026-12-19")));
        assert_eq!(past_day("dec 20", fri), Ok(d("2026-12-20")));
        assert_eq!(past_day("20 December", fri), Ok(d("2026-12-20")));
        assert_eq!(past_day("dec 31", fri), Ok(d("2025-12-31")), "not yet this year, so last year's");
        assert_eq!(past_day("2026-11-02", fri), Ok(d("2026-11-02")));
        assert!(past_day("2027-01-01", fri).is_err());
        assert!(past_day("soon", fri).is_err());
        assert!(past_day("fr", fri).is_err());
        assert!(split_day("Heat @", fri).is_err());
    }

    #[test]
    fn a_new_game_is_still_playing_unless_it_says_done() {
        assert_eq!(parse_new_played("1h30m"), Ok((Some(90), Some(90))));
        assert_eq!(parse_new_played("20h done"), Ok((None, Some(1200))));
        assert_eq!(parse_new_played(""), Ok((None, None)));
        assert_eq!(parse_new_played("done"), Ok((None, None)));
        assert!(parse_new_played("soon").is_err());
        assert!(parse_new_played("1h done again").is_err());
    }

    #[test]
    fn a_new_entry_is_finished_unless_it_stopped_somewhere() {
        assert_eq!(parse_new_reached(""), Ok((None, None)));
        assert_eq!(parse_new_reached("3h"), Ok((None, Some(180))));
        assert_eq!(parse_new_reached("120"), Ok((Some(120), None)));
        assert_eq!(parse_new_reached("120 40m"), Ok((Some(120), Some(40))));
        assert!(parse_new_reached("0").is_err());
        assert!(parse_new_reached("120 soon").is_err());
        assert!(parse_new_reached("120 40m more").is_err());
    }
}
