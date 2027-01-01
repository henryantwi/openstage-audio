//! Looks for the usual reasons why computers do not find or hear each other.

use std::time::Duration;

use osa_live::{Computer, Desk, Port, adapters, device_id, load_code};
use osa_transport::{DEFAULT_PORT, DISCOVERY_PORT, MIX_PORT, SEND_PORT};

use crate::Result;

pub fn check() -> Result<()> {
    let mut problems = Vec::new();
    println!("This computer: {}", Computer::load()?.name);
    if let Err(err) = device_id() {
        problems.push(format!("Its identity cannot be read: {err}"));
    }
    let code = load_code();
    match &code {
        Ok(Some(_)) => println!("System code: there is one"),
        Ok(None) => problems.push("It has no system code. Run \"osa pair\".".into()),
        Err(err) => problems.push(format!(
            "Its system code cannot be read, so nothing can connect. Run \"osa pair --new\": {err}"
        )),
    }

    println!("\nNetwork connections:");
    let adapters = adapters();
    let real: Vec<_> = adapters
        .iter()
        .filter(|a| !a.address.is_loopback())
        .collect();
    for adapter in &real {
        let kind = if adapter.wireless { "Wi-Fi" } else { "cable" };
        let speed = adapter.speed / 1_000_000;
        let note = match adapter.broadcast() {
            Some(_) => "",
            None => ", on which computers cannot find each other",
        };
        println!("  {} ({kind}, {speed} Mbit/s{note})", adapter.address);
    }
    if real.is_empty() {
        problems.push("It is not connected to any network.".into());
    }

    println!("\nPrograms that run now:");
    for (port, program) in [
        (DEFAULT_PORT, "a DAW with the OpenStage Audio device"),
        (MIX_PORT, "osa-listen"),
        (SEND_PORT, "osa-send"),
    ] {
        let used = Port::open(([0, 0, 0, 0], port).into()).is_err();
        let state = if used { "yes" } else { "no" };
        println!("  {program}: {state}");
    }

    println!("\nWindows firewall:");
    problems.extend(firewall::check());

    let key = code.ok().flatten().map(|code| code.key());
    let mut desk = Desk::open(key)?;
    desk.run(Duration::from_millis(2500), |_| false);
    let me = device_id().unwrap_or(0);
    let found = desk.controller.found();
    let mut names: Vec<_> = found
        .filter(|found| found.device_id != me)
        .map(|found| found.name.clone())
        .collect();
    names.sort_unstable();
    names.dedup();
    let names = if names.is_empty() {
        "none".to_owned()
    } else {
        names.join(", ")
    };
    println!("\nOther computers found: {names}");

    println!();
    for problem in &problems {
        println!("PROBLEM: {problem}");
    }
    if problems.is_empty() {
        println!("No problems found on this computer.");
    }
    Ok(())
}

/// The rules of the Windows firewall, as they are stored in the registry.
#[cfg_attr(not(windows), allow(dead_code))]
mod firewall {
    use super::*;

    const FIRST: u16 = DEFAULT_PORT;
    const LAST: u16 = DISCOVERY_PORT;
    const UDP: &str = "17";

    #[derive(Debug, Default, PartialEq)]
    pub struct Rule {
        allows: bool,
        active: bool,
        incoming: bool,
        protocol: Option<String>,
        ports: Vec<(u16, u16)>,
        /// Whether it is about only some ports, including kinds not known here.
        some_ports: bool,
        program: Option<String>,
        name: String,
    }

    /// Reads a line such as `v2.33|Action=Allow|Active=TRUE|Dir=In|LPort=47800|`.
    pub fn parse(line: &str) -> Rule {
        let mut rule = Rule::default();
        for part in line.split('|') {
            let Some((key, value)) = part.split_once('=') else {
                continue;
            };
            match key {
                "Action" => rule.allows = value == "Allow",
                "Active" => rule.active = value == "TRUE",
                "Dir" => rule.incoming = value == "In",
                "Protocol" => rule.protocol = Some(value.into()),
                "App" => rule.program = Some(value.to_lowercase()),
                "Name" => rule.name = value.into(),
                // Ranges have a key of their own, LPort2_10.
                _ if key.starts_with("LPort") => {
                    rule.some_ports = true;
                    let (first, last) = value.split_once('-').unwrap_or((value, value));
                    if let (Ok(first), Ok(last)) = (first.parse(), last.parse()) {
                        rule.ports.push((first, last));
                    }
                }
                _ => {}
            }
        }
        rule
    }

