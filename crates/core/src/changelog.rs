//! The changelog file, to which each release adds a section.

use crate::config::Changelog;
use crate::notes;
use crate::plan::Plan;
use crate::template::{self, TemplateError};
use crate::unit::Unit;
use semver::Version;

/// The day a time falls on in UTC, as `2026-01-31`.
#[must_use]
pub fn date(seconds: i64) -> String {
    // Days are counted from 0000-03-01, so that a leap day is the last of its year. The method is Howard Hinnant's `civil_from_days`.
    let days = seconds.div_euclid(86_400) + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

/// Whether `line` is the heading of this version's section.
pub(crate) fn is_heading(line: &str, version: &str) -> bool {
    let words = |line: &str| {
        line.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')))
            .any(|word| word.trim_start_matches('v') == version)
    };
    line.starts_with("## ") && words(line)
}

/// A time in UTC, as `2026-01-31T12:30:00Z`.
#[must_use]
pub fn timestamp(seconds: i64) -> String {
    let second = seconds.rem_euclid(86_400);
    format!("{}T{:02}:{:02}:{:02}Z", date(seconds), second / 3_600, second / 60 % 60, second % 60)
}

/// The changelog `existing` with the section of `unit` above the older ones. A changelog that already has the version is returned as it is.
///
/// # Errors
///
/// Fails when the template of the plan cannot be used.
pub fn add(settings: &Changelog, plan: &Plan, unit: &Unit<'_>, existing: Option<&str>) -> Result<String, TemplateError> {
    let existing = existing.unwrap_or_default();
    if holds(existing, unit.version) {
        return Ok(existing.to_owned());
    }
    let section = section(settings, plan, unit)?;
    let first = lines(existing).find(|(_, line)| line.starts_with("## ") || heading(line).is_some()).map(|(at, _)| at);
    Ok(put(settings, existing, &section, first))
}

/// The changelog `existing` with `section`, which is that of `version`, above the first older one, or at the end when every other one is newer.
#[must_use]
pub fn insert(settings: &Changelog, existing: &str, section: &str, version: &Version) -> String {
    let older = lines(existing).find(|(_, line)| heading(line).is_some_and(|other| other < *version)).map(|(at, _)| at);
    // Definitions of links stand below every section.
    let end = || {
        let mut below = None;
        for (at, line) in lines(existing).filter(|(_, line)| !line.trim().is_empty()) {
            below = if line.starts_with('[') && line.contains("]: ") { below.or(Some(at)) } else { None };
        }
        below
    };
    put(settings, existing, section, older.or_else(end))
}

/// Whether a changelog has a section for this version.
#[must_use]
pub fn holds(existing: &str, version: &Version) -> bool {
    let text = version.to_string();
    lines(existing).any(|(_, line)| is_heading(line, &text) || heading(line).as_ref() == Some(version))
}

/// The section of `unit`, which starts with a heading that holds the version.
///
/// # Errors
///
/// Fails when the template of the plan cannot be used.
pub fn section(settings: &Changelog, plan: &Plan, unit: &Unit<'_>) -> Result<String, TemplateError> {
    if let Some(section) = template::section(settings, plan, unit)? {
        return Ok(section);
    }
    let version = unit.version;
    let mut document = notes::document_with(plan, unit, settings.sections.as_deref().unwrap_or(&plan.config.notes.sections));
    let title = match document.compare.take() {
        Some(compare) => format!("## [{version}]({compare}) ({})", date(plan.time)),
        None => format!("## {version} ({})", date(plan.time)),
    };
    document.preamble = None;
    let body = document.markdown(3);
    Ok(if body.is_empty() { format!("{title}\n") } else { format!("{title}\n\n{body}") })
}

/// The lines outside blocks of code, each with where it starts.
pub(crate) fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    let mut in_code = false;
    text.split_inclusive('\n').filter_map(move |line| {
        let start = at;
        at += line.len();
        let is_fence = line.trim_start().starts_with("```");
        in_code ^= is_fence;
        (!in_code && !is_fence).then_some((start, line))
    })
}

/// The version whose section starts with this line. Some tools give a section a heading of the first or the third level by how large the release is, and then the version is the first word of it.
fn heading(line: &str) -> Option<Version> {
    let text = line.trim_start_matches('#');
    if !text.starts_with(' ') {
        return None;
    }
    let words = text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))).filter(|word| !word.is_empty());
    let mut versions = words.map(|word| Version::parse(word.trim_start_matches('v')).ok());
    match line.len() - text.len() {
        1 | 3 => versions.next().flatten(),
        2 => versions.flatten().next(),
        _ => None,
    }
}

/// The changelog with `section` at a place in it, or at its end.
fn put(settings: &Changelog, existing: &str, section: &str, at: Option<usize>) -> String {
    // The new lines end as the others in the file do.
    let own = |text: String| if existing.contains("\r\n") { text.replace('\n', "\r\n") } else { text };
    match at.and_then(|at| existing.split_at_checked(at)) {
        Some((head, older)) => format!("{head}{}{older}", own(format!("{section}\n"))),
        None if existing.trim().is_empty() => format!("{}\n\n{section}", settings.title),
        None => format!("{}{}", existing.trim_end(), own(format!("\n\n{section}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::date;

    #[test]
    fn a_time_falls_on_a_day() {
        for (seconds, day) in [
            (0, "1970-01-01"),
            (951_782_400, "2000-02-29"),
            (1_798_329_600, "2026-12-27"),
            (1_798_761_599, "2026-12-31"),
            (-1, "1969-12-31"),
        ] {
            assert_eq!(date(seconds), day);
        }
    }
}
