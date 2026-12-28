//! The settings of the steps between an issue and the branch that resolves it.

use crate::pattern::{Pattern, UnknownPlaceholder};
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Issues, and the branches that people work on them in.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Issues {
    /// A Jira project that holds the issues. They are on the forge when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub jira: Option<Jira>,
    /// The name of an issue's branch. The placeholders are `{key}`, such as `12` or `DEMO-12`, and `{title}`.
    pub branch: Pattern,
    /// On a forge, the labels that say how far an issue is. An issue that moves to one loses the others. Jira has states of its own.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub states: Vec<String>,
    /// The state that an issue moves to when its branch is made. It stays where it is when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
}

impl Default for Issues {
    fn default() -> Self {
        Self { jira: None, branch: Pattern::known("{key}-{title}"), states: Vec::new(), started: None }
    }
}

/// A Jira project. The token is in `JIRA_TOKEN`, and on Jira Cloud the address of its account in `JIRA_EMAIL`.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Jira {
    /// The address of the site, such as `https://example.atlassian.net`. The token goes there.
    pub url: String,
    /// The key of the project, such as `DEMO`.
    pub project: String,
}

impl Issues {
    /// The branch of an issue, with `title` as it may appear in a branch's name.
    ///
    /// # Errors
    ///
    /// Fails when the setting holds an unknown placeholder.
    pub fn branch_of(&self, key: &str, title: &str) -> Result<String, UnknownPlaceholder> {
        self.branch.render(&[("key", key), ("title", title)])
    }

    /// The key of the issue that a branch with such a name is for.
    #[must_use]
    pub fn key_in(&self, branch: &str) -> Option<String> {
        let escaped = regex::escape(self.branch.as_str());
        let key = r"(?<key>[A-Za-z][A-Za-z0-9_]*-[0-9]+|[0-9]+)";
        let pattern = escaped.replacen(r"\{key\}", key, 1).replace(r"\{title\}", ".*");
        let found = Regex::new(&format!("^{pattern}$")).ok()?.captures(branch)?;
        found.name("key").map(|key| key.as_str().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_branch_leads_back_to_its_issue() {
        let settings = |branch: &str| Issues { branch: Pattern::known(branch), ..Issues::default() };
        for (pattern, key) in [("{key}-{title}", "12"), ("work/{key}/{title}", "DEMO-12"), ("{title}.{key}", "7")] {
            let settings = settings(pattern);
            let branch = settings.branch_of(key, "read-2-files").unwrap();
            assert_eq!(settings.key_in(&branch).as_deref(), Some(key), "{branch}");
            assert_eq!(settings.key_in("main"), None);
        }
        assert!(settings("{name}").branch_of("1", "a").is_err());
    }
}
