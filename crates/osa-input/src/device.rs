use std::sync::{Arc, OnceLock};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    Device, ErrorKind, SampleFormat, SizedSample, Stream, StreamConfig, SupportedStreamConfig,
};
use osa_recorder::Stats;

use crate::Result;

/// Part of CPAL's message for a resync request. It has no error kind of its own.
const RESYNC: &str = "resynchronization was requested";

/// Whether this program can use an audio system, such as ASIO.
pub fn is_available(host: &str) -> bool {
    let hosts = cpal::available_hosts().into_iter();
    hosts
        .map(|id| id.name())
        .any(|name| name.eq_ignore_ascii_case(host))
}

/// Everything that can be captured, as JSON. Opens each ASIO driver for a moment.
pub fn inputs() -> serde_json::Value {
    let mut devices = Vec::new();
    for id in cpal::available_hosts() {
        let Ok(host) = cpal::host_from_id(id) else {
            continue;
        };
        for device in host.input_devices().into_iter().flatten() {
            let Ok(description) = device.description() else {
                continue;
            };
            let name = description.name();
            // Our own driver has nothing to capture, as it plays what comes from here.
            if name.contains("OpenStage Audio") {
                continue;
            }
            let configs = device.supported_input_configs().into_iter().flatten();
            let channels = configs.map(|config| config.channels()).max();
            devices.extend(channels.map(|channels| {
                serde_json::json!({"name": name, "system": id.name(), "channels": channels})
            }));
        }
    }
    devices.into()
}

/// Finds an input device by any part of its name, or the system's default one.
/// `host` limits the search to one audio system, such as ASIO.
pub fn find_device(host: Option<&str>, name: Option<&str>) -> Result<Device> {
    let hosts: Vec<_> = cpal::available_hosts()
        .into_iter()
        .filter(|id| host.is_none_or(|host| id.name().eq_ignore_ascii_case(host)))
        .collect();
    if hosts.is_empty() {
        return Err("that audio system is not available in this build".into());
    }

    let Some(wanted) = name else {
        let host = match host {
            Some(_) => cpal::host_from_id(hosts[0])?,
            None => cpal::default_host(),
        };
        return host
            .default_input_device()
            .ok_or_else(|| "there is no default input device".into());
    };

    // ASIO is listed before WASAPI, so it wins if a device appears in both.
    let mut others = Vec::new();
    for id in hosts {
        let mut matches = Vec::new();
        for device in cpal::host_from_id(id)?.input_devices()? {
            let name = device.description()?.name().to_owned();
            if name.to_lowercase().contains(&wanted.to_lowercase()) {
                matches.push((name, device));
            } else {
                others.push(format!("{name} ({})", id.name()));
            }
        }
        if matches.len() > 1 {
            let names: Vec<_> = matches.into_iter().map(|(name, _)| name).collect();
            return Err(format!("{wanted:?} matches several devices: {}", names.join(", ")).into());
        }
        if let Some((_, device)) = matches.pop() {
            return Ok(device);
        }
    }
    let others = if others.is_empty() {
        "none".to_owned()
    } else {
        others.join(", ")
    };
    Err(format!("no input device has {wanted:?} in its name. Input devices found: {others}").into())
}

/// A device's name and audio system. The same console can offer far fewer channels
/// through standard Windows audio than through ASIO, so users need to see both.
pub fn describe(device: &Device) -> Result<String> {
    let host = device.id()?.host().name();
    Ok(format!("{} ({host})", device.description()?.name()))
}

/// Picks the most channels available, in the most precise format we can store.
pub fn choose_config(
    device: &Device,
    channels: Option<u16>,
    rate: u32,
) -> Result<SupportedStreamConfig> {
    let preference = |format| match format {
        SampleFormat::I32 => 4,
        SampleFormat::I24 => 3,
        SampleFormat::F32 => 2,
        SampleFormat::I16 => 1,
        _ => 0,
    };
    device
        .supported_input_configs()?
        .filter(|c| preference(c.sample_format()) > 0)
        .filter(|c| channels.is_none_or(|n| c.channels() == n))
        .filter_map(|c| c.try_with_sample_rate(rate))
        .max_by_key(|c| (c.channels(), preference(c.sample_format())))
        .ok_or_else(|| {
            let channels = channels.map_or("".into(), |n| format!("{n} channels at "));
            format!(
                "the device does not offer {channels}{rate} Hz (run osa-devices to see what it offers)"
            )
            .into()
        })
}

/// Starts a device. `push` gets its interleaved samples on the device's own
/// real-time thread, so it must never wait.
///
/// Glitches are counted in `stats`. An error that ends the audio goes to `fatal`.
/// The device stops when the returned stream is dropped.
pub fn listen<T: SizedSample>(
    device: &Device,
    config: StreamConfig,
    stats: &Arc<Stats>,
    fatal: &Arc<OnceLock<cpal::Error>>,
    mut push: impl FnMut(&[T]) + Send + 'static,
) -> Result<Stream> {
    let (stats, fatal) = (Arc::clone(stats), Arc::clone(fatal));
    let stream = device.build_input_stream(
        config,
        move |samples: &[T], _: &cpal::InputCallbackInfo| push(samples),
        move |err: cpal::Error| match err.kind() {
            ErrorKind::Xrun => stats.add_glitch(),
            ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged => {}
            // An ASIO driver lost some audio, but may well carry on. Stopping would
            // turn a hiccup into silence. If it does not carry on, that is noticed.
            ErrorKind::StreamInvalidated if err.to_string().contains(RESYNC) => stats.add_glitch(),
            _ => {
                let _ = fatal.set(err);
            }
        },
        Some(Duration::from_secs(10)),
    )?;
    stream.play()?;
    Ok(stream)
}
