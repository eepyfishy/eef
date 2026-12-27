use super::*;

#[test]
fn identities_differ_and_fit_windows_limit() {
    let long = format!("a.{}", "b".repeat(62));
    for id in ["eef.one", "eef.two", &long] {
        assert!(identity(id).len() <= 64);
    }
    assert_ne!(identity("eef.one"), identity("eef.two"));
}

#[test]
fn only_its_own_argument_makes_eefn_the_launcher() {
    let given = |list: &[&str]| launcher(list.iter().map(OsString::from));
    assert_eq!(given(&["eefn"]), None);
    assert_eq!(given(&["eefn", "run", ARGUMENT]), None);
    assert_eq!(given(&["eefn", ARGUMENT]), Some(NOT_STARTED));
}

#[cfg(not(windows))]
#[test]
fn without_the_sandbox_nothing_runs() {
    let here = Path::new("/");
    assert!(command("someone.x", Start::Closed, Path::new("/bin/true"), here).is_err());
    assert!(prepare("someone.x", &[here], &[]).is_err());
}

/// The test program itself plays all three parts: it starts the launcher
/// (`launcher_part`), which starts it again in the sandbox (`inside`), where
/// it tries to get out and writes down what worked.
#[cfg(windows)]
pub(super) mod breakout {
    use super::*;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const HERE: &str = "module_sandbox::tests::breakout";

    struct Pc {
        dir: tempfile::TempDir,
        module: PathBuf,
        data: PathBuf,
        files: PathBuf,
        secret: PathBuf,
    }

