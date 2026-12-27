//! Version bumps and the rules for versions below 1.0.0.

use crate::config::InitialDevelopment;
use schemars::JsonSchema;
use semver::{Prerelease, Version};
use serde::{Deserialize, Serialize};

/// How far a release moves the version. Ordered, so the largest of several bumps is their maximum.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Bump {
    /// `1.2.3` to `1.2.4`.
    Patch,
    /// `1.2.3` to `1.3.0`.
    Minor,
    /// `1.2.3` to `2.0.0`.
    Major,
}

/// Applies `bump` to `current` and returns the next stable version.
///
/// Below 1.0.0 the bump is first replaced by the one `initial` gives for it. A prerelease `current` is finished rather than bumped again when it already carries at least this bump: `2.0.0-beta.3` with a major bump gives `2.0.0`.
#[must_use]
pub fn apply(current: &Version, bump: Bump, initial: &InitialDevelopment) -> Version {
    let bump = if current.major == 0 { initial.effective(bump) } else { bump };
    let release = Version::new(current.major, current.minor, current.patch);
    if !current.pre.is_empty() {
        let carried = match (release.minor, release.patch) {
            (0, 0) => Bump::Major,
            (_, 0) => Bump::Minor,
            _ => Bump::Patch,
        };
        if carried >= bump {
            return release;
        }
    }
    match bump {
        Bump::Major => Version::new(release.major + 1, 0, 0),
        Bump::Minor => Version::new(release.major, release.minor + 1, 0),
        Bump::Patch => Version::new(release.major, release.minor, release.patch + 1),
    }
}

/// The version as Python writes it: `1.0.0-beta.2` is `1.0.0b2`.
#[must_use]
pub fn python(version: &Version) -> String {
    let release = format!("{}.{}.{}", version.major, version.minor, version.patch);
    if version.pre.is_empty() {
        return release;
    }
    let (channel, number) = version.pre.as_str().split_once('.').unwrap_or((version.pre.as_str(), "0"));
    match channel {
        "alpha" | "a" => format!("{release}a{number}"),
        "beta" | "b" => format!("{release}b{number}"),
        "rc" | "next" => format!("{release}rc{number}"),
        // Python has three channels, and a development release is what sorts before all of them.
        _ => format!("{release}.dev{number}"),
    }
}

/// The next prerelease of `target` on `channel`, numbered after the highest one in `existing`.
///
/// # Errors
///
/// Returns the semver error when `channel` is not a valid prerelease identifier.
pub fn prerelease<'a>(target: &Version, channel: &str, existing: impl IntoIterator<Item = &'a Version>) -> Result<Version, semver::Error> {
    let next = existing
        .into_iter()
        .filter(|version| (version.major, version.minor, version.patch) == (target.major, target.minor, target.patch))
        .filter_map(|version| version.pre.as_str().strip_prefix(channel)?.strip_prefix('.')?.parse::<u64>().ok())
        .max()
        .map_or(1, |number| number + 1);
    let mut version = Version::new(target.major, target.minor, target.patch);
    version.pre = Prerelease::new(&format!("{channel}.{next}"))?;
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn next(current: &str, bump: Bump, initial: &InitialDevelopment) -> String {
        apply(&Version::parse(current).unwrap(), bump, initial).to_string()
    }

    #[test]
    fn bumps_a_stable_version() {
        let initial = InitialDevelopment::default();
        assert_eq!(next("1.2.3", Bump::Patch, &initial), "1.2.4");
        assert_eq!(next("1.2.3", Bump::Minor, &initial), "1.3.0");
        assert_eq!(next("1.2.3", Bump::Major, &initial), "2.0.0");
    }

    #[test]
    fn below_one_the_bump_for_each_level_is_configurable() {
        let cargo = InitialDevelopment::default();
        assert_eq!(next("0.4.2", Bump::Major, &cargo), "0.5.0");
        assert_eq!(next("0.4.2", Bump::Minor, &cargo), "0.5.0");
        let feature_is_patch = InitialDevelopment { minor: Bump::Patch, ..cargo };
        assert_eq!(next("0.4.2", Bump::Minor, &feature_is_patch), "0.4.3");
        let leaves_zero = InitialDevelopment { major: Bump::Major, ..cargo };
        assert_eq!(next("0.4.2", Bump::Major, &leaves_zero), "1.0.0");
    }

    #[test]
    fn a_prerelease_finishes_at_the_version_it_leads_to() {
        let initial = InitialDevelopment::default();
        assert_eq!(next("2.0.0-beta.3", Bump::Major, &initial), "2.0.0");
        assert_eq!(next("1.3.0-beta.1", Bump::Major, &initial), "2.0.0");
        assert_eq!(next("1.3.0-beta.1", Bump::Patch, &initial), "1.3.0");
    }

    #[test]
    fn prereleases_are_numbered_per_target_and_channel() {
        let target = Version::new(2, 0, 0);
        let existing: Vec<Version> =
            ["2.0.0-beta.1", "2.0.0-beta.10", "2.0.0-alpha.12", "1.9.0-beta.30"].iter().map(|v| Version::parse(v).unwrap()).collect();
        assert_eq!(prerelease(&target, "beta", &existing).unwrap().to_string(), "2.0.0-beta.11");
        assert_eq!(prerelease(&target, "next", &existing).unwrap().to_string(), "2.0.0-next.1");
        assert!(prerelease(&target, "no spaces", &existing).is_err());
    }
}
