//! Whether Windows Firewall blocks a program for other PCs. It only reads:
//! every user may read the rules, and changing them needs an administrator.
use std::path::Path;

const RULES: &str =
    r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
/// The three kinds of networks: as a rule names them and as the policy does.
#[cfg(any(windows, test))]
const PROFILES: [(&str, &str); 3] = [
    ("Domain", "DomainProfile"),
    ("Private", "StandardProfile"),
    ("Public", "PublicProfile"),
];
#[cfg(windows)]
const PROTOCOL_TCP: &str = "6";

/// Whether this rule keeps other PCs from `program` on a network whose
/// firewall is on. A closed question of Windows leaves such a rule behind, and
/// it wins over any rule that allows the program.
#[cfg(any(windows, test))]
fn blocks(rule: &str, program: &str, protocol: &str, on: &[&str]) -> bool {
    let fields = || rule.split('|').filter_map(|field| field.split_once('='));
    let is = |name: &str, value: &str| {
        fields().any(|(n, v)| n.eq_ignore_ascii_case(name) && v.eq_ignore_ascii_case(value))
    };
    let none_or = |name: &str, good: &dyn Fn(&str) -> bool| {
        let mut named = fields().filter(|(n, _)| n.eq_ignore_ascii_case(name));
        match named.next() {
            Some((_, first)) => good(first) || named.any(|(_, v)| good(v)),
            None => true,
        }
    };
    is("Action", "Block")
        && is("Active", "TRUE")
        && is("Dir", "In")
        && is("App", program)
        && none_or("Protocol", &|p| p == protocol)
        && !on.is_empty()
        && none_or("Profile", &|p| {
            on.iter().any(|on| on.eq_ignore_ascii_case(p))
        })
}

/// Whether Windows Firewall keeps other PCs from connecting to `program`. Not
/// known counts as no.
#[cfg(windows)]
pub fn blocks_tcp(program: &Path) -> bool {
    let policy = RULES.trim_end_matches("\\FirewallRules");
    let on = PROFILES.iter().filter(|(_, folder)| {
        registry::number(&format!(r"{policy}\{folder}"), "EnableFirewall") != Some(0)
    });
    let on = on.map(|(name, _)| *name).collect::<Vec<_>>();
    let Some(program) = program.to_str() else {
        return false;
    };
    let program = program.strip_prefix(r"\\?\").unwrap_or(program);
    registry::any_text(RULES, |rule| blocks(rule, program, PROTOCOL_TCP, &on))
}

#[cfg(not(windows))]
pub fn blocks_tcp(_program: &Path) -> bool {
    let _ = RULES;
    false
}

/// The answer for the running program, looked up at most twice a minute.
pub fn blocks_this_program() -> bool {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static LAST: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((at, answer)) = *last
        && at.elapsed() < Duration::from_secs(30)
    {
        return answer;
    }
    let answer = std::env::current_exe().is_ok_and(|program| blocks_tcp(&program));
    *last = Some((Instant::now(), answer));
    answer
}

#[cfg(windows)]
mod registry {
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RRF_RT_REG_DWORD, RegCloseKey, RegEnumValueW,
        RegGetValueW, RegOpenKeyExW,
    };
    const MAX_VALUES: u32 = 50_000;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    pub fn number(key: &str, name: &str) -> Option<u32> {
        let (key, name, mut value, mut size) = (wide(key), wide(name), 0_u32, 4_u32);
        // SAFETY: both names end in 0, and `value` has the size that is given.
        let result = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                (&raw mut value).cast(),
                &mut size,
            )
        };
        (result == 0).then_some(value)
    }

    /// Whether `found` says yes to one of the texts in a key.
    pub fn any_text(key: &str, found: impl Fn(&str) -> bool) -> bool {
        let (key, mut open): (_, HKEY) = (wide(key), std::ptr::null_mut());
        // SAFETY: the name ends in 0; the key is closed below.
        if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, key.as_ptr(), 0, KEY_READ, &mut open) } != 0 {
            return false;
        }
        let (mut name, mut data) = (vec![0_u16; 16_384], vec![0_u16; 32_768]);
        let mut answer = false;
        for index in 0..MAX_VALUES {
            let (mut name_length, mut kind) = (name.len() as u32, 0_u32);
            let mut size = (data.len() * 2) as u32;
            // SAFETY: every length is that of its own buffer.
            let result = unsafe {
                RegEnumValueW(
                    open,
                    index,
                    name.as_mut_ptr(),
                    &mut name_length,
                    std::ptr::null_mut(),
                    &mut kind,
                    data.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            // A value too long for the buffer is not one of eef's rules.
            const TOO_LONG: u32 = 234;
            match result {
                0 => {}
                TOO_LONG => continue,
                _ => break,
            }
            let text = String::from_utf16_lossy(&data[..size as usize / 2]);
            if kind == REG_SZ && found(text.trim_end_matches('\0')) {
                answer = true;
                break;
            }
        }
        // SAFETY: opened above and not used again.
        unsafe { RegCloseKey(open) };
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_question_blocks_and_an_answered_one_does_not() {
        let eef = r"C:\eef\module-programs\eef\eef.exe";
        let rule = |action: &str, more: &str| {
            format!(
                r"v2.10|Action={action}|Active=TRUE|Dir=In|Protocol=6|{more}App=c:\eef\Module-Programs\eef\eef.exe|Name=eef.exe|"
            )
        };
        let all = PROFILES.map(|(name, _)| name);
        let public = rule("Block", "Profile=Private|Profile=Public|");
        assert!(blocks(&public, eef, "6", &all));
        assert!(blocks(&public, eef, "6", &["Public"]));
        assert!(blocks(&rule("Block", ""), eef, "6", &["Private"]));
        assert!(!blocks(&public, eef, "6", &["Domain"]));
        assert!(!blocks(&public, eef, "6", &[]), "the firewall is off");
        assert!(!blocks(&public, eef, "17", &all));
        assert!(!blocks(&public, r"C:\other\eef.exe", "6", &all));
        assert!(!blocks(&rule("Allow", ""), eef, "6", &all));
        let off = public.replace("Active=TRUE", "Active=FALSE");
        assert!(!blocks(&off, eef, "6", &all));
        assert!(!blocks(
            &public.replace("Dir=In", "Dir=Out"),
            eef,
            "6",
            &all
        ));
        assert!(!blocks("", eef, "6", &all));
    }

    #[cfg(windows)]
    #[test]
    fn reads_the_real_rules_without_an_administrator() {
        assert!(registry::any_text(RULES, |rule| rule.contains("|App=")));
        assert!(!blocks_tcp(Path::new(r"C:\no such folder\nothing.exe")));
    }
}
