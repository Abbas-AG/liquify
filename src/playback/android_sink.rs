//! Android: librespot's audio output (Spotify Premium) through Liquify's own rodio and
//! cpal, which play to AAudio. librespot's rodio backend is built on an older cpal that
//! needs Oboe (C++) on Android; this keeps one audio stack, the one local files play on.
//! It works the way librespot's rodio sink does: samples go to a rodio player in short
//! buffers, and writing waits while enough are queued, so playback paces librespot.

use librespot_playback::audio_backend::{Sink, SinkError, SinkResult};
use librespot_playback::convert::Converter;
use librespot_playback::decoder::AudioPacket;
use librespot_playback::{NUM_CHANNELS, SAMPLE_RATE};
use rodio::buffer::SamplesBuffer;
use rodio::{DeviceSinkBuilder, MixerDeviceSink, Player};
use std::num::NonZero;
use std::time::Duration;

/// Buffers allowed in the queue before a write waits (librespot's rodio sink: 26).
const QUEUED: usize = 26;

#[derive(Default)]
pub struct AndroidSink {
    /// The device output and the player on it, opened at the first start.
    out: Option<(MixerDeviceSink, Player)>,
}

impl AndroidSink {
    pub fn new() -> Self {
        Self::default()
    }

    fn open(&mut self) -> SinkResult<&Player> {
        if self.out.is_none() {
            let rate = NonZero::new(SAMPLE_RATE).expect("librespot's sample rate");
            let mut device = DeviceSinkBuilder::from_default_device()
                .and_then(|b| b.with_sample_rate(rate).open_sink_or_fallback())
                .map_err(|e| SinkError::NotConnected(e.to_string()))?;
            device.log_on_drop(false);
            let player = Player::connect_new(device.mixer());
            self.out = Some((device, player));
        }
        Ok(&self.out.as_ref().expect("opened above").1)
    }
}

impl Sink for AndroidSink {
    fn start(&mut self) -> SinkResult<()> {
        self.open()?.play();
        Ok(())
    }

    fn stop(&mut self) -> SinkResult<()> {
        if let Some((_, player)) = &self.out {
            player.sleep_until_end();
            player.pause();
        }
        Ok(())
    }

    fn write(&mut self, packet: AudioPacket, converter: &mut Converter) -> SinkResult<()> {
        let samples = packet.samples().map_err(|e| SinkError::OnWrite(e.to_string()))?;
        let data = converter.f64_to_f32(samples);
        let player = self.open()?;
        player.set_volume(super::output::loud());
        let channels = NonZero::new(u16::from(NUM_CHANNELS)).expect("librespot's channel count");
        let rate = NonZero::new(SAMPLE_RATE).expect("librespot's sample rate");
        player.append(SamplesBuffer::new(channels, rate, data));
        while player.len() > QUEUED {
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}
