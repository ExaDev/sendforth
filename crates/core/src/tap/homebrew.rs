//! Homebrew formulae and casks.

use super::ruby::{Expression, Statement, text};
use super::{Asset, Context, Destination, Manager, TapError};
use crate::config::{Cask, Formula, Listing, Makes, Service};
use crate::pattern::Pattern;
use crate::target::{Arch, Os};

impl Manager for Formula {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn directory(&self, _: &str) -> String {
        "Formula".to_owned()
    }

    fn files(&self, name: &str) -> Option<String> {
        Some(format!("{name}.rb"))
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        context.commit(self, vec![(format!("{}.rb", context.name), context.formula(self)?)])
    }
}

impl Manager for Cask {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn directory(&self, _: &str) -> String {
        "Casks".to_owned()
    }

    fn files(&self, name: &str) -> Option<String> {
        Some(format!("{name}.rb"))
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        context.commit(self, vec![(format!("{}.rb", context.name), context.cask(self)?)])
    }
}

impl Context<'_> {
    fn formula(&self, settings: &Formula) -> Result<String, TapError> {
        let mut body = vec![
            Statement::Call("desc", vec![text(self.description()?)]),
            Statement::Call("homepage", vec![text(self.homepage()?)]),
            Statement::Call("version", vec![text(self.release.version.to_string())]),
        ];
        body.extend(self.license().map(|license| Statement::Call("license", vec![self::license(license)])));
        let mut systems: Vec<(&'static str, Vec<String>)> = Vec::new();
        let mut is_tree = false;
        let found = [
            ("on_macos", "OS.mac?", self.archives_allowing_tree(Os::Macos)?),
            ("on_linux", "OS.linux?", self.archives_allowing_tree(Os::Linux)?),
        ];
        for (block, condition, archives) in &found {
            let mut inside = Vec::new();
            if let Some((job, _)) = archives.first() {
                if job.build.makes() == Makes::Tree {
                    is_tree = true;
                    systems.push((*condition, job.tree_launchers()));
                } else {
                    systems.push((*condition, job.programs().into_iter().map(str::to_owned).collect()));
                }
            }
            for (job, asset) in archives {
                let download = download(asset);
                match job.target.arch {
                    Arch::Universal => inside.extend(download),
                    Arch::Arm64 => inside.push(Statement::Block("on_arm", Vec::new(), download)),
                    Arch::X64 => inside.push(Statement::Block("on_intel", Vec::new(), download)),
                }
            }
            if !inside.is_empty() {
                body.extend([Statement::Gap, Statement::Block(block, Vec::new(), inside)]);
            }
        }
        let Some((_, any)) = systems.first() else {
            return Err(self.missing(format!("build.{} has no macOS or Linux target", self.build)));
        };
        let (shared, others): (Vec<&str>, Vec<&str>) = any
            .iter()
            .map(String::as_str)
            .partition(|program| systems.iter().all(|(_, programs)| programs.iter().any(|candidate| candidate == program)));
        let first = shared.first().or(others.first()).copied();
        if !settings.depends_on.is_empty() {
            body.push(Statement::Gap);
            body.extend(settings.depends_on.iter().map(|name| Statement::Call("depends_on", vec![text(name)])));
        }
        let mut install = Vec::new();
        if is_tree {
            install.push(Statement::Call("libexec.install", vec![Expression::Index("Dir", Box::new(text("*")))]));
            for launcher in &shared {
                install.push(Statement::Call("bin.install_symlink", vec![Expression::Path("libexec", (*launcher).to_owned())]));
            }
            for (condition, programs) in &systems {
                for launcher in programs.iter().map(String::as_str).filter(|launcher| !shared.contains(launcher)) {
                    install.push(Statement::CallIf(
                        "bin.install_symlink",
                        vec![Expression::Path("libexec", launcher.to_owned())],
                        condition,
                    ));
                }
            }
        } else {
            if !shared.is_empty() {
                install.push(Statement::Call("bin.install", shared.iter().copied().map(text).collect()));
            }
            for (condition, programs) in &systems {
                let own: Vec<Expression> =
                    programs.iter().map(String::as_str).filter(|program| !shared.contains(program)).map(text).collect();
                if !own.is_empty() {
                    install.push(Statement::CallIf("bin.install", own, condition));
                }
            }
        }
        body.extend([Statement::Gap, Statement::Method("install", install)]);
        if let Some(caveats) = &settings.caveats {
            body.extend([Statement::Gap, Statement::Method("caveats", vec![Statement::Call("return", vec![text(caveats)])])]);
        }
        if let Some(service) = &settings.service {
            body.push(Statement::Gap);
            body.extend(service.comment.clone().map(Statement::Comment));
            body.push(Statement::Block("service", Vec::new(), self::service(service)));
        }
        let test = match &settings.test {
            Some(test) => {
                let command = format!("/{} 2>&1", test.run.join(" "));
                let mut arguments = vec![Expression::Under("bin", command)];
                arguments.extend((test.status != 0).then_some(Expression::Number(test.status)));
                Statement::Call("assert_match", vec![text(&test.output), Expression::Call("shell_output", arguments)])
            }
            None => match first {
                Some(program) => {
                    let name = program.rsplit('/').next().unwrap_or(program);
                    Statement::Call(
                        "assert_predicate",
                        vec![Expression::Path("bin", name.to_owned()), Expression::Symbol("exist?".to_owned())],
                    )
                }
                None => Statement::Gap,
            },
        };
        body.extend([Statement::Gap, Statement::Block("test", Vec::new(), vec![test])]);
        Ok(Statement::Class(class_name(self.name), "Formula", body).to_string())
    }

    fn cask(&self, settings: &Cask) -> Result<String, TapError> {
        let version = self.release.version.to_string();
        let named = |pattern: &Pattern| -> Result<Vec<Statement>, TapError> {
            let name = pattern.render(&[("name", self.name), ("version", &version)])?;
            Ok(download(self.asset(&name)?))
        };
        let mut body = vec![Statement::Call("version", vec![text(&version)])];
        match (&settings.asset, &settings.asset_arm, &settings.asset_intel) {
            (Some(asset), None, None) => body.extend(named(asset)?),
            (None, None, None) => return Err(self.missing("set `asset`, or `asset_arm` and `asset_intel`")),
            (None, arm, intel) => {
                for (block, asset) in [("on_arm", arm), ("on_intel", intel)] {
                    if let Some(asset) = asset {
                        body.extend([Statement::Gap, Statement::Block(block, Vec::new(), named(asset)?)]);
                    }
                }
                body.push(Statement::Gap);
            }
            _ => return Err(self.missing("set either `asset`, or `asset_arm` and `asset_intel`")),
        }
        body.extend([
            Statement::Call("name", vec![text(settings.title.as_deref().unwrap_or(self.name))]),
            Statement::Call("desc", vec![text(self.description()?)]),
            Statement::Call("homepage", vec![text(self.homepage()?)]),
            Statement::Gap,
        ]);
        if let Some(macos) = &settings.macos {
            let oldest = Expression::Keyword("macos", Box::new(text(format!(">= :{macos}"))));
            body.extend([Statement::Call("depends_on", vec![oldest]), Statement::Gap]);
        }
        if settings.app.is_none() && settings.pkg.is_none() && settings.binaries.is_empty() {
            return Err(self.missing("set what to install: `app`, `pkg` or `binaries`"));
        }
        body.extend(settings.app.as_ref().map(|app| Statement::Call("app", vec![text(app)])));
        body.extend(settings.pkg.as_ref().map(|pkg| Statement::Call("pkg", vec![text(pkg)])));
        body.extend(settings.binaries.iter().map(|binary| Statement::Call("binary", vec![text(binary)])));
        let list = |values: &[String]| Expression::List(values.iter().map(text).collect());
        if !settings.pkgutil.is_empty() {
            let packages = Expression::Keyword("pkgutil", Box::new(list(&settings.pkgutil)));
            body.extend([Statement::Gap, Statement::Call("uninstall", vec![packages])]);
        }
        if !settings.zap.is_empty() {
            let trash = Expression::Keyword("trash", Box::new(list(&settings.zap)));
            body.extend([Statement::Gap, Statement::Call("zap", vec![trash])]);
        }
        Ok(Statement::Block("cask", vec![text(self.name)], body).to_string())
    }
}

