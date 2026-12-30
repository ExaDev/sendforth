//! The packages a repository releases, the dependencies between them in every ecosystem, and the groups that share versions.

use crate::commit::Change;
use crate::config::{Config, Ecosystem, Group, PackageSettings, Publish, Relation, UserFacing};
use crate::filter::{self, Filter, GlobError};
use crate::manifest::{self, Files, Inherited, Manifest, ManifestError, Reference};
use crate::tag::TagFormat;
use globset::GlobSet;
use schemars::JsonSchema;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod affected;
pub use affected::{Affected, affected};

/// A package that this repository releases.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Package {
    /// What identifies the package in configuration and in a plan: its name, or `<ecosystem>:<name>` when packages of several ecosystems share the name.
    pub id: String,
    /// Its name in the configuration, or else in its manifest.
    pub name: String,
    /// Its name in its manifest, which its registry knows it by.
    pub published_name: String,
    /// The kind of package.
    pub ecosystem: Ecosystem,
    /// Its directory from the repository's root; empty for the root.
    pub directory: String,
    /// Its manifest, for a kind of package that has one.
    pub manifest: Option<String>,
    /// The version its manifest declares.
    pub version: Option<Version>,
    /// The file that declares the version, which other packages may share.
    pub version_file: Option<String>,
    /// One sentence about it, from its manifest.
    pub description: Option<String>,
    /// Its licence, as an SPDX expression, from its manifest.
    pub license: Option<String>,
    /// Whether its manifest keeps it off its registry. It is versioned and tagged all the same.
    pub private: bool,
    /// Whether it goes to a registry.
    pub published: bool,
    /// What `{name}` stands for in its tags.
    pub tag_name: String,
    /// The format of its tags.
    pub tag: TagFormat,
    /// The group it belongs to.
    pub group: Option<String>,
    /// The packages of this repository that it is built from or needs, by id.
    pub dependencies: BTreeMap<String, Relation>,
    /// Other packages whose release-note entries are folded into this package's notes without adding a dependency bump.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changelog_include: Vec<String>,
}

/// Why the packages of a repository cannot be determined.
#[derive(Debug, thiserror::Error)]
pub enum PackagesError {
    /// A manifest does not parse.
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    /// A configured glob is not valid.
    #[error(transparent)]
    Glob(#[from] GlobError),
    /// The configuration names a package that does not exist.
    #[error("{context} names `{name}`, which is not a package of this repository; the packages are {known}")]
    Unknown {
        /// The setting that holds the name.
        context: String,
        /// The name.
        name: String,
        /// The ids that exist.
        known: String,
    },
    /// The configuration names a package by a name that several ecosystems use.
    #[error("{context} names `{name}`, which could be {candidates}; write one of those")]
    Ambiguous {
        /// The setting that holds the name.
        context: String,
        /// The name.
        name: String,
        /// The ids it could mean.
        candidates: String,
    },
    /// A package has neither a manifest nor a path.
    #[error("packages.{0} has no manifest in the repository, so it needs a `path`")]
    NoPath(String),
    /// Everything in the repository is private, and it holds several versions.
    #[error("nothing in this repository is public, and its crates declare versions in {}; name the one to release under `packages`", .0.join(", "))]
    SeveralVersions(Vec<String>),
    /// A package is in two groups.
    #[error("`{package}` is in the groups `{first}` and `{second}`; a package belongs to one group at most")]
    TwoGroups {
        /// The package.
        package: String,
        /// One group.
        first: String,
        /// The other.
        second: String,
    },
    /// Packages depend on one another in a circle, so none can be released first.
    #[error("these packages depend on each other in a circle: {}; set `relation = \"none\"` for one of the dependencies", .0.join(" -> "))]
    Cycle(Vec<String>),
    /// Two packages would write the same tags.
    #[error("`{first}` and `{second}` would both be tagged `{tag}`; give one of them its own `tag`")]
    SameTag {
        /// One package.
        first: String,
        /// The other.
        second: String,
        /// The tag at version 1.0.0.
        tag: String,
    },
}

/// Which files belong to one package, and which of them reach its users.
#[derive(Debug)]
struct Sources {
    directories: BTreeSet<String>,
    globs: GlobSet,
    inherited: BTreeSet<Inherited>,
    releases: Filter,
    notes: Filter,
}

/// Every package that a repository releases, dependencies first.
#[derive(Debug)]
pub struct Packages {
    /// The packages, each after everything it depends on.
    pub ordered: Vec<Package>,
    /// The groups by name, with their members' ids in place of globs. Includes one for each set of packages that declare their version in one file, such as crates that inherit their workspace's.
    pub groups: BTreeMap<String, Group>,
    sources: BTreeMap<String, Sources>,
    /// Every directory that holds a manifest, so that a file belongs to the nearest one.
    directories: BTreeSet<String>,
}

/// What a commit means to one package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Touch {
    /// The commit changed a file of the package.
    pub touches: bool,
    /// It changed something that calls for a release.
    pub releases: bool,
    /// It changed something that belongs in the notes.
    pub noted: bool,
}

