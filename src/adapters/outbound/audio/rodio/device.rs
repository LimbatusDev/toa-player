use std::sync::Arc;

use rodio::{
    DeviceSinkBuilder, MixerDeviceSink,
    cpal::{
        self,
        traits::{DeviceTrait, HostTrait},
    },
    mixer::{self, Mixer},
};
use toa_core::domain::PlaybackError;

use super::super::spectrum::{Capture, Mix};

pub(super) struct OutputDevice {
    // The sink keeps the device open for as long as the mixer is in use.
    _sink: MixerDeviceSink,
    pub(super) mixer: Mixer,
}

impl OutputDevice {
    pub(super) fn open(name: Option<&str>, capture: Arc<Capture>) -> Result<Self, PlaybackError> {
        let sink = open_sink(name)?;
        let config = sink.config();
        let (mixer, mixed) = mixer::mixer(config.channel_count(), config.sample_rate());
        // Both players feed one tap, after fades, gain, EQ and master volume.
        sink.mixer().add(Mix::new(mixed, capture));
        Ok(Self { _sink: sink, mixer })
    }
}

/// Returns the names of all available audio output devices on the host.
pub fn output_devices() -> Option<Vec<String>> {
    let devices = cpal::default_host().output_devices().ok()?;
    let mut names = Vec::new();
    for device in devices {
        if let Ok(desc) = device.description() {
            let name = desc.name().trim().to_string();
            if !name.is_empty() && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    Some(names)
}

pub(super) fn open_sink(device_name: Option<&str>) -> Result<MixerDeviceSink, PlaybackError> {
    let mut sink = if let Some(name) = device_name {
        // A named switch must not silently route music to another device.
        let device = cpal::default_host()
            .output_devices()
            .map_err(|e| PlaybackError::OpenOutput(e.to_string()))?
            .find(|d| d.description().is_ok_and(|desc| desc.name().trim() == name))
            .ok_or_else(|| PlaybackError::OpenOutput(format!("{name} is unavailable")))?;
        DeviceSinkBuilder::from_device(device).and_then(|builder| builder.open_sink_or_fallback())
    } else {
        DeviceSinkBuilder::open_default_sink()
    }
    .map_err(|e| PlaybackError::OpenOutput(e.to_string()))?;
    sink.log_on_drop(false);
    Ok(sink)
}
