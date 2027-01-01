use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use tracing::info;

#[derive(Debug, Parser)]
#[command(name = "eef", version, about = "eef native coordinator")]
struct Args {
    /// Record one redacted service panic to a new local file; never overwrite.
    #[arg(long)]
    panic_report: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
    #[arg(long, global = true)]
    json: bool,
    #[arg(long)]
    open_dashboard: bool,
    /// Run command/API services without serving the browser UI.
    #[arg(long)]
    no_ui: bool,
    #[arg(long, global = true, default_value = "config/default_identity.yaml")]
    config: PathBuf,
    #[arg(long, default_value = "data/eef_memory.db")]
    database: PathBuf,
    #[arg(long)]
    host: Option<String>,
    #[arg(long)]
    port: Option<u16>,
    #[arg(long)]
    no_brain: bool,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Initialize missing coordinator settings offline; preserve existing credentials.
    Initialize,
    /// Inspect this package; explicitly probe bundled runtimes without a service.
    Doctor {
        #[command(flatten)]
        options: eefn::package_health::Args,
    },
    /// The versions that updates left on this PC, and how to delete the ones
    /// that are not needed.
    Versions {
        #[command(subcommand)]
        command: eefn::old_versions::Action,
    },
    /// Restore this exact application package; preserve settings and restart separately.
    Repair {
        #[command(flatten)]
        artifact: eefn::package_repair::RepairArgs,
    },
    /// Opt into bounded missing-bundled-file maintenance; never models or restarts.
    RepairSetup {
        #[command(subcommand)]
        command: eefn::package_setup::Action,
    },
    /// Enable/inspect/stop bounded automatic fixed-input work as the local owner.
    AutomationSchedules {
        #[command(subcommand)]
        command: eef::automation_schedule::ScheduleCommand,
    },
    /// Save/inspect/revoke bounded reusable approval as the local owner; never dispatch.
    AutomationPolicies {
        #[command(subcommand)]
        command: eefn::automation_policy::PolicyCommand,
    },
    /// Save/inspect/revoke explicit bounded interpreter-sharing policy; never dispatch.
    InterpreterPolicies {
        #[command(subcommand)]
        command: eef::interpreter_policy::Action,
    },
    /// Reserve bounded authority for an independently compiled job, without starting work.
    AutomationOccurrences {
        #[command(subcommand)]
        command: eefn::automation_occurrence::OccurrenceCommand,
    },
    /// Author/inspect/remove disabled automation definitions as the local owner; never run them.
    Automations {
        #[command(subcommand)]
        command: eefn::automation::AutomationCommand,
    },
    /// Inspect/compile/approve reviewed requests as the local owner, without dispatch.
    Requests {
        #[command(subcommand)]
        command: eef::request_planning::PlanningAction,
    },
    /// Inspect/save non-model scheduler limits as the local coordinator owner.
    Scheduling {
        #[command(subcommand)]
        command: eef::scheduling::SchedulingCommand,
    },
    /// Local-owner node credential provisioning and migration (not execution grants).
    Credentials {
        #[command(subcommand)]
        command: eef::credentials::CredentialCommand,
    },
    /// Inspect models advertised by connected nodes without loading or downloading.
    Models {
        #[command(subcommand)]
        command: ModelsCommand,
    },
    /// What happened in the network, newest first: nodes, roles, jobs, settings (docs/LOGS.md).
    Log {
        /// Only lines before this one: `next_before` of the page before.
        #[arg(long)]
        before: Option<u64>,
        /// Most lines (1-200).
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    /// Read the coordinator's event log: jobs, approvals, model state, nodes and local activity.
    /// Events carry sequence numbers; --after-seq resumes and --follow keeps reading.
    Events {
        /// Return events after this sequence number. Without it, only the log bounds
        /// (or, with --follow, events from now on).
        #[arg(long)]
        after_seq: Option<u64>,
        /// Comma-separated topics such as job.* or node.local_activity.
        #[arg(long)]
        topics: Option<String>,
        /// Most events per page (1-500).
        #[arg(long, default_value_t = 100)]
        limit: usize,
        /// Keep printing events as one JSON line each, resuming after a dropped connection.
        #[arg(long)]
        follow: bool,
    },
    /// Mark nodes as owner-controlled or borrowed; borrowed nodes run only work that names them.
    Nodes {
        #[command(subcommand)]
        command: eef::node_trust::NodesCommand,
    },
    /// Dashboard modules: list them, or choose the one /app/ opens.
    Ui {
        #[command(subcommand)]
        command: UiCommand,
    },
    /// Multi-PC job graphs: propose for review, approve once for every part, withdraw, or stop.
    Graphs {
        #[command(subcommand)]
        command: eef::job_graph::GraphsCommand,
    },
    /// Standing grants and the safe auto-grant list for principals (auto-granting starts off).
    StandingGrants {
        #[command(subcommand)]
        command: eef::standing_grants::StandingGrantsCommand,
    },
    /// One-use invites that add a PC to this network.
    Invites {
        #[command(subcommand)]
        command: eef::invites::InvitesCommand,
    },
    /// Principals: owner-created automation identities, each bound to one eef node.
    Principals {
        #[command(subcommand)]
        command: eef::principals::PrincipalsCommand,
    },
    /// Owner-approved control of a connected node.
    Node {
        #[command(subcommand)]
        command: NodeCommand,
    },
    /// Request coordinator restart. Use diagnostics to verify completion.
    Restart,
    /// Backup coordinator: show this coordinator's epoch, or take over by
    /// hand when the other coordinator is down (docs/BACKUP-COORDINATOR.md).
    Coordinator {
        #[command(subcommand)]
        command: CoordinatorCommand,
    },
    /// Plan or apply module changes on an eef node (docs/MODULES.md).
    Modules {
        #[command(subcommand)]
        command: ModulesCommand,
    },
    /// Everything that can be called: each API route, what it does and the
    /// permission it needs, and what the connected PCs can do now.
    Catalogue,
    /// This coordinator's status: version, role, the eef nodes and what they
    /// report (the same as /api/status).
    Status,
    /// The devices and areas the coordinator knows.
    World,
    /// Saved task plans.
    Tasks,
    /// Recent coordinator messages (newest last).
    Logs {
        #[arg(long, default_value_t = 100)]
        limit: usize,
    },
    /// Show or replace this coordinator's settings.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Whether eef starts when you sign in on this PC.
    Startup {
        #[command(subcommand)]
        command: StartupCommand,
    },
    /// Update this coordinator, or an eef node, to the newest version or to the
    /// one you name.
    #[command(args_conflicts_with_subcommands = true)]
    Update {
        #[command(subcommand)]
        command: Option<UpdateCommand>,
        /// An eef node instead of this coordinator, by its name or its ID.
        #[arg(long)]
        node: Option<String>,
        /// This exact release of eef, test builds too. Needs no dev mode.
        #[arg(long)]
        version: Option<String>,
        /// Install it, but keep the running version until the next restart.
        #[arg(long)]
        no_restart: bool,
    },
    /// For whoever releases eef: make the key that signs updates, and sign
    /// update feeds with it (docs/UPDATES.md).
    ReleaseKey {
        #[command(subcommand)]
        command: eefn::release_signing::Action,
    },
    /// Also take test builds and nightly builds of eef on this PC, until you
    /// turn it off (docs/DEV-MODE.md). Only at this PC; read at each check.
    DevMode {
        #[command(subcommand)]
        command: eefn::dev_mode::Action,
    },
    /// Groups of eef nodes and their presets (notice settings and busy
    /// limits only; docs/NODE-GROUPS.md).
    Groups {
        #[command(subcommand)]
        command: GroupsCommand,
    },
    /// Roles: what each eef node may do to the network (docs/ROLES.md).
    Roles {
        #[command(subcommand)]
        command: RolesCommand,
    },
    /// What each eef node's modules may ask of the others
    /// (docs/MODULE-COMMANDS.md).
    Commands {
        #[command(subcommand)]
        command: ModuleCommandsCommand,
    },
    /// Adding this PC's own eef node during first-run setup.
    Enrollment {
        #[command(subcommand)]
        command: EnrollmentCommand,
    },
    /// The eef node on this PC as this coordinator sees it (GET /api/node/status).
    LocalNode,
    /// The assistant's response rules.
    Rules {
        #[command(subcommand)]
        command: RulesCommand,
    },
    /// The network's default notice sound, used by eef nodes whose person
    /// chose no sound of their own (docs/NOTIFICATIONS.md).
    NetworkSound {
        #[command(subcommand)]
        command: NetworkSoundCommand,
    },
    /// Node chat with the people at the other nodes (docs/CHAT.md).
    Chat {
        #[command(subcommand)]
        command: eefn::chat::Command,
    },
    /// See and use the pages of modules on this PC (docs/MODULE-LINK.md).
    ModuleViews {
        #[command(subcommand)]
        command: eefn::module_views::Command,
    },
    /// Manage exact, directional peer-discovery grants as the local eef owner.
    Discovery {
        #[command(subcommand)]
        command: eef::discovery::DiscoveryCommand,
    },
    /// Export minimal diagnostics, or ping a connected node or test its speed.
    Diagnostics {
        #[arg(long)]
        node: Option<String>,
        #[arg(long, default_value_t = 3)]
        samples: usize,
        /// Measure how fast the connection to the node is; sends up to 12 MB.
        #[arg(long, requires = "node")]
        speed: bool,
    },
    /// Create a PRIVATE pairing code using a reachable coordinator endpoint.
    Invite {
        #[arg(long)]
        address: String,
    },
    /// Show a notice on another PC: proposes and approves (as the local
    /// owner) a one-part job graph that runs notify.show on that eef node,
    /// under its own notification settings and quiet hours.
    Notify {
        /// The eef node whose screen shows it.
        #[arg(long, required_unless_present = "group", conflicts_with = "group")]
        node: Option<String>,
        /// Every eef node in this group (eef groups), one notice each.
        #[arg(long)]
        group: Option<String>,
        #[arg(long)]
        title: String,
        /// The text; `@path` reads it from a file.
        #[arg(long)]
        body: Option<String>,
        /// Keep reminding on that PC until someone responds there.
        #[arg(long)]
        needs_response: bool,
        /// Seconds between reminders (180-300).
        #[arg(long)]
        remind_every: Option<u64>,
        #[arg(long)]
        max_reminders: Option<u32>,
        /// Play no sound for this notice.
        #[arg(long)]
        no_sound: bool,
    },
}

#[derive(Debug, Subcommand)]
enum CoordinatorCommand {
    Status,
    /// Write this coordinator's setup (trust, principals, standing grants,
    /// scheduling, discovery; no credentials) to a file for a standby.
    Snapshot {
        #[arg(long)]
        out: std::path::PathBuf,
    },
    /// Keep a snapshot from the main coordinator here, read-only.
    KeepCopy {
        file: std::path::PathBuf,
    },
    /// On a backup: keep the main coordinator's names, groups, roles, what
    /// modules may ask for, which nodes are yours and who was removed. Copied
    /// every minute through the eef node on this PC; --on also copies now.
    FollowMain {
        #[arg(long, conflicts_with = "off")]
        on: bool,
        #[arg(long, conflicts_with_all = ["pass_on", "no_pass_on"])]
        off: bool,
        /// Nodes that cannot reach the main may come through this PC. It
        /// cannot read what they send.
        #[arg(long, conflicts_with = "no_pass_on")]
        pass_on: bool,
        #[arg(long)]
        no_pass_on: bool,
    },
    /// On the main: the backup coordinators that keep its setup, whether each
    /// may stand in, and which goes first.
    Backups {
        /// Change this one, by the eef node on its PC.
        #[arg(long, requires = "change")]
        node: Option<String>,
        /// It may stand in while this coordinator is away.
        #[arg(long, group = "change", requires = "node", conflicts_with = "off")]
        on: bool,
        /// It may not. A takeover by hand there still works.
        #[arg(long, group = "change", requires = "node")]
        off: bool,
        /// It shows what this coordinator shows, and can change nothing.
        #[arg(long, group = "change", requires = "node", conflicts_with = "no_see")]
        see: bool,
        /// It shows only its own.
        #[arg(long, group = "change", requires = "node")]
        no_see: bool,
        /// Its place, 1 for the one that goes first.
        #[arg(long, group = "change", requires = "node")]
        place: Option<usize>,
    },
    /// The takeover key: with it another PC can become this main coordinator.
    /// Shows whether there is one and which copies exist.
    TakeoverKey {
        /// Make a new one and show it, once. The one before opens no copy made
        /// from now on.
        #[arg(long, conflicts_with_all = ["off", "save"])]
        new: bool,
        /// Keep no copies any more.
        #[arg(long, conflicts_with = "save")]
        off: bool,
        /// Write the locked copy to a file, such as on a USB stick.
        #[arg(long)]
        save: Option<std::path::PathBuf>,
    },
    /// On a backup that may see the main: what the main shows at one address of
    /// its API, such as /api/commands/nodes.
    SeeMain {
        address: String,
    },
    /// Hand this network over to a backup while both PCs run. Say --to here,
    /// then --accept on that PC. This PC becomes the backup.
    Handover {
        /// The eef node on the backup's PC.
        #[arg(long, group = "what")]
        to: Option<String>,
        /// Take the offer back.
        #[arg(long, group = "what")]
        cancel: bool,
        /// On the backup's PC: become the main.
        #[arg(long, group = "what")]
        accept: bool,
    },
    /// Make this PC the main coordinator. Reads the takeover key from standard
    /// input and shows what it found; --yes does it.
    BecomeMain {
        /// A saved copy. Without it, the one this backup got from the main.
        #[arg(long)]
        file: Option<std::path::PathBuf>,
        #[arg(long)]
        yes: bool,
    },
    /// Show the read-only copy kept here.
    Copy,
    /// Become the active coordinator. eef nodes that connect here from now
    /// on refuse the coordinator before it. Hand back by running this on the
    /// main again. Nothing has to be restarted.
    Takeover {
        /// The epoch `status` showed for this coordinator.
        #[arg(long)]
        expected_epoch: u64,
        /// Confirm: the other coordinator is down and is to be fenced off.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum ModulesCommand {
    /// List the modules eef ships: what each needs, adds and asks for.
    Catalogue,
    /// Show the ordered steps, with the command to run at that PC for each.
    Plan {
        #[arg(long)]
        node: String,
        #[arg(long)]
        enable: Vec<String>,
        #[arg(long)]
        disable: Vec<String>,
    },
    /// Apply the plan where that PC allows changes from other nodes; a failed
    /// step undoes the ones before it.
    Apply {
        #[arg(long)]
        node: String,
        #[arg(long)]
        enable: Vec<String>,
        #[arg(long)]
        disable: Vec<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Bring the modules eef itself releases, such as llama.cpp, up to date on
    /// a node that allows changes from other nodes. Other modules stay as
    /// they are.
    Update {
        #[arg(long)]
        node: String,
        /// Only these; all of them without a name.
        ids: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
enum ConfigCommand {
    /// Print the settings (secrets are replaced).
    Show,
    /// Replace the settings with a JSON file (validated, a backup is kept).
    Save { file: PathBuf },
}

#[derive(Debug, Subcommand)]
enum StartupCommand {
    Show,
    On,
    Off,
}

#[derive(Debug, Subcommand)]
enum UpdateCommand {
    Status,
    Check,
    /// Install the newest version, the same as `eef update`.
    Apply,
    /// Go back to the version that ran before the last update. Once more
    /// returns to the newer one. Works also when eef does not start.
    Back,
}

#[derive(Debug, Subcommand)]
enum EnrollmentCommand {
    /// Where first-run enrollment of this PC's eef node stands.
    Status,
    /// Prepare enrollment from a JSON request file (eefn::enrollment::PrepareRequest).
    Prepare { file: PathBuf },
    /// Restart the coordinator to finish enrollment, from a JSON request file.
    Restart { file: PathBuf },
}

#[derive(Debug, Subcommand)]
enum RolesCommand {
    /// The roles, highest first, and what each eef node may do.
    List,
    /// Add a role under the others.
    Create {
        id: String,
        #[arg(long)]
        name: String,
        /// 0 to 7, one of the dashboard's colours.
        #[arg(long)]
        color: Option<u8>,
    },
    /// Give a role another name and colour.
    Edit {
        id: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        color: Option<u8>,
        /// List its eef nodes under its name, apart from the others.
        #[arg(long)]
        separate: Option<bool>,
    },
    Delete {
        id: String,
    },
    /// Move a role; place 0 is the highest.
    Move {
        id: String,
        #[arg(long)]
        place: usize,
    },
    /// Set a permission of a role, of `everyone`, of a group (`group:<id>`)
    /// or of one eef node (`node:<id>`).
    Set {
        id: String,
        #[arg(value_parser = clap::builder::PossibleValuesParser::new(
            eef::roles::Permission::ALL.map(eef::roles::Permission::id)))]
        permission: String,
        /// `unset` leaves it to what comes after: groups, roles, everyone.
        #[arg(value_parser = ["allow", "ask", "no", "unset"])]
        choice: String,
    },
    /// Give an eef node a role.
    Give {
        id: String,
        #[arg(long)]
        node: String,
    },
    /// Take a role from an eef node.
    Take {
        id: String,
        #[arg(long)]
        node: String,
    },
    /// Drop what is set for one eef node alone; its groups and roles decide.
    Sync {
        node: String,
    },
}

#[derive(Debug, Subcommand)]
enum ModuleCommandsCommand {
    /// The lists, what each eef node can do and what was refused lately.
    List,
    /// Decide a command for `everyone` (your own eef nodes), a group
    /// (`group:<id>`) or one eef node (`node:<id>`).
    Set {
        id: String,
        module: String,
        /// Such as `system.info`, `screen.capture` or `filesystem.read`.
        command: String,
        /// `allow` starts it without asking you. `unset` leaves it to what
        /// comes after: groups, everyone, then ask.
        #[arg(value_parser = ["allow", "ask", "off", "unset"])]
        choice: String,
    },
    /// Drop what is set for one eef node alone.
    Sync { node: String },
}

#[derive(Debug, Subcommand)]
enum GroupsCommand {
    /// The groups, presets and what each named eef node would get.
    List,
    Create {
        id: String,
        #[arg(long)]
        name: String,
    },
    Rename {
        id: String,
        #[arg(long)]
        name: String,
    },
    Delete {
        id: String,
    },
    /// Put an eef node in a group.
    Add {
        id: String,
        node: String,
    },
    Remove {
        id: String,
        node: String,
    },
    /// Replace a preset from a JSON file such as
    /// {"notices":{"sound_volume":60},"busy":{"gpu":40}}. TARGET is a group
    /// id, "network" for the defaults, or "node:<id>" for one eef node.
    Preset {
        target: String,
        file: PathBuf,
    },
    /// Send connected eef nodes their resolved presets; each PC's remote
    /// settings mode decides.
    Apply {
        #[arg(long)]
        node: Option<String>,
    },
    /// Turn one eef node's functions on or off as its groups and every node
    /// have them; its volume, position and limits stay.
    /// `eef groups apply --node <node>` then sends it.
    Sync {
        node: String,
    },
    /// Apply presets to each eef node when it connects (on), or stop (off).
    OnConnect {
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
}

#[derive(Debug, Subcommand)]
enum RulesCommand {
    List,
    /// Add a rule from a JSON file.
    Add {
        file: PathBuf,
    },
    Remove {
        id: String,
    },
    /// Turn a rule on or off.
    Toggle {
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum NetworkSoundCommand {
    /// The current network sound and its volume.
    Show,
    /// Use a WAV file (at most 1 MiB) as the network sound.
    Set {
        file: PathBuf,
        /// 0 to 200 percent of the file; 100 plays it as is.
        #[arg(long, default_value_t = 100)]
        volume: u32,
    },
    /// Remove the network sound; each PC uses its own setting again.
    Clear,
}

#[derive(Debug, Subcommand)]
enum NodeCommand {
    /// Consent to one bounded exact-model check after setup, or inspect/cancel its wait.
    SetupModelCheck {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eef::setup_model_check::Action,
    },
    /// Explicitly test one selected interpreter or inspect historical test evidence.
    VerifyModel {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eef::model_verification::Action,
    },
    /// Manage a node's shared installation maintenance policy, not repair approval.
    RepairSetup {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::package_setup::policy::Action,
    },
    /// Explain a connected node's setup and next steps; never run setup or work.
    Setup {
        #[arg(long)]
        node: String,
    },
    /// Inspect/save bootstrap preferences with current local node-owner consent.
    ModelBootstrapPolicy {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::model_bootstrap::Action,
    },
    /// Inspect/save a node's Python budgets; writes need current local consent.
    Python {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::python_policy::Action,
    },
    /// Inspect a node's continuous source bindings; never start capture.
    WorkloadSources {
        #[arg(long)]
        node: String,
    },
    /// Inspect camera bindings and permissions on a node; never open a device.
    CameraWorkloadSources {
        #[arg(long)]
        node: String,
    },
    /// Inspect camera and vision model configuration; never contact either.
    VisionWorkloadSources {
        #[arg(long)]
        node: String,
    },
    /// Show or change a node's notification settings. A change applies only
    /// where that PC allows remote management.
    NotificationSettings {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::notifications::SettingsAction,
    },
    /// Look at another PC's model backends again now (read-only); the next
    /// heartbeat carries the report.
    RecheckBackends {
        #[arg(long)]
        node: String,
    },
    /// Ask to control another PC's mouse and keyboard for a few minutes
    /// (input.control). The person there is asked first unless they set
    /// disruptive actions to Always there.
    InputSession {
        #[arg(long)]
        node: String,
        /// 1 to 30 minutes.
        #[arg(long, default_value_t = 10)]
        minutes: u32,
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// Restart another PC after a warning. The person at that PC is asked
    /// first unless they set disruptive actions to Always there.
    RestartPc {
        #[arg(long)]
        node: String,
        /// Seconds of warning before Windows restarts (30 to 3600).
        #[arg(long, default_value_t = 60)]
        delay_s: u32,
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// End one program on another PC, named by process id and file name.
    /// The person at that PC is asked first unless they chose Always there.
    EndProgram {
        #[arg(long)]
        node: String,
        #[arg(long)]
        pid: u32,
        /// The program's file name, like game.exe; it must match the process.
        #[arg(long)]
        name: String,
        #[arg(long, default_value = "")]
        reason: String,
    },
    /// Show a text or a colour over another node's screen, or hide it, where
    /// that node allows changes from other nodes.
    Overlay {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::overlays::Action,
    },
    /// Show another PC's use against its busy limits, or set or clear its busy
    /// override; changes apply only where that PC allows remote settings.
    Busy {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::local_activity::Command,
    },
    /// Inspect or set a node's workload policy; never start capture or work.
    WorkloadPolicy {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::workload_policy::Action,
    },
    /// Configure finite relay resources with current local node-owner approval.
    Relay {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::relay_setup::RelayAction,
    },
    /// Configure a camera on an authenticated node with its owner's current approval.
    Camera {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::camera_setup::Action,
    },
    /// Inspect or allow/deny whole node features with current local node-owner approval.
    Permissions {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::permission_commands::PermissionAction,
    },
    /// Read the installed update selector without downloading, applying or restarting.
    UpdateStatus {
        #[arg(long)]
        node: String,
        /// Inspect one retained repair operation without replay or recovery.
        #[arg(long)]
        operation_id: Option<String>,
    },
    /// Install one exact owner-approved release; never changes automatic-update policy.
    Update {
        #[arg(long)]
        node: String,
        #[arg(long)]
        version: String,
        /// Another file than the one of eef's own release. Needs its SHA-256
        /// and size; without these the version alone is enough.
        #[arg(long, requires_all = ["sha256", "size_bytes"])]
        url: Option<String>,
        #[arg(long, requires = "url")]
        sha256: Option<String>,
        #[arg(long, requires = "url")]
        size_bytes: Option<u64>,
        /// Explicit consent for this alpha/beta/RC artifact only.
        #[arg(long)]
        allow_prerelease: bool,
        /// Restore this exact running build in a separate bundle, not a newer version.
        #[arg(long)]
        repair: bool,
        /// Stable identity for this repair only; an admitted ID is never replayed.
        #[arg(long, requires = "repair")]
        operation_id: Option<String>,
    },
    /// Inspect or edit a connected node's model selections with its owner's approval.
    Models {
        #[arg(long)]
        node: String,
        #[command(subcommand)]
        command: eefn::model_cli::ModelsAction,
    },
    /// Control owned selected GGUF residency with current node owner approval.
    ModelLifecycle {
        #[arg(long)]
        node: String,
        #[command(flatten)]
        command: eefn::model_lifecycle::LifecycleArgs,
    },
    /// Inspect/save the node's lifecycle policy; applying it requires explicit restart.
    ModelLifecyclePolicy {
        #[arg(long)]
        node: String,
        #[command(flatten)]
        command: eefn::model_lifecycle_policy::PolicyArgs,
    },
    /// Restart the node app, not Windows. Requires local node management approval.
    Restart {
        #[arg(long)]
        node: String,
        /// Wait for a new runtime ID (0 acknowledges only; maximum 60).
        #[arg(long, default_value_t = 30)]
        wait_seconds: u64,
    },
}

#[derive(Debug, Subcommand)]
enum ModelsCommand {
    /// Preview current model candidates; does not authorize or execute inference.
    Route {
        #[arg(long,value_parser=["llm.infer","vlm.analyze"])]
        capability: String,
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        node: Option<String>,
        #[arg(long)]
        backend: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Estimate owned-model startup and decode time at this output budget.
        #[arg(long)]
        output_token_budget: Option<u64>,
        #[arg(long, default_value_t = 8)]
        limit: usize,
    },
    List {
        #[arg(long)]
        node: Option<String>,
        #[arg(long)]
        capability: Option<String>,
        #[arg(long)]
        after: Option<String>,
        /// Maximum nodes per page, not number of models (1-32).
        #[arg(long, default_value_t = 8)]
        limit: usize,
    },
    /// Send one prompt to a model as an ordinary job graph (proposed and
    /// approved by you, like any other) and print its answer.
    Run {
        /// A model ID from eef models list, such as gemma4:latest.
        model: String,
        /// The prompt, or @path to read it from a file.
        prompt: String,
        /// The eef node to run on; by default the first that advertises it.
        #[arg(long)]
        node: Option<String>,
        #[arg(long, default_value_t = 512)]
        max_tokens: u64,
        /// Seconds the run may take, loading the model included (1-600).
        /// The PC running it may set a lower limit.
        #[arg(long, default_value_t = 300,
            value_parser = clap::value_parser!(u64).range(1..=600))]
        timeout: u64,
        /// Whether the model thinks before it answers: off is much faster, on
        /// is better at hard questions. Left out, the model decides. The
        /// setting of the PC that runs it wins.
        #[arg(long, value_parser = ["on", "off"])]
        thinking: Option<String>,
    },
}

#[cfg(test)]
mod credential_cli_tests {
    use super::*;
    /// The parsed command stays small: a large variant belongs in a Box.
    #[test]
    fn parsed_commands_stay_small() {
        let sizes = [
            ("Args", std::mem::size_of::<Args>()),
            ("Command", std::mem::size_of::<Command>()),
            ("NodeCommand", std::mem::size_of::<NodeCommand>()),
        ];
        assert!(
            sizes.iter().all(|(_, size)| *size <= 1024),
            "command sizes in bytes: {sizes:?}"
        );
    }
    #[test]
    fn only_a_read_only_journal_busy_refusal_is_reported_as_busy() {
        let busy = serde_json::json!({"success":false,"error_code":"journal_busy"});
        assert_eq!(rejection_code(false, &busy), "coordinator_busy");
        assert_eq!(rejection_code(true, &busy), "automation_rejected");
        let other = serde_json::json!({"success":false,"error":"Policy missing"});
        assert_eq!(rejection_code(false, &other), "automation_rejected");
        assert_eq!(
            rejection_code(false, &serde_json::Value::Null),
            "automation_rejected"
        );
    }
    #[test]
    fn interpreter_usage_cli_pins_policy_and_bounded_sequence_page() {
        let id = uuid::Uuid::new_v4().to_string();
        let args = Args::try_parse_from([
            "eef",
            "interpreter-policies",
            "usage",
            &id,
            "--limit",
            "1",
            "--after-sequence",
            "2",
        ])
        .unwrap();
        let Some(Command::InterpreterPolicies {
            command: eef::interpreter_policy::Action::Usage(options),
        }) = args.command
        else {
            panic!("Wrong usage command")
        };
        options.validate().unwrap();
        assert_eq!(options.id, Some(id));
        assert_eq!(options.limit, 1);
        assert_eq!(options.after_sequence, 2);
    }
    #[test]
    fn interpreter_route_cli_keeps_origin_and_explicit_local_model_preferences() {
        let args = Args::try_parse_from([
            "eef",
            "interpreter-policies",
            "resolve",
            "--origin",
            "input",
            "--local-only",
            "--backend",
            "ollama",
            "--model-id",
            "chosen",
        ])
        .unwrap();
        let Some(Command::InterpreterPolicies {
            command: eef::interpreter_policy::Action::Resolve(options),
        }) = args.command
        else {
            panic!("Wrong interpreter route command")
        };
        options.validate().unwrap();
        assert!(options.local_only);
        assert_eq!(options.origin_node, "input");
        assert_eq!(options.backend.as_deref(), Some("ollama"));
        assert_eq!(options.model_id.as_deref(), Some("chosen"));
        assert!(Args::try_parse_from(["eef", "interpreter-policies", "resolve"]).is_err());
    }
    #[test]
    fn interpreter_policy_cli_requires_explicit_nodes_and_derives_bounded_allowances() {
        let args = Args::try_parse_from([
            "eef",
            "interpreter-policies",
            "approve",
            "--origin",
            "input-node",
            "--provider",
            "model-node",
            "--max-calls",
            "2",
            "--max-output-tokens",
            "128",
            "--max-execution-ms",
            "1000",
            "--max-result-bytes",
            "4096",
        ])
        .unwrap();
        let Some(Command::InterpreterPolicies {
            command: eef::interpreter_policy::Action::Approve(options),
        }) = args.command
        else {
            panic!("Wrong interpreter policy command")
        };
        let command = options.command(3).unwrap();
        let eefn::interpreter_policy::Command::Approve {
            generation,
            scope,
            limits,
            ..
        } = command
        else {
            unreachable!()
        };
        assert_eq!(generation, 3);
        assert_eq!(scope.origin_nodes, vec!["input-node"]);
        assert_eq!(scope.provider_nodes, vec!["model-node"]);
        assert_eq!(limits.max_reserved_output_tokens, 256);
        assert_eq!(limits.max_reserved_execution_ms, 2000);
        assert_eq!(limits.max_reserved_result_bytes, 8192);
        for args in [
            vec!["eef", "interpreter-policies", "approve"],
            vec![
                "eef",
                "interpreter-policies",
                "approve",
                "--origin",
                "input-node",
            ],
            vec!["eef", "interpreter-policies", "show", "--execute"],
            vec!["eef", "interpreter-policies", "revoke", "policy", "--retry"],
        ] {
            assert!(Args::try_parse_from(args).is_err());
        }
    }

    #[test]
    fn remote_vision_source_cli_cannot_select_models_probe_or_execute() {
        let base = [
            "eef",
            "node",
            "vision-workload-sources",
            "--node",
            "fixture",
        ];
        assert!(matches!(
            Args::try_parse_from(base).unwrap().command,
            Some(Command::Node {
                command: NodeCommand::VisionWorkloadSources { .. }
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
            assert!(Args::try_parse_from(base.into_iter().chain([flag])).is_err());
        }
    }
    #[test]
    fn remote_camera_source_cli_needs_only_a_node_and_cannot_capture_or_change_permissions() {
        let base = [
            "eef",
            "node",
            "camera-workload-sources",
            "--node",
            "fixture",
        ];
        assert!(matches!(
            Args::try_parse_from(base).unwrap().command,
            Some(Command::Node {
                command: NodeCommand::CameraWorkloadSources { .. }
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
            assert!(Args::try_parse_from(base.into_iter().chain([flag])).is_err());
        }
    }
    #[test]
    fn setup_check_cli_requires_exact_model_consent_and_read_commands_cannot_arm() {
        let base = ["eef", "node", "setup-model-check", "--node", "fixture"];
        let arm = [
            "arm",
            "--backend",
            "llamacpp",
            "--model-id",
            "chosen",
            "--allow-inference",
        ];
        assert!(Args::try_parse_from(base.into_iter().chain(arm)).is_ok());
        for missing in ["--allow-inference", "--backend", "--model-id"] {
            let mut args = base.to_vec();
            let mut i = 0;
            while i < arm.len() {
                if arm[i] == missing {
                    i += if missing == "--allow-inference" { 1 } else { 2 };
                } else {
                    args.push(arm[i]);
                    i += 1;
                }
            }
            assert!(Args::try_parse_from(args).is_err());
        }
        for operation in ["inspect", "cancel-wait"] {
            assert!(Args::try_parse_from(base.into_iter().chain([operation])).is_err());
            assert!(
                Args::try_parse_from(base.into_iter().chain([
                    operation,
                    "--operation-id",
                    "fixture"
                ]))
                .is_ok()
            );
            for extra in [
                "--allow-inference",
                "--model-id",
                "--backend",
                "--wait-seconds",
            ] {
                assert!(
                    Args::try_parse_from(base.into_iter().chain([
                        operation,
                        "--operation-id",
                        "fixture",
                        extra
                    ]))
                    .is_err()
                );
            }
        }
        for seconds in ["0", "301"] {
            assert!(
                Args::try_parse_from(
                    base.into_iter()
                        .chain(arm)
                        .chain(["--wait-seconds", seconds])
                )
                .is_err()
            );
        }
    }
    #[test]
    fn model_check_cli_requires_explicit_consent_and_separates_inspection() {
        assert!(
            Args::try_parse_from(["eef", "node", "verify-model", "--node", "fixture", "start"])
                .is_err()
        );
        assert!(
            Args::try_parse_from([
                "eef",
                "node",
                "verify-model",
                "--node",
                "fixture",
                "start",
                "--allow-inference"
            ])
            .is_ok()
        );
        assert!(
            Args::try_parse_from([
                "eef",
                "node",
                "verify-model",
                "--node",
                "fixture",
                "inspect"
            ])
            .is_err()
        );
        assert!(
            Args::try_parse_from([
                "eef",
                "node",
                "verify-model",
                "--node",
                "fixture",
                "inspect",
                "--operation-id",
                "fixture"
            ])
            .is_ok()
        );
        for flag in [
            "--allow-inference",
            "--restart",
            "--prompt",
            "--model",
            "--approve",
        ] {
            assert!(
                Args::try_parse_from([
                    "eef",
                    "node",
                    "verify-model",
                    "--node",
                    "fixture",
                    "inspect",
                    "--operation-id",
                    "fixture",
                    flag
                ])
                .is_err()
            );
        }
    }
    #[test]
    fn node_setup_cli_requires_only_a_node_and_exposes_no_mutation_flags() {
        let args = Args::try_parse_from(["eef", "node", "setup", "--node", "fixture"]).unwrap();
        assert!(
            matches!(args.command,Some(Command::Node{command:NodeCommand::Setup{node}}) if node=="fixture")
        );
        assert!(Args::try_parse_from(["eef", "node", "setup"]).is_err());
        for flag in ["--approve", "--restart", "--install", "--enable-automation"] {
            assert!(
                Args::try_parse_from(["eef", "node", "setup", "--node", "fixture", flag]).is_err()
            );
        }
    }
    #[test]
    fn bootstrap_policy_cli_requires_node_and_exposes_no_download_or_restart() {
        Args::try_parse_from([
            "eef",
            "node",
            "model-bootstrap-policy",
            "--node",
            "owner",
            "configure",
            "--mode",
            "managed",
        ])
        .unwrap();
        assert!(Args::try_parse_from(["eef", "node", "model-bootstrap-policy", "show"]).is_err());
        for flag in [
            "--download",
            "--load",
            "--restart",
            "--execute",
            "--allow-remote",
        ] {
            assert!(
                Args::try_parse_from([
                    "eef",
                    "node",
                    "model-bootstrap-policy",
                    "--node",
                    "owner",
                    "show",
                    flag
                ])
                .is_err()
            );
        }
    }

    #[test]
    fn stop_inspection_cli_requires_exact_ids_and_has_no_mutation_options() {
        let base = vec![
            "eef",
            "requests",
            "stop-receipt",
            "job",
            "--grant-id",
            "grant",
        ];
        Args::try_parse_from(&base).unwrap();
        for flag in ["--execute", "--retry", "--restart", "--force", "--stop"] {
            let mut bad = base.clone();
            bad.push(flag);
            assert!(Args::try_parse_from(bad).is_err(), "{flag}");
        }
        assert!(Args::try_parse_from(["eef", "requests", "stop-receipt", "job"]).is_err());
    }
    #[test]
    fn process_stop_status_cli_needs_only_job_id_and_has_no_mutation_flags() {
        let base = ["eef", "requests", "stop-status", "aabb"];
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
        assert!(Args::try_parse_from(["eef", "requests", "stop-status"]).is_err());
    }
    #[test]
    fn remote_workload_policy_cli_preserves_node_and_limits_without_execution_flags() {
        use clap::Parser;
        let args = Args::try_parse_from([
            "eef",
            "node",
            "workload-policy",
            "--node",
            "fixture",
            "enable",
            "--max-session-ms",
            "60000",
            "--max-lease-ms",
            "10000",
        ])
        .unwrap();
        assert!(
            matches!(args.command, Some(Command::Node { command:NodeCommand::WorkloadPolicy {
            node, command:eefn::workload_policy::Action::Enable { max_session_ms:Some(60000), max_lease_ms:Some(10000) }
        } }) if node=="fixture")
        );
        for action in ["show", "disable"] {
            assert!(
                Args::try_parse_from([
                    "eef",
                    "node",
                    "workload-policy",
                    "--node",
                    "fixture",
                    action
                ])
                .is_ok()
            );
        }
        for flag in ["--execute", "--microphone", "--grant", "--restart"] {
            assert!(
                Args::try_parse_from([
                    "eef",
                    "node",
                    "workload-policy",
                    "--node",
                    "fixture",
                    "enable",
                    flag
                ])
                .is_err()
            );
        }
        assert!(Args::try_parse_from(["eef", "node", "workload-policy", "show"]).is_err());
    }

    #[test]
    fn remote_python_policy_cli_preserves_explicit_budgets_without_execution_flags() {
        let args = Args::try_parse_from([
            "eef",
            "node",
            "python",
            "--node",
            "node",
            "configure",
            "--memory-mib",
            "128",
        ])
        .unwrap();
        let Some(Command::Node {
            command:
                NodeCommand::Python {
                    command: eefn::python_policy::Action::Configure(settings),
                    ..
                },
        }) = args.command
        else {
            panic!("Wrong command")
        };
        assert_eq!(
            settings
                .merge(Default::default())
                .unwrap()
                .max_job_memory_mib,
            Some(128)
        );
        for extra in [
            vec!["--memory-mib", "63"],
            vec!["--restart"],
            vec!["--execute"],
            vec!["--allow-remote"],
            vec!["--retry"],
            vec!["--force"],
        ] {
            assert!(
                Args::try_parse_from(
                    ["eef", "node", "python", "--node", "node", "configure"]
                        .into_iter()
                        .chain(extra)
                )
                .is_err()
            );
        }
    }
    #[test]
    fn camera_setup_cli_selects_a_node_without_json_or_authority_flags() {
        let check = Args::try_parse_from([
            "eef",
            "node",
            "camera",
            "--node",
            "living-room",
            "check",
            "--timeout-seconds",
            "15",
            "--max-job-memory-mib",
            "256",
        ])
        .unwrap();
        let Some(Command::Node {
            command:
                NodeCommand::Camera {
                    node,
                    command: eefn::camera_setup::Action::Check(settings),
                },
        }) = check.command
        else {
            panic!("Wrong remote camera dependency adapter")
        };
        assert_eq!(node, "living-room");
        assert_eq!(settings.timeout_seconds, 15);
        assert_eq!(settings.max_job_memory_mib, 256);
        let args = Args::try_parse_from([
            "eef",
            "node",
            "camera",
            "--node",
            "living-room",
            "configure",
            "--resource",
            "cam",
            "--device",
            "1",
        ])
        .unwrap();
        let Some(Command::Node {
            command:
                NodeCommand::Camera {
                    node,
                    command: eefn::camera_setup::Action::Configure(settings),
                },
        }) = args.command
        else {
            panic!("Wrong camera setup adapter")
        };
        assert_eq!(node, "living-room");
        assert_eq!(settings.device, Some(1));
        assert_eq!(settings.resource.as_deref(), Some("cam"));
        settings.validate().unwrap();
        assert!(
            Args::try_parse_from(["eef", "node", "camera", "--node", "living-room", "show"])
                .is_ok()
        );
        for flag in [
            "--permission",
            "--grant",
            "--execute",
            "--restart",
            "--retry",
        ] {
            assert!(
                Args::try_parse_from([
                    "eef",
                    "node",
                    "camera",
                    "--node",
                    "living-room",
                    "configure",
                    flag
                ])
                .is_err()
            );
        }
    }
    #[test]
    fn relay_setup_cli_never_includes_workload_or_permission_authority() {
        let args = Args::try_parse_from([
            "eef",
            "node",
            "relay",
            "--node",
            "node",
            "configure",
            "--microphone",
            "--receive",
            "--address",
            "127.0.0.1",
        ])
        .unwrap();
        let Some(Command::Node {
            command:
                NodeCommand::Relay {
                    command: eefn::relay_setup::RelayAction::Configure(settings),
                    ..
                },
        }) = args.command
        else {
            panic!("wrong relay command")
        };
        assert!(settings.microphone && settings.receive);
        assert!(settings.port.is_none());
        settings.validate().unwrap();
        for flag in [
            "--execute",
            "--permissions",
            "--restart",
            "--force",
            "--retry",
        ] {
            assert!(
                Args::try_parse_from([
                    "eef",
                    "node",
                    "relay",
                    "--node",
                    "node",
                    "configure",
                    "--microphone",
                    flag
                ])
                .is_err()
            );
        }
    }
    #[test]
    fn remote_ollama_residency_cli_preserves_exact_policy_choices() {
        for extra in [
            vec!["--ollama-keep-alive-seconds", "-1"],
            vec!["--ollama-keep-alive-default"],
        ] {
            let digest = "a".repeat(64);
            let mut argv = vec![
                "eef",
                "node",
                "model-lifecycle-policy",
                "--node",
                "owner",
                "--runtime",
                "11111111-1111-4111-8111-111111111111",
                "set",
                "--expected-digest",
                &digest,
            ];
            argv.extend(extra);
            let args = Args::try_parse_from(argv).unwrap();
            let Some(Command::Node {
                command: NodeCommand::ModelLifecyclePolicy { node, command },
            }) = args.command
            else {
                panic!("wrong adapter")
            };
            eefn::model_lifecycle_policy::PolicyRequest {
                schema_version: 1,
                expected_node_id: node,
                expected_runtime_id: command.runtime,
                command: command.command,
            }
            .validate()
            .unwrap();
        }
        assert!(
            Args::try_parse_from([
                "eef",
                "node",
                "model-lifecycle-policy",
                "--node",
                "owner",
                "set",
                "--expected-digest",
                &"a".repeat(64),
                "--ollama-keep-alive-seconds",
                "0",
                "--ollama-keep-alive-default"
            ])
            .is_err()
        );
    }
    #[test]
    fn remote_lifecycle_policy_cli_requires_target_and_exact_saved_digest() {
        let args = Args::try_parse_from([
            "eef",
            "node",
            "model-lifecycle-policy",
            "--node",
            "owner",
            "--runtime",
            "11111111-1111-4111-8111-111111111111",
            "set",
            "--expected-digest",
            &"a".repeat(64),
            "--startup",
            "manual",
            "--idle-unload-seconds",
            "2",
        ])
        .unwrap();
        let Some(Command::Node {
            command: NodeCommand::ModelLifecyclePolicy { node, command },
        }) = args.command
        else {
            panic!("wrong adapter")
        };
        let request = eefn::model_lifecycle_policy::PolicyRequest {
            schema_version: 1,
            expected_node_id: node,
            expected_runtime_id: command.runtime,
            command: command.command,
        };
        assert!(request.validate().is_ok());
        assert!(Args::try_parse_from(["eef", "node", "model-lifecycle-policy", "show"]).is_err());
        assert!(
            Args::try_parse_from([
                "eef",
                "node",
                "model-lifecycle-policy",
                "--node",
                "owner",
                "set",
                "--force"
            ])
            .is_err()
        );
    }
    #[test]
    fn remote_model_lifecycle_cli_preserves_exact_target_runtime_generation_and_receipt() {
        let args = Args::try_parse_from([
            "eef",
            "node",
            "model-lifecycle",
            "--node",
            "target",
            "--runtime",
            "11111111-1111-4111-8111-111111111111",
            "unload",
            "--model",
            "owner-selected",
            "--generation",
            "2",
            "--operation-id",
            "22222222-2222-4222-8222-222222222222",
        ])
        .unwrap();
        let Some(Command::Node {
            command: NodeCommand::ModelLifecycle { node, command },
        }) = args.command
        else {
            panic!("wrong adapter")
        };
        let req = eefn::model_lifecycle::LifecycleRequest {
            schema_version: 1,
            expected_node_id: node,
            expected_runtime_id: command.runtime,
            command: command.command,
        };
        assert!(req.validate().is_ok());
        assert!(
            Args::try_parse_from([
                "eef",
                "node",
                "model-lifecycle",
                "--node",
                "target",
                "show",
                "--force"
            ])
            .is_err()
        );
    }
    #[test]
    fn refusal_resolution_cli_requires_proof_and_rejects_force_or_unknown_ack() {
        let args = [
            "eef",
            "automation-schedules",
            "resolve-refusal",
            "id",
            "--revision",
            "3",
            "--trigger-id",
            "trigger",
            "--refusal-sha256",
            "hash",
            "--operation-id",
            "receipt",
        ];
        assert!(Args::try_parse_from(args).is_ok());
        for index in (4..args.len()).step_by(2) {
            let mut missing = args.to_vec();
            missing.drain(index..index + 2);
            assert!(Args::try_parse_from(missing).is_err());
        }
        for flag in ["--force", "--retry", "--renew", "--acknowledge-unknown"] {
            let mut extra = args.to_vec();
            extra.push(flag);
            assert!(Args::try_parse_from(extra).is_err());
        }
    }
    #[test]
    fn automatic_schedule_cli_requires_exact_policy_receipt_and_stop_revision() {
        let args = [
            "eef",
            "automation-schedules",
            "enable",
            "--policy",
            "policy",
            "--policy-sha256",
            "hash",
            "--operation-id",
            "receipt",
        ];
        assert!(Args::try_parse_from(args).is_ok());
        for index in (3..args.len()).step_by(2) {
            let mut missing = args.to_vec();
            missing.drain(index..index + 2);
            assert!(Args::try_parse_from(missing).is_err());
        }
        for flag in ["--force", "--renew", "--retry", "--permissions"] {
            let mut extra = args.to_vec();
            extra.push(flag);
            assert!(Args::try_parse_from(extra).is_err());
        }
        assert!(
            Args::try_parse_from([
                "eef",
                "automation-schedules",
                "stop",
                "id",
                "--revision",
                "2",
                "--operation-id",
                "receipt"
            ])
            .is_ok()
        );
        assert!(
            Args::try_parse_from([
                "eef",
                "automation-schedules",
                "stop",
                "id",
                "--operation-id",
                "receipt"
            ])
            .is_err()
        );
    }
    #[test]
    fn archive_cli_needs_exact_terminal_revision_receipt_and_cannot_refund_or_execute() {
        let args = [
            "eef",
            "automation-occurrences",
            "archive",
            "--reservation",
            "receipt",
            "--reservation-sha256",
            "hash",
            "--job",
            "job",
            "--revision",
            "4",
            "--operation-id",
            "archive-receipt",
        ];
        assert!(Args::try_parse_from(args).is_ok());
        for index in (3..args.len()).step_by(2) {
            let mut missing = args.to_vec();
            missing.drain(index..index + 2);
            assert!(Args::try_parse_from(missing).is_err());
        }
        for flag in [
            "--execute",
            "--refund",
            "--replace",
            "--renew",
            "--retry",
            "--force",
        ] {
            let mut extra = args.to_vec();
            extra.push(flag);
            assert!(Args::try_parse_from(extra).is_err());
        }
        assert!(
            Args::try_parse_from(["eef", "automation-occurrences", "archive-show", "receipt"])
                .is_ok()
        );
    }
    #[test]
    fn reusable_approval_cli_requires_all_bounds_and_cannot_start_work() {
        let args = [
            "eef",
            "automation-policies",
            "approve",
            "--definition",
            "id",
            "--revision",
            "1",
            "--definition-sha256",
            "hash",
            "--generation",
            "0",
            "--operation-id",
            "receipt",
            "--valid-for-ms",
            "10000",
            "--max-runs",
            "3",
            "--max-execution-ms-per-task",
            "1000",
            "--max-result-bytes-per-task",
            "1024",
            "--max-reserved-execution-ms",
            "3000",
            "--max-reserved-result-bytes",
            "3072",
        ];
        assert!(Args::try_parse_from(args).is_ok());
        for index in (3..args.len()).step_by(2) {
            let mut missing = args.to_vec();
            missing.drain(index..index + 2);
            assert!(Args::try_parse_from(missing).is_err());
        }
        for flag in ["--execute", "--run", "--enable", "--retry", "--permissions"] {
            let mut extra = args.to_vec();
            extra.push(flag);
            assert!(Args::try_parse_from(extra).is_err());
        }
        assert!(
            Args::try_parse_from([
                "eef",
                "automation-policies",
                "revoke",
                "id",
                "--revision",
                "1",
                "--operation-id",
                "receipt"
            ])
            .is_ok()
        );
    }
    #[test]
    fn automation_authoring_requires_explicit_source_and_bounded_declarations() {
        let args = [
            "eef",
            "automations",
            "define",
            "--operation-id",
            "receipt",
            "--from-job",
            "source",
            "--revision",
            "2",
            "--plan-sha256",
            "digest",
            "--name",
            "Observation",
            "--every-ms",
            "1000",
            "--max-runs",
            "3",
            "--valid-for-ms",
            "10000",
        ];
        assert!(Args::try_parse_from(args).is_ok());
        for index in (3..args.len()).step_by(2) {
            let mut missing = args.to_vec();
            missing.drain(index..index + 2);
            assert!(Args::try_parse_from(missing).is_err(), "{}", args[index]);
        }
        for flag in [
            "--execute",
            "--enable",
            "--approve",
            "--retry",
            "--node",
            "--auto-approve",
        ] {
            let mut extra = args.to_vec();
            extra.push(flag);
            assert!(Args::try_parse_from(extra).is_err(), "{flag}");
        }
    }
    #[test]
    fn automation_inventory_and_removal_cannot_start_or_authorize_work() {
        assert!(Args::try_parse_from(["eef", "automations", "list", "--limit", "1"]).is_ok());
        assert!(Args::try_parse_from(["eef", "automations", "show", "receipt"]).is_ok());
        assert!(
            Args::try_parse_from([
                "eef",
                "automations",
                "remove",
                "receipt",
                "--revision",
                "1",
                "--operation-id",
                "removal"
            ])
            .is_ok()
        );
        assert!(
            Args::try_parse_from(["eef", "automations", "remove", "receipt", "--revision", "1"])
                .is_err()
        );
        for action in ["run", "enable", "approve", "resume", "renew"] {
            assert!(
                Args::try_parse_from(["eef", "automations", action, "receipt"]).is_err(),
                "{action}"
            );
        }
    }
    #[test]
    fn node_maintenance_cli_cannot_run_or_approve_remote_repairs() {
        assert!(
            Args::try_parse_from(["eef", "node", "repair-setup", "--node", "node", "show"]).is_ok()
        );
        assert!(
            Args::try_parse_from([
                "eef",
                "node",
                "repair-setup",
                "--node",
                "node",
                "configure",
                "--mode",
                "prompt"
            ])
            .is_ok()
        );
        assert!(Args::try_parse_from(["eef", "node", "repair-setup", "show"]).is_err());
        for operation in ["run", "approve", "restart", "retry"] {
            assert!(
                Args::try_parse_from(["eef", "node", "repair-setup", "--node", "node", operation])
                    .is_err()
            );
        }
        assert!(
            Args::try_parse_from([
                "eef",
                "node",
                "repair-setup",
                "--node",
                "node",
                "configure",
                "--mode",
                "auto",
                "--allow-prerelease"
            ])
            .is_err()
        );
    }
    #[test]
    fn update_names_a_node_and_a_version_or_neither() {
        let parse = |rest: &[&str]| {
            let all = ["eef", "update"].iter().chain(rest);
            Args::try_parse_from(all).map(|args| args.command)
        };
        assert!(matches!(
            parse(&["--node", "Desk", "--version", "0.5.0"]),
            Ok(Some(Command::Update { command: None, node: Some(node), version: Some(version), no_restart: false }))
                if node == "Desk" && version == "0.5.0"
        ));
        assert!(matches!(
            parse(&[]),
            Ok(Some(Command::Update {
                command: None,
                node: None,
                version: None,
                no_restart: false
            }))
        ));
        assert!(parse(&["status"]).is_ok());
        assert!(parse(&["--node", "Desk", "status"]).is_err());
    }
    #[test]
    fn recovery_requires_saved_revision_grant_and_operation_without_retry_or_evidence_flags() {
        let args = [
            "eef",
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
    fn planning_requires_an_explicit_revision_and_input_file() {
        assert!(Args::try_parse_from(["eef", "requests", "inspect", "draft-id"]).is_ok());
        assert!(Args::try_parse_from(["eef", "requests", "compile", "draft-id"]).is_err());
        assert!(
            Args::try_parse_from(["eef", "requests", "compile", "draft-id", "--revision", "1"])
                .is_err()
        );
        assert!(
            Args::try_parse_from([
                "eef",
                "requests",
                "compile",
                "draft-id",
                "--revision",
                "1",
                "--file",
                "input.json"
            ])
            .is_ok()
        );
        assert!(
            Args::try_parse_from([
                "eef",
                "requests",
                "compile",
                "draft-id",
                "--revision",
                "1",
                "--file",
                "input.json",
                "--approve"
            ])
            .is_err()
        );
    }
    #[test]
    fn scheduling_commands_require_explicit_node_limits_and_preserve_zero() {
        assert!(Args::try_parse_from(["eef", "scheduling", "show"]).is_ok());
        assert!(Args::try_parse_from(["eef", "scheduling", "node", "--node", "a"]).is_err());
        assert!(Args::try_parse_from(["eef", "scheduling", "remove-node"]).is_err());
        let args =
            Args::try_parse_from(["eef", "scheduling", "limits", "--max-in-flight", "0"]).unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Scheduling {
                command: eef::scheduling::SchedulingCommand::Limits {
                    max_in_flight: Some(0),
                    ..
                }
            })
        ));
    }
    #[test]
    fn occurrence_reservation_requires_exact_receipt_scope_and_cannot_enable_execution() {
        let args = [
            "eef",
            "automation-occurrences",
            "reserve",
            "--policy",
            "policy",
            "--policy-sha256",
            "hash",
            "--job",
            "job",
            "--revision",
            "2",
            "--plan-sha256",
            "digest",
            "--operation-id",
            "receipt",
        ];
        assert!(Args::try_parse_from(args).is_ok());
        for index in [3, 5, 7, 9, 11, 13] {
            let mut missing = args.to_vec();
            missing.drain(index..index + 2);
            assert!(Args::try_parse_from(missing).is_err());
        }
        for flag in [
            "--execute",
            "--retry",
            "--refund",
            "--renew",
            "--enable",
            "--permissions",
        ] {
            let mut bad = args.to_vec();
            bad.push(flag);
            assert!(Args::try_parse_from(bad).is_err());
        }
        assert!(Args::try_parse_from(["eef", "automation-occurrences", "list"]).is_ok());
        assert!(Args::try_parse_from(["eef", "automation-occurrences", "show", "receipt"]).is_ok());
    }
    #[test]
    fn approval_requires_digest_revision_and_all_bounds_and_has_no_execute_flag() {
        let args = [
            "eef",
            "requests",
            "approve",
            "draft-id",
            "--revision",
            "2",
            "--digest",
            "hash",
            "--valid-for-ms",
            "60000",
            "--max-execution-ms",
            "5000",
            "--max-result-bytes",
            "65536",
        ];
        assert!(Args::try_parse_from(args).is_ok());
        for i in [4, 6, 8, 10, 12] {
            let mut missing = args.to_vec();
            missing.drain(i..i + 2);
            assert!(Args::try_parse_from(missing).is_err());
        }
        for flag in ["--execute", "--renew", "--retry", "--auto-approve"] {
            let mut bad = args.to_vec();
            bad.push(flag);
            assert!(Args::try_parse_from(bad).is_err());
        }
        let mut explicit = args.to_vec();
        explicit.extend(["--operation-id", "receipt"]);
        assert!(Args::try_parse_from(explicit).is_ok());
    }
    #[test]
    fn legacy_policy_requires_an_explicit_value_and_rotation_is_opt_in() {
        assert!(Args::try_parse_from(["eef", "credentials", "legacy"]).is_err());
        assert!(Args::try_parse_from(["eef", "credentials", "legacy", "--allow", "false"]).is_ok());
        let args = Args::try_parse_from([
            "eef",
            "credentials",
            "provision",
            "--node",
            "a",
            "--address",
            "127.0.0.1:51335",
        ])
        .unwrap();
        assert!(matches!(
            args.command,
            Some(Command::Credentials {
                command: eef::credentials::CredentialCommand::Provision { rotate: false, .. }
            })
        ));
    }
    #[test]
    fn credential_export_requires_exact_node_and_endpoint_without_rotation_flags() {
        let args = [
            "eef",
            "credentials",
            "export",
            "--node",
            "stable",
            "--address",
            "127.0.0.1:51335",
        ];
        assert!(Args::try_parse_from(args).is_ok());
        for flag in [
            "--rotate",
            "--allow",
            "--permissions",
            "--execute",
            "--restart",
        ] {
            let mut invalid = args.to_vec();
            invalid.push(flag);
            assert!(Args::try_parse_from(invalid).is_err());
        }
        for index in [3, 5] {
            let mut missing = args.to_vec();
            missing.drain(index..index + 2);
            assert!(Args::try_parse_from(missing).is_err());
        }
    }
}

async fn interpreter_policy_cli(
    client: &reqwest::Client,
    base: &str,
    action: &eef::interpreter_policy::Action,
) -> Result<serde_json::Value> {
    use eef::interpreter_policy::Action;
    use eefn::interpreter_policy::{Command as PolicyCommand, Request};
    use serde_json::json;
    if let Action::Usage(options) = action {
        options.validate()?;
        return Ok(owner_automation_exchange(
            client,
            base,
            json!(options),
            false,
            "interpreter-usage",
            "owner_interpreter_usage",
            |value, runtime| eef::interpreter_usage::confirmed(value, options, runtime),
        )
        .await);
    }
    if let Action::Resolve(options) = action {
        options.validate()?;
        let mut report = owner_automation_exchange(
            client,
            base,
            json!(options),
            false,
            "interpreter-route",
            "owner_interpreter_route_preview",
            |value, runtime| eef::interpreter_routing::confirmed(value, options, runtime),
        )
        .await;
        report["note"] = json!(
            "Read-only advertised interpreter selection; no allowance, grant, model call or automatic retry."
        );
        return Ok(report);
    }
    let initial = match action {
        Action::Resolve(_) | Action::Usage(_) => unreachable!(),
        Action::Show { id } => PolicyCommand::Show { id: id.clone() },
        Action::List {
            limit,
            after_generation,
        } => PolicyCommand::List {
            limit: *limit,
            after_generation: *after_generation,
        },
        Action::Approve(_) => PolicyCommand::Show { id: None },
        Action::Revoke { id, .. } => PolicyCommand::Show {
            id: Some(id.clone()),
        },
    };
    initial.validate()?;
    let mut inspected = owner_automation_exchange(
        client,
        base,
        json!(initial),
        false,
        "interpreter-policies",
        "owner_interpreter_policy_command",
        |value, runtime| eefn::interpreter_policy::confirmed(value, &initial, runtime),
    )
    .await;
    inspected["note"] = json!(
        "Interpreter policy inspection only; no model call, reservation or execution. Inspect retained receipts before another approval."
    );
    if matches!(action, Action::Show { .. } | Action::List { .. }) || inspected["success"] != true {
        return Ok(inspected);
    }
    let runtime = inspected["result"]["runtime_id"]
        .as_str()
        .context("Missing inspected policy runtime")?;
    let command = match action {
        Action::Approve(options) => options.command(
            inspected["result"]["current_generation"]
                .as_u64()
                .context("Missing policy generation")?,
        )?,
        Action::Revoke { id, operation_id } => PolicyCommand::Revoke {
            id: id.clone(),
            revision: inspected["result"]["authorization"]["revision"]
                .as_u64()
                .context("Missing policy revision")?,
            operation_id: operation_id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        },
        _ => unreachable!(),
    };
    command.validate()?;
    let request = Request {
        schema_version: 1,
        expected_runtime_id: runtime.into(),
        command: command.clone(),
    };
    let exchange: std::result::Result<serde_json::Value, &str> = async {
        let response = client
            .post(format!("{base}/api/commands/interpreter-policies"))
            .json(&request)
            .send()
            .await
            .map_err(|_| "interpreter_policy_reply_unconfirmed")?;
        if !response.status().is_success() {
            return Err("interpreter_policy_rejected");
        }
        let value = eefn::model_manager::bounded_json(response)
            .await
            .map_err(|_| "interpreter_policy_reply_unconfirmed")?;
        if !eefn::interpreter_policy::confirmed(&value, &command, runtime) {
            return Err("interpreter_policy_reply_unconfirmed");
        }
        Ok(value)
    }
    .await;
    let (result, error_code) = match exchange {
        Ok(value) => (Some(value), None),
        Err(code) => (None, Some(code)),
    };
    let success = result.is_some();
    Ok(
        json!({"schema_version":1,"report_type":"owner_interpreter_policy_command","actor":"coordinator_owner",
        "command":command,"runtime_id":runtime,"success":success,"coordinator_acknowledged":success,
        "outcome_unknown":!success,"error_code":error_code,"result":result,"grants_issued":false,
        "model_inference_requested":false,"automatically_retried":false,"automatic_delegation_available":false}),
    )
}

async fn owner_automation_exchange(
    client: &reqwest::Client,
    base: &str,
    command: serde_json::Value,
    mutation: bool,
    path: &str,
    report_type: &str,
    validate: impl Fn(&serde_json::Value, &str) -> bool,
) -> serde_json::Value {
    use serde_json::json;
    let mut sending_attempted = false;
    let mut runtime_id: Option<String> = None;
    let exchange: std::result::Result<serde_json::Value, &str> = async {
        let response = client
            .get(format!("{base}/api/diagnostics"))
            .send()
            .await
            .map_err(|_| "coordinator_unavailable")?;
        if !response.status().is_success() {
            return Err("coordinator_unavailable");
        }
        let diagnostics = eefn::model_manager::bounded_json(response)
            .await
            .map_err(|_| "coordinator_unconfirmed")?;
        let runtime = diagnostics["runtime_id"]
            .as_str()
            .ok_or("coordinator_unconfirmed")?;
        if diagnostics["schema_version"] != 1
            || diagnostics["success"] != true
            || diagnostics["report_type"] != "coordinator_diagnostics"
            || eefn::job_commands::validate_operation_id(runtime).is_err()
        {
            return Err("coordinator_unconfirmed");
        }
        runtime_id = Some(runtime.to_owned());
        sending_attempted = true;
        let response = client
            .post(format!("{base}/api/commands/{path}"))
            .json(&json!({"schema_version":1,"expected_runtime_id":runtime,"command":command}))
            .send()
            .await
            .map_err(|_| "automation_reply_unconfirmed")?;
        if !response.status().is_success() {
            let body = eefn::model_manager::bounded_json(response)
                .await
                .unwrap_or_default();
            return Err(rejection_code(mutation, &body));
        }
        let report = eefn::model_manager::bounded_json(response)
            .await
            .map_err(|_| "automation_reply_unconfirmed")?;
        if !validate(&report, runtime) {
            return Err("automation_reply_unconfirmed");
        }
        Ok(report)
    }
    .await;
    let (result, error_code) = match exchange {
        Ok(report) => (Some(report), None),
        Err(code) => (None, Some(code)),
    };
    let success = result.is_some();
    json!({"schema_version":1,"report_type":report_type,"actor":"coordinator_owner","command":command,"runtime_id":runtime_id,
        "success":success,"coordinator_acknowledged":success,"sending_attempted":sending_attempted,
        "outcome_unknown":!success && sending_attempted && mutation,"error_code":error_code,"result":result,
        "timers_started":false,"execution_authorized":false,"dispatched":false,"automatically_retried":false,
        "note":"Private automation checkpoints only, never timers or execution. Inspect the exact receipt after uncertainty. No new receipt, fallback or automatic retry."})
}

/// A refused read-only command whose journal read was never observed changed
/// nothing and can be run again. A mutation stays a plain rejection.
fn rejection_code(mutation: bool, body: &serde_json::Value) -> &'static str {
    if !mutation && body["error_code"] == "journal_busy" {
        "coordinator_busy"
    } else {
        "automation_rejected"
    }
}

async fn remote_camera_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
    action: &eefn::camera_setup::Action,
) -> Result<serde_json::Value> {
    use eef::node_camera::Request;
    use eefn::camera_setup::{Action, Command};
    use serde_json::json;
    eefn::network::validate_remote_node_id(node)?;
    if let Action::Check(settings) = action {
        settings.validate()?;
    }
    if let Action::Configure(settings) = action {
        settings.validate()?;
    }
    let mutation = matches!(action, Action::Configure(_));
    let mut sending = false;
    let exchange = async {
        let url = format!("{base}/api/commands/node/camera");
        let mut request = Request {
            schema_version: 1,
            node_id: node.into(),
            expected_runtime_id: None,
            command: Command::Show,
        };
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Camera inspection unavailable");
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_camera::confirmed(&inspected, &request) {
            bail!("Unconfirmed camera inspection");
        }
        if let Action::Check(settings) = action {
            let check = eefn::camera_check::Request {
                schema_version: 1,
                expected_node_id: node.into(),
                expected_runtime_id: inspected["result"]["runtime_id"]
                    .as_str()
                    .context("Missing node runtime")?
                    .into(),
                request_id: uuid::Uuid::new_v4().to_string(),
                settings: settings.clone(),
            };
            check.validate()?;
            let response = client
                .post(format!("{base}/api/commands/node/camera/check"))
                .timeout(std::time::Duration::from_secs(settings.timeout_seconds + 6))
                .json(&check)
                .send()
                .await?;
            if !response.status().is_success() {
                bail!("Remote camera dependency check was refused or unavailable");
            }
            let result = eefn::model_manager::bounded_json(response).await?;
            if !eefn::camera_check::confirmed(&result, &check) {
                bail!("Unconfirmed remote camera dependency check");
            }
            return Ok(result);
        }
        let Action::Configure(settings) = action else {
            return Ok::<_, anyhow::Error>(inspected);
        };
        request.expected_runtime_id = Some(
            inspected["result"]["runtime_id"]
                .as_str()
                .context("Missing node runtime")?
                .into(),
        );
        request.command = Command::Configure {
            settings: settings.clone(),
            expected_digest: inspected["result"]["saved_digest"]
                .as_str()
                .context("Missing camera configuration digest")?
                .into(),
        };
        request.validate()?;
        sending = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Camera save unconfirmed");
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_camera::confirmed(&saved, &request) {
            bail!("Unconfirmed camera save");
        }
        Ok(saved)
    }
    .await;
    if matches!(action, Action::Check(_)) {
        return exchange.context("Remote camera dependency check unconfirmed; no retry was sent");
    }
    Ok(exchange.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"remote_camera_setup","node_id":node,"success":false,
        "mutation_requested":mutation,"sending_attempted":sending,"outcome_unknown":sending,"result":null,
        "execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "error_code":"camera_setup_unconfirmed","note":"Inspect this exact node with camera show before deciding what to do; no automatic retry, permission change, restart or workload was sent."})))
}

async fn remote_relay_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
    action: &eefn::relay_setup::RelayAction,
) -> Result<serde_json::Value> {
    use eef::node_relay::Request;
    use eefn::relay_setup::{RelayAction, RelayCommand};
    use serde_json::json;
    eefn::network::validate_remote_node_id(node)?;
    if let RelayAction::Configure(settings) = action {
        settings.validate()?;
    }
    let mutation_requested = matches!(action, RelayAction::Configure(_));
    let mut sending_mutation = false;
    let exchange = async {
        let url = format!("{base}/api/commands/node/relay");
        let mut request = Request {
            schema_version: 1,
            node_id: node.into(),
            expected_runtime_id: None,
            command: RelayCommand::Show,
        };
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Relay inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_relay::confirmed(&inspected, &request) {
            bail!("Unconfirmed relay inspection")
        }
        let RelayAction::Configure(settings) = action else {
            return Ok::<_, anyhow::Error>(inspected);
        };
        request.expected_runtime_id = Some(
            inspected["result"]["runtime_id"]
                .as_str()
                .context("Missing node runtime")?
                .into(),
        );
        request.command = RelayCommand::Configure {
            settings: settings.clone(),
            expected_digest: inspected["result"]["saved_digest"]
                .as_str()
                .context("Missing relay configuration digest")?
                .into(),
        };
        request.validate()?;
        sending_mutation = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Relay save unconfirmed")
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_relay::confirmed(&saved, &request) {
            bail!("Unconfirmed relay save")
        }
        Ok(saved)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"remote_relay_setup","node_id":node,
        "success":false,"mutation_requested":mutation_requested,"sending_attempted":sending_mutation,"outcome_unknown":sending_mutation,"result":null,
        "execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "error_code":"relay_setup_unconfirmed","note":"Inspect this exact node with relay show. No automatic retry, permissions, restart or workload was sent."})))
}

async fn remote_setup_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
) -> Result<serde_json::Value> {
    use serde_json::json;
    let request = eef::node_setup::Request {
        schema_version: 1,
        node_id: node.into(),
        expected_runtime_id: None,
        request_id: uuid::Uuid::new_v4().to_string(),
    };
    request.validate()?;
    let result = async {
        let response = client
            .post(format!("{base}/api/commands/node/setup"))
            .json(&request)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Node setup inspection unavailable");
        }
        let value = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_setup::confirmed(&value, &request) {
            bail!("Node setup reply unconfirmed");
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(result.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"remote_node_setup","node_id":node,"request_id":request.request_id,"success":false,"result":null,
        "changed":false,"model_inference_requested":false,"execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "error_code":"node_setup_unconfirmed","note":"Node setup observations are unavailable or unconfirmed. No client retry, legacy fallback, model setup, restart or workload was requested."})))
}

async fn setup_model_check_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
    action: &eef::setup_model_check::Action,
) -> Result<serde_json::Value> {
    use eef::setup_model_check::{Action, Command, Request};
    use serde_json::json;
    let operation = match action {
        Action::Arm { operation_id, .. } => operation_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        Action::Inspect { operation_id } | Action::CancelWait { operation_id } => {
            operation_id.clone()
        }
    };
    eefn::model_verification::receipt_id(node, &operation, "source", None)?;
    let command = match action {
        Action::Arm {
            backend,
            model_id,
            allow_inference,
            wait_seconds,
            ..
        } => {
            if !allow_inference {
                bail!("Explicit --allow-inference consent required")
            }
            let model = eefn::setup_check::ModelRef {
                backend: serde_json::from_value(json!(backend))?,
                model_id: model_id.clone(),
            };
            let max_wait_ms = wait_seconds
                .checked_mul(1000)
                .context("Setup check wait overflow")?;
            eef::setup_model_check::Definition {
                schema_version: 1,
                node_id: node.into(),
                operation_id: operation.clone(),
                model: model.clone(),
                max_wait_ms,
            }
            .validate()?;
            Command::Arm {
                model,
                max_wait_ms,
                approve_inference: true,
            }
        }
        Action::Inspect { .. } => Command::Inspect {},
        Action::CancelWait { .. } => Command::CancelWait {},
    };
    let mut sending = false;
    let exchange = async {
        let response = client
            .get(format!("{base}/api/diagnostics"))
            .timeout(std::time::Duration::from_secs(5))
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Coordinator unavailable")
        }
        let diagnostic = eefn::model_manager::bounded_json(response).await?;
        if diagnostic["schema_version"] != 1
            || diagnostic["success"] != true
            || diagnostic["report_type"] != "coordinator_diagnostics"
        {
            bail!("Coordinator observation unconfirmed")
        }
        let request = Request {
            schema_version: 1,
            expected_runtime_id: diagnostic["runtime_id"]
                .as_str()
                .context("Missing coordinator runtime")?
                .into(),
            node_id: node.into(),
            operation_id: operation.clone(),
            command: command.clone(),
        };
        request.validate()?;
        sending = !matches!(command, Command::Inspect {});
        let response = client
            .post(format!("{base}/api/commands/node/setup-model-check"))
            .timeout(std::time::Duration::from_secs(10))
            .json(&request)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Setup check command unconfirmed")
        }
        let value = eefn::model_manager::bounded_json(response).await?;
        if !eef::setup_model_check::confirmed(&value, &request) {
            bail!("Setup check reply unconfirmed")
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"setup_model_check_client_unconfirmed","success":false,"node_id":node,"operation_id":operation,"sending_attempted":sending,"outcome_unknown":sending,"automatically_retried":false,"note":"Inspect this exact operation before arming another. A lost consent reply may still have created one bounded check. No client retry, model selection, permission change or automatic renewal was requested."})))
}

async fn model_verification_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
    action: &eef::model_verification::Action,
) -> Result<serde_json::Value> {
    use eef::model_verification::{Action, Command, Request};
    use serde_json::json;
    let operation = match action {
        Action::Start { operation_id, .. } => operation_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        Action::Inspect { operation_id } => operation_id.clone(),
    };
    let source = eefn::model_verification::receipt_id(node, &operation, "source", None)?;
    if matches!(
        action,
        Action::Start {
            allow_inference: false,
            ..
        }
    ) {
        bail!("Explicit --allow-inference consent required")
    }
    let mut sending = false;
    let exchange = async {
        let response = client.get(format!("{base}/api/diagnostics")).send().await?;
        if !response.status().is_success() {
            bail!("Coordinator unavailable")
        }
        let diagnostic = eefn::model_manager::bounded_json(response).await?;
        if diagnostic["schema_version"] != 1
            || diagnostic["success"] != true
            || diagnostic["report_type"] != "coordinator_diagnostics"
        {
            bail!("Coordinator observation unconfirmed")
        }
        let command = match action {
            Action::Inspect { .. } => Command::Inspect,
            Action::Start { .. } => Command::StartSelected {
                approve_inference: true,
            },
        };
        let request = Request {
            schema_version: 1,
            expected_runtime_id: diagnostic["runtime_id"]
                .as_str()
                .context("Missing coordinator runtime")?
                .into(),
            node_id: node.into(),
            operation_id: operation.clone(),
            command,
        };
        request.validate()?;
        sending = matches!(action, Action::Start { .. });
        let response = client
            .post(format!("{base}/api/commands/node/model-verification"))
            .timeout(std::time::Duration::from_secs(45))
            .json(&request)
            .send()
            .await?;
        if !response.status().is_success() {
            bail!("Model check unconfirmed")
        }
        let value = eefn::model_manager::bounded_json(response).await?;
        if !eef::model_verification::confirmed(&value, &request) {
            bail!("Model-check reply unconfirmed")
        }
        Ok::<_, anyhow::Error>(value)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"model_verification_client_unconfirmed",
        "node_id":node,"operation_id":operation,"source_operation_id":source,"success":false,
        "sending_attempted":sending,"outcome_unknown":sending,"automatically_retried":false,
        "note":"Inspect this exact operation ID. No client retry or automatic approval renewal was requested; an unconfirmed start may have issued work."})))
}

async fn remote_package_policy_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
    action: &eefn::package_setup::policy::Action,
) -> Result<serde_json::Value> {
    use eef::node_package_policy::Request;
    use eefn::package_setup::policy::{Action, Command, Version};
    use serde_json::json;
    eefn::network::validate_remote_node_id(node)?;
    // Validate all owner-supplied options before contacting either service.
    action.command(Version {
        revision: 0,
        digest: "0".repeat(64),
    })?;
    let mutation = !matches!(action, Action::Show);
    let mut sending = false;
    let mut requested = serde_json::Value::Null;
    let exchange = async {
        let url = format!("{base}/api/commands/node/repair-setup-policy");
        let mut request = Request {
            schema_version: 1,
            node_id: node.into(),
            expected_runtime_id: None,
            request_id: uuid::Uuid::new_v4().to_string(),
            command: Command::Show,
        };
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Package policy inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_package_policy::confirmed(&inspected, &request) {
            bail!("Package policy inspection unconfirmed")
        }
        if !mutation {
            return Ok::<_, anyhow::Error>(inspected);
        }
        request.expected_runtime_id = Some(
            inspected["result"]["runtime_id"]
                .as_str()
                .context("Missing node runtime")?
                .into(),
        );
        request.request_id = uuid::Uuid::new_v4().to_string();
        request.command = action.command(serde_json::from_value(
            inspected["result"]["version"].clone(),
        )?)?;
        request.validate()?;
        requested = json!(request.command);
        sending = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Package policy save unconfirmed")
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_package_policy::confirmed(&saved, &request) {
            bail!("Package policy save unconfirmed")
        }
        Ok(saved)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"remote_repair_setup_policy",
        "node_id":node,"command":requested,"success":false,"mutation_requested":mutation,
        "sending_attempted":sending,"outcome_unknown":sending,"result":null,"restart_requested":false,
        "automatically_retried":false,"error_code":"package_policy_unconfirmed",
        "note":"Inspect the exact node's repair-setup policy before any new save. An acknowledged policy may be evaluated by its supervisor; lost replies are not rollback. No client retry, alternate node, repair approval or legacy fallback was sent."})))
}

