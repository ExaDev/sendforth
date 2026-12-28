//! The operation that makes container images from the programs that the builds compiled.

use crate::assets::collect;
use crate::building::tool;
use crate::digest;
use crate::git::Git;
use crate::oci::{CONFIG, Descriptor, Document, INDEX, LAYER, MANIFEST, Repository};
use crate::operation::{Context, Effect, Operation};
use crate::registry::attestation::PROVENANCE;
use crate::signing::IMAGE_SIGNATURE;
use crate::steps::{Report, Session};
use anyhow::{Context as _, Result, bail, ensure};
use clap::Args;
use flate2::read::GzDecoder;
use flate2::{Compression, GzBuilder};
use schemars::JsonSchema;
use semver::Version;
use sendforth_core::build::Prepared;
use sendforth_core::changelog::timestamp;
use sendforth_core::config::InstalledFile;
use sendforth_core::image::PreparedImage;
use sendforth_core::plan::Plan;
use sendforth_core::unreleased::Purpose;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Whether a registry's document is the image of `version` that was made from the plan's commit.
fn is_own(document: &Document, plan: &Plan, version: &Version) -> bool {
    document.annotation(REVISION) == Some(plan.head.as_str()) && document.annotation(VERSION) == Some(version.to_string().as_str())
}

/// Why a tag that leads to `current` stays there, as an end for the message about it. `None` when it has to move to the image with this digest.
fn settled(current: Option<&Document>, digest: &str, version: &Version) -> Option<&'static str> {
    let current = current?;
    if current.descriptor.digest == digest {
        return Some("");
    }
    let there = Version::parse(current.annotation(VERSION)?).ok()?;
    (there > *version).then_some(", which leads to a newer release")
}

const REVISION: &str = "org.opencontainers.image.revision";
const VERSION: &str = "org.opencontainers.image.version";

/// Makes images.
#[derive(Debug)]
pub struct MakeImages;

/// What `image` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageInput {
    /// The plan file that `plan --output` wrote.
    #[arg(long, value_name = "FILE")]
    plan: PathBuf,
    /// A file to write the names and digests of the images to, which `sign --images` reads.
    #[arg(long, value_name = "FILE")]
    #[serde(default)]
    output: Option<PathBuf>,
    /// The files that `build` made, or directories that hold them.
    #[arg(value_name = "FILES", default_value = "dist")]
    #[serde(default = "files")]
    files: Vec<PathBuf>,
}

fn files() -> Vec<PathBuf> {
    vec!["dist".into()]
}

/// An image in a registry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pushed {
    /// Its repository, with the registry.
    pub name: String,
    /// The digest of its index.
    pub digest: String,
}

impl Operation for MakeImages {
    const NAME: &'static str = "image";
    const ABOUT: &'static str = "Make container images from the files of the builds, and push them";
    const EFFECT: Effect = Effect::Remote;
    type Input = ImageInput;
    type Output = Report;

    fn run(input: ImageInput, context: &Context) -> Result<Report> {
        Session::open(context, &input.plan, Self::NAME)?.guard(|session| {
            if session.plan.proposed {
                return Ok(());
            }
            ensure!(session.plan.purpose != Purpose::Snapshot, "a snapshot is only built, and its images go to no registry");
            session.check_head()?;
            let plan = session.plan.clone();
            let mut pushed = Vec::new();
            for image in PreparedImage::all(&plan)? {
                pushed.extend(make(session, &plan, &image, &input.files)?);
            }
            promote(&session.git, &plan, &mut session.report)?;
            if let Some(file) = &input.output {
                session
                    .report
                    .act(format!("write {}", file.display()), || Ok(std::fs::write(file, serde_json::to_vec_pretty(&pushed)?)?))?;
            }
            Ok(())
        })
    }
}

/// Everything that a registry needs for one image. The index comes last, since a registry refuses one that names what it does not have.
struct Made {
    blobs: Vec<Vec<u8>>,
    /// Layers of the base image, which are copied from its own repository.
    borrowed: Vec<Descriptor>,
    base: Option<Repository>,
    manifests: Vec<Document>,
    index: Document,
}