impl Packages {
    /// Finds the packages of the repository called `repository`.
    ///
    /// # Errors
    ///
    /// Fails when a manifest does not parse, the configuration names something that does not exist, packages depend on each other in a circle, or two packages would share a tag.
    pub fn find(config: &Config, repository: &str, files: &Files) -> Result<Self, PackagesError> {
        let manifests = manifest::read(files, repository, &config.ignore, &|ecosystem| config.looks_for(ecosystem))?;
        let selection = Selection::new(config, repository, manifests, Scope::Released)?;
        let mut packages = selection.packages(&config.publish);
        // A package that a build makes may have no manifest, and then nothing can be read from it or written to it.
        let built: BTreeSet<&String> =
            selection.released.values().filter(|(.., settings)| settings.build.is_some()).map(|(id, ..)| id).collect();
        for package in packages.iter_mut().filter(|package| built.contains(&package.id)) {
            package.manifest = package.manifest.take().filter(|file| files.contains_key(file));
            package.version_file = package.version_file.take().filter(|file| files.contains_key(file));
        }
        let names = Names::new(&packages);
        for (id, dependencies) in selection.dependencies(config, &names)? {
            if let Some(package) = packages.iter_mut().find(|package| package.id == id) {
                package.dependencies = dependencies;
            }
        }
        let includes: Vec<(String, Vec<String>)> = selection
            .released
            .values()
            .filter(|(.., settings)| !settings.changelog_include.is_empty())
            .map(|(id, _, settings)| {
                let context = format!("packages.{id}.changelog_include");
                let targets =
                    names.members(&context, &settings.changelog_include)?.into_iter().filter(|target| target != id).collect();
                Ok((id.clone(), targets))
            })
            .collect::<Result<_, PackagesError>>()?;
        for (id, targets) in includes {
            if let Some(package) = packages.iter_mut().find(|package| package.id == id) {
                package.changelog_include = targets;
            }
        }
        let groups = groups(config, repository, &selection, &names)?;
        for (name, group) in &groups {
            let leader = if let Group::Follows { leader, .. } = group { Some(leader) } else { None };
            for package in packages.iter_mut().filter(|package| group.members().contains(&package.id) || leader == Some(&package.id)) {
                if let Some(first) = package.group.replace(name.clone()) {
                    return Err(PackagesError::TwoGroups { package: package.id.clone(), first, second: name.clone() });
                }
            }
        }
        let one_unit = set_tags(config, &mut packages, &groups)?;
        let sources = packages
            .iter()
            .map(|package| Ok((package.id.clone(), selection.sources(config, package, one_unit)?)))
            .collect::<Result<_, GlobError>>()?;
        Ok(Self { ordered: order(packages)?, groups, sources, directories: selection.directories() })
    }

