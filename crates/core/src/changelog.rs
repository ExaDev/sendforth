//! The changelog file, to which each release adds a section.

use crate::config::Changelog;
use crate::notes;
use crate::plan::Plan;
use crate::template::{self, TemplateError};
use crate::unit::Unit;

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
    let version = unit.version.to_string();
    if existing.lines().any(|line| is_heading(line, &version)) {
        return Ok(existing.to_owned());
    }
    let mut document = notes::document_with(plan, unit, settings.sections.as_deref().unwrap_or(&plan.config.notes.sections));
    let title = match document.compare.take() {
        Some(compare) => format!("## [{version}]({compare}) ({})", date(plan.time)),
        None => format!("## {version} ({})", date(plan.time)),
    };
    document.preamble = None;
    let body = document.markdown(3);
    let default = if body.is_empty() { format!("{title}\n") } else { format!("{title}\n\n{body}") };
    let section = template::section(settings, plan, unit)?.unwrap_or(default);
    let start = existing.split_inclusive('\n').scan(0, |at, line| {
        let start = *at;
        *at += line.len();
        Some((start, line))
    });
    let first = start.into_iter().find(|(_, line)| line.starts_with("## ")).map(|(at, _)| at);
    // The new lines end as the others in the file do.
    let own = |text: String| if existing.contains("\r\n") { text.replace('\n', "\r\n") } else { text };
    Ok(match first.and_then(|at| existing.split_at_checked(at)) {
        Some((head, older)) => format!("{head}{}{older}", own(format!("{section}\n"))),
        None if existing.trim().is_empty() => format!("{}\n\n{section}", settings.title),
        None => format!("{}{}", existing.trim_end(), own(format!("\n\n{section}"))),
    })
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
