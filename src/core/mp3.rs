//! Downloaded songs saved as MP3 files (a song's menu → Save as MP3, Downloads → Save all as
//! MP3): the download decoded, encoded by LAME (V0, the highest VBR setting), and tagged with
//! its title, artists, album and cover, into the Music folder's "Liquify".

use super::model::Track;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

/// Where the MP3s go: Music/Liquify (on a phone the shared Music folder, which music apps read).
pub fn export_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    return PathBuf::from("/storage/emulated/0/Music/Liquify");
    #[cfg(not(target_os = "android"))]
    dirs::audio_dir().or_else(|| dirs::home_dir().map(|h| h.join("Music"))).unwrap_or_else(|| PathBuf::from(".")).join("Liquify")
}

/// How many MP3s are in [`export_dir`].
pub fn saved() -> usize {
    std::fs::read_dir(export_dir()).map(|rd| rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "mp3")).count()).unwrap_or(0)
}

/// "Artist - Title.mp3", without characters a file name can't hold (on any system).
pub fn file_name(t: &Track) -> String {
    let artist = t.artist_names();
    let name = if artist.is_empty() { t.title.clone() } else { format!("{artist} - {}", t.title) };
    let clean: String = name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let mut clean = clean.trim().trim_end_matches('.').to_string();
    // (Names are capped at 255 bytes; the rest of a long one goes.)
    while clean.len() > 200 {
        clean.pop();
    }
    format!("{}.mp3", if clean.is_empty() { "Untitled" } else { &clean })
}

/// `m4a` (a download) as the MP3 file `out`, tagged from `t` (with `cover` as its picture).
/// Made in the cache, then moved in whole: a file of that name is never half there (and a
/// phone's shared Music folder takes only audio files, not a ".part").
pub fn export(m4a: &Path, out: &Path, t: &Track, cover: Option<Vec<u8>>) -> Result<()> {
    use rodio::Source;
    let f = std::fs::File::open(m4a).with_context(|| format!("open {}", m4a.display()))?;
    let len = f.metadata()?.len();
    let dec = rodio::Decoder::builder().with_data(std::io::BufReader::new(f)).with_byte_len(len).with_seekable(true).with_hint("m4a").build()?;
    let (rate, channels) = (dec.sample_rate().get(), dec.channels().get());
    let mp3 = encode(dec.map(|s| s as f32), rate, channels)?;
    let tmp_dir = super::config::cache_dir().join("mp3");
    std::fs::create_dir_all(&tmp_dir)?;
    let part = tmp_dir.join(format!("{}.part", m4a.file_stem().and_then(|s| s.to_str()).unwrap_or("song")));
    std::fs::write(&part, mp3).with_context(|| format!("write {}", part.display()))?;
    let r = tag(&part, t, cover).and_then(|_| move_in(&part, out));
    let _ = std::fs::remove_file(&part);
    r
}

/// `from` moved to `to`: renamed on the same drive, else copied (a half copy is removed).
fn move_in(from: &Path, to: &Path) -> Result<()> {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    std::fs::copy(from, to).map(|_| ()).map_err(|e| {
        let _ = std::fs::remove_file(to);
        anyhow::Error::new(e).context(format!("write {}", to.display()))
    })
}

/// Interleaved samples as an MP3 (VBR V0, with the header that gives players its length),
/// a second at a time (a whole song's samples would be ~85 MB).
fn encode(mut samples: impl Iterator<Item = f32>, rate: u32, channels: u16) -> Result<Vec<u8>> {
    use mp3lame_encoder::{Builder, FlushNoGap, InterleavedPcm, MonoPcm, Quality, VbrMode, max_required_buffer_size};
    if !(1..=2).contains(&channels) {
        bail!("{channels} channels can't go in an MP3");
    }
    let mut b = Builder::new().context("the MP3 encoder didn't start")?;
    b.set_num_channels(channels as u8)?;
    b.set_sample_rate(rate)?;
    b.set_vbr_mode(VbrMode::Mtrh)?;
    b.set_vbr_quality(Quality::Best)?;
    b.set_quality(Quality::NearBest)?;
    b.set_to_write_vbr_tag(true)?;
    let mut enc = b.build()?;
    let mut out = Vec::new();
    let mut chunk = Vec::with_capacity(48_000 * channels as usize);
    loop {
        chunk.clear();
        chunk.extend(samples.by_ref().take(48_000 * channels as usize));
        if chunk.is_empty() {
            break;
        }
        out.reserve(max_required_buffer_size(chunk.len()));
        if channels == 2 { enc.encode_to_vec(InterleavedPcm(&chunk), &mut out)? } else { enc.encode_to_vec(MonoPcm(&chunk), &mut out)? };
    }
    out.reserve(max_required_buffer_size(0));
    enc.flush_to_vec::<FlushNoGap>(&mut out)?;
    // The first frame was kept for this header (length and gapless info), known only now.
    let mut head = Vec::with_capacity(enc.lame_tag_size());
    if enc.lame_tag_encode_to_vec(&mut head).is_some() && head.len() <= out.len() {
        out[..head.len()].copy_from_slice(&head);
    }
    Ok(out)
}

