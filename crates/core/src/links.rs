//! The pages of a repository on its forge.

use crate::config::ForgeKind;
use crate::plan::Plan;

/// Where a repository's pages are.
#[derive(Clone, Copy, Debug)]
pub struct Links<'a> {
    kind: ForgeKind,
    url: &'a str,
}

impl Plan {
    /// The pages of the repository, or `None` when nothing is known to serve any.
    #[must_use]
    pub fn links(&self) -> Option<Links<'_>> {
        let url = self.url.as_deref().filter(|_| self.forge != ForgeKind::Git)?;
        Some(Links { kind: self.forge, url })
    }

    /// Whether the forge shows a release for each tag.
    #[must_use]
    pub fn has_release_pages(&self) -> bool {
        self.config.release.enabled && self.forge != ForgeKind::Git
    }
}

impl Links<'_> {
    fn page(&self, path: &str) -> String {
        // GitLab keeps its own pages apart from those of a project's subgroups.
        let own = if self.kind == ForgeKind::Gitlab { "/-" } else { "" };
        format!("{}{own}/{path}", self.url)
    }

    /// A commit.
    #[must_use]
    pub fn commit(&self, id: &str) -> String {
        self.page(&format!("commit/{id}"))
    }

    /// An issue, or on every forge but GitLab a pull request.
    #[must_use]
    pub fn issue(&self, number: u64) -> String {
        self.page(&format!("issues/{number}"))
    }

    /// What changed between two tags.
    #[must_use]
    pub fn compare(&self, from: &str, to: &str) -> String {
        self.page(&format!("compare/{from}...{to}"))
    }

    /// The release of a tag.
    #[must_use]
    pub fn release(&self, tag: &str) -> String {
        match self.kind {
            ForgeKind::Gitlab => self.page(&format!("releases/{}", tag.replace('/', "%2F"))),
            _ => self.page(&format!("releases/tag/{tag}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_forge_has_its_own_addresses() {
        let links = |kind| Links { kind, url: "https://example.com/g/r" };
        for kind in [ForgeKind::Github, ForgeKind::Gitea, ForgeKind::Forgejo] {
            assert_eq!(links(kind).release("a/v1"), "https://example.com/g/r/releases/tag/a/v1");
            assert_eq!(links(kind).compare("v1", "v2"), "https://example.com/g/r/compare/v1...v2");
        }
        let gitlab = links(ForgeKind::Gitlab);
        assert_eq!(gitlab.release("a/v1"), "https://example.com/g/r/-/releases/a%2Fv1");
        assert_eq!(gitlab.commit("1f"), "https://example.com/g/r/-/commit/1f");
        assert_eq!(gitlab.issue(4), "https://example.com/g/r/-/issues/4");
    }
}
