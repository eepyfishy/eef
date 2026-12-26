//! What eefn itself runs for its optional modules: Python, its plugins and the
//! llama.cpp build. They are read when eefn starts and followed while it runs,
//! so installing, enabling, disabling or uninstalling a module needs no
//! restart. Work that already runs keeps what it started with.

use super::*;
use eefn::engine::PythonSide;
use eefn::python::{InterpreterStartup, PluginStartupCounts, PluginStartupFailure, PythonStartup};
use eefn::service::StartupIssue;

const LOOK_EVERY: Duration = Duration::from_secs(2);

/// The settings this runtime started with. Only modules, full access, the
/// bypass and media permissions are followed; other settings wait for a restart.
pub struct Settings {
    pub config: PathBuf,
    pub python: Option<PathBuf>,
    pub command_line_python: Option<PathBuf>,
    pub python_plugins: Vec<PathBuf>,
    pub limits: eefn::python::BridgeLimits,
    pub permissions: NodePolicy,
    pub metadata: eefn::context::NodeMetadata,
    pub camera_detected: bool,
    pub layout: eefn::runtime_layout::RuntimeLayout,
    pub development_root: Option<PathBuf>,
    /// The llama-server used without a module, and whether the owner named it.
    pub llama_binary: PathBuf,
    pub llama_named: bool,
}

/// What the modules ask for now. The parts are loaded again when it changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    bypass: bool,
    python: bool,
    media: bool,
    input: bool,
    interpreter: Option<PathBuf>,
    full_access: Vec<bool>,
    allowed: eefn::engine::MediaPolicy,
}

/// The llama-server to use, and the folders its libraries are in.
pub type Llama = (PathBuf, Vec<PathBuf>);

/// A graphics-card llama.cpp module the person installed wins over the
/// bundled CPU build; without a bundled one, the eef.llamacpp module's.
/// A llama-server named in the config always wins.
pub fn llama(config: &Path, bundled: &Path, named: bool) -> Llama {
    match eefn::modules::installed_llama_server(config) {
        Some(module) if !named && (module.is_gpu() || !bundled.is_file()) => {
            (module.binary, module.library_dirs)
        }
        _ => (bundled.to_path_buf(), Vec::new()),
    }
}

impl Settings {
    /// Fails while the module record cannot be read.
    pub fn wanted(&self) -> Result<Wanted> {
        let state = eefn::modules::State::load(&eefn::modules::State::path_for(&self.config))?;
        let manifests = eefn::modules::catalogue();
        let permits = |id: &str| state.permits(id, &manifests);
        // A core-only eef node has no Python: nothing configured, no
        // EEF_PYTHON, no eef.python module and none bundled. Then Python
        // features are not requested, instead of failing to start one.
        let python = permits("eef.python")
            && python_present(&self.config, &self.python, &self.command_line_python);
        Ok(Wanted {
            bypass: eefn::bypass::enabled(&self.config),
            python,
            media: python && permits("eef.media"),
            input: python && permits("eef.input"),
            interpreter: eefn::modules::installed_python(&self.config),
            full_access: self
                .python_plugins
                .iter()
                .map(|plugin| {
                    let path = resolve_relative(&self.config, plugin);
                    eefn::module_access::plugin_given(&self.config, &path)
                })
                .collect(),
            allowed: self.permissions.media.clone(),
        })
    }

    /// Everything off, for a module record that cannot be read at the start.
    pub fn nothing(&self) -> Wanted {
        Wanted {
            bypass: eefn::bypass::enabled(&self.config),
            python: false,
            media: false,
            input: false,
            interpreter: None,
            full_access: Vec::new(),
            allowed: self.permissions.media.clone(),
        }
    }

    fn llama(&self) -> Llama {
        llama(&self.config, &self.llama_binary, self.llama_named)
    }

