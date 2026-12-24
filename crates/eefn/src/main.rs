use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use eefn::{
    CoordinatorEndpoint, ModelServer, ModelSlot, NodeClient, NodeClientConfig, NodeEngine,
    NodePolicy, NodeService, PythonRuntime, SelectedModel,
};
use serde::Deserialize;
use tracing::{info, warn};

#[cfg(test)]
mod network_interpreter_policy_cli_tests {
    use super::*;
    #[test]
    fn network_interpreter_preference_accepts_an_explicit_boolean_without_other_patches() {
        for value in ["true", "false"] {
            let args = Args::try_parse_from([
                "eefn",
                "requests",
                "workflow",
                "set",
                "--network-interpreter",
                value,
            ])
            .unwrap();
            let Some(Commands::Requests {
                command:
                    eefn::request_preview::RequestAction::Input(
                        eefn::request_preview::InputAction::Workflow {
                            command:
                                eefn::request_input::PolicyAction::Set {
                                    prepare_on_input: None,
                                    resolve_on_answer: None,
                                    network_interpreter: Some(enabled),
                                },
                        },
                    ),
            }) = args.command
            else {
                panic!("Expected one explicit network preference");
            };
            assert_eq!(enabled, value == "true");
        }
        for input in [
            vec!["eefn", "requests", "workflow", "set"],
            vec![
                "eefn",
                "requests",
                "workflow",
                "set",
                "--network-interpreter",
            ],
            vec![
                "eefn",
                "requests",
                "workflow",
                "set",
                "--network-interpreter",
                "yes",
            ],
        ] {
            assert!(Args::try_parse_from(input).is_err());
        }
    }
}

#[derive(Debug, Parser)]
#[command(name = "eefn", version, about = "Native eef node")]
struct Args {
    #[command(subcommand)]
    command: Option<Commands>,
    #[command(flatten)]
    options: ServiceOptions,
}

// Build service flags separately so their unoptimized derive temporaries do not
// share the subcommand builder's caller frame on Windows' one-MiB main stack.
#[derive(Debug, clap::Args)]
struct ServiceOptions {
    /// Record one redacted service panic to a new local file; never overwrite.
    #[arg(long)]
    panic_report: Option<PathBuf>,
    #[arg(long, global = true, help = "Print command results as JSON")]
    json: bool,
    #[arg(
        long,
        help = "Run local command/API services without serving the browser UI"
    )]
    no_ui: bool,
    #[arg(long)]
    open_dashboard: bool,
    #[arg(long, global = true, default_value = "config.json")]
    config: PathBuf,
    #[arg(long = "connect")]
    endpoints: Vec<String>,
    #[arg(long = "id")]
    node_id: Option<String>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long, env = "EEF_NODE_PSK", hide_env_values = true)]
    psk: Option<String>,
    #[arg(long)]
    allow_write: bool,
    #[arg(long = "allow-root")]
    allowed_roots: Vec<PathBuf>,
    #[arg(long)]
    python: Option<PathBuf>,
    #[arg(long = "python-plugin")]
    python_plugins: Vec<PathBuf>,
    #[arg(long)]
    check_update: bool,
    #[arg(long)]
    rollback: bool,
    #[arg(
        long,
        help = "Submit input through the running node's preparation policy; never approve, execute or start a node"
    )]
    ask: Option<String>,
    #[arg(long, help = "List installed Ollama model IDs without selecting them")]
    list_ollama_models: bool,
    #[arg(
        long = "select-model",
        value_name = "MODEL_ID=TEXT|VLM",
        help = "Advertise an installed Ollama model for this run; may be repeated"
    )]
    selected_models: Vec<String>,
    #[arg(long, env = "EEF_NODE_OLLAMA", hide_env_values = true)]
    ollama_url: Option<String>,
}

impl std::ops::Deref for Args {
    type Target = ServiceOptions;
    fn deref(&self) -> &Self::Target {
        &self.options
    }
}

impl std::ops::DerefMut for Args {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.options
    }
}

impl Args {
    fn is_service(&self) -> bool {
        self.command.is_none()
            && self.ask.is_none()
            && !self.check_update
            && !self.rollback
            && !self.list_ollama_models
    }
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Show the generic assistant slot (recommended: eef with eve); never installs or runs one.
    Assistant {
        #[command(subcommand)]
        command: eefn::assistant_slot::Action,
    },
    /// Show or override whether this PC counts as busy, and change the limits.
    Busy {
        #[command(subcommand)]
        command: eefn::local_activity::Command,
    },
    /// Chat with the people at the other PCs of this network (needs the
    /// eef.chat module). Only the PCs in a conversation can read it.
    Chat {
        #[command(subcommand)]
        command: eefn::chat::Command,
    },
    /// Look for eef coordinators on the local network that have discovery
    /// turned on. Finding one grants nothing; pair with its owner's invite.
    Discover {
        #[arg(long, default_value_t = 1500)]
        wait_ms: u64,
    },
    /// How settings changes from other PCs are handled here (Disabled, Prompt
    /// or Always), the requests waiting for an answer, and the change log.
    Remote {
        #[command(subcommand)]
        command: eefn::remote_requests::Action,
    },
    /// Skip every permission question and limit of this eef node, until you
    /// turn it off (docs/BYPASS.md). Turned on only at this PC.
    Bypass {
        #[command(subcommand)]
        command: eefn::bypass::Action,
    },
    /// Also take test builds and nightly builds of eef on this PC, until you
    /// turn it off (docs/DEV-MODE.md). Turned on only at this PC.
    DevMode {
        #[command(subcommand)]
        command: eefn::dev_mode::Action,
    },
    /// Show notices on this PC's screen, answer them, and change how they show.
    Notify {
        #[command(subcommand)]
        command: eefn::notifications::Action,
    },
    /// List, enable or disable optional modules on this PC; turns on no permission.
    Modules {
        #[command(subcommand)]
        command: eefn::modules::Action,
    },
    /// List first-run profile presets or show a preset's exact commands; runs none of them.
    Profile {
        #[command(subcommand)]
        command: eefn::profile_presets::Action,
    },
    /// Inspect this package; explicitly probe bundled runtimes without a running node.
    Doctor {
        #[command(flatten)]
        options: eefn::package_health::Args,
    },
    /// Restore this exact application package; preserve settings and restart separately.
    Repair {
        #[command(flatten)]
        artifact: eefn::package_repair::RepairArgs,
    },
    /// Opt into bounded missing-bundled-file maintenance; no model or restart authority.
    RepairSetup {
        #[command(subcommand)]
        command: eefn::package_setup::Action,
    },
    /// Inspect bootstrap preferences or explicitly enable owner-model setup automation.
    ModelBootstrapPolicy {
        #[command(subcommand)]
        command: eefn::model_bootstrap::Action,
    },
    /// Inspect/save Python bridge budgets; never enable plugins or run work.
    Python {
        #[command(subcommand)]
        command: eefn::python_policy::Action,
    },
    /// Inspect or change local ambient-input consent; never start capture or work.
    Listening {
        #[command(subcommand)]
        command: eefn::listening::Action,
    },
    /// Inspect node-owned continuous source bindings; never start capture.
    Workloads {
        #[command(subcommand)]
        command: eefn::workload_sources::Action,
    },
    /// Configure continuous-workload admission limits; never start a source.
    WorkloadPolicy {
        #[command(subcommand)]
        command: eefn::workload_policy::Action,
    },
    /// Configure finite audio relay resources; never enable permissions or execute.
    Relay {
        #[command(subcommand)]
        command: eefn::relay_setup::RelayAction,
    },
    /// Configure camera resources without JSON; never enable permission or capture.
    Camera {
        #[command(subcommand)]
        command: eefn::camera_setup::Action,
    },
    /// Inspect or explicitly allow/deny whole features; never execute or restart.
    Permissions {
        #[command(subcommand)]
        command: eefn::permission_commands::PermissionAction,
    },
    /// Explain this running node's setup and next steps; never change settings or run work.
    Setup {
        /// Read-only same-PC private enrollment plan; never pair or restart.
        #[arg(long, default_value_t = false, conflicts_with = "enroll_local")]
        local: bool,
        /// Explicit private same-PC enrollment; may restart this node app.
        #[arg(long, default_value_t = false, conflicts_with = "local")]
        enroll_local: bool,
        /// Allow coordinator restart (all pending settings; interrupts work).
        #[arg(long, default_value_t = false, requires = "enroll_local", conflicts_with_all = ["local", "wait_registration_seconds"])]
        restart_coordinator: bool,
        /// Observe this runtime until eef acknowledges registration or the wait expires.
        #[arg(long, conflicts_with_all = ["local", "enroll_local"], value_parser = clap::value_parser!(u64).range(1..=60))]
        wait_registration_seconds: Option<u64>,
    },
    /// Author source-bound disabled automations; does not start timers or work.
    Automations {
        #[command(subcommand)]
        command: eefn::automation::AutomationCommand,
    },
    /// Principals: owner-created automation identities whose keys stay on this eef node.
    Principals {
        #[command(subcommand)]
        command: eefn::principal::PrincipalAction,
    },
    /// Inspect consumed execution receipts without dispatch, replay or a dashboard.
    Grants {
        #[command(subcommand)]
        command: eefn::grants::GrantAction,
    },
    /// Preview an untrusted interpretation locally; never submit or execute work.
    Requests {
        #[command(subcommand)]
        command: eefn::request_preview::RequestAction,
    },
    /// Control the outgoing eef connection while keeping local commands available.
    Connection {
        #[command(subcommand)]
        command: eefn::connection_commands::ConnectionAction,
    },
    /// Submit and control this node's durable jobs through its running connection.
    Jobs {
        #[command(subcommand)]
        command: eefn::job_commands::JobCommand,
    },
    /// Restart this node app and optionally verify its new runtime (not Windows).
    Restart {
        #[arg(long, default_value_t = 30)]
        wait_seconds: u64,
    },
    /// Inspect/select models and explicitly manage downloads; no automatic restart.
    Models {
        #[command(subcommand)]
        command: eefn::model_downloads::NodeModelsAction,
    },
    /// Control selected owned GGUF residency without changing selection or invoking a model.
    ModelLifecycle {
        #[command(flatten)]
        command: eefn::model_lifecycle::LifecycleArgs,
    },
    /// Inspect/save model startup, idle unloading and bounded operation policy.
    ModelLifecyclePolicy {
        #[command(flatten)]
        command: eefn::model_lifecycle_policy::PolicyArgs,
    },
    /// Inspect or configure node identity and advertised network metadata.
    Network {
        #[command(subcommand)]
        command: NetworkAction,
    },
}

async fn execute_model_command(
    args: &Args,
    action: &eefn::model_cli::ModelsAction,
) -> Result<serde_json::Value> {
    use eefn::model_selection::ModelCommandRequest;
    let command = action.to_command(true)?;
    let lock = eefn::setup::instance_lock(&args.config)?;
    let file = load_file(&args.config)?;
    if file.node_id.is_empty() {
        bail!("No saved node identity; configure the node with network set first")
    }
    let request = ModelCommandRequest {
        schema_version: 1,
        expected_node_id: file.node_id.clone(),
        command,
    };
    if lock.is_some() {
        let service = NodeService::new(args.config.clone(), file.node_id);
        let mut result = service.dispatch_model_command(request, false).await?;
        result["running"] = serde_json::json!(false);
        result["restart_required"] = serde_json::json!(false);
        if result["success"] == true {
            result["note"] = serde_json::json!(
                "Saved for next node start. No backend download or model load was performed."
            );
        }
        return Ok(result);
    }
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &request.expected_node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let role_operation = matches!(
        request.command,
        eefn::model_selection::ModelCommand::Interpreter { .. }
            | eefn::model_selection::ModelCommand::ClearInterpreter {}
            | eefn::model_selection::ModelCommand::CpuThreads { .. }
            | eefn::model_selection::ModelCommand::MemoryLimit { .. }
            | eefn::model_selection::ModelCommand::SelectInstalledGguf { .. }
    );
    let uncertain_role = |code: &str, unknown: bool| {
        serde_json::json!({"schema_version":1,
        "report_type":match request.command {eefn::model_selection::ModelCommand::CpuThreads {..}=>"model_cpu_threads_command",eefn::model_selection::ModelCommand::MemoryLimit {..}=>"model_memory_limit_command",eefn::model_selection::ModelCommand::SelectInstalledGguf {..}=>"model_installed_selection_command",_=>"interpreter_role_command"},"node_id":request.expected_node_id,"command":request.command,
        "success":false,"error_code":code,"mutation_requested":true,"outcome_unknown":unknown,
        "automatically_retried":false,"execution_authorized":false,"dispatched":false,
        "note":"Inspect saved selections before deciding what to do. This command has no durable receipt ledger; no automatic retry, fallback, provider switch or restart was sent."})
    };
    let exchange = async {
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(format!("http://{}/api/commands/models", address))
            .timeout(Duration::from_secs(if matches!(request.command, eefn::model_selection::ModelCommand::SelectInstalledGguf {..}) {75} else {15}))
            .json(&request)
            .send()
            .await?;
        if role_operation && response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(uncertain_role("unsupported_command", false));
        }
        let ok = response.status().is_success();
        let mut result = eefn::model_manager::bounded_json(response).await?;
        if ok && eefn::model_selection::confirmed_installed_rejection(&result, &request.expected_node_id, &request.command) {
            result["running"] = serde_json::json!(true);
            return Ok(result);
        }
        if !ok {
            bail!(
                "{}",
                result["error"]
                    .as_str()
                    .unwrap_or("local model command failed")
            )
        }
        if role_operation && !eefn::model_selection::confirmed_interpreter(
            &result,
            &request.expected_node_id,
            &request.command,
        ) {
            bail!("Model setting change not confirmed. Inspect saved selections before retrying; no automatic retry or fallback was sent.")
        }
        result["running"] = serde_json::json!(true);
        Ok(result)
    }.await;
    if role_operation {
        Ok(exchange.unwrap_or_else(|_| {
            uncertain_role(
                if matches!(
                    request.command,
                    eefn::model_selection::ModelCommand::CpuThreads { .. }
                ) {
                    "local_model_cpu_threads_reply_unconfirmed"
                } else if matches!(
                    request.command,
                    eefn::model_selection::ModelCommand::MemoryLimit { .. }
                ) {
                    "local_model_memory_limit_reply_unconfirmed"
                } else if matches!(
                    request.command,
                    eefn::model_selection::ModelCommand::SelectInstalledGguf { .. }
                ) {
                    "local_model_installed_selection_reply_unconfirmed"
                } else {
                    "local_model_role_reply_unconfirmed"
                },
                true,
            )
        }))
    } else {
        exchange
    }
}
async fn execute_model_lifecycle(
    args: &Args,
    action: &eefn::model_lifecycle::LifecycleArgs,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let file = load_file(&args.config)?;
    let request = eefn::model_lifecycle::LifecycleRequest {
        schema_version: 1,
        expected_node_id: file.node_id.clone(),
        expected_runtime_id: action.runtime.clone(),
        command: action.command.clone(),
    };
    request.validate()?;
    let failure = || {
        json!({"schema_version":1,"report_type":"local_model_lifecycle","success":false,"command":request.command,"expected_runtime_id":request.expected_runtime_id,
        "outcome_unknown":!matches!(request.command,eefn::model_lifecycle::LifecycleCommand::Show{..}),"automatically_retried":false,"model_inference_requested":false,"result":null})
    };
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        return Ok(failure());
    }
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let result:Result<serde_json::Value>=async {
        let response=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?.post(format!("http://{address}/api/commands/model-lifecycle"))
            .timeout(Duration::from_secs(10)).json(&request).send().await?;
        let ok=response.status().is_success();let data=eefn::model_manager::bounded_json(response).await?;
        if !ok||!eefn::model_lifecycle::confirmed(&data,&request){bail!("Unconfirmed model lifecycle reply")}
        Ok(json!({"schema_version":1,"report_type":"local_model_lifecycle","success":true,"outcome_unknown":false,"automatically_retried":false,"model_inference_requested":false,"result":data}))
    }.await;
    Ok(result.unwrap_or_else(|_| failure()))
}

/// `eefn notify`: through the running eef node, or on its files while it is
/// stopped (holding its instance lock, so the two never write at once).
async fn execute_notify(
    args: &Args,
    action: &eefn::notifications::Action,
) -> Result<serde_json::Value> {
    let mut action = action.clone();
    // The running eef node reads media from where this command was run.
    if let eefn::notifications::Action::Send {
        media: Some(media), ..
    } = &mut action
    {
        *media = std::path::absolute(&*media)?;
    }
    if let eefn::notifications::Action::Send {
        body: Some(body), ..
    } = &mut action
    {
        if let Some(path) = body.strip_prefix('@') {
            *body = std::fs::read_to_string(path)
                .with_context(|| format!("could not read the body from {path}"))?;
        }
    }
    if let Some(_offline_lock) = eefn::setup::instance_lock(&args.config)? {
        return eefn::notifications::execute(
            &args.config,
            &action,
            "local",
            eefn::modules::Origin::Local,
        );
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(format!("http://{address}/api/commands/notifications"))
        .timeout(Duration::from_secs(10))
        .json(&action)
        .send()
        .await?;
    let ok = response.status().is_success();
    let value = eefn::model_manager::bounded_json(response).await?;
    if !ok {
        bail!(
            "{}",
            value["error"]
                .as_str()
                .unwrap_or("the notification command failed")
        )
    }
    Ok(value)
}

/// `eefn busy`: sent to the running eef node, where the override lives.
/// Without one, only the limits (saved in the config) can be read or changed.
async fn execute_busy(
    args: &Args,
    command: &eefn::local_activity::Command,
) -> Result<serde_json::Value> {
    use eefn::local_activity::{Command, Origin, execute};
    if let Some(_offline_lock) = eefn::setup::instance_lock(&args.config)? {
        if matches!(command, Command::Set { .. }) {
            bail!("this eef node is not running; an override lasts only while it runs")
        }
        return execute(&args.config, command, Origin::Local);
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(format!("http://{address}/api/commands/busy"))
        .timeout(Duration::from_secs(10))
        .json(command)
        .send()
        .await?;
    let ok = response.status().is_success();
    let value = eefn::model_manager::bounded_json(response).await?;
    if !ok {
        bail!(
            "{}",
            value["error"].as_str().unwrap_or("the busy command failed")
        )
    }
    Ok(value)
}

/// `eefn chat`: sent to the running eef node, which holds the chat store.
async fn execute_chat(args: &Args, command: &eefn::chat::Command) -> Result<serde_json::Value> {
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("chat needs the running eef node; start it first")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let command = eefn::chat::upload_first(address, command).await?;
    eefn::chat::ask(address, &command).await
}

/// `eefn modules`. A module that needs full access is asked about here, in
/// red, and gets it when its name is typed.
async fn execute_modules(
    args: &Args,
    mut command: eefn::modules::Action,
) -> Result<serde_json::Value> {
    use eefn::modules::{Action, Origin, execute};
    use std::io::{BufRead, IsTerminal, Write};
    loop {
        let report = if let Action::Get {
            id,
            version,
            full_access,
        } = &command
        {
            eefn::module_index::get(&args.config, id, version.as_deref(), full_access.as_deref())
                .await?
        } else {
            execute(&args.config, &command, Origin::Local)?
        };
        let question = &report["needs_full_access"];
        let (Some(name), Some(warning)) = (question["name"].as_str(), question["warning"].as_str())
        else {
            return Ok(report);
        };
        if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
            bail!(
                "{name} asks for full access to this PC, so nothing was changed. {warning} To go ahead, add: --full-access {name}"
            )
        }
        eprint!("\n\x1b[91m{name}: {warning}\x1b[0m\nType {name} to continue: ");
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin().lock().read_line(&mut answer)?;
        if answer.trim().is_empty() {
            bail!("nothing was changed")
        }
        match &mut command {
            Action::Install { full_access, .. }
            | Action::Get { full_access, .. }
            | Action::Allow { full_access, .. } => *full_access = Some(answer.trim().to_owned()),
            _ => return Ok(report),
        }
    }
}

async fn execute_bypass(args: &Args, action: eefn::bypass::Action) -> Result<serde_json::Value> {
    use eefn::bypass::Action;
    if let Some(_offline_lock) = eefn::setup::instance_lock(&args.config)? {
        if action != Action::Show {
            eefn::bypass::set(
                &args.config,
                action == Action::On,
                eefn::notifications::now_ms(),
            )?;
        }
        return Ok(eefn::bypass::report(&args.config, false));
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let url = format!("http://{address}/api/v1/settings/bypass");
    let request = match action {
        Action::Show => client.get(url),
        _ => client
            .put(url)
            .json(&serde_json::json!({"enabled":action == Action::On})),
    };
    let response = request.timeout(Duration::from_secs(30)).send().await?;
    let ok = response.status().is_success();
    let value = eefn::model_manager::bounded_json(response).await?;
    if !ok {
        bail!(
            "{}",
            value["error"]
                .as_str()
                .unwrap_or("the bypass command failed")
        )
    }
    Ok(value)
}

async fn execute_dev_mode(
    args: &Args,
    action: eefn::dev_mode::Action,
) -> Result<serde_json::Value> {
    use eefn::dev_mode::Action;
    if let Some(_offline_lock) = eefn::setup::instance_lock(&args.config)? {
        if action != Action::Show {
            eefn::dev_mode::set(
                &args.config,
                action == Action::On,
                eefn::notifications::now_ms(),
            )?;
        }
        return Ok(eefn::dev_mode::report(&args.config));
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let url = format!("http://{address}/api/v1/settings/dev-mode");
    let request = match action {
        Action::Show => client.get(url),
        _ => client
            .put(url)
            .json(&serde_json::json!({"enabled":action == Action::On})),
    };
    let response = request.timeout(Duration::from_secs(30)).send().await?;
    let ok = response.status().is_success();
    let value = eefn::model_manager::bounded_json(response).await?;
    if !ok {
        bail!(
            "{}",
            value["error"]
                .as_str()
                .unwrap_or("the dev mode command failed")
        )
    }
    Ok(value)
}

async fn execute_remote(
    args: &Args,
    command: &eefn::remote_requests::Action,
) -> Result<serde_json::Value> {
    use eefn::remote_requests::{Action, report, set_mode};
    if let Some(_offline_lock) = eefn::setup::instance_lock(&args.config)? {
        let now = eefn::notifications::now_ms();
        let mut config: serde_json::Value = serde_json::from_slice(&std::fs::read(&args.config)?)?;
        return match command {
            Action::Show {} => report(&config, &args.config, now),
            Action::Mode { mode } => {
                let changed = set_mode(&mut config, *mode)?;
                if changed {
                    eefn::setup::write_json(&args.config, &config)?;
                }
                let mut value = report(&config, &args.config, now)?;
                value["changed"] = serde_json::json!(changed);
                Ok(value)
            }
            Action::Disruptive { mode } => {
                let changed = eefn::disruptive::set_mode(&mut config, *mode)?;
                if changed {
                    eefn::setup::write_json(&args.config, &config)?;
                }
                let mut value = report(&config, &args.config, now)?;
                value["changed"] = serde_json::json!(changed);
                Ok(value)
            }
            Action::EndInput {} => {
                let ended = eefn::disruptive::end_input_session(&args.config)?;
                let mut value = report(&config, &args.config, now)?;
                value["ended"] = serde_json::json!(ended);
                Ok(value)
            }
            Action::Accept { .. } | Action::Decline { .. } => {
                bail!("this eef node is not running; start it to answer requests")
            }
        };
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(format!("http://{address}/api/commands/remote"))
        .timeout(Duration::from_secs(120))
        .json(command)
        .send()
        .await?;
    let ok = response.status().is_success();
    let value = eefn::model_manager::bounded_json(response).await?;
    if !ok {
        bail!(
            "{}",
            value["error"]
                .as_str()
                .unwrap_or("the remote settings command failed")
        )
    }
    Ok(value)
}

async fn execute_model_lifecycle_policy(
    args: &Args,
    action: &eefn::model_lifecycle_policy::PolicyArgs,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let file = load_file(&args.config)?;
    let request = eefn::model_lifecycle_policy::PolicyRequest {
        schema_version: 1,
        expected_node_id: file.node_id.clone(),
        expected_runtime_id: action.runtime.clone(),
        command: action.command.clone(),
    };
    request.validate()?;
    let failure = || {
        json!({"schema_version":1,"report_type":"local_model_lifecycle_policy","success":false,
        "outcome_unknown":!matches!(request.command,eefn::model_lifecycle_policy::PolicyCommand::Show{}),
        "automatically_retried":false,"restart_requested":false,"model_inference_requested":false,"result":null})
    };
    if let Some(_offline_lock) = eefn::setup::instance_lock(&args.config)? {
        let service = NodeService::new(args.config.clone(), file.node_id);
        let result = service.model_lifecycle_policy_command(request, false, true)?;
        return Ok(
            json!({"schema_version":1,"report_type":"local_model_lifecycle_policy","success":true,
            "outcome_unknown":false,"automatically_retried":false,"restart_requested":false,"model_inference_requested":false,"result":result}),
        );
    }
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let result:Result<serde_json::Value>=async {
        let response=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?
            .post(format!("http://{address}/api/commands/model-lifecycle-policy")).timeout(Duration::from_secs(10)).json(&request).send().await?;
        let ok=response.status().is_success();let data=eefn::model_manager::bounded_json(response).await?;
        if !ok||!eefn::model_lifecycle_policy::confirmed(&data,&request) {bail!("Unconfirmed model policy reply")}
        Ok(json!({"schema_version":1,"report_type":"local_model_lifecycle_policy","success":true,
            "outcome_unknown":false,"automatically_retried":false,"restart_requested":false,"model_inference_requested":false,"result":data}))
    }.await;
    Ok(result.unwrap_or_else(|_| failure()))
}

async fn execute_request_command(
    args: &Args,
    text: &str,
    review: bool,
    proposal: Option<&eefn::interpretation::Proposal>,
    persist: bool,
    inference_timeout_seconds: Option<u64>,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let budget = eefn::inference_budget::InferenceBudget::new(inference_timeout_seconds)
        .map_err(anyhow::Error::msg)?;
    let action = if persist && proposal.is_some() {
        "open-proposal"
    } else if persist {
        "open"
    } else if proposal.is_some() {
        "review-proposal"
    } else if review {
        "review"
    } else {
        "preview"
    };
    let report_type = if persist {
        "request_draft"
    } else if review {
        "request_review"
    } else {
        "request_preview"
    };
    eefn::interpretation::messages(text, &[])?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        return Ok(
            json!({"schema_version":1,"report_type":report_type,"success":false,
            "error_code":"node_not_running","execution_authorized":false,"dispatched":false,
            "error":"Start the node first. Request commands do not start a second runtime."}),
        );
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let request = eefn::request_preview::PreviewRequest {
        schema_version: 1,
        expected_node_id: file.node_id.clone(),
        request_id: uuid::Uuid::new_v4().to_string(),
        text: text.into(),
        inference_timeout_seconds,
    };
    let mut body = serde_json::to_value(&request)?;
    if let Some(proposal) = proposal {
        body["proposal"] = json!(proposal);
    }
    let exchange = async {
        let response = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?
            .post(format!("http://{address}/api/commands/requests/{action}"))
            .timeout(Duration::from_secs(budget.extend_seconds(if review {150} else {25},1))).json(&body).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(json!({"schema_version":1,"report_type":report_type,"success":false,
                "error_code":"unsupported_command","execution_authorized":false,"dispatched":false,
                "error":"This running node does not support this request command. No chat/job fallback was attempted."}));
        }
        let status = response.status();
        let report = eefn::model_manager::bounded_json(response).await?;
        if !status.is_success() || report["schema_version"] != 1 || report["report_type"] != report_type
            || report["node_id"] != file.node_id || report["request_id"] != request.request_id
            || !report["success"].is_boolean() || report["execution_authorized"] != false || report["dispatched"] != false {
            bail!("Unrecognized request-command response");
        }
        if report["success"] == true && report["interpretation_context"] != if review {"coordinator_disclosed_network"} else {"local_node"} {
            bail!("Unrecognized interpretation context; no fallback was attempted");
        }
        if review && !persist && report["success"] == true
            && (report["coordinator_acknowledged"] != true
                || report["automatically_retried"] != false || report["outcome_unknown"] != false
                || !eefn::request_preview::confirmed_review(&report["result"], &file.node_id, &request.request_id, text)) {
            bail!("Unrecognized coordinator review response");
        }
        if persist && report["success"]==true && (report["coordinator_acknowledged"]!=true
            || report["automatically_retried"]!=false || report["outcome_unknown"]!=false
            || !eefn::request_drafts::confirmed_report(&report["result"],&file.node_id,&request.request_id,None)
            || report["result"]["request_context"]["request_id"]!=request.request_id
            || report["result"]["draft"]["original_text"]!=text) {bail!("Unconfirmed durable request save")}
        if let Some(proposal) = proposal {
            if report["success"] == true && (report["interpretation_source"] != "supplied_proposal"
                || if persist {report["result"]["draft"]["proposals"][0]["proposal"]!=json!(proposal)} else {report["result"]["interpretation"]["proposal"] != json!(proposal)}) {
                bail!("Supplied proposal changed in review response");
            }
        }
        Ok::<serde_json::Value, anyhow::Error>(report)
    }.await;
    Ok(exchange.unwrap_or_else(|_|json!({"schema_version":1,"report_type":report_type,"success":false,
        "request_id":request.request_id,"error_code":if review {"review_unconfirmed"} else {"preview_unconfirmed"},"execution_authorized":false,
        "dispatched":false,"automatically_retried":false,
        "outcome_unknown":review,
        "error":if persist {"No confirmed durable review reply. Inspect jobs.find with this request ID; a review may have been saved. No execution or automatic replay was requested."} else {"No confirmed request reply. Inference/review may have run; no job or action was requested. No automatic retry."}})))
}

async fn execute_input_command(
    args: &Args,
    text: &str,
    operation_id: Option<&str>,
    inference_timeout_seconds: Option<u64>,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let budget = eefn::inference_budget::InferenceBudget::new(inference_timeout_seconds)
        .map_err(anyhow::Error::msg)?;
    eefn::interpretation::messages(text, &[])?;
    let receipt = operation_id
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    eefn::job_commands::validate_operation_id(&receipt)?;
    let failure = |code: &str, unknown: bool| {
        json!({"schema_version":1,
        "report_type":"node_input_workflow","request_id":receipt,"success":false,
        "error_code":code,"outcome_unknown":unknown,"execution_authorized":false,
        "dispatched":false,"automatically_retried":false,"coordinator_acknowledged":false,
        "note":"No confirmed input reply. Inspect jobs.find with this receipt before deciding what to do. No fallback, approval, execution or automatic retry was requested."})
    };
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        return Ok(failure("node_not_running", false));
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let body = eefn::request_preview::PreviewRequest {
        schema_version: 1,
        expected_node_id: file.node_id.clone(),
        request_id: receipt.clone(),
        text: text.into(),
        inference_timeout_seconds,
    };
    let exchange = async {
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(format!("http://{address}/api/commands/requests/input"))
            .timeout(Duration::from_secs(budget.extend_seconds(150, 2)))
            .json(&body)
            .send()
            .await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(failure("unsupported_command", false));
        }
        let status = response.status();
        let report = eefn::model_manager::bounded_json(response).await?;
        if !status.is_success()
            || !eefn::request_input::confirmed(&report, &file.node_id, &receipt, text)
        {
            bail!("Unconfirmed input workflow reply")
        }
        Ok::<serde_json::Value, anyhow::Error>(report)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| failure("local_input_reply_unconfirmed", true)))
}

async fn execute_input_policy_command(
    args: &Args,
    action: &eefn::request_input::PolicyAction,
) -> Result<serde_json::Value> {
    use eefn::request_input::{PolicyAction, PolicyCommand, PolicyRequest};
    let command = match action {
        PolicyAction::Show => PolicyCommand::Show,
        PolicyAction::Set {
            prepare_on_input,
            resolve_on_answer,
            network_interpreter,
        } => PolicyCommand::Set {
            prepare_on_input: *prepare_on_input,
            resolve_on_answer: *resolve_on_answer,
            network_interpreter: *network_interpreter,
        },
    };
    let lock = eefn::setup::instance_lock(&args.config)?;
    let file = load_file(&args.config)?;
    if file.node_id.is_empty() {
        bail!("No saved node identity; configure the node first")
    }
    let request = PolicyRequest {
        schema_version: 1,
        expected_node_id: file.node_id.clone(),
        command,
    };
    if lock.is_some() {
        return NodeService::new(args.config.clone(), file.node_id).input_policy_command(request);
    }
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(format!("http://{address}/api/commands/requests/workflow"))
        .timeout(Duration::from_secs(15))
        .json(&request)
        .send()
        .await?;
    let ok = response.status().is_success();
    let report = eefn::model_manager::bounded_json(response).await?;
    let agrees = match action {
        PolicyAction::Show => true,
        PolicyAction::Set {
            prepare_on_input,
            resolve_on_answer,
            network_interpreter,
        } => {
            prepare_on_input.is_none_or(|p| report["saved_policy"]["prepare_on_input"] == p)
                && resolve_on_answer
                    .is_none_or(|p| report["saved_policy"]["resolve_on_answer"] == p)
                && network_interpreter
                    .is_none_or(|p| report["saved_policy"]["network_interpreter"] == p)
        }
    };
    if !ok || !agrees || !eefn::request_input::confirmed_policy(&report, &file.node_id) {
        bail!("Unconfirmed input policy reply; inspect saved/applied policy before retrying")
    }
    Ok(report)
}

async fn execute_response_command(
    args: &Args,
    command: eefn::request_response::RespondCommand,
    inference_timeout_seconds: Option<u64>,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let budget = eefn::inference_budget::InferenceBudget::new(inference_timeout_seconds)
        .map_err(anyhow::Error::msg)?;
    command.validate()?;
    let failure = |code: &str, unknown: bool| {
        json!({"schema_version":1,"report_type":"node_answer_workflow","command":command,
        "success":false,"error_code":code,"outcome_unknown":unknown,"coordinator_acknowledged":false,
        "execution_authorized":false,"dispatched":false,"automatically_retried":false,
        "note":"No confirmed response workflow reply. Inspect this job and preserve the entire response command before deciding what to do. No fallback, approval, execution or automatic retry was requested."})
    };
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        return Ok(failure("node_not_running", false));
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let exchange = async {
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(format!("http://{address}/api/commands/requests/respond"))
            .timeout(Duration::from_secs(budget.extend_seconds(195, 2)))
            .json(&eefn::request_response::RespondRequest {
                schema_version: 1,
                expected_node_id: file.node_id.clone(),
                command: command.clone(),
                inference_timeout_seconds,
            })
            .send()
            .await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(failure("unsupported_command", false));
        }
        let status = response.status();
        let report = eefn::model_manager::bounded_json(response).await?;
        if !status.is_success()
            || !eefn::request_response::confirmed(&report, &file.node_id, &command)
        {
            bail!("Unconfirmed response workflow reply")
        }
        Ok::<serde_json::Value, anyhow::Error>(report)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| failure("local_answer_reply_unconfirmed", true)))
}

