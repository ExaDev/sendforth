//! The operations between an issue and the branch that resolves it.

use crate::configuration::Loaded;
use crate::describing::slug;
use crate::forge::place::locate;
use crate::forge::{self, Forge, Ticket};
use crate::git::Git;
use crate::http::{Http, basic, check_private, encoded};
use crate::operation::{Context, Effect, Operation};
use crate::steps::Report;
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use clap::Args;
use reqwest::Method;
use schemars::JsonSchema;
use sendforth_core::config::Jira as JiraSettings;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt::{self, Display, Formatter};

/// A place that holds issues.
trait Tracker {
    /// The open issues in this state, or all of them.
    fn list(&self, state: Option<&str>) -> Result<Vec<Ticket>>;

    /// The issue with this key.
    fn get(&self, key: &str) -> Result<Option<Ticket>>;

    /// Moves an issue to a state that it is not in.
    fn put(&self, ticket: &Ticket, state: &str) -> Result<()>;
}

/// The issues of the forge, whose states are labels.
struct OnForge {
    forge: Box<dyn Forge>,
    states: Vec<String>,
}

fn number(key: &str) -> Result<u64> {
    key.trim_start_matches('#').parse().with_context(|| format!("`{key}` is not the number of an issue"))
}

impl Tracker for OnForge {
    fn list(&self, state: Option<&str>) -> Result<Vec<Ticket>> {
        self.forge.issues(&state.map(str::to_owned).into_iter().collect::<Vec<_>>())
    }

    fn get(&self, key: &str) -> Result<Option<Ticket>> {
        self.forge.issue(number(key)?)
    }

    fn put(&self, ticket: &Ticket, state: &str) -> Result<()> {
        ensure!(
            self.states.iter().any(|known| known == state),
            "`{state}` is not among the labels in `issues.states`; those are {}",
            if self.states.is_empty() { "none".to_owned() } else { self.states.join(", ") }
        );
        let issue = number(&ticket.key)?;
        self.forge.label(issue, &[state.to_owned()])?;
        for old in ticket.states.iter().filter(|old| *old != state && self.states.contains(old)) {
            self.forge.unlabel(issue, old)?;
        }
        Ok(())
    }
}

/// The issues of a Jira project.
struct Jira {
    http: Http,
    url: String,
    project: String,
}

#[derive(Debug, Deserialize)]
struct JiraIssue {
    key: String,
    fields: Fields,
}

#[derive(Debug, Deserialize)]
struct Fields {
    summary: String,
    status: Named,
}

#[derive(Debug, Deserialize)]
struct Named {
    name: String,
}

#[derive(Debug, Deserialize)]
struct Transition {
    id: String,
    name: String,
    to: Named,
}

#[derive(Debug, Deserialize)]
struct Transitions {
    transitions: Vec<Transition>,
}

/// One page of a search, whose end Jira Cloud and a server of one's own tell in different ways.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Found {
    issues: Vec<JiraIssue>,
    next_page_token: Option<String>,
    total: Option<usize>,
}

impl Jira {
    fn open(settings: &JiraSettings) -> Result<Self> {
        let url = settings.url.trim_end_matches('/').to_owned();
        check_private(&url)?;
        let read = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
        let token = read("JIRA_TOKEN").context("no token for Jira; set JIRA_TOKEN, and for Jira Cloud JIRA_EMAIL too")?;
        let authorization = match read("JIRA_EMAIL") {
            Some(email) => basic(&email, &token),
            None => format!("Bearer {token}"),
        };
        Ok(Self { http: Http::new(Some(authorization))?, url, project: settings.project.clone() })
    }

    fn ticket(&self, issue: JiraIssue) -> Ticket {
        Ticket {
            url: format!("{}/browse/{}", self.url, issue.key),
            key: issue.key,
            title: issue.fields.summary,
            states: vec![issue.fields.status.name],
        }
    }

    /// Whether the site is Jira Cloud, which has another search than a server of one's own.
    fn is_cloud(&self) -> Result<bool> {
        let about: Value =
            self.http.get(&format!("{}/rest/api/2/serverInfo", self.url))?.context("there is no Jira at `issues.jira.url`")?;
        Ok(about.get("deploymentType").and_then(Value::as_str) == Some("Cloud"))
    }
}

/// Text as a word of Jira's query language.
fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