    /// The package with this id.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Package> {
        self.ordered.iter().find(|package| package.id == id)
    }

    /// The ids of the packages that a change file means by `name`, or `None` when there is none.
    #[must_use]
    pub fn named(&self, name: &str) -> Option<Vec<String>> {
        let own = |package: &&Package| package.id == name || package.name == name || package.published_name == name;
        let mut found: Vec<String> = self.ordered.iter().filter(own).map(|package| package.id.clone()).collect();
        if found.is_empty() {
            found = match (self.groups.get(name), self.ordered.as_slice()) {
                (Some(Group::Follows { leader, members }), _) => std::iter::once(leader).chain(members).cloned().collect(),
                (Some(group), _) => group.members().to_vec(),
                // What knope calls the only package of a repository.
                (None, [only]) if name == "default" => vec![only.id.clone()],
                _ => return None,
            };
        }
        Some(found)
    }

    /// What `changes` mean to the package `id`.
    #[must_use]
    pub fn touch(&self, id: &str, changes: &[Change]) -> Touch {
        let mut touch = Touch { touches: false, releases: false, noted: false };
        let Some(sources) = self.sources.get(id) else { return touch };
        for change in changes {
            if self.nearest(&change.path).is_some_and(|directory| sources.directories.contains(directory))
                || sources.globs.is_match(&change.path)
            {
                touch.touches = true;
                touch.releases |= sources.releases.accepts(change);
                touch.noted |= sources.notes.accepts(change);
            } else if sources.inherits(change) {
                touch = Touch { touches: true, releases: true, noted: true };
            }
        }
        touch
    }

    /// The closest directory above `path` that holds a manifest.
    fn nearest(&self, path: &str) -> Option<&str> {
        let mut at = manifest::parent(path);
        loop {
            if let Some(directory) = self.directories.get(at) {
                return Some(directory);
            }
            if at.is_empty() {
                return None;
            }
            at = manifest::parent(at);
        }
    }
}

impl Sources {
    /// Whether `change` alters a value that the package's manifest takes from outside its directory.
    fn inherits(&self, change: &Change) -> bool {
        let pointers: Vec<&str> =
            self.inherited.iter().filter(|value| value.file == change.path).map(|value| value.pointer.as_str()).collect();
        if pointers.is_empty() {
            return false;
        }
        let read = |text: &Option<String>| text.as_deref().and_then(|text| manifest::parse(&change.path, text).ok());
        match (read(&change.before), read(&change.after)) {
            (Some(before), Some(after)) => pointers.iter().any(|pointer| before.pointer(pointer) != after.pointer(pointer)),
            _ => true,
        }
    }
}

/// Which manifests a selection is about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// Those that are released.
    Released,
    /// Those that are never released too.
    Every,
}

/// The manifests found, and which of them are released.
struct Selection {
    manifests: Vec<Manifest>,
    /// The id, configured name and settings of each released manifest, by its position.
    released: BTreeMap<usize, (String, String, PackageSettings)>,
    /// Whether one package stands for the whole repository, so that every file is its own.
    whole: bool,
    scope: Scope,
}

impl Selection {
    fn new(config: &Config, repository: &str, mut manifests: Vec<Manifest>, scope: Scope) -> Result<Self, PackagesError> {
        let discover = config.discover.unwrap_or(config.packages.is_empty());
        let mut settings: BTreeMap<usize, (String, PackageSettings)> = BTreeMap::new();
        for (key, entry) in &config.packages {
            let (ecosystem, name) = split_id(key);
            let ecosystem = ecosystem.or(entry.ecosystem);
            let path = entry.path.as_deref().map(|path| manifest::join("", path).unwrap_or_default());
            let found: Vec<usize> = manifests
                .iter()
                .enumerate()
                .filter(|(_, manifest)| ecosystem.is_none_or(|wanted| wanted == manifest.ecosystem))
                .filter(|(_, manifest)| path.as_ref().map_or(manifest.name == name, |path| *path == manifest.directory))
                .map(|(index, _)| index)
                .collect();
            let index = match (found.as_slice(), path) {
                ([index], _) => *index,
                ([], None) => return Err(PackagesError::NoPath(key.clone())),
                ([], Some(directory)) => {
                    manifests.push(whole(ecosystem.unwrap_or(Ecosystem::Generic), name, &directory));
                    manifests.len() - 1
                }
                (several, _) => {
                    let named = several.iter().copied().find(|index| manifests.get(*index).is_some_and(|manifest| manifest.name == name));
                    match named.or_else(|| several.first().copied()).filter(|_| named.is_some()) {
                        Some(index) => index,
                        None => {
                            let candidates = several
                                .iter()
                                .filter_map(|index| manifests.get(*index))
                                .map(|manifest| format!("{}:{}", manifest.ecosystem.as_str(), manifest.name));
                            return Err(PackagesError::Ambiguous {
                                context: "packages".to_owned(),
                                name: key.clone(),
                                candidates: candidates.collect::<Vec<_>>().join(" or "),
                            });
                        }
                    }
                }
            };
            settings.insert(index, (name.to_owned(), entry.clone()));
        }

        let is_released = |index: usize, manifest: &Manifest| match settings.get(&index).map(|(_, settings)| settings.release) {
            configured if scope == Scope::Every => discover || configured.is_some(),
            Some(Some(release)) => release,
            Some(None) => !discover || !manifest.private,
            None => discover && !manifest.private,
        };
        let mut chosen: Vec<usize> =
            manifests.iter().enumerate().filter(|(index, manifest)| is_released(*index, manifest)).map(|(index, _)| index).collect();
        let whole_repository = chosen.is_empty() && discover;
        if whole_repository {
            let order = |ecosystem| match ecosystem {
                Ecosystem::Cargo => 0,
                Ecosystem::Python => 1,
                Ecosystem::Go => 2,
                Ecosystem::Npm => 3,
                _ => 4,
            };
            let root = manifests
                .iter()
                .enumerate()
                .filter(|(_, manifest)| manifest.directory.is_empty())
                .min_by_key(|(_, manifest)| order(manifest.ecosystem));
            let index = match root {
                Some((index, manifest)) if manifest.version.is_some() => index,
                root => match private_crates(repository, &manifests)? {
                    None if root.is_some() => root.map(|(index, _)| index).unwrap_or_default(),
                    crates => {
                        manifests.push(crates.unwrap_or_else(|| whole(Ecosystem::Generic, repository, "")));
                        manifests.len() - 1
                    }
                },
            };
            chosen = vec![index];
        }

        let named: Vec<(usize, String, PackageSettings, Ecosystem)> = chosen
            .into_iter()
            .filter_map(|index| {
                let manifest = manifests.get(index)?;
                let (name, settings) = settings.remove(&index).unwrap_or_else(|| (manifest.name.clone(), PackageSettings::default()));
                Some((index, name, settings, manifest.ecosystem))
            })
            .collect();
        let shared = |name: &str| named.iter().filter(|(_, other, ..)| other == name).count() > 1;
        let released = named
            .iter()
            .map(|(index, name, settings, ecosystem)| {
                let id = if shared(name) { format!("{}:{name}", ecosystem.as_str()) } else { name.clone() };
                (*index, (id, name.clone(), settings.clone()))
            })
            .collect();
        Ok(Self { manifests, released, whole: whole_repository, scope })
    }

