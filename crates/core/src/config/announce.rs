//! The settings of the places that a release is announced in.
//!
//! No setting here holds a credential, because the plan holds the configuration and a workflow stores the plan. The secret of the channel `<name>` is in `SENDFORTH_ANNOUNCE_<NAME>`, with the name in capitals.

use crate::pattern::Pattern;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Where a release is announced once it is public, and in which words. Each place hears of a release once.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct Announcements {
    /// The message. The placeholders are `{name}`, `{version}`, `{tag}`, `{url}`, the release's page, and `{notes}`.
    pub message: Pattern,
    /// The title, where a place has one, with the same placeholders.
    pub title: Pattern,
    /// Whether to announce prereleases, and versions for a channel of their own. A version that is not announced then is announced once a merge brings it to everyone.
    pub prereleases: bool,
    /// The places, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<String, Channel>,
}

impl Default for Announcements {
    fn default() -> Self {
        Self {
            message: Pattern::known("{name} {version} is out: {url}"),
            title: Pattern::known("{name} {version}"),
            prereleases: false,
            channels: BTreeMap::new(),
        }
    }
}

/// A place that a release is announced in. What the secret in `SENDFORTH_ANNOUNCE_<NAME>` is depends on its kind.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Channel {
    /// Any address, which gets the facts about the release as JSON. The secret is the address itself, or with `url` set the key to sign the body with, which is optional: the header `X-Sendforth-Signature-256` then holds `sha256=` and the HMAC of the body.
    Webhook {
        /// The address, when it is no secret.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        /// More headers to send, which hold no secret.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
    /// A Slack channel. The secret is the address of an incoming webhook.
    Slack {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
    },
    /// A Discord channel. The secret is the address of a webhook.
    Discord {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
    },
    /// A Microsoft Teams channel. The secret is the address of a workflow that posts what a webhook gets.
    Teams {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
    },
    /// A Mattermost channel. The secret is the address of an incoming webhook.
    Mattermost {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
    },
    /// A Google Chat space. The secret is the address of a webhook.
    GoogleChat {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
    },
    /// A Telegram chat. The secret is the bot's token.
    Telegram {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
        /// The chat: a number, or `@` and the name of a channel.
        chat: String,
        /// The server.
        #[serde(default = "telegram")]
        server: String,
    },
    /// A Mastodon account. The secret is an access token with the scope `write:statuses`.
    Mastodon {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
        /// The server, such as `https://mastodon.social`.
        server: String,
    },
    /// A Bluesky account. The secret is an app password.
    Bluesky {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
        /// The account's handle.
        username: String,
        /// The server.
        #[serde(default = "bluesky")]
        server: String,
    },
    /// A Matrix room. The secret is an access token.
    Matrix {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
        /// The homeserver, such as `https://matrix.example.org`.
        server: String,
        /// The room's id, which starts with `!`.
        room: String,
    },
    /// A Zulip channel. The secret is the bot's API key.
    Zulip {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
        /// The organisation's address, such as `https://example.zulipchat.com`.
        server: String,
        /// The bot's email address.
        username: String,
        /// The channel.
        channel: String,
        /// The topic. The placeholders are those of the message.
        #[serde(default = "topic")]
        topic: Pattern,
    },
    /// A new topic on a Discourse forum. The secret is an API key.
    Discourse {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
        /// The forum's address.
        server: String,
        /// The user that the topic is by.
        username: String,
        /// The number of the category.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        category: Option<u64>,
    },
    /// An email. The secret is the password of `username`.
    Email {
        /// The message for this place, instead of the one for all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<Pattern>,
        /// The mail server.
        host: String,
        /// The port. 465 when left out, or 587 for `starttls`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        port: Option<u16>,
        /// How the connection is encrypted.
        #[serde(default)]
        encryption: MailEncryption,
        /// The account on the mail server. No password is sent without one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        /// The sender, as an address or `Name <address>`.
        sender: String,
        /// The receivers.
        receivers: Vec<String>,
    },
}

impl Channel {
    /// The message for this place, when it has one of its own.
    #[must_use]
    pub const fn message(&self) -> Option<&Pattern> {
        match self {
            Self::Webhook { .. } => None,
            Self::Slack { message }
            | Self::Discord { message }
            | Self::Teams { message }
            | Self::Mattermost { message }
            | Self::GoogleChat { message }
            | Self::Telegram { message, .. }
            | Self::Mastodon { message, .. }
            | Self::Bluesky { message, .. }
            | Self::Matrix { message, .. }
            | Self::Zulip { message, .. }
            | Self::Discourse { message, .. }
            | Self::Email { message, .. } => message.as_ref(),
        }
    }
}

/// How the connection to a mail server is encrypted.
#[cfg_attr(feature = "bindings", boltffi::data)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MailEncryption {
    /// From the start.
    #[default]
    Tls,
    /// From the point where the client asks for it, before the password.
    Starttls,
    /// Not at all, for a server on this machine.
    None,
}

fn telegram() -> String {
    "https://api.telegram.org".to_owned()
}

fn bluesky() -> String {
    "https://bsky.social".to_owned()
}

fn topic() -> Pattern {
    Pattern::known("{name}")
}