async fn execute_draft_command(
    args: &Args,
    command: eefn::request_drafts::DraftCommand,
) -> Result<serde_json::Value> {
    use serde_json::json;
    command.submission()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; draft commands do not launch another runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let request_id = uuid::Uuid::new_v4().to_string();
    let result=async {
        let response=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?
            .post(format!("http://{address}/api/commands/requests/drafts")).timeout(Duration::from_secs(150))
            .json(&json!({"schema_version":1,"expected_node_id":file.node_id,"request_id":request_id,"command":command})).send().await?;
        if response.status()==reqwest::StatusCode::NOT_FOUND {bail!("Draft commands unavailable; no fallback or replay")}
        let ok=response.status().is_success();let value=eefn::model_manager::bounded_json(response).await?;
        if !ok || value["schema_version"]!=1 || value["report_type"]!="request_draft" || value["node_id"]!=file.node_id
            || value["request_id"]!=request_id || !value["success"].is_boolean() || value["execution_authorized"]!=false
            || value["dispatched"]!=false || value["automatically_retried"]!=false {bail!("Unrecognized draft reply")}
        if value["success"]==true && (value["coordinator_acknowledged"]!=true || value["outcome_unknown"]!=false
            || !eefn::request_drafts::confirmed_command(&value["result"],&file.node_id,&request_id,&command)) {bail!("Unconfirmed draft result")}
        Ok::<_,anyhow::Error>(value)
    }.await;
    Ok(result.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"request_draft","node_id":file.node_id,"request_id":request_id,
        "success":false,"execution_authorized":false,"dispatched":false,"automatically_retried":false,"coordinator_acknowledged":false,
        "outcome_unknown":command.mutates(),"error_code":"draft_unconfirmed",
        "error":"No confirmed draft reply. Inspect the draft/jobs.find before retrying. No fallback or automatic replay."})))
}
async fn execute_node_planning_command(
    args: &Args,
    command: eefn::request_planning::PlanningCommand,
) -> Result<serde_json::Value> {
    use serde_json::json;
    command.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; planning never launches another runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let receipt = match &command {
        eefn::request_planning::PlanningCommand::Compile { operation_id, .. } => {
            operation_id.clone()
        }
        _ => uuid::Uuid::new_v4().to_string(),
    };
    let exchange=async {
        let response=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?
            .post(format!("http://{address}/api/commands/requests/planning")).timeout(Duration::from_secs(150))
            .json(&json!({"schema_version":1,"expected_node_id":file.node_id,"request_id":receipt,"command":command})).send().await?;
        let ok=response.status().is_success();
        let value=eefn::model_manager::bounded_json(response).await?;
        if !ok || value["schema_version"]!=1 || value["report_type"]!="node_request_planning" || value["node_id"]!=file.node_id
            || value["request_id"]!=receipt || value["command"]!=json!(command) || !value["success"].is_boolean()
            || value["execution_authorized"]!=false || value["dispatched"]!=false || value["automatically_retried"]!=false
            || (value["success"]==true && (value["coordinator_acknowledged"]!=true || value["outcome_unknown"]!=false
                || !eefn::request_planning::confirmed(&value["result"],&file.node_id,&receipt,&command))) {bail!("Unconfirmed node planning reply")}
        Ok::<_,anyhow::Error>(value)
    }.await;
    Ok(exchange.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"node_request_planning","node_id":file.node_id,
        "request_id":receipt,"command":command,"success":false,"coordinator_acknowledged":false,"outcome_unknown":command.mutates(),
        "execution_authorized":false,"dispatched":false,"automatically_retried":false,"error_code":"planning_unconfirmed",
        "note":"Inspect the retained plan before reusing the exact compile receipt; no fallback, approval or automatic replay."})))
}
async fn execute_resolution_command(
    args: &Args,
    command: eefn::request_resolution::ResolveCommand,
    inference_timeout_seconds: Option<u64>,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let budget = eefn::inference_budget::InferenceBudget::new(inference_timeout_seconds)
        .map_err(anyhow::Error::msg)?;
    command.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; resolution never launches another runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let mut body = json!({"schema_version":1,"expected_node_id":file.node_id,"command":command});
    if let Some(seconds) = inference_timeout_seconds {
        body["inference_timeout_seconds"] = json!(seconds);
    }
    let exchange = async {
        let response = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?
            .post(format!("http://{address}/api/commands/requests/resolve"))
            .timeout(Duration::from_secs(budget.extend_seconds(65,1)))
            .json(&body).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(json!({"schema_version":1,"report_type":"request_resolution","success":false,
                "command":command,"error_code":"unsupported_command","execution_authorized":false,"dispatched":false,
                "automatically_retried":false,"note":"Running node does not support resolution. No file, chat, inference or job fallback was attempted."}));
        }
        let ok = response.status().is_success();
        let value = eefn::model_manager::bounded_json(response).await?;
        if !ok || value["schema_version"] != 1 || value["report_type"] != "request_resolution"
            || value["node_id"] != file.node_id || value["command"] != json!(command)
            || !value["success"].is_boolean() || value["execution_authorized"] != false
            || value["dispatched"] != false || value["automatically_retried"] != false
            || (value["success"] == true && !eefn::request_resolution::confirmed(&value, &file.node_id, &command))
        {bail!("Unrecognized resolution response")}
        Ok::<_,anyhow::Error>(value)
    }.await;
    Ok(exchange.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"request_resolution","success":false,
        "node_id":file.node_id,"command":command,"error_code":"resolution_unconfirmed","outcome_unknown":true,
        "execution_authorized":false,"dispatched":false,"automatically_retried":false,
        "note":"No confirmed resolution reply. Inspect the draft or repeat the same operation ID to inspect a retained resolution; no automatic inference or save replay. No execution was requested."})))
}
async fn execute_preparation_command(
    args: &Args,
    command: eefn::request_preparation::PrepareCommand,
    inference_timeout_seconds: Option<u64>,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let budget = eefn::inference_budget::InferenceBudget::new(inference_timeout_seconds)
        .map_err(anyhow::Error::msg)?;
    command.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; preparation never launches another runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let mut body = json!({"schema_version":1,"expected_node_id":file.node_id,"command":command});
    if let Some(seconds) = inference_timeout_seconds {
        body["inference_timeout_seconds"] = json!(seconds);
    }
    let exchange = async {
        let response = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?
            .post(format!("http://{address}/api/commands/requests/prepare")).timeout(Duration::from_secs(budget.extend_seconds(70,1)))
            .json(&body).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(json!({"schema_version":1,"report_type":"request_preparation","node_id":file.node_id,
                "command":command,"success":false,"outcome_unknown":false,"error_code":"unsupported_command",
                "execution_authorized":false,"dispatched":false,"automatically_retried":false,
                "note":"The running node does not support preparation. No inference, chat, file or job fallback was attempted."}));
        }
        let ok = response.status().is_success();
        let value = eefn::model_manager::bounded_json(response).await?;
        if !ok || value["schema_version"] != 1 || value["report_type"] != "request_preparation"
            || value["node_id"] != file.node_id || value["command"] != json!(command)
            || !value["success"].is_boolean() || value["execution_authorized"] != false
            || value["dispatched"] != false || value["automatically_retried"] != false
            || (value["success"] == true && !eefn::request_preparation::confirmed(&value, &file.node_id, &command)) {
            bail!("Unrecognized preparation response")
        }
        Ok::<_,anyhow::Error>(value)
    }.await;
    Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"request_preparation","node_id":file.node_id,
        "command":command,"success":false,"outcome_unknown":true,"error_code":"preparation_unconfirmed",
        "execution_authorized":false,"dispatched":false,"automatically_retried":false,
        "note":"No confirmed preparation reply. Inspect requests plan or reuse the exact operation ID to inspect a saved receipt. No automatic inference or checkpoint retry was sent."})))
}
async fn execute_audio_command(
    args: &Args,
    command: eefn::audio_submission::AudioCommand,
) -> Result<serde_json::Value> {
    use eefn::audio_submission::{AudioRequest, confirmed_node, unavailable};
    command.validate()?;
    let file = load_file(&args.config)?;
    eefn::network::validate_remote_node_id(&file.node_id)?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        return Ok(unavailable(&file.node_id, command, false));
    }
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let exchange = async {
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(format!("http://{address}/api/commands/requests/audio"))
            .timeout(Duration::from_secs(150))
            .json(&AudioRequest {
                schema_version: 1,
                expected_node_id: file.node_id.clone(),
                command: command.clone(),
            })
            .send()
            .await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(unavailable(&file.node_id, command.clone(), false));
        }
        let ok = response.status().is_success();
        let value = eefn::model_manager::bounded_json(response).await?;
        if !ok || !confirmed_node(&value, &file.node_id, &command) {
            bail!("Unconfirmed typed audio submission reply")
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| unavailable(&file.node_id, command, true)))
}

async fn execute_camera_command(
    args: &Args,
    command: eefn::camera_submission::CameraCommand,
) -> Result<serde_json::Value> {
    use eefn::camera_submission::{CameraRequest, confirmed_node, unavailable};
    command.validate()?;
    let file = load_file(&args.config)?;
    eefn::network::validate_remote_node_id(&file.node_id)?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        return Ok(unavailable(&file.node_id, command, false));
    }
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let exchange = async {
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(format!("http://{address}/api/commands/requests/camera"))
            .timeout(Duration::from_secs(150))
            .json(&CameraRequest {
                schema_version: 1,
                expected_node_id: file.node_id.clone(),
                command: command.clone(),
            })
            .send()
            .await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(unavailable(&file.node_id, command.clone(), false));
        }
        let ok = response.status().is_success();
        let value = eefn::model_manager::bounded_json(response).await?;
        if !ok || !confirmed_node(&value, &file.node_id, &command) {
            bail!("Unconfirmed camera submission reply");
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| unavailable(&file.node_id, command, true)))
}

async fn execute_microphone_command(
    args: &Args,
    command: eefn::microphone_submission::MicrophoneCommand,
) -> Result<serde_json::Value> {
    use eefn::microphone_submission::{MicrophoneRequest, confirmed_node, unavailable};
    command.validate()?;
    let file = load_file(&args.config)?;
    eefn::network::validate_remote_node_id(&file.node_id)?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        return Ok(unavailable(&file.node_id, command, false));
    }
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let exchange = async {
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(format!("http://{address}/api/commands/requests/microphone"))
            .timeout(Duration::from_secs(150))
            .json(&MicrophoneRequest {
                schema_version: 1,
                expected_node_id: file.node_id.clone(),
                command: command.clone(),
            })
            .send()
            .await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(unavailable(&file.node_id, command.clone(), false));
        }
        let ok = response.status().is_success();
        let value = eefn::model_manager::bounded_json(response).await?;
        if !ok || !confirmed_node(&value, &file.node_id, &command) {
            bail!("Unconfirmed microphone submission reply")
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| unavailable(&file.node_id, command, true)))
}

async fn execute_interpret_saved(
    args: &Args,
    command: eefn::request_interpretation::Command,
) -> Result<serde_json::Value> {
    command.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; interpretation never launches a runtime");
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let budget = eefn::inference_budget::InferenceBudget::new(command.inference_timeout_seconds)
        .map_err(|_| anyhow::anyhow!("Invalid interpretation timeout"))?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(budget.extend_seconds(90, 1)))
        .build()?;
    let runtime =
        eefn::credential_pairing::wait_for_runtime(&client, address, &file.node_id).await?;
    let request = eefn::request_interpretation::Request {
        schema_version: 1,
        expected_node_id: file.node_id,
        expected_runtime_id: runtime,
        command,
    };
    request.validate()?;
    let exchange = async {
        let response = client
            .post(format!(
                "http://{address}/api/commands/requests/interpret-saved"
            ))
            .json(&request)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Saved interpretation API refused or unavailable");
        }
        let value = eefn::model_manager::bounded_json(response).await?;
        if !eefn::saved_input::confirmed(&value, &request) {
            bail!("Saved interpretation reply was not confirmed");
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| eefn::saved_input::unconfirmed(&request)))
}

async fn execute_network_interpreter(
    args: &Args,
    command: eefn::interpreter_command::Command,
) -> Result<serde_json::Value> {
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; interpreter commands never launch another runtime")
    }
    let file = load_file(&args.config)?;
    command.validate(&file.node_id)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(150))
        .build()?;
    let runtime =
        eefn::credential_pairing::wait_for_runtime(&client, address, &file.node_id).await?;
    let request = eefn::interpreter_command::Request {
        schema_version: 1,
        expected_node_id: file.node_id,
        expected_runtime_id: runtime,
        command,
    };
    request.validate()?;
    let exchange = async {
        let response = client
            .post(format!(
                "http://{address}/api/commands/requests/interpreter"
            ))
            .json(&request)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Network interpreter command API refused or unavailable")
        }
        let value = eefn::model_manager::bounded_json(response).await?;
        if !eefn::interpreter_command::confirmed_node(&value, &request) {
            bail!("Network interpreter command reply was not confirmed")
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| eefn::interpreter_command::unconfirmed(&request)))
}

async fn execute_interpreter_recovery(
    args: &Args,
    command: eefn::interpreter_recovery_command::Command,
) -> Result<serde_json::Value> {
    command.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; interpreter recovery never launches a runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(150))
        .build()?;
    let runtime =
        eefn::credential_pairing::wait_for_runtime(&client, address, &file.node_id).await?;
    let request = eefn::interpreter_recovery_command::Request {
        schema_version: 1,
        expected_node_id: file.node_id,
        expected_runtime_id: runtime,
        command,
    };
    request.validate()?;
    let exchange = async {
        let response = client
            .post(format!(
                "http://{address}/api/commands/requests/interpreter-recovery"
            ))
            .json(&request)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Interpreter recovery API refused or unavailable")
        }
        let value = eefn::model_manager::bounded_json(response).await?;
        if !eefn::interpreter_recovery_command::confirmed_node(&value, &request) {
            bail!("Interpreter recovery reply unconfirmed")
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| eefn::interpreter_recovery_command::unconfirmed(&request)))
}

async fn execute_save_input(
    args: &Args,
    command: eefn::request_intent::Command,
) -> Result<serde_json::Value> {
    command.input()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; saving input never launches a runtime");
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()?;
    let runtime =
        eefn::credential_pairing::wait_for_runtime(&client, address, &file.node_id).await?;
    let request = eefn::request_intent::Request {
        schema_version: 1,
        expected_node_id: file.node_id,
        expected_runtime_id: runtime,
        command,
    };
    request.validate()?;
    let exchange = async {
        let response = client
            .post(format!("http://{address}/api/commands/requests/save-input"))
            .json(&request)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Input save API refused or unavailable");
        }
        let value = eefn::model_manager::bounded_json(response).await?;
        if !eefn::request_intent::confirmed(&value, &request) {
            bail!("Unconfirmed input save reply");
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| eefn::request_intent::unconfirmed(&request)))
}

async fn execute_concrete_command(
    args: &Args,
    command: eefn::request_submission::ConcreteCommand,
) -> Result<serde_json::Value> {
    use serde_json::json;
    command.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; submission never launches a runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let exchange=async {
        let response=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?
            .post(format!("http://{address}/api/commands/requests/submit")).timeout(Duration::from_secs(150))
            .json(&json!({"schema_version":1,"expected_node_id":file.node_id,"command":command})).send().await?;
        if response.status()==reqwest::StatusCode::NOT_FOUND {
            return Ok(json!({"schema_version":1,"report_type":"node_concrete_request","node_id":file.node_id,"command":command,
                "success":false,"outcome_unknown":false,"execution_authorized":false,"dispatched":false,"automatically_retried":false,
                "error_code":"unsupported_command","note":"Running node does not support explicit submission. No legacy job, chat or inference fallback was attempted."}));
        }
        let ok=response.status().is_success();let value=eefn::model_manager::bounded_json(response).await?;
        if !ok || value["schema_version"]!=1 || value["report_type"]!="node_concrete_request" || value["node_id"]!=file.node_id
            || value["command"]!=json!(command) || !value["success"].is_boolean() || value["execution_authorized"]!=false
            || value["dispatched"]!=false || value["automatically_retried"]!=false
            || (value["success"]==true && !eefn::request_submission::confirmed(&value["result"],&file.node_id,&command)) {
            bail!("Unrecognized concrete submission response")
        }
        Ok::<_,anyhow::Error>(value)
    }.await;
    Ok(exchange.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"node_concrete_request","node_id":file.node_id,"command":command,
        "success":false,"outcome_unknown":true,"execution_authorized":false,"dispatched":false,"automatically_retried":false,
        "error_code":"concrete_unconfirmed","note":"No confirmed reply. Inspect jobs find with this operation ID, then requests plan; no automatic replay or legacy fallback."})))
}

async fn execute_recovery_command(
    args: &Args,
    command: eefn::request_recovery::RecoverCommand,
) -> Result<serde_json::Value> {
    use serde_json::json;
    command.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; recovery never launches another runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let exchange = async {
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(format!(
                "http://{address}/api/commands/requests/recover-result"
            ))
            .timeout(Duration::from_secs(25))
            .json(&json!({"schema_version":1,"expected_node_id":file.node_id,"command":command}))
            .send()
            .await?;
        let ok = response.status().is_success();
        let value = eefn::model_manager::bounded_json(response).await?;
        if !ok || !eefn::request_recovery::confirmed_node(&value, &command, &file.node_id) {
            bail!("Unrecognized recovery reply")
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"request_recovery","node_id":file.node_id,
        "command":command,"success":false,"coordinator_acknowledged":false,"outcome_unknown":true,
        "execution_requested":false,"automatically_retried":false,"remote_stop_confirmed":false,
        "error_code":"recovery_unconfirmed","note":"No confirmed reply. Inspect the request and reuse only this exact receipt; no replay, continuation or fallback."})))
}
async fn execute_abandonment_command(
    args: &Args,
    command: eefn::request_abandon::AbandonCommand,
) -> Result<serde_json::Value> {
    use serde_json::json;
    command.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; abandonment commands never launch another runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let exchange = async {
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(format!("http://{address}/api/commands/requests/abandon"))
            .timeout(Duration::from_secs(150))
            .json(&json!({"schema_version":1,"expected_node_id":file.node_id,"command":command}))
            .send()
            .await?;
        let ok = response.status().is_success();
        let value = eefn::model_manager::bounded_json(response).await?;
        if !ok
            || value["schema_version"] != 1
            || value["report_type"] != "request_abandonment"
            || value["node_id"] != file.node_id
            || value["id"] != command.id
            || value["operation_id"] != command.operation_id
            || !value["success"].is_boolean()
            || value["execution_requested"] != false
            || value["automatically_retried"] != false
            || value["remote_stop_confirmed"] != false
            || value["remote_effects_unknown"] != true
        {
            bail!("Unrecognized abandonment report")
        }
        if value["success"] == true
            && (value["coordinator_acknowledged"] != true
                || value["outcome_unknown"] != false
                || !eefn::request_abandon::confirmed(
                    &value["result"],
                    &command,
                    eefn::request_abandon::AbandonActor::OriginNode,
                    Some(&file.node_id),
                    None,
                ))
        {
            bail!("Unconfirmed abandonment receipt")
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"request_abandonment","success":false,"node_id":file.node_id,
        "id":command.id,"operation_id":command.operation_id,"coordinator_acknowledged":false,"outcome_unknown":true,
        "execution_requested":false,"automatically_retried":false,"remote_stop_confirmed":false,"remote_effects_unknown":true,
        "error_code":"abandonment_unconfirmed","note":"Inspect retained state and reuse only this exact receipt; no fallback, stop or retry authorized."})))
}
async fn execute_request_receipt_command(
    args: &Args,
    command: eefn::request_receipt::ReceiptCommand,
    query: eefn::request_receipt::QueryKind,
) -> Result<serde_json::Value> {
    use serde_json::json;
    command.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; receipt commands never launch another runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let request_id = uuid::Uuid::new_v4().to_string();
    let path = query.path();
    let report_type = query.report_type();
    let error_code = query.error_code();
    let exchange = async {
        let response = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?
            .post(format!("http://{address}/api/commands/requests/{path}")).timeout(Duration::from_secs(25))
            .json(&json!({"schema_version":1,"expected_node_id":file.node_id,"request_id":request_id,"command":command})).send().await?;
        let ok = response.status().is_success();
        let value = eefn::model_manager::bounded_json(response).await?;
        if !ok || !query.confirmed_node(&value,&command,&file.node_id,&request_id) { bail!("Unconfirmed evidence inspection") }
        Ok::<_,anyhow::Error>(value)
    }.await;
    if query == eefn::request_receipt::QueryKind::Stop {
        return Ok(exchange.unwrap_or_else(|_| {
            eefn::request_stop_receipt::unavailable(&file.node_id, &request_id, &command)
        }));
    }
    Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":report_type,"node_id":file.node_id,"request_id":request_id,
        "id":command.id,"grant_id":command.grant_id,"success":false,"execution_requested":false,"automatically_retried":false,"reconciled":false,
        "error_code":error_code,"note":"Inspection unconfirmed; no fallback, job change or recovery performed. Missing evidence does not prove no effects."})))
}
async fn execute_reviewed_command(
    args: &Args,
    command: eefn::request_execution::ExecuteCommand,
) -> Result<serde_json::Value> {
    use serde_json::json;
    command.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; execution commands never launch another runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let exchange = async {
        let response = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()?
            .post(format!("http://{address}/api/commands/requests/execute"))
            .timeout(Duration::from_secs(150))
            .json(&json!({"schema_version":1,"expected_node_id":file.node_id,"command":command}))
            .send()
            .await?;
        let ok = response.status().is_success();
        let value = eefn::model_manager::bounded_json(response).await?;
        if !ok
            || value["schema_version"] != 1
            || value["report_type"] != "request_execution"
            || value["node_id"] != file.node_id
            || value["id"] != command.id
            || value["operation_id"] != command.operation_id
            || value["automatically_retried"] != false
            || !value["success"].is_boolean()
        {
            bail!("Unrecognized execution report")
        }
        if value["success"] == true
            && (value["coordinator_acknowledged"] != true
                || value["outcome_unknown"] != false
                || !eefn::request_execution::confirmed(
                    &value["result"],
                    &command,
                    Some(&file.node_id),
                    None,
                ))
        {
            bail!("Unconfirmed coordinator execution receipt")
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"request_execution","success":false,"node_id":file.node_id,
        "id":command.id,"operation_id":command.operation_id,"coordinator_acknowledged":false,"outcome_unknown":true,"automatically_retried":false,
        "error_code":"execution_unconfirmed","note":"Inspect jobs/request draft before retrying. No fallback, replay or renewal."})))
}