    impl Rule {
        fn is_for_udp(&self) -> bool {
            let protocol = self.protocol.as_deref();
            self.active && self.incoming && protocol.is_none_or(|protocol| protocol == UDP)
        }

        fn covers(&self, port: u16) -> bool {
            let ports = self.ports.iter();
            !self.some_ports || ports.clone().any(|&(a, b)| (a..=b).contains(&port))
        }

        /// Whether it is about a program that uses OSA's ports.
        fn is_about_us(&self) -> bool {
            let Some(program) = &self.program else {
                return true;
            };
            let file = program.rsplit('\\').next().unwrap_or(program);
            file.starts_with("osa-") || file == "reaper.exe"
        }
    }

    /// Prints what the rules mean, and returns the problems.
    pub fn judge(rules: &[Rule]) -> Vec<String> {
        let mut problems = Vec::new();
        let udp = || rules.iter().filter(|rule| rule.is_for_udp());
        let open = |port| {
            let mut allowing = udp().filter(|r| r.allows && r.program.is_none());
            allowing.any(|rule| rule.some_ports && rule.covers(port))
        };
        if (FIRST..=LAST).all(open) {
            println!("  UDP ports {FIRST} to {LAST} are open");
        } else {
            println!("  UDP ports {FIRST} to {LAST} are not all open");
            problems.push(format!(
                "The Windows firewall may keep other computers out. Run \
                 scripts\\allow-network.ps1 as administrator, which opens UDP ports \
                 {FIRST} to {LAST} for computers on the same network."
            ));
        }
        for rule in udp().filter(|rule| !rule.allows && rule.is_about_us()) {
            if (FIRST..=LAST).any(|port| rule.covers(port)) {
                let program = rule.program.as_deref().unwrap_or("every program");
                problems.push(format!(
                    "The firewall rule \"{}\" blocks {program}, and blocking wins over \
                     allowing. Somebody probably clicked Cancel when Windows asked. Delete \
                     it in \"Windows Defender Firewall with Advanced Security\", under \
                     Inbound Rules.",
                    rule.name
                ));
            }
        }
        problems.dedup();
        problems
    }

    #[cfg(windows)]
    pub fn check() -> Vec<String> {
        use winreg::RegKey;
        use winreg::enums::HKEY_LOCAL_MACHINE;
        use winreg::types::FromRegValue;

        const RULES: &str = r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
        let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(RULES) else {
            println!("  its rules cannot be read");
            return Vec::new();
        };
        let values = key.enum_values().filter_map(|value| value.ok());
        let rules: Vec<_> = values
            .map(|(_, value)| parse(&String::from_reg_value(&value).unwrap_or_default()))
            .collect();
        judge(&rules)
    }

    #[cfg(not(windows))]
    pub fn check() -> Vec<String> {
        println!("  this computer does not run Windows");
        Vec::new()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn firewall_rules_are_understood() {
            let ours = "v2.33|Action=Allow|Active=TRUE|Dir=In|Protocol=17|LPort2_10=47800-47803|RA4=LocalSubnet|Name=OpenStage Audio|";
            let old = "v2.33|Action=Allow|Active=TRUE|Dir=In|Protocol=17|LPort=47800|Name=Old|";
            let blocked = r"v2.33|Action=Block|Active=TRUE|Dir=In|Protocol=17|Profile=Public|App=C:\Program Files\REAPER (x64)\reaper.exe|Name=reaper.exe|";
            let tcp = blocked.replace("Protocol=17", "Protocol=6");
            let other = blocked.replace("reaper.exe", "game.exe");
            let off = blocked.replace("Active=TRUE", "Active=FALSE");
            let problems = |lines: &[&str]| {
                let rules: Vec<_> = lines.iter().map(|line| parse(line)).collect();
                judge(&rules).len()
            };
            assert_eq!(problems(&[ours]), 0);
            assert_eq!(problems(&[ours, &tcp, &other, &off]), 0);
            assert_eq!(problems(&[old]), 1);
            assert_eq!(problems(&[]), 1);
            assert_eq!(problems(&[ours, blocked]), 1);
            assert_eq!(problems(&[blocked]), 2);
            // Allowing another program everything does not help ours.
            let program = r"v2.33|Action=Allow|Active=TRUE|Dir=In|App=C:\x.exe|Name=x|";
            assert_eq!(problems(&[program]), 1);
        }
    }
}
