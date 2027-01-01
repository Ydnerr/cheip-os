//! Lettore audio/video su GStreamer (playbin). I fotogrammi video escono da
//! un appsink e arrivano alla UI tramite la callback `on_frame`: in RGBA dai
//! decoder software, come DMABuf per la GPU da quelli hardware.
//! Sul Lumia non c'è decodifica hardware in mainline: meglio restare sul 480p.

#[cfg(not(feature = "native"))]
#[allow(unused_imports)]
use std::path::Path;

/// One video picture on its way to the UI thread
pub enum Frame {
    /// width, height and RGBA rows, from a software decoder
    Rgba(u32, u32, Vec<u8>),
    /// a hardware decoder's buffer, for the GPU to draw at most this wide into its player's textures
    #[cfg(feature = "native")]
    Gpu(gstreamer::Sample, u32, std::sync::Weak<std::sync::Mutex<crate::video_gpu::Output>>),
}

impl Frame {
    /// Call on the UI thread: the GPU draws with the renderer's context
    pub fn into_image(self) -> Option<slint::Image> {
        match self {
            Frame::Rgba(w, h, data) => Some(slint::Image::from_rgba8(slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&data, w, h))),
            #[cfg(feature = "native")]
            Frame::Gpu(sample, max_width, output) => {
                let output = output.upgrade()?; // the player is gone
                let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
                output.image(&sample, max_width)
            }
        }
    }
}

pub enum Event {
    None,
    Eos,
    Error(String),
}

#[cfg(feature = "native")]
pub use real::{set_media_gain, Player};
#[cfg(not(feature = "native"))]
pub fn set_media_gain(_g: f32) {}
#[cfg(not(feature = "native"))]
pub use stub::Player;

/// Demo web: niente decodifica, il tempo avanza a ogni controllo del timer (250 ms)
#[cfg(not(feature = "native"))]
mod stub {
    use super::{Event, Frame};
    use std::cell::Cell;
    use std::path::Path;

    pub struct Player {
        playing: bool,
        pos: Cell<f64>,
        dur: u64,
    }

    impl Player {
        pub fn new<F>(_max_width: u32, _on_frame: F) -> Result<Self, String>
        where
            F: Fn(Frame) + Send + Sync + 'static,
        {
            Ok(Player { playing: false, pos: Cell::new(0.0), dur: 0 })
        }
        pub fn load(&mut self, path: &Path) -> Result<(), String> {
            #[cfg(target_arch = "wasm32")]
            let secs = crate::vfs::find(path).map(|e| e.secs).unwrap_or(0);
            #[cfg(not(target_arch = "wasm32"))]
            let secs = {
                let _ = path;
                0
            };
            self.dur = if secs > 0 { secs } else { 180 };
            self.pos.set(0.0);
            self.playing = true;
            Ok(())
        }
        pub fn load_uri(&mut self, _uri: &str) -> Result<(), String> {
            self.dur = 0;
            self.pos.set(0.0);
            self.playing = true;
            Ok(())
        }
        pub fn is_playing(&self) -> bool {
            self.playing
        }
        pub fn set_playing(&mut self, play: bool) {
            self.playing = play;
        }
        pub fn stop(&mut self) {
            self.playing = false;
            self.pos.set(0.0);
        }
        pub fn rest(&self) {}
        pub fn position(&self) -> u64 {
            self.pos.get() as u64
        }
        pub fn duration(&self) -> u64 {
            self.dur
        }
        pub fn seek_fraction(&self, f: f32) {
            self.pos.set(self.dur as f64 * f.clamp(0.0, 1.0) as f64);
        }
        pub fn poll(&self) -> Event {
            if self.playing {
                self.pos.set(self.pos.get() + 0.25);
            }
            if self.dur > 0 && self.pos.get() >= self.dur as f64 {
                return Event::Eos;
            }
            Event::None
        }
    }
}