/// ID3v2 tags (Unicode: any script's titles) with the cover as its front picture.
fn tag(path: &Path, t: &Track, cover: Option<Vec<u8>>) -> Result<()> {
    use lofty::config::WriteOptions;
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::prelude::{Accessor, TagExt};
    use lofty::tag::{Tag, TagType};
    let mut tag = Tag::new(TagType::Id3v2);
    tag.set_title(t.title.clone());
    if !t.artists.is_empty() {
        tag.set_artist(t.artist_names());
    }
    // (A single's album is named after it, as in the stores: else every player files it under
    // "Unknown album".)
    tag.set_album(if t.album.is_empty() { t.title.clone() } else { t.album.clone() });
    if let Some((data, mime)) = cover.and_then(cover_image) {
        tag.push_picture(Picture::unchecked(data).pic_type(PictureType::CoverFront).mime_type(if mime == "png" { MimeType::Png } else { MimeType::Jpeg }).build());
    }
    tag.save_to_path(path, WriteOptions::default())?;
    Ok(())
}

/// A cover as JPEG or PNG (what every player reads): others (WebP) made a JPEG.
fn cover_image(b: Vec<u8>) -> Option<(Vec<u8>, &'static str)> {
    if b.starts_with(&[0xFF, 0xD8]) {
        return Some((b, "jpeg"));
    }
    if b.starts_with(b"\x89PNG") {
        return Some((b, "png"));
    }
    let img = image::load_from_memory(&b).ok()?.into_rgb8();
    let mut jpeg = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg).ok()?;
    Some((jpeg, "jpeg"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_hold_on_every_system() {
        let t = |title: &str, artist: &str| Track { title: title.into(), artists: if artist.is_empty() { vec![] } else { vec![(artist.into(), String::new())] }, ..Default::default() };
        assert_eq!(file_name(&t("AC/DC: Live?", "Band")), "Band - AC_DC_ Live_.mp3");
        assert_eq!(file_name(&t("أغنية", "مغني")), "مغني - أغنية.mp3");
        assert_eq!(file_name(&t("", "")), "Untitled.mp3");
        assert!(file_name(&t(&"é".repeat(300), "")).len() <= 204);
    }

    /// Two seconds of a tone: an MP3 that decodes back to about two seconds, tagged.
    #[test]
    fn a_song_becomes_a_tagged_mp3() {
        use rodio::Source;
        let rate = 44_100;
        let samples: Vec<f32> = (0..rate * 2).flat_map(|i| { let v = (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 0.3; [v, v] }).collect();
        let mp3 = encode(samples.into_iter(), rate, 2).unwrap();
        let dir = std::env::temp_dir().join(format!("liquify-mp3-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.mp3");
        std::fs::write(&path, &mp3).unwrap();
        let t = Track { title: "Tone".into(), artists: vec![("Liquify".into(), String::new())], album: "Tests".into(), ..Default::default() };
        let mut cover = Vec::new();
        image::RgbImage::new(8, 8).write_to(&mut std::io::Cursor::new(&mut cover), image::ImageFormat::Png).unwrap();
        tag(&path, &t, Some(cover)).unwrap();

        let f = std::fs::File::open(&path).unwrap();
        let dec = rodio::Decoder::builder().with_data(std::io::BufReader::new(f)).with_hint("mp3").build().unwrap();
        let (r, ch) = (dec.sample_rate().get(), dec.channels().get());
        let secs = dec.count() as f32 / (r as f32 * ch as f32);
        assert!((1.9..2.2).contains(&secs), "{secs} s");
        use lofty::file::TaggedFileExt;
        use lofty::prelude::Accessor;
        let tagged = lofty::read_from_path(&path).unwrap();
        let tag = tagged.primary_tag().unwrap();
        assert_eq!((tag.title().as_deref(), tag.artist().as_deref(), tag.album().as_deref(), tag.pictures().len()), (Some("Tone"), Some("Liquify"), Some("Tests"), 1));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