/// Makes one image and pushes it to each of its repositories.
fn make(session: &mut Session, plan: &Plan, image: &PreparedImage<'_>, files: &[PathBuf]) -> Result<Vec<Pushed>> {
    let (names, tags) = (image.names()?, image.tags()?);
    ensure!(!names.is_empty(), "images.{} has no name", image.name);
    if tags.is_empty() {
        session
            .report
            .notes
            .push(format!("the image {} gets no tag for {}, because each of its tags moves", image.name, image.release.version));
        return Ok(Vec::new());
    }
    if session.report.dry_run {
        for name in &names {
            for tag in &tags {
                session.report.act(format!("push {name}:{}", tag.name), || Ok(()))?;
            }
        }
        return Ok(Vec::new());
    }
    // Every registry is asked before the image is made, so that a missing credential costs nothing.
    let version = &image.release.version;
    let mut places = Vec::new();
    let mut known: Option<(usize, Document)> = None;
    for (index, name) in names.iter().enumerate() {
        let repository = Repository::open(name, true)?;
        let mut there = BTreeMap::new();
        for tag in &tags {
            let Some(document) = repository.document(&tag.name)? else { continue };
            let own = is_own(&document, plan, version);
            ensure!(own || !tag.fixed, "{name}:{} exists and was not made from {}; a version's tag is never moved", tag.name, plan.head);
            if own && known.is_none() {
                known = Some((index, document.clone()));
            }
            there.insert(tag.name.clone(), document);
        }
        places.push((repository, there));
    }
    // An image that is somewhere already is the one to have everywhere, because its base may have changed since.
    let made = match known {
        Some((index, document)) => {
            let (source, _) = places.get(index).context("the repository of the image is gone")?;
            taken(source, document)?
        }
        None => {
            let root = session.git.directory().to_owned();
            let made = session.report.act(format!("make the image {}", image.name), || {
                let programs = programs(image, files)?;
                match &image.image.dockerfile {
                    Some(dockerfile) => docker(image, plan, &root, dockerfile, &programs),
                    None => assemble(image, plan, &root, &programs),
                }
            })?;
            made.context("the image was not made")?
        }
    };
    let mut pushed = Vec::new();
    for (repository, there) in &places {
        let name = repository.name();
        let digest = made.index.descriptor.digest.clone();
        let mut uploaded = there.values().any(|document| document.descriptor.digest == digest);
        for tag in &tags {
            let action = format!("push {name}:{}", tag.name);
            // Two nightlies of one day have no order.
            let is_settled = |why: &&str| why.is_empty() || plan.purpose == Purpose::Release;
            if let Some(why) = settled(there.get(&tag.name), &digest, version).filter(is_settled) {
                session.report.already(format!("{action}{why}"));
                continue;
            }
            session.report.act(action, || {
                if !uploaded {
                    send(repository, &made)?;
                }
                repository.put(&made.index, Some(&tag.name))
            })?;
            uploaded = true;
        }
        pushed.push(Pushed { name, digest });
    }
    Ok(pushed)
}

