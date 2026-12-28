//! Opus files (.opus, .ogg): Symphonia reads neither, and Liquify listed them but couldn't
//! play them. The codec is opus-pure's; here it's a rodio source, with jumps.

use opus_pure::multistream::OpusMSDecoder;
use opus_pure::{OggOpusReader, OggPacket, packet};
use rodio::{ChannelCount, Sample, SampleRate, Source};
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;
use std::time::Duration;

const RATE: u64 = 48_000;
/// Decoded before the place jumped to, for the codec to find its feet (RFC 7845: 80 ms).
const ROLL: u64 = 3840;

pub struct OpusFile<R: Read + Seek> {
    reader: OggOpusReader<R>,
    dec: OpusMSDecoder,
    packet: OggPacket,
    channels: usize,
    /// Each channel's place in the file (Vorbis' order), in the order everything else has.
    order: &'static [usize],
    gain: f32,
    /// The encoder's run-up, and the song's length after it (frames).
    skip: u64,
    total: u64,
    /// The next frame decoded (with the run-up), and the first one wanted.
    pos: u64,
    from: u64,
    pcm: Vec<f32>,
    out: Vec<Sample>,
    at: usize,
}

/// `f` starts an Ogg stream of Opus. (It's back at its start then.)
pub fn is_opus(f: &mut (impl Read + Seek)) -> bool {
    let mut b = [0; 64];
    let n = f.read(&mut b).unwrap_or(0);
    let _ = f.rewind();
    b[..n].starts_with(b"OggS") && b[..n].windows(8).any(|w| w == b"OpusHead")
}

/// The last granule position in `f`.
fn last_granule(f: &mut (impl Read + Seek)) -> std::io::Result<u64> {
    let len = f.seek(SeekFrom::End(0))?;
    f.seek(SeekFrom::Start(len.saturating_sub(128 * 1024)))?;
    let mut b = vec![];
    f.read_to_end(&mut b)?;
    f.rewind()?;
    let pages = b.windows(14).filter(|w| w.starts_with(b"OggS\0")).map(|w| i64::from_le_bytes(w[6..14].try_into().unwrap()));
    Ok(pages.filter(|g| *g >= 0).last().unwrap_or(0) as u64)
}

impl<R: Read + Seek> OpusFile<R> {
    pub fn open(mut f: R) -> Result<Self, String> {
        let said = |e: opus_pure::Error| e.to_string();
        let last = last_granule(&mut f).map_err(|e| e.to_string())?;
        let mut reader = OggOpusReader::new(f).map_err(said)?;
        let h = reader.head().clone();
        let channels = h.channel_count as usize;
        let dec = OpusMSDecoder::new(RATE as i32, channels, h.mapping_family).map_err(said)?;
        let order: &[usize] = match (h.mapping_family, channels) {
            (1, 3) => &[0, 2, 1],
            (1, 5) => &[0, 2, 1, 3, 4],
            (1, 6) => &[0, 2, 1, 5, 3, 4],
            (1, 7) => &[0, 2, 1, 6, 5, 3, 4],
            (1, 8) => &[0, 2, 1, 7, 5, 6, 3, 4],
            _ => &[0, 1, 2, 3, 4, 5, 6, 7],
        };
        if channels == 0 || channels > order.len() {
            return Err(format!("{channels} channels"));
        }
        // (Cut out of something longer, its clock doesn't start at 0.)
        let (mut packet, mut first, mut frames) = (OggPacket::default(), -1, 0);
        while reader.read_packet_into(&mut packet).map_err(said)? && (first == -1 || packet.page_granule == first) {
            first = packet.page_granule;
            frames += packet::samples_48k(&packet.data).unwrap_or(0) as u64;
        }
        reader.rewind().map_err(said)?;
        // (A last page can end before its packets do: that's no late start.)
        let late = if first as u64 == last { 0 } else { (first.max(0) as u64).saturating_sub(frames) };
        let skip = h.pre_skip as u64;
        let gain = 10f32.powf(h.output_gain_q8 as f32 / (20.0 * 256.0));
        Ok(Self { reader, dec, packet, channels, order, gain, skip, total: last.saturating_sub(late + skip), pos: 0, from: skip, pcm: vec![0.0; 5760 * channels], out: vec![], at: 0 })
    }

    /// The next packet's sound; false at the end.
    fn go_on(&mut self) -> bool {
        self.at = 0;
        self.out.clear();
        while self.out.is_empty() {
            if self.pos >= self.skip + self.total || !self.reader.read_packet_into(&mut self.packet).unwrap_or(false) {
                return false;
            }
            let said = packet::samples_48k(&self.packet.data).unwrap_or(0) as u64;
            // (On the way to a place further on.)
            if self.pos + said + ROLL < self.from {
                self.pos += said;
                continue;
            }
            // (A damaged packet is silence of its length.)
            let n = self.dec.decode(&self.packet.data, 5760, &mut self.pcm).unwrap_or_else(|_| {
                self.pcm.fill(0.0);
                said as usize
            });
            let end = (self.skip + self.total).saturating_sub(self.pos).min(n as u64) as usize;
            let start = self.from.saturating_sub(self.pos).min(end as u64) as usize;
            for f in self.pcm[start * self.channels..end * self.channels].chunks_exact(self.channels) {
                self.out.extend(self.order[..self.channels].iter().map(|c| f[*c] * self.gain));
            }
            self.pos += n as u64;
        }
        true
    }
}

impl<R: Read + Seek> Iterator for OpusFile<R> {
    type Item = Sample;
    fn next(&mut self) -> Option<Sample> {
        if self.at >= self.out.len() && !self.go_on() {
            return None;
        }
        self.at += 1;
        Some(self.out[self.at - 1])
    }
}

