//! The files that a build makes for one package manager: `AppImage` files, snaps, and archives for SDKMAN.

use crate::building::{Content, Member, made_at, more_files, name_of, read, write_zip};
use crate::digest;
use crate::http::Http;
use anyhow::{Context as _, Result, anyhow, ensure};
use backhand::compression::Compressor;
use backhand::{BackhandError, FilesystemCompressor, FilesystemWriter, NodeHeader};
use reqwest::Method;
use sendforth_core::build::{Bundle, Prepared};
use sendforth_core::plan::Plan;
use sendforth_core::tap::{desktop_entry, snap_manifest};
use sendforth_core::target::Arch;
use std::fs::File;
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};

/// The release of <https://github.com/AppImage/type2-runtime> whose program starts an `AppImage`.
const RUNTIME: &str = "https://github.com/AppImage/type2-runtime/releases/download/20251108";

/// The name of that program for an architecture, and its digest.
const fn runtime(arch: Arch) -> (&'static str, &'static str) {
    match arch {
        Arch::Arm64 => ("runtime-aarch64", "00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444"),
        _ => ("runtime-x86_64", "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"),
    }
}

/// Writes the file that the entry `name` of the configuration asks for.
pub fn write(bundle: Bundle, name: &str, job: &Prepared<'_>, plan: &Plan, root: &Path, programs: &[PathBuf], path: &Path) -> Result<()> {
    let files = more_files(job, root)?;
    match bundle {
        Bundle::Sdkman => {
            let mut members = Vec::new();
            for program in programs {
                members.push(Member { name: format!("bin/{}", name_of(program)?), content: Content::File(read(program)?, 0o755) });
            }
            members.extend(files);
            write_zip(File::create(path)?, &members, &format!("{name}-{}/", job.release.version))
        }
        Bundle::Snap => {
            let settings = plan.config.taps.snap.get(name).context("the plan has no such snap")?;
            let mut image = Image::new(root, Compressor::Xz)?;
            image.file("meta/snap.yaml", snap_manifest(plan, job, name, settings)?.into_bytes(), 0o644)?;
            image.programs("bin", programs)?;
            image.members("", files)?;
            image.write(File::create(path)?)
        }
        Bundle::AppImage => {
            let settings = plan.config.taps.appimage.get(name).context("the plan has no such AppImage")?;
            let main = name_of(programs.first().context("the build has no binary")?)?;
            // A runtime knows gzip and Zstandard, and no xz.
            let mut image = Image::new(root, Compressor::Gzip)?;
            image.link("AppRun", &format!("usr/bin/{main}"))?;
            image.file(&format!("{name}.desktop"), desktop_entry(plan, job, name, settings, &main)?.into_bytes(), 0o644)?;
            if let Some(icon) = &settings.icon {
                let kind = icon.rsplit('.').next().filter(|kind| ["png", "svg"].contains(kind));
                let kind = kind.with_context(|| format!("taps.appimage.{name}: `{icon}` is neither a PNG nor an SVG file"))?;
                image.file(&format!("{name}.{kind}"), read(&root.join(icon))?, 0o644)?;
                image.link(".DirIcon", &format!("{name}.{kind}"))?;
            }
            image.programs("usr/bin", programs)?;
            image.members(&format!("usr/share/doc/{name}/"), files)?;
            let (program, sha256) = runtime(job.target.arch);
            let address = format!("{RUNTIME}/{program}");
            let bytes = Http::new(None)?.send(&Method::GET, &address, &Ok)?.bytes()?;
            ensure!(digest::of(bytes.as_ref())? == sha256, "{address} is not the file that sendforth knows");
            let mut file = File::create(path)?;
            file.write_all(&bytes)?;
            image.write(&mut file)?;
            executable(path)
        }
    }
}

#[cfg(unix)]
fn executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    Ok(std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?)
}

/// Windows has no such permission.
#[cfg(not(unix))]
fn executable(_: &Path) -> Result<()> {
    Ok(())
}

/// A compressed file system.
struct Image {
    writer: FilesystemWriter<'static, 'static, 'static>,
    time: u32,
}

fn failed(error: BackhandError) -> anyhow::Error {
    anyhow!("the image cannot be made: {error}")
}

impl Image {
    fn new(root: &Path, compressor: Compressor) -> Result<Self> {
        let mut writer = FilesystemWriter::default();
        writer.set_compressor(FilesystemCompressor::new(compressor, None).map_err(failed)?);
        writer.set_root_mode(0o755);
        // The commit's, so that building it again makes the same file.
        let time = u32::try_from(made_at(root)?)?;
        writer.set_time(time);
        Ok(Self { writer, time })
    }

    const fn header(&self, mode: u16) -> NodeHeader {
        NodeHeader { permissions: mode, uid: 0, gid: 0, mtime: self.time }
    }

    /// Makes the directories above a path.
    fn above(&mut self, path: &str) -> Result<()> {
        if let Some((directory, _)) = path.rsplit_once('/') {
            self.writer.push_dir_all(directory, self.header(0o755)).map_err(failed)?;
        }
        Ok(())
    }

    fn file(&mut self, path: &str, content: Vec<u8>, mode: u32) -> Result<()> {
        self.above(path)?;
        self.writer.push_file(Cursor::new(content), path, self.header(u16::try_from(mode)?)).map_err(failed)
    }

    fn link(&mut self, path: &str, target: &str) -> Result<()> {
        self.above(path)?;
        self.writer.push_symlink(target, path, self.header(0o777)).map_err(failed)
    }

    fn programs(&mut self, directory: &str, programs: &[PathBuf]) -> Result<()> {
        programs.iter().try_for_each(|program| self.file(&format!("{directory}/{}", name_of(program)?), read(program)?, 0o755))
    }

    fn members(&mut self, directory: &str, members: Vec<Member>) -> Result<()> {
        members.into_iter().try_for_each(|Member { name, content }| match content {
            Content::File(content, mode) => self.file(&format!("{directory}{name}"), content, mode),
            Content::Link(target) => self.link(&format!("{directory}{name}"), &target),
        })
    }

    /// Writes the image where the file ends.
    fn write(&mut self, mut file: impl std::io::Write + std::io::Seek) -> Result<()> {
        let start = file.stream_position()?;
        self.writer.write_with_offset(&mut file, start).map_err(failed)?;
        Ok(())
    }
}
