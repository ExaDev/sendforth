//! The proxy of Go modules. A version is published by its tag, and the proxy has it once somebody has asked for it.

use super::{First, Presence, Registry, Wanted};
use crate::http::{Http, is_refused};
use crate::steps::Report;
use anyhow::{Context as _, Result, bail};
use reqwest::{Method, StatusCode, Url};
use sendforth_core::config::GoProxy;
use sendforth_core::plan::{Plan, Release};
use std::path::{Path, PathBuf};

/// A proxy of Go modules.
pub struct Proxy {
    address: String,
    host: String,
    http: Http,
}

/// A module's path in an address, in which each capital letter is a `!` and the small one.
fn escaped(module: &str) -> String {
    module.chars().fold(String::new(), |mut path, character| {
        path.extend(character.is_ascii_uppercase().then_some('!'));
        path.push(character.to_ascii_lowercase());
        path
    })
}

impl Proxy {
    pub fn new(settings: &GoProxy) -> Result<Self> {
        let address = settings.proxy.trim_end_matches('/').to_owned();
        let host = Url::parse(&address).with_context(|| format!("publish.go.proxy: `{address}` is not an address"))?;
        Ok(Self { host: host.host_str().unwrap_or_default().to_owned(), address, http: Http::new(None)? })
    }

    /// What the proxy answers about a module, or `None` when it has nothing. It looks for a version it does not have only when it may `fetch`.
    fn ask(&self, module: &str, what: &str, fetch: bool) -> Result<Option<String>> {
        let address = format!("{}/{}/@v/{what}", self.address, escaped(module));
        let sent = self
            .http
            .send(&Method::GET, &address, &|request| Ok(if fetch { request } else { request.header("disable-module-fetch", "true") }));
        match sent {
            Ok(response) => Ok(Some(response.text()?)),
            Err(error) if !fetch && (is_refused(&error, StatusCode::NOT_FOUND) || is_refused(&error, StatusCode::GONE)) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl Registry for Proxy {
    fn name(&self) -> &str {
        &self.host
    }

    fn check(&self) -> Result<()> {
        // It gets no credential.
        Ok(())
    }

    fn presence(&self, wanted: &Wanted<'_>) -> Result<Presence> {
        let module = &wanted.package.published_name;
        if self.ask(module, &format!("v{}.info", wanted.version), false)?.is_some() {
            return Ok(Presence::Version);
        }
        let known = self.ask(module, "list", false)?.is_some_and(|list| !list.trim().is_empty());
        Ok(if known { Presence::Package } else { Presence::Nothing })
    }

    fn files(&self, _: &Wanted<'_>, _: &[PathBuf]) -> Result<Vec<PathBuf>> {
        Ok(Vec::new())
    }

    fn inspect(&self, _: &Wanted<'_>, file: &Path) -> Result<()> {
        bail!("{} takes no files, and {} is one", self.host, file.display())
    }

    fn publish(&self, _: &Plan, release: &Release, _: &[PathBuf], report: &mut Report) -> Result<()> {
        let (module, version) = (&release.package.published_name, &release.version);
        let action = format!("make {} fetch {module} v{version}", self.host);
        if self.presence(&Wanted { package: &release.package, version, wheels: 0 })? == Presence::Version {
            report.already(action);
            return Ok(());
        }
        report.act(action, || {
            let fetched = self.ask(module, &format!("v{version}.info"), true);
            fetched.map(|_| ()).with_context(|| format!("the tag {} must be public before this step", release.tag))
        })?;
        Ok(())
    }

    fn upload(&self, _: &Plan, _: &Release, file: &Path, _: &mut Report) -> Result<()> {
        bail!("{} takes no files, and {} is one", self.host, file.display())
    }

    fn has_credential(&self) -> bool {
        true
    }

    fn first(&self, _: &str) -> Option<First> {
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_capital_letter_in_a_path_is_marked() {
        assert_eq!(super::escaped("github.com/Azure/go-autorest/v14"), "github.com/!azure/go-autorest/v14");
    }
}