async fn execute_download_command(
    args: &Args,
    command: eefn::model_downloads::DownloadCommand,
) -> Result<serde_json::Value> {
    use serde_json::json;
    command.validate()?;
    let operation_id = command.operation_id().map(str::to_owned);
    let mutating = command.mutating();
    // A short-lived CLI must never own a transfer or launch a second node.
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        return Ok(
            json!({"schema_version":1,"report_type":"model_download","success":false,
            "operation_id":operation_id,"error_code":"node_not_running","request_sent":false,
            "error":"Start the node first. Download commands do not launch another node."}),
        );
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let request = eefn::model_downloads::DownloadRequest {
        schema_version: 1,
        expected_node_id: file.node_id.clone(),
        command,
    };
    let exchange = async {
        let response = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?
            .post(format!("http://{address}/api/commands/model-downloads"))
            .timeout(Duration::from_secs(15)).json(&request).send().await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(json!({"schema_version":1,"report_type":"model_download","success":false,
                "operation_id":operation_id,"error_code":"unsupported_command","error":"This running node does not support download commands. Upgrade it explicitly; no legacy action was retried."}));
        }
        let report = eefn::model_manager::bounded_json(response).await?;
        if !status.is_success() || report["schema_version"] != 1 || report["report_type"] != "model_download"
            || report["node_id"] != file.node_id || report["operation_id"] != json!(operation_id)
            || !report["success"].is_boolean() {
            bail!("Unrecognized download-command response");
        }
        Ok::<serde_json::Value, anyhow::Error>(report)
    }.await;
    Ok(match exchange {
        Ok(report) => report,
        Err(_) => {
            json!({"schema_version":1,"report_type":"model_download","success":false,"node_id":file.node_id,
            "operation_id":operation_id,"error_code":if mutating {"outcome_unknown"} else {"inspection_failed"},
            "outcome_unknown":mutating,"automatically_retried":false,
            "error":"No confirmed command reply. Inspect download-status with this receipt before deciding whether to retry. Only the latest in-memory transfer is retained."})
        }
    })
}

async fn execute_principal_command(
    args: &Args,
    action: &eefn::principal::PrincipalAction,
) -> Result<serde_json::Value> {
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; principal commands never launch a runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let (method, path, body) = action.local_call(&file.node_id)?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let request = if method == "GET" {
        client.get(format!("http://{address}{path}"))
    } else {
        client.post(format!("http://{address}{path}")).json(&body)
    };
    let response = request.timeout(Duration::from_secs(30)).send().await?;
    let ok = response.status().is_success();
    let value = eefn::model_manager::bounded_json(response).await?;
    if !ok {
        bail!(
            "{}",
            value["error"]
                .as_str()
                .unwrap_or("principal command refused")
        )
    }
    Ok(value)
}

async fn execute_connection_command(
    args: &Args,
    action: &eefn::connection_commands::ConnectionAction,
) -> Result<serde_json::Value> {
    if let eefn::connection_commands::ConnectionAction::Join {
        code,
        code_file,
        replace,
    } = action
    {
        return execute_join(args, code.as_deref(), code_file.as_deref(), *replace).await;
    }
    let Some(command) = action.command() else {
        return execute_stdin_pairing(args).await;
    };
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("node is not running; connection controls do not launch another node")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(format!("http://{address}/api/commands/connection"))
        .timeout(Duration::from_secs(15))
        .json(&eefn::connection_commands::ConnectionRequest {
            schema_version: 1,
            expected_node_id: file.node_id,
            command,
        })
        .send()
        .await
        .context("Connection command reply unavailable; inspect status before retrying")?;
    let ok = response.status().is_success();
    let value = eefn::model_manager::bounded_json(response).await?;
    if !ok {
        bail!(
            "{}",
            value["error"]
                .as_str()
                .unwrap_or("connection command unavailable; update the node")
        )
    }
    Ok(value)
}

/// Input adapter only. A detached bounded reader allows a stalled pipe to time
/// out without keeping Tokio's blocking pool (and this CLI process) alive.
async fn private_stdin_code(limit: usize) -> Result<String> {
    use std::io::{IsTerminal, Read};
    if std::io::stdin().is_terminal() {
        bail!("pair-stdin requires piped private input, not an interactive terminal")
    }
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let input = std::io::stdin()
            .lock()
            .take(eefn::credential_pairing::MAX_INPUT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| anyhow::anyhow!("private pairing input could not be read"))
            .and_then(|_| eefn::credential_pairing::input_code_within(&bytes, limit));
        let _ = sender.send(input);
    });
    tokio::time::timeout(Duration::from_secs(15), receiver)
        .await
        .map_err(|_| {
            anyhow::anyhow!("private pairing input timed out; no pairing command was sent")
        })?
        .map_err(|_| anyhow::anyhow!("private pairing input unavailable"))?
}

/// Read an invite someone pastes at the prompt.
async fn pasted_invite() -> Result<String> {
    use std::io::{BufRead, Read};
    eprintln!("Paste the invite, then press Enter:");
    let (sender, receiver) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let read = std::io::stdin()
            .lock()
            .take(2 * eefn::invites::MAX_CODE_BYTES as u64)
            .read_line(&mut line);
        let _ = sender.send(read.map(|_| line));
    });
    Ok(receiver.await.context("the invite could not be read")??)
}

async fn execute_join(
    args: &Args,
    code: Option<&str>,
    code_file: Option<&Path>,
    replace: bool,
) -> Result<serde_json::Value> {
    use std::io::{IsTerminal, Read};
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the eef node first; joining never launches one")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let limit = 2 * eefn::invites::MAX_CODE_BYTES;
    let code = match (code, code_file) {
        (Some(code), _) => code.to_owned(),
        (None, Some(path)) => {
            let mut bytes = Vec::new();
            std::fs::File::open(path)?
                .take(eefn::credential_pairing::MAX_INPUT_BYTES as u64 + 1)
                .read_to_end(&mut bytes)?;
            eefn::credential_pairing::input_code_within(&bytes, limit)?
        }
        (None, None) if std::io::stdin().is_terminal() => pasted_invite().await?,
        (None, None) => private_stdin_code(limit).await?,
    };
    eefn::invites::Invitation::parse(&code)?;
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(format!("http://{address}/api/commands/connection/join"))
        // Every address in the invite may be tried twice.
        .timeout(Duration::from_secs(300))
        .json(&eefn::invites::JoinCommand {
            schema_version: 1,
            expected_node_id: file.node_id,
            code,
            replace,
        })
        .send()
        .await
        .context("No answer from this eef node; the same invite can be used again")?;
    let ok = response.status().is_success();
    let value = eefn::model_manager::bounded_json(response).await?;
    if !ok || value["report_type"] != "node_joined" {
        bail!(
            "{}",
            value["error"]
                .as_str()
                .unwrap_or("joining is not available; update this eef node")
        )
    }
    Ok(value)
}

async fn execute_stdin_pairing(args: &Args) -> Result<serde_json::Value> {
    use eefn::credential_pairing::PairRequest;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start the node first; pairing never launches another runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let code = private_stdin_code(eefn::credential_pairing::MAX_CODE_BYTES).await?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    let runtime =
        eefn::credential_pairing::wait_for_runtime(&client, address, &file.node_id).await?;
    let request = PairRequest {
        schema_version: 1,
        expected_node_id: file.node_id,
        expected_runtime_id: runtime,
        request_id: uuid::Uuid::new_v4().to_string(),
        code,
    };
    request.validate()?;
    let response = client
        .post(format!("http://{address}/api/commands/connection/pair"))
        .json(&request)
        .send()
        .await;
    let value = match response {
        Ok(response) if response.status() == reqwest::StatusCode::NOT_FOUND => {
            request.failure("unsupported_command", false)
        }
        Ok(response) if response.status().is_success() => {
            match eefn::model_manager::bounded_json(response).await {
                Ok(value) if eefn::credential_pairing::confirmed(&value, &request) => value,
                _ => request.failure("local_pairing_reply_unconfirmed", true),
            }
        }
        // An error is not a rollback guarantee. Do not expose arbitrary body text,
        // which may contain the private code, or try the legacy file/save adapter.
        _ => request.failure("local_pairing_reply_unconfirmed", true),
    };
    Ok(value)
}

async fn execute_job_command(
    args: &Args,
    command: &eefn::job_commands::JobCommand,
) -> Result<serde_json::Value> {
    use serde_json::json;
    command.submission()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("node is not running; job commands do not launch a node or a second connection")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let request = eefn::job_commands::JobRequest {
        schema_version: 1,
        expected_node_id: file.node_id.clone(),
        operation_id: Some(match command {
            eefn::job_commands::JobCommand::RequestText {
                operation_id: Some(id),
                ..
            } => id.clone(),
            _ => uuid::Uuid::new_v4().to_string(),
        }),
        command: command.clone(),
    };
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(format!("http://{address}/api/commands/jobs"))
        .timeout(Duration::from_secs(125))
        .json(&request)
        .send()
        .await;
    if let Ok(response) = response {
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            bail!("running node does not support typed job commands; update the node first")
        }
        let ok = response.status().is_success();
        if let Ok(value) = eefn::model_manager::bounded_json(response).await {
            if ok
                && value["schema_version"] == 1
                && value["report_type"] == "node_job_command"
                && value["node_id"] == file.node_id
                && value["operation_id"].as_str() == request.operation_id.as_deref()
            {
                return Ok(value);
            }
        }
    }
    Ok(
        json!({"schema_version":1,"success":false,"node_id":file.node_id,
        "report_type":"node_job_command","operation_id":request.operation_id,
        "error_code":"local_job_reply_unconfirmed","acknowledged":false,"outcome_unknown":command.mutates(),
        "note":"No valid local job reply. For creation, use jobs find --operation-id with this receipt, then inspect job status. No automatic resubmission was sent; no match is not proof that work was never accepted."}),
    )
}

async fn execute_restart(args: &Args, wait_seconds: u64) -> Result<serde_json::Value> {
    use serde_json::json;
    if wait_seconds > 60 {
        bail!("wait_seconds must be 0-60")
    }
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("node is not running; restart does not launch a stopped node")
    }
    let file = load_file(&args.config)?;
    let node_id = file.node_id;
    let local = file.dashboard.unwrap_or_default();
    let address = || {
        eefn::local_commands::endpoint(
            &args.config,
            &node_id,
            &local.host,
            local.port,
            local.enabled,
        )
    };
    let http = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()?;
    let diagnostics = async || -> Result<(uuid::Uuid, serde_json::Value)> {
        let response = http
            .get(format!("http://{}/api/diagnostics", address()?))
            .send()
            .await?
            .error_for_status()?;
        let value = eefn::model_manager::bounded_json(response).await?;
        let runtime = eefn::local_commands::observed_runtime_id(&value, &node_id)?;
        Ok((runtime, value))
    };
    let (previous, _) = diagnostics().await?;
    let request = eefn::local_commands::RestartRequest {
        schema_version: 1,
        expected_node_id: node_id.clone(),
        expected_runtime_id: Some(previous.to_string()),
    };
    let mut result = json!({"schema_version":1,"success":false,"report_type":"local_node_restart","node_id":node_id,
        "operation_id":uuid::Uuid::new_v4().to_string(),"previous_runtime_id":previous.to_string(),"restart_requested":true,"acknowledged":false,"completed":false,"outcome_unknown":false});
    let reply = http
        .post(format!("http://{}/api/commands/restart", address()?))
        .json(&request)
        .send()
        .await;
    match reply {
        Ok(response) if response.status().is_client_error() => {
            result["error_code"] = json!("restart_rejected");
            result["note"] =
                json!("Node rejected restart or does not support this command. No retry was sent.");
            return Ok(result);
        }
        Ok(response) if response.status().is_success() => {
            if let Ok(value) = eefn::model_manager::bounded_json(response).await {
                if eefn::local_commands::restart_acknowledged(&value, &request) {
                    result["acknowledged"] = json!(true);
                }
            }
        }
        _ => {}
    }
    if wait_seconds == 0 && result["acknowledged"] == true {
        result["success"] = json!(true);
        result["note"] = json!("Restart acknowledged; completion was not requested or verified.");
        return Ok(result);
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_seconds);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok((runtime, current))) = tokio::time::timeout_at(deadline, diagnostics()).await {
            if previous != runtime {
                result["success"] = json!(true);
                result["completed"] = json!(true);
                result["runtime_id"] = json!(runtime.to_string());
                result["pending_restart"] = current["pending_restart"].clone();
                result["note"] = json!(
                    "Same stable node ID initialized a new runtime. Coordinator reconnection, jobs and model readiness are not verified."
                );
                return Ok(result);
            }
        }
        tokio::time::sleep_until(
            (tokio::time::Instant::now() + Duration::from_millis(250)).min(deadline),
        )
        .await;
    }
    result["error_code"] = json!("restart_unconfirmed");
    result["outcome_unknown"] = json!(true);
    result["note"] = json!(
        "Restart was not confirmed; it may still be running or may have disabled its local API. Inspect diagnostics before retrying. No automatic retry was sent."
    );
    Ok(result)
}

#[derive(Debug, Subcommand)]
enum NetworkAction {
    Show,
    /// Export a minimal connection report; does not upload anything.
    Diagnose,
    /// Inspect only peers disclosed by eef's owner; does not authorize access.
    Peers {
        #[arg(long, conflicts_with = "after")]
        node: Option<String>,
        #[arg(long)]
        after: Option<String>,
        #[arg(long, default_value_t = 32)]
        limit: usize,
    },
    Set {
        #[arg(long)]
        name: Option<String>,
        #[arg(long, conflicts_with = "clear_address")]
        advertise_address: Option<String>,
        #[arg(long)]
        clear_address: bool,
        #[arg(
            long,
            requires = "coordinator_address",
            conflicts_with = "clear_coordinator"
        )]
        coordinator_id: Option<String>,
        #[arg(
            long,
            requires = "coordinator_id",
            conflicts_with = "clear_coordinator"
        )]
        coordinator_address: Option<String>,
        #[arg(long, value_parser = ["active", "standby", "unknown"], requires = "coordinator_id")]
        coordinator_state: Option<String>,
        #[arg(long)]
        clear_coordinator: bool,
    },
}

async fn execute_permission_command(
    args: &Args,
    action: &eefn::permission_commands::PermissionAction,
) -> Result<serde_json::Value> {
    use eefn::permission_commands::{PermissionAction, PermissionCommand, PermissionRequest};
    use serde_json::json;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start this node first; permission commands do not launch a runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let mut sending_mutation = false;
    let mutation_requested = !matches!(action, PermissionAction::Show {});
    let result = async {
        let state = eefn::model_manager::bounded_json(
            client
                .get(format!("http://{address}/api/diagnostics"))
                .send()
                .await?
                .error_for_status()?,
        )
        .await?;
        if state["schema_version"] != 1
            || state["report_type"] != "node_diagnostics"
            || state["success"] != true
            || state["node_id"] != file.node_id
        {
            bail!("Unconfirmed node diagnostics")
        }
        let mut request = PermissionRequest {
            schema_version: 1,
            expected_node_id: file.node_id.clone(),
            expected_runtime_id: state["runtime_id"]
                .as_str()
                .context("Node runtime unavailable")?
                .into(),
            command: PermissionCommand::Show {},
        };
        request.validate()?;
        let url = format!("http://{address}/api/commands/permissions");
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Permission inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eefn::permission_commands::confirmed(&inspected, &request) {
            bail!("Unconfirmed permission inspection")
        }
        let (feature, enabled) = match action {
            PermissionAction::Show {} => return Ok(inspected),
            PermissionAction::Allow { feature } => (*feature, true),
            PermissionAction::Deny { feature } => (*feature, false),
        };
        request.command = PermissionCommand::Set {
            feature,
            enabled,
            expected_digest: inspected["saved_digest"]
                .as_str()
                .context("Missing permission digest")?
                .into(),
        };
        request.validate()?;
        sending_mutation = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Permission save unconfirmed")
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eefn::permission_commands::confirmed(&saved, &request) {
            bail!("Unconfirmed permission save")
        }
        Ok::<_, anyhow::Error>(saved)
    }
    .await;
    let success = result.is_ok();
    Ok(
        json!({"schema_version":1,"report_type":"local_permission_command","success":success,"node_id":file.node_id,
        "mutation_requested":mutation_requested,"sending_attempted":sending_mutation,"outcome_unknown":!success && sending_mutation,
        "result":result.ok(),"error_code":if success {None::<&str>} else {Some("permission_reply_unconfirmed")},
        "execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "note":"Inspect permissions show after uncertainty; no fallback, automatic retry, restart or workload was sent."}),
    )
}

async fn execute_local_enrollment(
    args: &Args,
    allow_coordinator_restart: bool,
) -> Result<serde_json::Value> {
    let plan = execute_setup_check(args, true).await?;
    let plan: eefn::local_setup::Report = serde_json::from_value(plan)?;
    let request = eefn::local_enrollment::Request {
        schema_version: 1,
        expected_node_id: plan.node_id,
        expected_runtime_id: plan.runtime_id,
        request_id: uuid::Uuid::new_v4().to_string(),
        expected_coordinator_runtime_id: plan
            .coordinator_runtime_id
            .context("Local coordinator not available; no enrollment command was sent")?,
        expected_fingerprint: plan.coordinator_fingerprint,
        allow_coordinator_restart,
    };
    request.validate()?;
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &request.expected_node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(75))
        .build()?;
    let response = client
        .post(format!("http://{address}/api/commands/setup/enroll"))
        .json(&request)
        .send()
        .await;
    if let Ok(response) = response {
        if response.status().is_success() {
            if let Ok(value) = eefn::model_manager::bounded_json(response).await {
                if eefn::local_enrollment::confirmed(&value, &request) {
                    return Ok(value);
                }
            }
        }
    }
    Ok(serde_json::to_value(eefn::local_enrollment::Report::lost(
        &request,
    ))?)
}

async fn setup_check_target(
    args: &Args,
) -> Result<(
    reqwest::Client,
    std::net::SocketAddr,
    eefn::setup_check::CheckRequest,
)> {
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start this node first; setup inspection never launches a node")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()?;
    let runtime =
        eefn::credential_pairing::wait_for_runtime(&client, address, &file.node_id).await?;
    let request = eefn::setup_check::CheckRequest {
        schema_version: 1,
        expected_node_id: file.node_id,
        expected_runtime_id: runtime,
        request_id: uuid::Uuid::new_v4().to_string(),
    };
    request.validate()?;
    Ok((client, address, request))
}

async fn execute_setup_check(args: &Args, local_plan: bool) -> Result<serde_json::Value> {
    let (client, address, request) = setup_check_target(args).await?;
    fetch_setup_check(&client, address, &request, local_plan).await
}

async fn fetch_setup_check(
    client: &reqwest::Client,
    address: std::net::SocketAddr,
    request: &eefn::setup_check::CheckRequest,
    local_plan: bool,
) -> Result<serde_json::Value> {
    let response = client
        .post(format!(
            "http://{address}/api/commands/setup/{}",
            if local_plan { "local" } else { "check" }
        ))
        .json(request)
        .send()
        .await?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        bail!("This node build does not support setup inspection; no fallback or retry was sent")
    }
    if !response.status().is_success() {
        bail!("Setup check was refused; no retry was sent")
    }
    let value = eefn::model_manager::bounded_json(response).await?;
    if !(if local_plan {
        eefn::local_setup::confirmed(&value, request)
    } else {
        eefn::setup_check::confirmed(&value, request)
    }) {
        bail!("Setup reply was not confirmed; no retry was sent")
    }
    Ok(value)
}

async fn execute_registration_wait(args: &Args, seconds: u64) -> Result<serde_json::Value> {
    use tokio::time::{Instant, sleep_until, timeout_at};
    const WAIT_ELAPSED: (&str, &str) = (
        "deadline_elapsed",
        "Registration was not confirmed within the wait limit.",
    );
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let (client, address, mut request) = timeout_at(deadline, setup_check_target(args))
        .await
        .context("Registration wait expired before the running node could be identified")??;
    let mut last_setup = None;
    let (outcome, note) = loop {
        if Instant::now() >= deadline {
            break WAIT_ELAPSED;
        }
        let Ok(observation) = timeout_at(
            deadline,
            fetch_setup_check(&client, address, &request, false),
        )
        .await
        else {
            break WAIT_ELAPSED;
        };
        let observation = observation?;
        let paused = observation["saved_connection_enabled"] == false
            || observation["connection"] == "paused";
        let registration = observation["registration"].as_str().map(str::to_owned);
        last_setup = Some(observation);
        if paused {
            break (
                "connection_paused",
                "The node connection is paused. Resume it explicitly before waiting.",
            );
        }
        if registration.as_deref() == Some("accepted") {
            break (
                "accepted",
                "eef acknowledged registration for this runtime. Check model and workload readiness separately.",
            );
        }
        if registration.is_none() {
            break (
                "registration_unreported",
                "This node build does not report registration receipts.",
            );
        }
        sleep_until((Instant::now() + Duration::from_millis(500)).min(deadline)).await;
        request.request_id = uuid::Uuid::new_v4().to_string();
    };
    Ok(
        serde_json::json!({"schema_version":1,"report_type":"node_registration_wait",
        "success":outcome=="accepted","outcome":outcome,"node_id":request.expected_node_id,
        "runtime_id":request.expected_runtime_id,"last_setup":last_setup,"note":note}),
    )
}