#[cfg(feature = "native")]
mod real {
use super::{Event, Frame};
use crate::{media, video_gpu};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::cell::Cell;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a pause keeps the sound card
const REST: Duration = Duration::from_secs(2);

pub struct Player {
    playbin: gst::Element,
    sink: gst_app::AppSink,
    max_width: u32,
    /// this player's GPU textures; None where the renderer cannot draw a decoder's buffers
    output: Option<std::sync::Arc<std::sync::Mutex<video_gpu::Output>>>,
    /// the sink takes a hardware decoder's DMABuf for the file being played
    gpu: Cell<bool>,
    playing: bool,
    /// when the pause began
    paused: Cell<Option<Instant>>,
    /// the sound card was given back: where it goes on, and how long it is
    left: Cell<Option<(gst::ClockTime, gst::ClockTime)>>,
}

/// What the appsink takes: RGBA at most `max_width` across (videoconvert and
/// videoscale make it, and videoscale keeps the proportions), and before that,
/// when the GPU can draw it, a hardware decoder's buffer as it is
fn sink_caps(max_width: u32, gpu: bool) -> gst::Caps {
    let mut caps = gst::Caps::new_empty();
    let list = caps.make_mut();
    if gpu {
        // progressive only: video a decoder declares interlaced goes the RGBA way, where playbin
        // deinterlaces it. GStreamer 1.28's v4l2slh264dec declares all its video progressive
        let nv12 = gst::Structure::builder("video/x-raw")
            .field("format", "DMA_DRM")
            .field("drm-format", "NV12")
            .field("interlace-mode", "progressive")
            .build();
        list.append_structure_full(nv12, Some(gst::CapsFeatures::new(["memory:DMABuf"])));
    }
    let rgba = gst::Structure::builder("video/x-raw")
        .field("format", "RGBA")
        .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
        .field("width", gst::IntRange::new(16, max_width as i32))
        .build();
    list.append_structure(rgba);
    caps
}

/// Media volume of the players, against the hardware level (the system
/// sounds have their own): every player follows it at once
static GAIN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0x3f80_0000); // 1.0
static PLAYBINS: std::sync::Mutex<Vec<gst::glib::WeakRef<gst::Element>>> = std::sync::Mutex::new(Vec::new());

fn gain() -> f64 {
    f32::from_bits(GAIN.load(std::sync::atomic::Ordering::Relaxed)) as f64
}

pub fn set_media_gain(g: f32) {
    GAIN.store(g.clamp(0.0, 1.0).to_bits(), std::sync::atomic::Ordering::Relaxed);
    let mut list = PLAYBINS.lock().unwrap_or_else(|e| e.into_inner());
    list.retain(|w| match w.upgrade() {
        Some(pb) => {
            pb.set_property("volume", gain());
            true
        }
        None => false,
    });
}