    fn packages(&self, publish: &Publish) -> Vec<Package> {
        let released = self.released.iter().filter_map(|(index, entry)| Some((self.manifests.get(*index)?, entry)));
        released
            .map(|(manifest, (id, name, settings))| Package {
                id: id.clone(),
                name: name.clone(),
                published_name: manifest.published_name().to_owned(),
                ecosystem: manifest.ecosystem,
                directory: manifest.directory.clone(),
                manifest: manifest.file(),
                version: manifest.version.clone(),
                version_file: manifest.version_file(),
                description: manifest.description.clone(),
                license: manifest.license.clone(),
                private: manifest.private,
                published: publish.takes(manifest.ecosystem) && settings.publish.unwrap_or(!manifest.private),
                tag_name: if id == name { name.clone() } else { format!("{}/{name}", manifest.ecosystem.as_str()) },
                tag: default_tag(manifest.ecosystem, &manifest.directory, true),
                group: None,
                dependencies: BTreeMap::new(),
                changelog_include: Vec::new(),
            })
            .collect()
    }

    fn position(&self, id: &str) -> Option<usize> {
        self.released.iter().find(|(_, (released, ..))| released == id).map(|(index, _)| *index)
    }

    /// The manifest that the one at `from` means by `reference`, and how it refers to it.
    fn resolve(&self, from: usize, reference: &Reference) -> Option<(usize, Relation)> {
        let ecosystem = self.manifests.get(from)?.ecosystem;
        let others = || self.manifests.iter().enumerate().filter(|(index, _)| *index != from);
        let named = |ecosystem: Ecosystem, name: &str| {
            let same = |other: &str| if ecosystem == Ecosystem::Python { manifest::normalise_python(other) == name } else { other == name };
            others().find(|(_, other)| other.ecosystem == ecosystem && same(other.published_name())).map(|(index, _)| index)
        };
        match reference {
            Reference::Path(directory) => {
                let at = || others().filter(|(_, other)| other.directory == *directory);
                at().find(|(_, other)| other.ecosystem == ecosystem).or_else(|| at().next()).map(|(index, _)| (index, Relation::Depends))
            }
            Reference::Crate(directory) => others()
                .find(|(_, other)| other.ecosystem == Ecosystem::Cargo && other.directory == *directory)
                .map(|(index, _)| (index, Relation::Depends)),
            Reference::Name(ecosystem, name) => named(*ecosystem, name).map(|index| (index, Relation::Depends)),
            Reference::Peer(ecosystem, name) => named(*ecosystem, name).map(|index| (index, Relation::Peer)),
            Reference::Bundled(ecosystem, name) => named(*ecosystem, name).map(|index| (index, Relation::Bundles)),
            Reference::Development(ecosystem, name) => named(*ecosystem, name)
                .filter(|index| self.scope == Scope::Every || !self.released.contains_key(index))
                .map(|index| (index, Relation::Depends)),
        }
    }

