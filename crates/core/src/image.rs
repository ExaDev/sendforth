//! What the container images of a plan are called and hold.

use crate::build::{BuildError, Prepared, package_of};
use crate::changelog::timestamp;
use crate::channel::TrackKind;
use crate::config::{Build, BuildKind, Image, Makes};
use crate::pattern::{Pattern, UnknownPlaceholder};
use crate::plan::{Plan, Release};
use crate::target::{Os, Target};
use crate::unreleased::Purpose;
use std::collections::{BTreeMap, BTreeSet};

/// Why an image cannot be made.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    /// The configuration has no such build.
    #[error("images.{image} takes the binaries of `{build}`, which is not under `build`; set its `build` to one that is")]
    NoBuild {
        /// The image.
        image: String,
        /// The build it asks for.
        build: String,
    },
    /// The build is not one that can go into an image.
    #[error("images.{image}: {problem}")]
    Build {
        /// The image.
        image: String,
        /// What is wrong, and what to do about it.
        problem: String,
    },
    /// A name holds an unknown placeholder.
    #[error("images.{image}: {source}")]
    Name {
        /// The image.
        image: String,
        /// The reason.
        source: UnknownPlaceholder,
    },
    /// The build cannot be planned.
    #[error(transparent)]
    Planned(#[from] BuildError),
}

/// A tag of an image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageTag {
    /// The tag.
    pub name: String,
    /// Whether it belongs to this version for ever. Any other moves to the newest release.
    pub fixed: bool,
}

/// One image with everything that decides what it is.
#[derive(Clone, Debug)]
pub struct PreparedImage<'a> {
    /// Its name in the configuration.
    pub name: &'a str,
    /// Its settings.
    pub image: &'a Image,
    /// The release it belongs to.
    pub release: &'a Release,
    /// The jobs whose binaries it holds, one for each platform.
    pub jobs: Vec<Prepared<'a>>,
    values: Vec<(&'static str, String)>,
    plan: &'a Plan,
}

/// The targets of a build that an image uses, one for each architecture.
///
/// # Errors
///
/// Fails when none fits, two are for one architecture, or a binary could not run in the image.
pub fn targets(name: &str, image: &Image, build: &Build) -> Result<Vec<Target>, ImageError> {
    let problem = |problem: String| ImageError::Build { image: name.to_owned(), problem };
    if build.makes() != Makes::Programs {
        return Err(problem("an image holds the binaries that a build compiles, and one of this kind makes none".to_owned()));
    }
    let known: Vec<&str> = build.targets.iter().map(crate::config::BuildTarget::triple).collect();
    if let Some(other) = image.targets.iter().find(|target| !known.contains(&target.as_str())) {
        return Err(problem(format!("`{other}` is not a target of its build")));
    }
    let wanted = known.into_iter().filter(|triple| image.targets.is_empty() || image.targets.iter().any(|target| target == triple));
    let parsed: Vec<Target> = wanted.filter_map(|triple| Target::parse(triple).ok()).filter(|target| target.os == Os::Linux).collect();
    if parsed.is_empty() {
        return Err(problem("its build has no Linux target".to_owned()));
    }
    let mut seen = BTreeSet::new();
    if let Some(twice) = parsed.iter().find(|target| !seen.insert(target.arch)) {
        return Err(problem(format!(
            "its build has several Linux targets for {}; name the ones to use under `targets`",
            twice.arch_name()
        )));
    }
    let dynamic = parsed.iter().find(|target| build.kind != BuildKind::Go && !target.triple.ends_with("-musl"));
    if let Some(dynamic) = dynamic.filter(|_| image.base.is_none() && image.dockerfile.is_none()) {
        return Err(problem(format!("a binary for {} needs a C library; set `base` to an image that has one", dynamic.triple)));
    }
    Ok(parsed)
}

impl<'a> PreparedImage<'a> {
    /// The images whose packages release in `plan`.
    ///
    /// # Errors
    ///
    /// Fails when one cannot be made.
    pub fn all(plan: &'a Plan) -> Result<Vec<Self>, ImageError> {
        let ids: Vec<(&str, &str)> = plan.packages().collect();
        let mut images = Vec::new();
        for (name, image) in &plan.config.images {
            let build_name = image.build.as_deref().unwrap_or(name);
            let build = plan.config.build.get(build_name);
            let build = build.ok_or_else(|| ImageError::NoBuild { image: name.clone(), build: build_name.to_owned() })?;
            let targets = targets(name, image, build)?;
            let package = package_of(build_name, build, &ids)?;
            let Some(release) = plan.releases.iter().find(|release| release.package.id == package) else { continue };
            let jobs = targets.iter().map(|target| Prepared::new(plan, build_name, &target.triple)).collect::<Result<_, _>>()?;
            let version = &release.version;
            let repository = plan.url.as_deref().map(|url| url.split('/').skip(3).collect::<Vec<_>>().join("/").to_lowercase());
            let values = vec![
                ("name", name.clone()),
                ("version", version.to_string()),
                ("major", version.major.to_string()),
                ("minor", version.minor.to_string()),
                ("patch", version.patch.to_string()),
                ("tag", release.tag.clone()),
                ("commit", plan.head.clone()),
                ("repository", repository.unwrap_or_else(|| plan.repository.to_lowercase())),
            ];
            images.push(Self { name, image, release, jobs, values, plan });
        }
        Ok(images)
    }