impl Player {
    pub fn new<F>(max_width: u32, on_frame: F) -> Result<Self, String>
    where
        F: Fn(Frame) + Send + Sync + 'static,
    {
        if !media::gst_ready() {
            return Err("GStreamer non disponibile".into());
        }
        let playbin = gst::ElementFactory::make("playbin").build().map_err(|e| e.to_string())?;
        let (bin, sink) = media::video_branch(None)?;
        let gpu = video_gpu::available();
        sink.set_caps(Some(&sink_caps(max_width, gpu)));
        let output = gpu.then(std::sync::Arc::<std::sync::Mutex<video_gpu::Output>>::default);
        let textures = output.as_ref().map(std::sync::Arc::downgrade).unwrap_or_default();
        if gpu {
            video_gpu::offer_video_meta(&sink);
            // playsink's colour balance takes frames in system memory only
            playbin.set_property_from_str("flags", "video+audio+text+soft-volume+deinterlace");
        }
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |s| {
                    let sample = s.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if sample.caps().and_then(|c| c.features(0)).is_some_and(|f| f.contains("memory:DMABuf")) {
                        on_frame(Frame::Gpu(sample, max_width, textures.clone()));
                    } else if let Some((w, h, data)) = media::sample_rgba(&sample) {
                        on_frame(Frame::Rgba(w, h, data));
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        playbin.set_property("video-sink", &bin);
        if let Ok(name) = std::env::var("CHEIP_AUDIO_SINK") {
            if let Ok(a) = gst::ElementFactory::make(&name).build() {
                playbin.set_property("audio-sink", &a);
            }
        }
        playbin.set_property("volume", gain());
        PLAYBINS.lock().unwrap_or_else(|e| e.into_inner()).push(playbin.downgrade());
        Ok(Player { playbin, sink, max_width, output, gpu: gpu.into(), playing: false, paused: None.into(), left: None.into() })
    }

    pub fn load(&mut self, path: &Path) -> Result<(), String> {
        let uri = media::file_uri(path).ok_or("percorso non valido")?;
        self.stop();
        self.try_gpu();
        self.playbin.set_property("uri", &uri);
        self.playbin.set_state(gst::State::Playing).map_err(|e| e.to_string())?;
        self.playing = true;
        Ok(())
    }

    /// A stream or a podcast episode on the network (http, https)
    pub fn load_uri(&mut self, uri: &str) -> Result<(), String> {
        self.stop();
        self.try_gpu();
        self.playbin.set_property("uri", uri);
        self.playbin.set_state(gst::State::Playing).map_err(|e| e.to_string())?;
        self.playing = true;
        Ok(())
    }

    /// Every file gets its own try on the GPU, whatever the last one did
    fn try_gpu(&self) {
        let Some(output) = &self.output else { return };
        output.lock().unwrap_or_else(|e| e.into_inner()).failed = false;
        if !self.gpu.replace(true) {
            self.sink.set_caps(Some(&sink_caps(self.max_width, true)));
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn set_playing(&mut self, play: bool) {
        // after a rest it opens paused, finds its place (`poll`), and plays from there
        let at_once = play && self.left.get().is_none();
        let _ = self.playbin.set_state(if at_once { gst::State::Playing } else { gst::State::Paused });
        self.playing = play;
        self.paused.set((!play).then(Instant::now));
    }

    pub fn stop(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
        self.playing = false;
        self.paused.set(None);
        self.left.set(None);
    }

    /// Give the sound card back and keep the place: many phones play one program at a time,
    /// and a paused player holds the card (#236)
    pub fn rest(&self) {
        let now = || (self.playbin.query_position().unwrap_or_default(), self.playbin.query_duration().unwrap_or_default());
        self.left.set(Some(self.left.get().unwrap_or_else(now)));
        self.paused.set(None);
        let _ = self.playbin.set_state(gst::State::Null);
    }

    pub fn position(&self) -> u64 {
        self.left.get().map(|l| l.0).or_else(|| self.playbin.query_position()).map(|t| t.seconds()).unwrap_or(0)
    }

    pub fn duration(&self) -> u64 {
        self.left.get().map(|l| l.1).or_else(|| self.playbin.query_duration()).map(|t| t.seconds()).unwrap_or(0)
    }

    pub fn seek_fraction(&self, f: f32) {
        let d = self.left.get().map(|l| l.1).or_else(|| self.playbin.query_duration()).unwrap_or_default();
        let t = gst::ClockTime::from_nseconds((d.nseconds() as f64 * f.clamp(0.0, 1.0) as f64) as u64);
        if self.left.get().is_some() {
            return self.left.set(Some((t, d)));
        }
        let _ = self.playbin.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, t);
    }

    /// The same file again, from the start, as RGBA. A stopped player stays stopped, or it
    /// would take the sound card again
    fn to_software(&self) {
        self.gpu.set(false);
        self.sink.set_caps(Some(&sink_caps(self.max_width, false)));
        let (_, now, next) = self.playbin.state(gst::ClockTime::ZERO);
        if now > gst::State::Null || next > gst::State::Null {
            let _ = self.playbin.set_state(gst::State::Null);
            let _ = self.playbin.set_state(if self.playing { gst::State::Playing } else { gst::State::Paused });
        }
    }

    /// The sink has negotiated system memory, so an error now is not the GPU path's
    fn in_memory(&self) -> bool {
        let caps = self.sink.static_pad("sink").and_then(|pad| pad.current_caps());
        caps.is_some_and(|c| !c.features(0).is_some_and(|f| f.contains("memory:DMABuf")))
    }

    /// Tests have no GPU: as if this file came over DMABuf
    #[cfg(test)]
    pub(super) fn on_gpu(&mut self) -> std::sync::Arc<std::sync::Mutex<video_gpu::Output>> {
        let output = std::sync::Arc::<std::sync::Mutex<video_gpu::Output>>::default();
        (self.output, self.gpu) = (Some(output.clone()), true.into());
        output
    }

    /// Tests: as when negotiation fails and the sink never gets caps
    #[cfg(test)]
    pub(super) fn unnegotiate(&self) {
        let _ = self.sink.static_pad("sink").map(|pad| pad.set_active(false));
    }

    #[cfg(test)]
    pub(super) fn post_error(&self) {
        let _ = self.playbin.post_message(gst::message::Error::new(gst::CoreError::Negotiation, "a test"));
    }

    /// Da chiamare ogni tanto dal thread della UI
    pub fn poll(&self) -> Event {
        // not a video: to go on it would have to jump, and that hangs with the video chip of some phones
        if self.paused.get().is_some_and(|t| t.elapsed() > REST) && self.playbin.property::<i32>("n-video") == 0 {
            self.rest();
        }
        if let (true, Some((at, _)), gst::State::Paused) = (self.playing, self.left.get(), self.playbin.state(gst::ClockTime::ZERO).1) {
            let _ = self.playbin.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, at);
            let _ = self.playbin.set_state(gst::State::Playing);
            self.left.set(None);
        }
        // the GPU could not draw this player's frame
        let refused = |o: &std::sync::Arc<std::sync::Mutex<video_gpu::Output>>| o.lock().unwrap_or_else(|e| e.into_inner()).failed;
        if self.gpu.get() && self.output.as_ref().is_some_and(refused) {
            self.to_software();
        }
        let Some(bus) = self.playbin.bus() else { return Event::None };
        while let Some(msg) = bus.pop() {
            match msg.view() {
                gst::MessageView::Eos(_) => return Event::Eos,
                // not every element takes a decoder's buffers: a video gets one more try as RGBA
                gst::MessageView::Error(e) if self.gpu.get() && !self.in_memory() && self.playbin.property::<i32>("n-video") > 0 => {
                    eprintln!("video: {} on the GPU path, using the software path", e.error());
                    self.to_software();
                }
                gst::MessageView::Error(e) => return Event::Error(e.error().to_string()),
                _ => {}
            }
        }
        Event::None
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.playbin.set_state(gst::State::Null);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_frame_leaves_a_stopped_player_stopped_until_the_next_file() {
        if !media::gst_ready() {
            return;
        }
        let mut p = Player::new(64, |_| {}).unwrap();
        let output = p.on_gpu();
        output.lock().unwrap().failed = true;
        p.poll();
        assert!(!p.gpu.get(), "back to the software path");
        assert_eq!(p.playbin.state(gst::ClockTime::ZERO).1, gst::State::Null);
        let _ = p.load_uri("file:///nonexistent");
        assert!(p.gpu.get() && !output.lock().unwrap().failed, "the next file tries the GPU again");
    }

    #[test]
    fn a_long_pause_gives_the_sound_card_back_and_goes_on_where_it_was() {
        let song = std::env::temp_dir().join(format!("cheip-rest-{}.wav", std::process::id()));
        let made = std::process::Command::new("ffmpeg").args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=duration=60"]).arg(&song).status();
        if !made.is_ok_and(|s| s.success()) || !media::gst_ready() {
            return;
        }
        let mut p = Player::new(64, |_| {}).unwrap();
        // as slow as a sound card
        p.playbin.set_property("audio-sink", gst::ElementFactory::make("fakesink").property("sync", true).build().unwrap());
        let until = |p: &Player, state| {
            (0..100).any(|_| {
                p.poll();
                std::thread::sleep(Duration::from_millis(50));
                p.playbin.state(gst::ClockTime::ZERO).1 == state
            })
        };
        p.load(&song).unwrap();
        assert!(until(&p, gst::State::Playing));
        p.seek_fraction(0.5);
        std::thread::sleep(Duration::from_millis(500));
        p.set_playing(false);
        assert!(until(&p, gst::State::Paused), "a short pause keeps everything ready");
        assert!(until(&p, gst::State::Null), "the card is free");
        assert!((30..33).contains(&p.position()) && p.duration() == 60, "{} of {}", p.position(), p.duration());
        p.set_playing(true);
        assert!(until(&p, gst::State::Playing));
        std::thread::sleep(Duration::from_millis(500));
        assert!((30..36).contains(&p.position()), "on from {}", p.position());
        p.stop();
        assert_eq!(p.position(), 0);
        let _ = std::fs::remove_file(&song);
    }
}

}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    use crate::media;
    use std::process::Command;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn plays_video_frames_and_reaches_eos() {
        let dir = std::env::temp_dir().join(format!("cheip-player-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("clip.mp4");
        let ok = Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc=size=640x360:rate=25:duration=1", "-c:v", "mpeg4"])
            .arg(&src)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok || !media::gst_ready() {
            return;
        }
        std::env::set_var("CHEIP_AUDIO_SINK", "fakesink");
        let (tx, rx) = mpsc::channel();
        let tx = std::sync::Mutex::new(tx);
        let mut p = Player::new(480, move |frame| {
            if let Frame::Rgba(w, h, data) = frame {
                let _ = tx.lock().unwrap().send((w, h, data.len()));
            }
        })
        .unwrap();
        p.load(&src).unwrap();
        let (w, h, len) = rx.recv_timeout(Duration::from_secs(10)).expect("nessun fotogramma");
        assert_eq!((w, h), (480, 270), "ridimensionato a 480 mantenendo le proporzioni");
        assert_eq!(len, 480 * 270 * 4);
        let to_eos = |p: &Player| {
            (0..60).any(|_| {
                std::thread::sleep(Duration::from_millis(100));
                matches!(p.poll(), Event::Eos)
            })
        };
        assert!(to_eos(&p), "il video da 1 s deve finire");
        // the clip has ended, so from here a frame means the file started over.
        // As if on the GPU path: a refused frame does that, as RGBA
        while rx.try_recv().is_ok() {}
        p.on_gpu().lock().unwrap().failed = true;
        assert!(matches!(p.poll(), Event::None));
        rx.recv_timeout(Duration::from_secs(10)).expect("no frame after the refused one");
        assert!(to_eos(&p));
        // an error while the sink has system memory is reported as it is
        p.on_gpu();
        p.post_error();
        assert!(matches!(p.poll(), Event::Error(_)), "not the GPU path's error");
        // with nothing negotiated, as when an element refuses DMABuf, the file starts over once
        while rx.try_recv().is_ok() {}
        p.unnegotiate();
        p.post_error();
        assert!(matches!(p.poll(), Event::None), "the first error restarts");
        rx.recv_timeout(Duration::from_secs(10)).expect("no frame after the error");
        p.post_error();
        assert!(matches!(p.poll(), Event::Error(_)), "the next one is reported");
    }
}
