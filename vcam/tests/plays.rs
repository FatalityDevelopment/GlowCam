//! Opens the camera the way an app would, without installing it.

use glowcam_link::{CLSID, HEIGHT, Link, NAME, SIZE, WIDTH};
use std::time::{Duration, Instant};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, IClassFactory};
use windows::core::{GUID, Interface};

fn next(reader: &IMFSourceReader) -> Vec<u8> {
    let any = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    for _ in 0..20 {
        let (mut flags, mut sample) = (0, None);
        unsafe { reader.ReadSample(any, 0, None, Some(&mut flags), None, Some(&mut sample)).unwrap() };
        assert_eq!(flags & MF_SOURCE_READERF_ERROR.0 as u32, 0);
        let Some(sample) = sample else { continue };
        let buffer = unsafe { sample.ConvertToContiguousBuffer().unwrap() };
        let (mut at, mut length) = (std::ptr::null_mut(), 0);
        unsafe { buffer.Lock(&mut at, None, Some(&mut length)).unwrap() };
        let bytes = unsafe { std::slice::from_raw_parts(at, length as usize) }.to_vec();
        unsafe { buffer.Unlock().unwrap() };
        return bytes;
    }
    panic!("no picture came");
}

#[test]
fn an_app_can_open_it_and_gets_glowcams_pictures() {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).unwrap();
        MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        let mut raw = std::ptr::null_mut();
        let class = GUID::from_u128(CLSID);
        glowcam_vcam::DllGetClassObject(&class, &IClassFactory::IID, &mut raw).unwrap();
        let factory = IClassFactory::from_raw(raw);
        let activate: IMFActivate = factory.CreateInstance(None).unwrap();
        assert_eq!(activate.GetGUID(&MFT_TRANSFORM_CLSID_Attribute).unwrap(), class);
        let source: IMFMediaSource = activate.ActivateObject().unwrap();
        let reader = MFCreateSourceReaderFromMediaSource(&source, None).unwrap();

        assert!(Link::open(NAME).is_err(), "nothing may be sent before the camera is in use");
        let first = next(&reader);
        assert_eq!(first.len(), SIZE);
        assert!(first[..(WIDTH * HEIGHT) as usize].iter().all(|v| *v == 40), "blank without GlowCam");

        let app = Link::open(NAME).expect("in use now");
        assert!(app.has_reader());
        let mut picture = vec![90; SIZE];
        picture[SIZE - 1] = 201;
        app.write(&picture);
        assert!((0..5).any(|_| next(&reader) == picture), "the picture did not arrive");

        // About 30 a second, even when a new picture is always waiting.
        let began = Instant::now();
        for _ in 0..30 {
            app.write(&picture);
            next(&reader);
        }
        let took = began.elapsed();
        assert!(took > Duration::from_millis(800) && took < Duration::from_millis(1500), "{took:?}");

        std::thread::sleep(Duration::from_millis(1600));
        let late = (0..5).map(|_| next(&reader)).next_back().unwrap();
        assert!(late[..100].iter().all(|v| *v == 40), "a stopped GlowCam must not leave a frozen picture");

        source.Shutdown().unwrap();
        drop((reader, source, activate, factory, app));
        std::thread::sleep(Duration::from_millis(200));
        assert!(Link::open(NAME).is_err(), "the memory must be gone");
        assert_eq!(glowcam_vcam::DllCanUnloadNow().0, 0, "everything must be let go");
    }
}
