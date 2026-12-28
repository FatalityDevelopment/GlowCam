//! The microphone, as evenly timed pieces of 48 kHz stereo sound.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ,
};
use windows::core::{HSTRING, PWSTR, Result};

pub const RATE: u32 = 48_000;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum Mic {
    Off,
    /// Whichever one Windows uses.
    #[default]
    Usual,
    /// One chosen by Windows' id for it.
    Chosen(String),
}

fn devices() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn text(from: PWSTR) -> String {
    let text = unsafe { from.to_string() }.unwrap_or_default();
    unsafe { CoTaskMemFree(Some(from.0.cast())) };
    text
}

/// Every microphone that is plugged in, as its name and Windows' id for it.
pub fn microphones() -> Vec<(String, String)> {
    // On a thread of its own, as the window's thread talks to Windows in another way.
    let look = || -> Result<Vec<(String, String)>> {
        let mut found = Vec::new();
        unsafe {
            let all = devices()?.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
            for i in 0..all.GetCount()? {
                let device = all.Item(i)?;
                let name = device.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?.to_string();
                found.push((name, text(device.GetId()?)));
            }
        }
        Ok(found)
    };
    std::thread::spawn(move || with_com(look).unwrap_or_default()).join().unwrap_or_default()
}

pub fn with_com<T>(work: impl FnOnce() -> T) -> T {
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let out = work();
    if com {
        unsafe { CoUninitialize() };
    }
    out
}

/// Listens until `stop`, handing over each piece with the time of its first sample, in 100 ns on
/// Windows' own clock. A microphone that is unplugged is tried again every second.
/// `trouble` hears why there is no sound, and an empty text once there is.
pub fn listen(mic: &Mic, stop: &AtomicBool, give: impl Fn(i64, Vec<i16>), trouble: impl Fn(&str)) {
    with_com(|| {
        while !stop.load(Ordering::Relaxed) {
            if listen_once(mic, stop, &give, &trouble).is_err() {
                trouble("The microphone is not working, so there is no sound right now.");
            }
            for _ in 0..10 {
                if !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    });
}

fn listen_once(mic: &Mic, stop: &AtomicBool, give: &impl Fn(i64, Vec<i16>), trouble: &impl Fn(&str)) -> Result<()> {
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 2,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 4,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    unsafe {
        let device = match mic {
            Mic::Chosen(id) => devices()?.GetDevice(&HSTRING::from(id))?,
            _ => devices()?.GetDefaultAudioEndpoint(eCapture, eConsole)?,
        };
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        // Windows converts from whatever the microphone gives.
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000, 0, &format, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        trouble("");
        while !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
            while capture.GetNextPacketSize()? > 0 {
                let (mut data, mut count, mut flags, mut time) = (std::ptr::null_mut(), 0, 0, 0);
                capture.GetBuffer(&mut data, &mut count, &mut flags, None, Some(&mut time))?;
                let length = count as usize * 2;
                let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null();
                let sound = if silent {
                    vec![0; length]
                } else {
                    // SAFETY: Windows keeps this many samples there until ReleaseBuffer.
                    std::slice::from_raw_parts(data.cast::<i16>(), length).to_vec()
                };
                capture.ReleaseBuffer(count)?;
                give(time as i64, sound);
            }
        }
        client.Stop()
    }
}
