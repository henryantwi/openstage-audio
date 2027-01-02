//! The rules of the Windows firewall, as they are stored in the registry.

use osa_transport::{DEFAULT_PORT, DISCOVERY_PORT};

const FIRST: u16 = DEFAULT_PORT;
const LAST: u16 = DISCOVERY_PORT;
const UDP: &str = "17";
/// How the files of our programs, and of those that use our device, start.
const PROGRAMS: [&str; 20] = [
    "osa-",
    "osa.exe",
    "reaper",
    "ableton live",
    "adobe audition",
    "ardour",
    "bitwig",
    "cakewalk",
    "cubase",
    "digital performer",
    "fl.exe",
    "fl64",
    "mixbus",
    "nuendo",
    "obs64",
    "protools",
    "reason",
    "samplitude",
    "studio one",
    "waveform",
];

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
    /// The kinds of networks that it is for, such as `Public`. Empty means all.
    networks: Vec<String>,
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
            "Profile" => rule.networks.push(value.to_lowercase()),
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
        PROGRAMS.iter().any(|start| file.starts_with(start))
    }
}

/// What the rules mean for OSA.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Verdict {
    /// Whether all ports are open, or None if nobody can tell.
    pub open: Option<bool>,
    pub problems: Vec<String>,
}

pub fn judge(rules: &[Rule]) -> Verdict {
    let mut problems = Vec::new();
    let udp = || rules.iter().filter(|rule| rule.is_for_udp());
    let open = |port| {
        let mut allowing = udp().filter(|r| r.allows && r.program.is_none());
        allowing.any(|rule| rule.some_ports && rule.covers(port))
    };
    let all_open = (FIRST..=LAST).all(open);
    if !all_open {
        problems.push(format!(
            "The Windows firewall may keep other computers out. Run the OpenStage Audio \
             installer, or allow-network.ps1 as administrator. Both open UDP ports \
             {FIRST} to {LAST} for computers on the same network."
        ));
    }
    for rule in udp().filter(|rule| !rule.allows && rule.is_about_us()) {
        if (FIRST..=LAST).any(|port| rule.covers(port)) {
            let mut program = rule
                .program
                .as_deref()
                .unwrap_or("every program")
                .to_owned();
            // Whether that matters depends on the network that this computer is in now.
            if !rule.networks.is_empty() && rule.networks.len() < 3 {
                program += &format!(" on {} networks", rule.networks.join(" and "));
            }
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
    Verdict {
        open: Some(all_open),
        problems,
    }
}

#[cfg(windows)]
pub fn check() -> Verdict {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::types::FromRegValue;

    const RULES: &str =
        r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";
    let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(RULES) else {
        return Verdict::default();
    };
    let values = key.enum_values().filter_map(|value| value.ok());
    let rules: Vec<_> = values
        .map(|(_, value)| parse(&String::from_reg_value(&value).unwrap_or_default()))
        .collect();
    judge(&rules)
}

#[cfg(not(windows))]
pub fn check() -> Verdict {
    Verdict::default()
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
            judge(&rules).problems.len()
        };
        assert_eq!(problems(&[ours]), 0);
        assert_eq!(problems(&[ours, &tcp, &other, &off]), 0);
        assert_eq!(problems(&[old]), 1);
        assert_eq!(problems(&[]), 1);
        assert_eq!(problems(&[ours, blocked]), 1);
        for name in ["osa.exe", "osa-send.exe", "Cubase14.exe", "FL64.exe"] {
            let blocked = blocked.replace("reaper.exe", name);
            assert_eq!(problems(&[ours, &blocked]), 1, "{name}");
        }
        assert_eq!(problems(&[blocked]), 2);
        // Allowing another program everything does not help ours.
        let program = r"v2.33|Action=Allow|Active=TRUE|Dir=In|App=C:\x.exe|Name=x|";
        assert_eq!(problems(&[program]), 1);
    }
}
