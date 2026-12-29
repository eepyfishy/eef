//! A helper is created suspended, put into its node's job and only then runs.
//! When the node is killed exactly in between, nothing ends that helper: it
//! never runs and keeps its file in use. The next start ends such leftovers.
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
};
use windows_sys::Win32::{
    Foundation::{FILETIME, INVALID_HANDLE_VALUE},
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
            QueryFullProcessImageNameW, TerminateProcess,
        },
    },
};

/// Ends processes of exactly this program that never ran and whose node is
/// gone. Returns how many. Anything unclear stays as it is.
pub fn end_leftovers(program: &Path) -> usize {
    let all = processes();
    end(program, &all, |parent| {
        all.iter().any(|(pid, _)| *pid == parent)
    })
}

fn end(program: &Path, all: &[(u32, u32)], alive: impl Fn(u32) -> bool) -> usize {
    all.iter()
        .filter(|(pid, parent)| !alive(*parent) && end_frozen(*pid, program))
        .count()
}

/// Every process with the one that started it.
fn processes() -> Vec<(u32, u32)> {
    // SAFETY: the snapshot handle is owned below; the entry has its own size.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return vec![];
        }
        let snapshot = OwnedHandle::from_raw_handle(snapshot);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = vec![];
        let mut more = Process32FirstW(snapshot.as_raw_handle(), &mut entry);
        while more != 0 {
            found.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(snapshot.as_raw_handle(), &mut entry);
        }
        found
    }
}

fn end_frozen(pid: u32, program: &Path) -> bool {
    // SAFETY: one owned handle is used for every question and for the end, so
    // a number that Windows gives to another process cannot be mixed up.
    unsafe {
        let process = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
            0,
            pid,
        );
        if process.is_null() {
            return false;
        }
        let process = OwnedHandle::from_raw_handle(process);
        let mut name = vec![0_u16; 32 * 1024];
        let mut length = name.len() as u32;
        if QueryFullProcessImageNameW(process.as_raw_handle(), 0, name.as_mut_ptr(), &mut length)
            == 0
            || !same(&String::from_utf16_lossy(&name[..length as usize]), program)
        {
            return false;
        }
        let mut times = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut times;
        if GetProcessTimes(process.as_raw_handle(), created, exited, kernel, user) == 0 {
            return false;
        }
        let ran = [times[2], times[3]]
            .iter()
            .any(|time| time.dwLowDateTime != 0 || time.dwHighDateTime != 0);
        !ran && TerminateProcess(process.as_raw_handle(), 1) != 0
    }
}

fn same(image: &str, program: &Path) -> bool {
    let program = program.to_string_lossy();
    image.to_lowercase() == program.trim_start_matches(r"\\?\").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::windows::process::CommandExt, process::Command};

    #[test]
    fn only_a_frozen_helper_whose_node_is_gone_ends() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().canonicalize().unwrap();
        let (helper, other) = (folder.join("helper.exe"), folder.join("other.exe"));
        let shell = std::env::var("ComSpec").unwrap();
        for program in [&helper, &other] {
            std::fs::copy(&shell, program).unwrap();
        }
        // CREATE_SUSPENDED | CREATE_NO_WINDOW
        let mut frozen = Command::new(&helper)
            .creation_flags(0x0800_0004)
            .spawn()
            .unwrap();
        // Its node, this test, is there.
        assert_eq!(end_leftovers(&helper), 0);
        let me = [(frozen.id(), std::process::id())];
        assert_eq!(end(&other, &me, |_| false), 0, "another program");
        assert!(frozen.try_wait().unwrap().is_none());
        assert_eq!(end(&helper, &me, |_| false), 1);
        assert_eq!(frozen.wait().unwrap().code(), Some(1));
    }
}