async fn remote_model_bootstrap_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
    action: &eefn::model_bootstrap::Action,
) -> Result<serde_json::Value> {
    use eef::node_model_bootstrap::Request;
    use eefn::model_bootstrap::{Action, Command};
    use serde_json::json;
    eefn::network::validate_remote_node_id(node)?;
    action.validate()?;
    let mutation = !matches!(action, Action::Show);
    let mut sending_mutation = false;
    let mut requested = serde_json::Value::Null;
    let exchange = async {
        let url = format!("{base}/api/commands/node/model-bootstrap-policy");
        let mut request = Request {
            schema_version: 1,
            node_id: node.into(),
            expected_runtime_id: None,
            command: Command::Show,
        };
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Bootstrap preferences inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_model_bootstrap::confirmed(&inspected, &request) {
            bail!("Unconfirmed Bootstrap preferences inspection")
        }
        if matches!(action, Action::Show) {
            return Ok::<_, anyhow::Error>(inspected);
        }
        request.expected_runtime_id = Some(
            inspected["result"]["runtime_id"]
                .as_str()
                .context("Missing node runtime")?
                .into(),
        );
        let previous = serde_json::from_value(inspected["result"]["saved"].clone())?;
        request.command = match action {
            Action::Show => unreachable!(),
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
        if !eef::node_model_bootstrap::confirmed(&saved, &request) {
            bail!("Unconfirmed Bootstrap preferences save")
        }
        Ok(saved)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"remote_model_bootstrap","node_id":node,
        "success":false,"mutation_requested":mutation,"sending_attempted":sending_mutation,"outcome_unknown":sending_mutation,
        "command":requested,"result":null,"execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "error_code":"model_bootstrap_unconfirmed","note":"Inspect this exact node with model-bootstrap-policy show and its retained attempt. No client replay or fallback was sent; an explicitly enabled backend operation may already have started. Workload permissions are unchanged."})))
}

async fn remote_python_policy_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
    action: &eefn::python_policy::Action,
) -> Result<serde_json::Value> {
    use eef::node_python_policy::Request;
    use eefn::python_policy::{Action, Command};
    use serde_json::json;
    eefn::network::validate_remote_node_id(node)?;
    if let Action::Configure(settings) = action {
        settings.merge(Default::default())?;
    }
    let mutation = matches!(action, Action::Configure(_));
    let mut sending_mutation = false;
    let mut requested = serde_json::Value::Null;
    let exchange = async {
        let url = format!("{base}/api/commands/node/python");
        let mut request = Request {
            schema_version: 1,
            node_id: node.into(),
            expected_runtime_id: None,
            command: Command::Show,
        };
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Python policy inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_python_policy::confirmed(&inspected, &request) {
            bail!("Unconfirmed Python policy inspection")
        }
        let Action::Configure(settings) = action else {
            return Ok::<_, anyhow::Error>(inspected);
        };
        request.expected_runtime_id = Some(
            inspected["result"]["runtime_id"]
                .as_str()
                .context("Missing node runtime")?
                .into(),
        );
        request.command = Command::Configure {
            limits: settings.merge(serde_json::from_value(
                inspected["result"]["saved"].clone(),
            )?)?,
            expected_digest: inspected["result"]["saved_digest"]
                .as_str()
                .context("Missing Python policy digest")?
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
        if !eef::node_python_policy::confirmed(&saved, &request) {
            bail!("Unconfirmed Python policy save")
        }
        Ok(saved)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"remote_python_policy","node_id":node,
        "success":false,"mutation_requested":mutation,"sending_attempted":sending_mutation,"outcome_unknown":sending_mutation,
        "command":requested,"result":null,"execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "error_code":"python_policy_unconfirmed","note":"Inspect this exact node with python show; no automatic retry, permission change, restart or workload was sent."})))
}

/// `eef notify --node`: propose and approve a one-part notice graph.
/// One graph command against the coordinator, under its current runtime ID.
async fn graph_command(
    client: &reqwest::Client,
    base: &str,
    command: eef::job_graph::GraphsCommand,
) -> Result<serde_json::Value> {
    use serde_json::json;
    command.validate()?;
    let state = command_response(
        client
            .get(format!("{base}/api/commands/graphs"))
            .send()
            .await?,
    )
    .await?;
    let runtime_id = state["runtime_id"]
        .as_str()
        .context("coordinator returned no runtime ID")?
        .to_owned();
    let result = command_response(
        client
            .post(format!("{base}/api/commands/graphs"))
            .json(&json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command}))
            .send()
            .await?,
    )
    .await?;
    if result["report_type"] != "coordinator_job_graphs"
        || result["runtime_id"] != runtime_id.as_str()
    {
        bail!("job graph outcome unconfirmed; inspect eef graphs show. No retry was attempted")
    }
    Ok(result)
}

/// `eef models run`: the generic inference path any client can use. One
/// llm.infer part with a messages array (multi-turn input is just more
/// messages), proposed and approved like any graph, then its output read.
async fn model_run_cli(
    client: &reqwest::Client,
    base: &str,
    model: &str,
    prompt: &str,
    node: Option<&str>,
    max_tokens: u64,
    timeout: u64,
    thinking: Option<&str>,
) -> Result<serde_json::Value> {
    use eef::job_graph::{GraphSpec, GraphsCommand, PartSpec};
    use serde_json::json;
    let prompt = match prompt.strip_prefix('@') {
        Some(path) => std::fs::read_to_string(path)
            .with_context(|| format!("could not read the prompt from {path}"))?,
        None => prompt.to_owned(),
    };
    let models = command_response(
        client
            .get(format!("{base}/api/commands/models"))
            .query(&[("capability", "llm.infer"), ("limit", "32")])
            .send()
            .await?,
    )
    .await?;
    let (node_id, backend) = models["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|n| n["models"].as_array().into_iter().flatten())
        .map(|m| &m["instance"])
        .find(|i| i["model_id"] == model && node.is_none_or(|n| i["node_id"] == n))
        .and_then(|i| {
            Some((
                i["node_id"].as_str()?.to_owned(),
                i["backend"].as_str()?.to_owned(),
            ))
        })
        .with_context(|| format!("no connected eef node advertises {model} for llm.infer"))?;
    let graph = format!(
        "model-run-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    );
    let mut params = json!({"model_id":model,"model":model,"backend":backend,
        "messages":[{"role":"user","content":prompt}],"max_tokens":max_tokens,
        "timeout":timeout,"live_output":true});
    if let Some(thinking) = thinking {
        params["thinking"] = json!(thinking == "on");
    }
    let spec = GraphSpec {
        parts: vec![PartSpec {
            part_id: "infer".into(),
            node_id: node_id.clone(),
            capability: "llm.infer".into(),
            action: "run".into(),
            params,
            resource_id: None,
            model_id: Some(model.into()),
            backend: Some(backend.clone()),
            model_role: None,
            max_execution_ms: timeout * 1000,
            max_result_bytes: 64 * 1024,
            depends_on: vec![],
            repeat_safe: false,
            max_attempts: 1,
            continuous: None,
            yield_to_user: false,
            alternates: vec![],
            requires_cuda: None,
        }],
    };
    graph_command(
        client,
        base,
        GraphsCommand::Propose {
            graph: graph.clone(),
            spec,
            alternates_group: None,
        },
    )
    .await?;
    let approved = graph_command(
        client,
        base,
        GraphsCommand::Approve {
            graph: graph.clone(),
        },
    )
    .await;
    if let Err(error) = approved {
        // Nobody else knows this question: do not leave it waiting for a yes.
        // One that was approved after all is not withdrawn by this.
        let _ = graph_command(client, base, GraphsCommand::Withdraw { graph }).await;
        return Err(error);
    }
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_millis(timeout * 1000 + 15_000);
    // The answer is shown on stderr as it is written; the final report
    // carries the whole answer.
    let mut printed = 0usize;
    loop {
        let shown = graph_command(
            client,
            base,
            GraphsCommand::Show {
                graph: Some(graph.clone()),
            },
        )
        .await?;
        let status = shown["graphs"][0]["status"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if status == "running" {
            let output = graph_command(
                client,
                base,
                GraphsCommand::Output {
                    graph: graph.clone(),
                    part: "infer".into(),
                },
            )
            .await?;
            if let Some(text) = output["output"]["live_text"].as_str()
                && text.len() > printed
                && text.is_char_boundary(printed)
            {
                use std::io::Write;
                eprint!("{}", &text[printed..]);
                let _ = std::io::stderr().flush();
                printed = text.len();
            }
        }
        if !matches!(status.as_str(), "approved" | "running" | "proposed") {
            if printed > 0 {
                eprintln!();
            }
            let output = graph_command(
                client,
                base,
                GraphsCommand::Output {
                    graph: graph.clone(),
                    part: "infer".into(),
                },
            )
            .await?;
            let data = &output["output"]["data"];
            let text = ["content", "response", "text", "output"]
                .iter()
                .find_map(|key| data[key].as_str())
                .or_else(|| data["message"]["content"].as_str());
            return Ok(
                json!({"schema_version":1,"report_type":"model_run","graph":graph,
                "node_id":node_id,"model":model,"status":status,"text":text,
                "output":output["output"]}),
            );
        }
        if std::time::Instant::now() > deadline {
            bail!(
                "{graph} is still {status}; read it later with eef graphs output --graph {graph} --part infer"
            )
        }
        // Ctrl+C stops the run on its PC, like eef graphs stop.
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_millis(300)) => {}
            _ = tokio::signal::ctrl_c() => {
                graph_command(client, base, GraphsCommand::Stop { graph: graph.clone() }).await?;
                bail!("{graph} was asked to stop")
            }
        }
    }
}

async fn notify_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
    mut notice: eefn::notifications::RemoteNotice,
) -> Result<serde_json::Value> {
    use serde_json::json;
    if let Some(path) = notice.body.as_deref().and_then(|b| b.strip_prefix('@')) {
        notice.body = Some(
            std::fs::read_to_string(path)
                .with_context(|| format!("could not read the body from {path}"))?,
        );
    }
    let graph = format!(
        "notice-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    );
    let spec = eef::job_graph::notice_graph(node, notice)?;
    let mut result = json!(null);
    for command in [
        eef::job_graph::GraphsCommand::Propose {
            graph: graph.clone(),
            spec: spec.clone(),
            alternates_group: None,
        },
        eef::job_graph::GraphsCommand::Approve {
            graph: graph.clone(),
        },
    ] {
        command.validate()?;
        let response = client
            .get(format!("{base}/api/commands/graphs"))
            .send()
            .await?;
        let state = command_response(response).await?;
        let runtime_id = state["runtime_id"]
            .as_str()
            .context("coordinator returned no runtime ID")?
            .to_owned();
        let response = client
            .post(format!("{base}/api/commands/graphs"))
            .json(&json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command}))
            .send()
            .await?;
        result = command_response(response).await?;
        if result["report_type"] != "coordinator_job_graphs"
            || result["runtime_id"] != runtime_id.as_str()
        {
            bail!(
                "notice graph {graph} outcome unconfirmed; inspect eef graphs show --graph {graph}. No retry was attempted"
            )
        }
    }
    Ok(
        json!({"schema_version":1,"report_type":"coordinator_notice",
        "graph":graph,"node_id":node,"graphs":result}),
    )
}