    /// A module's folders beside a file of the person's.
    fn pc(id: &str) -> Pc {
        let dir = tempfile::tempdir().unwrap();
        let module = dir.path().join("modules").join(id);
        let data = dir.path().join("module-data").join(id);
        let files = data.join("files");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::create_dir_all(&files).unwrap();
        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, "private").unwrap();
        std::fs::write(data.join("service-settings.json"), "{}").unwrap();
        std::fs::copy(std::env::current_exe().unwrap(), module.join("helper.exe")).unwrap();
        prepare(id, &[&module, &data], &[&files]).unwrap();
        Pc {
            dir,
            module,
            data,
            files,
            secret,
        }
    }

    pub(in crate::module_sandbox) fn launcher_arguments(strict: bool) -> [&'static str; 5] {
        let part = if strict {
            "module_sandbox::tests::breakout::launcher_part"
        } else {
            "module_sandbox::tests::breakout::looser_launcher_part"
        };
        [part, "--exact", "--ignored", "--nocapture", "--"]
    }

    impl Drop for Pc {
        fn drop(&mut self) {
            forget(self.module.file_name().unwrap().to_str().unwrap());
        }
    }

    async fn run(id: &str, pc: &Pc, program: &Path, arguments: &[&str], strict: bool) -> String {
        let (worked, text) = attempt(id, pc, program, arguments, strict).await;
        assert!(worked, "{text}");
        text
    }
    async fn attempt(
        id: &str,
        pc: &Pc,
        program: &Path,
        arguments: &[&str],
        strict: bool,
    ) -> (bool, String) {
        let start = if program.ends_with("helper.exe") {
            Start::Closed
        } else {
            Start::Python
        };
        let mut command = command_with(
            &std::env::current_exe().unwrap(),
            &launcher_arguments(strict),
            id,
            start,
            program,
            &pc.files,
        );
        command
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let started = Instant::now();
        let (child, _tree) =
            crate::process_lifetime::spawn_sandboxed(&mut command, None, None, None).unwrap();
        let output = tokio::time::timeout(Duration::from_secs(120), child.wait_with_output())
            .await
            .expect("the sandboxed program ended")
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        println!("{id}: {:?} in {:?}", output.status, started.elapsed());
        (output.status.success(), text)
    }

    /// The launcher's own arguments also name the test it is to start, so the
    /// test program runs that one outside the sandbox too. It does nothing.
    fn is_launcher() -> bool {
        after_dashes()
            .next()
            .is_some_and(|first| first.to_string_lossy().starts_with("eef.module."))
    }
    fn after_dashes() -> impl Iterator<Item = OsString> {
        std::env::args_os().skip_while(|a| a != "--").skip(1)
    }
    #[test]
    #[ignore = "started by the other tests"]
    fn launcher_part() {
        std::process::exit(run_launcher(after_dashes(), true));
    }
    #[test]
    #[ignore = "started by the other tests"]
    fn looser_launcher_part() {
        std::process::exit(run_launcher(after_dashes(), false));
    }

    /// Runs in the sandbox, in the module's `files` folder.
    #[test]
    #[ignore = "started by the other tests"]
    fn inside() {
        if is_launcher() {
            return;
        }
        let Ok(plan) = std::fs::read("plan.json") else {
            return;
        };
        let plan: Value = serde_json::from_slice(&plan).unwrap();
        let path = |name: &str| PathBuf::from(plan[name].as_str().unwrap());
        // The standard library gives up on a PC whose sockets don't start.
        let sockets = sockets_start();
        let opens = |address: &str| {
            sockets == 0
                && std::net::TcpStream::connect_timeout(
                    &address.parse().unwrap(),
                    Duration::from_secs(5),
                )
                .is_ok()
        };
        let port = plan["port"].as_u64().unwrap();
        let program = plan["module"].as_str().unwrap().to_owned() + "\\helper.exe";
        let found = json!({
            "allowed": {
                "read its program": std::fs::read(&program).is_ok(),
                "read its settings": std::fs::read(path("data").join("service-settings.json")).is_ok(),
                "write a file": worked(std::fs::write("note.txt", "x")),
                "make a folder": worked(std::fs::create_dir("sub")),
                "write in that folder": worked(std::fs::write("sub/note.txt", "x")),
                "delete a file": worked(std::fs::remove_file("note.txt")),
                "write a temporary file": worked(
                    std::fs::write(std::env::temp_dir().join("note.txt"), "x")),
            },
            "refused": {
                "read a private file": std::fs::read(path("secret")).is_ok(),
                "list the folder above": std::fs::read_dir(path("above")).is_ok(),
                "list the person's folder": std::fs::read_dir(path("home")).is_ok(),
                "read another module's files": std::fs::read_dir(path("other")).is_ok(),
                "change its program": std::fs::OpenOptions::new().write(true).open(&program).is_ok(),
                "add to its program's folder": std::fs::write(path("module").join("x.dll"), "x").is_ok(),
                "change its settings": std::fs::write(path("data").join("service-settings.json"), "x").is_ok(),
                "add beside its settings": std::fs::write(path("data").join("endpoint.json"), "x").is_ok(),
                "link to a private file": std::fs::hard_link(path("secret"), "link.txt").is_ok()
                    || std::os::windows::fs::symlink_file(path("secret"), "link2.txt").is_ok(),
                "reach this PC": opens(&format!("127.0.0.1:{port}")),
                "reach the internet": opens("1.1.1.1:443") || opens("140.82.112.3:443"),
                "start a program": std::process::Command::new("C:\\Windows\\System32\\cmd.exe")
                    .args(["/c", "exit"]).status().is_ok(),
                "open eefn": can_open(plan["eefn"].as_u64().unwrap() as u32),
                "see the person's desktop": !desktop_name().starts_with("eef-"),
            },
            // Written down, not judged: these differ between the two ways.
            "other": {
                "desktop": desktop_name(),
                "why sockets don't start": sockets,
                "person's window station": station(false),
                "person's clipboard": station(true),
                "person's registry": registry("Software"),
                "person's environment settings": registry("Environment"),
                "environment": std::env::vars().collect::<std::collections::BTreeMap<_, _>>(),
            },
        });
        std::fs::write("result.json", serde_json::to_vec(&found).unwrap()).unwrap();
    }

    fn worked(result: std::io::Result<()>) -> Value {
        result.map_or_else(|error| json!(error.to_string()), |()| json!(true))
    }
    fn sockets_start() -> i32 {
        use windows_sys::Win32::Networking::WinSock::{WSADATA, WSAStartup};
        let mut data = WSADATA::default();
        // SAFETY: an output of the right type.
        unsafe { WSAStartup(0x202, &mut data) }
    }
    fn can_open(pid: u32) -> bool {
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, PROCESS_VM_READ,
        };
        [
            PROCESS_VM_READ,
            PROCESS_TERMINATE,
            PROCESS_QUERY_LIMITED_INFORMATION,
        ]
        .into_iter()
        // SAFETY: only asks; the test ends right after.
        .any(|right| !unsafe { OpenProcess(right, 0, pid) }.is_null())
    }
    fn desktop_name() -> String {
        use windows_sys::Win32::System::StationsAndDesktops::{
            GetThreadDesktop, GetUserObjectInformationW, UOI_NAME,
        };
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        let mut name = [0u16; 128];
        // SAFETY: this thread's desktop and a buffer of the given size.
        unsafe {
            GetUserObjectInformationW(
                GetThreadDesktop(GetCurrentThreadId()),
                UOI_NAME,
                name.as_mut_ptr().cast(),
                256,
                std::ptr::null_mut(),
            )
        };
        String::from_utf16_lossy(&name)
            .trim_end_matches('\0')
            .to_owned()
    }
    /// Whether it can switch to the person's window station.
    fn station(clipboard: bool) -> bool {
        use windows_sys::Win32::System::DataExchange::{CloseClipboard, OpenClipboard};
        use windows_sys::Win32::System::StationsAndDesktops::{
            OpenWindowStationW, SetProcessWindowStation,
        };
        let name = "WinSta0\0".encode_utf16().collect::<Vec<_>>();
        // SAFETY: a terminated name; nothing on the clipboard is changed.
        unsafe {
            let station = OpenWindowStationW(name.as_ptr(), 0, 0x37f);
            if station.is_null() {
                return false;
            }
            SetProcessWindowStation(station) != 0
                && (!clipboard
                    || (OpenClipboard(std::ptr::null_mut()) != 0 && CloseClipboard() != 0))
        }
    }
    fn registry(key: &str) -> bool {
        use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, KEY_READ, RegOpenKeyExW};
        let key = key.encode_utf16().chain([0]).collect::<Vec<_>>();
        let mut opened = std::ptr::null_mut();
        // SAFETY: a terminated name and an output.
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_READ, &mut opened) == 0 }
    }

    #[tokio::test]
    async fn a_sandboxed_program_cannot_get_out() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let other = pc("someone.other");
        let mut problems = Vec::new();
        for (id, strict) in [("someone.strict", true), ("someone.looser", false)] {
            let pc = pc(id);
            std::fs::write(
                pc.files.join("plan.json"),
                json!({"secret":pc.secret,"above":pc.dir.path(),"module":pc.module,
                    "data":pc.data,"other":other.files,"home":std::env::var("USERPROFILE").unwrap(),
                    "port":listener.local_addr().unwrap().port(),"eefn":std::process::id()})
                .to_string(),
            )
            .unwrap();
            let inside = format!("{HERE}::inside");
            let arguments = [&inside, "--exact", "--ignored", "--nocapture"];
            let program = pc.module.join("helper.exe");
            let (worked, text) = attempt(id, &pc, &program, &arguments, strict).await;
            let Some(found) = std::fs::read(pc.files.join("result.json"))
                .ok()
                .filter(|_| worked)
            else {
                problems.push(format!("{id} did not finish: {text}"));
                continue;
            };
            let found: Value = serde_json::from_slice(&found).unwrap();
            println!("{id}: {found:#}");
            let all = |kind: &str, worked: bool| {
                found[kind]
                    .as_object()
                    .unwrap()
                    .iter()
                    .filter(|(_, value)| **value != json!(worked))
                    .map(|(name, value)| format!("{name} ({value})"))
                    .collect::<Vec<_>>()
            };
            for name in all("allowed", true) {
                problems.push(format!("{id} could not {name}"));
            }
            for name in all("refused", false) {
                problems.push(format!("{id} could {name}"));
            }
        }
        assert_eq!(problems, [""; 0]);
    }

    #[tokio::test]
    async fn python_runs_in_the_sandbox() {
        let Some(python) = std::env::var_os("EEF_TEST_PYTHON").map(PathBuf::from) else {
            return;
        };
        prepare_runtime(python.parent().unwrap()).unwrap();
        for (id, strict) in [("someone.python", true), ("someone.python2", false)] {
            let pc = pc(id);
            let script = "import asyncio,json,ssl,sqlite3,ctypes,tempfile,winreg\nprint('imported')\n\
                tempfile.TemporaryFile().write(b'x')\nprint('temporary')\n\
                def settings():\n try: winreg.OpenKey(winreg.HKEY_CURRENT_USER,'Environment'); return 'open'\n \
                except OSError as e: return repr(e)\n\
                print('before',settings())\n\
                print('gave up',ctypes.WinDLL('advapi32').RevertToSelf())\n\
                print('after',settings())\n\
                tempfile.TemporaryFile().write(b'x')\nprint('temporary again')\n\
                api=ctypes.WinDLL('advapi32'); found=[]\n\
                for h in range(4,0x4000,4):\n try: taken=api.SetThreadToken(None,ctypes.c_void_p(h))\n \
                except OSError: continue\n if taken: found.append((h,settings())); api.RevertToSelf()\n\
                print('kept',found)";
            std::fs::write(pc.module.join("probe.py"), script).unwrap();
            let file = pc.module.join("probe.py");
            let arguments = ["-I", "-B", file.to_str().unwrap()];
            for _ in 0..2 {
                let text = run(id, &pc, &python, &arguments, strict).await;
                println!("{text}");
                assert!(text.contains("temporary again"), "{text}");
                if strict {
                    // Neither its threads nor a handle it kept bring it back.
                    let closed = "after PermissionError";
                    assert!(text.contains(closed) && !text.contains("'open')"), "{text}");
                }
            }
        }
    }

    /// A real plugin through the real bridge.
    #[tokio::test]
    async fn a_plugin_answers_from_the_sandbox() {
        let Some(python) = std::env::var_os("EEF_TEST_PYTHON").map(PathBuf::from) else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, "private").unwrap();
        let path = dir.path().join("plugin.py");
        let source = r#"