async fn execute_camera_setup(
    args: &Args,
    action: &eefn::camera_setup::Action,
) -> Result<serde_json::Value> {
    use eefn::camera_setup::{Action, Command, Request};
    use serde_json::json;
    if let Action::Check(settings) = action {
        settings.validate()?;
    }
    if let Action::Configure(settings) = action {
        settings.validate()?;
    }
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start this node first; camera configuration never launches a runtime");
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    if let Action::Check(settings) = action {
        let runtime =
            eefn::credential_pairing::wait_for_runtime(&client, address, &file.node_id).await?;
        let request = eefn::camera_check::Request {
            schema_version: 1,
            expected_node_id: file.node_id,
            expected_runtime_id: runtime,
            request_id: uuid::Uuid::new_v4().to_string(),
            settings: settings.clone(),
        };
        request.validate()?;
        let response = client
            .post(format!("http://{address}/api/commands/camera-check"))
            .timeout(Duration::from_secs(settings.timeout_seconds + 5))
            .json(&request)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Camera dependency check was refused or unavailable; no retry was sent");
        }
        let result = eefn::model_manager::bounded_json(response).await?;
        if !eefn::camera_check::confirmed(&result, &request) {
            bail!("Camera dependency check reply was unconfirmed; no retry was sent");
        }
        return Ok(result);
    }
    let mutation = matches!(action, Action::Configure(_));
    let mut sending_mutation = false;
    let exchange = async {
        let response = client
            .get(format!("http://{address}/api/diagnostics"))
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Node diagnostics unavailable");
        }
        let diagnostics = eefn::model_manager::bounded_json(response).await?;
        if diagnostics["node_id"] != file.node_id || diagnostics["success"] != true {
            bail!("Unconfirmed node diagnostics");
        }
        let mut request = Request {
            schema_version: 1,
            expected_node_id: file.node_id.clone(),
            expected_runtime_id: diagnostics["runtime_id"]
                .as_str()
                .context("Node runtime unavailable")?
                .into(),
            command: Command::Show,
        };
        request.validate()?;
        let url = format!("http://{address}/api/commands/camera-setup");
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Camera setup inspection unavailable");
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eefn::camera_setup::confirmed(&inspected, &request) {
            bail!("Unconfirmed camera setup inspection");
        }
        let Action::Configure(settings) = action else {
            return Ok::<_, anyhow::Error>(inspected);
        };
        request.command = Command::Configure {
            settings: settings.clone(),
            expected_digest: inspected["saved_digest"]
                .as_str()
                .context("Camera configuration digest missing")?
                .into(),
        };
        request.validate()?;
        sending_mutation = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Camera configuration was not confirmed");
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eefn::camera_setup::confirmed(&saved, &request) {
            bail!("Unconfirmed camera configuration reply");
        }
        Ok(saved)
    }
    .await;
    let success = exchange.is_ok();
    Ok(
        json!({"schema_version":1,"report_type":"node_camera_setup_command","node_id":file.node_id,"success":success,
        "mutation_requested":mutation,"sending_attempted":sending_mutation,"outcome_unknown":!success && sending_mutation,"result":exchange.ok(),
        "execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "note":"Inspect camera show after uncertainty; no retry, permission change, restart or workload was sent."}),
    )
}

async fn execute_relay_command(
    args: &Args,
    action: &eefn::relay_setup::RelayAction,
) -> Result<serde_json::Value> {
    use eefn::relay_setup::{RelayAction, RelayCommand, RelayRequest};
    use serde_json::json;
    if let RelayAction::Configure(settings) = action {
        settings.validate()?;
    }
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start this node first; relay setup never launches a runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let mutation = matches!(action, RelayAction::Configure(_));
    let mut sending_mutation = false;
    let exchange = async {
        let response = client
            .get(format!("http://{address}/api/diagnostics"))
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Node diagnostics unavailable")
        }
        let diagnostics = eefn::model_manager::bounded_json(response).await?;
        if diagnostics["node_id"] != file.node_id || diagnostics["success"] != true {
            bail!("Unconfirmed node diagnostics")
        }
        let mut request = RelayRequest {
            schema_version: 1,
            expected_node_id: file.node_id.clone(),
            expected_runtime_id: diagnostics["runtime_id"]
                .as_str()
                .context("Node runtime unavailable")?
                .into(),
            command: RelayCommand::Show,
        };
        request.validate()?;
        let url = format!("http://{address}/api/commands/relay");
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Relay setup inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eefn::relay_setup::confirmed(&inspected, &request) {
            bail!("Unconfirmed relay setup inspection")
        }
        let RelayAction::Configure(settings) = action else {
            return Ok::<_, anyhow::Error>(inspected);
        };
        request.command = RelayCommand::Configure {
            settings: settings.clone(),
            expected_digest: inspected["saved_digest"]
                .as_str()
                .context("Relay setup digest missing")?
                .into(),
        };
        request.validate()?;
        sending_mutation = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Relay configuration was not confirmed")
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eefn::relay_setup::confirmed(&saved, &request) {
            bail!("Unconfirmed relay configuration reply")
        }
        Ok(saved)
    }
    .await;
    let success = exchange.is_ok();
    Ok(
        json!({"schema_version":1,"report_type":"node_relay_setup_command","node_id":file.node_id,
        "success":success,"mutation_requested":mutation,"sending_attempted":sending_mutation,
        "outcome_unknown":!success && sending_mutation,"result":exchange.ok(),
        "execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "note":"Inspect relay show after uncertainty; no retry, permission change, restart or workload was sent."}),
    )
}

async fn execute_model_bootstrap(
    args: &Args,
    action: &eefn::model_bootstrap::Action,
) -> Result<serde_json::Value> {
    use eefn::model_bootstrap::{Action, Command, Request};
    use serde_json::{Value, json};
    action.validate()?;
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start this node first; Bootstrap preferences commands never launch a runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let mutation = !matches!(action, Action::Show);
    let mut sending_mutation = false;
    let mut requested = Value::Null;
    let exchange = async {
        let response = client
            .get(format!("http://{address}/api/diagnostics"))
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Node diagnostics unavailable")
        }
        let diagnostics = eefn::model_manager::bounded_json(response).await?;
        if diagnostics["node_id"] != file.node_id || diagnostics["success"] != true {
            bail!("Unconfirmed node diagnostics")
        }
        let mut request = Request {
            schema_version: 1,
            expected_node_id: file.node_id.clone(),
            expected_runtime_id: diagnostics["runtime_id"]
                .as_str()
                .context("Node runtime unavailable")?
                .into(),
            command: Command::Show,
        };
        request.validate()?;
        let url = format!("http://{address}/api/commands/model-bootstrap-policy");
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Bootstrap preferences inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eefn::model_bootstrap::confirmed(&inspected, &request) {
            bail!("Unconfirmed Bootstrap preferences inspection")
        }
        let previous = serde_json::from_value(inspected["saved"].clone())?;
        request.command = match action {
            Action::Show => return Ok::<_, anyhow::Error>(inspected),
            Action::Configure(settings) => settings.command(previous)?,
            Action::Approve => Command::Approve { previous },
            Action::Stop { attempt } => Command::Stop {
                previous,
                attempt_id: attempt.clone(),
            },
            Action::Retry { attempt } => Command::Retry {
                previous,
                attempt_id: attempt.clone(),
            },
        };
        request.validate()?;
        requested = json!(request.command);
        sending_mutation = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Bootstrap preferences save unconfirmed")
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eefn::model_bootstrap::confirmed(&saved, &request) {
            bail!("Unconfirmed Bootstrap preferences save")
        }
        Ok(saved)
    }
    .await;
    let success = exchange.is_ok();
    Ok(
        json!({"schema_version":1,"report_type":"node_model_bootstrap_command","node_id":file.node_id,
        "success":success,"mutation_requested":mutation,"sending_attempted":sending_mutation,
        "outcome_unknown":!success && sending_mutation,"command":requested,"result":exchange.ok(),
        "execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "note":"Inspect model-bootstrap-policy show and its retained setup after uncertainty. No client replay or fallback was sent; an explicitly enabled backend operation may already have started. Workload permissions are unchanged."}),
    )
}

async fn execute_python_policy(
    args: &Args,
    action: &eefn::python_policy::Action,
) -> Result<serde_json::Value> {
    use eefn::python_policy::{Action, Command, Request};
    use serde_json::{Value, json};
    if let Action::Configure(settings) = action {
        settings.merge(Default::default())?;
    }
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start this node first; Python policy commands never launch a runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let mutation = matches!(action, Action::Configure(_));
    let mut sending_mutation = false;
    let mut requested = Value::Null;
    let exchange = async {
        let response = client
            .get(format!("http://{address}/api/diagnostics"))
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Node diagnostics unavailable")
        }
        let diagnostics = eefn::model_manager::bounded_json(response).await?;
        if diagnostics["node_id"] != file.node_id || diagnostics["success"] != true {
            bail!("Unconfirmed node diagnostics")
        }
        let mut request = Request {
            schema_version: 1,
            expected_node_id: file.node_id.clone(),
            expected_runtime_id: diagnostics["runtime_id"]
                .as_str()
                .context("Node runtime unavailable")?
                .into(),
            command: Command::Show,
        };
        request.validate()?;
        let url = format!("http://{address}/api/commands/python");
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Python policy inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eefn::python_policy::confirmed(&inspected, &request) {
            bail!("Unconfirmed Python policy inspection")
        }
        let Action::Configure(settings) = action else {
            return Ok::<_, anyhow::Error>(inspected);
        };
        request.command = Command::Configure {
            limits: settings.merge(serde_json::from_value(inspected["saved"].clone())?)?,
            expected_digest: inspected["saved_digest"]
                .as_str()
                .context("Python policy digest missing")?
                .into(),
        };
        request.validate()?;
        requested = json!(request.command);
        sending_mutation = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Python policy save unconfirmed")
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eefn::python_policy::confirmed(&saved, &request) {
            bail!("Unconfirmed Python policy save")
        }
        Ok(saved)
    }
    .await;
    let success = exchange.is_ok();
    Ok(
        json!({"schema_version":1,"report_type":"node_python_policy_command","node_id":file.node_id,
        "success":success,"mutation_requested":mutation,"sending_attempted":sending_mutation,
        "outcome_unknown":!success && sending_mutation,"command":requested,"result":exchange.ok(),
        "execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "note":"Inspect python show after uncertainty; no retry, permission change, restart or workload was sent."}),
    )
}

async fn execute_listening(
    args: &Args,
    action: &eefn::listening::Action,
) -> Result<serde_json::Value> {
    use eefn::listening::{Action, Command, Request};
    use serde_json::{Value, json};
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start this node first; listening commands never launch a runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let mutation = !matches!(action, Action::Show);
    let mut sending = false;
    let mut requested = Value::Null;
    let result = async {
        let response = client
            .get(format!("http://{address}/api/diagnostics"))
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Node diagnostics unavailable")
        }
        let diagnostics = eefn::model_manager::bounded_json(response).await?;
        if diagnostics["success"] != true || diagnostics["node_id"] != file.node_id {
            bail!("Unconfirmed node diagnostics")
        }
        let mut request = Request {
            schema_version: 1,
            expected_node_id: file.node_id.clone(),
            expected_runtime_id: diagnostics["runtime_id"]
                .as_str()
                .context("Node runtime unavailable")?
                .into(),
            command: Command::Show {},
        };
        request.validate()?;
        let url = format!("http://{address}/api/commands/listening");
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Listening inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eefn::listening::confirmed(&inspected, &request) {
            bail!("Unconfirmed listening inspection")
        }
        let enabled = match action {
            Action::Show => return Ok::<_, anyhow::Error>(inspected),
            Action::Enable => true,
            Action::Disable => false,
        };
        request.command = Command::Set {
            enabled,
            expected_revision: inspected["revision"]
                .as_u64()
                .context("Listening revision unavailable")?,
            expected_epoch: inspected["runtime_epoch"]
                .as_u64()
                .context("Listening runtime epoch unavailable")?,
            expected_camera_epoch: inspected
                .pointer("/camera/runtime_epoch")
                .and_then(Value::as_u64),
        };
        request.validate()?;
        requested = json!(request.command);
        sending = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Listening save unconfirmed")
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eefn::listening::confirmed(&saved, &request) {
            bail!("Unconfirmed listening save")
        }
        Ok(saved)
    }
    .await;
    Ok(
        json!({"schema_version":1,"report_type":"node_listening_command","node_id":file.node_id,"success":result.is_ok(),"mutation_requested":mutation,"sending_attempted":sending,"outcome_unknown":result.is_err()&&sending,"command":requested,"result":result.ok(),"execution_authorized":false,"capture_started":false,"restart_requested":false,"automatically_retried":false,"note":"Inspect listening show after uncertainty; no retry, workload or restart was sent."}),
    )
}

async fn execute_workload_policy(
    args: &Args,
    action: &eefn::workload_policy::Action,
) -> Result<serde_json::Value> {
    use eefn::workload_policy::{Action, Command, Request};
    use serde_json::{Value, json};
    if eefn::setup::instance_lock(&args.config)?.is_some() {
        bail!("Start this node first; workload policy commands never launch a runtime")
    }
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build()?;
    let mutation = !matches!(action, Action::Show);
    let mut sending = false;
    let mut requested = Value::Null;
    let result = async {
        let response = client
            .get(format!("http://{address}/api/diagnostics"))
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Node diagnostics unavailable")
        }
        let diagnostics = eefn::model_manager::bounded_json(response).await?;
        if diagnostics["success"] != true || diagnostics["node_id"] != file.node_id {
            bail!("Unconfirmed node diagnostics")
        }
        let mut request = Request {
            schema_version: 1,
            expected_node_id: file.node_id.clone(),
            expected_runtime_id: diagnostics["runtime_id"]
                .as_str()
                .context("Node runtime unavailable")?
                .into(),
            command: Command::Show {},
        };
        request.validate()?;
        let url = format!("http://{address}/api/commands/workload-policy");
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Workload policy inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eefn::workload_policy::confirmed(&inspected, &request) {
            bail!("Unconfirmed workload policy inspection")
        }
        let mut policy: eefn::workload_leases::Policy =
            serde_json::from_value(inspected["policy"].clone())?;
        match action {
            Action::Show => return Ok::<_, anyhow::Error>(inspected),
            _ => action.apply(&mut policy)?,
        }
        policy.validate()?;
        request.command = Command::Set {
            policy,
            expected_revision: inspected["revision"]
                .as_u64()
                .context("Workload policy revision unavailable")?,
            expected_epoch: inspected["runtime_epoch"]
                .as_u64()
                .context("Workload policy epoch unavailable")?,
        };
        request.validate()?;
        requested = json!(request.command);
        sending = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Workload policy save unconfirmed")
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eefn::workload_policy::confirmed(&saved, &request) {
            bail!("Unconfirmed workload policy save")
        }
        Ok(saved)
    }
    .await;
    Ok(
        json!({"schema_version":1,"report_type":"node_workload_policy_command","node_id":file.node_id,
        "success":result.is_ok(),"mutation_requested":mutation,"sending_attempted":sending,
        "outcome_unknown":result.is_err()&&sending,"command":requested,"result":result.ok(),
        "execution_authorized":false,"capture_started":false,"restart_requested":false,"automatically_retried":false,
        "note":"Inspect workload-policy show after uncertainty; no retry, source, permission change or restart was requested."}),
    )
}

async fn execute_command(args: &Args, command: &Commands) -> Result<serde_json::Value> {
    if let Commands::WorkloadPolicy { command } = command {
        return execute_workload_policy(args, command).await;
    }
    if let Commands::Workloads {
        command: source_command,
    } = command
    {
        if eefn::setup::instance_lock(&args.config)?.is_some() {
            bail!("Start this node first; source inspection never launches a runtime")
        }
        let file = load_file(&args.config)?;
        let local = file.dashboard.unwrap_or_default();
        let address = eefn::local_commands::endpoint(
            &args.config,
            &file.node_id,
            &local.host,
            local.port,
            local.enabled,
        )?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()?;
        let diagnostics = client
            .get(format!("http://{address}/api/diagnostics"))
            .send()
            .await?
            .error_for_status()?;
        let diagnostics = eefn::model_manager::bounded_json(diagnostics).await?;
        if diagnostics["success"] != true || diagnostics["node_id"] != file.node_id {
            bail!("Unconfirmed source runtime")
        }
        let request = eefn::workload_sources::Request {
            schema_version: 2,
            expected_node_id: file.node_id,
            expected_runtime_id: diagnostics["runtime_id"]
                .as_str()
                .context("Source runtime unavailable")?
                .into(),
        };
        request.validate()?;
        let camera = matches!(
            source_command,
            eefn::workload_sources::Action::CameraSources
        );
        let vision = matches!(
            source_command,
            eefn::workload_sources::Action::VisionSources
        );
        let operation = if vision {
            "vision-workload-sources"
        } else if camera {
            "camera-workload-sources"
        } else {
            "workload-sources"
        };
        let response = client
            .post(format!("http://{address}/api/commands/{operation}"))
            .json(&request)
            .send()
            .await?
            .error_for_status()?;
        let value = eefn::model_manager::bounded_json(response).await?;
        if vision {
            let report: eefn::vision_sources::Report = serde_json::from_value(value.clone())?;
            report.validate(&request)?;
        } else if camera {
            let report: eefn::camera_sources::Report = serde_json::from_value(value.clone())?;
            report.validate(&request)?;
        } else {
            let report: eefn::workload_sources::Report = serde_json::from_value(value.clone())?;
            report.validate(&request)?;
        }
        return Ok(value);
    }
    if let Commands::Listening { command } = command {
        return execute_listening(args, command).await;
    }
    if let Commands::Assistant { command } = command {
        return eefn::assistant_slot::execute(command);
    }
    if let Commands::Profile { command } = command {
        return eefn::profile_presets::execute(command).await;
    }
    if let Commands::Notify { command } = command {
        return execute_notify(args, command).await;
    }
    if let Commands::Busy { command } = command {
        return execute_busy(args, command).await;
    }
    if let Commands::Chat { command } = command {
        return execute_chat(args, command).await;
    }
    if let Commands::Discover { wait_ms } = command {
        let found =
            eefn::lan_discovery::discover(Duration::from_millis((*wait_ms).clamp(200, 10_000)))
                .await?;
        return Ok(serde_json::json!({"schema_version":1,"found":found,
            "note":"Coordinators answer only when their owner turned discovery on. To join one, ask its owner for a private invite (eef invite)."}));
    }
    if let Commands::Remote { command } = command {
        return execute_remote(args, command).await;
    }
    if let Some(Commands::Bypass { command }) = &args.command {
        return execute_bypass(args, *command).await;
    }
    if let Some(Commands::DevMode { command }) = &args.command {
        return execute_dev_mode(args, *command).await;
    }
    if let Commands::Modules { command } = command {
        // Show (and record) an earlier bundled Python kept by an upgrade.
        if let Ok(layout) = eefn::runtime_layout::RuntimeLayout::current() {
            eefn::modules::keep_earlier_python(&args.config, &layout.earlier_python_folders())?;
        }
        if let Err(error) = eefn::modules::add_shipped_here(&args.config) {
            eprintln!("could not add a module that comes with eefn: {error:#}");
        }
        return execute_modules(args, command.clone()).await;
    }
    if let Commands::Doctor { options } = command {
        return eefn::package_health::execute(
            &eefn::package_health::Context::current("eefn")?,
            options,
        )
        .await;
    }
    if let Commands::RepairSetup { command } = command {
        return eefn::package_setup::execute(
            &eefn::package_setup::Context::current("eefn")?,
            command,
        )
        .await;
    }
    if let Commands::Repair { artifact } = command {
        return eefn::package_repair::execute_local(artifact, "eefn").await;
    }
    if let Commands::ModelBootstrapPolicy { command } = command {
        return Box::pin(execute_model_bootstrap(args, command)).await;
    }
    if let Commands::Python { command } = command {
        return execute_python_policy(args, command).await;
    }
    if let Commands::Relay { command } = command {
        return execute_relay_command(args, command).await;
    }
    if let Commands::Camera { command } = command {
        return execute_camera_setup(args, command).await;
    }
    if let Commands::Permissions { command } = command {
        return execute_permission_command(args, command).await;
    }
    if let Commands::Setup {
        enroll_local: true,
        restart_coordinator,
        ..
    } = command
    {
        return execute_local_enrollment(args, *restart_coordinator).await;
    }
    if let Commands::Setup {
        local,
        wait_registration_seconds,
        ..
    } = command
    {
        if let Some(seconds) = wait_registration_seconds {
            return execute_registration_wait(args, *seconds).await;
        }
        return execute_setup_check(args, *local).await;
    }
    if let Commands::Automations { command } = command {
        use serde_json::json;
        command.validate()?;
        if eefn::setup::instance_lock(&args.config)?.is_some() {
            bail!("Start this node first; automation commands never launch a runtime")
        }
        let file = load_file(&args.config)?;
        let local = file.dashboard.unwrap_or_default();
        let address = eefn::local_commands::endpoint(
            &args.config,
            &file.node_id,
            &local.host,
            local.port,
            local.enabled,
        )?;
        let receipt = command
            .receipt()
            .map(str::to_owned)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let exchange=async {
            let response=reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build()?
                .post(format!("http://{address}/api/commands/automations")).timeout(Duration::from_secs(25))
                .json(&json!({"schema_version":1,"expected_node_id":file.node_id,"request_id":receipt,"command":command})).send().await?;
            let ok=response.status().is_success();let value=eefn::model_manager::bounded_json(response).await?;
            if !ok || value["schema_version"]!=1 || value["report_type"]!="node_automation_definition" || value["node_id"]!=file.node_id
                || value["request_id"]!=receipt || value["command"]!=json!(command) || !value["success"].is_boolean()
                || value["timers_started"]!=false || value["execution_authorized"]!=false || value["dispatched"]!=false || value["automatically_retried"]!=false
                || (value["success"]==true && (value["coordinator_acknowledged"]!=true || value["outcome_unknown"]!=false
                    || !eefn::automation::confirmed(&value["result"],command,Some(&file.node_id)))) {bail!("Unconfirmed automation reply")}
            Ok::<_,anyhow::Error>(value)
        }.await;
        return Ok(exchange.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"node_automation_definition","node_id":file.node_id,
            "request_id":receipt,"command":command,"success":false,"coordinator_acknowledged":false,"outcome_unknown":true,
            "timers_started":false,"execution_authorized":false,"dispatched":false,"automatically_retried":false,"error_code":"automation_unconfirmed",
            "note":"No confirmed reply. Inspect automations show with the retained definition ID; never generate a new receipt merely to retry."})));
    }
    if let Commands::Grants { command: action } = command {
        let file = load_file(&args.config)?;
        return action.inspect_local(&args.config, &file.node_id);
    }
    if let Commands::Connection { command } = command {
        return execute_connection_command(args, command).await;
    }
    if let Commands::Principals { command } = command {
        return execute_principal_command(args, command).await;
    }
    if let Commands::Jobs { command } = command {
        return execute_job_command(args, command).await;
    }
    if let Commands::Restart { wait_seconds } = command {
        return execute_restart(args, *wait_seconds).await;
    }
    use eefn::network::{
        CommandRequest, CoordinatorAdvertisement, CoordinatorState, NetworkChanges, NetworkCommand,
    };
    if let Commands::Models { command } = command {
        return match command {
            eefn::model_downloads::NodeModelsAction::Selection(action) => {
                execute_model_command(args, action).await
            }
            eefn::model_downloads::NodeModelsAction::ScanFolder { folder } => Ok(
                serde_json::json!({"schema_version":1,"report_type":"gguf_folder",
                    "folder":folder,"models":eefn::gguf::scan(folder)?,
                    "note":"Set models.llamacpp.folder to this folder to use them from the next start."}),
            ),
            action if action.changes_custom_models() => action
                .custom_change(&args.config)
                .expect("custom model change"),
            action => {
                execute_download_command(args, action.download_command().expect("download action"))
                    .await
            }
        };
    }
    if let Commands::ModelLifecycle { command } = command {
        return execute_model_lifecycle(args, command).await;
    }
    if let Commands::ModelLifecyclePolicy { command } = command {
        return execute_model_lifecycle_policy(args, command).await;
    }
    if let Commands::Requests { command } = command {
        return match command {
            eefn::request_preview::RequestAction::Input(
                eefn::request_preview::InputAction::Respond {
                    inference,
                    id,
                    revision,
                    text,
                    operation_id,
                },
            ) => {
                execute_response_command(
                    args,
                    eefn::request_response::RespondCommand {
                        id: id.clone(),
                        expected_revision: *revision,
                        text: text.clone(),
                        operation_id: operation_id
                            .clone()
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    },
                    inference.inference_timeout_seconds,
                )
                .await
            }
            eefn::request_preview::RequestAction::Input(
                eefn::request_preview::InputAction::InterpretSaved {
                    id,
                    operation_id,
                    inference,
                },
            ) => {
                execute_interpret_saved(
                    args,
                    eefn::request_interpretation::Command {
                        id: id.clone(),
                        operation_id: operation_id
                            .clone()
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                        inference_timeout_seconds: inference.inference_timeout_seconds,
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Input(
                eefn::request_preview::InputAction::InterpretNetwork {
                    inference,
                    id,
                    stage,
                    revision,
                    operation_id,
                    preferences,
                },
            ) => {
                execute_network_interpreter(
                    args,
                    eefn::interpreter_command::Command {
                        id: id.clone(),
                        stage: *stage,
                        expected_revision: *revision,
                        operation_id: operation_id
                            .clone()
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                        preferences: preferences.clone(),
                        maximum_execution_ms: Some(
                            eefn::inference_budget::InferenceBudget::new(
                                inference.inference_timeout_seconds,
                            )
                            .map_err(anyhow::Error::msg)?
                            .grant_ceiling_ms(),
                        ),
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Input(
                eefn::request_preview::InputAction::InterpreterResults { id },
            ) => {
                execute_interpreter_recovery(
                    args,
                    eefn::interpreter_recovery_command::Command::Inspect {
                        id: id.clone(),
                        operation_id: uuid::Uuid::new_v4().to_string(),
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Input(
                eefn::request_preview::InputAction::RecoverInterpretation {
                    id,
                    revision,
                    grant_id,
                    operation_id,
                },
            ) => {
                execute_interpreter_recovery(
                    args,
                    eefn::interpreter_recovery_command::Command::Recover {
                        command: eefn::interpreter_recovery::Command {
                            id: id.clone(),
                            expected_revision: *revision,
                            grant_id: grant_id.clone(),
                            operation_id: operation_id
                                .clone()
                                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                        },
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Input(
                eefn::request_preview::InputAction::SaveInput { text, operation_id },
            ) => {
                execute_save_input(
                    args,
                    eefn::request_intent::Command {
                        original_text: text.clone(),
                        operation_id: operation_id
                            .clone()
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Input(
                eefn::request_preview::InputAction::Input {
                    text,
                    operation_id,
                    inference,
                },
            ) => {
                execute_input_command(
                    args,
                    text,
                    operation_id.as_deref(),
                    inference.inference_timeout_seconds,
                )
                .await
            }
            eefn::request_preview::RequestAction::Input(
                eefn::request_preview::InputAction::Workflow { command },
            ) => execute_input_policy_command(args, command).await,
            eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::Plan { id },
            ) => {
                execute_node_planning_command(
                    args,
                    eefn::request_planning::PlanningCommand::Inspect { id: id.clone() },
                )
                .await
            }
            eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::CompileSaved { id, revision },
            ) => {
                execute_node_planning_command(
                    args,
                    eefn::request_planning::PlanningCommand::CompileSaved {
                        id: id.clone(),
                        expected_revision: *revision,
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::Compile {
                    id,
                    revision,
                    file,
                    template,
                    node,
                    operation_id,
                },
            ) => {
                let input = match file {
                    Some(path) => eefn::request_planning::read_input(path)?,
                    None => eefn::request_planning::PlanInput {
                        schema_version: 1,
                        template: template.clone().context("Template required")?,
                        params: serde_json::json!({}),
                        constraints: node
                            .as_ref()
                            .map(|id| serde_json::json!({"node_id":id}))
                            .unwrap_or_else(|| serde_json::json!({})),
                    },
                };
                execute_node_planning_command(
                    args,
                    eefn::request_planning::PlanningCommand::Compile {
                        id: id.clone(),
                        expected_revision: *revision,
                        operation_id: operation_id
                            .clone()
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                        input,
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Review(
                eefn::request_preview::ReviewAction::Preview { text, inference },
            ) => {
                execute_request_command(
                    args,
                    text,
                    false,
                    None,
                    false,
                    inference.inference_timeout_seconds,
                )
                .await
            }
            eefn::request_preview::RequestAction::Review(
                eefn::request_preview::ReviewAction::Review { text, inference },
            ) => {
                execute_request_command(
                    args,
                    text,
                    true,
                    None,
                    false,
                    inference.inference_timeout_seconds,
                )
                .await
            }
            eefn::request_preview::RequestAction::Review(
                eefn::request_preview::ReviewAction::ReviewProposal { file },
            ) => {
                let supplied = eefn::request_preview::read_proposal(file)?;
                execute_request_command(
                    args,
                    &supplied.original_text,
                    true,
                    Some(&supplied.proposal),
                    false,
                    None,
                )
                .await
            }
            eefn::request_preview::RequestAction::Review(
                eefn::request_preview::ReviewAction::Open { text, inference },
            ) => {
                execute_request_command(
                    args,
                    text,
                    true,
                    None,
                    true,
                    inference.inference_timeout_seconds,
                )
                .await
            }
            eefn::request_preview::RequestAction::Review(
                eefn::request_preview::ReviewAction::OpenProposal { file },
            ) => {
                let input = eefn::request_preview::read_proposal(file)?;
                execute_request_command(
                    args,
                    &input.original_text,
                    true,
                    Some(&input.proposal),
                    true,
                    None,
                )
                .await
            }
            eefn::request_preview::RequestAction::Review(
                eefn::request_preview::ReviewAction::Draft { id },
            ) => {
                execute_draft_command(
                    args,
                    eefn::request_drafts::DraftCommand::Get { id: id.clone() },
                )
                .await
            }
            eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::RecoverResult {
                    id,
                    revision,
                    grant_id,
                    operation_id,
                },
            ) => {
                execute_recovery_command(
                    args,
                    eefn::request_recovery::RecoverCommand {
                        id: id.clone(),
                        expected_revision: *revision,
                        grant_id: grant_id.clone(),
                        operation_id: operation_id.clone(),
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::Abandon {
                    id,
                    revision,
                    grant_id,
                    acknowledge_effects_may_continue,
                    operation_id,
                },
            ) => {
                execute_abandonment_command(
                    args,
                    eefn::request_abandon::AbandonCommand {
                        id: id.clone(),
                        expected_revision: *revision,
                        grant_id: grant_id.clone(),
                        acknowledge_effects_may_continue: *acknowledge_effects_may_continue,
                        operation_id: operation_id
                            .clone()
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::Receipt { id, grant_id },
            )
            | eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::Result { id, grant_id },
            )
            | eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::StoredResult { id, grant_id },
            )
            | eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::StopReceipt { id, grant_id },
            ) => {
                let query = match command {
                    eefn::request_preview::RequestAction::Planning(
                        eefn::request_preview::PlanningAction::StoredResult { .. },
                    ) => eefn::request_receipt::QueryKind::StoredResult,
                    eefn::request_preview::RequestAction::Planning(
                        eefn::request_preview::PlanningAction::Result { .. },
                    ) => eefn::request_receipt::QueryKind::Result,
                    eefn::request_preview::RequestAction::Planning(
                        eefn::request_preview::PlanningAction::StopReceipt { .. },
                    ) => eefn::request_receipt::QueryKind::Stop,
                    _ => eefn::request_receipt::QueryKind::Receipt,
                };
                execute_request_receipt_command(
                    args,
                    eefn::request_receipt::ReceiptCommand {
                        id: id.clone(),
                        grant_id: grant_id.clone(),
                    },
                    query,
                )
                .await
            }
            eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::Execute {
                    id,
                    revision,
                    approval_digest,
                    operation_id,
                },
            ) => {
                execute_reviewed_command(
                    args,
                    eefn::request_execution::ExecuteCommand {
                        id: id.clone(),
                        expected_revision: *revision,
                        approval_sha256: approval_digest.clone(),
                        operation_id: operation_id
                            .clone()
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Review(
                eefn::request_preview::ReviewAction::Answer { id, revision, text },
            ) => {
                execute_draft_command(
                    args,
                    eefn::request_drafts::DraftCommand::Answer {
                        id: id.clone(),
                        expected_revision: *revision,
                        text: text.clone(),
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Review(
                eefn::request_preview::ReviewAction::Resolve {
                    inference,
                    id,
                    revision,
                    operation_id,
                },
            ) => {
                execute_resolution_command(
                    args,
                    eefn::request_resolution::ResolveCommand {
                        id: id.clone(),
                        expected_revision: *revision,
                        operation_id: operation_id
                            .clone()
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    },
                    inference.inference_timeout_seconds,
                )
                .await
            }
            eefn::request_preview::RequestAction::Planning(
                eefn::request_preview::PlanningAction::Prepare {
                    inference,
                    id,
                    revision,
                    operation_id,
                },
            ) => {
                execute_preparation_command(
                    args,
                    eefn::request_preparation::PrepareCommand {
                        id: id.clone(),
                        expected_revision: *revision,
                        operation_id: operation_id
                            .clone()
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    },
                    inference.inference_timeout_seconds,
                )
                .await
            }
            eefn::request_preview::RequestAction::Submission(
                eefn::request_preview::SubmissionAction::SubmitProcess(input),
            ) => execute_concrete_command(args, input.command()?).await,
            eefn::request_preview::RequestAction::Submission(
                eefn::request_preview::SubmissionAction::SubmitAudio(input),
            ) => execute_audio_command(args, input.command()?).await,
            eefn::request_preview::RequestAction::Submission(
                eefn::request_preview::SubmissionAction::SubmitMicrophone(input),
            ) => execute_microphone_command(args, input.command()?).await,
            eefn::request_preview::RequestAction::Submission(
                eefn::request_preview::SubmissionAction::SubmitCamera(input),
            ) => execute_camera_command(args, input.command()?).await,
            eefn::request_preview::RequestAction::Submission(
                eefn::request_preview::SubmissionAction::SubmitVision(input),
            ) => execute_camera_command(args, input.command()?).await,
            eefn::request_preview::RequestAction::Submission(
                eefn::request_preview::SubmissionAction::Submit {
                    text,
                    title,
                    file,
                    template,
                    node,
                    operation_id,
                },
            ) => {
                let input = if let Some(file) = file {
                    eefn::request_planning::read_input(file)?
                } else {
                    eefn::request_planning::PlanInput {
                        schema_version: 1,
                        template: template.clone().context("Template required")?,
                        params: serde_json::json!({}),
                        constraints: node
                            .as_ref()
                            .map(|n| serde_json::json!({"node_id":n}))
                            .unwrap_or_else(|| serde_json::json!({})),
                    }
                };
                execute_concrete_command(
                    args,
                    eefn::request_submission::ConcreteCommand {
                        operation_id: operation_id
                            .clone()
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                        request: eefn::request_submission::ConcreteInput {
                            schema_version: 1,
                            original_text: text.clone(),
                            title: title.clone(),
                            input,
                        },
                    },
                )
                .await
            }
            eefn::request_preview::RequestAction::Review(
                eefn::request_preview::ReviewAction::ReviseProposal { id, revision, file },
            ) => {
                let input = eefn::request_preview::read_proposal(file)?;
                execute_draft_command(
                    args,
                    eefn::request_drafts::DraftCommand::Revise {
                        id: id.clone(),
                        expected_revision: *revision,
                        original_text: input.original_text,
                        proposal: input.proposal,
                    },
                )
                .await
            }
        };
    }
    let Commands::Network { command } = command else {
        unreachable!()
    };
    let command = match command {
        NetworkAction::Show => NetworkCommand::Show,
        NetworkAction::Diagnose => NetworkCommand::Diagnose,
        NetworkAction::Peers { node, after, limit } => {
            let query = eefn::network::PeerQuery {
                node_id: node.clone(),
                after: after.clone(),
                limit: *limit,
            };
            query.validate()?;
            NetworkCommand::Peers { query }
        }
        NetworkAction::Set {
            name,
            advertise_address,
            clear_address,
            coordinator_id,
            coordinator_address,
            coordinator_state,
            clear_coordinator,
        } => {
            let coordinator = match (coordinator_id, coordinator_address) {
                (Some(id), Some(address)) => Some(CoordinatorAdvertisement {
                    coordinator_id: id.clone(),
                    address: address.clone(),
                    state: match coordinator_state.as_deref() {
                        Some("active") => CoordinatorState::Active,
                        Some("standby") => CoordinatorState::Standby,
                        _ => CoordinatorState::Unknown,
                    },
                }),
                (None, None) => None,
                _ => bail!("coordinator ID and address are required together"),
            };
            let changes = NetworkChanges {
                name: name.clone(),
                advertised_address: advertise_address.clone(),
                clear_advertised_address: *clear_address,
                coordinator,
                clear_coordinator: *clear_coordinator,
            };
            changes.apply(&mut serde_json::json!({}))?;
            NetworkCommand::Set { changes }
        }
    };
    let lock = eefn::setup::instance_lock(&args.config)?;
    if lock.is_some() {
        // Offline commands never start discovery, inference, plugins or a listener.
        if matches!(command, NetworkCommand::Set { .. }) {
            eefn::setup::initialize_identity(&args.config)?;
        }
        let file = load_file(&args.config)?;
        if file.node_id.is_empty() {
            bail!("No saved node identity; configure the node with network set first")
        }
        let service = eefn::NodeService::new(args.config.clone(), file.node_id.clone());
        let mut result = service.network_command(CommandRequest {
            schema_version: 1,
            expected_node_id: file.node_id,
            command,
        })?;
        result["running"] = serde_json::json!(false);
        result["restart_required"] = serde_json::json!(false);
        if result["report_type"] == "node_diagnostics" {
            result["connection_state"] = serde_json::json!("stopped");
            result["metrics_available"] = serde_json::json!(false);
            for key in [
                "service_uptime_ms",
                "connection_checks",
                "successful_connections",
                "failed_connection_attempts",
                "model_count",
                "capability_count",
            ] {
                result[key] = serde_json::Value::Null;
            }
        }
        return Ok(result);
    }
    // Ask the existing instance to mutate its config under its own lock.
    let file = load_file(&args.config)?;
    let local = file.dashboard.unwrap_or_default();
    let address = eefn::local_commands::endpoint(
        &args.config,
        &file.node_id,
        &local.host,
        local.port,
        local.enabled,
    )?;
    let response = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .post(format!("http://{}/api/commands/network", address))
        .timeout(Duration::from_secs(15))
        .json(&CommandRequest {
            schema_version: 1,
            expected_node_id: file.node_id,
            command,
        })
        .send()
        .await?;
    let ok = response.status().is_success();
    let mut result: serde_json::Value = eefn::model_manager::bounded_json(response).await?;
    if !ok {
        bail!(
            "{}",
            result["error"].as_str().unwrap_or("local command failed")
        )
    }
    result["running"] = serde_json::json!(true);
    Ok(result)
}

#[derive(Clone, Debug, Deserialize)]
struct FileConfig {
    #[serde(default)]
    model_lifecycle_revision: u64,
    #[serde(default)]
    model_lifecycle: eefn::model_lifecycle_policy::ModelLifecyclePolicy,
    #[serde(default)]
    input_workflow: eefn::request_input::InputPolicy,
    #[serde(default)]
    grants: eefn::grants::GrantPolicy,
    #[serde(default)]
    auth_mode: eefn::authentication::AuthMode,
    #[serde(default)]
    coordinator_certificate: Option<String>,
    #[serde(default)]
    request_limits: eefn::request_limits::RequestLimits,
    #[serde(default)]
    network: eefn::network::NetworkAdvertisement,
    #[serde(default)]
    metadata: eefn::context::NodeMetadata,
    #[serde(default)]
    endpoints: Vec<CoordinatorEndpoint>,
    #[serde(default)]
    node_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    psk: String,
    #[serde(default)]
    heartbeat_seconds: Option<f64>,
    #[serde(default)]
    allow_write: bool,
    #[serde(default)]
    allowed_roots: Vec<PathBuf>,
    #[serde(default)]
    python: Option<PathBuf>,
    #[serde(default)]
    python_bridge: eefn::python::BridgeLimits,
    #[serde(default)]
    peer_destination_address: Option<std::net::SocketAddr>,
    #[serde(default)]
    python_plugins: Vec<PathBuf>,
    #[serde(default)]
    update: Option<UpdateConfig>,
    #[serde(default)]
    models: Option<ModelsConfig>,
    #[serde(default)]
    dashboard: Option<DashboardConfig>,
    #[serde(default)]
    permissions: NodePolicy,
    #[serde(default = "enabled")]
    connection_enabled: bool,
    #[serde(default)]
    local_activity: eefn::local_activity::Policy,
}

impl Default for FileConfig {
    fn default() -> Self {
        serde_json::from_value(serde_json::json!({})).expect("default node configuration")
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
struct UpdateConfig {
    manifest_url: Option<String>,
    #[serde(default = "prompt_policy")]
    policy: String,
    #[serde(default = "update_interval")]
    check_interval_seconds: u64,
}

fn prompt_policy() -> String {
    "prompt".into()
}
const fn update_interval() -> u64 {
    21_600
}

#[derive(Clone, Debug, Default, Deserialize)]
struct ModelsConfig {
    #[serde(default = "auto_provider")]
    provider: String,
    ollama: Option<OllamaConfig>,
    llamacpp: Option<LlamaConfig>,
}

fn auto_provider() -> String {
    "auto".into()
}

#[derive(Clone, Debug, Deserialize)]
struct DashboardConfig {
    #[serde(default = "enabled")]
    enabled: bool,
    #[serde(default = "enabled")]
    ui_enabled: bool,
    #[serde(default = "dashboard_host")]
    host: String,
    #[serde(default = "dashboard_port")]
    port: u16,
}

impl Default for DashboardConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            ui_enabled: true,
            host: dashboard_host(),
            port: dashboard_port(),
        }
    }
}

const fn enabled() -> bool {
    true
}
fn dashboard_host() -> String {
    "127.0.0.1".into()
}
const fn dashboard_port() -> u16 {
    51336
}

#[derive(Clone, Debug, Default, Deserialize)]
struct OllamaConfig {
    base_url: Option<String>,
    #[serde(default)]
    selected: Vec<SelectedModel>,
}

#[derive(Clone, Debug, Deserialize)]
struct LlamaConfig {
    #[serde(default = "default_llama_binary")]
    binary: PathBuf,
    #[serde(default)]
    slots: Vec<ModelSlot>,
    /// A folder of GGUF files: each one becomes a model at start, unless a
    /// slot above already names that file (docs/MODEL-BACKENDS.md).
    #[serde(default)]
    folder: Option<PathBuf>,
    /// Layers the folder's models put on the graphics card (0: none).
    #[serde(default)]
    folder_gpu_layers: i32,
}

/// Slots for the GGUF files in a models folder that no slot names yet.
fn folder_slots(
    existing: &[ModelSlot],
    config: &Path,
    found: Vec<eefn::gguf::Found>,
    gpu_layers: i32,
) -> Vec<ModelSlot> {
    let paths: Vec<PathBuf> = existing
        .iter()
        .map(|slot| resolve_relative(config, &slot.model_path))
        .collect();
    let mut ids: std::collections::BTreeSet<String> =
        existing.iter().map(|slot| slot.model_id.clone()).collect();
    let mut port = existing.iter().map(|slot| slot.port).max().unwrap_or(8081);
    let mut added = Vec::new();
    for file in found {
        let Some(info) = file.info else { continue };
        if paths.contains(&file.path) || !ids.insert(file.model_id.clone()) {
            continue;
        }
        let Some(next) = port.checked_add(1) else {
            break;
        };
        port = next;
        let context = info.context_length.unwrap_or(4096).clamp(512, 8192);
        if let Ok(slot) = serde_json::from_value::<ModelSlot>(serde_json::json!({
            "model_id": file.model_id,
            "port": port,
            "model_path": file.path,
            "context": context,
            "gpu_layers": gpu_layers,
        })) {
            added.push(slot);
        }
    }
    added
}

fn default_llama_binary() -> PathBuf {
    PathBuf::from("tools/llama-server.exe")
}

#[inline(never)]
fn startup_phase(phase: &'static str) {
    eefn::panic_report::phase(phase);
    tracing::debug!(target: "eefn::startup", "node startup phase: {phase}");
}

#[inline(never)]
fn parse_args_from(
    arguments: impl IntoIterator<Item = std::ffi::OsString>,
) -> std::result::Result<Args, clap::Error> {
    // Keep one command tree in place instead of forwarding it by value through
    // Parser::try_parse and Command::try_get_matches on the Windows main stack.
    startup_phase("parse_build");
    let mut command = <Args as clap::CommandFactory>::command();
    startup_phase("parse_matches");
    let mut matches = command.try_get_matches_from_mut(arguments)?;
    startup_phase("parse_decode");
    <Args as clap::FromArgMatches>::from_arg_matches_mut(&mut matches)
        .map_err(|error| error.format(&mut command))
}

fn main() -> Result<()> {
    if let Some(code) = eefn::module_sandbox::launcher(std::env::args_os()) {
        std::process::exit(code);
    }
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "eefn=info".into()),
        )
        .init();
    let executable = std::env::current_exe()?;
    let install_dir = eefn::updater::installation_root(&executable)?;
    startup_phase("parse");
    let parsed = parse_args_from(std::env::args_os());
    startup_phase("parsed");
    let service = parsed.as_ref().is_ok_and(Args::is_service);
    // Hold outside the runtime so errors and runtime destruction retain access
    // until all of this service's runtime ownership has been released.
    let _package_use = if service {
        Some(eefn::package_use::for_service(&install_dir, "eefn")?)
    } else {
        None
    };
    if parsed
        .as_ref()
        .is_ok_and(|args| args.panic_report.is_some() && !args.is_service())
    {
        bail!("Panic reports require a service launch, not a command")
    }
    if service {
        eefn::console::detach_owned_service_console_checked()?;
    }
    if parsed.as_ref().is_ok_and(|args| {
        matches!(
            args.command,
            Some(Commands::Repair { .. } | Commands::RepairSetup { .. } | Commands::Doctor { .. })
        )
    }) {
        // Offline inspection/repair must survive a selected package that cannot start.
        return run(parsed.unwrap(), install_dir);
    }
    if service {
        if eefn::updater::handoff_if_selected(&install_dir, eefn::VERSION, "eefn")? {
            return Ok(());
        }
    } else if let Some(code) =
        eefn::updater::handoff_command_if_selected(&install_dir, eefn::VERSION, "eefn")?
    {
        std::process::exit(code);
    }
    // Clap builds the whole command tree synchronously. Keep it outside the
    // async poll frame and Tokio block_on stack (Windows main reserves 1 MiB).
    // Only local repair bypasses handoff. Normal parse errors are deferred so
    // the selected application, not the old root bootstrap, owns its syntax.
    let args = parsed.unwrap_or_else(|error| error.exit());
    if let Some(path) = &args.panic_report {
        eefn::panic_report::install(path, "eefn")?;
    }
    run(args, install_dir)
}

fn run(args: Args, install_dir: PathBuf) -> Result<()> {
    // Keep the application future on the heap before polling it on Windows'
    // one-MiB main stack. The runtime and lifecycle are unchanged.
    startup_phase("runtime_build");
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(Box::pin(run_application(args, install_dir)))
}

async fn run_application(mut args: Args, install_dir: PathBuf) -> Result<()> {
    startup_phase("layout");
    args.config = eefn::runtime_layout::RuntimeLayout::current()?
        .configuration(&args.config, Path::new("config.json"));
    if let Some(command) = &args.command {
        startup_phase("command_dispatch");
        match Box::pin(execute_command(&args, command)).await {
            Ok(value) => {
                if args.json {
                    println!("{}", serde_json::to_string(&value)?);
                } else if matches!(command, Commands::Repair { .. }) {
                    print!("{}", eefn::package_repair::render(&value)?);
                } else if matches!(command, Commands::Doctor { .. }) {
                    print!("{}", eefn::package_health::render(&value));
                } else if matches!(command, Commands::Assistant { .. }) {
                    print!("{}", eefn::assistant_slot::render(&value));
                } else if matches!(command, Commands::Profile { .. }) {
                    print!("{}", eefn::profile_presets::render(&value));
                } else if matches!(command, Commands::RepairSetup { .. }) {
                    print!("{}", eefn::package_setup::render(&value));
                } else if matches!(
                    command,
                    Commands::Setup {
                        enroll_local: true,
                        ..
                    }
                ) {
                    print!("{}", eefn::local_enrollment::render(&value)?);
                } else if matches!(command, Commands::Setup { local: true, .. }) {
                    print!("{}", eefn::local_setup::render(&value)?);
                } else if matches!(
                    command,
                    Commands::Setup {
                        wait_registration_seconds: Some(_),
                        ..
                    }
                ) {
                    println!(
                        "{}",
                        value["note"]
                            .as_str()
                            .context("Invalid registration wait result")?
                    );
                    if value["last_setup"].is_object() {
                        print!("{}", eefn::setup_check::render(&value["last_setup"])?);
                    }
                } else if matches!(command, Commands::Setup { .. }) {
                    print!("{}", eefn::setup_check::render(&value)?);
                } else if let Commands::Requests {
                    command:
                        eefn::request_preview::RequestAction::Planning(
                            eefn::request_preview::PlanningAction::StoredResult { id, grant_id },
                        ),
                } = command
                {
                    print!(
                        "{}",
                        eefn::request_stored_result::render(
                            &value,
                            &eefn::request_stored_result::Command {
                                id: id.clone(),
                                grant_id: grant_id.clone()
                            }
                        )?
                    );
                } else if matches!(
                    command,
                    Commands::Requests {
                        command: eefn::request_preview::RequestAction::Input(
                            eefn::request_preview::InputAction::Input { .. }
                        )
                    }
                ) {
                    println!("{}", eefn::request_input::input_reply(&value));
                } else if matches!(
                    command,
                    Commands::Requests {
                        command: eefn::request_preview::RequestAction::Input(
                            eefn::request_preview::InputAction::InterpretSaved { .. }
                        )
                    }
                ) {
                    print!("{}", eefn::saved_input::render(&value)?);
                } else if matches!(
                    command,
                    Commands::Requests {
                        command: eefn::request_preview::RequestAction::Input(
                            eefn::request_preview::InputAction::InterpretNetwork { .. }
                        )
                    }
                ) {
                    print!("{}", eefn::interpreter_command::render(&value)?);
                } else if matches!(
                    command,
                    Commands::Requests {
                        command: eefn::request_preview::RequestAction::Input(
                            eefn::request_preview::InputAction::InterpreterResults { .. }
                        ) | eefn::request_preview::RequestAction::Input(
                            eefn::request_preview::InputAction::RecoverInterpretation { .. }
                        )
                    }
                ) {
                    print!("{}", eefn::interpreter_recovery_command::render(&value)?);
                } else if matches!(
                    command,
                    Commands::Requests {
                        command: eefn::request_preview::RequestAction::Input(
                            eefn::request_preview::InputAction::SaveInput { .. }
                        )
                    }
                ) {
                    print!("{}", eefn::request_intent::render(&value)?);
                } else if matches!(
                    command,
                    Commands::Requests {
                        command: eefn::request_preview::RequestAction::Submission(
                            eefn::request_preview::SubmissionAction::SubmitAudio(_)
                        )
                    }
                ) {
                    print!("{}", eefn::audio_submission::render_node(&value)?);
                } else if matches!(
                    command,
                    Commands::Requests {
                        command: eefn::request_preview::RequestAction::Submission(
                            eefn::request_preview::SubmissionAction::SubmitMicrophone(_)
                        )
                    }
                ) {
                    print!("{}", eefn::microphone_submission::render_node(&value)?);
                } else if matches!(
                    command,
                    Commands::Requests {
                        command: eefn::request_preview::RequestAction::Submission(
                            eefn::request_preview::SubmissionAction::SubmitCamera(_)
                                | eefn::request_preview::SubmissionAction::SubmitVision(_)
                        )
                    }
                ) {
                    print!("{}", eefn::camera_submission::render_node(&value)?);
                } else if matches!(command, Commands::ModelBootstrapPolicy { .. }) {
                    if value["success"] == true {
                        print!("{}", eefn::model_bootstrap::render(&value["result"])?);
                    } else {
                        println!(
                            "Bootstrap preferences unconfirmed. Inspect model-bootstrap-policy show; no retry, download or restart was requested."
                        );
                    }
                } else if matches!(command, Commands::Python { .. }) {
                    if value["success"] == true {
                        print!("{}", eefn::python_policy::render(&value["result"])?);
                    } else {
                        println!(
                            "Python policy outcome was not confirmed. Inspect python show; no retry, permission change, restart or workload was sent."
                        );
                    }
                } else if matches!(command, Commands::WorkloadPolicy { .. }) {
                    if value["success"] == true {
                        print!("{}", eefn::workload_policy::render(&value["result"])?);
                    } else {
                        println!(
                            "Workload policy outcome unconfirmed. Inspect workload-policy show before deciding what to do."
                        );
                    }
                } else if matches!(command, Commands::Workloads { .. }) {
                    if matches!(
                        command,
                        Commands::Workloads {
                            command: eefn::workload_sources::Action::VisionSources
                        }
                    ) {
                        print!("{}", eefn::vision_sources::render(&value)?);
                    } else if matches!(
                        command,
                        Commands::Workloads {
                            command: eefn::workload_sources::Action::CameraSources
                        }
                    ) {
                        print!("{}", eefn::camera_sources::render(&value)?);
                    } else {
                        print!("{}", eefn::workload_sources::render(&value)?);
                    }
                } else if matches!(command, Commands::Listening { .. }) {
                    if value["success"] == true {
                        print!("{}", eefn::listening::render(&value["result"])?);
                    } else {
                        println!(
                            "Listening consent outcome unconfirmed. Inspect `eefn listening show`; no automatic retry, workload or restart was sent."
                        );
                    }
                } else if matches!(command, Commands::Camera { .. }) {
                    if matches!(
                        command,
                        Commands::Camera {
                            command: eefn::camera_setup::Action::Check(_)
                        }
                    ) {
                        print!("{}", eefn::camera_check::render(&value)?);
                    } else if value["success"] == true {
                        print!("{}", eefn::camera_setup::render(&value["result"])?);
                    } else {
                        println!(
                            "Camera setup outcome unconfirmed. Inspect `eefn camera show` before deciding what to do; no automatic retry or restart was sent."
                        );
                    }
                } else if matches!(command, Commands::Relay { .. }) {
                    if value["success"] == true {
                        print!("{}", eefn::relay_setup::render(&value["result"])?);
                    } else {
                        println!(
                            "Relay setup outcome was not confirmed. Inspect `eefn relay show` before deciding what to do. No retry, restart or workload was sent."
                        );
                    }
                } else if matches!(command, Commands::Permissions { .. }) {
                    if value["success"] == true {
                        print!("{}", eefn::permission_commands::render(&value["result"])?);
                    } else {
                        println!(
                            "Permission outcome was not confirmed. Inspect `eefn permissions show` before deciding what to do. No automatic retry, restart or workload was sent."
                        );
                    }
                } else if matches!(
                    command,
                    Commands::Requests {
                        command: eefn::request_preview::RequestAction::Planning(
                            eefn::request_preview::PlanningAction::StopReceipt { .. }
                        )
                    }
                ) {
                    print!("{}", eefn::request_stop_receipt::render(&value)?);
                } else if matches!(
                    command,
                    Commands::Grants {
                        command: eefn::grants::GrantAction::StopReceipt { .. }
                    }
                ) {
                    let inspection: eefn::grants::stop::inspection::Inspection =
                        serde_json::from_value(value.clone())?;
                    print!("{}", eefn::grants::stop::inspection::render(&inspection)?);
                } else if let Commands::Grants {
                    command: eefn::grants::GrantAction::StopStatus { id },
                } = command
                {
                    print!("{}", eefn::workload_stop_exit::render(&value, id)?);
                } else if let Commands::Jobs {
                    command: eefn::job_commands::JobCommand::Stop { id },
                } = command
                {
                    print!("{}", eefn::job_commands::render_stop(&value, id)?);
                } else if let Commands::Jobs {
                    command: eefn::job_commands::JobCommand::StopStatus { id },
                } = command
                {
                    let node = load_file(&args.config)?.node_id;
                    print!(
                        "{}",
                        eefn::process_stop_status::render(
                            &value["data"],
                            &eefn::process_stop_status::Command { id: id.clone() },
                            Some(&node)
                        )?
                    );
                } else if matches!(
                    command,
                    Commands::Requests {
                        command: eefn::request_preview::RequestAction::Planning(
                            eefn::request_preview::PlanningAction::Result { .. }
                        )
                    }
                ) {
                    if let Some(text) = eefn::request_result::render_workload(&value)? {
                        print!("{text}");
                    } else {
                        println!("{}", serde_json::to_string_pretty(&value)?);
                    }
                } else if value.get("nodes").is_some() || value.get("report_type").is_some() {
                    println!("{}", serde_json::to_string_pretty(&value)?);
                } else {
                    println!(
                        "Node: {} ({})",
                        value["display_name"].as_str().unwrap_or(""),
                        value["node_id"].as_str().unwrap_or("")
                    );
                    println!(
                        "Advertised address: {}",
                        value
                            .pointer("/network/advertised_address")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("not configured")
                    );
                    println!("{}", serde_json::to_string_pretty(&value)?);
                }
                if value["success"].as_bool() == Some(false) {
                    bail!("command did not complete; inspect the result before retrying")
                }
                return Ok(());
            }
            Err(error) => {
                if args.json {
                    println!(
                        "{}",
                        serde_json::json!({"schema_version":1,"success":false,"error_code":"command_failed","error":error.to_string()})
                    );
                }
                return Err(error);
            }
        }
    }
    // Input is a client command: no ephemeral runtime, registration, pairing,
    // models or configuration writes if the node is not already running.
    if let Some(message) = &args.ask {
        let value = match execute_input_command(&args, message, None, None).await {
            Ok(value) => value,
            Err(error) => {
                if args.json {
                    println!(
                        "{}",
                        serde_json::json!({"schema_version":1,"report_type":"node_input_workflow",
                        "success":false,"error_code":"command_failed","error":error.to_string(),
                        "execution_authorized":false,"dispatched":false,"automatically_retried":false})
                    );
                }
                return Err(error);
            }
        };
        if args.json {
            println!("{}", serde_json::to_string(&value)?);
        } else {
            println!("{}", eefn::request_input::input_reply(&value));
        }
        if value["success"] == false {
            bail!("Input was not confirmed; inspect the receipt before retrying")
        }
        return Ok(());
    }
    startup_phase("service_lock");
    let _instance = if args.is_service() {
        match eefn::setup::service_instance_lock(&args.config).await? {
            Some(lock) => Some(lock),
            None => {
                if args.open_dashboard && !args.no_ui && cfg!(feature = "dashboard") {
                    let config = load_file(&args.config)?.dashboard.unwrap_or_default();
                    if config.ui_enabled {
                        eefn::setup::open_dashboard(&config.host, config.port);
                    }
                }
                return Ok(());
            }
        }
    } else {
        None
    };
    startup_phase("identity_initialize");
    let initial = eefn::setup::initialize_identity(&args.config)?;
    startup_phase("local_pairing");
    let _ = eefn::setup::pair_local(&args.config)?;
    startup_phase("configuration_load");
    let file = load_file(&args.config)?;
    let mut dashboard_config = file.dashboard.unwrap_or_default();
    startup_phase("service_construct");
    let dashboard = NodeService::new(
        args.config.clone(),
        initial["node_id"].as_str().unwrap().into(),
    );
    let interactive = args.is_service();
    if interactive {
        let service = dashboard.clone();
        tokio::spawn(async move { service.chat.run(&service).await });
        let service = dashboard.clone();
        tokio::spawn(async move { service.join_on_this_pc().await });
    }
    startup_phase("api_start");
    let mut dashboard_task = if dashboard_config.enabled && interactive {
        Some(
            dashboard
                .start_api(
                    &dashboard_config.host,
                    dashboard_config.port,
                    !args.no_ui && dashboard_config.ui_enabled,
                )
                .await?,
        )
    } else {
        None
    };
    startup_phase("api_started");
    // Helper programs of enabled modules run while eefn runs.
    let _module_services = tokio::spawn(eefn::module_services::run(args.config.clone()));
    if dashboard_task.is_some()
        && let Some(path) = eefn::local_commands::node_advertisement_path()
        && let Err(error) = eefn::local_commands::advertise_node(&path, &args.config)
    {
        warn!(%error, "could not tell the tray where this eef node's settings are");
    }
    if args.open_dashboard
        && !args.no_ui
        && dashboard_config.ui_enabled
        && cfg!(feature = "dashboard")
        && dashboard_task.is_some()
    {
        eefn::setup::open_dashboard(&dashboard_config.host, dashboard_config.port);
    }
    let discovery = if interactive {
        let dashboard = dashboard.clone();
        let path = args.config.clone();
        Some(tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(3)).await;
                if let Err(error) = dashboard.discover_local(&path) {
                    warn!(%error,"local discovery");
                }
            }
        }))
    } else {
        None
    };
    let mut handoff = false;
    let shutdown_barrier: ModelShutdownBarrier = Arc::new(std::sync::Mutex::new(None));
    let next_startup: Arc<std::sync::Mutex<Option<eefn::model_activation::StartupConfiguration>>> =
        Arc::new(std::sync::Mutex::new(None));
    loop {
        let startup = next_startup
            .lock()
            .unwrap()
            .take()
            .or_else(|| dashboard.capture_runtime_configuration().ok());
        if let Some(file) = startup
            .as_ref()
            .and_then(|s| serde_json::from_value::<FileConfig>(s.value().clone()).ok())
        {
            let next = file.dashboard.unwrap_or_default();
            if let Some(api) = &dashboard_task {
                api.set_ui_enabled(!args.no_ui && next.ui_enabled);
            }
            dashboard_config.ui_enabled = next.ui_enabled;
            if interactive
                && (next.host != dashboard_config.host
                    || next.port != dashboard_config.port
                    || next.enabled != dashboard_config.enabled)
            {
                let replacement = if next.enabled {
                    Some(
                        dashboard
                            .start_api(&next.host, next.port, !args.no_ui && next.ui_enabled)
                            .await?,
                    )
                } else {
                    None
                };
                if let Some(task) = dashboard_task.take() {
                    task.abort();
                }
                dashboard_task = replacement;
                dashboard_config = next;
            }
        }
        {
            let mut status = dashboard.live.lock().unwrap();
            status["connection"] = serde_json::json!({"state":"starting"});
            status["startup_issues"] = serde_json::json!([]);
        }
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let signal = async {
            let interrupted = eefn::console::interruption();
            tokio::pin!(interrupted);
            loop {
                tokio::select! {
                    biased;
                    _ = &mut interrupted => {dashboard.cancel_model_activation();break StopReason::Exit},
                    _ = dashboard.restart.notified() => {dashboard.cancel_model_activation();break StopReason::Restart},
                    _ = dashboard.model_activation_ready.notified()=>match dashboard.claim_model_activation() {
                        Ok(Some(configuration))=>{*next_startup.lock().unwrap()=Some(configuration);break StopReason::ModelActivation},
                        Ok(None)=>{},
                        Err(_)=>warn!("Model activation admission unconfirmed; current runtime retained"),
                    }
                }
            }
        };
        startup_phase("runtime_start");
        let (result, reason) = supervise_runtime(
            Box::pin(run_node(
                &args,
                install_dir.clone(),
                dashboard.clone(),
                stopped,
                shutdown_barrier.clone(),
                startup,
            )),
            signal,
            stop,
        )
        .await;
        let mut model_only_restart = reason == Some(StopReason::ModelActivation);
        if reason == Some(StopReason::Exit) {
            if let Err(error) = result {
                warn!(%error, "owned model shutdown unconfirmed");
            }
            break;
        }
        if result.is_err() || reason.is_none() {
            dashboard.cancel_model_activation();
            next_startup.lock().unwrap().take();
            model_only_restart = false;
            if !interactive {
                return result;
            }
            if let Err(error) = result {
                warn!(%error, "device needs attention");
                dashboard.live.lock().unwrap()["connection"] =
                    serde_json::json!({"state":"error","last_error":format!("{error:#}")});
            }
            // An uncertain cleanup never automatically starts another runtime.
            // A subsequent explicit restart retries the same retained barrier.
            tokio::select! { _=dashboard.restart.notified()=>{}, _=eefn::console::interruption()=>break }
        }
        if !model_only_restart
            && shutdown_barrier.lock().unwrap().is_none()
            && eefn::updater::restart_required(&install_dir, eefn::VERSION, "eefn")?
        {
            handoff = true;
            break;
        }
    }
    if let Some(task) = dashboard_task {
        task.abort();
    }
    if let Some(task) = discovery {
        task.abort();
    }
    drop(_instance);
    if handoff {
        eefn::updater::handoff_if_selected(&install_dir, eefn::VERSION, "eefn")?;
    }
    Ok(())
}

struct AbortTask(tokio::task::JoinHandle<()>);
impl Drop for AbortTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

type ModelShutdownBarrier = Arc<std::sync::Mutex<Option<Arc<ModelServer>>>>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StopReason {
    Restart,
    Exit,
    ModelActivation,
}

async fn supervise_runtime(
    runtime: impl std::future::Future<Output = Result<()>>,
    signal: impl std::future::Future<Output = StopReason>,
    stop: tokio::sync::watch::Sender<bool>,
) -> (Result<()>, Option<StopReason>) {
    tokio::pin!(runtime);
    tokio::select! {
        result = &mut runtime => (result, None),
        reason = signal => {
            stop.send_replace(true);
            (runtime.await, Some(reason))
        }
    }
}

async fn run_node(
    args: &Args,
    install_dir: PathBuf,
    dashboard: Arc<NodeService>,
    mut stopped: tokio::sync::watch::Receiver<bool>,
    barrier: ModelShutdownBarrier,
    startup: Option<eefn::model_activation::StartupConfiguration>,
) -> Result<()> {
    let _repair_setup = eefn::package_setup::spawn_until("eefn", stopped.clone());
    let previous = barrier.lock().unwrap().clone();
    if let Some(previous) = previous {
        previous.stop().await.context(
            "previous owned model shutdown remains unconfirmed; no replacement runtime started",
        )?;
        *barrier.lock().unwrap() = None;
    }
    if *stopped.borrow() {
        return Ok(());
    }
    let startup = match startup {
        Some(s) => s,
        None => dashboard.capture_runtime_configuration()?,
    };
    let mut file: FileConfig = serde_json::from_value(startup.value().clone())?;
    let component_layout = eefn::runtime_layout::RuntimeLayout::current()?;
    let development_root = std::env::current_dir().ok();
    file.model_lifecycle.validate()?;
    file.local_activity.validate()?;
    merge_args(&mut file, &args);
    file.network.validate()?;

    if args.rollback {
        let version = eefn::updater::rollback(&install_dir)?;
        println!("rolled back to {version}");
        return Ok(());
    }
    let manifest = file
        .update
        .as_ref()
        .and_then(|update| update.manifest_url.clone());
    if args.check_update {
        let dev_mode = eefn::dev_mode::enabled(&args.config);
        if manifest.is_none() && !dev_mode {
            bail!("no update.manifest_url configured")
        }
        let current = std::fs::read_to_string(install_dir.join("current.txt"))
            .unwrap_or_else(|_| eefn::VERSION.into());
        println!(
            "{}",
            serde_json::to_string_pretty(
                &eefn::updater::check_followed(
                    manifest.as_deref(),
                    "eefn",
                    current.trim(),
                    Duration::from_secs(30),
                    dev_mode,
                )
                .await?
            )?
        );
        return Ok(());
    }

    let ollama_url = args
        .ollama_url
        .clone()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            file.models
                .as_ref()
                .and_then(|models| models.ollama.as_ref())
                .and_then(|ollama| ollama.base_url.clone())
        })
        .unwrap_or_else(|| "http://127.0.0.1:11434".into());
    if args.list_ollama_models {
        let models = eefn::installed_ollama_models(&reqwest::Client::new(), &ollama_url)
            .await
            .with_context(|| format!("could not query Ollama at {ollama_url}"))?;
        println!("{}", serde_json::to_string_pretty(&models)?);
        return Ok(());
    }

    if file.node_id.is_empty() {
        file.node_id = default_node_id()
    }
    eefn::network::validate_remote_node_id(&file.node_id)?;
    if file.name.is_empty() {
        file.name = file.node_id.clone()
    }

    if !file.endpoints.is_empty() {
        validate_secret(&file.psk)?;
    } else if args.ask.is_some() {
        bail!("--ask requires at least one configured eef coordinator")
    } else {
        warn!("no eef coordinator configured; node remains available through its local dashboard");
    }

    let ollama_models = if args.selected_models.is_empty() {
        file.models
            .as_ref()
            .and_then(|models| models.ollama.as_ref())
            .map(|ollama| ollama.selected.clone())
            .unwrap_or_default()
    } else {
        args.selected_models
            .iter()
            .map(|value| parse_selected_model(value))
            .collect::<Result<Vec<_>>>()?
    };
    let provider = file
        .models
        .as_ref()
        .map(|models| models.provider.trim().to_ascii_lowercase())
        .filter(|provider| !provider.is_empty())
        .unwrap_or_else(auto_provider);
    if !matches!(provider.as_str(), "auto" | "ollama" | "llamacpp") {
        bail!("models.provider must be auto, ollama, or llamacpp")
    }
    // A models folder adds a slot for each GGUF file in it.
    if let Some(llama) = file.models.as_mut().and_then(|m| m.llamacpp.as_mut()) {
        if let Some(folder) = llama.folder.clone() {
            let folder = resolve_relative(&args.config, &folder);
            match eefn::gguf::scan(&folder) {
                Ok(found) => {
                    let added =
                        folder_slots(&llama.slots, &args.config, found, llama.folder_gpu_layers);
                    info!(folder = %folder.display(), models = added.len(), "models folder read");
                    llama.slots.extend(added);
                }
                Err(error) => warn!(%error, "models folder not read"),
            }
        }
    }
    let gguf_configured = file
        .models
        .as_ref()
        .and_then(|models| models.llamacpp.as_ref())
        .is_some_and(|config| !config.slots.is_empty());
    // auto defaults to llama.cpp: a configured GGUF wins, and Ollama is
    // probed only when there is none (docs/MODEL-BACKENDS.md).
    let ollama_available = !(provider == "auto" && gguf_configured)
        && startup_ollama_available(&provider, &ollama_url).await;
    let (use_ollama, use_llamacpp) = choose_backend(&provider, gguf_configured, ollama_available);
    info!(%provider, ollama_probed = provider != "llamacpp", ollama_available, use_ollama, use_llamacpp, "model provider selected");

    let llama_binary = file
        .models
        .as_ref()
        .and_then(|models| models.llamacpp.as_ref())
        .map(|config| {
            component_layout.model_binary(&args.config, &config.binary, &default_llama_binary())
        })
        .unwrap_or_else(|| {
            component_layout.model_binary(
                &args.config,
                &default_llama_binary(),
                &default_llama_binary(),
            )
        });
    // A graphics-card llama.cpp module the person installed wins over the
    // bundled CPU build; without a bundled one, the eef.llamacpp module's.
    // A llama-server named in the config always wins.
    let named = file
        .models
        .as_ref()
        .and_then(|models| models.llamacpp.as_ref())
        .is_some_and(|config| config.binary != default_llama_binary());
    let (llama_binary, llama_libraries) = match eefn::modules::installed_llama_server(&args.config)
    {
        Some(module) if !named && (module.is_gpu() || !llama_binary.is_file()) => {
            info!(module = module.module, "llama-server from a module");
            (module.binary, module.library_dirs)
        }
        _ => (llama_binary, Vec::new()),
    };
    let gguf_models = file
        .models
        .as_ref()
        .and_then(|models| models.llamacpp.as_ref())
        .map_or(0, |config| config.slots.len().min(u32::MAX as usize) as u32);
    let model_server = if use_llamacpp {
        file.models
            .as_ref()
            .and_then(|models| models.llamacpp.as_ref())
            .map(|config| {
                ModelServer::with_libraries(
                    llama_binary.clone(),
                    llama_libraries.clone(),
                    config
                        .slots
                        .iter()
                        .cloned()
                        .map(|mut slot| {
                            slot.model_path = resolve_relative(&args.config, &slot.model_path);
                            if let Some(path) = &slot.mmproj_path {
                                slot.mmproj_path = Some(resolve_relative(&args.config, path));
                            }
                            slot
                        })
                        .collect(),
                )
            })
    } else {
        None
    };
    if let Some(server) = &model_server {
        *barrier.lock().unwrap() = Some(server.clone());
    }

    let active_ollama_models = if use_ollama {
        ollama_models
    } else {
        Vec::new()
    };
    let mut permissions = file.permissions.clone();
    if !file.allowed_roots.is_empty() {
        permissions.filesystem.roots = file.allowed_roots.clone();
        permissions.filesystem.read = true;
    }
    if file.allow_write {
        permissions.filesystem.write = true;
    }
    // The bypass loads every add-on; what is allowed is still asked each time.
    let media = if dashboard.start_bypass() {
        eefn::bypass::open(&permissions).media
    } else {
        permissions.media.clone()
    };
    let mut engine = NodeEngine::new(false, vec![], install_dir.clone())?
        .with_resources(file.node_id.clone(), file.metadata.clone())?
        .with_service(dashboard.clone())
        .with_policy(permissions)?
        .with_pipeline_runtime()
        .with_update_manifest(manifest)
        .with_model_request_preferences(&file.model_lifecycle)?
        .with_ollama(ollama_url.clone(), active_ollama_models.iter().cloned())?;
    if let Some(server) = &model_server {
        engine = engine.with_model_server(server.clone())
    }
    let hardware = eefn::setup::hardware().await;
    let camera_detected = hardware["inventory_available"].as_bool() != Some(true)
        || hardware["devices"].as_array().is_some_and(|list| {
            list.iter()
                .any(|device| matches!(device["PNPClass"].as_str(), Some("Camera" | "Image")))
        });
    // modules.json can switch off the bundled Python runtime, media and input
    // plugins (eefn modules disable ...). Without a record they run as in 0.4.
    // An unreadable record switches them off rather than guessing.
    let (python_module, media_module, input_module) = {
        let manifests = eefn::modules::catalogue();
        match eefn::modules::State::load(&eefn::modules::State::path_for(&args.config)) {
            Ok(state) => {
                let permits = |id: &str| state.permits(id, &manifests);
                (
                    permits("eef.python"),
                    permits("eef.media"),
                    permits("eef.input"),
                )
            }
            Err(error) => {
                warn!(%error, "module state unreadable; optional modules stay off");
                (false, false, false)
            }
        }
    };
    // An upgrade from an eef node that bundled Python keeps that runtime,
    // recorded as the eef.python module where it is.
    if let Ok(layout) = eefn::runtime_layout::RuntimeLayout::current() {
        let folders = layout.earlier_python_folders();
        match eefn::modules::keep_earlier_python(&args.config, &folders) {
            Ok(Some(folder)) => info!(
                folder = %folder.display(),
                "kept the earlier bundled Python as the eef.python module"
            ),
            Ok(None) => {}
            Err(error) => warn!(%error, "could not record the earlier bundled Python"),
        }
    }
    match eefn::modules::add_shipped_here(&args.config) {
        Ok(added) => added
            .iter()
            .for_each(|module| info!(%module, "added a module that comes with eefn")),
        Err(error) => {
            warn!(
                error = format!("{error:#}"),
                "could not add a module that comes with eefn"
            );
        }
    }
    // A core-only eef node has no Python: nothing configured, no EEF_PYTHON,
    // no eef.python module and none bundled. Then Python features are simply
    // not requested, instead of failing to start an interpreter.
    let python_module = python_module && python_present(&args.config, &file.python, &args.python);
    let media_module = media_module && python_module;
    let input_module = input_module && python_module;
    let builtin_plugins = [
        (media_module && media.microphone, "microphone.py"),
        (media_module && media.audio_output, "audio_output.py"),
        (media_module && media.tts, "tts.py"),
        (media_module && media.camera && camera_detected, "camera.py"),
        (media_module && media.screen_capture, "screen_capture.py"),
        (input_module && media.input_control, "input_control.py"),
    ];
    use eefn::python::{
        InterpreterStartup, PluginStartupCounts, PluginStartupFailure, PythonStartup,
    };
    let requested_builtins = builtin_plugins
        .iter()
        .filter(|(enabled, _)| *enabled)
        .count();
    let requested = python_module
        && python_runtime_requested(
            requested_builtins,
            &file.python_plugins,
            media_module && media.camera,
            &file.metadata,
        );
    let mut python_startup = PythonStartup {
        complete: !requested,
        interpreter: if requested {
            InterpreterStartup::Checking {}
        } else {
            InterpreterStartup::NotRequested {}
        },
        builtin_plugins: PluginStartupCounts {
            requested: requested_builtins.min(u32::MAX as usize) as u32,
            ..Default::default()
        },
        custom_plugins: PluginStartupCounts {
            requested: file.python_plugins.len().min(u32::MAX as usize) as u32,
            ..Default::default()
        },
    };
    dashboard.record_python_startup(&python_startup);
    dashboard.live.lock().unwrap()["python_bridge"] = serde_json::Value::Null;
    // A configured interpreter wins, then EEF_PYTHON, then an installed
    // eef.python module, then the Python bundled with this eef node.
    let executable = python_for_startup(&args.config, file.python.clone(), args.python.is_some())
        .or_else(|| {
            std::env::var_os("EEF_PYTHON")
                .is_none()
                .then(|| eefn::modules::installed_python(&args.config))
                .flatten()
        });
    let configured = PythonRuntime::discover(executable)
        .map(|runtime| runtime.with_limits(file.python_bridge.clone()))
        .transpose();
    if let Ok(Some(selected)) = &configured {
        engine = engine.with_python_check_runtime(Arc::new(selected.clone()));
    }
    if requested {
        let runtime = match configured {
            Ok(Some(runtime)) => match runtime.check_availability().await {
                Ok(()) => {
                    python_startup.interpreter = InterpreterStartup::Available {};
                    Some(Arc::new(runtime))
                }
                Err(reason) => {
                    python_startup.interpreter = InterpreterStartup::Failed { reason };
                    None
                }
            },
            Ok(None) => {
                python_startup.interpreter = InterpreterStartup::NotConfigured {};
                None
            }
            Err(_) => {
                python_startup.interpreter = InterpreterStartup::InvalidLimits {};
                None
            }
        };
        dashboard.record_python_startup(&python_startup);
        if let Some(runtime) = runtime {
            engine = engine.with_python_runtime(runtime.clone());
            dashboard.live.lock().unwrap()["python_bridge"] = serde_json::json!(runtime.limits());
            info!(python = %runtime.executable().display(), "Python plugin runtime enabled");
            for (_, filename) in builtin_plugins.iter().filter(|(enabled, _)| *enabled) {
                let load =
                    match component_layout.builtin_plugin(filename, development_root.as_deref()) {
                        Ok(path) => engine
                            .add_python_plugin(runtime.clone(), path)
                            .await
                            .map_err(|error| {
                                let reason = PluginStartupFailure::from_error(&error);
                                (error, reason)
                            }),
                        Err(error) => Err((error, PluginStartupFailure::Lookup {})),
                    };
                python_startup
                    .builtin_plugins
                    .record(load.as_ref().err().map(|(_, reason)| *reason));
                dashboard.record_python_startup(&python_startup);
                if let Err((error, _)) = load {
                    warn!(plugin = %filename, %error, "built-in plugin unavailable; node core will remain connected");
                    dashboard.record_startup_issue(
                        eefn::service::StartupIssue::BuiltinPluginUnavailable,
                    );
                }
            }
            for plugin in &file.python_plugins {
                let path = resolve_relative(&args.config, plugin);
                let load = engine
                    .add_custom_plugin(runtime.clone(), path.clone(), &args.config)
                    .await;
                python_startup
                    .custom_plugins
                    .record(load.as_ref().err().map(PluginStartupFailure::from_error));
                dashboard.record_python_startup(&python_startup);
                if let Err(error) = load {
                    warn!(plugin = %path.display(), %error, "Python plugin not loaded; it runs in the sandbox, and if it needs more: eefn modules allow <plugin>");
                    dashboard
                        .record_startup_issue(eefn::service::StartupIssue::CustomPluginUnavailable);
                }
            }
        } else {
            warn!(
                "Python runtime unavailable; node core will remain connected without Python capabilities"
            );
            dashboard.record_startup_issue(eefn::service::StartupIssue::PythonRuntimeUnavailable);
        }
        python_startup.complete = true;
        dashboard.record_python_startup(&python_startup);
    }
    let peer_runtime = if file.permissions.peer_transfers.enabled {
        engine = engine
            .with_peer_admission()
            .with_peer_receive_address(file.peer_destination_address)?;
        match eefn::peer::runtime::FiniteRuntime::audio(
            &file.node_id,
            &file.metadata,
            file.peer_destination_address,
        ) {
            Ok(runtime) => Some(runtime),
            Err(_) => {
                dashboard.record_startup_issue(eefn::service::StartupIssue::PeerRuntimeUnavailable);
                None
            }
        }
    } else {
        None
    };
    dashboard.live.lock().unwrap()["peer_transport"] = serde_json::json!({"requested":file.permissions.peer_transfers.enabled,
        "configured":peer_runtime.is_some(),"destination_address":file.peer_destination_address});
    if *stopped.borrow() {
        if let Some(server) = &model_server {
            server.stop().await?;
            *barrier.lock().unwrap() = None;
        }
        return Ok(());
    }
    let engine = Arc::new(engine);
    let runtime_id = uuid::Uuid::new_v4().to_string();
    dashboard.adopt_runtime_configuration(&runtime_id, &startup, |status, pending| {
        status["hardware"] = hardware;
        status["runtime_id"] = serde_json::json!(runtime_id);
        status["peer_transfer"] = serde_json::Value::Null;
        status["control_local_ip"] = serde_json::Value::Null;
        status["metadata"] = serde_json::json!(file.metadata.advertised(&engine.capabilities()));
        status["network"] = serde_json::json!(file.network);
        status["name"] = serde_json::json!(file.name);
        status["permissions"] = serde_json::json!(file.permissions);
        status["pending_restart"] = serde_json::json!(pending);
        status["setup_model_overrides"] = serde_json::json!(
            !args.selected_models.is_empty()
                || args.ollama_url.as_ref().is_some_and(|u| !u.is_empty())
        );
        // Preserve command-line selections before async registration fills inventory.
        status["setup_existing_applied_models"] = serde_json::json!(
            !active_ollama_models.is_empty()
                || (use_llamacpp
                    && file
                        .models
                        .as_ref()
                        .and_then(|m| m.llamacpp.as_ref())
                        .is_some_and(|m| !m.slots.is_empty()))
        );
        status["models"] = serde_json::json!([]);
        status["capabilities"] = serde_json::json!(engine.capabilities());
        status["connection"] =
            serde_json::json!({"state":if file.connection_enabled {"waiting"} else {"paused"}});
    })?;
    let _preview_runtime = dashboard.attach_preview_runtime_with_policy(
        &engine,
        runtime_id.clone(),
        file.input_workflow,
    );
    let model_runtime = dashboard.bind_model_runtime_with_policy(
        &engine,
        runtime_id.clone(),
        file.model_lifecycle.clone(),
        file.model_lifecycle_revision,
    )?;
    let client = if file.endpoints.is_empty() || !file.connection_enabled {
        None
    } else {
        Some(
            NodeClient::new(
                NodeClientConfig {
                    auth_mode: file.auth_mode,
                    coordinator_certificate: file.coordinator_certificate,
                    request_limits: file.request_limits,
                    network: file.network,
                    metadata: file.metadata,
                    endpoints: file.endpoints,
                    node_id: file.node_id,
                    name: file.name,
                    psk: file.psk,
                    heartbeat_seconds: file.heartbeat_seconds.unwrap_or(3.0),
                    allow_write: file.allow_write,
                    allowed_roots: file.allowed_roots,
                    python: file.python,
                    python_plugins: file.python_plugins,
                    update_manifest: file
                        .update
                        .as_ref()
                        .and_then(|update| update.manifest_url.clone()),
                    ollama_url,
                    ollama_models: active_ollama_models,
                    local_activity: file.local_activity.clone(),
                    active_backend: if use_ollama {
                        Some("ollama".into())
                    } else if use_llamacpp && gguf_models > 0 {
                        Some("llamacpp".into())
                    } else {
                        None
                    },
                    llama_binary: Some(llama_binary.clone()),
                    gguf_models,
                    probe_ollama: provider != "llamacpp",
                    epoch_fence: Some(args.config.clone()),
                },
                engine.clone(),
            )?
            .with_grants(&eefn::grants::journal_path(&args.config), file.grants)
            .with_status(dashboard.live.clone())
            .with_registration_runtime(&runtime_id)?
            .with_submissions(dashboard.submissions.clone())
            .with_module_endpoints(&args.config)
            .with_own_pc(),
        )
    };
    let client = match (client, peer_runtime) {
        (Some(client), Some(runtime)) => Some(client.with_peer_runtime(runtime)?),
        (client, _) => client,
    };
    if let Err(error) = eefn::coordinator_epoch::start(&args.config) {
        warn!(%error, "no coordinator can be used until this is repaired");
    }
    // A bad list must not keep this eef node from its main coordinator.
    let backups = eefn::backup::load_saved(&args.config).unwrap_or_else(|error| {
        warn!(%error, "backup coordinators are not used");
        vec![]
    });
    let client = client
        .map(|client| client.with_backups(&backups))
        .transpose()?;
    // Scoped futures, not detached tasks: runtime restart drops model startup
    // and process monitoring before another runtime begins.
    let model_startup = async {
        if let Some(server) = &model_server {
            if model_runtime.policy().startup == eefn::model_lifecycle_policy::StartupMode::Eager {
                let mut snapshot = server.models()?;
                for model in &mut snapshot {
                    model["model_metadata"]["lifecycle"] = serde_json::json!("loading");
                }
                dashboard.live.lock().unwrap()["models"] = serde_json::json!(snapshot);
                if let Err(error) = server
                    .start(Duration::from_secs(
                        model_runtime.policy().load_timeout_seconds,
                    ))
                    .await
                {
                    warn!(%error, "local models unavailable; node core remains controllable");
                    dashboard
                        .record_startup_issue(eefn::service::StartupIssue::LlamacppStartupFailed);
                }
            }
            {
                let mut status = dashboard.live.lock().unwrap();
                // llama.cpp and Ollama are mutually exclusive providers here. Keep
                // this local snapshot inspectable even while eef is unreachable.
                status["models"] = serde_json::json!(server.models()?);
                status["capabilities"] = serde_json::json!(engine.capabilities());
            }
            let mut changes = server.subscribe();
            loop {
                let monitor = server.monitor_processes();
                tokio::pin!(monitor);
                loop {
                    tokio::select! {
                        result=&mut monitor=>{if let Err(error)=result {warn!(%error,"owned model process failed; inspect lifecycle before explicit reload");}break;},
                        _=changes.changed()=>{},
                    }
                    let mut status = dashboard.live.lock().unwrap();
                    status["models"] = serde_json::json!(server.models()?);
                    status["capabilities"] = serde_json::json!(engine.capabilities());
                }
                {
                    let mut status = dashboard.live.lock().unwrap();
                    status["models"] = serde_json::json!(server.models()?);
                    status["capabilities"] = serde_json::json!(engine.capabilities());
                }
                changes.changed().await?;
            }
        }
        std::future::pending::<Result<()>>().await
    };
    let run = async {
        let update_task =
            start_update_monitor(file.update.as_ref(), install_dir.clone(), dashboard.clone())?
                .map(AbortTask);
        if let Some(client) = &client {
            client.run().await?;
        } else {
            std::future::pending::<Result<()>>().await?;
        }
        drop(update_task);
        Ok::<(), anyhow::Error>(())
    };
    let result = tokio::select! {
        biased;
        result = async {
            if !*stopped.borrow() { stopped.changed().await?; }
            Ok::<(), anyhow::Error>(())
        } => result,
        result = model_startup => result,
        result = run => result,
        result = model_runtime.run()=>result,
        result = Box::pin(eefn::model_setup::run(dashboard.clone(),runtime_id.clone()))=>result,
    };
    eefn::model_setup::interrupt(&dashboard, &runtime_id);
    model_runtime.begin_shutdown();
    if let Some(server) = &model_server {
        server
            .stop()
            .await
            .context("owned model shutdown unconfirmed; replacement runtime is blocked")?;
        *barrier.lock().unwrap() = None;
    }
    result
}

fn start_update_monitor(
    config: Option<&UpdateConfig>,
    install_dir: PathBuf,
    dashboard: Arc<eefn::NodeService>,
) -> Result<Option<tokio::task::JoinHandle<()>>> {
    let Some(config) = config else {
        return Ok(None);
    };
    let url = config
        .manifest_url
        .clone()
        .filter(|value| !value.trim().is_empty());
    // With no stable feed, dev mode alone can still be followed; it is read
    // again before each check (eefn::dev_mode).
    if url.is_none() && !dashboard.dev_mode() {
        return Ok(None);
    }
    let policy = config.policy.trim().to_lowercase();
    if policy == "off" || policy == "disabled" {
        return Ok(None);
    }
    if !matches!(policy.as_str(), "prompt" | "notify" | "auto" | "automatic") {
        bail!(
            "unknown update policy '{}'; use off, prompt, or auto",
            config.policy
        )
    }
    let interval = Duration::from_secs(config.check_interval_seconds.max(300));
    Ok(Some(tokio::spawn(async move {
        loop {
            let dev_mode = dashboard.dev_mode();
            match dashboard.observe_update_feed(url.as_deref()).await {
                Ok(check) if check.update_available => {
                    info!(current = %check.current_version, latest = %check.latest_version, test_build = check.test_build, %policy, "eef node update available");
                    if matches!(policy.as_str(), "auto" | "automatic") {
                        match eefn::updater::apply_followed(
                            url.as_deref(),
                            &install_dir,
                            Duration::from_secs(180),
                            "eefn",
                            eefn::VERSION,
                            Some(&check),
                            || dashboard.dev_mode(),
                            || Ok(()),
                        )
                        .await
                        {
                            Ok(applied) => {
                                dashboard.record_staged_update(&applied);
                                warn!(version = %applied.new_version, "eef node update installed; restart required");
                                return;
                            }
                            Err(error) => warn!(%error, "eef node automatic update failed"),
                        }
                    }
                }
                Ok(_) => {}
                Err(error) => warn!(%error, "eef node update check failed"),
            }
            tokio::time::sleep(interval).await;
        }
    })))
}

fn load_file(path: &Path) -> Result<FileConfig> {
    if !path.is_file() {
        return Ok(FileConfig::default());
    }
    serde_json::from_slice(&std::fs::read(path)?)
        .with_context(|| format!("parse {}", path.display()))
}

fn merge_args(file: &mut FileConfig, args: &Args) {
    if !args.endpoints.is_empty() {
        file.endpoints = args
            .endpoints
            .iter()
            .map(|endpoint| CoordinatorEndpoint::new(endpoint, 0))
            .collect()
    }
    if let Some(value) = &args.node_id {
        file.node_id = value.clone()
    }
    if let Some(value) = &args.name {
        file.name = value.clone()
    }
    if let Some(value) = args.psk.as_ref().filter(|value| !value.is_empty()) {
        file.psk = value.clone()
    }
    if args.allow_write {
        file.allow_write = true
    }
    if !args.allowed_roots.is_empty() {
        file.allowed_roots = args.allowed_roots.clone()
    }
    if let Some(value) = &args.python {
        file.python = Some(value.clone())
    }
    if !args.python_plugins.is_empty() {
        file.python_plugins.extend(args.python_plugins.clone())
    }
}

fn validate_secret(psk: &str) -> Result<()> {
    if psk.len() < 12 || psk.eq_ignore_ascii_case("change-me-eef") || psk.contains("CHANGE_ME") {
        bail!("refusing placeholder/short PSK; configure a secret of at least 12 characters")
    }
    Ok(())
}

fn default_node_id() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "host".into());
    format!("node-{}", host.to_lowercase())
}

fn resolve_relative(config: &Path, value: &Path) -> PathBuf {
    if value.is_absolute() {
        return value.to_path_buf();
    }
    config
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(value)
}

fn python_runtime_requested(
    builtin_plugins: usize,
    custom_plugins: &[PathBuf],
    camera_allowed: bool,
    metadata: &eefn::context::NodeMetadata,
) -> bool {
    // An owner-bound camera source can be RTSP without a local webcam. Its
    // interpreter is independent of optional one-shot camera plugin discovery.
    builtin_plugins > 0
        || !custom_plugins.is_empty()
        || (camera_allowed
            && metadata.resources.iter().any(|resource| {
                resource.available
                    && eefn::workload_leases::definition::camera_resource_digest(resource).is_ok()
            }))
}

/// Whether any Python is there to run: configured, EEF_PYTHON, an installed
/// eef.python module, or one in this eef node's folder. Only a core-only
/// package (bundle.json names python_module) counts as having none; a package
/// that ships Python but lost it still reports the missing runtime, and a
/// development build still looks on PATH, as before.
fn python_present(
    config: &Path,
    configured: &Option<PathBuf>,
    command_line: &Option<PathBuf>,
) -> bool {
    configured.is_some()
        || command_line.is_some()
        || std::env::var_os("EEF_PYTHON").is_some()
        || eefn::modules::installed_python(config).is_some()
        || eefn::runtime_layout::RuntimeLayout::current()
            .ok()
            .is_none_or(|layout| {
                layout.ships_python() || layout.bundled_python().is_some_and(|path| path.is_file())
            })
}

fn python_for_startup(
    config: &Path,
    value: Option<PathBuf>,
    command_line: bool,
) -> Option<PathBuf> {
    value.map(|value| {
        if command_line {
            value
        } else {
            eefn::runtime_layout::config_path(config, &value)
        }
    })
}

fn parse_selected_model(value: &str) -> Result<SelectedModel> {
    let (model_id, modality) = value
        .rsplit_once('=')
        .context("--select-model must use MODEL_ID=TEXT or MODEL_ID=VLM")?;
    let modality = modality.to_ascii_lowercase();
    if model_id.trim().is_empty() || !matches!(modality.as_str(), "text" | "vlm") {
        bail!("--select-model must use MODEL_ID=TEXT or MODEL_ID=VLM")
    }
    Ok(SelectedModel {
        model_id: model_id.trim().into(),
        modality,
        hints: Default::default(),
    })
}

/// Which backend a provider setting uses: `(ollama, llamacpp)`. `auto`
/// prefers llama.cpp whenever a GGUF is configured, falls back to a running
/// Ollama, and otherwise stays on llama.cpp.
fn choose_backend(provider: &str, gguf_configured: bool, ollama_available: bool) -> (bool, bool) {
    match provider {
        "ollama" => (true, false),
        "llamacpp" => (false, true),
        _ if gguf_configured || !ollama_available => (false, true),
        _ => (true, false),
    }
}

async fn startup_ollama_available(provider: &str, url: &str) -> bool {
    // An explicit GGUF selection must not query an unrelated provider during
    // startup. Automatic selection keeps the existing bounded inventory probe.
    provider != "llamacpp"
        && eefn::installed_ollama_models(&reqwest::Client::new(), url)
            .await
            .is_ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn auto_defaults_to_llamacpp_and_uses_ollama_only_without_a_gguf() {
        use super::choose_backend;
        assert_eq!(choose_backend("auto", true, true), (false, true));
        assert_eq!(choose_backend("auto", false, false), (false, true));
        assert_eq!(choose_backend("auto", false, true), (true, false));
        assert_eq!(choose_backend("ollama", true, false), (true, false));
        assert_eq!(choose_backend("llamacpp", false, true), (false, true));
    }
    #[tokio::test]
    async fn explicit_gguf_startup_skips_inventory_while_auto_and_ollama_still_probe() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (seen, mut observations) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            for success in [true, true, false] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let mut filled = 0;
                while !request[..filled].windows(4).any(|part| part == b"\r\n\r\n") {
                    assert!(filled < request.len());
                    let bytes = socket.read(&mut request[filled..]).await.unwrap();
                    assert!(bytes > 0);
                    filled += bytes;
                }
                assert!(request[..filled].starts_with(b"GET /api/tags HTTP/1.1\r\n"));
                seen.send(()).unwrap();
                let response: &[u8] = if success {
                    b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{\"models\":[]}"
                } else {
                    b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                };
                socket.write_all(response).await.unwrap();
            }
        });
        assert!(!super::startup_ollama_available("llamacpp", &url).await);
        assert!(matches!(
            observations.try_recv(),
            Err(tokio::sync::mpsc::error::TryRecvError::Empty)
        ));
        for provider in ["auto", "ollama"] {
            assert!(super::startup_ollama_available(provider, &url).await);
            observations.recv().await.unwrap();
        }
        assert!(!super::startup_ollama_available("auto", &url).await);
        observations.recv().await.unwrap();
        server.await.unwrap();
    }

    #[test]
    fn explicit_camera_source_requests_python_without_a_discovered_webcam_plugin() {
        let mut metadata: eefn::context::NodeMetadata = serde_json::from_value(serde_json::json!({
            "resources":[{"id":"camera","capability":"camera.capture","parameters":{"device":"rtsp://camera.invalid/live"}}]
        })).unwrap();
        assert!(super::python_runtime_requested(0, &[], true, &metadata));
        assert!(!super::python_runtime_requested(0, &[], false, &metadata));
        metadata.resources[0].available = false;
        assert!(!super::python_runtime_requested(0, &[], true, &metadata));
        metadata.resources[0].available = true;
        metadata.resources[0].parameters["device"] = serde_json::json!("file:///not-a-camera");
        assert!(!super::python_runtime_requested(0, &[], true, &metadata));
        metadata.resources.clear();
        assert!(!super::python_runtime_requested(0, &[], true, &metadata));
        assert!(super::python_runtime_requested(1, &[], false, &metadata));
        assert!(super::python_runtime_requested(
            0,
            &[std::path::PathBuf::from("custom.py")],
            false,
            &metadata
        ));
    }

    #[test]
    fn vision_source_cli_is_a_passive_read_without_selection_or_execution_options() {
        use clap::Parser;
        let base = ["eefn", "workloads", "vision-sources"];
        let args = super::Args::try_parse_from(base).unwrap();
        assert!(!args.is_service());
        assert!(matches!(
            args.command,
            Some(super::Commands::Workloads {
                command: eefn::workload_sources::Action::VisionSources
            })
        ));
        for flag in [
            "--allow",
            "--device",
            "--execute",
            "--model-id",
            "--download",
            "--restart",
            "--grant",
        ] {
            assert!(super::Args::try_parse_from(base.into_iter().chain([flag])).is_err());
        }
    }
    #[test]
    fn camera_source_cli_is_a_read_without_capture_permission_or_execution_options() {
        use clap::Parser;
        let args = super::Args::try_parse_from(["eefn", "workloads", "camera-sources"]).unwrap();
        assert!(!args.is_service());
        assert!(matches!(
            args.command,
            Some(super::Commands::Workloads {
                command: eefn::workload_sources::Action::CameraSources
            })
        ));
        for flag in [
            "--allow",
            "--device",
            "--execute",
            "--restart",
            "--grant",
            "--file",
        ] {
            assert!(
                super::Args::try_parse_from(["eefn", "workloads", "camera-sources", flag]).is_err()
            );
        }
    }
    #[test]
    fn workload_policy_cli_has_owner_limits_without_source_or_permission_options() {
        use clap::Parser;
        for action in ["show", "disable", "enable"] {
            let args = super::Args::try_parse_from(["eefn", "workload-policy", action]).unwrap();
            assert!(matches!(
                args.command,
                Some(super::Commands::WorkloadPolicy { .. })
            ));
        }
        assert!(
            super::Args::try_parse_from([
                "eefn",
                "workload-policy",
                "enable",
                "--max-session-ms",
                "60000",
                "--max-lease-ms",
                "10000"
            ])
            .is_ok()
        );
        for flag in ["--grant", "--microphone", "--start-source", "--restart"] {
            assert!(
                super::Args::try_parse_from(["eefn", "workload-policy", "enable", flag]).is_err()
            );
        }
    }

    #[test]
    fn listening_cli_is_local_consent_with_no_workload_options() {
        use clap::Parser;
        for action in ["show", "enable", "disable"] {
            let args = super::Args::try_parse_from(["eefn", "listening", action]).unwrap();
            assert!(matches!(
                args.command,
                Some(super::Commands::Listening { .. })
            ));
        }
        assert!(super::Args::try_parse_from(["eefn", "listening", "enable", "--grant"]).is_err());
        assert!(super::Args::try_parse_from(["eefn", "listening", "start-capture"]).is_err());
    }
    #[test]
    fn service_classification_excludes_all_legacy_one_shot_flags() {
        use clap::Parser;
        for argv in [
            vec!["eefn"],
            vec!["eefn", "--no-ui"],
            vec!["eefn", "--select-model", "owner-model=text"],
        ] {
            assert!(super::Args::try_parse_from(argv).unwrap().is_service());
        }
        for argv in [
            vec!["eefn", "--ask", "fixture input"],
            vec!["eefn", "--check-update"],
            vec!["eefn", "--rollback"],
            vec!["eefn", "--list-ollama-models"],
            vec!["eefn", "setup"],
            vec!["eefn", "connection", "show"],
            vec!["eefn", "doctor"],
        ] {
            assert!(!super::Args::try_parse_from(argv).unwrap().is_service());
        }
    }

    #[test]
    fn bundled_components_python_file_paths_are_config_relative_but_cli_keeps_its_intent() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node/config.json");
        let relative = std::path::PathBuf::from("python/owner.exe");
        assert_eq!(
            super::python_for_startup(&config, Some(relative.clone()), false),
            Some(dir.path().join("node").join(&relative))
        );
        assert_eq!(
            super::python_for_startup(&config, Some(relative.clone()), true),
            Some(relative)
        );
        let absolute = dir.path().join("explicit-python.exe");
        assert_eq!(
            super::python_for_startup(&config, Some(absolute.clone()), false),
            Some(absolute)
        );
        assert!(super::python_for_startup(&config, None, false).is_none());
    }
    #[test]
    fn prompt_approval_is_an_explicit_command_without_setup_or_restart_flags() {
        use clap::Parser;
        let args =
            super::Args::try_parse_from(["eefn", "model-bootstrap-policy", "approve"]).unwrap();
        assert!(matches!(
            args.command,
            Some(super::Commands::ModelBootstrapPolicy {
                command: eefn::model_bootstrap::Action::Approve,
            })
        ));
    }
    #[test]
    fn setup_stop_requires_one_explicit_attempt_and_has_no_restart_or_revoke_flags() {
        use clap::Parser;
        let id = uuid::Uuid::new_v4().to_string();
        let args = super::Args::try_parse_from([
            "eefn",
            "model-bootstrap-policy",
            "stop",
            "--attempt",
            &id,
        ])
        .unwrap();
        let Some(super::Commands::ModelBootstrapPolicy { command }) = args.command else {
            panic!("wrong command")
        };
        command.validate().unwrap();
        assert!(
            matches!(command, eefn::model_bootstrap::Action::Stop { attempt } if attempt == id)
        );
        for args in [
            vec!["eefn", "model-bootstrap-policy", "stop"],
            vec![
                "eefn",
                "model-bootstrap-policy",
                "stop",
                "--attempt",
                &id,
                "--restart-after-setup",
            ],
        ] {
            assert!(super::Args::try_parse_from(args).is_err());
        }
        assert!(
            eefn::model_bootstrap::Action::Stop {
                attempt: "invalid".into()
            }
            .validate()
            .is_err()
        );
    }
    #[test]
    fn bootstrap_restart_flags_are_explicit_conflicting_and_not_ordinary_restarts() {
        use clap::Parser;
        let args = super::Args::try_parse_from([
            "eefn",
            "model-bootstrap-policy",
            "configure",
            "--restart-after-setup",
        ])
        .unwrap();
        let Some(super::Commands::ModelBootstrapPolicy {
            command: eefn::model_bootstrap::Action::Configure(settings),
        }) = args.command
        else {
            panic!("Wrong command")
        };
        assert!(settings.restart_after_setup);
        assert!(!settings.enable_automation);
        settings.validate().unwrap();
        assert!(
            super::Args::try_parse_from([
                "eefn",
                "model-bootstrap-policy",
                "configure",
                "--restart-after-setup",
                "--manual-apply"
            ])
            .is_err()
        );
    }
    #[test]
    fn bootstrap_policy_cli_preserves_explicit_modes_and_has_no_execution_options() {
        let base = [
            "eefn",
            "model-bootstrap-policy",
            "configure",
            "--mode",
            "auto",
            "--model",
            "fixture",
        ];
        let args = Args::try_parse_from(base).unwrap();
        let Some(Commands::ModelBootstrapPolicy {
            command: eefn::model_bootstrap::Action::Configure(settings),
        }) = args.command
        else {
            panic!("Wrong command")
        };
        assert_eq!(settings.mode, Some(eefn::model_bootstrap::Mode::Auto));
        assert_eq!(settings.model.as_deref(), Some("fixture"));
        settings.validate().unwrap();
        for flag in [
            "--download",
            "--load",
            "--restart",
            "--execute",
            "--allow-remote",
        ] {
            let mut bad = base.to_vec();
            bad.push(flag);
            assert!(Args::try_parse_from(bad).is_err());
        }
        assert!(
            Args::try_parse_from([
                "eefn",
                "model-bootstrap-policy",
                "configure",
                "--mode",
                "unsafe"
            ])
            .is_err()
        );
        assert!(
            Args::try_parse_from([
                "eefn",
                "model-bootstrap-policy",
                "configure",
                "--model",
                "fixture",
                "--project-default"
            ])
            .is_err()
        );
        let args = Args::try_parse_from(["eefn", "model-bootstrap-policy", "configure"]).unwrap();
        let Some(Commands::ModelBootstrapPolicy {
            command: eefn::model_bootstrap::Action::Configure(settings),
        }) = args.command
        else {
            panic!("Wrong command")
        };
        assert!(settings.validate().is_err());
    }
    #[test]
    fn stop_inspection_cli_requires_exact_ids_and_has_no_mutation_options() {
        for base in [
            vec![
                "eefn",
                "requests",
                "stop-receipt",
                "job",
                "--grant-id",
                "grant",
            ],
            vec!["eefn", "grants", "stop-receipt", "--id", "grant"],
        ] {
            Args::try_parse_from(&base).unwrap();
            for flag in ["--execute", "--retry", "--restart", "--force", "--stop"] {
                let mut bad = base.clone();
                bad.push(flag);
                assert!(Args::try_parse_from(bad).is_err(), "{flag}");
            }
        }
        assert!(Args::try_parse_from(["eefn", "requests", "stop-receipt", "job"]).is_err());
        assert!(Args::try_parse_from(["eefn", "grants", "stop-receipt"]).is_err());
    }
    #[test]
    fn process_stop_status_cli_needs_only_job_id_and_has_no_mutation_flags() {
        let base = ["eefn", "jobs", "stop-status", "aabb"];
        Args::try_parse_from(base).unwrap();
        for flag in [
            "--stop",
            "--execute",
            "--retry",
            "--restart",
            "--force",
            "--grant-id",
        ] {
            assert!(Args::try_parse_from(base.into_iter().chain([flag])).is_err());
        }
        assert!(Args::try_parse_from(["eefn", "jobs", "stop-status"]).is_err());
    }
    #[test]
    fn python_policy_cli_has_bounded_limits_and_no_workload_authority() {
        let args = Args::try_parse_from([
            "eefn",
            "python",
            "configure",
            "--memory-mib",
            "128",
            "--timeout-seconds",
            "7",
        ])
        .unwrap();
        let Some(Commands::Python {
            command: eefn::python_policy::Action::Configure(settings),
        }) = args.command
        else {
            panic!("Wrong command")
        };
        let limits = settings.merge(Default::default()).unwrap();
        assert_eq!(limits.max_job_memory_mib, Some(128));
        assert_eq!(limits.timeout_seconds, 7);
        for extra in [
            vec!["--memory-mib", "63"],
            vec!["--memory-mib", "128", "--default-memory"],
            vec!["--restart"],
            vec!["--execute"],
            vec!["--allow"],
            vec!["--force"],
            vec!["--file", "policy.json"],
        ] {
            assert!(
                Args::try_parse_from(["eefn", "python", "configure"].into_iter().chain(extra))
                    .is_err()
            );
        }
    }
    #[test]
    fn submit_audio_cli_needs_no_json_or_resource_ids_and_cannot_approve_or_execute() {
        let args = Args::try_parse_from([
            "eefn",
            "requests",
            "submit-audio",
            "--to",
            "destination",
            "--duration-ms",
            "500",
            "--operation-id",
            "11111111-1111-4111-8111-111111111111",
        ])
        .unwrap();
        let Some(Commands::Requests {
            command:
                eefn::request_preview::RequestAction::Submission(
                    eefn::request_preview::SubmissionAction::SubmitAudio(source),
                ),
        }) = args.command
        else {
            panic!("wrong audio authoring adapter")
        };
        let command = source.command().unwrap();
        assert_eq!(command.input.destination_node, "destination");
        assert_eq!(command.input.source_node, None);
        assert_eq!(command.input.duration_ms, 500);
        assert!(command.input.microphone.is_none());
        assert!(command.input.speaker.is_none());
        assert_eq!(command.operation_id, "11111111-1111-4111-8111-111111111111");
        for extra in [
            vec!["--execute"],
            vec!["--approve"],
            vec!["--permissions"],
            vec!["--restart"],
            vec!["--file", "input.json"],
            vec!["--force"],
            vec!["--retry"],
            vec!["--duration-ms", "99"],
            vec!["--channels", "3"],
        ] {
            assert!(
                Args::try_parse_from(
                    ["eefn", "requests", "submit-audio", "--to", "destination"]
                        .into_iter()
                        .chain(extra)
                )
                .is_err()
            );
        }
    }
    #[test]
    fn compile_saved_cli_requires_an_exact_revision_without_json_or_authority_flags() {
        let job = uuid::Uuid::new_v4().simple().to_string();
        let args =
            Args::try_parse_from(["eefn", "requests", "compile-saved", &job, "--revision", "1"])
                .unwrap();
        let Some(Commands::Requests {
            command:
                eefn::request_preview::RequestAction::Planning(
                    eefn::request_preview::PlanningAction::CompileSaved { id, revision },
                ),
        }) = args.command
        else {
            panic!("Wrong saved compilation adapter")
        };
        assert_eq!(id, job);
        assert_eq!(revision, 1);
        assert!(Args::try_parse_from(["eefn", "requests", "compile-saved", &job]).is_err());
        for flag in [
            "--file",
            "--template",
            "--model",
            "--approve",
            "--execute",
            "--retry",
            "--force",
        ] {
            assert!(
                Args::try_parse_from([
                    "eefn",
                    "requests",
                    "compile-saved",
                    &job,
                    "--revision",
                    "1",
                    flag
                ])
                .is_err()
            );
        }
    }
    #[test]
    fn camera_setup_cli_needs_no_json_permission_or_authority_flags() {
        let parsed = Args::try_parse_from([
            "eefn",
            "camera",
            "configure",
            "--resource",
            "living-room",
            "--device",
            "2",
        ])
        .unwrap();
        let Some(Commands::Camera {
            command: eefn::camera_setup::Action::Configure(settings),
        }) = parsed.command
        else {
            panic!("Wrong camera configuration adapter")
        };
        assert_eq!(settings.device, Some(2));
        assert_eq!(settings.resource.as_deref(), Some("living-room"));
        settings.validate().unwrap();
        assert!(Args::try_parse_from(["eefn", "camera", "show"]).is_ok());
        let check = Args::try_parse_from(["eefn", "camera", "check"]).unwrap();
        let Some(Commands::Camera {
            command: eefn::camera_setup::Action::Check(settings),
        }) = check.command
        else {
            panic!("Wrong camera dependency adapter")
        };
        assert_eq!(settings.timeout_seconds, 10);
        assert_eq!(settings.max_job_memory_mib, 128);
        for flag in [
            "--device",
            "--rtsp",
            "--file",
            "--module",
            "--grant",
            "--enable",
            "--restart",
        ] {
            assert!(Args::try_parse_from(["eefn", "camera", "check", flag]).is_err());
        }
        assert!(Args::try_parse_from(["eefn", "camera", "configure"]).is_ok());
        for extra in [
            vec!["--device", "1024"],
            vec!["--device", "0", "--rtsp", "rtsp://camera.invalid/live"],
            vec!["--permission"],
            vec!["--grant"],
            vec!["--start"],
            vec!["--restart"],
            vec!["--file", "settings.json"],
        ] {
            assert!(
                Args::try_parse_from(["eefn", "camera", "configure"].into_iter().chain(extra))
                    .is_err()
            );
        }
    }
    #[test]
    fn submit_camera_cli_preserves_explicit_limits_without_authority_or_private_device_flags() {
        let parsed = Args::try_parse_from([
            "eefn",
            "requests",
            "submit-camera",
            "--source-node",
            "living-room",
            "--camera",
            "cam",
            "--frames",
            "5",
            "--activation-level",
            "20",
            "--io-timeout-ms",
            "1000",
        ])
        .unwrap();
        let Some(Commands::Requests {
            command:
                eefn::request_preview::RequestAction::Submission(
                    eefn::request_preview::SubmissionAction::SubmitCamera(input),
                ),
        }) = parsed.command
        else {
            panic!("Wrong camera authoring adapter")
        };
        let command = input.command().unwrap();
        assert_eq!(command.input.camera.as_deref(), Some("cam"));
        assert_eq!(command.input.parameters.max_frames, 5);
        assert_eq!(command.input.parameters.activation_level, 20);
        assert_eq!(command.input.parameters.io_timeout_ms, 1000);
        assert_eq!(command.input.limits.max_source_frames, 5);
        for flag in [
            "--grant",
            "--approve",
            "--execute",
            "--device",
            "--rtsp",
            "--plugin",
            "--file",
            "--retry",
        ] {
            assert!(Args::try_parse_from(["eefn", "requests", "submit-camera", flag]).is_err());
        }
    }

    #[test]
    fn submit_vision_cli_preserves_exact_local_model_and_review_only_parameters() {
        let digest = "a".repeat(64);
        let parsed = Args::try_parse_from([
            "eefn",
            "requests",
            "submit-vision",
            "--model",
            "selected",
            "--backend",
            "ollama",
            "--model-digest",
            digest.as_str(),
            "--prompt",
            "Describe movement",
            "--camera",
            "camera",
            "--max-images",
            "2",
            "--max-result-bytes",
            "2048",
        ])
        .unwrap();
        let Some(Commands::Requests {
            command:
                eefn::request_preview::RequestAction::Submission(
                    eefn::request_preview::SubmissionAction::SubmitVision(input),
                ),
        }) = parsed.command
        else {
            panic!("Wrong vision authoring adapter")
        };
        let command = input.command().unwrap();
        assert_eq!(command.input.schema_version, 2);
        let analysis = command.input.vision.unwrap();
        assert_eq!(analysis.model.model_id, "selected");
        assert_eq!(
            analysis.model.installed_digest.as_deref(),
            Some(digest.as_str())
        );
        assert_eq!(analysis.images.max_images, 2);
        assert_eq!(analysis.inference.max_result_bytes, 2048);
    }
    #[test]
    fn submit_microphone_cli_needs_no_file_model_or_authority_flags() {
        let args = Args::try_parse_from([
            "eefn",
            "requests",
            "submit-microphone",
            "--source-node",
            "living-room",
            "--microphone",
            "mic",
            "--blocks",
            "25",
            "--operation-id",
            "11111111-1111-4111-8111-111111111111",
        ])
        .unwrap();
        let Some(Commands::Requests {
            command:
                eefn::request_preview::RequestAction::Submission(
                    eefn::request_preview::SubmissionAction::SubmitMicrophone(source),
                ),
        }) = args.command
        else {
            panic!("Wrong microphone authoring adapter")
        };
        let command = source.command().unwrap();
        assert_eq!(command.input.source_node.as_deref(), Some("living-room"));
        assert_eq!(command.input.parameters.max_blocks, 25);
        assert_eq!(command.input.limits.max_source_frames, 40_000);
        for flag in [
            "--execute",
            "--approve",
            "--permissions",
            "--restart",
            "--file",
            "--force",
            "--retry",
            "--model",
        ] {
            assert!(Args::try_parse_from(["eefn", "requests", "submit-microphone", flag]).is_err());
        }
        let defaults = Args::try_parse_from(["eefn", "requests", "submit-microphone"]).unwrap();
        let Some(Commands::Requests {
            command:
                eefn::request_preview::RequestAction::Submission(
                    eefn::request_preview::SubmissionAction::SubmitMicrophone(source),
                ),
        }) = defaults.command
        else {
            panic!("Wrong default microphone authoring adapter")
        };
        assert!(source.command().unwrap().input.microphone.is_none());
    }
    #[test]
    fn relay_setup_cli_preserves_explicit_roles_without_json_or_authority_flags() {
        let args =
            Args::try_parse_from(["eefn", "relay", "configure", "--microphone", "--receive"])
                .unwrap();
        let Some(Commands::Relay {
            command: eefn::relay_setup::RelayAction::Configure(settings),
        }) = args.command
        else {
            panic!("wrong relay command")
        };
        assert!(settings.microphone && settings.receive);
        assert!(settings.address.is_none());
        assert!(settings.port.is_none());
        settings.validate().unwrap();
        for extra in [
            vec!["--send-only"],
            vec!["--port", "0"],
            vec!["--address", "untrusted.invalid"],
            vec!["--permissions"],
            vec!["--execute"],
            vec!["--restart"],
            vec!["--force"],
            vec!["--retry"],
        ] {
            assert!(
                Args::try_parse_from(
                    ["eefn", "relay", "configure", "--receive"]
                        .into_iter()
                        .chain(extra)
                )
                .is_err()
            );
        }
        assert!(Args::try_parse_from(["eefn", "permissions", "allow", "peer-transfers"]).is_ok());
    }
    #[test]
    fn command_and_runtime_futures_remain_bounded() {
        // Inspect types without constructing/polling the futures or doing IO.
        fn bytes<F: std::future::Future>(_: impl FnOnce() -> F) -> usize {
            std::mem::size_of::<F>()
        }
        let args = Args::try_parse_from(["eefn", "connection", "pair-stdin"]).unwrap();
        let command = args.command.as_ref().unwrap();
        let Commands::Connection {
            command: connection,
        } = command
        else {
            unreachable!()
        };
        let dispatch = bytes(|| execute_command(&args, command));
        let pairing = bytes(|| execute_connection_command(&args, connection));
        let runtime = bytes(|| {
            run_node(
                &args,
                PathBuf::new(),
                NodeService::new(PathBuf::new(), "size-test".into()),
                tokio::sync::watch::channel(false).1,
                Arc::new(std::sync::Mutex::new(None)),
                None,
            )
        });
        let application_args = Args::try_parse_from(["eefn", "--no-ui"]).unwrap();
        let application = bytes(|| run_application(application_args, PathBuf::new()));
        for (name, size) in [
            ("dispatch", dispatch),
            ("pairing", pairing),
            ("runtime", runtime),
            ("application", application),
        ] {
            assert!(size <= 64 * 1024, "{name} future grew to {size} bytes");
        }
    }

    #[test]
    fn parser_fits_the_windows_main_stack_without_a_runtime_poll_frame() {
        #[inline(never)]
        fn phase(kind: &'static str, case: usize) {
            // Bypass test-thread capture so an abort still leaves a fixed,
            // argument-free marker. Never print argv or environment values.
            use std::io::Write;
            let _ = writeln!(std::io::stderr().lock(), "eefn parser case: {kind} {case}");
        }
        std::thread::Builder::new()
            .name("cli-parser-1mib".into())
            .stack_size(1024 * 1024)
            .spawn(|| {
                for (case, args) in [
                    vec!["eefn"],
                    vec!["eefn", "--no-ui"],
                    vec![
                        "eefn",
                        "--json",
                        "repair",
                        "--approve",
                        "11111111-1111-4111-8111-111111111111",
                        "--allow-prerelease",
                    ],
                    vec!["eefn", "connection", "pair-stdin"],
                    vec!["eefn", "models", "show"],
                    vec!["eefn", "requests", "plan", "request-id"],
                    vec![
                        "eefn",
                        "requests",
                        "save-input",
                        "--text",
                        "Save before model setup",
                    ],
                    vec![
                        "eefn",
                        "requests",
                        "interpret-saved",
                        "00112233445566778899aabbccddeeff",
                    ],
                    vec!["eefn", "requests", "submit-microphone"],
                    vec!["eefn", "requests", "submit-camera"],
                    vec![
                        "eefn",
                        "requests",
                        "submit-vision",
                        "--model",
                        "selected",
                        "--backend",
                        "llamacpp",
                        "--prompt",
                        "Describe movement",
                    ],
                    vec![
                        "eefn",
                        "requests",
                        "submit-camera",
                        "--camera",
                        "camera",
                        "--frames",
                        "5",
                        "--width",
                        "640",
                        "--max-session-ms",
                        "60000",
                    ],
                    vec![
                        "eefn",
                        "requests",
                        "compile-saved",
                        "request-id",
                        "--revision",
                        "1",
                    ],
                    vec![
                        "eefn",
                        "requests",
                        "submit-microphone",
                        "--source-node",
                        "living-room",
                        "--microphone",
                        "mic",
                        "--blocks",
                        "25",
                        "--max-session-ms",
                        "60000",
                    ],
                ]
                .into_iter()
                .enumerate()
                {
                    phase("valid_baseline", case);
                    Args::try_parse_from(args.clone()).unwrap();
                    phase("valid_in_place", case);
                    parse_args_from(args.into_iter().map(std::ffi::OsString::from)).unwrap();
                }
                for (case, args) in [
                    vec!["eefn", "--help"],
                    vec!["eefn", "--version"],
                    vec!["eefn", "requests", "submit-camera", "--help"],
                    vec!["eefn", "requests", "submit-vision", "--help"],
                    vec!["eefn", "requests", "submit-vision", "--execute"],
                    vec!["eefn", "requests", "submit-camera", "--execute"],
                    vec![
                        "eefn",
                        "camera",
                        "configure",
                        "--device",
                        "1",
                        "--rtsp",
                        "rtsp://example.invalid/live",
                    ],
                    vec!["eefn", "unknown-subcommand"],
                ]
                .into_iter()
                .enumerate()
                {
                    phase("error_baseline", case);
                    let expected = Args::try_parse_from(args.clone()).unwrap_err();
                    phase("error_in_place", case);
                    let actual = parse_args_from(args.into_iter().map(std::ffi::OsString::from))
                        .unwrap_err();
                    assert_eq!(actual.kind(), expected.kind());
                    assert_eq!(actual.to_string(), expected.to_string());
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
    use super::*;
    use serde_json::{Value, json};
    #[tokio::test]
    async fn restart_supervisor_awaits_existing_cleanup_instead_of_dropping_runtime() {
        for reason in [
            StopReason::Restart,
            StopReason::Exit,
            StopReason::ModelActivation,
        ] {
            let (stop, mut stopped) = tokio::sync::watch::channel(false);
            let release = tokio::sync::Notify::new();
            let cleaning = std::sync::atomic::AtomicBool::new(false);
            let finished = std::sync::atomic::AtomicBool::new(false);
            let runtime = async {
                stopped.changed().await?;
                assert!(*stopped.borrow());
                cleaning.store(true, std::sync::atomic::Ordering::SeqCst);
                release.notified().await;
                finished.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            };
            let supervised = supervise_runtime(runtime, std::future::ready(reason), stop);
            tokio::pin!(supervised);
            assert!(
                tokio::time::timeout(Duration::from_millis(10), &mut supervised)
                    .await
                    .is_err()
            );
            assert!(cleaning.load(std::sync::atomic::Ordering::SeqCst));
            assert!(!finished.load(std::sync::atomic::Ordering::SeqCst));
            release.notify_one();
            let (result, actual) = supervised.await;
            result.unwrap();
            assert_eq!(actual, Some(reason));
            assert!(finished.load(std::sync::atomic::Ordering::SeqCst));
        }
    }
    #[tokio::test]
    async fn restart_supervisor_preserves_cleanup_failure_and_natural_exit() {
        let (stop, mut stopped) = tokio::sync::watch::channel(false);
        let (result, reason) = supervise_runtime(
            async {
                stopped.changed().await?;
                bail!("synthetic cleanup unconfirmed")
            },
            std::future::ready(StopReason::Restart),
            stop,
        )
        .await;
        assert!(result.is_err());
        assert_eq!(reason, Some(StopReason::Restart));
        let (stop, _) = tokio::sync::watch::channel(false);
        let (result, reason) =
            supervise_runtime(async { Ok(()) }, std::future::pending(), stop).await;
        result.unwrap();
        assert_eq!(reason, None);
    }
    #[test]
    fn interpret_saved_cli_pins_an_existing_job_without_json_or_execution_flags() {
        let id = "00112233445566778899aabbccddeeff";
        let Some(Commands::Requests {
            command:
                eefn::request_preview::RequestAction::Input(
                    eefn::request_preview::InputAction::InterpretSaved {
                        id: parsed,
                        operation_id,
                        inference,
                    },
                ),
        }) = Args::try_parse_from([
            "eefn",
            "requests",
            "interpret-saved",
            id,
            "--inference-timeout-seconds",
            "30",
        ])
        .unwrap()
        .command
        else {
            panic!("wrong saved-input command")
        };
        assert_eq!(parsed, id);
        assert!(operation_id.is_none());
        assert_eq!(inference.inference_timeout_seconds, Some(30));
        for extra in [
            vec!["--model", "other"],
            vec!["--backend", "ollama"],
            vec!["--execute"],
            vec!["--approve"],
            vec!["--permissions", "all"],
            vec!["--file", "input.json"],
        ] {
            let mut args = vec!["eefn", "requests", "interpret-saved", id];
            args.extend(extra);
            assert!(Args::try_parse_from(args).is_err());
        }
    }
    #[test]
    fn interpreter_recovery_cli_keeps_inspection_read_only_and_application_explicit() {
        let id = "00112233445566778899aabbccddeeff";
        let grant = uuid::Uuid::new_v4().to_string();
        let operation = uuid::Uuid::new_v4().to_string();
        assert!(Args::try_parse_from(["eefn", "requests", "interpreter-results", id]).is_ok());
        for extra in [
            vec!["--revision", "4"],
            vec!["--execute"],
            vec!["--prompt", "text"],
        ] {
            let mut args = vec!["eefn", "requests", "interpreter-results", id];
            args.extend(extra);
            assert!(Args::try_parse_from(args).is_err());
        }
        let args = [
            "eefn",
            "requests",
            "recover-interpretation",
            id,
            "--revision",
            "4",
            "--grant-id",
            &grant,
            "--operation-id",
            &operation,
        ];
        let parsed = Args::try_parse_from(args).unwrap();
        let Some(Commands::Requests {
            command:
                eefn::request_preview::RequestAction::Input(
                    eefn::request_preview::InputAction::RecoverInterpretation {
                        id: source,
                        revision,
                        grant_id,
                        operation_id,
                    },
                ),
        }) = parsed.command
        else {
            panic!("Wrong recovery command")
        };
        assert_eq!(source, id);
        assert_eq!(revision, 4);
        assert_eq!(grant_id, grant);
        assert_eq!(operation_id.as_deref(), Some(operation.as_str()));
        assert!(Args::try_parse_from(&args[..8]).is_ok());
        for extra in [
            vec!["--execute"],
            vec!["--approve"],
            vec!["--prompt", "text"],
            vec!["--model-id", "chosen"],
        ] {
            let mut command = args.to_vec();
            command.extend(extra);
            assert!(Args::try_parse_from(command).is_err());
        }
        assert!(Args::try_parse_from(["eefn", "requests", "recover-interpretation", id]).is_err());
    }
    #[test]
    fn network_interpreter_cli_selects_only_saved_source_stage_and_explicit_preferences() {
        let request_id = "00112233445566778899aabbccddeeff";
        let operation = uuid::Uuid::new_v4().to_string();
        for stage in ["initial", "clarification", "method"] {
            let parsed = Args::try_parse_from([
                "eefn",
                "requests",
                "interpret-network",
                request_id,
                "--stage",
                stage,
                "--revision",
                "3",
                "--operation-id",
                &operation,
                "--provider",
                "peer",
                "--backend",
                "ollama",
                "--model-id",
                "chosen",
                "--inference-timeout-seconds",
                "5",
            ])
            .unwrap();
            let Some(Commands::Requests {
                command:
                    eefn::request_preview::RequestAction::Input(
                        eefn::request_preview::InputAction::InterpretNetwork {
                            id,
                            stage: parsed_stage,
                            revision,
                            operation_id,
                            preferences,
                            inference,
                        },
                    ),
            }) = parsed.command
            else {
                panic!("Wrong interpreter command")
            };
            assert_eq!(id, request_id);
            assert_eq!(parsed_stage.as_str(), stage);
            assert_eq!(revision, Some(3));
            assert_eq!(operation_id.as_deref(), Some(operation.as_str()));
            let command = eefn::interpreter_command::Command {
                id,
                stage: parsed_stage,
                expected_revision: revision,
                operation_id: operation_id.unwrap(),
                preferences,
                maximum_execution_ms: Some(
                    eefn::inference_budget::InferenceBudget::new(
                        inference.inference_timeout_seconds,
                    )
                    .unwrap()
                    .grant_ceiling_ms(),
                ),
            };
            command.validate("owner").unwrap();
            assert_eq!(command.maximum_execution_ms, Some(5000));
        }
        for extra in [
            vec!["--prompt", "text"],
            vec!["--grant", "file"],
            vec!["--execute"],
            vec!["--approve"],
            vec!["--permissions", "all"],
        ] {
            let mut args = vec!["eefn", "requests", "interpret-network", request_id];
            args.extend(extra);
            assert!(Args::try_parse_from(args).is_err());
        }
    }
    #[test]
    fn save_input_cli_cannot_select_a_model_or_authorize_work() {
        let Some(Commands::Requests {
            command:
                eefn::request_preview::RequestAction::Input(
                    eefn::request_preview::InputAction::SaveInput { text, operation_id },
                ),
        }) = Args::try_parse_from([
            "eefn",
            "requests",
            "save-input",
            "--text",
            "Exact raw input",
        ])
        .unwrap()
        .command
        else {
            panic!("wrong raw input command")
        };
        assert_eq!(text, "Exact raw input");
        assert!(operation_id.is_none());
        for extra in [
            vec!["--model", "model"],
            vec!["--backend", "ollama"],
            vec!["--execute"],
            vec!["--approve"],
            vec!["--grant", "grant"],
            vec!["--file", "input.json"],
            vec!["--inference-timeout-seconds", "10"],
        ] {
            let mut args = vec!["eefn", "requests", "save-input", "--text", "Raw input"];
            args.extend(extra);
            assert!(Args::try_parse_from(args).is_err());
        }
    }
    #[test]
    fn inference_timeout_cli_is_explicit_for_all_model_workflows_only() {
        let id = "00112233445566778899aabbccddeeff";
        for tail in [
            vec!["preview", "--text", "Inspect"],
            vec!["review", "--text", "Inspect"],
            vec!["open", "--text", "Inspect"],
            vec!["input", "--text", "Inspect"],
            vec!["resolve", id, "--revision", "1"],
            vec!["prepare", id, "--revision", "1"],
            vec!["respond", id, "--revision", "1", "--text", "Answer"],
        ] {
            for seconds in [None, Some("1"), Some("120")] {
                let mut argv = vec!["eefn", "requests"];
                argv.extend(tail.clone());
                if let Some(seconds) = seconds {
                    argv.extend(["--inference-timeout-seconds", seconds]);
                }
                let Some(Commands::Requests { command }) =
                    Args::try_parse_from(argv).unwrap().command
                else {
                    panic!()
                };
                let inference = match command {
                    eefn::request_preview::RequestAction::Review(
                        eefn::request_preview::ReviewAction::Preview { inference, .. },
                    )
                    | eefn::request_preview::RequestAction::Review(
                        eefn::request_preview::ReviewAction::Review { inference, .. },
                    )
                    | eefn::request_preview::RequestAction::Review(
                        eefn::request_preview::ReviewAction::Open { inference, .. },
                    )
                    | eefn::request_preview::RequestAction::Input(
                        eefn::request_preview::InputAction::Input { inference, .. },
                    )
                    | eefn::request_preview::RequestAction::Review(
                        eefn::request_preview::ReviewAction::Resolve { inference, .. },
                    )
                    | eefn::request_preview::RequestAction::Planning(
                        eefn::request_preview::PlanningAction::Prepare { inference, .. },
                    )
                    | eefn::request_preview::RequestAction::Input(
                        eefn::request_preview::InputAction::Respond { inference, .. },
                    ) => inference,
                    _ => panic!(),
                };
                assert_eq!(
                    inference.inference_timeout_seconds,
                    seconds.map(|s| s.parse::<u64>().unwrap())
                );
            }
            for seconds in ["0", "121"] {
                let mut argv = vec!["eefn", "requests"];
                argv.extend(tail.clone());
                argv.extend(["--inference-timeout-seconds", seconds]);
                assert!(Args::try_parse_from(argv).is_err());
            }
        }
        assert!(
            Args::try_parse_from([
                "eefn",
                "requests",
                "plan",
                id,
                "--inference-timeout-seconds",
                "120"
            ])
            .is_err()
        );
    }
    #[test]
    fn interpreter_sampling_cli_parses_decimals_and_rejects_reset_conflicts() {
        let argv = [
            "eefn",
            "model-lifecycle-policy",
            "set",
            "--expected-digest",
            &"a".repeat(64),
            "--interpreter-temperature",
            "1.0",
            "--interpreter-top-p",
            "1",
            "--interpreter-top-k",
            "20",
            "--interpreter-min-p",
            "0",
            "--interpreter-presence-penalty",
            "-1.5",
            "--interpreter-repeat-penalty",
            "1",
            "--interpreter-seed",
            "42",
        ];
        let args = Args::try_parse_from(argv).unwrap();
        let Some(Commands::ModelLifecyclePolicy { command }) = args.command else {
            panic!("wrong adapter")
        };
        let req = eefn::model_lifecycle_policy::PolicyRequest {
            schema_version: 1,
            expected_node_id: "owner".into(),
            expected_runtime_id: None,
            command: command.command,
        };
        req.validate().unwrap();
        assert_eq!(
            json!(req.command)["interpreter_sampling"],
            json!({"temperature_milli":1000,"top_p_milli":1000,
            "top_k":20,"min_p_milli":0,"presence_penalty_milli":-1500,"repeat_penalty_milli":1000,"seed":42})
        );
        for extras in [
            vec!["--interpreter-temperature", "NaN"],
            vec!["--interpreter-temperature", "0.1234"],
            vec!["--interpreter-seed", "4294967295"],
            vec![
                "--interpreter-sampling-default",
                "--interpreter-temperature",
                "0",
            ],
        ] {
            let digest = "a".repeat(64);
            let mut argv = vec![
                "eefn",
                "model-lifecycle-policy",
                "set",
                "--expected-digest",
                &digest,
            ];
            argv.extend(extras);
            assert!(Args::try_parse_from(argv).is_err());
        }
    }
    #[test]
    fn thinking_mode_cli_uses_explicit_enum_and_preserves_inherit_reset() {
        for mode in ["inherit", "disabled", "enabled"] {
            let args = Args::try_parse_from([
                "eefn",
                "model-lifecycle-policy",
                "set",
                "--expected-digest",
                &"a".repeat(64),
                "--thinking-mode",
                mode,
            ])
            .unwrap();
            let Some(Commands::ModelLifecyclePolicy { command }) = args.command else {
                panic!("wrong adapter")
            };
            let request = eefn::model_lifecycle_policy::PolicyRequest {
                schema_version: 1,
                expected_node_id: "owner".into(),
                expected_runtime_id: None,
                command: command.command,
            };
            request.validate().unwrap();
            assert_eq!(json!(request.command)["thinking_mode"], mode);
        }
        assert!(
            Args::try_parse_from([
                "eefn",
                "model-lifecycle-policy",
                "set",
                "--expected-digest",
                &"a".repeat(64),
                "--thinking-mode",
                "true"
            ])
            .is_err()
        );
    }
    #[test]
    fn ollama_residency_cli_preserves_negative_choice_and_rejects_conflicting_reset() {
        for (extra, value) in [
            (vec!["--ollama-keep-alive-seconds", "-1"], json!(-1)),
            (vec!["--ollama-keep-alive-seconds", "0"], json!(0)),
            (vec!["--ollama-keep-alive-default"], Value::Null),
        ] {
            let mut argv = vec!["eefn", "model-lifecycle-policy", "set", "--expected-digest"];
            let digest = "a".repeat(64);
            argv.push(&digest);
            argv.extend(extra);
            let args = Args::try_parse_from(argv).unwrap();
            let Some(Commands::ModelLifecyclePolicy { command }) = args.command else {
                panic!("wrong adapter")
            };
            let req = eefn::model_lifecycle_policy::PolicyRequest {
                schema_version: 1,
                expected_node_id: "owner".into(),
                expected_runtime_id: None,
                command: command.command,
            };
            req.validate().unwrap();
            assert_eq!(json!(req.command)["ollama_keep_alive_seconds"], value);
        }
        assert!(
            Args::try_parse_from([
                "eefn",
                "model-lifecycle-policy",
                "set",
                "--expected-digest",
                &"a".repeat(64),
                "--ollama-keep-alive-seconds",
                "120",
                "--ollama-keep-alive-default"
            ])
            .is_err()
        );
    }
    #[test]
    fn lifecycle_policy_cli_preserves_bounded_choices_and_exact_snapshot() {
        let args = Args::try_parse_from([
            "eefn",
            "model-lifecycle-policy",
            "--runtime",
            "11111111-1111-4111-8111-111111111111",
            "set",
            "--expected-digest",
            &"a".repeat(64),
            "--startup",
            "manual",
            "--idle-unload-seconds",
            "0",
            "--queue-capacity",
            "2",
        ])
        .unwrap();
        let Some(Commands::ModelLifecyclePolicy { command }) = args.command else {
            panic!("wrong adapter")
        };
        let request = eefn::model_lifecycle_policy::PolicyRequest {
            schema_version: 1,
            expected_node_id: "owner".into(),
            expected_runtime_id: command.runtime,
            command: command.command,
        };
        assert!(request.validate().is_ok());
        assert!(
            Args::try_parse_from(["eefn", "model-lifecycle-policy", "show", "--force"]).is_err()
        );
        assert!(
            Args::try_parse_from([
                "eefn",
                "model-lifecycle-policy",
                "set",
                "--startup",
                "manual"
            ])
            .is_err()
        );
    }
    #[test]
    fn model_lifecycle_cli_requires_exact_mutation_runtime_and_refuses_force_or_infer() {
        let args = Args::try_parse_from(["eefn", "model-lifecycle", "show"]).unwrap();
        assert!(matches!(
            args.command,
            Some(Commands::ModelLifecycle { .. })
        ));
        let args = Args::try_parse_from([
            "eefn",
            "model-lifecycle",
            "--runtime",
            "11111111-1111-4111-8111-111111111111",
            "load",
            "--model",
            "owner-selected",
            "--generation",
            "2",
            "--operation-id",
            "22222222-2222-4222-8222-222222222222",
        ])
        .unwrap();
        let Some(Commands::ModelLifecycle { command }) = args.command else {
            panic!("wrong adapter")
        };
        let req = eefn::model_lifecycle::LifecycleRequest {
            schema_version: 1,
            expected_node_id: "owner".into(),
            expected_runtime_id: command.runtime,
            command: command.command,
        };
        assert!(req.validate().is_ok());
        let mut missing = req;
        missing.expected_runtime_id = None;
        assert!(missing.validate().is_err());
        for flag in ["--force", "--infer", "--download"] {
            assert!(Args::try_parse_from(["eefn", "model-lifecycle", "show", flag]).is_err());
        }
    }
    #[test]
    fn submit_process_cli_preserves_literal_args_and_uses_the_existing_concrete_service() {
        let args = Args::try_parse_from([
            "eefn",
            "requests",
            "submit-process",
            "--text",
            "  Check the tool\n",
            "--program",
            "C:\\Program Files\\Owner Tool\\tool.exe",
            "--arg=--version",
            "--arg=literal spaces ; $()",
            "--arg=",
            "--cwd",
            "C:\\Owner workspace",
            "--timeout-seconds",
            "5",
            "--node",
            "other-node",
            "--operation-id",
            "11111111-1111-4111-8111-111111111111",
        ])
        .unwrap();
        let Some(Commands::Requests {
            command:
                eefn::request_preview::RequestAction::Submission(
                    eefn::request_preview::SubmissionAction::SubmitProcess(input),
                ),
        }) = args.command
        else {
            panic!("wrong adapter")
        };
        let source = input.command().unwrap();
        assert_eq!(source.request.original_text, "  Check the tool\n");
        assert_eq!(
            source.request.input.params["args"],
            serde_json::json!(["--version", "literal spaces ; $()", ""])
        );
        assert_eq!(source.request.input.template, "execute_process");
        assert_eq!(source.operation_id, "11111111-1111-4111-8111-111111111111");
    }
    #[test]
    fn submit_process_cli_requires_input_and_refuses_authority_or_template_overrides() {
        for extra in [
            vec!["--execute"],
            vec!["--force"],
            vec!["--permissions", "all"],
            vec!["--template", "http_request"],
            vec!["--file", "input.json"],
            vec!["--origin-node", "forged"],
            vec!["--timeout-seconds", "0"],
            vec!["--timeout-seconds", "3601"],
        ] {
            let mut argv = vec![
                "eefn",
                "requests",
                "submit-process",
                "--text",
                "Check tool",
                "--program",
                "tool.exe",
            ];
            argv.extend(extra);
            assert!(Args::try_parse_from(argv).is_err());
        }
        assert!(
            Args::try_parse_from(["eefn", "requests", "submit-process", "--text", "Check"])
                .is_err()
        );
        assert!(
            Args::try_parse_from([
                "eefn",
                "requests",
                "submit-process",
                "--program",
                "tool.exe"
            ])
            .is_err()
        );
    }
    #[test]
    fn connection_adapters_preserve_existing_commands_and_keep_secrets_off_arguments() {
        for argv in [
            vec!["show"],
            vec!["limits", "--work", "2"],
            vec!["pause"],
            vec!["resume"],
            vec!["pair-local"],
            vec!["pair", "--code-file", "private.json"],
            vec!["pair-stdin"],
            vec!["join"],
            vec!["join", "code", "--replace"],
            vec!["join", "--code-file", "invite.txt"],
        ] {
            let args = Args::try_parse_from([vec!["eefn", "connection"], argv].concat()).unwrap();
            let Some(Commands::Connection { command }) = args.command else {
                panic!("wrong command")
            };
            assert_eq!(
                command.command().is_none(),
                matches!(
                    command,
                    eefn::connection_commands::ConnectionAction::PairStdin {}
                        | eefn::connection_commands::ConnectionAction::Join { .. }
                )
            );
        }
        for argv in [
            vec!["pair-stdin", "--code", "private"],
            vec!["pair-stdin", "private"],
            vec!["pair"],
            vec!["join", "code", "--code-file", "invite.txt"],
        ] {
            assert!(Args::try_parse_from([vec!["eefn", "connection"], argv].concat()).is_err());
        }
    }
    #[test]
    fn local_setup_plan_is_explicit_read_only_and_needs_no_ports_or_secrets() {
        assert!(matches!(
            Args::try_parse_from(["eefn", "setup"]).unwrap().command,
            Some(Commands::Setup { local: false, .. })
        ));
        assert!(matches!(
            Args::try_parse_from(["eefn", "setup", "--local"])
                .unwrap()
                .command,
            Some(Commands::Setup { local: true, .. })
        ));
        for flag in ["--apply", "--rotate", "--restart", "--code", "--address"] {
            assert!(Args::try_parse_from(["eefn", "setup", "--local", flag]).is_err());
        }
    }
    #[test]
    fn registration_wait_has_a_fixed_bound_and_cannot_be_combined_with_enrollment() {
        let parse = |seconds| {
            Args::try_parse_from(["eefn", "setup", "--wait-registration-seconds", seconds])
        };
        assert!(matches!(
            parse("60").unwrap().command,
            Some(Commands::Setup {
                wait_registration_seconds: Some(60),
                ..
            })
        ));
        assert!(parse("0").is_err());
        assert!(parse("61").is_err());
        for other in ["--local", "--enroll-local", "--restart-coordinator"] {
            assert!(
                Args::try_parse_from(["eefn", "setup", "--wait-registration-seconds", "1", other])
                    .is_err(),
                "registration wait accepted incompatible flag {other}"
            );
        }
    }
    #[test]
    fn enrollment_is_explicit_and_coordinator_restart_consent_is_separate() {
        assert!(Args::try_parse_from(["eefn", "setup", "--enroll-local"]).is_ok());
        assert!(
            Args::try_parse_from(["eefn", "setup", "--enroll-local", "--restart-coordinator"])
                .is_ok()
        );
        assert!(Args::try_parse_from(["eefn", "setup", "--restart-coordinator"]).is_err());
        assert!(
            Args::try_parse_from(["eefn", "setup", "--local", "--restart-coordinator"]).is_err()
        );
        assert!(Args::try_parse_from(["eefn", "setup", "--local", "--enroll-local"]).is_err());
        for flag in ["--rotate", "--address", "--code", "--permissions"] {
            assert!(Args::try_parse_from(["eefn", "setup", "--enroll-local", flag]).is_err());
        }
    }
    #[test]
    fn recovery_requires_saved_revision_grant_and_operation_without_retry_or_evidence_flags() {
        let args = [
            "eefn",
            "requests",
            "recover-result",
            "job-id",
            "--revision",
            "8",
            "--grant-id",
            "grant",
            "--operation-id",
            "receipt",
        ];
        assert!(Args::try_parse_from(args).is_ok());
        for index in [4, 6, 8] {
            let mut missing = args.to_vec();
            missing.drain(index..index + 2);
            assert!(Args::try_parse_from(missing).is_err());
        }
        for flag in [
            "--retry",
            "--renew",
            "--execute",
            "--report",
            "--resume",
            "--auto-approve",
        ] {
            let mut bad = args.to_vec();
            bad.push(flag);
            assert!(Args::try_parse_from(bad).is_err());
        }
    }
    #[test]
    fn receipt_command_requires_an_id_and_has_no_replay_switch() {
        assert!(Args::try_parse_from(["eefn", "grants", "stop-status"]).is_err());
        assert!(Args::try_parse_from(["eefn", "grants", "stop-status", "--id", "grant"]).is_ok());
        assert!(
            Args::try_parse_from(["eefn", "grants", "stop-status", "--id", "grant", "--replay"])
                .is_err()
        );
        for command in ["receipt", "result"] {
            assert!(Args::try_parse_from(["eefn", "grants", command]).is_err());
            assert!(
                Args::try_parse_from(["eefn", "grants", command, "--id", "receipt-id"]).is_ok()
            );
            assert!(
                Args::try_parse_from(["eefn", "grants", command, "--id", "receipt-id", "--replay"])
                    .is_err()
            );
            assert!(
                Args::try_parse_from([
                    "eefn",
                    "requests",
                    command,
                    "job-id",
                    "--grant-id",
                    "grant-id"
                ])
                .is_ok()
            );
            assert!(
                Args::try_parse_from([
                    "eefn",
                    "requests",
                    command,
                    "job-id",
                    "--grant-id",
                    "grant-id",
                    "--retry"
                ])
                .is_err()
            );
        }
        assert!(Args::try_parse_from(["eefn", "grants", "receipt"]).is_err());
        assert!(Args::try_parse_from(["eefn", "grants", "receipt", "--id", "receipt-id"]).is_ok());
        assert!(
            Args::try_parse_from([
                "eefn",
                "grants",
                "receipt",
                "--id",
                "receipt-id",
                "--replay"
            ])
            .is_err()
        );
    }

    #[test]
    fn network_commands_require_complete_coordinator_metadata() {
        Args::try_parse_from([
            "eefn",
            "network",
            "set",
            "--advertise-address",
            "26.1.2.3",
            "--json",
        ])
        .unwrap();
        Args::try_parse_from(["eefn", "--no-ui"]).unwrap();
        assert!(
            Args::try_parse_from(["eefn", "network", "set", "--coordinator-id", "eef-a"]).is_err()
        );
        assert!(
            Args::try_parse_from([
                "eefn",
                "network",
                "set",
                "--advertise-address",
                "26.1.2.3",
                "--clear-address"
            ])
            .is_err()
        );
    }

    #[test]
    fn explicit_model_selection_parses_without_model_assumptions() {
        let selected = parse_selected_model("owner/model:tag=VLM").unwrap();
        assert_eq!(selected.model_id, "owner/model:tag");
        assert_eq!(selected.modality, "vlm");
        assert!(parse_selected_model("unnamed").is_err());
    }

    #[test]
    fn durable_request_commands_require_explicit_revision_and_input() {
        Args::try_parse_from([
            "eefn",
            "requests",
            "submit",
            "--text",
            "Status",
            "--template",
            "system_info",
        ])
        .unwrap();
        Args::try_parse_from([
            "eefn",
            "jobs",
            "request-text",
            "--prompt",
            "Hello",
            "--operation-id",
            "receipt",
        ])
        .unwrap();
        assert!(Args::try_parse_from(["eefn", "requests", "submit", "--text", "Status"]).is_err());
        assert!(
            Args::try_parse_from([
                "eefn",
                "requests",
                "submit",
                "--text",
                "Status",
                "--template",
                "system_info",
                "--file",
                "input.json"
            ])
            .is_err()
        );
        Args::try_parse_from(["eefn", "requests", "prepare", "id", "--revision", "1"]).unwrap();
        assert!(Args::try_parse_from(["eefn", "requests", "prepare", "id"]).is_err());
        assert!(
            Args::try_parse_from([
                "eefn",
                "requests",
                "prepare",
                "id",
                "--revision",
                "1",
                "--template",
                "system_info"
            ])
            .is_err()
        );
        for args in [
            vec!["eefn", "requests", "open", "--text", "Check"],
            vec![
                "eefn",
                "requests",
                "open-proposal",
                "--file",
                "proposal.json",
            ],
            vec!["eefn", "requests", "draft", "id"],
            vec![
                "eefn",
                "requests",
                "answer",
                "id",
                "--revision",
                "1",
                "--text",
                "Bedroom",
            ],
            vec![
                "eefn",
                "requests",
                "revise-proposal",
                "id",
                "--revision",
                "2",
                "--file",
                "proposal.json",
            ],
        ] {
            Args::try_parse_from(args).unwrap();
        }
        assert!(
            Args::try_parse_from(["eefn", "requests", "answer", "id", "--text", "Bedroom"])
                .is_err()
        );
        assert!(
            Args::try_parse_from([
                "eefn",
                "requests",
                "revise-proposal",
                "id",
                "--file",
                "proposal.json"
            ])
            .is_err()
        );
        assert!(Args::try_parse_from(["eefn", "requests", "open"]).is_err());
        for command in [
            vec!["eefn", "requests", "plan", "id"],
            vec![
                "eefn",
                "requests",
                "compile",
                "id",
                "--revision",
                "1",
                "--template",
                "system_info",
            ],
            vec![
                "eefn",
                "requests",
                "compile",
                "id",
                "--revision",
                "1",
                "--template",
                "system_info",
                "--node",
                "owner",
            ],
            vec![
                "eefn",
                "requests",
                "compile",
                "id",
                "--revision",
                "1",
                "--file",
                "plan.json",
            ],
        ] {
            Args::try_parse_from(command).unwrap();
        }
        for command in [
            vec!["eefn", "requests", "compile", "id", "--revision", "1"],
            vec![
                "eefn",
                "requests",
                "compile",
                "id",
                "--template",
                "system_info",
            ],
            vec![
                "eefn",
                "requests",
                "compile",
                "id",
                "--revision",
                "1",
                "--template",
                "system_info",
                "--file",
                "plan.json",
            ],
            vec![
                "eefn",
                "requests",
                "compile",
                "id",
                "--revision",
                "1",
                "--file",
                "plan.json",
                "--node",
                "owner",
            ],
        ] {
            assert!(Args::try_parse_from(command).is_err());
        }
    }
}
