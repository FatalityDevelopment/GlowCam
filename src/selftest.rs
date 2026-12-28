//! `glowcam --selftest`: runs the real camera for a few seconds and writes numbers only, no
//! pictures, to glowcam-selftest.txt.

use crate::camera::{Camera, Command, SMOOTH_EXPOSURE};
use crate::filter::{Filter, Look, Scene, headless};
use eframe::wgpu;
use std::fmt::Write;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// `quick` leaves the camera's settings alone, so it can run beside an open GlowCam window.
pub fn run(quick: bool) {
    let report = report(quick);
    println!("{report}");
    let _ = std::fs::write("glowcam-selftest.txt", report);
}

fn report(quick: bool) -> String {
    let mut out = String::new();
    let Some((device, queue, gpu)) = headless() else {
        return "No graphics device was found.".into();
    };
    let camera = Camera::open(None, Default::default(), || {});
    let shared = &camera.shared;
    let began = Instant::now();
    while shared.frames.load(Ordering::Relaxed) == 0 && began.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let _ = writeln!(out, "graphics      {gpu}");
    let _ = writeln!(out, "first frame   {} ms", began.elapsed().as_millis());

    let mut filter = Filter::new(&device);
    let (mut last, mut times) = (0, Vec::new());
    let (start, first) = (Instant::now(), shared.frames.load(Ordering::Relaxed));
    let mut size = (0, 0);
    while start.elapsed() < Duration::from_secs(8) {
        let frame = shared.frame.lock().unwrap().clone();
        if let Some(frame) = frame.filter(|f| f.seq != last) {
            last = frame.seq;
            size = (frame.width, frame.height);
            let face = shared.sightings.lock().unwrap().back().and_then(|s| s.1);
            let t = Instant::now();
            filter.upload(&device, &queue, &frame);
            filter.render(&device, &queue, &Look::NATURAL, &Scene::whole(face, 1.0), false);
            let _ = device.poll(wgpu::PollType::wait_indefinitely());
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let seconds = start.elapsed().as_secs_f64();
    let frames = shared.frames.load(Ordering::Relaxed) - first;
    let checks = shared.face_checks.load(Ordering::Relaxed);
    let found = shared.faces_found.load(Ordering::Relaxed);
    let _ = writeln!(out, "picture       {}x{} at {:.1} fps", size.0, size.1, frames as f64 / seconds);
    if !times.is_empty() {
        times.sort_by(f64::total_cmp);
        let _ = writeln!(
            out,
            "filter        {:.2} ms typical, {:.2} ms slowest 5%",
            times[times.len() / 2],
            times[times.len() * 95 / 100]
        );
    }
    let each = shared.face_micros.load(Ordering::Relaxed) as f64 / 1000.0 / checks.max(1) as f64;
    let _ = writeln!(out, "face checks   {checks}, face found in {found}, {each:.1} ms each");
    shared.want_background.store(true, Ordering::Relaxed);
    shared.want_cutout.store(true, Ordering::Relaxed);
    std::thread::sleep(Duration::from_secs(4));
    let cutout = shared.cutouts.lock().unwrap().back().cloned();
    shared.want_cutout.store(false, Ordering::Relaxed);
    let cutouts = shared.cutout_count.load(Ordering::Relaxed);
    let each = shared.cutout_micros.load(Ordering::Relaxed) as f64 / 1000.0 / cutouts.max(1) as f64;
    let _ = writeln!(out, "backgrounds   {cutouts} outlines, {each:.1} ms each");
    if let Some(cutout) = cutout {
        let mask = &cutout.mask.2;
        let person = mask.iter().filter(|v| **v > 127).count() * 100 / mask.len().max(1);
        let light: u64 = cutout.frame.data.as_chunks::<4>().0.iter().map(|px| u64::from(px[1])).sum();
        let light = light * 4 * 100 / 255 / cutout.frame.data.len().max(1) as u64;
        let _ = writeln!(out, "in view       person fills {person}%, picture is {light}% bright");
    }
    let exposure = |command| {
        let _ = camera.commands.send(command);
        std::thread::sleep(Duration::from_secs(1));
    };
    let had = shared.controls.lock().unwrap().iter().find(|c| c.name == "Exposure").cloned();
    if let Some(had) = had.filter(|_| !quick) {
        exposure(Command::Value("Exposure", SMOOTH_EXPOSURE));
        let (before, t) = (shared.frames.load(Ordering::Relaxed), Instant::now());
        std::thread::sleep(Duration::from_secs(3));
        let frames = shared.frames.load(Ordering::Relaxed) - before;
        let _ = writeln!(out, "smooth motion {:.1} fps", frames as f64 / t.elapsed().as_secs_f64());
        exposure(Command::Value("Exposure", had.value));
        // Left on automatic, even if a crash had left it otherwise.
        exposure(Command::Auto("Exposure", had.auto.is_some()));
    }
    for c in shared.controls.lock().unwrap().iter() {
        let auto = if c.auto.is_some() { ", has auto" } else { "" };
        let _ = writeln!(out, "control       {} {}..{}{auto}", c.name, c.min, c.max);
    }
    for note in shared.notes.lock().unwrap().iter() {
        let _ = writeln!(out, "note          {note}");
    }
    let status = shared.status.lock().unwrap();
    if !status.is_empty() {
        let _ = writeln!(out, "status        {status}");
    }
    out
}