async fn remote_workload_policy_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
    action: &eefn::workload_policy::Action,
) -> Result<serde_json::Value> {
    use eef::node_workload_policy::Request;
    use eefn::workload_policy::{Action, Command};
    use serde_json::json;
    eefn::network::validate_remote_node_id(node)?;
    let mutation = !matches!(action, Action::Show);
    let mut sending = false;
    let mut requested = serde_json::Value::Null;
    let exchange = async {
        let url = format!("{base}/api/commands/node/workload-policy");
        let mut request = Request {
            schema_version: 1,
            node_id: node.into(),
            expected_runtime_id: None,
            command: Command::Show {},
        };
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Workload policy inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_workload_policy::confirmed(&inspected, &request) {
            bail!("Unconfirmed workload policy inspection")
        }
        let mut policy: eefn::workload_leases::Policy =
            serde_json::from_value(inspected["result"]["policy"].clone())?;
        match action {
            Action::Show => return Ok::<_, anyhow::Error>(inspected),
            _ => action.apply(&mut policy)?,
        }
        policy.validate()?;
        request.expected_runtime_id = Some(
            inspected["result"]["runtime_id"]
                .as_str()
                .context("Missing node runtime")?
                .into(),
        );
        request.command = Command::Set {
            policy,
            expected_revision: inspected["result"]["revision"]
                .as_u64()
                .context("Missing workload policy revision")?,
            expected_epoch: inspected["result"]["runtime_epoch"]
                .as_u64()
                .context("Missing workload policy epoch")?,
        };
        request.validate()?;
        requested = json!(request.command);
        sending = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Workload policy save unconfirmed")
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_workload_policy::confirmed(&saved, &request) {
            bail!("Unconfirmed workload policy save")
        }
        Ok(saved)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"remote_workload_policy","node_id":node,
        "success":false,"mutation_requested":mutation,"sending_attempted":sending,"outcome_unknown":sending,
        "command":requested,"result":null,"execution_authorized":false,"capture_started":false,"restart_requested":false,
        "automatically_retried":false,"error_code":"workload_policy_unconfirmed",
        "note":"Inspect this exact node with workload-policy show before deciding what to do; no automatic retry, source, permission change or restart was requested."})))
}

