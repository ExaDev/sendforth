//! `MacPorts` ports and `GoFish` foods.

use super::code::{Language, Statement, Value, code, text};
use super::{Context, Destination, Manager, TapError, programs};
use crate::config::{GoFish, Listing, MacPorts};
use crate::target::{Arch, Os};

/// The first line of a port, from which editors take its form.
const MODELINE: &str =
    "-*- coding: utf-8; mode: tcl; tab-width: 4; indent-tabs-mode: nil; c-basic-offset: 4 -*- vim:fenc=utf-8:ft=tcl:et:sw=4:ts=4:sts=4";

fn assign(name: &str, value: Value) -> Statement {
    Statement::Assign(name.to_owned(), value)
}

/// A licence as MacPorts writes it: `GPL-3+` for `GPL-3.0-or-later`, and braces around a choice.
fn ports_license(expression: &str) -> String {
    let word = |word: &str| {
        let (name, later) = word.strip_suffix("-or-later").map_or((word.strip_suffix("-only").unwrap_or(word), ""), |name| (name, "+"));
        let name = if name.starts_with("BSD-") { "BSD" } else { name.strip_suffix(".0").unwrap_or(name) };
        format!("{name}{later}")
    };
    let choice = |part: &str| {
        let words: Vec<String> = part.trim().trim_matches(['(', ')']).split(" OR ").map(|name| word(name.trim())).collect();
        if let [only] = words.as_slice() { only.clone() } else { format!("{{{}}}", words.join(" ")) }
    };
    expression.split(" AND ").map(choice).collect::<Vec<_>>().join(" ")
}

impl Manager for MacPorts {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn directory(&self, name: &str) -> String {
        format!("{}/{name}", self.category)
    }

    fn files(&self, _: &str) -> Option<String> {
        Some("Portfile".to_owned())
    }

    fn title(&self, context: &Context<'_>) -> String {
        let what = if context.release.previous.is_some() { "update to" } else { "new port, version" };
        format!("{}: {what} {}", context.name, context.version())
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let archives = context.needed_archives(&[Os::Macos])?;
        let mut port = vec![
            Statement::Comment(MODELINE.to_owned()),
            Statement::Gap,
            assign("PortSystem", code("1.0")),
            Statement::Gap,
            assign("name", code(context.name)),
            assign("version", code(context.version())),
            assign("revision", code(self.revision.to_string())),
            assign("categories", code(&self.category)),
            assign("license", code(ports_license(context.needed_license()?))),
            assign("maintainers", code(self.maintainers.join(" "))),
            Statement::Gap,
            assign("description", text(context.description()?)),
            assign("long_description", code("${description}")),
            assign("homepage", code(context.homepage()?)),
            assign("platforms", code("darwin")),
            assign("installs_libs", code("no")),
        ];
        if !self.depends_on.is_empty() {
            port.push(assign("depends_run", code(self.depends_on.join(" "))));
        }
        let mut downloads = Vec::new();
        let mut mkdir = false;
        for (job, asset) in &archives {
            let (place, file) = asset.url.rsplit_once('/').ok_or_else(|| context.missing(format!("`{}` is no address", asset.url)))?;
            let zip = file.ends_with(".zip");
            let stem = file.strip_suffix(if zip { ".zip" } else { ".tar.gz" }).unwrap_or(file);
            let mut lines = vec![assign("master_sites", code(format!("{place}/"))), assign("distname", code(stem))];
            lines.extend(zip.then(|| assign("use_zip", code("yes"))));
            // `port lint` reads these words without their quotes.
            let sums = [("sha256", asset.sha256.clone()), ("size", asset.size.to_string())];
            lines.push(assign("checksums", Value::Table(sums.map(|(kind, sum)| (kind.to_owned(), code(sum))).to_vec())));
            mkdir |= !job.build.archive.directory;
            let machine = match job.target.arch {
                Arch::Arm64 => "arm64",
                Arch::X64 => "x86_64",
                Arch::Universal => "arm64 x86_64",
            };
            downloads.push((machine, lines));
        }
        let machines = downloads.iter().map(|(machine, _)| *machine).collect::<Vec<_>>().join(" ");
        port.extend([assign("supported_archs", code(machines)), Statement::Gap]);
        match downloads.as_slice() {
            [(_, lines)] => port.extend(lines.iter().cloned()),
            several => {
                for (machine, lines) in several {
                    port.push(Statement::Block(format!("if {{${{configure.build_arch}} eq \"{machine}\"}} {{"), lines.clone(), "}"));
                }
            }
        }
        port.extend(mkdir.then(|| assign("extract.mkdir", code("yes"))));
        port.extend([Statement::Gap, assign("use_configure", code("no")), Statement::Gap, assign("build", code("{}")), Statement::Gap]);
        let install = |program: &&str| {
            let arguments = ["-m 0755", &format!("${{worksrcpath}}/{program}"), "${destroot}${prefix}/bin/"].map(code);
            Statement::Call("xinstall".to_owned(), arguments.to_vec())
        };
        let (shared, others) = programs(&archives);
        let some =
            |program: &&str| Statement::Block(format!("if {{[file exists ${{worksrcpath}}/{program}]}} {{"), vec![install(program)], "}");
        port.push(Statement::Block("destroot {".to_owned(), shared.iter().map(install).chain(others.iter().map(some)).collect(), "}"));
        context.commit(self, vec![("Portfile".to_owned(), Language::Tcl.write(&port))])
    }
}

