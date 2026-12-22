//! eef node library.
//!
//! The wire format is byte-compatible with the Python 0.1 implementation:
//! newline-framed JSON encrypted with AES-256-GCM and the same HKDF inputs.

pub mod adapters;
pub mod api;
mod artifact_transfer;
pub mod assistant_slot;
#[path = "../../../shared/atomic_file.rs"]
pub mod atomic_file;
pub mod audio_submission;
pub mod authentication;
pub mod automation;
pub mod automation_occurrence;
pub mod automation_policy;
pub mod backends;
pub mod backup;
pub mod bundle_selection;
pub mod bypass;
pub mod camera_check;
pub mod camera_setup;
pub mod camera_sources;
pub mod camera_submission;
mod capture_ownership;
pub mod chat;
pub mod client;
pub mod conditional_pipeline;
pub mod connect_helper;
pub mod connection_commands;
pub mod console;
pub mod context;
#[path = "../../../shared/coordinator_config.rs"]
pub mod coordinator_config;
pub mod coordinator_epoch;
pub mod credential_pairing;
pub mod crypto;
pub mod custom_models;
pub mod dashboard;
pub mod displays;
pub mod disruptive;
mod download_receipts;
pub mod engine;
pub mod enrollment;
pub mod execution_boundary;
pub mod firmware;
mod generation_payload;
pub mod gguf;
pub mod gpu_sensors;
pub mod grant_time;
pub mod grants;
pub mod inference_budget;
mod installed_selection;
pub mod interpretation;
pub mod interpreter_command;
pub mod interpreter_policy;
pub mod interpreter_recovery;
pub mod interpreter_recovery_command;
pub mod interpreter_sampling;
pub mod interpreter_service;
mod interpreter_serving;
pub mod interpreter_task;
pub mod invites;
pub mod job_accounting;
pub mod job_commands;
pub mod lan_discovery;
pub mod listening;
pub mod live_output;
pub mod local_activity;
pub mod local_commands;
pub mod local_enrollment;
pub mod local_peer;
pub mod local_setup;
pub mod microphone_submission;
pub mod model_activation;
pub mod model_bootstrap;
pub mod model_cli;
pub mod model_downloads;
pub mod model_lifecycle;
pub mod model_lifecycle_policy;
pub mod model_manager;
pub mod model_manifest;
pub mod model_memory;
pub mod model_metadata;
mod model_response;
pub mod model_selection;
pub mod model_server;
pub mod model_setup;
pub mod model_state;
pub mod model_verification;
pub mod module_access;
pub mod module_apis;
pub mod module_index;
pub mod module_pages;
pub mod module_sandbox;
pub mod module_services;
pub mod module_storage;
pub mod modules;
pub mod network;
mod network_interpretation;
pub mod network_sound;
pub mod notifications;
pub mod package_health;
pub mod package_repair;
pub mod package_setup;
#[path = "../../../shared/package_use.rs"]
pub mod package_use;
pub mod panic_report;
pub mod peer;
pub mod permission_commands;
pub mod pipeline;
pub mod pipeline_progress;
mod pipeline_runtime;
pub mod principal;
mod process_cpu;
mod process_lifetime;
pub mod process_stop;
pub mod process_stop_status;
pub mod profile_presets;
pub mod profile_suggest;
pub mod protocol;
pub mod python;
pub mod python_policy;
pub mod registration;
pub mod relay_setup;
pub mod release_signing;
pub mod remote_requests;
mod repair_receipts;
pub mod repair_sources;
pub mod request_abandon;
pub mod request_drafts;
pub mod request_execution;
pub mod request_input;
pub mod request_intent;
pub mod request_interpretation;
pub mod request_limits;
pub mod request_planning;
pub mod request_preparation;
pub mod request_preview;
pub mod request_receipt;
pub mod request_recovery;
pub mod request_resolution;
pub mod request_response;
pub mod request_result;
pub mod request_stop_receipt;
pub mod request_stored_result;
pub mod request_submission;
pub mod runtime_layout;
pub mod saved_input;
pub mod server;
pub mod service;
mod session_output;
#[cfg(test)]
mod settings_storage_tests;
pub mod setup;
pub mod setup_check;
#[path = "../../../shared/setup_journal_format.rs"]
#[allow(dead_code)] // The installer writes; applications only inspect the same format.
pub(crate) mod setup_journal_format;
#[path = "../../../shared/setup_state.rs"]
pub mod setup_state;
pub mod startup;
#[path = "../../../shared/startup_link.rs"]
#[allow(dead_code)] // The tray and setup use the rest; the sign-in switch writes links.
mod startup_link;
pub mod submission;
pub mod tls;
pub mod updater;
pub mod vision_result_inspection;
pub mod vision_sources;
pub mod vision_submission;
mod workload_events;
pub mod workload_inspection;
pub mod workload_leases;
pub mod workload_network;
pub mod workload_policy;
mod workload_readiness;
pub mod workload_result;
mod workload_runtime;
pub mod workload_sources;
pub mod workload_stop_exit;
pub mod workload_uncertain_result;
pub mod workload_vision_network;

pub use client::{
    CoordinatorEndpoint, NodeClient, NodeClientConfig, SelectedModel, current_load,
    discover_models, installed_ollama_models, system_specs,
};
pub use crypto::{CryptoError, NodeCrypto, derive_key};
pub use dashboard::NodeDashboard;
pub use engine::{CAPABILITIES, NodeEngine, NodePolicy};
pub use model_server::{ModelServer, ModelSlot};
pub use protocol::PROTOCOL_VERSION;
pub use python::{PythonPlugin, PythonRuntime};
pub use server::{DEFAULT_PORT, NodeEvent, NodeOfflineError, NodeServer};
pub use service::NodeService;
pub use startup::{StartupStatus, set_startup, startup_status};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