async fn remote_permissions_cli(
    client: &reqwest::Client,
    base: &str,
    node: &str,
    action: &eefn::permission_commands::PermissionAction,
) -> Result<serde_json::Value> {
    use eef::node_control::{PermissionCommand, PermissionRequest};
    use eefn::permission_commands::PermissionAction;
    use serde_json::json;
    eefn::network::validate_remote_node_id(node)?;
    let mut sending_mutation = false;
    let mutation_requested = !matches!(action, PermissionAction::Show {});
    let exchange = async {
        let url = format!("{base}/api/commands/node/permissions");
        let mut request = PermissionRequest {
            schema_version: 1,
            node_id: node.into(),
            command: PermissionCommand::Show {},
        };
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Permission inspection unavailable")
        }
        let inspected = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_control::confirmed_permissions(&inspected, &request) {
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
            expected_runtime_id: inspected["result"]["runtime_id"]
                .as_str()
                .context("Missing node runtime")?
                .into(),
            expected_digest: inspected["result"]["saved_digest"]
                .as_str()
                .context("Missing permission digest")?
                .into(),
        };
        sending_mutation = true;
        let response = client.post(&url).json(&request).send().await?;
        if !response.status().is_success() {
            bail!("Permission save unconfirmed")
        }
        let saved = eefn::model_manager::bounded_json(response).await?;
        if !eef::node_control::confirmed_permissions(&saved, &request) {
            bail!("Unconfirmed permission save")
        }
        Ok::<_, anyhow::Error>(saved)
    }
    .await;
    Ok(exchange.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"remote_permission_command","success":false,"node_id":node,
        "mutation_requested":mutation_requested,"sending_attempted":sending_mutation,"outcome_unknown":sending_mutation,
        "error_code":"permission_reply_unconfirmed","result":null,"execution_authorized":false,"restart_requested":false,"automatically_retried":false,
        "note":"Inspect the exact node's permissions before deciding what to do. No generic save, retry, restart or workload was sent."})))
}

