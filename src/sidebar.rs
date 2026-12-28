//! Everything on the right of the window: looks, sliders, camera and settings.

use crate::app::{App, BUILT_IN};
use crate::camera::{Camera, Command, Control, SMOOTH_EXPOSURE};
use crate::filter::Back;
use crate::settings;
use crate::vcam::Setup;
use eframe::egui::{self, Color32, RichText, Slider};

const RED: Color32 = Color32::from_rgb(240, 140, 120);

impl App {
    pub fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.heading("GlowCam");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.checkbox(&mut self.look.on, "Filters on");
            });
        });
        ui.separator();
        self.looks(ui);
        ui.add_space(6.0);

        let look = &mut self.look;
        ui.add_enabled_ui(look.on, |ui| {
            section(ui, "Skin");
            amount(ui, "Smoothing", &mut look.smoothing, 0.0);
            amount(ui, "Keep texture", &mut look.texture, 0.0);
            amount(ui, "Remove spots", &mut look.spots, 0.0);
            amount(ui, "Tan", &mut look.tan, 0.0);
            section(ui, "Eyes and teeth");
            amount(ui, "Brighten eyes", &mut look.eyes, 0.0);
            amount(ui, "Whiten teeth", &mut look.teeth, 0.0);
            section(ui, "Makeup");
            tint(ui, "Lipstick", &mut look.lips, &mut look.lip_colour);
            tint(ui, "Blush", &mut look.blush, &mut look.blush_colour);
            tint(ui, "Eye colour", &mut look.iris, &mut look.iris_colour);
            section(ui, "Shape");
            amount(ui, "Bigger eyes", &mut look.big_eyes, 0.0);
            amount(ui, "Slimmer face", &mut look.slim, 0.0);
            section(ui, "Light and colour");
            amount(ui, "Auto light", &mut look.auto_light, 0.0);
            amount(ui, "Less grain", &mut look.grain, 0.0);
            amount(ui, "Face light", &mut look.light, 0.0);
            amount(ui, "Glow", &mut look.glow, 0.0);
            amount(ui, "Warmth", &mut look.warmth, -1.0);
            amount(ui, "Contrast", &mut look.contrast, 0.0);
        });

        self.background(ui);
        self.other_apps(ui);

        let look = &mut self.look;
        section(ui, "View");
        ui.horizontal(|ui| {
            let hint = "Zooms in on your face and follows it when you move.";
            ui.checkbox(&mut look.framing, "Auto framing").on_hover_text(hint);
            if look.framing {
                ui.add(Slider::new(&mut look.framing_close, 0.0..=1.0).show_value(false).text("Closer"));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut look.mirror, "Mirror");
            ui.checkbox(&mut look.split, "Before / after");
            ui.checkbox(&mut look.show_mask, "Show skin mask");
        });
        if look.split {
            ui.add(Slider::new(&mut look.split_at, 0.02..=0.98).show_value(false).text("Divider"));
        }

        self.camera_part(ui);
        self.program(ui);
        ui.add_space(12.0);
    }

    fn looks(&mut self, ui: &mut egui::Ui) {
        let names: Vec<String> = (BUILT_IN.iter().map(|(name, _)| (*name).to_owned()))
            .chain(self.settings.presets.iter().map(|p| p.name.clone()))
            .collect();
        ui.horizontal_wrapped(|ui| {
            for (i, name) in names.iter().enumerate() {
                let mine = i.checked_sub(BUILT_IN.len());
                let inside = match mine {
                    Some(m) => self.look.switched(self.settings.presets[m].look),
                    None => self.look.restyled(BUILT_IN[i].1),
                };
                let mut button = ui.add(egui::Button::selectable(self.look == inside, name));
                if self.settings.hotkeys && i < 9 {
                    button = button.on_hover_text(format!("Ctrl+Alt+{}", i + 1));
                }
                if button.clicked() {
                    self.use_preset(i);
                }
                if let Some(m) = mine {
                    button.context_menu(|ui| {
                        if ui.button("Save the current look here").clicked() {
                            self.keep_preset(name.clone());
                            ui.close();
                        }
                        if ui.button("Delete").clicked() {
                            self.deleting = Some(m);
                            ui.close();
                        }
                    });
                }
            }
            if self.naming.is_none() && ui.button("+ Save look").clicked() {
                self.naming = Some(String::new());
            }
        });
        if let Some(mut name) = self.naming.take() {
            let mut open = true;
            ui.horizontal(|ui| {
                let hint = "Name, such as Work";
                let field = ui.add(egui::TextEdit::singleline(&mut name).hint_text(hint).desired_width(150.0).char_limit(24));
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if name.is_empty() && !field.has_focus() && !field.lost_focus() {
                    field.request_focus();
                }
                let tidy = name.trim();
                let taken = BUILT_IN.iter().any(|(built_in, _)| built_in.eq_ignore_ascii_case(tidy));
                let good = !tidy.is_empty() && !taken;
                if ui.add_enabled(good, egui::Button::new("Save")).clicked() || (enter && good) {
                    self.keep_preset(tidy.to_owned());
                    open = false;
                }
                open &= !ui.button("Cancel").clicked();
            });
            self.naming = Some(name).filter(|_| open);
        }
        if let Some(m) = self.deleting {
            let Some(name) = self.settings.presets.get(m).map(|p| p.name.clone()) else {
                self.deleting = None;
                return;
            };
            ui.horizontal(|ui| {
                ui.label(format!("Delete {name}?"));
                if ui.button("Delete").clicked() {
                    self.settings.presets.remove(m);
                    self.deleting = None;
                }
                if ui.button("Keep").clicked() {
                    self.deleting = None;
                }
            });
        } else if !self.settings.presets.is_empty() {
            ui.weak("Right-click your own looks to change or delete them.");
        }
    }

    fn background(&mut self, ui: &mut egui::Ui) {
        section(ui, "Background");
        let mut choose = false;
        ui.horizontal(|ui| {
            for (name, back) in
                [("Real", Back::Real), ("Blur", Back::Blur), ("Colour", Back::Colour), ("Picture", Back::Picture)]
            {
                if ui.selectable_label(self.look.back == back, name).clicked() {
                    choose = back == Back::Picture && self.settings.backdrop.is_none();
                    if !choose {
                        self.look.back = back;
                    }
                }
            }
        });
        match self.look.back {
            Back::Blur => amount(ui, "Blur", &mut self.look.back_blur, 0.0),
            Back::Colour => {
                swatch(ui, &mut self.look.back_colour);
            }
            Back::Picture => {
                ui.horizontal(|ui| {
                    choose |= ui.button("Choose picture").clicked();
                    let name = self.settings.backdrop.as_ref().and_then(|p| p.file_name()).unwrap_or_default();
                    ui.add(egui::Label::new(name.to_string_lossy()).truncate());
                });
            }
            Back::Real => {}
        }
        if !self.backdrop_problem.is_empty() {
            ui.colored_label(RED, &self.backdrop_problem);
        }
        if choose {
            if let Some(path) = rfd::FileDialog::new().add_filter("Pictures", &["jpg", "jpeg", "png"]).pick_file() {
                if self.load_backdrop(&path) {
                    self.look.back = Back::Picture;
                }
            }
        }
    }

    fn other_apps(&mut self, ui: &mut egui::Ui) {
        section(ui, "Use in Zoom and Discord");
        let camera = &mut self.virtual_camera;
        if camera.is_asking() {
            ui.label("Waiting for Windows…");
        } else if camera.setup == Setup::Ready {
            let mut on = camera.is_on();
            ui.horizontal(|ui| {
                if ui.checkbox(&mut on, "Virtual camera").changed() {
                    camera.switch(on);
                    self.settings.virtual_camera = on;
                }
                let hint = "Takes GlowCam off Windows' list of cameras. You can set it up again later.";
                if ui.small_button("Remove").on_hover_text(hint).clicked() {
                    let ctx = ui.ctx().clone();
                    camera.ask_admin("--remove-camera", move || ctx.request_repaint());
                }
            });
            if on && camera.problem.lock().unwrap().is_empty() {
                let in_use = camera.viewer().is_some();
                ui.weak(if in_use { "An app is using it now." } else { "Pick GlowCam as the camera in your app." });
            }
        } else {
            let (label, hint) = if camera.setup == Setup::Old {
                ("Update virtual camera", "The camera was set up by another version of GlowCam.")
            } else {
                ("Set up virtual camera", "Adds GlowCam to Windows' list of cameras.")
            };
            if ui.button(label).on_hover_text(hint).clicked() {
                let ctx = ui.ctx().clone();
                camera.ask_admin("--install-camera", move || ctx.request_repaint());
            }
            ui.weak("Windows will ask for permission once.");
        }
        let problem = camera.problem.lock().unwrap();
        if !problem.is_empty() {
            ui.colored_label(RED, problem.as_str());
        }
    }

    fn camera_part(&mut self, ui: &mut egui::Ui) {
        let Some(camera) = &self.camera else { return };
        let cameras = camera.shared.cameras.lock().unwrap().clone();
        let using = camera.shared.using.lock().unwrap().clone();
        let controls = camera.shared.controls.lock().unwrap().clone();
        if cameras.is_empty() {
            return;
        }
        section(ui, "Camera");
        let (mut again, mut told) = (false, None);
        ui.horizontal(|ui| {
            let name = cameras.iter().find(|(_, id)| *id == using).map_or("", |(name, _)| name);
            egui::ComboBox::from_id_salt("camera").width(190.0).truncate().selected_text(name).show_ui(ui, |ui| {
                for (name, id) in &cameras {
                    if ui.selectable_label(*id == using, name).clicked() && *id != using {
                        self.settings.camera = Some(id.clone());
                        again = true;
                    }
                }
            });
            again |= ui.button("Refresh").on_hover_text("Look for cameras again").clicked();
        });
        if self.settings.camera.as_ref().is_some_and(|id| *id != using) && !again {
            ui.weak("The camera you chose is not plugged in, so another one is used.");
        }
        smooth_motion(ui, &controls, &mut told);
        for control in &controls {
            camera_control(ui, camera, control, &mut told);
        }
        if !controls.is_empty() && ui.button("Reset camera").clicked() {
            told = Some(Command::Reset);
        }
        if let Some(command) = told {
            self.control(command);
        }
        if again {
            self.open_camera();
        }
    }

    fn program(&mut self, ui: &mut egui::Ui) {
        if self.is_demo() {
            return;
        }
        section(ui, "GlowCam");
        let hint = "Closing the window leaves an icon beside the clock. The webcam is off until an app uses it.";
        ui.checkbox(&mut self.settings.stay, "Keep running when closed").on_hover_text(hint);
        let hint = "Starts as an icon beside the clock, with the webcam off until an app uses it.";
        if ui.checkbox(&mut self.starts_with_windows, "Start with Windows").on_hover_text(hint).changed() {
            if let Err(e) = settings::start_with_windows(self.starts_with_windows) {
                self.save_problem = format!("Windows did not allow that: {e}");
            }
            self.starts_with_windows = settings::starts_with_windows();
        }
        let hint = "Ctrl+Alt+1 to 9 for looks, Ctrl+Alt+F for filters, Ctrl+Alt+B for blur.";
        ui.checkbox(&mut self.settings.hotkeys, "Hotkeys in every app").on_hover_text(hint);
        if self.settings.hotkeys && self.keys_taken {
            ui.colored_label(RED, "Another program already uses some of the hotkeys.");
        }
        if !self.save_problem.is_empty() {
            ui.colored_label(RED, &self.save_problem);
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(RichText::new(title).strong());
}

fn amount(ui: &mut egui::Ui, label: &str, value: &mut f32, min: f32) {
    let percent = Slider::new(value, min..=1.0)
        .custom_formatter(|v, _| format!("{:.0}%", v * 100.0))
        .custom_parser(|s| s.trim_end_matches('%').trim().parse::<f64>().ok().map(|v| v / 100.0));
    ui.add(percent.text(label));
}

fn tint(ui: &mut egui::Ui, label: &str, value: &mut f32, colour: &mut [f32; 3]) {
    ui.horizontal(|ui| {
        amount(ui, label, value, 0.0);
        swatch(ui, colour);
    });
}

/// Only writes the colour back when it was changed: the round trip through bytes is not exact.
fn swatch(ui: &mut egui::Ui, colour: &mut [f32; 3]) {
    let mut bytes = colour.map(|v| (v * 255.0).round() as u8);
    if ui.color_edit_button_srgb(&mut bytes).changed() {
        *colour = bytes.map(|v| f32::from(v) / 255.0);
    }
}

/// Auto exposure slows the camera right down in a dim room. This trades some light for 30 fps.
fn smooth_motion(ui: &mut egui::Ui, controls: &[Control], told: &mut Option<Command>) {
    let Some(exposure) = controls.iter().find(|c| c.name == "Exposure" && c.auto.is_some()) else {
        return;
    };
    let mut on = exposure.auto == Some(false) && exposure.value <= SMOOTH_EXPOSURE;
    let hint = "Keeps the picture at full speed in a dim room. It will look darker.";
    if ui.checkbox(&mut on, "Smooth motion").on_hover_text(hint).changed() {
        *told = Some(if on {
            Command::Value("Exposure", SMOOTH_EXPOSURE.clamp(exposure.min, exposure.max))
        } else {
            Command::Auto("Exposure", true)
        });
    }
}

fn camera_control(ui: &mut egui::Ui, camera: &Camera, control: &Control, told: &mut Option<Command>) {
    let mut value = control.value;
    ui.horizontal(|ui| {
        let slider = Slider::new(&mut value, control.min..=control.max).step_by(control.step).text(control.name);
        if ui.add(slider).changed() {
            // Shown straight away; the camera thread reads back what the camera accepted.
            for c in camera.shared.controls.lock().unwrap().iter_mut().filter(|c| c.name == control.name) {
                c.value = value;
            }
            *told = Some(Command::Value(control.name, value));
        }
        if let Some(mut auto) = control.auto {
            if ui.checkbox(&mut auto, "Auto").changed() {
                *told = Some(Command::Auto(control.name, auto));
            }
        }
    });
}