    /// Fills the placeholders of a pattern.
    ///
    /// # Errors
    ///
    /// Fails when it holds an unknown one.
    pub fn render(&self, pattern: &Pattern) -> Result<String, ImageError> {
        let values: Vec<(&str, &str)> = self.values.iter().map(|(name, value)| (*name, value.as_str())).collect();
        pattern.render(&values).map_err(|source| ImageError::Name { image: self.name.to_owned(), source })
    }

    /// Fills the placeholders of each value.
    ///
    /// # Errors
    ///
    /// Fails when one holds an unknown placeholder.
    pub fn render_all(&self, patterns: &BTreeMap<String, Pattern>) -> Result<BTreeMap<String, String>, ImageError> {
        patterns.iter().map(|(name, pattern)| Ok((name.clone(), self.render(pattern)?))).collect()
    }

    /// The repositories it goes to.
    ///
    /// # Errors
    ///
    /// Fails when a name holds an unknown placeholder.
    pub fn names(&self) -> Result<Vec<String>, ImageError> {
        self.image.names.iter().map(|name| self.render(name)).collect()
    }

    /// Whether a tag that is not for one version moves to this one. A prerelease and a version for another channel move none, and one of an older line moves only the tags that name a line.
    fn moves(&self, pattern: &Pattern) -> bool {
        self.release.version.pre.is_empty()
            && self.plan.track.as_ref().is_none_or(|track| match track.kind {
                TrackKind::Maintenance => ["{major}", "{minor}"].iter().any(|word| pattern.as_str().contains(word)),
                _ => track.is_default(),
            })
    }

    /// Its tags, those that never move first, without the moving ones that this version leaves alone. A nightly has the tag that moves to each nightly in place of those.
    ///
    /// # Errors
    ///
    /// Fails when a tag holds an unknown placeholder.
    pub fn tags(&self) -> Result<Vec<ImageTag>, ImageError> {
        // A tag has no `+`, which starts the build metadata of a version, and no `/`, which a nightly's own tag can have.
        let valid = |name: &str| name.replace(['+', '/'], "-");
        let is_nightly = self.plan.purpose == Purpose::Nightly;
        let mut tags: Vec<ImageTag> = Vec::new();
        for pattern in &self.image.tags {
            let has = |word: &str| pattern.as_str().contains(word);
            let fixed = has("{version}") || has("{commit}") || (has("{tag}") && !is_nightly);
            let name = if is_nightly && !fixed {
                valid(&self.release.tag)
            } else if fixed || self.moves(pattern) {
                valid(&self.render(pattern)?)
            } else {
                continue;
            };
            if tags.iter().all(|tag| tag.name != name) {
                tags.push(ImageTag { name, fixed });
            }
        }
        tags.sort_by_key(|tag| !tag.fixed);
        Ok(tags)
    }

    /// Its labels, which are also the annotations of its index.
    ///
    /// # Errors
    ///
    /// Fails when a label holds an unknown placeholder.
    pub fn labels(&self) -> Result<BTreeMap<String, String>, ImageError> {
        let package = &self.release.package;
        let known = [
            ("title", Some(self.name.to_owned())),
            ("description", package.description.clone()),
            ("licenses", package.license.clone()),
            ("version", Some(self.release.version.to_string())),
            ("revision", Some(self.plan.head.clone())),
            ("source", self.plan.url.clone()),
            ("created", Some(timestamp(self.plan.time))),
        ];
        let mut labels: BTreeMap<String, String> =
            known.into_iter().filter_map(|(name, value)| Some((format!("org.opencontainers.image.{name}"), value?))).collect();
        let own = self.render_all(&self.image.labels)?;
        // A later run knows its own image by these two.
        labels.extend(own.into_iter().filter(|(name, _)| !name.ends_with("image.version") && !name.ends_with("image.revision")));
        Ok(labels)
    }
}