impl Manager for GoFish {
    fn listing(&self) -> &Listing {
        &self.listing
    }

    fn directory(&self, _: &str) -> String {
        "Food".to_owned()
    }

    fn files(&self, name: &str) -> Option<String> {
        Some(format!("{name}.lua"))
    }

    fn deliver(&self, context: &Context<'_>) -> Result<Destination, TapError> {
        let table = |entries: Vec<(&str, Value)>| Value::Table(entries.into_iter().map(|(key, value)| (key.to_owned(), value)).collect());
        let mut packages = Vec::new();
        for (job, asset) in context.needed_archives(&[Os::Macos, Os::Linux, Os::Windows])? {
            let windows = job.target.os == Os::Windows;
            let path = |path: String| text(if windows { path.replace('/', "\\") } else { path });
            let resource = |program: &str| {
                let installed = path(format!("bin/{}", job.target.program(program)));
                ("", table(vec![("path", path(job.member(program))), ("installpath", installed), ("executable", code("true"))]))
            };
            let architectures: &[&str] = if job.target.arch == Arch::Universal { &["amd64", "arm64"] } else { &[job.target.arch_name()] };
            for arch in architectures {
                packages.push((
                    "",
                    table(vec![
                        ("os", text(job.target.os_name())),
                        ("arch", text(*arch)),
                        ("url", text(&asset.url)),
                        ("sha256", text(&asset.sha256)),
                        ("resources", table(job.programs().into_iter().map(resource).collect())),
                    ]),
                ));
            }
        }
        let food = table(vec![
            ("name", text(context.name)),
            ("description", text(context.description()?)),
            ("license", text(context.needed_license()?)),
            ("homepage", text(context.homepage()?)),
            ("version", text(context.version())),
            ("packages", table(packages)),
        ]);
        context.commit(self, vec![(format!("{}.lua", context.name), Language::Lua.write(&[assign("food", food)]))])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_licence_is_written_in_the_words_of_macports() {
        for (spdx, written) in [
            ("MIT", "MIT"),
            ("MIT OR Apache-2.0", "{MIT Apache-2}"),
            ("GPL-3.0-or-later", "GPL-3+"),
            ("GPL-2.0-only AND BSD-3-Clause", "GPL-2 BSD"),
            ("(MIT OR MPL-2.0) AND ISC", "{MIT MPL-2} ISC"),
        ] {
            assert_eq!(ports_license(spdx), written);
        }
    }
}