fn download(asset: &Asset) -> Vec<Statement> {
    vec![Statement::Call("url", vec![text(&asset.url)]), Statement::Call("sha256", vec![text(&asset.sha256)])]
}

/// The Ruby class of a formula, as Homebrew derives it from the file name.
fn class_name(name: &str) -> String {
    let mut class = String::new();
    let mut upper = true;
    for character in name.chars() {
        match character {
            '-' | '_' | '.' | ' ' => upper = true,
            '@' => class.push_str("AT"),
            '+' => class.push('x'),
            _ if std::mem::take(&mut upper) => class.extend(character.to_uppercase()),
            _ => class.push(character),
        }
    }
    class
}

/// An SPDX expression as Homebrew writes it: one identifier, or `any_of:` and `all_of:` lists.
fn license(expression: &str) -> Expression {
    let list = |separator: &str| Expression::List(expression.split(separator).map(|name| text(name.trim())).collect());
    if expression.contains(" OR ") && !expression.contains(" AND ") && !expression.contains('(') {
        Expression::Keyword("any_of", Box::new(list(" OR ")))
    } else if expression.contains(" AND ") && !expression.contains(" OR ") && !expression.contains('(') {
        Expression::Keyword("all_of", Box::new(list(" AND ")))
    } else {
        text(expression)
    }
}

fn service(service: &Service) -> Vec<Statement> {
    let argument = |argument: &String| {
        let directories = [("{bin}/", "opt_bin"), ("{etc}/", "etc"), ("{var}/", "var")];
        let found = directories.iter().find_map(|(prefix, method)| Some((*method, argument.strip_prefix(prefix)?)));
        found.map_or_else(|| text(argument), |(method, rest)| Expression::Path(method, rest.to_owned()))
    };
    let run = Expression::List(service.run.iter().map(argument).collect());
    let mut statements = vec![Statement::Call("run", vec![run])];
    statements.extend(service.keep_alive.then(|| Statement::Call("keep_alive", vec![Expression::Flag(true)])));
    statements.extend(service.require_root.then(|| Statement::Call("require_root", vec![Expression::Flag(true)])));
    statements
}
