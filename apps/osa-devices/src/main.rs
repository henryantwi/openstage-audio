//! Lists every audio device the operating system reports, with the stream
//! configurations each one supports.
//!
//! Everything printed comes from the driver or the OS. Nothing about the WING's
//! channel count is assumed.

use std::process::ExitCode;

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{SupportedBufferSize, SupportedStreamConfigRange};

const TARGET_RATE: u32 = 48_000;
const WASAPI: &str = "WASAPI";

fn main() -> ExitCode {
    println!("OpenStage Audio - device report\n");

    print_asio_drivers();

    let mut wings = Vec::new();
    let mut failed = false;

    for host_id in cpal::available_hosts() {
        println!("== {} ==", host_id.name());
        let shared_mode = host_id.name() == WASAPI;
        if shared_mode {
            println!("  Shows the format Windows is set to use, not the hardware's limits.");
        }
        let devices = match cpal::host_from_id(host_id).and_then(|host| host.devices()) {
            Ok(devices) => devices,
            Err(err) => {
                println!("  could not list devices: {err}\n");
                failed = true;
                continue;
            }
        };

        let mut count = 0;
        for device in devices {
            count += 1;
            let name = match device.description() {
                Ok(description) => description.name().to_owned(),
                Err(err) => format!("<name unavailable: {err}>"),
            };
            println!("\n  {name}");

            let inputs = collect_configs(device.supported_input_configs());
            let outputs = collect_configs(device.supported_output_configs());
            print_configs("input", &inputs);
            if shared_mode && outputs.as_ref().is_ok_and(|configs| !configs.is_empty()) {
                // Windows converts playback to almost any format, so CPAL's list
                // says nothing about the device. Only the current format does.
                match device.default_output_config() {
                    Ok(c) => println!(
                        "    output:\n      {} ch, {} Hz, {} (current Windows format)",
                        c.channels(),
                        c.sample_rate(),
                        c.sample_format()
                    ),
                    Err(err) => println!("    output: could not read ({err})"),
                }
            } else {
                print_configs("output", &outputs);
            }

            if is_wing(&name) {
                let channels = inputs.as_deref().ok().and_then(max_channels_at_target);
                wings.push((host_id.name(), name, channels));
            }
        }
        if count == 0 {
            println!("  no devices");
        }
        println!();
    }

    print_wing_summary(&wings);

    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn collect_configs<I>(
    configs: Result<I, cpal::Error>,
) -> Result<Vec<SupportedStreamConfigRange>, cpal::Error>
where
    I: Iterator<Item = SupportedStreamConfigRange>,
{
    configs.map(Iterator::collect)
}

fn print_configs(label: &str, configs: &Result<Vec<SupportedStreamConfigRange>, cpal::Error>) {
    match configs {
        Ok(configs) if configs.is_empty() => println!("    {label}: none"),
        Ok(configs) => {
            println!("    {label}:");
            for line in summarize(configs) {
                println!("      {line}");
            }
        }
        Err(err) => println!("    {label}: could not read ({err})"),
    }
}

/// Describes configurations briefly: sample formats are merged, and so are runs of
/// channel counts, because ASIO devices offer every count up to their maximum.
fn summarize(configs: &[SupportedStreamConfigRange]) -> Vec<String> {
    // Channel count, rate and buffer, sample formats
    let mut merged: Vec<(u16, String, Vec<String>)> = Vec::new();
    for config in configs {
        let (min, max) = (config.min_sample_rate(), config.max_sample_rate());
        let rate = if min == max {
            format!("{min} Hz")
        } else {
            format!("{min}-{max} Hz")
        };
        let buffer = match config.buffer_size() {
            SupportedBufferSize::Range { min, max } if min == max => format!("{min}-frame buffer"),
            SupportedBufferSize::Range { min, max } => format!("{min}-{max} frame buffer"),
            SupportedBufferSize::Unknown => "buffer size not reported".to_owned(),
        };
        let channels = config.channels();
        let details = format!("{rate}, {buffer}");
        let format = config.sample_format().to_string();
        match merged
            .iter_mut()
            .find(|(c, d, _)| *c == channels && *d == details)
        {
            Some((_, _, formats)) => formats.push(format),
            None => merged.push((channels, details, vec![format])),
        }
    }

    // First and last channel count, rate and buffer, sample formats
    let mut runs: Vec<(u16, u16, String, Vec<String>)> = Vec::new();
    for (channels, details, formats) in merged {
        match runs
            .iter_mut()
            .find(|(_, last, d, f)| *last + 1 == channels && *d == details && *f == formats)
        {
            Some((_, last, _, _)) => *last = channels,
            None => runs.push((channels, channels, details, formats)),
        }
    }
    runs.into_iter()
        .map(|(first, last, details, formats)| {
            let channels = if first == last {
                format!("{first} ch")
            } else {
                format!("{first} to {last} ch")
            };
            format!("{channels}, {details}: {}", formats.join(", "))
        })
        .collect()
}

/// Largest channel count offered by a configuration that includes 48 kHz.
fn max_channels_at_target(configs: &[SupportedStreamConfigRange]) -> Option<u16> {
    configs
        .iter()
        .filter(|c| (c.min_sample_rate()..=c.max_sample_rate()).contains(&TARGET_RATE))
        .map(SupportedStreamConfigRange::channels)
        .max()
}

/// Matches "WING" as a whole word, so names like "Swingline" are ignored.
fn is_wing(name: &str) -> bool {
    name.split(|c: char| !c.is_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("wing"))
}

fn print_wing_summary(wings: &[(&str, String, Option<u16>)]) {
    println!("== WING ==");
    if wings.is_empty() {
        println!("  not found (no device has WING in its name)");
    }
    for (host, name, channels) in wings {
        match channels {
            Some(n) if *host == WASAPI => {
                println!("  {name} via {host}: Windows is set to {n} input channels at 48 kHz");
            }
            Some(n) => println!("  {name} via {host}: up to {n} input channels at 48 kHz"),
            None => println!("  {name} via {host}: no 48 kHz input configuration reported"),
        }
    }
}

/// Lists installed ASIO drivers from the registry. This needs no ASIO SDK, but
/// it only shows that a driver is installed, not how many channels it has.
#[cfg(windows)]
fn print_asio_drivers() {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    println!("== Installed ASIO drivers ==");
    match RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey("SOFTWARE\\ASIO") {
        Ok(key) => {
            let names: Vec<String> = key.enum_keys().flatten().collect();
            if names.is_empty() {
                println!("  none");
            }
            for name in &names {
                println!("  {name}");
            }
            if !names.is_empty() && !cfg!(feature = "asio") {
                println!("  (rebuild with --features asio to read their channel counts)");
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => println!("  none"),
        Err(err) => println!("  could not read the registry: {err}"),
    }
    println!();
}

#[cfg(not(windows))]
fn print_asio_drivers() {}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::SampleFormat;

    fn config(channels: u16, min: u32, max: u32) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(
            channels,
            min,
            max,
            SupportedBufferSize::Unknown,
            SampleFormat::I32,
        )
    }

    #[test]
    fn wing_is_matched_as_a_whole_word() {
        assert!(is_wing("Behringer WING"));
        assert!(is_wing("Line (WING-USB Audio)"));
        assert!(!is_wing("Swingline Speakers"));
        assert!(!is_wing("Speakers (Realtek(R) Audio)"));
    }

    #[test]
    fn summary_merges_formats_but_keeps_rates_apart() {
        let mut other_format = config(4, 48_000, 48_000);
        other_format = SupportedStreamConfigRange::new(
            other_format.channels(),
            other_format.min_sample_rate(),
            other_format.max_sample_rate(),
            SupportedBufferSize::Unknown,
            SampleFormat::F32,
        );
        let lines = summarize(&[
            config(4, 44_100, 44_100),
            config(4, 48_000, 48_000),
            other_format,
        ]);
        assert_eq!(
            lines,
            [
                "4 ch, 44100 Hz, buffer size not reported: i32",
                "4 ch, 48000 Hz, buffer size not reported: i32, f32",
            ]
        );
    }

    #[test]
    fn summary_merges_runs_of_channel_counts() {
        let mut configs = Vec::new();
        for channels in 1..=48 {
            configs.push(config(channels, 44_100, 44_100));
            configs.push(config(channels, 48_000, 48_000));
        }
        assert_eq!(
            summarize(&configs),
            [
                "1 to 48 ch, 44100 Hz, buffer size not reported: i32",
                "1 to 48 ch, 48000 Hz, buffer size not reported: i32",
            ]
        );
    }

    #[test]
    fn channel_count_only_considers_48k_configs() {
        let configs = [
            config(2, 48_000, 48_000),
            config(32, 44_100, 96_000),
            config(48, 44_100, 44_100),
        ];
        assert_eq!(max_channels_at_target(&configs), Some(32));
        assert_eq!(max_channels_at_target(&configs[2..]), None);
        assert_eq!(max_channels_at_target(&[]), None);
    }
}