/// Moves the moving tags to the versions that a merge has brought to the plan's channel. Their images are in the registries already, and nothing else is written there.
pub(crate) fn promote(git: &Git, plan: &Plan, report: &mut Report) -> Result<()> {
    if plan.config.images.is_empty() {
        return Ok(());
    }
    let brought = plan.brought();
    for release in &brought.releases {
        // The image names the commit that its version was released from, and not the merge.
        let made = Plan { head: git.released_from("origin", &release.tag)?, ..brought.clone() };
        for image in PreparedImage::all(&made)?.into_iter().filter(|image| image.release.package.id == release.package.id) {
            let (fixed, moving): (Vec<_>, Vec<_>) = image.tags()?.into_iter().partition(|tag| tag.fixed);
            if moving.is_empty() {
                continue;
            }
            for name in image.names()? {
                let repository = Repository::open(&name, !report.dry_run)?;
                let found = fixed.first().map(|tag| repository.document(&tag.name)).transpose()?.flatten();
                let Some(document) = found.filter(|document| is_own(document, &made, &release.version)) else {
                    // It cannot be made here, because its programs were compiled for another run.
                    report.notes.push(format!("{name} has no image of {}, so its tags stay as they are", release.tag));
                    continue;
                };
                for tag in &moving {
                    let action = format!("move {name}:{} to {}", tag.name, release.version);
                    let current = repository.document(&tag.name)?;
                    match settled(current.as_ref(), &document.descriptor.digest, &release.version) {
                        Some(why) => report.already(format!("{action}{why}")),
                        None => {
                            report.act(action, || repository.put(&document, Some(&tag.name)))?;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// Fails unless every image of the plan's versions is in its registries, with the signature and the statement that the configuration asks for.
pub(crate) fn check_pushed(plan: &Plan) -> Result<()> {
    let sign = &plan.config.sign;
    for image in PreparedImage::all(plan)? {
        let tags = image.tags()?;
        let Some(tag) = tags.first() else { continue };
        for name in image.names()? {
            let repository = Repository::open(&name, false)?;
            let document = repository.document(&tag.name)?.filter(|document| is_own(document, plan, &image.release.version));
            let document =
                document.with_context(|| format!("{name}:{} is not the image of this version; run `sendforth image` first", tag.name))?;
            let digest = &document.descriptor.digest;
            for (is_wanted, kind, what) in
                [(sign.sigstore.is_some(), IMAGE_SIGNATURE, "signed"), (sign.attestations, PROVENANCE, "attested")]
            {
                ensure!(
                    !is_wanted || repository.is_attested(digest, kind)?,
                    "{name}@{digest} is not {what}; run `sendforth sign --images` first"
                );
            }
        }
    }
    Ok(())
}

/// Uploads everything except the index.
fn send(repository: &Repository, made: &Made) -> Result<()> {
    for content in &made.blobs {
        repository.upload(content)?;
    }
    for layer in &made.borrowed {
        if !repository.has(&layer.digest)? {
            repository.upload(&made.base.as_ref().context("a layer has no source")?.blob(&layer.digest)?)?;
        }
    }
    made.manifests.iter().try_for_each(|manifest| repository.put(manifest, None))
}

/// An image that a repository has, to push to the others.
fn taken(source: &Repository, index: Document) -> Result<Made> {
    let mut made = Made {
        blobs: Vec::new(),
        borrowed: Vec::new(),
        base: Some(Repository::open(&source.name(), false)?),
        manifests: Vec::new(),
        index,
    };
    for entry in entries(&made.index.value, "manifests")? {
        let manifest = source.document(&entry.digest)?.with_context(|| format!("{} lacks {}", source.name(), entry.digest))?;
        made.borrowed.push(described(&manifest.value, "config")?);
        made.borrowed.extend(entries(&manifest.value, "layers")?);
        made.manifests.push(manifest);
    }
    Ok(made)
}

/// The descriptor in a field of a document.
fn described(document: &Value, field: &str) -> Result<Descriptor> {
    let value = document.get(field).with_context(|| format!("a manifest has no `{field}`"))?;
    serde_json::from_value(value.clone()).with_context(|| format!("the `{field}` of a manifest is not a descriptor"))
}

/// The descriptors in a field of a document.
fn entries(document: &Value, field: &str) -> Result<Vec<Descriptor>> {
    let value = document.get(field).with_context(|| format!("a manifest has no `{field}`"))?;
    serde_json::from_value(value.clone()).with_context(|| format!("the `{field}` of a manifest is not a list of descriptors"))
}

/// The programs of each platform, by name, out of the archives that the builds made.
type Programs = Vec<(String, Vec<(String, Vec<u8>)>)>;

fn programs(image: &PreparedImage<'_>, files: &[PathBuf]) -> Result<Programs> {
    let files = collect(files)?;
    let mut found = Vec::new();
    for job in &image.jobs {
        let mut programs = Vec::new();
        for program in job.programs() {
            programs.push((program.to_owned(), extract(job, program, &files)?));
        }
        found.push((job.target.arch_name().to_owned(), programs));
    }
    Ok(found)
}

/// One program out of the files of its build.
fn extract(job: &Prepared<'_>, program: &str, files: &BTreeMap<String, PathBuf>) -> Result<Vec<u8>> {
    let file = match job.archive() {
        Some(archive) => archive,
        None => job.bare(program)?,
    };
    let path = files.get(&file).with_context(|| format!("{file} is not among the files; `sendforth build` makes it"))?;
    if job.archive().is_none() {
        return Ok(std::fs::read(path)?);
    }
    let missing = || format!("{file} does not hold `{program}`");
    let is_wanted = |path: &Path| path.file_name().is_some_and(|name| name == program);
    let mut content = Vec::new();
    if file.ends_with(".zip") {
        let mut archive = zip::ZipArchive::new(File::open(path)?)?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            if is_wanted(Path::new(&*entry.name()?)) {
                entry.read_to_end(&mut content)?;
                return Ok(content);
            }
        }
        bail!(missing());
    }
    for entry in tar::Archive::new(GzDecoder::new(File::open(path)?)).entries()? {
        let mut entry = entry?;
        if is_wanted(&entry.path()?) {
            entry.read_to_end(&mut content)?;
            return Ok(content);
        }
    }
    bail!(missing())
}

/// A layer with the programs and the configured files: the compressed bytes, and the digest of what they unpack to.
fn layer(image: &PreparedImage<'_>, plan: &Plan, root: &Path, programs: &[(String, Vec<u8>)]) -> Result<(Vec<u8>, String)> {
    let mut members: Vec<(String, Vec<u8>, u32)> =
        programs.iter().map(|(name, content)| (format!("usr/local/bin/{name}"), content.clone(), 0o755)).collect();
    for InstalledFile { source, destination, mode, .. } in &image.image.files {
        let place =
            destination.strip_prefix('/').with_context(|| format!("images.{}: `{destination}` does not start with /", image.name))?;
        let mode = u32::from_str_radix(mode, 8).with_context(|| format!("images.{}: `{mode}` is not a mode", image.name))?;
        let content = std::fs::read(root.join(source)).with_context(|| format!("{source} cannot be read"))?;
        members.push((place.to_owned(), content, mode));
    }
    members.sort();
    // The directories are left out. One that the base image has can be a link, which an entry here would replace.
    let mut archive = tar::Builder::new(Vec::new());
    for (path, content, mode) in &members {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(u64::try_from(content.len())?);
        header.set_mode(*mode);
        header.set_mtime(u64::try_from(plan.time)?);
        archive.append_data(&mut header, path, content.as_slice())?;
    }
    let unpacked = archive.into_inner()?;
    let mut writer = GzBuilder::new().write(Vec::new(), Compression::best());
    writer.write_all(&unpacked)?;
    Ok((writer.finish()?, format!("sha256:{}", digest::of(unpacked.as_slice())?)))
}

/// What the base image is for one platform: its settings, and its layers.
fn base(repository: &Repository, architecture: &str) -> Result<(Value, Vec<Descriptor>)> {
    let name = repository.name();
    let document = repository.document(&repository.pointer())?.with_context(|| format!("the base image {name} does not exist"))?;
    let manifest = match document.value.get("manifests").and_then(Value::as_array) {
        None => document,
        Some(platforms) => {
            let fits = |entry: &&Value| {
                entry.pointer("/platform/os").is_some_and(|os| os == "linux")
                    && entry.pointer("/platform/architecture").is_some_and(|other| other == architecture)
            };
            let entry =
                platforms.iter().find(fits).with_context(|| format!("the base image {name} is not made for linux/{architecture}"))?;
            let digest = entry.get("digest").and_then(Value::as_str).context("a platform has no digest")?;
            repository.document(digest)?.with_context(|| format!("{name} lacks {digest}"))?
        }
    };
    let config = repository.blob(&described(&manifest.value, "config")?.digest)?;
    let config: Value = serde_json::from_slice(&config).with_context(|| format!("the settings of {name} are not JSON"))?;
    let own = config.get("architecture").and_then(Value::as_str).unwrap_or_default();
    ensure!(own == architecture, "the base image {name} is made for {own}, and this build is for {architecture}");
    let mut layers = entries(&manifest.value, "layers")?;
    for layer in &mut layers {
        // Docker's own name for the same format, which has no place in a manifest of the other kind.
        if layer.media_type == "application/vnd.docker.image.rootfs.diff.tar.gzip" {
            layer.media_type = LAYER.to_owned();
        }
    }
    Ok((config, layers))
}

/// Makes an image without Docker: the base image with one more layer, for each platform.
fn assemble(image: &PreparedImage<'_>, plan: &Plan, root: &Path, programs: &Programs) -> Result<Made> {
    let source = image.image.base.as_deref().map(|name| Repository::open(name, false)).transpose()?;
    let (mut blobs, mut borrowed, mut manifests, mut platforms) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (architecture, programs) in programs {
        let (config, mut layers) = match &source {
            Some(source) => base(source, architecture)?,
            None => (json!({}), Vec::new()),
        };
        borrowed.extend(layers.iter().cloned());
        let (content, unpacked) = layer(image, plan, root, programs)?;
        layers.push(Descriptor::of(LAYER, &content)?);
        let config = serde_json::to_vec(&settings(image, plan, config, architecture, &unpacked)?)?;
        let manifest = Document::new(serde_json::to_vec(&json!({
            "schemaVersion": 2,
            "mediaType": MANIFEST,
            "config": Descriptor::of(CONFIG, &config)?,
            "layers": layers,
        }))?)?;
        platforms.push((manifest.descriptor.clone(), architecture.clone()));
        manifests.push(manifest);
        blobs.extend([content, config]);
    }
    Ok(Made { blobs, borrowed, base: source, manifests, index: index(image, &platforms)? })
}

/// The index that names the image of each platform.
fn index(image: &PreparedImage<'_>, platforms: &[(Descriptor, String)]) -> Result<Document> {
    let manifests = platforms
        .iter()
        .map(|(descriptor, architecture)| {
            let mut entry = serde_json::to_value(descriptor)?;
            if let Some(entry) = entry.as_object_mut() {
                entry.insert("platform".to_owned(), json!({ "architecture": architecture, "os": "linux" }));
            }
            Ok(entry)
        })
        .collect::<Result<Vec<Value>>>()?;
    Document::new(serde_json::to_vec(&json!({
        "schemaVersion": 2,
        "mediaType": INDEX,
        "manifests": manifests,
        "annotations": image.labels()?,
    }))?)
}

/// The object in a field, which is made when it is missing or null.
fn object<'a>(of: &'a mut Map<String, Value>, field: &str) -> Result<&'a mut Map<String, Value>> {
    let value = of.entry(field).or_insert_with(|| json!({}));
    if value.is_null() {
        *value = json!({});
    }
    value.as_object_mut().with_context(|| format!("`{field}` in the settings of the base image is not a table"))
}

/// Adds to a list that may be missing or null.
fn append(to: &mut Map<String, Value>, field: &str, values: impl IntoIterator<Item = Value>) -> Result<()> {
    let list = to.entry(field).or_insert_with(|| json!([]));
    if list.is_null() {
        *list = json!([]);
    }
    list.as_array_mut().with_context(|| format!("`{field}` in the settings of the base image is not a list"))?.extend(values);
    Ok(())
}

/// The settings of an image for one platform: those of the base image with the configured ones over them.
fn settings(image: &PreparedImage<'_>, plan: &Plan, base: Value, architecture: &str, layer: &str) -> Result<Value> {
    let Value::Object(mut settings) = base else { bail!("the settings of the base image are not a table") };
    let created = timestamp(plan.time);
    settings.insert("architecture".to_owned(), architecture.into());
    settings.insert("os".to_owned(), "linux".into());
    settings.insert("created".to_owned(), created.clone().into());
    let layers = object(&mut settings, "rootfs")?;
    layers.insert("type".to_owned(), "layers".into());
    append(layers, "diff_ids", [layer.into()])?;
    append(&mut settings, "history", [json!({ "created": created, "created_by": "sendforth image" })])?;
    let own = image.image;
    let config = object(&mut settings, "config")?;
    let first = image.jobs.first().and_then(|job| job.programs().into_iter().next()).context("the build has no program")?;
    let entrypoint = own.entrypoint.clone().unwrap_or_else(|| vec![format!("/usr/local/bin/{first}")]);
    config.insert("Entrypoint".to_owned(), json!(entrypoint));
    // The base image's arguments are for the base image's program.
    config.remove("Cmd");
    if !own.command.is_empty() {
        config.insert("Cmd".to_owned(), json!(own.command));
    }
    for (field, value) in [("User", &own.user), ("WorkingDir", &own.working_directory)] {
        if let Some(value) = value {
            config.insert(field.to_owned(), value.as_str().into());
        }
    }
    let environment = image.render_all(&own.environment)?;
    if let Some(inherited) = config.get_mut("Env").and_then(Value::as_array_mut) {
        inherited.retain(|entry| {
            !entry.as_str().and_then(|entry| entry.split_once('=')).is_some_and(|(name, _)| environment.contains_key(name))
        });
    } else if !environment.contains_key("PATH") {
        // Docker gives a container this one when the image names none, and other programs that run images do not.
        append(config, "Env", ["PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into()])?;
    }
    append(config, "Env", environment.iter().map(|(name, value)| format!("{name}={value}").into()))?;
    let ports = object(config, "ExposedPorts")?;
    ports.extend(own.ports.iter().map(|port| (if port.contains('/') { port.clone() } else { format!("{port}/tcp") }, json!({}))));
    object(config, "Labels")?.extend(image.labels()?.into_iter().map(|(name, value)| (name, value.into())));
    Ok(Value::Object(settings))
}

/// A builder of this process alone. Docker's default one cannot make an image for several platforms.
struct Builder(String);

impl Builder {
    fn new() -> Result<Self> {
        let builder = Self(format!("sendforth-{}", std::process::id()));
        tool(Command::new("docker").args(["buildx", "create", "--driver", "docker-container", "--name", &builder.0]))
            .context("your own Dockerfile needs Docker with its `buildx` command")?;
        Ok(builder)
    }
}

impl Drop for Builder {
    fn drop(&mut self) {
        // Nothing can be done about a failure here, and the runner goes too.
        Command::new("docker").args(["buildx", "rm", "--force", &self.0]).stdout(Stdio::null()).stderr(Stdio::null()).status().ok();
    }
}

/// Makes an image with the user's own Dockerfile. The result stays on this machine, so that it is pushed as any other is.
fn docker(image: &PreparedImage<'_>, plan: &Plan, root: &Path, dockerfile: &str, programs: &Programs) -> Result<Made> {
    let scratch = tempfile::tempdir()?;
    let (context, output) = (scratch.path().join("context"), scratch.path().join("image"));
    for (architecture, programs) in programs {
        let directory = context.join("linux").join(architecture);
        std::fs::create_dir_all(&directory)?;
        for (name, content) in programs {
            let file = directory.join(name);
            std::fs::write(&file, content)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))?;
            }
        }
    }
    for file in &image.image.files {
        let place = context.join(&file.source);
        std::fs::create_dir_all(place.parent().context("a file has no directory")?)?;
        std::fs::copy(root.join(&file.source), &place).with_context(|| format!("{} cannot be read", file.source))?;
    }
    let platforms = programs.iter().map(|(architecture, _)| format!("linux/{architecture}")).collect::<Vec<_>>().join(",");
    let builder = Builder::new()?;
    let mut command = Command::new("docker");
    command.args(["buildx", "build", "--builder", &builder.0, "--platform", &platforms]);
    // These would be images of an unknown platform beside the real ones. `sign` makes statements that say more.
    command.args(["--provenance=false", "--sbom=false"]);
    command.arg(format!("--output=type=oci,tar=false,dest={}", output.display())).arg("--file").arg(root.join(dockerfile));
    for (name, value) in image.labels()? {
        command.arg(format!("--label={name}={value}"));
    }
    for (name, value) in image.render_all(&image.image.arguments)? {
        command.arg(format!("--build-arg={name}={value}"));
    }
    // Docker writes this time into the files and settings, so that two builds of one commit are the same.
    command.env("SOURCE_DATE_EPOCH", plan.time.to_string());
    tool(command.arg(&context))?;
    imported(image, &output)
}

/// Reads the directory in the OCI layout that a builder wrote.
fn imported(image: &PreparedImage<'_>, directory: &Path) -> Result<Made> {
    let read = |digest: &str| {
        let path = directory.join("blobs").join(digest.replace(':', "/"));
        std::fs::read(&path).with_context(|| format!("the builder wrote no {digest}"))
    };
    let top: Value = serde_json::from_slice(&std::fs::read(directory.join("index.json"))?)?;
    let mut pending = entries(&top, "manifests")?;
    let (mut blobs, mut manifests, mut platforms) = (Vec::new(), Vec::new(), Vec::new());
    while let Some(descriptor) = pending.pop() {
        let document = Document::new(read(&descriptor.digest)?)?;
        if document.value.get("manifests").is_some() {
            pending.extend(entries(&document.value, "manifests")?);
            continue;
        }
        let config = read(&described(&document.value, "config")?.digest)?;
        let settings: Value = serde_json::from_slice(&config)?;
        let architecture = settings.get("architecture").and_then(Value::as_str).context("an image names no architecture")?;
        platforms.push((document.descriptor.clone(), architecture.to_owned()));
        for layer in entries(&document.value, "layers")? {
            blobs.push(read(&layer.digest)?);
        }
        blobs.push(config);
        manifests.push(document);
    }
    platforms.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(Made { blobs, borrowed: Vec::new(), base: None, manifests, index: index(image, &platforms)? })
}
