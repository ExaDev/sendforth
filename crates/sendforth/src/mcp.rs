//! The operations as tools for an agent, over the Model Context Protocol on standard input and output.

use crate::digest;
use crate::operation::{ALL, Context, Definition, Effect, Outcome, call_schema, find};
use anyhow::{Context as _, Result, ensure};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData, ListToolsResult, PaginatedRequestParams,
    ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt as _};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

/// The operations as an MCP server.
#[derive(Clone, Debug, Default)]
pub struct Server {
    context: Context,
    /// The digest of every plan that the caller has been shown, and of every call that it has seen a dry run of.
    shown: Arc<Mutex<BTreeSet<String>>>,
}

/// The digest of a call to an operation that takes no plan, with the repository, the commit that is checked out and the configuration, all of which decide what it does.
fn call_fingerprint(name: &str, input: &Map<String, Value>, context: &Context) -> Result<String> {
    let (git, loaded) = context.open()?;
    fingerprint(&serde_json::json!([name, input, git.directory(), git.commit_of("HEAD"), loaded.config]))
}

/// A plan's digest, which does not depend on how its file is laid out.
fn fingerprint(plan: &Value) -> Result<String> {
    digest::of(plan.to_string().as_bytes())
}

/// The tool for an operation.
#[must_use]
pub fn tool(operation: &Definition) -> Tool {
    let mut output = (operation.output_schema)().to_value().as_object().cloned().unwrap_or_default();
    // The protocol wants the word at the top, where a schema that only refers to another one has none.
    output.entry("type").or_insert_with(|| "object".into());
    let annotations = ToolAnnotations::new()
        .read_only(operation.effect == Effect::Read)
        .destructive(false)
        .idempotent(true)
        .open_world(matches!(operation.effect, Effect::Issue | Effect::Remote));
    let mut about = operation.about.to_owned();
    if operation.effect == Effect::Remote {
        about.push_str(if operation.takes_plan() {
            ". Takes the file of a plan that the `plan` tool returned in this session, and refuses any other"
        } else {
            ". Refuses to do what a call with `dry_run` has not shown in this session"
        });
    }
    Tool::new(operation.name, about, Arc::new(call_schema(operation)))
        .with_raw_output_schema(Arc::new(output))
        .with_annotations(annotations)
}

impl Server {
    /// The server for a context, whose directory and configuration a call can replace.
    #[must_use]
    pub fn new(context: Context) -> Self {
        Self { context, shown: Arc::default() }
    }

    /// Runs a tool.
    ///
    /// # Errors
    ///
    /// Fails when the operation does, or when it would release something that the caller has not been shown.
    pub fn call(&self, name: &str, mut input: Map<String, Value>) -> Result<Outcome> {
        let operation = find(name).with_context(|| format!("there is no tool `{name}`"))?;
        let context = self.context.clone().take(&mut input)?;
        let unplanned = operation.effect == Effect::Remote && !operation.takes_plan();
        let preview = unplanned.then(|| call_fingerprint(name, &input, &context)).transpose()?;
        if let Some(preview) = preview.as_ref().filter(|_| !context.dry_run) {
            let shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner).contains(preview);
            ensure!(shown, "this session has not shown what `{name}` would do here; call it with `dry_run` first, and look at the result");
        } else if operation.effect == Effect::Remote && !context.dry_run {
            let path = input.get("plan").and_then(Value::as_str).context("`plan` is missing")?;
            let text = std::fs::read_to_string(Path::new(path)).with_context(|| format!("{path} cannot be read"))?;
            let plan = fingerprint(&serde_json::from_str(&text).with_context(|| format!("{path} is not a plan"))?)?;
            let shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner).contains(&plan);
            ensure!(
                shown,
                "{path} is not a plan that this session has shown; call `plan` with `output` first, and look at what it would release"
            );
        }
        let outcome = (operation.run)(Value::Object(input), &context)?;
        if let Some(preview) = preview.filter(|_| context.dry_run) {
            self.shown.lock().unwrap_or_else(PoisonError::into_inner).insert(preview);
        }
        if operation.name == "plan" {
            self.shown.lock().unwrap_or_else(PoisonError::into_inner).insert(fingerprint(&outcome.value)?);
        }
        Ok(outcome)
    }
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Call `plan` with `output` to see what a release would hold. The tools that release take that file.")
    }

    async fn list_tools(&self, _: Option<PaginatedRequestParams>, _: RequestContext<RoleServer>) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(ALL.iter().map(tool).collect()))
    }

    async fn call_tool(&self, request: CallToolRequestParams, _: RequestContext<RoleServer>) -> Result<CallToolResponse, ErrorData> {
        let server = self.clone();
        // The operations wait for git and for servers, which would stop this thread from answering anything else.
        let work = tokio::task::spawn_blocking(move || server.call(&request.name, request.arguments.unwrap_or_default()));
        let outcome = work.await.map_err(|error| ErrorData::internal_error(error.to_string(), None))?;
        let result = match outcome {
            Ok(outcome) => CallToolResult::structured(outcome.value),
            Err(error) => CallToolResult::error(vec![ContentBlock::text(format!("{error:#}"))]),
        };
        Ok(result.into())
    }
}

/// Serves until the client closes standard input.
///
/// # Errors
///
/// Fails when the client does not speak the protocol.
pub fn serve(context: Context) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    runtime.block_on(async {
        let service = Server::new(context).serve(rmcp::transport::stdio()).await?;
        service.waiting().await?;
        Ok(())
    })
}