    /// The manifests that the one at `from` refers to, and how.
    fn referenced(&self, from: usize) -> Vec<(usize, Relation)> {
        let references = self.manifests.get(from).into_iter().flat_map(|manifest| &manifest.references);
        references.filter_map(|reference| self.resolve(from, reference)).collect()
    }

    /// The unreleased manifests whose code ships inside the released one at `from`, itself included, and the released ones it reaches directly or through them.
    fn reach(&self, from: usize) -> (BTreeSet<usize>, BTreeMap<usize, Relation>) {
        let mut inside = BTreeSet::new();
        let mut dependencies: BTreeMap<usize, Relation> = BTreeMap::new();
        let mut pending = vec![from];
        while let Some(index) = pending.pop() {
            if !inside.insert(index) {
                continue;
            }
            for (target, relation) in self.referenced(index).into_iter().filter(|(target, _)| *target != from) {
                if self.released.contains_key(&target) {
                    let strongest = dependencies.entry(target).or_insert(relation);
                    *strongest = relation.max(*strongest);
                } else {
                    pending.push(target);
                }
            }
        }
        (inside, dependencies)
    }

    /// The dependencies of each released package, by id, with the configured corrections applied.
    fn dependencies(&self, config: &Config, names: &Names) -> Result<BTreeMap<String, BTreeMap<String, Relation>>, PackagesError> {
        let id = |index: &usize| self.released.get(index).map(|(id, ..)| id.clone());
        let mut dependencies: BTreeMap<String, BTreeMap<String, Relation>> = self
            .released
            .iter()
            .map(|(index, (package, ..))| {
                let (_, reached) = self.reach(*index);
                (package.clone(), reached.iter().filter_map(|(target, relation)| Some((id(target)?, *relation))).collect())
            })
            .collect();
        for rule in &config.dependencies {
            let package = names.resolve("dependencies.package", &rule.package)?;
            let on = names.resolve("dependencies.on", &rule.on)?;
            let edges = dependencies.entry(package).or_default();
            if rule.relation == Relation::None {
                edges.remove(&on);
            } else {
                edges.insert(on, rule.relation);
            }
        }
        Ok(dependencies)
    }

    /// The directories that divide the repository's files among packages.
    fn directories(&self) -> BTreeSet<String> {
        if self.whole {
            BTreeSet::from([String::new()])
        } else {
            self.manifests.iter().map(|manifest| manifest.directory.clone()).chain([String::new()]).collect()
        }
    }

    /// The released package in `directory`, or else in the closest directory above it.
    fn closest(&self, directory: &str) -> Option<usize> {
        let above = self.released.keys().filter_map(|index| Some((*index, self.manifests.get(*index)?.directory.as_str())));
        let above = above.filter(|(_, other)| {
            other.is_empty() || directory.strip_prefix(other).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        });
        above.max_by_key(|(_, other)| other.len()).map(|(index, _)| index)
    }