impl<R: Read + Seek> Source for OpusFile<R> {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        ChannelCount::new(self.channels as u16).unwrap()
    }
    fn sample_rate(&self) -> SampleRate {
        SampleRate::new(RATE as u32).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        Some(Duration::from_millis(self.total * 1000 / RATE))
    }
    /// shortcut: reads through the file up to there (an hour: a few ms from memory, more from a
    /// slow drive); a search by halves over its pages when that's ever felt.
    fn try_seek(&mut self, to: Duration) -> Result<(), rodio::source::SeekError> {
        let io = |e: opus_pure::Error| rodio::source::SeekError::Other(Arc::new(std::io::Error::other(e.to_string())));
        self.reader.rewind().map_err(io)?;
        self.dec.reset_state().map_err(io)?;
        self.pos = 0;
        self.from = self.skip + (to.as_millis() as u64 * RATE / 1000).min(self.total);
        self.out.clear();
        self.at = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opus_pure::{Application, OggOpusWriter, OpusEncoder, OpusHead};
    use std::io::Cursor;

    /// 3 s: 440 Hz left, then 880 Hz from 2 s on; silence right.
    fn song() -> Vec<u8> {
        let mut e = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();
        let mut w = OggOpusWriter::new(vec![], OpusHead::for_encoder(&e, 48_000)).unwrap();
        let mut b = vec![0; 4000];
        for i in 0..150 {
            let pcm: Vec<f32> = (i * 960..(i + 1) * 960).flat_map(|n| [(n as f32 * if n < 96_000 { 440.0 } else { 880.0 } * std::f32::consts::TAU / 48_000.0).sin() * 0.5, 0.0]).collect();
            let n = e.encode(&pcm, 960, &mut b).unwrap();
            w.write_packet(&b[..n]).unwrap();
        }
        w.finish().unwrap()
    }

    /// Upward crossings of zero in a second of the left channel.
    fn pitch(l: &[f32]) -> usize {
        l.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() * 48_000 / l.len()
    }

    #[test]
    fn an_opus_file_plays_to_its_end_and_from_its_middle() {
        let f = song();
        assert!(is_opus(&mut Cursor::new(&f)) && !is_opus(&mut Cursor::new(b"OggS\0 vorbis")));
        let mut o = OpusFile::open(Cursor::new(f)).unwrap();
        let long = o.total_duration().unwrap().as_millis() as i64;
        assert!((long - 3000).abs() < 30, "{long}");
        let all: Vec<f32> = o.by_ref().collect();
        assert_eq!(all.len() as u64, o.total * 2);
        let left = |s: &[f32]| s.iter().step_by(2).copied().collect::<Vec<_>>();
        let (a, b) = (pitch(&left(&all[9600..96_000])), pitch(&left(&all[210_000..280_000])));
        assert!(a.abs_diff(440) < 8 && b.abs_diff(880) < 12, "{a} {b}");
        assert!(all.iter().skip(1).step_by(2).all(|x| x.abs() < 0.05));
        for ms in [2500, 700, 0] {
            o.try_seek(Duration::from_millis(ms)).unwrap();
            let rest: Vec<f32> = o.by_ref().collect();
            let at = ms as usize * 48 * 2;
            assert_eq!(rest.len(), all.len() - at);
            assert!(rest.iter().zip(&all[at..]).all(|(x, y)| (x - y).abs() < 0.02), "not the same from {ms}");
        }
    }

    #[test]
    fn a_damaged_opus_file_is_no_panic() {
        let mut f = song();
        let (a, n) = (f.len() / 3, f.len());
        f[a..a + 400].iter_mut().enumerate().for_each(|(i, b)| *b = (i * 37) as u8);
        if let Ok(o) = OpusFile::open(Cursor::new(f.clone())) {
            o.for_each(drop);
        }
        for cut in [0, 30, 100, 700, n / 2] {
            if let Ok(o) = OpusFile::open(Cursor::new(f[..cut].to_vec())) {
                o.for_each(drop);
            }
        }
    }

    /// `LIQUIFY_TEST_OPUS=<folder>`: each Opus file against what ffmpeg made of it (the same
    /// name with .f32: `ffmpeg -i x.opus -f f32le x.f32`).
    #[test]
    #[ignore]
    fn it_sounds_like_ffmpegs() {
        for p in std::fs::read_dir(std::env::var("LIQUIFY_TEST_OPUS").unwrap()).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x != "f32")) {
            let at = std::time::Instant::now();
            let mut o = OpusFile::open(std::io::BufReader::new(std::fs::File::open(&p).unwrap())).unwrap();
            let ours: Vec<f32> = o.by_ref().collect();
            let took = at.elapsed();
            let theirs: Vec<f32> = std::fs::read(p.with_extension("f32")).unwrap().chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
            let power = |s: &mut dyn Iterator<Item = f32>| s.map(|x| (x * x) as f64).sum::<f64>().max(1e-12);
            let noise = 10.0 * (power(&mut theirs.iter().copied()) / power(&mut ours.iter().zip(&theirs).map(|(a, b)| a - b))).log10();
            o.try_seek(Duration::from_millis(15_000)).unwrap();
            let c = o.channels;
            let from: Vec<f32> = o.by_ref().take(48_000 * c).collect();
            let off = from.iter().zip(&ours[15 * 48_000 * c..]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            println!("{:>12}: {c} channels, {} and {} frames, {noise:.0} dB apart, after a jump at most {off:.4} off, {} ms", p.file_name().unwrap().to_string_lossy(), ours.len() / c, theirs.len() / c, took.as_millis());
        }
    }
}
