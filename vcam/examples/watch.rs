//! Watches GlowCam's virtual camera for a few seconds and prints numbers.
//!   watch          loads the camera file directly, so nothing has to be installed
//!   watch device   finds the installed camera through Windows, as Zoom would; `device 2` is GlowCam 2
//! Add a file name to also save one picture as a .ppm.

use glowcam_link::{CLSID, HEIGHT, WIDTH};
use std::time::{Duration, Instant};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, IClassFactory};
use windows::core::{GUID, Interface, PWSTR, Result};

fn installed(wanted: &str) -> Result<Option<IMFMediaSource>> {
    unsafe {
        let mut want = None;
        MFCreateAttributes(&mut want, 1)?;
        let want = want.unwrap();
        want.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID)?;
        let (mut list, mut count) = (std::ptr::null_mut(), 0);
        MFEnumDeviceSources(&want, &mut list, &mut count)?;
        let mut found = None;
        for device in std::slice::from_raw_parts(list, count as usize).iter().flatten() {
            let (mut name, mut length) = (PWSTR::null(), 0);
            device.GetAllocatedString(&MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, &mut name, &mut length)?;
            let name = name.to_string().unwrap_or_default();
            println!("camera: {name}");
            if name.split(" (").next() == Some(wanted) {
                found = Some(device.ActivateObject()?);
            }
        }
        Ok(found)
    }
}

fn direct() -> Result<IMFMediaSource> {
    unsafe {
        let mut raw = std::ptr::null_mut();
        glowcam_vcam::DllGetClassObject(&GUID::from_u128(CLSID), &IClassFactory::IID, &mut raw).ok()?;
        let activate: IMFActivate = IClassFactory::from_raw(raw).CreateInstance(None)?;
        activate.ActivateObject()
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
    }
    let source = if args.iter().any(|a| a == "device") {
        let number = args.iter().find(|a| a.parse::<u32>().is_ok());
        let wanted = number.map_or("GlowCam".into(), |n| format!("GlowCam {n}"));
        let Some(source) = installed(&wanted)? else {
            println!("{wanted} is not in the list");
            return Ok(());
        };
        source
    } else {
        direct()?
    };
    let reader = unsafe { MFCreateSourceReaderFromMediaSource(&source, None)? };
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let (began, mut frames, mut blanks, mut changes) = (Instant::now(), 0, 0, 0);
    let mut last = Vec::new();
    while began.elapsed() < Duration::from_secs(6) {
        let (mut flags, mut sample) = (0, None);
        unsafe { reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))? };
        let Some(sample) = sample else { continue };
        let buffer = unsafe { sample.ConvertToContiguousBuffer()? };
        let (mut at, mut length) = (std::ptr::null_mut(), 0);
        unsafe { buffer.Lock(&mut at, None, Some(&mut length))? };
        let bytes = unsafe { std::slice::from_raw_parts(at, length as usize) }.to_vec();
        unsafe { buffer.Unlock()? };
        frames += 1;
        blanks += u32::from(bytes.iter().take((WIDTH * HEIGHT) as usize).all(|v| *v == 40));
        changes += u32::from(bytes != last);
        last = bytes;
    }
    let fps = f64::from(frames) / began.elapsed().as_secs_f64();
    let light = last.iter().take((WIDTH * HEIGHT) as usize).map(|v| u64::from(*v)).sum::<u64>();
    let light = light * 100 / u64::from(WIDTH * HEIGHT) / 255;
    println!("{fps:.1} fps, {frames} pictures, {changes} new, {blanks} blank, {light}% bright");
    if let Some(path) = args.iter().find(|a| a.ends_with(".ppm")) {
        std::fs::write(path, ppm(&last)).expect("could not save the picture");
    }
    unsafe { source.Shutdown() }
}

fn ppm(nv12: &[u8]) -> Vec<u8> {
    let (w, h) = (WIDTH as usize, HEIGHT as usize);
    let mut out = format!("P6 {w} {h} 255\n").into_bytes();
    for y in 0..h {
        for x in 0..w {
            let light = (f32::from(nv12[y * w + x]) - 16.0) * 1.164;
            let at = w * h + y / 2 * w + x / 2 * 2;
            let (cb, cr) = (f32::from(nv12[at]) - 128.0, f32::from(nv12[at + 1]) - 128.0);
            let rgb = [light + 1.793 * cr, light - 0.213 * cb - 0.533 * cr, light + 2.112 * cb];
            out.extend(rgb.map(|v| v.clamp(0.0, 255.0) as u8));
        }
    }
    out
}