async fn run_command(args: &Args, command: &Command) -> Result<serde_json::Value> {
    use serde_json::json;
    if matches!(command, Command::Initialize) {
        return eef::initialization::command(&args.config);
    }
    if let Command::ReleaseKey { command } = command {
        return eefn::release_signing::execute(command);
    }
    if let Command::DevMode { command } = command {
        use eefn::dev_mode::Action;
        let config = args
            .config
            .canonicalize()
            .unwrap_or_else(|_| args.config.clone());
        if *command != Action::Show {
            eefn::dev_mode::set(
                &config,
                *command == Action::On,
                eefn::notifications::now_ms(),
            )?;
        }
        return Ok(eefn::dev_mode::report(&config));
    }
    if let Command::Update {
        command: Some(UpdateCommand::Back),
        ..
    } = command
    {
        let install = eefn::updater::installation_root(eefn::one_place::own_executable()?)?;
        let version = eefn::updater::rollback_for(&install, "eef")?;
        // Only what runs already needs to hear it; otherwise the next start
        // takes that version.
        let restarted = Box::pin(run_command(args, &Command::Restart)).await.is_ok();
        return Ok(
            json!({"schema_version":1,"success":true,"version":version,"restarted":restarted,
            "note":"Settings and jobs stay. To return to the newer version, run eef update back again."}),
        );
    }
    if let Command::Doctor { options } = command {
        return eefn::package_health::execute(
            &eefn::package_health::Context::current("eef")?,
            options,
        )
        .await;
    }
    if let Command::RepairSetup { command } = command {
        return eefn::package_setup::execute(
            &eefn::package_setup::Context::current("eef")?,
            command,
        )
        .await;
    }
    if let Command::Versions { command } = command {
        return eefn::old_versions::execute(*command, "eef");
    }
    if let Command::Repair { artifact } = command {
        return eefn::package_repair::execute_local(artifact, "eef").await;
    }
    let config = eef::config::Config::load(Some(&args.config))?;
    let host: std::net::IpAddr = config
        .string("web.host", "127.0.0.1")
        .parse()
        .context("command API requires a loopback IP")?;
    if !host.is_loopback() {
        bail!("command API must use a loopback address")
    }
    let port = u16::try_from(config.u64("web.port", 51334)).context("invalid local API port")?;
    let base = format!("http://{}", std::net::SocketAddr::new(host, port));
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(25))
        .build()?;
    let response = match command {
        Command::Initialize
        | Command::ReleaseKey { .. }
        | Command::DevMode { .. }
        | Command::Repair { .. }
        | Command::RepairSetup { .. }
        | Command::Doctor { .. }
        | Command::Versions { .. } => {
            unreachable!("local package repair returned above")
        }
        Command::AutomationSchedules { command } => {
            command.validate()?;
            let mut value = owner_automation_exchange(
                &client,
                &base,
                json!(command),
                command.receipt().is_some(),
                "automation-schedules",
                "owner_automation_schedule_command",
                |v, runtime| eef::automation_schedule::confirmed(v, command, runtime),
            )
            .await;
            // Enable may authorize later automatic work even if its reply was
            // lost. Do not carry the record-only adapter's no-timer claims.
            for field in ["timers_started", "execution_authorized", "dispatched"] {
                value.as_object_mut().unwrap().remove(field);
            }
            value["timer_active"] = value["result"]["timer_active"].clone();
            value["note"] = json!(
                "Private bounded automatic scheduling. Enable permits future fixed-scope work; uncertain replies require exact receipt inspection, never replacement or automatic retry. Stop is not physical-stop proof."
            );
            return Ok(value);
        }
        Command::AutomationOccurrences { command } => {
            command.validate()?;
            return Ok(owner_automation_exchange(
                &client,
                &base,
                json!(command),
                command.receipt().is_some(),
                "automation-occurrences",
                "owner_automation_occurrence_command",
                |v, runtime| eefn::automation_occurrence::confirmed(v, command, runtime),
            )
            .await);
        }
        Command::Automations { command } => {
            command.validate()?;
            return Ok(owner_automation_exchange(
                &client,
                &base,
                json!(command),
                command.receipt().is_some(),
                "automations",
                "owner_automation_command",
                |value, _| eefn::automation::confirmed(value, command, None),
            )
            .await);
        }
        Command::AutomationPolicies { command } => {
            command.validate()?;
            return Ok(owner_automation_exchange(
                &client,
                &base,
                json!(command),
                command.receipt().is_some(),
                "automation-policies",
                "owner_automation_policy_command",
                |value, runtime| eefn::automation_policy::confirmed(value, command, runtime),
            )
            .await);
        }
        Command::InterpreterPolicies { command } => {
            return interpreter_policy_cli(&client, &base, command).await;
        }
        Command::Requests { command } => {
            if let eef::request_planning::PlanningAction::ApproveSession {
                id,
                revision,
                digest,
                valid_for_ms,
                operation_id,
            } = command
            {
                let command = eef::workload_jobs::ApprovalCommand {
                    id: id.clone(),
                    expected_revision: *revision,
                    operation_id: operation_id
                        .clone()
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    plan_sha256: digest.clone(),
                    valid_for_ms: *valid_for_ms,
                };
                command.validate()?;
                let state =
                    command_response(client.get(format!("{base}/api/diagnostics")).send().await?)
                        .await?;
                let runtime = state["runtime_id"]
                    .as_str()
                    .context("Missing coordinator runtime ID")?;
                let exchange = async {
                    let value = command_response(client.post(format!("{base}/api/commands/requests/approve-session"))
                        .json(&json!({"schema_version":2,"expected_runtime_id":runtime,"command":command})).send().await?).await?;
                    if !eef::workload_approval::confirmed(&value, runtime, &command) { bail!("Unconfirmed session approval receipt") }
                    Ok::<_, anyhow::Error>(value)
                }.await;
                return Ok(exchange.unwrap_or_else(|_|json!({"schema_version":2,"report_type":"workload_approval","success":false,
                    "id":command.id,"operation_id":command.operation_id,"outcome_unknown":true,
                    "execution_authorized":false,"dispatched":false,"automatically_retried":false,
                    "error_code":"session_approval_unconfirmed",
                    "note":"Inspect requests inspect with this ID and retain the operation receipt before retrying. Approval may have been saved; no capture was requested."})));
            }
            if let eef::request_planning::PlanningAction::Abandon {
                id,
                revision,
                grant_id,
                acknowledge_effects_may_continue,
                operation_id,
            } = command
            {
                let command = eefn::request_abandon::AbandonCommand {
                    id: id.clone(),
                    expected_revision: *revision,
                    grant_id: grant_id.clone(),
                    acknowledge_effects_may_continue: *acknowledge_effects_may_continue,
                    operation_id: operation_id
                        .clone()
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                };
                command.validate()?;
                let state =
                    command_response(client.get(format!("{base}/api/diagnostics")).send().await?)
                        .await?;
                let runtime = state["runtime_id"].as_str().context("Missing runtime ID")?;
                let exchange = async {
                    let value = command_response(client.post(format!("{base}/api/commands/requests/abandon"))
                        .json(&json!({"schema_version":1,"expected_runtime_id":runtime,"command":command})).send().await?).await?;
                    if !eefn::request_abandon::confirmed(&value, &command, eefn::request_abandon::AbandonActor::CoordinatorOwner, None, Some(runtime)) { bail!("Unconfirmed abandonment receipt") }
                    Ok::<_,anyhow::Error>(value)
                }.await;
                return Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"request_abandonment","success":false,
                    "id":command.id,"operation_id":command.operation_id,"outcome_unknown":true,"execution_requested":false,
                    "automatically_retried":false,"remote_stop_confirmed":false,"remote_effects_unknown":true,
                    "error_code":"abandonment_unconfirmed","note":"Inspect the request and reuse only the exact receipt; no fallback, stop or retry was authorized."})));
            }
            if let eef::request_planning::PlanningAction::RecoverResult {
                id,
                revision,
                grant_id,
                operation_id,
            } = command
            {
                let command = eefn::request_recovery::RecoverCommand {
                    id: id.clone(),
                    expected_revision: *revision,
                    grant_id: grant_id.clone(),
                    operation_id: operation_id.clone(),
                };
                command.validate()?;
                let state =
                    command_response(client.get(format!("{base}/api/diagnostics")).send().await?)
                        .await?;
                let runtime = state["runtime_id"].as_str().context("Missing runtime ID")?;
                let exchange = async {
                    let value = command_response(client.post(format!("{base}/api/commands/requests/recover-result"))
                        .json(&json!({"schema_version":1,"expected_runtime_id":runtime,"command":command})).send().await?).await?;
                    if !eefn::request_recovery::confirmed(&value, &command, eefn::request_recovery::RecoveryActor::CoordinatorOwner, None, Some(runtime)) {
                        bail!("Unconfirmed recovery receipt")
                    }
                    Ok::<_,anyhow::Error>(value)
                }.await;
                return Ok(exchange.unwrap_or_else(|_| json!({"schema_version":1,"report_type":"request_recovery","success":false,
                    "command":command,"outcome_unknown":true,"execution_requested":false,"automatically_retried":false,
                    "remote_stop_confirmed":false,"error_code":"recovery_unconfirmed",
                    "note":"Inspect the request and reuse only this exact receipt. No replay, continuation, renewal or fallback."})));
            }
            if let eef::request_planning::PlanningAction::StopStatus { id } = command {
                let command = eefn::process_stop_status::Command { id: id.clone() };
                command.validate()?;
                let state =
                    command_response(client.get(format!("{base}/api/diagnostics")).send().await?)
                        .await?;
                let runtime = state["runtime_id"].as_str().context("Missing runtime ID")?;
                let result = command_response(
                    client
                        .post(format!("{base}/api/commands/jobs/stop-status"))
                        .json(&eefn::process_stop_status::Request {
                            schema_version: 1,
                            expected_runtime_id: runtime.into(),
                            command: command.clone(),
                        })
                        .send()
                        .await?,
                )
                .await?;
                if !eefn::process_stop_status::confirmed(&result, &command, None, Some(runtime)) {
                    bail!("Unconfirmed stop status; no fallback")
                }
                return Ok(result);
            }
            if let eef::request_planning::PlanningAction::Receipt { id, grant_id }
            | eef::request_planning::PlanningAction::Result { id, grant_id }
            | eef::request_planning::PlanningAction::StoredResult { id, grant_id }
            | eef::request_planning::PlanningAction::StopReceipt { id, grant_id } = command
            {
                let query = match command {
                    eef::request_planning::PlanningAction::StoredResult { .. } => {
                        eefn::request_receipt::QueryKind::StoredResult
                    }
                    eef::request_planning::PlanningAction::Result { .. } => {
                        eefn::request_receipt::QueryKind::Result
                    }
                    eef::request_planning::PlanningAction::StopReceipt { .. } => {
                        eefn::request_receipt::QueryKind::Stop
                    }
                    _ => eefn::request_receipt::QueryKind::Receipt,
                };
                let command = eefn::request_receipt::ReceiptCommand {
                    id: id.clone(),
                    grant_id: grant_id.clone(),
                };
                command.validate()?;
                let state =
                    command_response(client.get(format!("{base}/api/diagnostics")).send().await?)
                        .await?;
                let runtime = state["runtime_id"].as_str().context("Missing runtime ID")?;
                let path = query.path();
                let result = command_response(client.post(format!("{base}/api/commands/requests/{path}"))
                    .json(&json!({"schema_version":1,"expected_runtime_id":runtime,"command":command})).send().await?).await?;
                if !query.confirmed(&result, &command, None, Some(runtime)) {
                    bail!("Unconfirmed receipt inspection; no fallback or recovery")
                }
                return Ok(result);
            }
            if let eef::request_planning::PlanningAction::Execute {
                id,
                revision,
                approval_digest,
                operation_id,
            } = command
            {
                let command = eefn::request_execution::ExecuteCommand {
                    id: id.clone(),
                    expected_revision: *revision,
                    approval_sha256: approval_digest.clone(),
                    operation_id: operation_id
                        .clone()
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                };
                command.validate()?;
                let state =
                    command_response(client.get(format!("{base}/api/diagnostics")).send().await?)
                        .await?;
                let runtime = state["runtime_id"].as_str().context("Missing runtime ID")?;
                let exchange=async {
                    let result=command_response(client.post(format!("{base}/api/commands/requests/execute"))
                        .json(&json!({"schema_version":1,"expected_runtime_id":runtime,"command":command})).send().await?).await?;
                    if !eefn::request_execution::confirmed(&result,&command,None,Some(runtime)) {bail!("Unconfirmed execution receipt")}
                    Ok::<_,anyhow::Error>(result)
                }.await;
                return Ok(exchange.unwrap_or_else(|_|json!({"schema_version":1,"report_type":"request_execution","success":false,
                    "id":command.id,"operation_id":command.operation_id,"outcome_unknown":true,"automatically_retried":false,
                    "error_code":"execution_unconfirmed","note":"Inspect the request/job and receipts before retrying; no fallback, replay or automatic renewal."})));
            }
            let command = match command {
                eef::request_planning::PlanningAction::ApproveSession { .. } => unreachable!(),
                eef::request_planning::PlanningAction::RecoverResult { .. } => unreachable!(),
                eef::request_planning::PlanningAction::Abandon { .. } => unreachable!(),
                eef::request_planning::PlanningAction::Receipt { .. } => unreachable!(),
                eef::request_planning::PlanningAction::Result { .. } => unreachable!(),
                eef::request_planning::PlanningAction::StoredResult { .. } => unreachable!(),
                eef::request_planning::PlanningAction::StopReceipt { .. } => unreachable!(),
                eef::request_planning::PlanningAction::StopStatus { .. } => unreachable!(),
                eef::request_planning::PlanningAction::Execute { .. } => unreachable!(),
                eef::request_planning::PlanningAction::Inspect { id } => {
                    eef::request_planning::PlanningCommand::Inspect { id: id.clone() }
                }
                eef::request_planning::PlanningAction::Compile { id, revision, file } => {
                    eef::request_planning::PlanningCommand::Compile {
                        id: id.clone(),
                        expected_revision: *revision,
                        operation_id: uuid::Uuid::new_v4().to_string(),
                        input: eef::request_planning::read_input(file)?,
                    }
                }
                eef::request_planning::PlanningAction::Approve {
                    id,
                    revision,
                    digest,
                    valid_for_ms,
                    max_execution_ms,
                    max_result_bytes,
                    operation_id,
                } => eef::request_planning::PlanningCommand::Approve {
                    id: id.clone(),
                    expected_revision: *revision,
                    operation_id: operation_id
                        .clone()
                        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                    plan_sha256: digest.clone(),
                    valid_for_ms: *valid_for_ms,
                    limits: eefn::grants::GrantLimits {
                        max_execution_ms: *max_execution_ms,
                        max_result_bytes: *max_result_bytes,
                    },
                },
            };
            command.validate()?;
            let state =
                command_response(client.get(format!("{base}/api/diagnostics")).send().await?)
                    .await?;
            let runtime_id = state["runtime_id"]
                .as_str()
                .context("Missing coordinator runtime ID")?;
            let operation_id = match &command {
                eef::request_planning::PlanningCommand::Inspect { .. } => None,
                eef::request_planning::PlanningCommand::Compile { operation_id, .. }
                | eef::request_planning::PlanningCommand::Approve { operation_id, .. } => {
                    Some(operation_id.clone())
                }
            };
            let exchange=async {
                let value=command_response(client.post(format!("{base}/api/commands/requests/planning"))
                    .json(&json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command})).send().await?).await?;
                if !eef::request_planning::confirmed_report(&value,runtime_id,&command) {bail!("Unconfirmed planning report")}
                Ok::<_,anyhow::Error>(value)
            }.await;
            return Ok(match exchange {
                Ok(v) => v,
                Err(e) => {
                    json!({"schema_version":1,"report_type":"request_planning","success":false,
                "id":command.id(),"operation_id":operation_id,"execution_authorized":false,"dispatched":false,"automatically_retried":false,
                "outcome_unknown":operation_id.is_some(),"error_code":"planning_unconfirmed","error":e.to_string(),
                "note":"Use requests inspect with this ID before retrying; a plan/approval may have been retained. Keep the operation receipt. No fallback, replay or execution was requested."})
                }
            });
        }
        Command::Scheduling { command } => {
            let response = client
                .get(format!("{base}/api/commands/scheduling"))
                .send()
                .await?;
            if !response.status().is_success() {
                bail!(
                    "coordinator scheduling commands unavailable; no fallback or retry was attempted"
                )
            }
            let state = eefn::model_manager::bounded_json(response).await?;
            if !eef::scheduling::confirmed_report(
                &state,
                None,
                &eef::scheduling::SchedulingCommand::Show {},
            ) {
                bail!("coordinator returned an invalid scheduling report")
            }
            if matches!(command, eef::scheduling::SchedulingCommand::Show {}) {
                return Ok(state);
            }
            let runtime_id = state["runtime_id"]
                .as_str()
                .context("coordinator returned no runtime ID")?;
            let response = client
                .post(format!("{base}/api/commands/scheduling"))
                .json(
                    &json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command}),
                )
                .send()
                .await?;
            let result = command_response(response).await?;
            if !eef::scheduling::confirmed_report(&result, Some(runtime_id), command)
                || result["applied_policy"] != state["applied_policy"]
            {
                bail!(
                    "scheduling outcome unconfirmed; inspect scheduling show before retrying. No fallback or replay was attempted"
                )
            }
            return Ok(result);
        }
        Command::Log { before, limit } => {
            let mut request = client
                .get(format!("{base}/api/commands/log"))
                .query(&[("limit", limit.to_string())]);
            if let Some(before) = before {
                request = request.query(&[("before", before.to_string())]);
            }
            return command_response(request.send().await?).await;
        }
        Command::Events {
            after_seq,
            topics,
            limit,
            follow,
        } => {
            eef::event_log::parse_topics(topics.as_deref())?;
            if *follow {
                return follow_events(&base, *after_seq, topics.as_deref()).await;
            }
            let mut request = client
                .get(format!("{base}/api/events"))
                .query(&[("limit", limit.to_string())]);
            if let Some(after) = after_seq {
                request = request.query(&[("after_seq", after.to_string())]);
            }
            if let Some(topics) = topics {
                request = request.query(&[("topics", topics)]);
            }
            return command_response(request.send().await?).await;
        }
        Command::Nodes { command } => {
            command.validate()?;
            let rename = match command {
                eef::node_trust::NodesCommand::Rename { node, name } => Some((node, Some(name))),
                eef::node_trust::NodesCommand::ClearName { node } => Some((node, None)),
                _ => None,
            };
            if let eef::node_trust::NodesCommand::Rating { command } = command {
                use eef::node_ratings::{Change, RatingCommand};
                let change = match command {
                    None => {
                        let url = format!("{base}/api/commands/node-ratings");
                        return command_response(client.get(url).send().await?).await;
                    }
                    Some(RatingCommand::Set { node, tier }) => Change::Set {
                        node_id: node.clone(),
                        tier: *tier,
                    },
                    Some(RatingCommand::Clear { node }) => Change::Clear {
                        node_id: node.clone(),
                    },
                    Some(RatingCommand::Policy { file }) => {
                        Change::Policy(serde_json::from_slice(&std::fs::read(file)?)?)
                    }
                };
                let response = client
                    .post(format!("{base}/api/commands/node-ratings"))
                    .json(&change)
                    .send()
                    .await?;
                return command_response(response).await;
            }
            if let Some((node, name)) = rename {
                let response = client
                    .post(format!("{base}/api/commands/node-names"))
                    .json(&json!({"node_id":node,"name":name}))
                    .send()
                    .await?;
                return command_response(response).await;
            }
            let response = client
                .get(format!("{base}/api/commands/nodes"))
                .send()
                .await?;
            let state = command_response(response).await?;
            if state["report_type"] != "coordinator_node_trust" {
                bail!("coordinator returned an invalid node trust report")
            }
            if matches!(command, eef::node_trust::NodesCommand::Show {}) {
                return Ok(state);
            }
            let runtime_id = state["runtime_id"]
                .as_str()
                .context("coordinator returned no runtime ID")?;
            let response = client
                .post(format!("{base}/api/commands/nodes"))
                .json(
                    &json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command}),
                )
                .send()
                .await?;
            let result = command_response(response).await?;
            if result["report_type"] != "coordinator_node_trust"
                || result["runtime_id"] != runtime_id
            {
                bail!(
                    "node trust outcome unconfirmed; inspect eef nodes show before retrying. No retry was attempted"
                )
            }
            return Ok(result);
        }
        Command::Ui { command } => {
            let active = match command {
                UiCommand::List {} => {
                    let response = client.get(format!("{base}/api/commands/ui")).send().await?;
                    return command_response(response).await;
                }
                UiCommand::Use {
                    id: Some(id),
                    none: false,
                } => Some(id.clone()),
                UiCommand::Use {
                    id: None,
                    none: true,
                } => None,
                UiCommand::Use { .. } => bail!("name one dashboard module, or pass --none"),
                UiCommand::Token { id } => {
                    let response = client
                        .post(format!("{base}/api/commands/ui/module-token"))
                        .json(&json!({ "module_id": id }))
                        .send()
                        .await?;
                    return command_response(response).await;
                }
                UiCommand::Remove { id } => {
                    let response = client
                        .post(format!("{base}/api/commands/ui"))
                        .json(&json!({"schema_version":1,"remove":id}))
                        .send()
                        .await?;
                    let result = command_response(response).await?;
                    let listed = result["dashboards"]
                        .as_array()
                        .is_some_and(|all| all.iter().any(|d| d["id"] == json!(id)));
                    if result["report_type"] != "ui_dashboards" || listed {
                        bail!("dashboard removal unconfirmed; inspect eef ui list")
                    }
                    return Ok(result);
                }
            };
            let response = client
                .post(format!("{base}/api/commands/ui"))
                .json(&json!({"schema_version":1,"active":active}))
                .send()
                .await?;
            let result = command_response(response).await?;
            if result["report_type"] != "ui_dashboards" || result["active"] != json!(active) {
                bail!("dashboard choice unconfirmed; inspect eef ui list")
            }
            return Ok(result);
        }
        Command::Notify {
            node,
            group,
            title,
            body,
            needs_response,
            remind_every,
            max_reminders,
            no_sound,
        } => {
            let notice = eefn::notifications::RemoteNotice {
                title: title.clone(),
                body: body.clone(),
                needs_response: *needs_response,
                remind_every_s: *remind_every,
                max_reminders: *max_reminders,
                sound: no_sound.then_some(eefn::notifications::Sound::None),
            };
            let nodes: Vec<String> = match (node, group) {
                (Some(node), _) => vec![node.clone()],
                (None, Some(group)) => {
                    let groups = command_response(
                        client
                            .get(format!("{base}/api/commands/node-groups"))
                            .send()
                            .await?,
                    )
                    .await?;
                    group_members(&groups, group)?
                }
                (None, None) => bail!("give --node or --group"),
            };
            if nodes.len() == 1 && group.is_none() {
                // Boxed: the debug build's main future would overflow the stack.
                return Box::pin(notify_cli(&client, &base, &nodes[0], notice)).await;
            }
            let mut sent = Vec::new();
            for node in &nodes {
                let result = Box::pin(notify_cli(&client, &base, node, notice.clone())).await;
                sent.push(match result {
                    Ok(value) => json!({"node_id":node,"result":value}),
                    Err(error) => json!({"node_id":node,"error":format!("{error:#}")}),
                });
            }
            return Ok(json!({"schema_version":1,"group":group,"notices":sent}));
        }
        Command::Graphs { command } => {
            command.validate()?;
            let mut command = command.clone();
            if let eef::job_graph::GraphsCommand::Propose {
                spec,
                alternates_group: group @ Some(_),
                ..
            } = &mut command
            {
                let id = group.take().unwrap_or_default();
                let groups = command_response(
                    client
                        .get(format!("{base}/api/commands/node-groups"))
                        .send()
                        .await?,
                )
                .await?;
                let members = group_members(&groups, &id)?;
                eef::job_graph::add_alternates(spec, &members);
                command.validate()?;
            }
            let command = &command;
            let response = client
                .get(format!("{base}/api/commands/graphs"))
                .send()
                .await?;
            let state = command_response(response).await?;
            if state["report_type"] != "coordinator_job_graphs" {
                bail!("coordinator returned an invalid job graph report")
            }
            if matches!(command, eef::job_graph::GraphsCommand::Show { graph: None }) {
                return Ok(state);
            }
            let runtime_id = state["runtime_id"]
                .as_str()
                .context("coordinator returned no runtime ID")?;
            let response = client
                .post(format!("{base}/api/commands/graphs"))
                .json(
                    &json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command}),
                )
                .send()
                .await?;
            let result = command_response(response).await?;
            if result["report_type"] != "coordinator_job_graphs"
                || result["runtime_id"] != runtime_id
            {
                bail!(
                    "job graph outcome unconfirmed; inspect eef graphs show before retrying. No retry was attempted"
                )
            }
            return Ok(result);
        }
        Command::StandingGrants { command } => {
            command.validate()?;
            let response = client
                .get(format!("{base}/api/commands/standing-grants"))
                .send()
                .await?;
            let state = command_response(response).await?;
            if state["report_type"] != "coordinator_standing_grants" {
                bail!("coordinator returned an invalid standing grants report")
            }
            if matches!(
                command,
                eef::standing_grants::StandingGrantsCommand::Show {}
            ) {
                return Ok(state);
            }
            let runtime_id = state["runtime_id"]
                .as_str()
                .context("coordinator returned no runtime ID")?;
            let response = client
                .post(format!("{base}/api/commands/standing-grants"))
                .json(
                    &json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command}),
                )
                .send()
                .await?;
            let result = command_response(response).await?;
            if result["report_type"] != "coordinator_standing_grants"
                || result["runtime_id"] != runtime_id
            {
                bail!(
                    "standing grant outcome unconfirmed; inspect eef standing-grants show before retrying. No retry was attempted"
                )
            }
            return Ok(result);
        }
        Command::Invites { command } => {
            command.validate()?;
            let response = client
                .get(format!("{base}/api/commands/invites"))
                .send()
                .await?;
            let state = command_response(response).await?;
            if state["report_type"] != "coordinator_invites" {
                bail!("coordinator returned an invalid invites report")
            }
            if matches!(command, eef::invites::InvitesCommand::Show {}) {
                return Ok(state);
            }
            let runtime_id = state["runtime_id"]
                .as_str()
                .context("coordinator returned no runtime ID")?;
            let response = client
                .post(format!("{base}/api/commands/invites"))
                .json(
                    &json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command}),
                )
                .send()
                .await?;
            let result = command_response(response).await?;
            if result["report_type"] != "coordinator_invites" || result["runtime_id"] != runtime_id
            {
                bail!("invite outcome unconfirmed; look at eef invites show before trying again")
            }
            return Ok(result);
        }
        Command::Principals { command } => {
            command.validate()?;
            let response = client
                .get(format!("{base}/api/commands/principals"))
                .send()
                .await?;
            let state = command_response(response).await?;
            if state["report_type"] != "coordinator_principals" {
                bail!("coordinator returned an invalid principals report")
            }
            if matches!(command, eef::principals::PrincipalsCommand::Show {}) {
                return Ok(state);
            }
            let runtime_id = state["runtime_id"]
                .as_str()
                .context("coordinator returned no runtime ID")?;
            let response = client
                .post(format!("{base}/api/commands/principals"))
                .json(
                    &json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command}),
                )
                .send()
                .await?;
            let result = command_response(response).await?;
            if result["report_type"] != "coordinator_principals"
                || result["runtime_id"] != runtime_id
            {
                bail!(
                    "principal outcome unconfirmed; inspect eef principals show before retrying. No retry was attempted"
                )
            }
            return Ok(result);
        }
        Command::Credentials { command } => {
            let response = client
                .get(format!("{base}/api/commands/credentials"))
                .send()
                .await?;
            if !response.status().is_success() {
                bail!("coordinator credential commands unavailable")
            }
            let state = eefn::model_manager::bounded_json(response).await?;
            if matches!(command, eef::credentials::CredentialCommand::Show) {
                return Ok(state);
            }
            let runtime_id = state["runtime_id"]
                .as_str()
                .context("coordinator returned no runtime ID")?;
            let response = client
                .post(format!("{base}/api/commands/credentials"))
                .json(
                    &json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command}),
                )
                .send()
                .await?;
            if let eef::credentials::CredentialCommand::Export { node, address } = command {
                if !response.status().is_success() {
                    bail!(
                        "private invitation export rejected; inspect credentials show. No provisioning, rotation or retry was attempted"
                    )
                }
                let result = eefn::model_manager::bounded_json(response).await
                    .map_err(|_| anyhow::anyhow!("private invitation export reply unconfirmed; no code was printed or automatically retried"))?;
                if !eef::credentials::confirmed_export(
                    &result,
                    runtime_id,
                    node,
                    address,
                    &state["saved_policy"],
                    &state["applied_policy"],
                ) {
                    bail!(
                        "private invitation export reply unconfirmed; inspect credentials show. No code was printed or automatically retried"
                    )
                }
                return Ok(result);
            }
            response
        }
        Command::Node {
            command: NodeCommand::UpdateStatus { node, operation_id },
        } => {
            eefn::network::validate_node_id(node)?;
            if let Some(id) = operation_id {
                eefn::package_repair::validate_operation_id(id)?;
            }
            client
                .post(format!("{base}/api/node/{node}/invoke"))
                .json(
                    &json!({"capability":"node.update","action":"status","params":{"operation_id":operation_id},"timeout":10}),
                )
                .send()
                .await?
        }
        Command::Node {
            command:
                NodeCommand::Update {
                    node,
                    version,
                    url,
                    sha256,
                    size_bytes,
                    allow_prerelease,
                    repair,
                    operation_id,
                },
        } => {
            // The version alone names one of eef's own releases, and naming it
            // is the consent to a test build.
            let named = url.is_none();
            let file = match (url, sha256, size_bytes) {
                (Some(url), Some(sha256), Some(size)) => eefn::updater::UpdateManifest {
                    version: version.clone(),
                    url: url.clone(),
                    sha256: sha256.clone(),
                    size_bytes: Some(*size),
                },
                _ => eefn::updater::named_release("eefn", version).await?,
            };
            let version = &file.version;
            let request = eefn::updater::ExplicitUpdate {
                schema_version: 1,
                expected_node_id: node.clone(),
                request_id: operation_id
                    .clone()
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
                version: version.clone(),
                url: file.url.clone(),
                sha256: file.sha256.clone(),
                size_bytes: file.size_bytes.unwrap_or_default(),
                allow_prerelease: *allow_prerelease || named,
            };
            request.validate()?;
            if *repair {
                eefn::package_repair::RepairRequest::from(&request).validate()?;
            }
            let action = if *repair {
                "repair_explicit"
            } else {
                "apply_explicit"
            };
            let report_type = if *repair {
                "explicit_repair"
            } else {
                "explicit_update"
            };
            let mut report = json!({"schema_version":1,"report_type":if *repair {"remote_explicit_repair"} else {"remote_explicit_update"},
                "node_id":node,"request_id":request.request_id,"success":false,
                "outcome_unknown":true,"automatic_policy_changed":false,
                "note":"No automatic retry. Inspect node update status before retrying; restart is a separate command."});
            // Distinct action: older nodes reject it. Never fall back to feed changes or shell execution.
            let exchange = async {
                let response = client.post(format!("{base}/api/node/{node}/invoke"))
                    .timeout(std::time::Duration::from_secs(140))
                    .json(&json!({"capability":"node.update","action":action,"params":request,"timeout":130}))
                    .send().await?;
                eefn::model_manager::bounded_json(response).await
            }.await;
            if let Ok(value) = exchange {
                if value["success"] == true
                    && value["data"]["report_type"] == report_type
                    && value["data"]["schema_version"] == 1
                    && value["data"]["success"] == true
                    && value["data"]["node_id"] == *node
                    && value["data"]["request_id"] == request.request_id
                    && value["data"]["applied"]["new_version"] == *version
                {
                    report["success"] = json!(true);
                    report["outcome_unknown"] = json!(false);
                    report["result"] = value["data"].clone();
                } else {
                    report["error_code"] = json!("explicit_update_unconfirmed");
                    report["error"] = json!(
                        "Node did not confirm the exact update. It may be unsupported, denied, failed or still running; inspect before retrying."
                    );
                }
            } else {
                report["error_code"] = json!("explicit_update_unconfirmed");
            }
            return Ok(report);
        }
        Command::Models {
            command:
                ModelsCommand::Route {
                    capability,
                    role,
                    node,
                    backend,
                    model,
                    output_token_budget,
                    limit,
                },
        } => {
            let mut query = vec![
                ("capability", capability.clone()),
                ("limit", limit.to_string()),
            ];
            if let Some(budget) = output_token_budget {
                query.push(("output_token_budget", budget.to_string()));
            }
            for (key, value) in [
                ("role", role),
                ("node_id", node),
                ("backend", backend),
                ("model_id", model),
            ] {
                if let Some(value) = value {
                    query.push((key, value.clone()));
                }
            }
            client
                .get(format!("{base}/api/commands/models/route"))
                .query(&query)
                .send()
                .await?
        }
        Command::Models {
            command:
                ModelsCommand::Run {
                    model,
                    prompt,
                    node,
                    max_tokens,
                    timeout,
                    thinking,
                },
        } => {
            return model_run_cli(
                &client,
                &base,
                model,
                prompt,
                node.as_deref(),
                *max_tokens,
                *timeout,
                thinking.as_deref(),
            )
            .await;
        }
        Command::Models {
            command:
                ModelsCommand::List {
                    node,
                    capability,
                    after,
                    limit,
                },
        } => {
            let mut query = vec![("limit", limit.to_string())];
            for (key, value) in [
                ("node_id", node),
                ("capability", capability),
                ("after", after),
            ] {
                if let Some(value) = value {
                    query.push((key, value.clone()));
                }
            }
            client
                .get(format!("{base}/api/commands/models"))
                .query(&query)
                .send()
                .await?
        }
        Command::Node {
            command: NodeCommand::Setup { node },
        } => return remote_setup_cli(&client, &base, node).await,
        Command::Node {
            command: NodeCommand::VerifyModel { node, command },
        } => return model_verification_cli(&client, &base, node, command).await,
        Command::Node {
            command: NodeCommand::SetupModelCheck { node, command },
        } => return setup_model_check_cli(&client, &base, node, command).await,
        Command::Node {
            command: NodeCommand::Models { node, command },
        } => {
            eefn::network::validate_node_id(node)?;
            client.post(format!("{base}/api/commands/node/models"))
                .timeout(std::time::Duration::from_secs(if matches!(command, eefn::model_cli::ModelsAction::SelectInstalledGguf {..}) {80} else {25}))
                .json(&json!({"schema_version":1,"node_id":node,"command":command.to_command(false)?}))
                .send().await?
        }
        Command::Node {
            command: NodeCommand::Python { node, command },
        } => return remote_python_policy_cli(&client, &base, node, command).await,
        Command::Node {
            command: NodeCommand::WorkloadPolicy { node, command },
        } => return remote_workload_policy_cli(&client, &base, node, command).await,
        Command::Node {
            command: NodeCommand::Camera { node, command },
        } => return remote_camera_cli(&client, &base, node, command).await,
        Command::Node {
            command: NodeCommand::RecheckBackends { node },
        } => {
            eefn::network::validate_remote_node_id(node)?;
            client
                .post(format!("{base}/api/devices/{node}/manage"))
                .json(&json!({"action":"recheck_backends","params":{}}))
                .send()
                .await?
        }
        Command::Node {
            command:
                NodeCommand::InputSession {
                    node,
                    minutes,
                    reason,
                },
        } => {
            eefn::network::validate_remote_node_id(node)?;
            let params = json!({"minutes":minutes,"reason":reason});
            eefn::disruptive::validate(eefn::disruptive::INPUT_SESSION, &params)?;
            client
                .post(format!("{base}/api/devices/{node}/manage"))
                .json(&json!({"action":eefn::disruptive::INPUT_SESSION,"params":params}))
                .send()
                .await?
        }
        Command::Node {
            command:
                NodeCommand::RestartPc {
                    node,
                    delay_s,
                    reason,
                },
        } => {
            eefn::network::validate_remote_node_id(node)?;
            let params = json!({"delay_s":delay_s,"reason":reason});
            eefn::disruptive::validate(eefn::disruptive::RESTART_PC, &params)?;
            client
                .post(format!("{base}/api/devices/{node}/manage"))
                .json(&json!({"action":eefn::disruptive::RESTART_PC,"params":params}))
                .send()
                .await?
        }
        Command::Node {
            command:
                NodeCommand::EndProgram {
                    node,
                    pid,
                    name,
                    reason,
                },
        } => {
            eefn::network::validate_remote_node_id(node)?;
            let params = json!({"pid":pid,"name":name,"reason":reason});
            eefn::disruptive::validate(eefn::disruptive::END_PROGRAM, &params)?;
            client
                .post(format!("{base}/api/devices/{node}/manage"))
                .json(&json!({"action":eefn::disruptive::END_PROGRAM,"params":params}))
                .send()
                .await?
        }
        Command::Node {
            command: command @ (NodeCommand::Busy { node, .. } | NodeCommand::Overlay { node, .. }),
        } => {
            eefn::network::validate_remote_node_id(node)?;
            let (path, command) = match command {
                NodeCommand::Busy { command, .. } => ("/api/commands/node/busy", json!(command)),
                NodeCommand::Overlay { command, .. } => {
                    ("/api/commands/node/overlay", json!(command))
                }
                _ => unreachable!("matched above"),
            };
            let body = json!({"schema_version":1,"node_id":node,"command":command});
            let url = format!("{base}{path}");
            let client = client.clone();
            return Box::pin(async move {
                let response = client
                    .post(url)
                    .timeout(std::time::Duration::from_secs(10))
                    .json(&body)
                    .send()
                    .await?;
                command_response(response).await
            })
            .await;
        }
        Command::Node {
            command: NodeCommand::NotificationSettings { node, command },
        } => {
            eefn::network::validate_remote_node_id(node)?;
            let body = json!({"schema_version":1,"node_id":node,"command":command});
            let url = format!("{base}/api/commands/node/notification-settings");
            let client = client.clone();
            // Boxed: the debug build's main future would overflow the stack.
            return Box::pin(async move {
                let response = client
                    .post(url)
                    .timeout(std::time::Duration::from_secs(10))
                    .json(&body)
                    .send()
                    .await?;
                command_response(response).await
            })
            .await;
        }
        Command::Node {
            command: NodeCommand::WorkloadSources { node },
        } => {
            eefn::network::validate_remote_node_id(node)?;
            let response = client
                .post(format!("{base}/api/commands/node/workload-sources"))
                .timeout(std::time::Duration::from_secs(10))
                .json(&json!({"schema_version":2,"node_id":node}))
                .send()
                .await?;
            let value = command_response(response).await?;
            let report: eefn::workload_sources::Report = serde_json::from_value(value.clone())?;
            report.validate(&eefn::workload_sources::Request {
                schema_version: 2,
                expected_node_id: node.clone(),
                expected_runtime_id: report.runtime_id.clone(),
            })?;
            return Ok(value);
        }
        Command::Node {
            command: NodeCommand::CameraWorkloadSources { node },
        } => {
            eefn::network::validate_remote_node_id(node)?;
            let response = client
                .post(format!("{base}/api/commands/node/camera-workload-sources"))
                .timeout(std::time::Duration::from_secs(10))
                .json(&json!({"schema_version":2,"node_id":node}))
                .send()
                .await?;
            let value = command_response(response).await?;
            let report: eefn::camera_sources::Report = serde_json::from_value(value.clone())?;
            report.validate(&eefn::camera_sources::Request {
                schema_version: 2,
                expected_node_id: node.clone(),
                expected_runtime_id: report.runtime_id.clone(),
            })?;
            return Ok(value);
        }
        Command::Node {
            command: NodeCommand::VisionWorkloadSources { node },
        } => {
            eefn::network::validate_remote_node_id(node)?;
            let response = client
                .post(format!("{base}/api/commands/node/vision-workload-sources"))
                .timeout(std::time::Duration::from_secs(10))
                .json(&json!({"schema_version":2,"node_id":node}))
                .send()
                .await?;
            let value = command_response(response).await?;
            let report: eefn::vision_sources::Report = serde_json::from_value(value.clone())?;
            report.validate(&eefn::vision_sources::Request {
                schema_version: 2,
                expected_node_id: node.clone(),
                expected_runtime_id: report.runtime_id.clone(),
            })?;
            return Ok(value);
        }
        Command::Node {
            command: NodeCommand::ModelBootstrapPolicy { node, command },
        } => return Box::pin(remote_model_bootstrap_cli(&client, &base, node, command)).await,
        Command::Node {
            command: NodeCommand::RepairSetup { node, command },
        } => return Box::pin(remote_package_policy_cli(&client, &base, node, command)).await,
        Command::Node {
            command: NodeCommand::Relay { node, command },
        } => {
            return remote_relay_cli(&client, &base, node, command).await;
        }
        Command::Node {
            command: NodeCommand::Permissions { node, command },
        } => {
            return remote_permissions_cli(&client, &base, node, command).await;
        }
        Command::Node {
            command: NodeCommand::ModelLifecycle { node, command },
        } => {
            let request = eefn::model_lifecycle::LifecycleRequest {
                schema_version: 1,
                expected_node_id: node.clone(),
                expected_runtime_id: command.runtime.clone(),
                command: command.command.clone(),
            };
            request.validate()?;
            client
                .post(format!("{base}/api/commands/node/model-lifecycle"))
                .json(&request)
                .send()
                .await?
        }
        Command::Node {
            command: NodeCommand::ModelLifecyclePolicy { node, command },
        } => {
            let request = eefn::model_lifecycle_policy::PolicyRequest {
                schema_version: 1,
                expected_node_id: node.clone(),
                expected_runtime_id: command.runtime.clone(),
                command: command.command.clone(),
            };
            request.validate()?;
            client
                .post(format!("{base}/api/commands/node/model-lifecycle-policy"))
                .json(&request)
                .send()
                .await?
        }
        Command::Node {
            command: NodeCommand::Restart { node, wait_seconds },
        } => {
            eefn::network::validate_node_id(node)?;
            if *wait_seconds > 60 {
                bail!("wait_seconds must be 0-60")
            }
            client
                .post(format!("{base}/api/commands/node/restart"))
                .timeout(std::time::Duration::from_secs(wait_seconds + 15))
                .json(&json!({"node_id":node,"wait_seconds":wait_seconds}))
                .send()
                .await?
        }
        Command::Restart => {
            client
                .post(format!("{base}/api/restart"))
                .json(&json!({}))
                .send()
                .await?
        }
        Command::Discovery { command } => {
            let response = client
                .get(format!("{base}/api/commands/discovery"))
                .send()
                .await?;
            if !response.status().is_success() {
                bail!("coordinator discovery commands unavailable")
            }
            let state = eefn::model_manager::bounded_json(response).await?;
            if matches!(command, eef::discovery::DiscoveryCommand::Show) {
                return Ok(state);
            }
            let runtime_id = state["runtime_id"]
                .as_str()
                .context("coordinator returned no runtime ID")?;
            client
                .post(format!("{base}/api/commands/discovery"))
                .json(
                    &json!({"schema_version":1,"expected_runtime_id":runtime_id,"command":command}),
                )
                .send()
                .await?
        }
        Command::Diagnostics {
            node: Some(node),
            speed: true,
            ..
        } => {
            client
                .post(format!("{base}/api/diagnostics/speed"))
                .timeout(std::time::Duration::from_secs(120))
                .json(&json!({"node_id":node}))
                .send()
                .await?
        }
        Command::Diagnostics {
            node: Some(node),
            samples,
            ..
        } => {
            if !(1..=10).contains(samples) {
                bail!("samples must be 1-10")
            }
            client
                .post(format!("{base}/api/diagnostics/probe"))
                .json(&json!({"node_id":node,"samples":samples}))
                .send()
                .await?
        }
        Command::Diagnostics { node: None, .. } => {
            client.get(format!("{base}/api/diagnostics")).send().await?
        }
        Command::Invite { address } => {
            eefn::network::validate_address(address, true)?;
            client
                .post(format!("{base}/api/network/invite"))
                .json(&json!({"address":address}))
                .send()
                .await?
        }
        Command::Coordinator {
            command: CoordinatorCommand::Status,
        } => {
            client
                .get(format!("{base}/api/coordinator/epoch"))
                .send()
                .await?
        }
        Command::Coordinator {
            command:
                CoordinatorCommand::Takeover {
                    expected_epoch,
                    yes,
                },
        } => {
            if !yes {
                bail!(
                    "taking over fences off the other coordinator on every eef node that connects here; run it only when that coordinator is down, and add --yes"
                )
            }
            client
                .post(format!("{base}/api/coordinator/epoch"))
                .json(&json!({"schema_version":1,"expected_epoch":expected_epoch}))
                .send()
                .await?
        }
        Command::Coordinator {
            command: CoordinatorCommand::Snapshot { out },
        } => {
            let response = client
                .get(format!("{base}/api/coordinator/snapshot"))
                .send()
                .await?;
            let snapshot = command_response(response).await?;
            eefn::atomic_file::write(out, &serde_json::to_vec_pretty(&snapshot)?)?;
            return Ok(json!({"schema_version":1,"written":out,
                "coordinator_id":snapshot["coordinator_id"],
                "note":"Holds no credentials. Keep it on the standby with: eef coordinator keep-copy <file>"}));
        }
        Command::Coordinator {
            command: CoordinatorCommand::KeepCopy { file },
        } => {
            let bytes = std::fs::read(file)?;
            if bytes.len() > eef::takeover::MAX_SNAPSHOT_BYTES {
                bail!("coordinator snapshot is too large")
            }
            let snapshot: eef::takeover::Snapshot = serde_json::from_slice(&bytes)?;
            snapshot.validate()?;
            client
                .post(format!("{base}/api/coordinator/standby-copy"))
                .json(&snapshot)
                .send()
                .await?
        }
        Command::Coordinator {
            command:
                CoordinatorCommand::FollowMain {
                    on,
                    off,
                    pass_on,
                    no_pass_on,
                },
        } => {
            let url = format!("{base}/api/coordinator/follow-main");
            let chosen = (*pass_on || *no_pass_on).then_some(*pass_on);
            if *on || *off || chosen.is_some() {
                let body = json!({"schema_version":1,"on":!off,"pass_on":chosen});
                client.post(url).json(&body).send().await?
            } else {
                client.get(url).send().await?
            }
        }
        Command::Coordinator {
            command:
                CoordinatorCommand::Backups {
                    node,
                    on,
                    off,
                    see,
                    no_see,
                    place,
                },
        } => {
            let url = format!("{base}/api/coordinator/backups");
            if let Some(node) = node {
                let mut body = json!({"schema_version":1,"node_id":node});
                if *on || *off {
                    body["on"] = json!(on);
                }
                if *see || *no_see {
                    body["see"] = json!(see);
                }
                if let Some(place) = place {
                    body["place"] = json!(place);
                }
                client.post(url).json(&body).send().await?
            } else {
                client.get(url).send().await?
            }
        }
        Command::Coordinator {
            command: CoordinatorCommand::TakeoverKey { new, off, save },
        } => {
            if let Some(out) = save {
                let url = format!("{base}/api/coordinator/takeover-copy");
                let copy = command_response(client.get(url).send().await?).await?;
                eefn::atomic_file::write(out, &serde_json::to_vec(&copy)?)?;
                return Ok(
                    json!({"schema_version":1,"written":out,"made_ms":copy["made_ms"],
                    "note":"Only the takeover key opens it. Keep the two apart."}),
                );
            }
            let url = format!("{base}/api/coordinator/takeover-key");
            if *new || *off {
                let body = json!({"schema_version":1,"on":new});
                client.post(url).json(&body).send().await?
            } else {
                client.get(url).send().await?
            }
        }
        Command::Coordinator {
            command: CoordinatorCommand::SeeMain { address },
        } => {
            client
                .get(format!("{base}/api/coordinator/main-view"))
                .query(&[("address", address)])
                .send()
                .await?
        }
        Command::Coordinator {
            command: CoordinatorCommand::Handover { to, cancel, accept },
        } => {
            client
                .post(format!("{base}/api/coordinator/handover"))
                .json(&json!({"schema_version":1,"to":to,"cancel":cancel,"accept":accept}))
                .send()
                .await?
        }
        Command::Coordinator {
            command: CoordinatorCommand::BecomeMain { file, yes },
        } => {
            let copy: Option<eefn::takeover_key::Locked> = file
                .as_ref()
                .map(|file| anyhow::Ok(serde_json::from_slice(&std::fs::read(file)?)?))
                .transpose()?;
            eprintln!("Takeover key:");
            let mut key = String::new();
            std::io::stdin().read_line(&mut key)?;
            client
                .post(format!("{base}/api/coordinator/become-main"))
                .json(&json!({"schema_version":1,"key":key.trim(),"copy":copy,"apply":yes}))
                .send()
                .await?
        }
        Command::Coordinator {
            command: CoordinatorCommand::Copy,
        } => {
            client
                .get(format!("{base}/api/coordinator/standby-copy"))
                .send()
                .await?
        }
        Command::Catalogue => {
            client
                .get(format!("{base}/api/commands/catalogue"))
                .send()
                .await?
        }
        Command::Modules {
            command: ModulesCommand::Catalogue,
        } => {
            client
                .get(format!("{base}/api/commands/modules/catalogue"))
                .send()
                .await?
        }
        Command::Modules { command } => {
            let none = Vec::new();
            let mut update = None;
            let (node, enable, disable, apply) = match command {
                ModulesCommand::Catalogue => unreachable!("handled above"),
                ModulesCommand::Update { node, ids } => {
                    update = Some(ids.clone());
                    (node, &none, &none, true)
                }
                ModulesCommand::Plan {
                    node,
                    enable,
                    disable,
                } => (node, enable, disable, false),
                ModulesCommand::Apply {
                    node,
                    enable,
                    disable,
                    yes,
                } => {
                    if !yes {
                        bail!("check the plan with eef modules plan first, then add --yes")
                    }
                    (node, enable, disable, true)
                }
            };
            client
                .post(format!("{base}/api/commands/node/modules"))
                .json(&eef::module_apply::Request {
                    schema_version: 1,
                    node_id: node.clone(),
                    enable: enable.clone(),
                    disable: disable.clone(),
                    update,
                    apply,
                })
                .send()
                .await?
        }
        Command::Chat { command } => {
            let command =
                &eefn::chat::upload_first(std::net::SocketAddr::new(host, port), command).await?;
            client
                .post(format!("{base}/api/commands/chat"))
                .json(command)
                .send()
                .await?
        }
        Command::ModuleViews { command } => {
            client
                .post(format!("{base}/api/commands/module-views"))
                .json(command)
                .send()
                .await?
        }
        Command::Status => client.get(format!("{base}/api/status")).send().await?,
        Command::World => client.get(format!("{base}/api/world")).send().await?,
        Command::Tasks => client.get(format!("{base}/api/tasks")).send().await?,
        Command::Logs { limit } => {
            client
                .get(format!("{base}/api/logs"))
                .query(&[("limit", limit.to_string())])
                .send()
                .await?
        }
        Command::Config { command } => match command {
            ConfigCommand::Show => client.get(format!("{base}/api/config")).send().await?,
            ConfigCommand::Save { file } => {
                let config: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
                client
                    .put(format!("{base}/api/config"))
                    .json(&json!({"config":config}))
                    .send()
                    .await?
            }
        },
        Command::Startup { command } => match command {
            StartupCommand::Show => client.get(format!("{base}/api/startup")).send().await?,
            StartupCommand::On | StartupCommand::Off => {
                client
                    .put(format!("{base}/api/startup"))
                    .json(&json!({"enabled":matches!(command, StartupCommand::On)}))
                    .send()
                    .await?
            }
        },
        Command::Update {
            command: None | Some(UpdateCommand::Apply),
            node,
            version,
            no_restart,
        } => {
            client
                .post(format!("{base}/api/update"))
                .timeout(std::time::Duration::from_secs(600))
                .json(&json!({"node":node,"version":version,"restart":!no_restart}))
                .send()
                .await?
        }
        Command::Update {
            command: Some(UpdateCommand::Back),
            ..
        } => unreachable!("handled above"),
        Command::Update {
            command: Some(UpdateCommand::Status),
            ..
        } => {
            client
                .get(format!("{base}/api/update/status"))
                .send()
                .await?
        }
        Command::Update {
            command: Some(UpdateCommand::Check),
            ..
        } => {
            client
                .post(format!("{base}/api/update/check"))
                .send()
                .await?
        }
        Command::LocalNode => client.get(format!("{base}/api/node/status")).send().await?,
        Command::Enrollment { command } => match command {
            EnrollmentCommand::Status => {
                client
                    .get(format!("{base}/api/commands/setup/enrollment"))
                    .send()
                    .await?
            }
            EnrollmentCommand::Prepare { file } | EnrollmentCommand::Restart { file } => {
                let request: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
                let path = if matches!(command, EnrollmentCommand::Prepare { .. }) {
                    format!("{base}/api/commands/setup/enrollment")
                } else {
                    format!("{base}/api/commands/setup/restart")
                };
                client.post(path).json(&request).send().await?
            }
        },
        Command::Roles { command } => {
            let change = match command {
                RolesCommand::List => None,
                RolesCommand::Create { id, name, color } => {
                    Some(json!({"create":{"id":id,"name":name,"color":color}}))
                }
                RolesCommand::Edit {
                    id,
                    name,
                    color,
                    separate,
                } => Some(json!({"edit":{"id":id,"name":name,"color":color,"separate":separate}})),
                RolesCommand::Delete { id } => Some(json!({"delete":{"id":id}})),
                RolesCommand::Move { id, place } => Some(json!({"move":{"id":id,"place":place}})),
                RolesCommand::Set {
                    id,
                    permission,
                    choice,
                } => {
                    let choice = (choice != "unset").then_some(choice);
                    Some(json!({"set":{"id":id,"permission":permission,"choice":choice}}))
                }
                RolesCommand::Give { id, node } => Some(json!({"give":{"id":id,"node":node}})),
                RolesCommand::Take { id, node } => Some(json!({"take":{"id":id,"node":node}})),
                RolesCommand::Sync { node } => Some(json!({"sync":{"node":node}})),
            };
            let url = format!("{base}/api/commands/roles");
            match change {
                Some(change) => client.post(url).json(&change).send().await?,
                None => client.get(url).send().await?,
            }
        }
        Command::Commands { command } => {
            let url = format!("{base}/api/commands/module-commands");
            let change = match command {
                ModuleCommandsCommand::List => None,
                ModuleCommandsCommand::Set {
                    id,
                    module,
                    command,
                    choice,
                } => {
                    let choice = (choice != "unset").then_some(choice);
                    Some(json!({"set":{"id":id,"module":module,"command":command,
                        "choice":choice}}))
                }
                ModuleCommandsCommand::Sync { node } => Some(json!({"sync":{"node":node}})),
            };
            match change {
                Some(change) => client.post(url).json(&change).send().await?,
                None => client.get(url).send().await?,
            }
        }
        Command::Groups { command } => {
            let change = match command {
                GroupsCommand::List => None,
                GroupsCommand::Create { id, name } => Some(json!({"create":{"id":id,"name":name}})),
                GroupsCommand::Rename { id, name } => Some(json!({"rename":{"id":id,"name":name}})),
                GroupsCommand::Delete { id } => Some(json!({"delete":{"id":id}})),
                GroupsCommand::Add { id, node } => Some(json!({"add":{"id":id,"node":node}})),
                GroupsCommand::Remove { id, node } => Some(json!({"remove":{"id":id,"node":node}})),
                GroupsCommand::Preset { target, file } => {
                    let preset: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
                    Some(json!({"preset":{"target":target,"preset":preset}}))
                }
                GroupsCommand::Sync { node } => Some(json!({"sync":{"node":node}})),
                GroupsCommand::Apply { .. } => None,
                GroupsCommand::OnConnect { state } => {
                    Some(json!({"apply_on_connect":{"enabled":state == "on"}}))
                }
            };
            if let GroupsCommand::Apply { node } = command {
                client
                    .post(format!("{base}/api/commands/node-groups/apply"))
                    .json(&json!({"node":node}))
                    .timeout(std::time::Duration::from_secs(300))
                    .send()
                    .await?
            } else if let Some(change) = change {
                client
                    .post(format!("{base}/api/commands/node-groups"))
                    .json(&change)
                    .send()
                    .await?
            } else {
                client
                    .get(format!("{base}/api/commands/node-groups"))
                    .send()
                    .await?
            }
        }
        Command::Rules { command } => match command {
            RulesCommand::List => client.get(format!("{base}/api/rules")).send().await?,
            RulesCommand::Add { file } => {
                let rule: serde_json::Value = serde_json::from_slice(&std::fs::read(file)?)?;
                client
                    .post(format!("{base}/api/rules"))
                    .json(&rule)
                    .send()
                    .await?
            }
            RulesCommand::Remove { id } => {
                client
                    .delete(format!("{base}/api/rules/{}", urlencoding_path(id)))
                    .send()
                    .await?
            }
            RulesCommand::Toggle { id } => {
                client
                    .post(format!("{base}/api/rules/{}/toggle", urlencoding_path(id)))
                    .send()
                    .await?
            }
        },
        Command::NetworkSound { command } => {
            let url = format!("{base}/api/commands/network-sound");
            match command {
                NetworkSoundCommand::Show => client.get(url).send().await?,
                NetworkSoundCommand::Set { file, volume } => {
                    let sound = eefn::network_sound::Sound::from_file(file, *volume)?;
                    client
                        .put(url)
                        .timeout(std::time::Duration::from_secs(120))
                        .json(&sound)
                        .send()
                        .await?
                }
                NetworkSoundCommand::Clear => client.delete(url).send().await?,
            }
        }
    };
    command_response(response).await
}

