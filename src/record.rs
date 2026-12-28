//! Photos, and video files with sound. Everything goes straight into the file as it happens, so a
//! long recording does not fill the memory.

use crate::sound::{self, Mic, RATE};
use glowcam_link::{HEIGHT, SIZE, WIDTH};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::{GUID, HSTRING, Result};

const SECOND: i64 = 10_000_000;
/// About 2.3 GB an hour, with the sound.
const VIDEO_BITS: u32 = 5_000_000;
const SOUND_BYTES: u32 = 24_000;
/// A recording ends by itself while there is still room to finish the file.
const SPARE: u64 = 500 << 20;
const FULL: &str = "The disk is almost full.";

/// Windows' own clock, in 100 ns. Pictures and sound are both timed by it.
pub fn now() -> i64 {
    unsafe { MFGetSystemTime() }
}

pub fn usual_folder() -> PathBuf {
    let videos = unsafe { SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None) };
    let videos = videos.ok().and_then(|path| {
        let text = unsafe { path.to_string() }.ok();
        unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(path.0.cast())) };
        text
    });
    PathBuf::from(videos.unwrap_or_else(|| ".".into())).join("GlowCam")
}

/// A name with the date and time that is not taken yet.
pub fn new_file(folder: &Path, end: &str) -> PathBuf {
    let t = unsafe { GetLocalTime() };
    let name =
        format!("GlowCam {}-{:02}-{:02} {:02}.{:02}.{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    unused(folder, &name, end)
}

fn unused(folder: &Path, name: &str, end: &str) -> PathBuf {
    let first = folder.join(format!("{name}.{end}"));
    let more = (2..).map(|i| folder.join(format!("{name} ({i}).{end}")));
    std::iter::once(first).chain(more).find(|p| !p.exists()).expect("there is always another number")
}

fn free_space(folder: &Path) -> u64 {
    let mut free = u64::MAX;
    let _ = unsafe { GetDiskFreeSpaceExW(&HSTRING::from(folder), Some(&mut free), None, None) };
    free
}

/// Saves RGBA as a JPG.
pub fn save_photo(path: &Path, (w, h): (u32, u32), rgba: &[u8]) -> std::result::Result<(), String> {
    let save = || -> std::result::Result<(), Box<dyn std::error::Error>> {
        std::fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
        let rgb: Vec<u8> = rgba.as_chunks::<4>().0.iter().flat_map(|px| [px[0], px[1], px[2]]).collect();
        let file = std::io::BufWriter::new(std::fs::File::create(path)?);
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(file, 95);
        Ok(image::ImageEncoder::write_image(encoder, &rgb, w, h, image::ExtendedColorType::Rgb8)?)
    };
    save().map_err(|e| format!("The photo could not be saved: {e}"))
}

/// How a recording is going, for the window.
#[derive(Default)]
pub struct Progress {
    /// Milliseconds in the file so far. Zero until the first picture.
    pub length: AtomicU64,
    /// The loudest sound a moment ago, 0 to 32768.
    pub loudness: AtomicU32,
    /// Whether there was anything but silence. Even a quiet room is louder than a dead microphone.
    pub heard: AtomicBool,
    /// Pictures that came faster than they could be saved.
    pub missed: AtomicU64,
    pub trouble: Mutex<String>,
    /// Set once the file is finished.
    pub end: Mutex<Option<End>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct End {
    pub file: Option<PathBuf>,
    pub problem: String,
}

enum Piece {
    Picture(i64, Vec<u8>),
    Sound(i64, Vec<i16>),
}

pub struct Recorder {
    pub progress: Arc<Progress>,
    pieces: Option<SyncSender<Piece>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Recorder {
    pub fn start(path: PathBuf, mic: Mic) -> Self {
        let (progress, stop) = (Arc::new(Progress::default()), Arc::new(AtomicBool::new(false)));
        // A second or so of pictures, for when the disk or the encoder is busy for a moment.
        let (pieces, inbox) = sync_channel(90);
        let mut threads = Vec::new();
        let has_sound = mic != Mic::Off;
        if has_sound {
            let (progress, stop, pieces) = (progress.clone(), stop.clone(), pieces.clone());
            threads.push(std::thread::spawn(move || {
                let give = |time, sound: Vec<i16>| {
                    let peak = sound.iter().map(|v| u32::from(v.unsigned_abs())).max().unwrap_or(0);
                    let before = progress.loudness.load(Ordering::Relaxed);
                    progress.loudness.store(peak.max(before * 15 / 16), Ordering::Relaxed);
                    if peak > 40 {
                        progress.heard.store(true, Ordering::Relaxed);
                    }
                    if pieces.send(Piece::Sound(time, sound)).is_err() {
                        stop.store(true, Ordering::Relaxed);
                    }
                };
                sound::listen(&mic, &stop, give, |why| *progress.trouble.lock().unwrap() = why.into());
            }));
        }
        let (told, halt) = (progress.clone(), stop.clone());
        threads.push(std::thread::spawn(move || {
            // The PC stays awake while recording. The screen may still go off or be locked.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
            let end = sound::with_com(|| save(&path, has_sound, &inbox, &told));
            halt.store(true, Ordering::Relaxed);
            drop(inbox);
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            *told.end.lock().unwrap() = Some(end);
        }));
        Self { progress, pieces: Some(pieces), stop, threads }
    }

    /// Never waits. Returns false once the recording has ended by itself.
    pub fn picture(&self, time: i64, nv12: &[u8]) -> bool {
        let Some(pieces) = &self.pieces else { return false };
        match pieces.try_send(Piece::Picture(time, nv12.to_vec())) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                self.progress.missed.fetch_add(1, Ordering::Relaxed);
                true
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Lets the file be finished in the background. `Drop` waits for it.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.pieces = None;
    }

    pub fn is_finished(&self) -> bool {
        self.threads.iter().all(JoinHandle::is_finished)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn save(path: &Path, has_sound: bool, inbox: &Receiver<Piece>, progress: &Progress) -> End {
    let nothing = |problem: String| End { file: None, problem };
    let folder = path.parent().unwrap_or(Path::new("."));
    if let Err(e) = std::fs::create_dir_all(folder) {
        return nothing(format!("The folder for recordings could not be used: {e}"));
    }
    if free_space(folder) < SPARE {
        return nothing(format!("{FULL} Nothing was recorded."));
    }
    // The microphone starts at once and the first picture takes a moment longer to come through.
    let mut early = Vec::new();
    let (start, first) = loop {
        match inbox.recv() {
            Ok(Piece::Picture(time, picture)) => break (time, picture),
            Ok(sound) => early.push(sound),
            Err(_) => return nothing("No picture came from the camera, so nothing was recorded.".into()),
        }
        let extra = early.len().saturating_sub(200);
        early.drain(..extra);
    };
    if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
        return nothing(format!("Windows' video parts would not start: {e}"));
    }
    let end = match File::open(path, has_sound, start, true).or_else(|_| File::open(path, has_sound, start, false)) {
        Err(e) => nothing(format!("The video could not be started: {e}")),
        Ok(mut file) => {
            let mut looked = Instant::now();
            let write = || -> std::result::Result<(), String> {
                let failed = |e| format!("The recording stopped early: {e}");
                file.picture(start, &first).map_err(failed)?;
                for piece in early.into_iter().chain(inbox.iter()) {
                    match piece {
                        Piece::Picture(time, picture) => file.picture(time, &picture),
                        Piece::Sound(time, sound) => file.sound(time, &sound),
                    }
                    .map_err(failed)?;
                    progress.length.store(file.length() as u64 / 10_000, Ordering::Relaxed);
                    if looked.elapsed() > Duration::from_secs(3) {
                        looked = Instant::now();
                        if free_space(folder) < SPARE {
                            return Err(format!("{FULL} The recording was stopped and saved."));
                        }
                    }
                }
                Ok(())
            };
            let problem = write().err().unwrap_or_default();
            match file.finish() {
                Ok(()) => End { file: Some(path.into()), problem },
                Err(e) if problem.is_empty() => {
                    End { file: Some(path.into()), problem: format!("The end of the video could not be saved: {e}") }
                }
                Err(_) => End { file: Some(path.into()), problem },
            }
        }
    };
    let _ = unsafe { MFShutdown() };
    end
}

/// How to fit a piece of sound that starts `at` samples into a file holding `have`: how much
/// silence goes before it, and how much of it to leave out. Small differences are left alone, as
/// filling them would click.
fn fit(have: i64, at: i64, length: i64) -> (i64, i64) {
    let gap = at - have;
    if have > 0 && gap.abs() < i64::from(RATE) / 25 { (0, 0) } else { (gap.max(0), (-gap).clamp(0, length)) }
}

/// How many pictures to add to a file that has `shown`, for one taken at `at`. Up to a beat early
/// or late is fine, so the usual unevenness of a camera neither repeats nor drops anything.
fn beats(shown: i64, at: i64) -> i64 {
    let beat = at * 30;
    if beat <= (shown - 1) * SECOND { 0 } else { 1 + ((beat - shown * SECOND) / SECOND).max(0) }
}

struct File {
    writer: IMFSinkWriter,
    video: u32,
    audio: Option<u32>,
    start: i64,
    /// Pictures in the file, always 30 for each second, and the newest one.
    shown: i64,
    last: Vec<u8>,
    /// Sound in the file, in samples.
    heard: i64,
}

fn pair(a: u32, b: u32) -> u64 {
    (u64::from(a) << 32) | u64::from(b)
}

fn video_type(kind: &GUID) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        t.SetGUID(&MF_MT_SUBTYPE, kind)?;
        t.SetUINT64(&MF_MT_FRAME_SIZE, pair(WIDTH, HEIGHT))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pair(30, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pair(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(t)
    }
}

fn sound_type(kind: &GUID, bytes: u32) -> Result<IMFMediaType> {
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        t.SetGUID(&MF_MT_SUBTYPE, kind)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes)?;
        Ok(t)
    }
}

impl File {
    /// `quick` lets the graphics card do the encoding.
    fn open(path: &Path, has_sound: bool, start: i64, quick: bool) -> Result<Self> {
        unsafe {
            let mut wishes = None;
            MFCreateAttributes(&mut wishes, 3)?;
            let wishes = wishes.expect("just made");
            // Written in short parts, each complete, so a crash or an empty battery costs the last
            // moment and not the whole recording.
            wishes.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_FMPEG4)?;
            wishes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, quick.into())?;
            // Pictures come live, so there is nothing to slow down.
            wishes.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            let writer = MFCreateSinkWriterFromURL(&HSTRING::from(path), None, &wishes)?;

            let out = video_type(&MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, VIDEO_BITS)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            let video = writer.AddStream(&out)?;
            let given = video_type(&MFVideoFormat_NV12)?;
            given.SetUINT32(&MF_MT_DEFAULT_STRIDE, WIDTH)?;
            writer.SetInputMediaType(video, &given, None)?;

            let mut audio = None;
            if has_sound {
                let index = writer.AddStream(&sound_type(&MFAudioFormat_AAC, SOUND_BYTES)?)?;
                let pcm = sound_type(&MFAudioFormat_PCM, RATE * 4)?;
                pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, 4)?;
                writer.SetInputMediaType(index, &pcm, None)?;
                audio = Some(index);
            }
            writer.BeginWriting()?;
            Ok(Self { writer, video, audio, start, shown: 0, last: Vec::new(), heard: 0 })
        }
    }

    fn length(&self) -> i64 {
        self.shown * SECOND / 30
    }

    fn heard_until(&self) -> i64 {
        self.heard * SECOND / i64::from(RATE)
    }

    fn picture(&mut self, time: i64, nv12: &[u8]) -> Result<()> {
        assert_eq!(nv12.len(), SIZE);
        // This kind of file adds up how long each picture lasts, so a gap would put the sound out of
        // step. Pictures are put on an even beat instead: the last one is repeated when the camera is
        // late, and one is left out when it runs ahead.
        let at = time - self.start;
        let last = std::mem::take(&mut self.last);
        for _ in 0..beats(self.shown, at) {
            let (from, to) = (self.length(), (self.shown + 1) * SECOND / 30);
            let late = at * 30 > (self.shown + 1) * SECOND && !last.is_empty();
            self.put(self.video, from, to - from, if late { &last } else { nv12 })?;
            self.shown += 1;
        }
        self.last.clear();
        self.last.extend_from_slice(nv12);
        // Players want both streams side by side, so a silent microphone is filled in.
        if self.audio.is_some() && self.length() - self.heard_until() > SECOND {
            self.silence((self.length() - SECOND / 2) * i64::from(RATE) / SECOND - self.heard)?;
        }
        Ok(())
    }

    fn sound(&mut self, time: i64, samples: &[i16]) -> Result<()> {
        let at = (time - self.start) * i64::from(RATE) / SECOND;
        let (silence, skip) = fit(self.heard, at, samples.len() as i64 / 2);
        self.silence(silence)?;
        self.samples(&samples[skip as usize * 2..])?;
        // Without a new picture for a while, as when the camera is unplugged, the last one stays.
        let until = self.heard_until();
        if until - self.length() > SECOND {
            let last = std::mem::take(&mut self.last);
            self.picture(self.start + until - SECOND / 2, &last)?;
        }
        Ok(())
    }

    fn silence(&mut self, mut count: i64) -> Result<()> {
        while count > 0 {
            let part = count.min(i64::from(RATE) / 10);
            self.samples(&vec![0; part as usize * 2])?;
            count -= part;
        }
        Ok(())
    }

    fn samples(&mut self, samples: &[i16]) -> Result<()> {
        let Some(audio) = self.audio.filter(|_| !samples.is_empty()) else { return Ok(()) };
        let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
        let count = samples.len() as i64 / 2;
        self.put(audio, self.heard_until(), count * SECOND / i64::from(RATE), &bytes)?;
        self.heard += count;
        Ok(())
    }

    fn put(&self, stream: u32, time: i64, length: i64, bytes: &[u8]) -> Result<()> {
        unsafe {
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
            let mut to = std::ptr::null_mut();
            buffer.Lock(&mut to, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(length)?;
            self.writer.WriteSample(stream, &sample)
        }
    }

    fn finish(self) -> Result<()> {
        unsafe { self.writer.Finalize() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("glowcam-record-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        folder
    }

    #[test]
    fn sound_is_fitted_to_its_time() {
        assert_eq!(fit(0, 480, 480), (480, 0), "the first piece starts exactly on time");
        assert_eq!(fit(0, -100, 480), (0, 100), "what was before the first picture is left out");
        assert_eq!(fit(48_000, 48_300, 480), (0, 0), "a little drift is left alone");
        assert_eq!(fit(48_000, 58_000, 480), (10_000, 0));
        assert_eq!(fit(48_000, 40_000, 480), (0, 480));
    }

    #[test]
    fn pictures_keep_an_even_beat() {
        // A camera that is uneven by up to 20 ms, then a little slow, then a little fast.
        for (length, uneven) in [(SECOND / 30, 200_000), (SECOND / 29, 0), (SECOND / 31, 0)] {
            let (mut shown, mut changes) = (0, 0);
            for i in 0..3000_i64 {
                let at = i * length + (i * 7919 % 100 - 50) * uneven / 50;
                let add = beats(shown, at.max(0));
                changes += i64::from(add != 1);
                shown += add;
                assert!((shown * SECOND / 30 - at).abs() < SECOND / 12, "out of step at picture {i}");
            }
            assert!(uneven == 0 || changes < 3, "{changes} pictures repeated or left out");
        }
    }

    #[test]
    fn names_are_never_used_twice() {
        let folder = scratch("names");
        std::fs::create_dir_all(&folder).unwrap();
        let first = unused(&folder, "a", "jpg");
        std::fs::write(&first, "x").unwrap();
        assert_eq!(first, folder.join("a.jpg"));
        assert_eq!(unused(&folder, "a", "jpg"), folder.join("a (2).jpg"));
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// Length of the file in 100 ns, and how many pictures and seconds of sound can be read back.
    fn read_back(path: &Path) -> (usize, f64, f64) {
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None).unwrap();
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, true);
            let (mut pictures, mut shown, mut heard) = (0, 0.0_f64, 0.0_f64);
            loop {
                let (mut index, mut flags, mut time, mut sample) = (0, 0, 0, None);
                let any = MF_SOURCE_READER_ANY_STREAM.0 as u32;
                reader
                    .ReadSample(any, 0, Some(&mut index), Some(&mut flags), Some(&mut time), Some(&mut sample))
                    .unwrap();
                if let Some(sample) = sample {
                    let end = (time + sample.GetSampleDuration().unwrap_or(0)) as f64 / SECOND as f64;
                    let kind = reader.GetCurrentMediaType(index).unwrap().GetGUID(&MF_MT_MAJOR_TYPE).unwrap();
                    if kind == MFMediaType_Video {
                        (pictures, shown) = (pictures + 1, shown.max(end));
                    } else {
                        heard = heard.max(end);
                    }
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 && (pictures > 0) {
                    // Both streams end within a moment of each other; read until neither gives more.
                    let mut left = 0;
                    for stream in 0..2 {
                        let mut more = None;
                        let mut f = 0;
                        if reader.ReadSample(stream, 0, None, Some(&mut f), None, Some(&mut more)).is_ok() {
                            left += usize::from(more.is_some());
                        }
                    }
                    if left == 0 {
                        return (pictures, shown, heard);
                    }
                }
            }
        }
    }

    #[test]
    fn a_recording_plays_back_with_sound_through_gaps() {
        sound::with_com(|| {
            unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.unwrap();
            let folder = scratch("video");
            let path = folder.join("test.mp4");
            let (send, inbox) = std::sync::mpsc::sync_channel(4);
            let progress = Progress::default();
            let end = std::thread::scope(|s| {
                let (path, progress) = (&path, &progress);
                let writer = s.spawn(move || sound::with_com(|| save(path, true, &inbox, progress)));
                let picture = vec![128; SIZE];
                // Four seconds. The camera is gone in the third, and the microphone in the second.
                for i in 0..120_i64 {
                    let time = 77 * SECOND + i * SECOND / 30;
                    if !(60..90).contains(&i) {
                        send.send(Piece::Picture(time, picture.clone())).unwrap();
                    }
                    if !(30..60).contains(&i) {
                        send.send(Piece::Sound(time, vec![900; 1600 * 2])).unwrap();
                    }
                }
                drop(send);
                writer.join().unwrap()
            });
            assert_eq!(end, End { file: Some(path.clone()), problem: String::new() });
            let (pictures, shown, heard) = read_back(&path);
            assert!((118..=122).contains(&pictures), "{pictures} pictures");
            assert!((shown - 4.0).abs() < 0.1 && (heard - 4.0).abs() < 0.1, "{shown} s shown, {heard} s heard");
            std::fs::remove_dir_all(folder).unwrap();
            let _ = unsafe { MFShutdown() };
        });
    }

    #[test]
    fn no_picture_means_no_file() {
        let path = scratch("none").join("test.mp4");
        let recorder = Recorder::start(path.clone(), Mic::Off);
        let progress = recorder.progress.clone();
        drop(recorder);
        let end = progress.end.lock().unwrap().clone().unwrap();
        assert!(end.file.is_none() && !end.problem.is_empty() && !path.exists());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
