//! Nix packages.

use super::code::{Language, Statement, Value, code, text, texts};
use super::{Asset, Context, Destination, Manager, TapError, programs};
use crate::config::{BuildKind, Listing, Nix};
use crate::target::{Arch, Os};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

fn assign(name: &str, value: Value) -> Statement {
    Statement::Assign(name.to_owned(), value)
}

/// Nix's names of the systems that a target runs on.
const fn systems(os: Os, arch: Arch) -> &'static [&'static str] {
    match (os, arch) {
        (Os::Macos, Arch::Arm64) => &["aarch64-darwin"],
        (Os::Macos, Arch::X64) => &["x86_64-darwin"],
        (Os::Macos, Arch::Universal) => &["aarch64-darwin", "x86_64-darwin"],
        (_, Arch::Arm64) => &["aarch64-linux"],
        _ => &["x86_64-linux"],
    }
}

/// An asset's digest as Nix writes it, or `None` when it is not one.
fn hash(asset: &Asset) -> Option<String> {
    let digits = |at: usize| u8::from_str_radix(asset.sha256.get(at..at + 2)?, 16).ok();
    let bytes: Vec<u8> = (0..asset.sha256.len()).step_by(2).map(digits).collect::<Option<_>>()?;
    Some(format!("sha256-{}", STANDARD.encode(bytes)))
}

impl Nix {
    fn file(&self) -> &'static str {
        if self.by_name { "package.nix" } else { "default.nix" }
    }
}

impl Manager for Nix {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn directory(&self, name: &str) -> String {
        if self.by_name {
            let shelf: String = name.chars().take(2).flat_map(char::to_lowercase).collect();
            format!("pkgs/by-name/{shelf}/{name}")
        } else {
            format!("pkgs/{name}")
        }
    }

    fn files(&self, _: &str) -> Option<String> {
        Some(self.file().to_owned())
    }

    fn title(&self, context: &Context<'_>) -> String {
        match &context.release.previous {
            Some(previous) => format!("{}: {} -> {}", context.name, previous.version, context.version()),
            None => format!("{}: init at {}", context.name, context.version()),
        }
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let archives = context.needed_archives(&[Os::Linux, Os::Macos])?;
        let mut sources = Vec::new();
        for (job, asset) in &archives {
            let hash = hash(asset).ok_or_else(|| context.missing(format!("the forge gives no digest for `{}`", asset.name)))?;
            for system in systems(job.target.os, job.target.arch) {
                let source = [("url", text(&asset.url)), ("hash", text(&hash))].map(|(key, value)| (key.to_owned(), value));
                sources.push(((*system).to_owned(), Value::Table(source.to_vec())));
            }
        }
        // A program from Cargo for `gnu` looks for the C library where other distributions have it. Those from Go are static.
        let linked = archives.iter().any(|(job, _)| job.build.kind != BuildKind::Go && job.target.triple.contains("gnu"));
        let zipped = archives.iter().any(|(_, asset)| asset.name.ends_with(".zip"));
        let wrapped = !self.depends_on.is_empty();
        let mut arguments = vec!["lib", "stdenv", "fetchurl"];
        arguments.extend(linked.then_some("autoPatchelfHook"));
        arguments.extend(wrapped.then_some("makeWrapper"));
        arguments.extend(zipped.then_some("unzip"));
        arguments.extend(self.depends_on.iter().map(String::as_str));
        let mut tools: Vec<Value> = Vec::new();
        tools.extend(wrapped.then(|| code("makeWrapper")));
        tools.extend(zipped.then(|| code("unzip")));
        let on_linux = |packages: &str| code(format!("lib.optionals stdenv.hostPlatform.isLinux [ {packages} ]"));
        let mut native = Value::List(tools);
        if linked {
            native = Value::Code(format!(
                "{} ++ {}",
                Language::Nix.expression(&native),
                Language::Nix.expression(&on_linux("autoPatchelfHook"))
            ));
        }
        let (shared, others) = programs(&archives);
        let inside = if archives.iter().any(|(job, _)| job.build.archive.directory) { "*/" } else { "" };
        let all: Vec<&str> = shared.iter().chain(&others).copied().collect();
        let mut install: String = shared.iter().map(|program| format!("install -Dm755 {inside}{program} -t $out/bin\n")).collect();
        install
            .extend(others.iter().map(|program| format!("[ ! -e {inside}{program} ] || install -Dm755 {inside}{program} -t $out/bin\n")));
        let mut package = vec![
            assign("pname", text(context.name)),
            assign("version", text(context.version())),
            Statement::Gap,
            assign(
                "src",
                code("fetchurl (sources.${stdenv.hostPlatform.system} or (throw \"there is no build for ${stdenv.hostPlatform.system}\"))"),
            ),
            assign("sourceRoot", text(".")),
            Statement::Gap,
            assign("nativeBuildInputs", native),
        ];
        package.extend(linked.then(|| assign("buildInputs", on_linux("stdenv.cc.cc.lib"))));
        package.extend([
            Statement::Gap,
            assign("dontConfigure", code("true")),
            assign("dontBuild", code("true")),
            assign("dontStrip", code("true")),
            Statement::Gap,
            assign("installPhase", text(format!("runHook preInstall\n{install}runHook postInstall\n"))),
        ]);
        if wrapped {
            let mut parts = Vec::new();
            for program in &all {
                let absent = if others.contains(program) { format!("[ ! -e $out/bin/{program} ] || ") } else { String::new() };
                parts.push(text(format!("{absent}wrapProgram $out/bin/{program} --prefix PATH : ")));
                parts.push(code(format!("lib.makeBinPath [ {} ]", self.depends_on.join(" "))));
                parts.push(text("\n"));
            }
            package.push(assign("postFixup", Value::Joined(parts)));
        }
        let mut about = vec![("description", text(context.description()?)), ("homepage", text(context.homepage()?))];
        if let Some(license) = context.license() {
            let names = license.split([' ', '(', ')']).filter(|word| !matches!(*word, "" | "OR" | "AND" | "WITH"));
            about.push(("license", code(format!("map lib.getLicenseFromSpdxId {}", Language::Nix.expression(&texts(names))))));
        }
        about.extend(all.first().map(|program| ("mainProgram", text(*program))));
        about.push(("platforms", code("builtins.attrNames sources")));
        about.push(("sourceProvenance", code("[ lib.sourceTypes.binaryNativeCode ]")));
        package.extend([
            Statement::Gap,
            assign("meta", Value::Table(about.into_iter().map(|(key, value)| (key.to_owned(), value)).collect())),
        ]);
        let file = Language::Nix.write(&[
            Statement::Block("{".to_owned(), arguments.iter().map(|name| Statement::Call(format!("{name},"), Vec::new())).collect(), "}:"),
            Statement::Gap,
            Statement::Block("let".to_owned(), vec![assign("sources", Value::Table(sources))], "in"),
            Statement::Block("stdenv.mkDerivation {".to_owned(), package, "}"),
        ]);
        context.commit(self, vec![(self.file().to_owned(), file)])
    }
}