/// A rule id as one path segment.
fn urlencoding_path(id: &str) -> String {
    id.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Print logged events as JSON lines until stopped. A dropped connection is
/// resumed after the last printed sequence number; a cursor the log no longer
/// covers ends with an error that says to read current state again.
async fn follow_events(
    base: &str,
    after_seq: Option<u64>,
    topics: Option<&str>,
) -> Result<serde_json::Value> {
    use futures_util::StreamExt;
    use std::io::Write;
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()?;
    // Start from an explicit position so a reconnect never loses events.
    let mut cursor =
        match after_seq {
            Some(after) => after,
            None => command_response(client.get(format!("{base}/api/events")).send().await?)
                .await?["latest_seq"]
                .as_u64()
                .context("coordinator returned no latest event sequence")?,
        };
    let mut failures = 0u32;
    loop {
        let mut request = client
            .get(format!("{base}/api/events"))
            .header(reqwest::header::ACCEPT, "text/event-stream");
        request = request.query(&[("after_seq", cursor.to_string())]);
        if let Some(topics) = topics {
            request = request.query(&[("topics", topics)]);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                failures += 1;
                if failures > 30 {
                    bail!("event stream unavailable: {error}")
                }
                eprintln!("Event stream unavailable ({error}); retrying");
                tokio::time::sleep(std::time::Duration::from_secs(failures.min(10).into())).await;
                continue;
            }
        };
        if !response.status().is_success() {
            // Includes 410 event_cursor_too_old: never skip ahead silently.
            return command_response(response).await;
        }
        let mut stream = response.bytes_stream();
        let mut buffer = Vec::new();
        let (mut name, mut data, mut id) = (String::new(), String::new(), None::<u64>);
        while let Some(chunk) = stream.next().await {
            let Ok(chunk) = chunk else { break };
            failures = 0;
            buffer.extend_from_slice(&chunk);
            anyhow::ensure!(buffer.len() <= 1 << 20, "event stream line too long");
            while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                let line = String::from_utf8_lossy(&buffer[..end])
                    .trim_end_matches('\r')
                    .to_owned();
                buffer.drain(..=end);
                if line.is_empty() {
                    match name.as_str() {
                        "eef" if !data.is_empty() => {
                            let mut out = std::io::stdout().lock();
                            writeln!(out, "{data}")?;
                            out.flush()?;
                            if let Some(id) = id {
                                cursor = id;
                            }
                        }
                        "resync" => bail!(
                            "event cursor can no longer be resumed; read current state again, then follow from the latest event ({data})"
                        ),
                        _ => {}
                    }
                    (name, data, id) = (String::new(), String::new(), None);
                } else if let Some(value) = line.strip_prefix("event:") {
                    name = value.trim().to_owned();
                } else if let Some(value) = line.strip_prefix("data:") {
                    data.push_str(value.strip_prefix(' ').unwrap_or(value));
                } else if let Some(value) = line.strip_prefix("id:") {
                    id = value.trim().parse().ok();
                }
            }
        }
        eprintln!("Event stream ended; resuming after sequence {cursor}");
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}