    /// Which files belong to `package`. When the repository releases as `one_unit`, files at the root that no released package holds belong to every package: a script or a schema there can change what ships, and a missed release costs more than an extra patch.
    fn sources(&self, config: &Config, package: &Package, one_unit: bool) -> Result<Sources, GlobError> {
        let Some(position) = self.position(&package.id) else { return Sources::nothing() };
        let settings = self.released.get(&position).map(|(.., settings)| settings.clone()).unwrap_or_default();
        let (inside, _) = self.reach(position);
        let inside: Vec<&Manifest> = inside.iter().filter_map(|index| self.manifests.get(*index)).collect();
        let releases = settings.user_facing.as_ref().unwrap_or(&config.user_facing);
        let notes = settings.user_facing.as_ref().or(config.notes.user_facing.as_ref()).unwrap_or(&config.user_facing);
        let root_released =
            self.released.keys().filter_map(|index| self.manifests.get(*index)).any(|manifest| manifest.directory.is_empty());
        let root = (self.whole || (one_unit && !root_released)).then(String::new);
        // Without a manifest a package cannot say what it depends on, so all that is below it and in no other package is its own.
        let below = self.manifests.iter().filter(|manifest| {
            package.ecosystem == Ecosystem::Generic && !self.whole && self.closest(&manifest.directory) == Some(position)
        });
        let directories = inside.iter().copied().filter(|_| !self.whole).chain(below).map(|manifest| manifest.directory.clone());
        Ok(Sources {
            directories: directories.chain(root).collect(),
            globs: filter::globs(settings.sources.iter().map(String::as_str))?,
            inherited: inside.iter().flat_map(|manifest| manifest.inherited.iter().cloned()).collect(),
            releases: Filter::new(releases, package.ecosystem)?,
            notes: Filter::new(notes, package.ecosystem)?,
        })
    }
}

impl Sources {
    fn nothing() -> Result<Self, GlobError> {
        let nothing = || Filter::new(&UserFacing::default(), Ecosystem::Generic);
        Ok(Self {
            directories: BTreeSet::new(),
            globs: filter::globs([])?,
            inherited: BTreeSet::new(),
            releases: nothing()?,
            notes: nothing()?,
        })
    }
}

/// The package that stands for a repository whose crates are all private, with the version that a program built from them holds. `None` when no crate declares one.
fn private_crates(repository: &str, manifests: &[Manifest]) -> Result<Option<Manifest>, PackagesError> {
    let unset = Version::new(0, 0, 0);
    let versions: BTreeMap<String, &Manifest> = manifests
        .iter()
        .filter(|manifest| manifest.ecosystem == Ecosystem::Cargo && manifest.version.as_ref().is_some_and(|version| *version != unset))
        .filter_map(|manifest| Some((manifest.version_file()?, manifest)))
        .collect();
    let mut entries = versions.iter();
    match (entries.next(), entries.next()) {
        (Some((file, manifest)), None) => Ok(Some(Manifest {
            version: manifest.version.clone(),
            version_from: Some(file.clone()),
            description: manifest.description.clone(),
            license: manifest.license.clone(),
            private: true,
            ..whole(Ecosystem::Cargo, repository, "")
        })),
        (Some(_), Some(_)) => Err(PackagesError::SeveralVersions(versions.into_keys().collect())),
        (None, _) => Ok(None),
    }
}

/// A package that has no manifest.
fn whole(ecosystem: Ecosystem, name: &str, directory: &str) -> Manifest {
    Manifest {
        ecosystem,
        name: name.to_owned(),
        directory: directory.to_owned(),
        version: None,
        version_from: None,
        path: None,
        coordinates: None,
        description: None,
        license: None,
        private: false,
        references: BTreeSet::new(),
        development: BTreeSet::new(),
        inherited: BTreeSet::new(),
    }
}

/// Takes `cargo:name` apart. A name with no known ecosystem before a colon is all name.
fn split_id(id: &str) -> (Option<Ecosystem>, &str) {
    let split = id
        .split_once(':')
        .and_then(|(prefix, name)| Some((Ecosystem::ALL.into_iter().find(|ecosystem| ecosystem.as_str() == prefix)?, name)));
    split.map_or((None, id), |(ecosystem, name)| (Some(ecosystem), name))
}

/// The ids the configuration can mean by a name.
struct Names(Vec<(String, String, Ecosystem)>);

impl Names {
    fn new(packages: &[Package]) -> Self {
        Self(packages.iter().map(|package| (package.id.clone(), package.name.clone(), package.ecosystem)).collect())
    }

    fn resolve(&self, context: &str, wanted: &str) -> Result<String, PackagesError> {
        let (ecosystem, name) = split_id(wanted);
        let found: Vec<&String> = self
            .0
            .iter()
            .filter(|(_, known, kind)| known == name && ecosystem.is_none_or(|wanted| wanted == *kind))
            .map(|(id, ..)| id)
            .collect();
        match found.as_slice() {
            [id] => Ok((*id).clone()),
            [] => Err(PackagesError::Unknown {
                context: context.to_owned(),
                name: wanted.to_owned(),
                known: self.0.iter().map(|(id, ..)| id.as_str()).collect::<Vec<_>>().join(", "),
            }),
            several => Err(PackagesError::Ambiguous {
                context: context.to_owned(),
                name: wanted.to_owned(),
                candidates: several.iter().map(|id| id.as_str()).collect::<Vec<_>>().join(" or "),
            }),
        }
    }