impl Tracker for Jira {
    fn list(&self, state: Option<&str>) -> Result<Vec<Ticket>> {
        let state = state.map_or_else(|| "statusCategory != Done".to_owned(), |state| format!("status = {}", quoted(state)));
        let query = encoded(&format!("project = {} AND {state} ORDER BY created DESC", quoted(&self.project)));
        let (search, is_cloud) = if self.is_cloud()? { ("3/search/jql", true) } else { ("2/search", false) };
        let mut tickets: Vec<Ticket> = Vec::new();
        let mut next = String::new();
        loop {
            let url = format!("{}/rest/api/{search}?jql={query}&fields=summary,status&maxResults=100{next}", self.url);
            let found: Found = self.http.get(&url)?.context("Jira has no such search")?;
            let is_empty = found.issues.is_empty();
            tickets.extend(found.issues.into_iter().map(|issue| self.ticket(issue)));
            next = match found.next_page_token {
                Some(token) if is_cloud => format!("&nextPageToken={}", encoded(&token)),
                None if !is_cloud && !is_empty && found.total.is_some_and(|total| total > tickets.len()) => {
                    format!("&startAt={}", tickets.len())
                }
                _ => return Ok(tickets),
            };
        }
    }

    fn get(&self, key: &str) -> Result<Option<Ticket>> {
        let issue: Option<JiraIssue> = self.http.get(&format!("{}/rest/api/2/issue/{}?fields=summary,status", self.url, encoded(key)))?;
        Ok(issue.map(|issue| self.ticket(issue)))
    }

    fn put(&self, ticket: &Ticket, state: &str) -> Result<()> {
        let url = format!("{}/rest/api/2/issue/{}/transitions", self.url, encoded(&ticket.key));
        let ways: Transitions = self.http.get(&url)?.context("the issue is gone")?;
        let same = |name: &str| name.eq_ignore_ascii_case(state);
        let way = ways.transitions.iter().find(|way| same(&way.to.name)).or_else(|| ways.transitions.iter().find(|way| same(&way.name)));
        let way = way.ok_or_else(|| {
            let known: Vec<&str> = ways.transitions.iter().map(|way| way.to.name.as_str()).collect();
            anyhow!("{} cannot move to `{state}` from where it is; it can move to {}", ticket.key, known.join(", "))
        })?;
        self.http.tell(&Method::POST, &url, Some(&json!({ "transition": { "id": way.id } })))
    }
}

/// The place that the configuration names.
fn tracker(git: &Git, loaded: &Loaded) -> Result<Box<dyn Tracker>> {
    let settings = &loaded.config.issues;
    if let Some(jira) = &settings.jira {
        return Ok(Box::new(Jira::open(jira)?));
    }
    let url = git.address().context("the repository has no remote named `origin` on a forge, and `issues.jira` is not set")?;
    let (kind, url) = locate(&loaded.config.forge, &url)?;
    Ok(Box::new(OnForge { forge: forge::open(kind, &url, &loaded.config.forge)?, states: settings.states.clone() }))
}

/// Moves an issue, unless it is there.
fn put(report: &mut Report, tracker: &dyn Tracker, ticket: &Ticket, state: &str) -> Result<()> {
    if ticket.states.iter().any(|own| own.eq_ignore_ascii_case(state)) {
        report.already(format!("move {} to {state}", ticket.key));
        return Ok(());
    }
    report.act(format!("move {} to {state}", ticket.key), || tracker.put(ticket, state)).map(|_| ())
}

/// Lists issues.
#[derive(Debug)]
pub struct ListIssues;

/// What `issues` takes.
#[derive(Clone, Debug, Default, Args, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct IssuesInput {
    /// Only those in this state: a label on a forge, or a status in Jira. Every open issue when left out.
    #[arg(long)]
    state: Option<String>,
}

/// Issues to work on.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
pub struct Tickets {
    /// The issues.
    issues: Vec<Ticket>,
}

impl Operation for ListIssues {
    const NAME: &'static str = "issues";
    const ABOUT: &'static str = "List the open issues, on the forge or in Jira";
    const EFFECT: Effect = Effect::Read;
    type Input = IssuesInput;
    type Output = Tickets;

    fn run(input: IssuesInput, context: &Context) -> Result<Tickets> {
        let (git, loaded) = context.open()?;
        Ok(Tickets { issues: tracker(&git, &loaded)?.list(input.state.as_deref())? })
    }
}

