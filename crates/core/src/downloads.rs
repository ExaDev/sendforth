//! The list of downloads in the release notes: the install scripts, and a table for each system with its installers and archives.

use crate::build::{BuildError, CHECKSUMS, Offer, Prepared};
use crate::changelog::lines;
use crate::config::Checksums;
use crate::install::InstallScript;
use crate::notes::Link;
use crate::plan::Plan;
use crate::target::{Arch, Os};
use crate::unit::Unit;
use crate::unreleased::Purpose;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Formatter};

/// The heading, by which the list is found again in the notes of a release.
const TITLE: &str = "Downloads";

/// The files of a release that people install from.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Downloads {
    /// The files that are for more than one platform, such as an install script.
    pub shared: Vec<SharedDownload>,
    /// One table for each system.
    pub systems: Vec<SystemDownloads>,
}

/// A file for more than one platform.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SharedDownload {
    /// The file.
    pub file: Link,
    /// What it is for.
    pub about: String,
}

/// The files for one system.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SystemDownloads {
    /// The system's name.
    pub system: String,
    /// What the files in each column are.
    pub columns: Vec<String>,
    /// One row for each processor.
    pub rows: Vec<PlatformDownloads>,
}

/// The files for one processor.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlatformDownloads {
    /// The processor's name, after that of the program where a release has several.
    pub platform: String,
    /// The files in each column, which can be none.
    pub cells: Vec<DownloadCell>,
}

/// The files in one place of the table.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DownloadCell {
    /// The files.
    pub files: Vec<Link>,
}

/// What people call a processor.
const fn processor(os: Os, arch: Arch) -> &'static str {
    match (os, arch) {
        (Os::Macos, Arch::Arm64) => "Apple silicon",
        (Os::Macos, Arch::X64) => "Intel",
        (_, Arch::Arm64) => "Arm64",
        (_, Arch::X64) => "x86-64",
        (_, Arch::Universal) => "Any Mac",
    }
}

/// The downloads of `unit`, or `None` when the configuration does not ask for them or nobody can fetch them.
///
/// # Errors
///
/// Fails when the name of a file cannot be written.
pub fn downloads(plan: &Plan, unit: &Unit<'_>) -> Result<Option<Downloads>, BuildError> {
    // A release that is only proposed has no files, and neither has a snapshot.
    let is_released = plan.has_release_pages() && !plan.proposed && plan.purpose != Purpose::Snapshot;
    let Some(links) = plan.links().filter(|_| plan.config.notes.downloads && is_released) else { return Ok(None) };
    let link = |name: &str| Link { text: format!("`{name}`"), url: Some(links.download(unit.tag, name)) };

    let mut jobs = Vec::new();
    for job in plan.jobs.iter().filter(|job| job.commit.is_none()) {
        let job = Prepared::new(plan, &job.build, &job.target)?;
        let mut offers = job.offers();
        // It is packed for SDKMAN alone.
        offers.retain(|(offer, _)| *offer != Offer::Sdkman);
        if job.release.tag == unit.tag && !offers.is_empty() {
            jobs.push((job, offers));
        }
    }
    let builds: BTreeSet<&str> = jobs.iter().map(|(job, _)| job.name).collect();
    let mut systems = Vec::new();
    for os in [Os::Linux, Os::Macos, Os::Windows] {
        let own: Vec<_> = jobs.iter().filter(|(job, _)| job.target.os == os).collect();
        let columns: BTreeSet<Offer> = own.iter().flat_map(|(_, offers)| offers.iter().map(|(offer, _)| *offer)).collect();
        let named = |job: &Prepared<'_>| {
            let processor = processor(os, job.target.arch);
            if builds.len() > 1 { format!("{}, {processor}", job.name) } else { processor.to_owned() }
        };
        let mut uses: BTreeMap<String, usize> = BTreeMap::new();
        own.iter().for_each(|(job, _)| *uses.entry(named(job)).or_default() += 1);
        let row = |(job, offers): &&(Prepared<'_>, Vec<(Offer, String)>)| {
            let name = named(job);
            // Two programs for one processor differ in the C library that they need.
            let platform = if uses.get(&name).is_some_and(|uses| *uses > 1) { format!("{name} (`{}`)", job.target.triple) } else { name };
            let files = |column: &Offer| offers.iter().filter(|(offer, _)| offer == column).map(|(_, name)| link(name)).collect();
            PlatformDownloads { platform, cells: columns.iter().map(|column| DownloadCell { files: files(column) }).collect() }
        };
        if !own.is_empty() {
            let rows = own.iter().map(row).collect();
            systems.push(SystemDownloads {
                system: os.title().to_owned(),
                columns: columns.iter().map(|column| column.title().to_owned()).collect(),
                rows,
            });
        }
    }
    if systems.is_empty() {
        return Ok(None);
    }
    let mut shared = Vec::new();
    for script in InstallScript::all(plan)?.into_iter().filter(|script| script.tag == unit.tag) {
        let systems = script.systems().iter().map(|os| os.title()).collect::<Vec<_>>().join(" and ");
        let what = if builds.len() > 1 { format!("installs {} on {systems}", script.build) } else { format!("installs on {systems}") };
        shared.push(SharedDownload { file: link(&script.file), about: what });
    }
    if matches!(plan.config.release.checksums, Checksums::One | Checksums::Both) {
        shared.push(SharedDownload { file: link(CHECKSUMS), about: "has the checksum of each file".to_owned() });
    }
    Ok(Some(Downloads { shared, systems }))
}

impl Downloads {
    /// Writes the list as Markdown whose heading has this level.
    pub(crate) fn write(&self, formatter: &mut Formatter<'_>, level: usize) -> fmt::Result {
        let heading = "#".repeat(level);
        writeln!(formatter, "{heading} {TITLE}")?;
        if !self.shared.is_empty() {
            writeln!(formatter)?;
        }
        for SharedDownload { file, about } in &self.shared {
            writeln!(formatter, "- {file} {about}")?;
        }
        for SystemDownloads { system, columns, rows } in &self.systems {
            writeln!(formatter, "\n{heading}# {system}\n")?;
            writeln!(formatter, "| | {} |", columns.join(" | "))?;
            writeln!(formatter, "|{}", "---|".repeat(columns.len() + 1))?;
            for PlatformDownloads { platform, cells } in rows {
                let cell = |cell: &DownloadCell| cell.files.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
                writeln!(formatter, "| {platform} | {} |", cells.iter().map(cell).collect::<Vec<_>>().join(" | "))?;
            }
        }
        Ok(())
    }
}

/// The notes of a release without their list of downloads, and the list, when they have one.
#[must_use]
pub fn apart(notes: &str) -> (String, Option<&str>) {
    // The number of signs that start a heading, and none for any other line.
    let level = |line: &str| {
        let signs = line.len() - line.trim_start_matches('#').len();
        if line.get(signs..).is_some_and(|rest| rest.starts_with(' ')) { signs } else { 0 }
    };
    let mut headings = lines(notes).filter(|(_, line)| level(line) > 0);
    let Some((start, own)) = headings.find(|(_, line)| line.trim_start_matches('#').trim() == TITLE) else {
        return (notes.to_owned(), None);
    };
    let end = headings.find(|(_, line)| level(line) <= level(own)).map_or(notes.len(), |(at, _)| at);
    let (before, rest) = notes.split_at(start);
    let (list, after) = rest.split_at(end - start);
    let rest = if after.is_empty() { before.trim_end().to_owned() } else { format!("{before}{after}") };
    (rest, Some(list))
}