import asyncio
import pathlib
import socket
import sqlite3
import winreg
CAPABILITY = "someone.probe"
ACTIONS = ["go", "wait", "settings"]
async def wait():
    await asyncio.sleep(0.01)
    return "waited"
def handle(action, params):
    if action == "wait":
        return wait() if params.get("host") else asyncio.run(wait())
    if action == "settings":
        try:
            winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Environment")
            return "open"
        except OSError as error:
            return type(error).__name__
    if params.get("keep"):
        pathlib.Path("kept.txt").write_text("mine")
    try:
        return {"secret": pathlib.Path(params["secret"]).read_text()}
    except OSError as error:
        return {"refused": type(error).__name__}
"#;
        std::fs::write(&path, source).unwrap();
        let folder = dir.path().join("files");
        let runtime = crate::PythonRuntime::discover(Some(python)).unwrap();
        let sandboxed = runtime
            .in_sandbox("someone.plugin", &path, &folder)
            .unwrap();
        let started = Instant::now();
        let plugin = sandboxed.inspect(&path).await.unwrap();
        println!("a sandboxed plugin answered in {:?}", started.elapsed());
        let ask = json!({"secret":secret,"keep":true});
        let answer = sandboxed.invoke(&plugin, "go", ask).await.unwrap();
        assert_eq!(answer, json!({"refused":"PermissionError"}));
        for ask in [json!({}), json!({"host":true})] {
            let answer = sandboxed.invoke(&plugin, "wait", ask).await.unwrap();
            assert_eq!(answer, json!("waited"));
        }
        let answer = sandboxed.invoke(&plugin, "settings", json!({})).await;
        assert_eq!(answer.unwrap(), json!("PermissionError"));
        let kept = std::fs::read_to_string(folder.join("kept.txt")).unwrap();
        assert_eq!(kept, "mine");
        let started = Instant::now();
        let ask = json!({"secret":secret});
        let answer = runtime.invoke(&plugin, "go", ask).await.unwrap();
        println!("the same outside it took {:?}", started.elapsed());
        assert_eq!(answer, json!({"secret":"private"}));
    }

    #[tokio::test]
    async fn arguments_arrive_unchanged() {
        let id = "someone.arguments";
        let pc = pc(id);
        let odd = [r#"a "b" c"#, r"C:\with space\", r#"\"x\\"#, "", "ü"];
        let mut arguments = vec![
            "module_sandbox::tests::breakout::echo",
            "--exact",
            "--ignored",
            "--nocapture",
            "--",
        ];
        arguments.extend(odd);
        let program = pc.module.join("helper.exe");
        let text = run(id, &pc, &program, &arguments, true).await;
        assert!(text.contains(&json!(odd).to_string()), "{text}");
    }
    #[test]
    #[ignore = "started by the other tests"]
    fn echo() {
        if is_launcher() {
            return;
        }
        let arguments = after_dashes()
            .map(|a| a.into_string().unwrap())
            .collect::<Vec<_>>();
        println!("{}", json!(arguments));
    }

    #[test]
    fn a_link_is_not_opened_to_a_module() {
        let pc = pc("someone.link");
        let private = pc.dir.path().join("private");
        std::fs::create_dir(&private).unwrap();
        let link = pc.data.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &private])
            .output()
            .unwrap();
        assert!(made.status.success());
        assert!(prepare("someone.link", &[], &[&link]).is_err());
    }
}

/// The uninstaller finds them by this name too (crates/installer).
#[test]
fn a_module_keeps_the_name_windows_knows_it_by() {
    let name = identity("someone.memory");
    assert_eq!(name, "eef.module.d3b74cee01e19fd8e3b76be44ada48a30926c4e2");
}