    /// The ids of the packages a member entry names: one package, or all that a glob matches.
    fn members(&self, context: &str, entries: &[String]) -> Result<Vec<String>, PackagesError> {
        let mut members = BTreeSet::new();
        for entry in entries {
            if !entry.contains(['*', '?', '[', '{']) {
                members.insert(self.resolve(context, entry)?);
                continue;
            }
            let pattern = filter::globs([entry.as_str()])?;
            let before = members.len();
            members.extend(self.0.iter().filter(|(id, name, _)| pattern.is_match(id) || pattern.is_match(name)).map(|(id, ..)| id.clone()));
            if members.len() == before && members.is_empty() {
                self.resolve(context, entry)?;
            }
        }
        Ok(members.into_iter().collect())
    }
}

/// The configured groups with their members resolved, and a fixed group for each set of packages that declare their version in one file and are in no other group.
fn groups(config: &Config, repository: &str, selection: &Selection, names: &Names) -> Result<BTreeMap<String, Group>, PackagesError> {
    let mut groups = BTreeMap::new();
    for (name, group) in &config.groups {
        let context = format!("groups.{name}");
        let members = names.members(&context, group.members())?;
        let resolved = match group {
            Group::Fixed { tag, .. } => Group::Fixed { members, tag: tag.clone() },
            Group::Linked { .. } => Group::Linked { members },
            Group::Follows { leader, .. } => {
                let leader = names.resolve(&context, leader)?;
                Group::Follows { members: members.into_iter().filter(|member| *member != leader).collect(), leader }
            }
        };
        groups.insert(name.clone(), resolved);
    }
    let grouped: BTreeSet<&String> = groups
        .values()
        .flat_map(|group| group.members().iter().chain(if let Group::Follows { leader, .. } = group { Some(leader) } else { None }))
        .collect();
    let mut inheriting: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (index, (id, _, settings)) in &selection.released {
        let version_file = selection.manifests.get(*index).and_then(Manifest::version_file);
        if let Some(file) = version_file.filter(|_| !grouped.contains(id) && settings.tag.is_none()) {
            inheriting.entry(file).or_default().push(id.clone());
        }
    }
    for (file, members) in inheriting.into_iter().filter(|(_, members)| members.len() > 1) {
        let directory = manifest::parent(&file);
        // A file that one of them owns is that one's manifest, and gives the group its name.
        let owner = selection.released.iter().find(|(index, (id, ..))| {
            members.contains(id) && selection.manifests.get(**index).is_some_and(|manifest| manifest.version_from.is_none())
        });
        let name = match owner {
            Some((_, (_, name, _))) => name.clone(),
            None if directory.is_empty() => repository.to_owned(),
            None => directory.to_owned(),
        };
        let tag = shared_tag(config, &groups, &members, selection);
        groups.entry(name).or_insert(Group::Fixed { members, tag: Some(tag) });
    }
    for (name, members) in twins(selection, &groups) {
        let tag = shared_tag(config, &groups, &members, selection);
        groups.entry(name).or_insert(Group::Fixed { members, tag: Some(tag) });
    }
    Ok(groups)
}

/// The one tag of packages that always have one version.
fn shared_tag(config: &Config, groups: &BTreeMap<String, Group>, members: &[String], selection: &Selection) -> TagFormat {
    let single = groups.is_empty() && members.len() == selection.released.len();
    config.tag.clone().unwrap_or_else(|| tag_format(if single { "v{version}" } else { "{name}-v{version}" }))
}

/// The packages in no group that go to npm and to JSR from one directory under one name, which makes them one package for their users.
fn twins(selection: &Selection, groups: &BTreeMap<String, Group>) -> Vec<(String, Vec<String>)> {
    let is_free = |id: &String, settings: &PackageSettings| {
        let member = |group: &Group| group.members().contains(id) || matches!(group, Group::Follows { leader, .. } if leader == id);
        settings.tag.is_none() && !groups.values().any(member)
    };
    let of = |wanted: Ecosystem| {
        let released = selection.released.iter().filter_map(|(index, entry)| Some((selection.manifests.get(*index)?, entry)));
        released.filter(move |(manifest, (id, _, settings))| manifest.ecosystem == wanted && is_free(id, settings))
    };
    let pair = |(npm, (id, name, _)): (&Manifest, &(String, String, PackageSettings))| {
        let twin = of(Ecosystem::Jsr).find(|(jsr, _)| jsr.directory == npm.directory && jsr.name == npm.name);
        twin.map(|(_, (other, ..))| (name.clone(), vec![id.clone(), other.clone()]))
    };
    of(Ecosystem::Npm).filter_map(pair).collect()
}