    /// Start the interpreter and look at every plugin that is wanted.
    pub async fn load(&self, wanted: &Wanted, dashboard: &NodeService) -> PythonSide {
        // The bypass loads every add-on; what is allowed is still asked each time.
        let media = if wanted.bypass {
            eefn::bypass::open(&self.permissions).media
        } else {
            wanted.allowed.clone()
        };
        let builtin_plugins = [
            (wanted.media && media.microphone, "microphone.py"),
            (wanted.media && media.audio_output, "audio_output.py"),
            (wanted.media && media.tts, "tts.py"),
            (
                wanted.media && media.camera && self.camera_detected,
                "camera.py",
            ),
            (wanted.media && media.screen_capture, "screen_capture.py"),
            (wanted.input && media.input_control, "input_control.py"),
        ];
        let requested_builtins = builtin_plugins
            .iter()
            .filter(|(enabled, _)| *enabled)
            .count();
        let requested = wanted.python
            && python_runtime_requested(
                requested_builtins,
                &self.python_plugins,
                wanted.media && media.camera,
                &self.metadata,
            );
        let mut startup = PythonStartup {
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
                requested: self.python_plugins.len().min(u32::MAX as usize) as u32,
                ..Default::default()
            },
        };
        dashboard.clear_startup_issues(&[
            StartupIssue::PythonRuntimeUnavailable,
            StartupIssue::BuiltinPluginUnavailable,
            StartupIssue::CustomPluginUnavailable,
        ]);
        dashboard.record_python_startup(&startup);
        dashboard.live.lock().unwrap()["python_bridge"] = serde_json::Value::Null;
        let mut side = PythonSide::default();
        // A configured interpreter wins, then EEF_PYTHON, then an installed
        // eef.python module, then the Python bundled with this eef node.
        let executable = python_for_startup(
            &self.config,
            self.python.clone(),
            self.command_line_python.is_some(),
        )
        .or_else(|| {
            std::env::var_os("EEF_PYTHON")
                .is_none()
                .then(|| wanted.interpreter.clone())
                .flatten()
        });
        let configured = PythonRuntime::discover(executable)
            .map(|runtime| runtime.with_limits(self.limits.clone()))
            .transpose();
        if let Ok(Some(selected)) = &configured {
            side.set_check_runtime(Arc::new(selected.clone()));
        }
        if !requested {
            return side;
        }
        let runtime = match configured {
            Ok(Some(runtime)) => match runtime.check_availability().await {
                Ok(()) => {
                    startup.interpreter = InterpreterStartup::Available {};
                    Some(Arc::new(runtime))
                }
                Err(reason) => {
                    startup.interpreter = InterpreterStartup::Failed { reason };
                    None
                }
            },
            Ok(None) => {
                startup.interpreter = InterpreterStartup::NotConfigured {};
                None
            }
            Err(_) => {
                startup.interpreter = InterpreterStartup::InvalidLimits {};
                None
            }
        };
        dashboard.record_python_startup(&startup);
        if let Some(runtime) = runtime {
            side.set_runtime(runtime.clone());
            dashboard.live.lock().unwrap()["python_bridge"] = serde_json::json!(runtime.limits());
            info!(python = %runtime.executable().display(), "Python plugin runtime enabled");
            for (_, filename) in builtin_plugins.iter().filter(|(enabled, _)| *enabled) {
                let load = match self
                    .layout
                    .builtin_plugin(filename, self.development_root.as_deref())
                {
                    Ok(path) => side
                        .add_plugin(runtime.clone(), path)
                        .await
                        .map_err(|error| {
                            let reason = PluginStartupFailure::from_error(&error);
                            (error, reason)
                        }),
                    Err(error) => Err((error, PluginStartupFailure::Lookup {})),
                };
                startup
                    .builtin_plugins
                    .record(load.as_ref().err().map(|(_, reason)| *reason));
                dashboard.record_python_startup(&startup);
                if let Err((error, _)) = load {
                    warn!(plugin = %filename, %error, "built-in plugin unavailable; node core will remain connected");
                    dashboard.record_startup_issue(StartupIssue::BuiltinPluginUnavailable);
                }
            }
            for plugin in &self.python_plugins {
                let path = resolve_relative(&self.config, plugin);
                let load = side
                    .add_custom_plugin(runtime.clone(), path.clone(), &self.config, wanted.bypass)
                    .await;
                startup
                    .custom_plugins
                    .record(load.as_ref().err().map(PluginStartupFailure::from_error));
                dashboard.record_python_startup(&startup);
                if let Err(error) = load {
                    warn!(plugin = %path.display(), %error, "Python plugin not loaded; it runs in the sandbox, and if it needs more: eefn modules allow <plugin>");
                    dashboard.record_startup_issue(StartupIssue::CustomPluginUnavailable);
                }
            }
        } else {
            warn!(
                "Python runtime unavailable; node core will remain connected without Python capabilities"
            );
            dashboard.record_startup_issue(StartupIssue::PythonRuntimeUnavailable);
        }
        startup.complete = true;
        dashboard.record_python_startup(&startup);
        side
    }

    /// Follow the modules until this runtime ends.
    pub async fn follow(
        &self,
        mut seen: Wanted,
        mut llama: Llama,
        engine: &NodeEngine,
        dashboard: &NodeService,
    ) -> Result<()> {
        loop {
            tokio::time::sleep(LOOK_EVERY).await;
            // An unreadable record changes nothing: it may be half written.
            let Ok(mut wanted) = self.wanted() else {
                continue;
            };
            wanted.allowed = engine.media_permissions();
            let build = self.llama();
            let other_build = build != llama;
            if other_build {
                info!(program = %build.0.display(), "llama-server changed; models use it when they load next");
                engine.use_llama(build.0.clone(), build.1.clone());
                eefn::backends::recheck_now();
                llama = build;
            }
            let other_python = wanted != seen;
            if other_python {
                info!("modules changed; loading their parts again");
                let side = self.load(&wanted, dashboard).await;
                engine.replace_python(side);
                seen = wanted;
            }
            if other_python || other_build {
                dashboard.live.lock().unwrap()["capabilities"] =
                    serde_json::json!(engine.capabilities());
                dashboard.offers_changed();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eefn::modules::{Action, Origin, execute};

    fn settings(home: &Path) -> Settings {
        Settings {
            config: home.join("node.json"),
            python: None,
            command_line_python: Some(home.join("python.exe")),
            python_plugins: Vec::new(),
            limits: Default::default(),
            permissions: NodePolicy::default(),
            metadata: Default::default(),
            camera_detected: false,
            layout: eefn::runtime_layout::RuntimeLayout::current().unwrap(),
            development_root: None,
            llama_binary: home.join("bundled").join("llama-server"),
            llama_named: false,
        }
    }

    #[test]
    fn a_module_change_is_seen_without_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings(dir.path());
        let set = |on: bool, id: &str| {
            let id = id.to_owned();
            let action = if on {
                Action::Enable { id }
            } else {
                Action::Disable { id }
            };
            execute(&settings.config, &action, Origin::Local).unwrap();
        };
        // Without a record everything bundled is wanted.
        let first = settings.wanted().unwrap();
        assert!(first.python && first.media && first.input);
        set(true, "eef.python");
        set(true, "eef.input");
        assert_eq!(settings.wanted().unwrap(), first);
        set(false, "eef.input");
        let off = settings.wanted().unwrap();
        assert!(off.media && !off.input);
        assert_ne!(off, first);
        set(true, "eef.input");
        assert_eq!(settings.wanted().unwrap(), first);
        // A record that cannot be read is no reason to unload anything.
        std::fs::write(dir.path().join("modules.json"), b"{").unwrap();
        assert!(settings.wanted().is_err());
        assert!(!settings.nothing().python);
    }

    #[tokio::test]
    async fn the_running_node_drops_a_part_when_its_module_goes_off() {
        let dir = tempfile::tempdir().unwrap();
        let settings = settings(dir.path());
        let service = NodeService::new(settings.config.clone(), "fixture-node".into());
        let engine = NodeEngine::new(false, vec![], dir.path().into()).unwrap();
        let mut side = PythonSide::default();
        side.set_runtime(Arc::new(
            PythonRuntime::discover(Some(dir.path().join("python.exe"))).unwrap(),
        ));
        engine.replace_python(side);
        assert!(engine.python_configured());
        let seen = settings.wanted().unwrap();
        for action in [
            Action::Enable {
                id: "eef.python".into(),
            },
            Action::Disable {
                id: "eef.python".into(),
            },
        ] {
            execute(&settings.config, &action, Origin::Local).unwrap();
        }
        let follow = settings.follow(seen, settings.llama(), &engine, &service);
        let ended = tokio::time::timeout(LOOK_EVERY + Duration::from_secs(1), follow).await;
        assert!(ended.is_err(), "it follows for as long as eefn runs");
        assert!(!engine.python_configured());
    }

    #[test]
    fn a_named_llama_server_stays_whatever_is_installed() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("node.json");
        let name = if cfg!(windows) {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        let version = eefn::modules::catalogue()["eef.llamacpp-vulkan"]
            .version
            .clone();
        let folder = dir.path().join("modules/eef.llamacpp-vulkan").join(version);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(name), "x").unwrap();
        let bundled = dir.path().join("bundled");
        std::fs::write(&bundled, "x").unwrap();
        assert_eq!(llama(&config, &bundled, false).0, bundled);
        let on = Action::Enable {
            id: "eef.llamacpp-vulkan".into(),
        };
        execute(&config, &on, Origin::Local).unwrap();
        assert_eq!(llama(&config, &bundled, false).0, folder.join(name));
        assert_eq!(llama(&config, &bundled, true).0, bundled);
    }
}