#[derive(Debug, clap::Subcommand)]
enum UiCommand {
    /// List installed dashboard modules and the one /app/ opens.
    List {},
    /// Choose the dashboard /app/ opens; --none shows the built-in page.
    Use {
        /// A dashboard module id from eef ui list.
        #[arg(conflicts_with = "none")]
        id: Option<String>,
        #[arg(long)]
        none: bool,
    },
    /// Remove a dashboard module. Its folder is moved aside under
    /// data/ui-modules/.removed, not deleted; a removed shipped dashboard is
    /// not added back on upgrade.
    Remove {
        /// A dashboard module id from eef ui list.
        id: String,
    },
    /// A short-lived token for a module's dashboard pages, as the dashboard
    /// gets one (docs/MODULE-PAGES.md).
    Token {
        /// A dashboard module id from eef ui list.
        id: String,
    },
}

async fn command_response(response: reqwest::Response) -> Result<serde_json::Value> {
    let status = response.status();
    let ok = status.is_success();
    if status == reqwest::StatusCode::NOT_FOUND {
        bail!(
            "coordinator returned HTTP 404; this command may require a newer coordinator. No fallback or retry was attempted; inspect node state before retrying"
        )
    }
    let value = eefn::model_manager::bounded_json(response)
        .await
        .with_context(|| {
            format!(
                "invalid coordinator response (HTTP {}); outcome unconfirmed. No fallback or retry was attempted; inspect node state before retrying",
                status.as_u16()
            )
        })?;
    if !ok {
        bail!(
            "{}",
            value["error"]
                .as_str()
                .unwrap_or("coordinator command failed")
        )
    }
    Ok(value)
}

