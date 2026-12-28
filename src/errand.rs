//! Photos and recordings an AI agent asks for. They take a moment, so the call waits here, not on the
//! window's thread, until the file is there or it is clear that it will not be.

use crate::app::App;
use crate::record::{End, Progress};
use crate::remote::Call;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// The webcam may have to start, and the timer may be on.
const TO_TAKE: Duration = Duration::from_secs(20);
/// A long recording's file takes a moment to finish.
const TO_FINISH: Duration = Duration::from_secs(60);

pub enum Errand {
    Photo,
    /// With the recording there was before, which is not the one waited for.
    Start(Option<Arc<Progress>>),
    Stop(Arc<Progress>),
}

type Answer = Result<String, String>;

/// How long a recording is so far.
pub fn seconds(recording: &Progress) -> f64 {
    recording.length.load(Ordering::Relaxed) as f64 / 1000.0
}

/// Whether nothing but silence has come from the microphone, as when it is muted.
pub fn is_silent(recording: &Progress) -> bool {
    recording.length.load(Ordering::Relaxed) > 4000 && !recording.heard.load(Ordering::Relaxed)
}

fn finished(end: &End, recording: &Progress) -> Answer {
    let Some(file) = &end.file else {
        let why = if end.problem.is_empty() { "No picture came from the webcam." } else { &end.problem };
        return Err(format!("There is no video. {why}"));
    };
    let mut told = Map::new();
    told.insert("saved".into(), json!(file));
    told.insert("seconds".into(), json!(seconds(recording)));
    let trouble = recording.trouble.lock().unwrap();
    let problems: Vec<&str> = [end.problem.as_str(), trouble.as_str()].into_iter().filter(|p| !p.is_empty()).collect();
    if !problems.is_empty() {
        told.insert("problem".into(), json!(problems.join(" ")));
    }
    Ok(Value::Object(told).to_string())
}

/// What to say about a recording that was started, once there is something to say.
fn started(recording: &Progress) -> Option<Answer> {
    if let Some(end) = &*recording.end.lock().unwrap() {
        return Some(Err(format!("The recording ended at once. {}", end.problem)));
    }
    let going = recording.length.load(Ordering::Relaxed) > 0;
    going.then(|| Ok("Recording. recording_stop ends it and says where the video is.".into()))
}

impl App {
    /// Sets out on what `tool` asks for, or says why not.
    pub fn set_out(&mut self, tool: &str) -> Result<Errand, String> {
        let starting = self.errands.iter().any(|(_, errand, _)| matches!(errand, Errand::Start(_)));
        match (tool, self.recording().is_some() || starting) {
            ("photo_take", _) if self.is_photo_coming() => Err("A photo is being taken already.".into()),
            ("photo_take", _) => {
                self.studio.board.state.lock().unwrap().photo = None;
                self.take_photo();
                Ok(Errand::Photo)
            }
            ("recording_start", true) => Err("It is recording already.".into()),
            ("recording_start", false) => {
                let before = self.state.recording.clone();
                self.start_or_stop();
                Ok(Errand::Start(before))
            }
            (_, true) => match self.state.recording.clone().filter(|_| self.recording().is_some()) {
                Some(recording) => {
                    self.start_or_stop();
                    Ok(Errand::Stop(recording))
                }
                None => Err("The recording is only just starting. Try again in a moment.".into()),
            },
            (_, false) => Err("Nothing is being recorded.".into()),
        }
    }

    fn is_photo_coming(&self) -> bool {
        self.photo_due.is_some() || self.errands.iter().any(|(_, errand, _)| matches!(errand, Errand::Photo))
    }

    /// Why no picture may have come.
    fn webcam_trouble(&self) -> String {
        let status = self.camera.as_ref().map(|c| c.shared.status.lock().unwrap().clone()).unwrap_or_default();
        if status.is_empty() { "No picture came from the webcam.".into() } else { status }
    }

    fn look_after(&mut self, errand: &Errand, waited: Duration) -> Option<Answer> {
        let late = waited > if matches!(errand, Errand::Stop(_)) { TO_FINISH } else { TO_TAKE };
        match errand {
            Errand::Photo => {
                let photo = self.studio.board.state.lock().unwrap().photo.clone();
                match photo {
                    Some(photo) => Some(photo.map(|path| json!({ "saved": path }).to_string())),
                    None if late => {
                        // Or it would be taken whenever the webcam comes back.
                        self.give_up_photo();
                        Some(Err(format!("No photo was taken. {}", self.webcam_trouble())))
                    }
                    None => None,
                }
            }
            Errand::Start(before) => {
                let now = self.studio.board.state.lock().unwrap().recording.clone();
                let new = now.filter(|now| before.as_ref().is_none_or(|before| !Arc::ptr_eq(before, now)));
                let answer = new.as_deref().and_then(started);
                if answer.is_none() && late {
                    if self.recording().is_some() {
                        self.start_or_stop();
                    }
                    return Some(Err(format!("Nothing is being recorded. {}", self.webcam_trouble())));
                }
                answer
            }
            Errand::Stop(recording) => {
                let end = recording.end.lock().unwrap().clone();
                match end {
                    Some(end) => Some(finished(&end, recording)),
                    None if late => Some(Err("It has stopped, but the file is still being finished.".into())),
                    None => None,
                }
            }
        }
    }

    /// Answers the calls whose errand is done.
    pub fn mind_errands(&mut self) {
        for (call, errand, since) in std::mem::take(&mut self.errands) {
            match self.look_after(&errand, since.elapsed()) {
                Some(answer) => call.answer(answer),
                None => self.errands.push((call, errand, since)),
            }
        }
        if !self.errands.is_empty() {
            self.ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    pub fn wait_for(&mut self, call: Call, errand: Errand) {
        self.errands.push((call, errand, Instant::now()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_has_started_once_there_is_a_picture_in_it() {
        let recording = Progress::default();
        assert!(started(&recording).is_none(), "the webcam may still be starting");
        recording.length.store(33, Ordering::Relaxed);
        assert!(started(&recording).unwrap().is_ok());
        *recording.end.lock().unwrap() = Some(End { file: None, problem: "The disk is almost full.".into() });
        assert!(started(&recording).unwrap().unwrap_err().contains("disk"));
    }

    #[test]
    fn says_where_the_video_is_and_what_went_wrong() {
        let recording = Progress::default();
        recording.length.store(1500, Ordering::Relaxed);
        let mut end = End { file: Some("a.mp4".into()), problem: String::new() };
        assert_eq!(finished(&end, &recording).unwrap(), r#"{"saved":"a.mp4","seconds":1.5}"#);
        end.problem = "The disk is almost full.".into();
        assert!(finished(&end, &recording).unwrap().contains("almost full"));
        end = End { file: None, problem: String::new() };
        assert!(finished(&end, &recording).unwrap_err().contains("No picture came"));
    }
}