/// A format written in this file, which is known to be valid.
fn tag_format(text: &str) -> TagFormat {
    TagFormat::known(text)
}

/// The tag format of a package that nothing configures. `alone` holds when the repository releases nothing else.
fn default_tag(ecosystem: Ecosystem, directory: &str, alone: bool) -> TagFormat {
    match ecosystem {
        Ecosystem::ClaudePlugin => tag_format("{name}--v{version}"),
        Ecosystem::Go if !directory.is_empty() => tag_format(&format!("{directory}/v{{version}}")),
        Ecosystem::Go => tag_format("v{version}"),
        _ if alone => tag_format("v{version}"),
        _ => tag_format("{name}-v{version}"),
    }
}

/// Settles each package's tag format, says whether the repository releases as one unit, and checks that no two packages write the same tag unless their group has one tag.
fn set_tags(config: &Config, packages: &mut [Package], groups: &BTreeMap<String, Group>) -> Result<bool, PackagesError> {
    let group_tag = |package: &Package| match package.group.as_ref().and_then(|group| Some((group, groups.get(group)?))) {
        Some((group, Group::Fixed { tag: Some(tag), .. })) => Some((group.clone(), tag.clone())),
        _ => None,
    };
    let units: BTreeSet<String> = packages
        .iter()
        .map(|package| group_tag(package).map_or_else(|| format!("package {}", package.id), |(group, _)| format!("group {group}")))
        .collect();
    let mut taken: BTreeMap<String, (String, Option<String>)> = BTreeMap::new();
    for package in packages {
        let shared = group_tag(package);
        let own = config
            .packages
            .iter()
            .find(|(key, _)| **key == package.id || **key == package.name)
            .and_then(|(_, settings)| settings.tag.clone());
        let unit = shared.as_ref().map(|(group, _)| group.clone());
        package.tag = match (own, shared) {
            (Some(tag), _) => tag,
            (None, Some((group, tag))) => {
                package.tag_name = group;
                tag
            }
            (None, None) => config.tag.clone().unwrap_or_else(|| default_tag(package.ecosystem, &package.directory, units.len() == 1)),
        };
        let example = package.tag.render(&package.tag_name, &Version::new(1, 0, 0));
        if let Some((first, other)) = taken.get(&example)
            && (unit.is_none() || *other != unit)
        {
            return Err(PackagesError::SameTag { first: first.clone(), second: package.id.clone(), tag: example });
        }
        taken.insert(example, (package.id.clone(), unit));
    }
    Ok(units.len() == 1)
}

/// Puts every package after its dependencies, and otherwise in the order of their ids.
fn order(packages: Vec<Package>) -> Result<Vec<Package>, PackagesError> {
    let mut waiting: BTreeMap<String, Package> = packages.into_iter().map(|package| (package.id.clone(), package)).collect();
    let mut ordered = Vec::with_capacity(waiting.len());
    while !waiting.is_empty() {
        let ready = waiting
            .values()
            .find(|package| package.dependencies.keys().all(|dependency| !waiting.contains_key(dependency)))
            .map(|package| package.id.clone());
        match ready.and_then(|id| waiting.remove(&id)) {
            Some(package) => ordered.push(package),
            None => return Err(PackagesError::Cycle(circle(&waiting))),
        }
    }
    Ok(ordered)
}

/// A circle of dependencies among `waiting`, each of which depends on another of them. The first package is repeated at the end.
fn circle(waiting: &BTreeMap<String, Package>) -> Vec<String> {
    let mut path: Vec<String> = Vec::new();
    let mut next = waiting.keys().next();
    while let Some(id) = next {
        if let Some(start) = path.iter().position(|seen| seen == id) {
            let mut members: Vec<String> = path.split_off(start);
            members.push(id.clone());
            return members;
        }
        path.push(id.clone());
        next = waiting.get(id).and_then(|package| package.dependencies.keys().find(|dependency| waiting.contains_key(*dependency)));
    }
    path
}
