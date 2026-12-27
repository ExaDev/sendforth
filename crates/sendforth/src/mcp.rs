//! The operations as tools for an agent, over the Model Context Protocol on standard input and output.

use crate::digest;
use crate::operation::{ALL, Context, Definition, Effect, Outcome, find};
use anyhow::{Context as _, Result, ensure};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData, ListToolsResult, PaginatedRequestParams,
    ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt as _};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

/// What every tool takes besides its operation's own input.
const COMMON: [&str; 3] = ["directory", "config", "dry_run"];

/// The operations as an MCP server.
#[derive(Clone, Debug, Default)]
pub struct Server {
    context: Context,
    /// The digest of every plan that the caller has been shown.
    shown: Arc<Mutex<BTreeSet<String>>>,
}

/// A plan's digest, which does not depend on how its file is laid out.
fn fingerprint(plan: &Value) -> Result<String> {
    digest::of(plan.to_string().as_bytes())
}

/// The tool for an operation.
#[must_use]
pub fn tool(operation: &Definition) -> Tool {
    let object = |schema: schemars::Schema| {
        let mut schema = schema.to_value().as_object().cloned().unwrap_or_default();
        // The protocol wants the word at the top, where a schema that only refers to another one has none.
        schema.entry("type").or_insert_with(|| "object".into());
        Arc::new(schema)
    };
    let mut input = Arc::unwrap_or_clone(object((operation.input_schema)()));
    let properties = input.entry("properties").or_insert_with(|| json!({}));
    let common = [
        json!({"type": "string", "description": "A directory in the repository. The server's own when left out."}),
        json!({"type": "string", "description": "The configuration file to use instead of the one that the search finds."}),
        json!({"type": "boolean", "description": "Whether to say what would be done and change nothing."}),
    ];
    if let Some(properties) = properties.as_object_mut() {
        properties.extend(COMMON.map(str::to_owned).into_iter().zip(common));
    }
    let annotations = ToolAnnotations::new()
        .read_only(operation.effect == Effect::Read)
        .destructive(false)
        .idempotent(true)
        .open_world(operation.effect == Effect::Remote);
    let mut about = operation.about.to_owned();
    if operation.effect == Effect::Remote {
        about.push_str(". Takes the file of a plan that the `plan` tool returned in this session, and refuses any other");
    }
    Tool::new(operation.name, about, Arc::new(input))
        .with_raw_output_schema(object((operation.output_schema)()))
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
        let mut context = self.context.clone();
        let [directory, config, dry_run] = COMMON.map(|name| input.remove(name).filter(|value| !value.is_null()));
        if let Some(directory) = directory {
            context.directory = Some(directory.as_str().context("`directory` is not text")?.into());
        }
        if let Some(config) = config {
            context.source = crate::configuration::Source::File(config.as_str().context("`config` is not text")?.into());
        }
        if let Some(dry_run) = dry_run {
            context.dry_run = dry_run.as_bool().context("`dry_run` is neither true nor false")?;
        }
        if operation.effect == Effect::Remote && !context.dry_run {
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