impl Display for Tickets {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        if self.issues.is_empty() {
            return writeln!(formatter, "No open issue.");
        }
        self.issues.iter().try_for_each(|issue| {
            let states = if issue.states.is_empty() { String::new() } else { format!(" ({})", issue.states.join(", ")) };
            writeln!(formatter, "{}  {}{states}", issue.key, issue.title)
        })
    }
}

/// Starts work on an issue.
#[derive(Debug)]
pub struct Start;

/// What `start` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StartInput {
    /// The issue, as `issues` lists it.
    issue: String,
}

impl Operation for Start {
    const NAME: &'static str = "start";
    const ABOUT: &'static str = "Switch to the branch of an issue, made if need be, and move the issue";
    const EFFECT: Effect = Effect::Issue;
    type Input = StartInput;
    type Output = Report;

    fn run(input: StartInput, context: &Context) -> Result<Report> {
        let (git, loaded) = context.open()?;
        let settings = &loaded.config.issues;
        let tracker = tracker(&git, &loaded)?;
        let ticket = tracker.get(&input.issue)?.with_context(|| format!("there is no issue {}", input.issue))?;
        let mut report = Report { dry_run: context.dry_run, ..Report::default() };
        // The title may have changed since the branch was made, and the key does not.
        let branches = git.text(["for-each-ref", "--format=%(refname)", "refs/heads", "refs/remotes/origin"])?;
        let names =
            branches.lines().filter_map(|name| name.strip_prefix("refs/heads/").or_else(|| name.strip_prefix("refs/remotes/origin/")));
        let mut own = names.filter(|name| settings.key_in(name).as_deref() == Some(ticket.key.as_str()));
        let current = git.text(["symbolic-ref", "--quiet", "--short", "HEAD"]).ok();
        let existing = own.next().map(str::to_owned);
        let branch = match &existing {
            Some(branch) => branch.clone(),
            None => settings.branch_of(&ticket.key, &slug(&ticket.title))?,
        };
        ensure!(
            settings.key_in(&branch).as_deref() == Some(ticket.key.as_str()),
            "`issues.branch` gives {} the branch `{branch}`, from which nothing can tell the issue; it needs `{{key}}`",
            ticket.key
        );
        if current.as_ref() == Some(&branch) {
            report.already(format!("switch to the branch {branch}"));
        } else {
            let is_clean = git.text(["status", "--porcelain", "--untracked-files=no"])?.is_empty();
            ensure!(is_clean, "there are changes that are not committed; commit them first, so that they stay on their branch");
            let new = if existing.is_some() { &["switch", "--quiet"][..] } else { &["switch", "--quiet", "--create"] };
            report.act(format!("switch to the branch {branch}"), || git.run([new, &[branch.as_str()]].concat(), &[]))?;
        }
        if let Some(state) = &settings.started {
            put(&mut report, tracker.as_ref(), &ticket, state)?;
        }
        Ok(report)
    }
}

/// Moves an issue.
#[derive(Debug)]
pub struct Move;

/// What `move` takes.
#[derive(Clone, Debug, Args, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveInput {
    /// The state to move it to: one of the labels in `issues.states`, or a status in Jira.
    state: String,
    /// The issue. The one that the branch is for when left out.
    #[arg(long)]
    #[serde(default)]
    issue: Option<String>,
}

impl Operation for Move {
    const NAME: &'static str = "move";
    const ABOUT: &'static str = "Move an issue, by default the one of this branch, to another state";
    const EFFECT: Effect = Effect::Issue;
    type Input = MoveInput;
    type Output = Report;

    fn run(input: MoveInput, context: &Context) -> Result<Report> {
        let (git, loaded) = context.open()?;
        let key = match input.issue {
            Some(key) => key,
            None => {
                let branch = git
                    .text(["symbolic-ref", "--quiet", "--short", "HEAD"])
                    .context("this checkout is on no branch; name the issue with `--issue`")?;
                let Some(key) = loaded.config.issues.key_in(&branch) else {
                    bail!("the branch {branch} is not one that `issues.branch` gives an issue; name the issue with `--issue`")
                };
                key
            }
        };
        let tracker = tracker(&git, &loaded)?;
        let ticket = tracker.get(&key)?.with_context(|| format!("there is no issue {key}"))?;
        let mut report = Report { dry_run: context.dry_run, ..Report::default() };
        put(&mut report, tracker.as_ref(), &ticket, &input.state)?;
        Ok(report)
    }
}
