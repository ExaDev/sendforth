//! The settings of the service that hosts the repository.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A kind of service that hosts repositories.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ForgeKind {
    /// GitHub, or GitHub Enterprise.
    #[default]
    Github,
    /// GitLab.
    Gitlab,
    /// Gitea.
    Gitea,
    /// Forgejo, which Codeberg runs.
    Forgejo,
    /// Any other git server. It gets versions, tags and changelogs, and no release page.
    Git,
}

/// The service that hosts the repository.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ForgeSettings {
    /// Its kind. Found from the address of the remote `origin` and from the CI service's variables when left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<ForgeKind>,
    /// The address of a server of your own, such as `https://git.example.com`. A token goes only to the public servers, to the one that a CI service names in its variables, and to this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}
