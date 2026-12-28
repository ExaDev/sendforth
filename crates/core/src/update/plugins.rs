//! The plugins that a Claude Code marketplace takes from elsewhere. See <https://code.claude.com/docs/en/plugins/marketplace-reference#plugin-sources>.

use crate::document::{Document, DocumentError, Node};
use crate::update::uses::Target;

/// Where the marketplace file is in its repository.
pub const FILE: &str = ".claude-plugin/marketplace.json";

/// Where a plugin comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    /// A git repository, by the address that git takes.
    Git {
        /// The address.
        url: String,
        /// The tag or branch.
        reference: Option<String>,
        /// The commit.
        commit: Option<String>,
    },
    /// A package on npm.
    Npm {
        /// The package.
        package: String,
        /// The version or range.
        version: String,
    },
}

/// A plugin from elsewhere.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plugin {
    /// Its name in the marketplace.
    pub name: String,
    /// Where it comes from.
    pub origin: Origin,
    source: Node,
}

/// The plugins of a marketplace that name a version. A plugin that follows a branch is always at its newest commit.
///
/// # Errors
///
/// Fails when the file does not parse.
pub fn plugins(text: &str) -> Result<Vec<Plugin>, DocumentError> {
    let document = Document::read(FILE, text)?;
    let entry = |(_, entry): (&str, &Node)| {
        let of = |node: &Node, key: &str| Some(document.scalar(node.get(key)?)?.to_owned());
        let source = entry.get("source")?;
        let kind = of(source, "source")?;
        let origin = match kind.as_str() {
            "npm" => Origin::Npm { package: of(source, "package")?, version: of(source, "version")? },
            "github" | "url" | "git-subdir" => {
                // The short form of an address stands for a repository on GitHub.
                let address = of(source, "repo").or_else(|| of(source, "url"))?;
                let url = if address.contains(':') { address } else { format!("https://github.com/{address}") };
                let (reference, commit) = (of(source, "ref"), of(source, "sha"));
                (reference.is_some() || commit.is_some()).then_some(Origin::Git { url, reference, commit })?
            }
            _ => return None,
        };
        Some(Plugin { name: of(entry, "name")?, origin, source: source.clone() })
    };
    Ok(document.root().get("plugins").into_iter().flat_map(Node::entries).filter_map(entry).collect())
}

/// What a plugin changes to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Move {
    /// Another version of an npm package.
    Version(String),
    /// Another tag, which `comment` holds, with its commit.
    Tag(Target),
}

/// The text of a marketplace with each plugin that `target` moves at its new version.
///
/// # Errors
///
/// Fails when the file does not parse.
pub fn rewrite(text: &str, plugins: &[Plugin], target: &dyn Fn(&Plugin) -> Option<Move>) -> Result<String, DocumentError> {
    let mut document = Document::read(FILE, text)?;
    for (plugin, new) in plugins.iter().filter_map(|plugin| Some((plugin, target(plugin)?))) {
        match new {
            Move::Version(version) => {
                if let Some(node) = plugin.source.get("version") {
                    document.replace(node, &version);
                }
            }
            Move::Tag(Target { reference, comment }) => {
                let tag = comment.as_deref().unwrap_or(&reference);
                if let Some(node) = plugin.source.get("ref") {
                    document.replace(node, tag);
                }
                if comment.is_some() || plugin.source.get("sha").is_some() {
                    document.set(&plugin.source, "sha", "ref", &reference);
                }
            }
        }
    }
    Ok(document.finish())
}