#[cfg(test)]
mod command_response_tests {
    use super::*;

    fn response(status: u16, body: &'static str) -> reqwest::Response {
        axum::http::Response::builder()
            .status(status)
            .body(body)
            .unwrap()
            .into()
    }

    #[tokio::test]
    async fn old_coordinator_and_invalid_replies_have_actionable_errors() {
        let old = command_response(response(404, ""))
            .await
            .unwrap_err()
            .to_string();
        assert!(old.contains("HTTP 404") && old.contains("newer coordinator"));
        assert!(old.contains("No fallback or retry"));
        for status in [200, 500] {
            let invalid = command_response(response(status, "not JSON"))
                .await
                .unwrap_err()
                .to_string();
            assert!(invalid.contains(&format!("HTTP {status}")));
            assert!(invalid.contains("outcome unconfirmed"));
        }
        let denied = command_response(response(403, r#"{"error":"approval required"}"#))
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(denied, "approval required");
        assert_eq!(
            command_response(response(200, r#"{"success":true}"#))
                .await
                .unwrap()["success"],
            true
        );
    }
}

/// What the tray and --open-dashboard open: the chosen dashboard module,
/// which falls back to the built-in page when none is chosen.
const DASHBOARD_PAGE: &str = "/";

/// The members of a named group, or of a group eef formed (`cap-…`), from
/// `GET /api/commands/node-groups`.
fn group_members(groups: &serde_json::Value, id: &str) -> Result<Vec<String>> {
    let named = groups["groups"]["groups"].as_array().into_iter().flatten();
    let formed = groups["capability_groups"].as_array().into_iter().flatten();
    let group = named
        .chain(formed)
        .find(|g| g["id"] == id)
        .with_context(|| format!("no group {id}"))?;
    Ok(group["members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str().map(str::to_owned))
        .collect())
}

fn main() -> Result<()> {
    // Argument parsing and the command future are large in debug builds, and
    // Windows gives the main thread 1 MiB of stack (Linux 8 MiB): run eef on
    // a thread sized like Linux's main thread.
    std::thread::Builder::new()
        .name("eef-main".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(eef_main)?
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}

fn eef_main() -> Result<()> {
    eefn::service_log::init("eef=info,eefn=info,tower_http=info");
    let executable = eefn::one_place::own_executable()?;
    let install_root = eefn::updater::installation_root(&executable)?;
    let parsed = Args::try_parse();
    let service = parsed.as_ref().is_ok_and(|args| args.command.is_none());
    // The synchronous wrapper retains package ownership through destruction of
    // the async runtime, including service construction and error paths.
    let _package_use = if service {
        Some(eefn::package_use::for_service(&install_root, "eef")?)
    } else {
        None
    };
    if !service {
        return run_application(executable, install_root, parsed);
    }
    eefn::service_log::start(&install_root, "eef");
    let result = run_application(executable, install_root, parsed);
    eefn::service_log::end("eef", &result);
    result
}

#[tokio::main]
async fn run_application(
    executable: PathBuf,
    install_root: PathBuf,
    parsed: std::result::Result<Args, clap::Error>,
) -> Result<()> {
    let service = parsed.as_ref().is_ok_and(|args| args.command.is_none());
    if service {
        eefn::console::detach_owned_service_console_checked()?;
    }
    let repair = parsed.as_ref().is_ok_and(|args| {
        matches!(
            args.command,
            Some(
                Command::Initialize
                    | Command::ReleaseKey { .. }
                    | Command::DevMode { .. }
                    | Command::Repair { .. }
                    | Command::RepairSetup { .. }
                    | Command::Doctor { .. }
                    | Command::Update {
                        command: Some(UpdateCommand::Back),
                        ..
                    }
            )
        )
    });
    if !repair {
        if service {
            if eefn::updater::handoff_if_selected(&install_root, eef::VERSION, "eef")? {
                return Ok(());
            }
        } else if let Some(code) =
            eefn::updater::handoff_command_if_selected(&install_root, eef::VERSION, "eef")?
        {
            std::process::exit(code);
        }
    }
    let mut args = parsed.unwrap_or_else(|error| error.exit());
    if let Some(path) = &args.panic_report {
        if args.command.is_some() {
            bail!("Panic reports require a service launch, not a command")
        }
        eefn::panic_report::install(path, "eef")?;
        eefn::panic_report::phase("service_start");
    }
    args.config = eefn::runtime_layout::RuntimeLayout::from_executable(&executable)?.configuration(
        &args.config,
        std::path::Path::new("config/default_identity.yaml"),
    );
    if let Some(command) = &args.command {
        match run_command(&args, command).await {
            Ok(value) => {
                if matches!(command, Command::Invite { .. }) || value["private"] == true {
                    eprintln!(
                        "Private connection code: share only with the node owner, not in reports or issues."
                    );
                } else if matches!(
                    command,
                    Command::Requests { .. }
                        | Command::Automations { .. }
                        | Command::AutomationPolicies { .. }
                        | Command::AutomationOccurrences { .. }
                        | Command::AutomationSchedules { .. }
                ) && value["success"] == true
                {
                    eprintln!(
                        "Private request/plan report: may contain user text, task inputs and target bindings; do not publish it in reports or issues."
                    );
                }
                if !args.json && matches!(command, Command::InterpreterPolicies { .. }) {
                    if value["success"] == true {
                        if value["result"]["report_type"] == "interpreter_route_preview" {
                            print!("{}", eef::interpreter_routing::render(&value["result"])?);
                        } else if value["result"]["report_type"] == "interpreter_allowance_usage" {
                            print!("{}", eef::interpreter_usage::render(&value["result"])?);
                        } else {
                            print!("{}", eef::interpreter_policy::render(&value["result"])?);
                        }
                    } else if value["report_type"] == "owner_interpreter_route_preview" {
                        println!(
                            "Interpreter routing unavailable. Inspect interpreter-policies show and node diagnostics. No model call was requested."
                        );
                    } else if value["report_type"] == "owner_interpreter_usage" {
                        if value["error_code"] == "coordinator_busy" {
                            println!(
                                "Interpreter usage unavailable while the journal stays busy; run it again. Nothing was changed."
                            );
                        } else {
                            println!(
                                "Interpreter usage unavailable ({}). Nothing was changed.",
                                value["error_code"].as_str().unwrap_or("unconfirmed")
                            );
                        }
                    } else {
                        println!(
                            "Interpreter policy outcome unconfirmed. Inspect policy history and receipt {} before another approval. No automatic retry or model call was requested.",
                            value["command"]["operation_id"]
                                .as_str()
                                .unwrap_or("unavailable")
                        );
                    }
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::VerifyModel { .. }
                        }
                    )
                {
                    print!("{}", eef::model_verification::render(&value));
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::Camera { .. }
                        }
                    )
                {
                    if matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::Camera {
                                command: eefn::camera_setup::Action::Check(_),
                                ..
                            }
                        }
                    ) {
                        print!("{}", eefn::camera_check::render(&value)?);
                    } else if value["success"] == true {
                        print!("{}", eefn::camera_setup::render(&value["result"])?);
                    } else {
                        println!(
                            "Camera setup outcome unconfirmed. Inspect this node with camera show; no automatic retry, permission change, restart or workload was sent."
                        );
                    }
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::SetupModelCheck { .. }
                        }
                    )
                {
                    print!("{}", eef::setup_model_check::render(&value));
                } else if !args.json
                    && matches!(
                        command,
                        Command::Requests {
                            command: eef::request_planning::PlanningAction::StoredResult { .. }
                        }
                    )
                {
                    let Command::Requests {
                        command:
                            eef::request_planning::PlanningAction::StoredResult { id, grant_id },
                    } = command
                    else {
                        unreachable!()
                    };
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
                } else if !args.json
                    && matches!(
                        command,
                        Command::Requests {
                            command: eef::request_planning::PlanningAction::StopStatus { .. }
                        }
                    )
                {
                    let Command::Requests {
                        command: eef::request_planning::PlanningAction::StopStatus { id },
                    } = command
                    else {
                        unreachable!()
                    };
                    print!(
                        "{}",
                        eefn::process_stop_status::render(
                            &value,
                            &eefn::process_stop_status::Command { id: id.clone() },
                            None
                        )?
                    );
                } else if !args.json && matches!(command, Command::Repair { .. }) {
                    print!("{}", eefn::package_repair::render(&value)?);
                } else if !args.json && matches!(command, Command::Doctor { .. }) {
                    print!("{}", eefn::package_health::render(&value));
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::Setup { .. }
                        }
                    )
                {
                    if value["success"] == true {
                        println!(
                            "Node-local commands below must run on the inspected node, not a different local node."
                        );
                        print!("{}", eefn::setup_check::render(&value["result"])?);
                        println!(
                            "From eef, inspect the same model setup with: eef node model-bootstrap-policy --node NODE_ID show (replace NODE_ID with the node ID above; remote changes still require local consent)."
                        );
                    } else {
                        eprintln!(
                            "Node setup observations unconfirmed. No retry, model setup, restart or work was requested."
                        );
                    }
                } else if !args.json && matches!(command, Command::RepairSetup { .. }) {
                    print!("{}", eefn::package_setup::render(&value));
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::RepairSetup { .. }
                        }
                    )
                {
                    if value["success"] == true {
                        print!("{}", eefn::package_setup::policy::render(&value["result"])?);
                    } else {
                        eprintln!(
                            "Node maintenance policy unconfirmed. Inspect before a new save; no client retry or fallback was sent."
                        );
                    }
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::ModelBootstrapPolicy { .. }
                        }
                    )
                {
                    if value["success"] == true {
                        print!("{}", eefn::model_bootstrap::render(&value["result"])?);
                    } else {
                        println!(
                            "Bootstrap preferences unconfirmed. Inspect this node with model-bootstrap-policy show; no retry, download or restart was requested."
                        );
                    }
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::CameraWorkloadSources { .. }
                        }
                    )
                {
                    print!("{}", eefn::camera_sources::render(&value)?);
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::VisionWorkloadSources { .. }
                        }
                    )
                {
                    print!("{}", eefn::vision_sources::render(&value)?);
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::WorkloadSources { .. }
                        }
                    )
                {
                    print!("{}", eefn::workload_sources::render(&value)?);
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::WorkloadPolicy { .. }
                        }
                    )
                {
                    if value["success"] == true {
                        print!("{}", eefn::workload_policy::render(&value["result"])?);
                    } else {
                        println!(
                            "Workload policy outcome unconfirmed. Inspect this exact node with workload-policy show before deciding what to do."
                        );
                    }
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::Python { .. }
                        }
                    )
                {
                    if value["success"] == true {
                        print!("{}", eefn::python_policy::render(&value["result"])?);
                    } else {
                        println!(
                            "Python policy outcome was not confirmed. Inspect this node with python show; no retry, permission change, restart or workload was sent."
                        );
                    }
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::Relay { .. }
                        }
                    )
                {
                    if value["success"] == true {
                        print!("{}", eefn::relay_setup::render(&value["result"])?);
                    } else {
                        println!(
                            "Relay setup outcome was not confirmed. Inspect this node with relay show. No retry, permission change, restart or workload was sent."
                        );
                    }
                } else if !args.json
                    && matches!(
                        command,
                        Command::Node {
                            command: NodeCommand::Permissions { .. }
                        }
                    )
                {
                    if value["success"] == true {
                        print!("{}", eefn::permission_commands::render(&value["result"])?);
                    } else {
                        println!(
                            "Permission outcome was not confirmed. Inspect this node's permissions before deciding what to do. No retry, fallback, restart or workload was sent."
                        );
                    }
                } else if !args.json
                    && matches!(
                        command,
                        Command::Requests {
                            command: eef::request_planning::PlanningAction::Result { .. }
                        }
                    )
                {
                    if let Some(text) = eefn::request_result::render_workload(&value)? {
                        print!("{text}");
                    } else {
                        println!("{}", serde_json::to_string_pretty(&value)?);
                    }
                } else {
                    println!(
                        "{}",
                        if args.json {
                            serde_json::to_string(&value)?
                        } else {
                            serde_json::to_string_pretty(&value)?
                        }
                    );
                }
                if value["success"].as_bool() == Some(false) {
                    bail!(
                        "command did not complete successfully; inspect the result before retrying"
                    )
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
    if args.database == PathBuf::from("data/eef_memory.db") {
        args.database = args
            .config
            .parent()
            .and_then(|p| p.parent())
            .unwrap_or(&install_root)
            .join("data/eef_memory.db");
    }
    let _instance = match eefn::setup::service_instance_lock(&args.config).await? {
        Some(lock) => lock,
        None => {
            if args.open_dashboard && !args.no_ui && cfg!(feature = "dashboard") {
                let config = eef::config::Config::load(Some(&args.config))?;
                if config.bool("web.ui_enabled", true) {
                    eefn::setup::open_page(
                        &config.string("web.host", "127.0.0.1"),
                        config.u64("web.port", 51334) as u16,
                        DASHBOARD_PAGE,
                    );
                }
            }
            return Ok(());
        }
    };
    // Service startup owns first creation; commands other than initialize remain
    // read-only with respect to a missing configuration. Existing bytes win.
    eefn::coordinator_config::initialize(&args.config)?;
    let mut open_dashboard = args.open_dashboard && !args.no_ui && cfg!(feature = "dashboard");
    if let Some(parent) = args
        .database
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        tokio::fs::create_dir_all(parent).await?;
    }
    eefn::startup::renew_tray("eef", &install_root, &args.config);
    let mut handoff = false;
    let mut place = None;
    loop {
        let config = eef::config::Config::load(Some(&args.config))?;
        // Other PCs connect to it: always from the same place, or Windows
        // Firewall asks again after every update.
        if eefn::one_place::wanted(
            &install_root,
            &args.config,
            &config.string("node.host", "0.0.0.0"),
        ) {
            match eefn::one_place::prepare(&install_root, "eef", &executable) {
                Ok(copy) => {
                    place = Some(copy);
                    break;
                }
                Err(error) => tracing::warn!(%error, "eef runs from its own folder"),
            }
        }
        let host = args
            .host
            .clone()
            .unwrap_or_else(|| config.string("web.host", "127.0.0.1"));
        let port = args
            .port
            .unwrap_or_else(|| u16::try_from(config.u64("web.port", 51334)).unwrap_or(51334));
        let runtime = eef::Runtime::initialize(config, &args.database, !args.no_brain).await?;
        let (repair_stop, repair_stopped) = tokio::sync::watch::channel(false);
        let _repair_setup = eefn::package_setup::spawn_until("eef", repair_stopped);
        let listener = eefn::shared_address::bind_for_coordinator(&host, port).await?;
        info!(%host, %port, node_port = runtime.node_server.port(), "eef API listening");
        // Separate secret-free owner discovery from legacy shared-key pairing.
        // A stale advertisement is harmless: clients must confirm its runtime
        // through the owner API before using any observed credential state.
        let local_address = |host: &str, port| -> Option<std::net::SocketAddr> {
            let ip: std::net::IpAddr = host.parse().ok()?;
            let ip = if ip.is_unspecified() {
                if ip.is_ipv4() {
                    std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
                } else {
                    std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
                }
            } else {
                ip
            };
            (ip.is_loopback() && port != 0).then_some(std::net::SocketAddr::new(ip, port))
        };
        if let (Some(owner_address), Some(node_address)) = (
            local_address(&host, listener.local_addr()?.port()),
            local_address(
                &runtime.config.string("node.host", "0.0.0.0"),
                runtime.node_server.port(),
            ),
        ) {
            if let Err(error) = eefn::local_commands::publish_owner_coordinator(
                &eefn::local_commands::OwnerCoordinator {
                    schema_version: 1,
                    owner_address,
                    node_address,
                    runtime_id: runtime.runtime_id().into(),
                },
            ) {
                tracing::warn!(%error,"local coordinator discovery unavailable; owner API remains available");
            }
        }
        if open_dashboard && runtime.config.bool("web.ui_enabled", true) {
            eefn::setup::open_page(&host, port, DASHBOARD_PAGE);
            open_dashboard = false;
        }
        // Clear legacy local pairing advertisements while that transport is disabled;
        // independent node credentials are never published as a shared fallback.
        let local_secret = if runtime.node_server.authentication_policy().allow_legacy {
            std::env::var("EEF_NODE_PSK")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| runtime.config.string("node.psk", ""))
        } else {
            String::new()
        };
        eefn::setup::publish_local(
            runtime.node_server.port(),
            port,
            &format!("eef on {}", eefn::setup::hostname()),
            &local_secret,
            runtime
                .node_server
                .authentication_policy()
                .tls
                .map(|identity| identity.fingerprint())
                .transpose()?
                .as_deref(),
        )?;
        let restart_requested = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let requested = restart_requested.clone();
        let restart = runtime.restart.clone();
        let shutdown_runtime = runtime.clone();
        let result = axum::serve(listener, eef::api::router_with_ui(runtime.clone(), !args.no_ui && runtime.config.bool("web.ui_enabled", true))
            .layer(axum::Extension(eefn::local_peer::OwnPort(port)))
            .into_make_service_with_connect_info::<std::net::SocketAddr>())
        .with_graceful_shutdown(async move {
            tokio::select! { _=eefn::console::interruption()=>{}, _=restart.notified()=>{requested.store(true,std::sync::atomic::Ordering::Relaxed);} }
            let _ = repair_stop.send(true);
            // Stop runners before graceful HTTP draining; an in-flight job must
            // not keep a requested restart waiting for its entire timeout.
            shutdown_runtime.shutdown().await;
        })
        .await;
        runtime.shutdown().await;
        result.context("eef API server failed")?;
        runtime.retire(std::time::Duration::from_secs(5)).await?;
        if !restart_requested.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        if eefn::updater::restart_required(&install_root, eef::VERSION, "eef")? {
            handoff = true;
            break;
        }
    }
    drop(_instance);
    if let Some(place) = place {
        eefn::one_place::start(&place, &executable)?;
    }
    if handoff {
        eefn::updater::handoff_if_selected(&install_root, eef::VERSION, "eef")?;
    }
    Ok(())
}
