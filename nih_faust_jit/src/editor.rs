use nih_plug::prelude::*;
use nih_plug_egui::egui;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
};

use crate::{audio_file, config, presets::PresetManager, save_widget_values, DspState, DspType};

/// Data shared between the plugin and the GUI thread
pub(crate) struct EditorArcs {
    pub(crate) nih_egui_state: Arc<nih_plug_egui::EguiState>,
    pub(crate) selected_paths: Arc<RwLock<crate::SelectedPaths>>,
    pub(crate) dsp_state: Arc<RwLock<DspState>>,
    pub(crate) dsp_nvoices: Arc<RwLock<i32>>,
    pub(crate) faust_param_values: Arc<RwLock<HashMap<String, f32>>>,
    pub(crate) preset_loading: Arc<AtomicBool>,
    pub(crate) audio_file_player: Arc<RwLock<audio_file::AudioFilePlayer>>,
    pub(crate) playback_state: Arc<audio_file::PlaybackState>,
}

/// Data owned only by the GUI thread
struct EditorState {
    /// Pending file dialog result for script
    pending_script_path: Arc<RwLock<Option<PathBuf>>>,
    /// Pending file dialog result for lib path
    pending_lib_path: Arc<RwLock<Option<PathBuf>>>,
    /// Pending audio file dialog result
    pending_audio_file: Arc<RwLock<Option<PathBuf>>>,
    /// Preset manager
    preset_manager: PresetManager,
    /// Current preset name being entered for saving
    save_preset_name: String,
    /// Currently selected preset name
    selected_preset: Option<String>,
    /// Cached list of presets for current DSP
    cached_presets: Vec<String>,
    /// DSP name for which presets are cached
    cached_dsp_name: Option<String>,
    /// Cached audio input devices
    audio_inputs: Vec<String>,
    /// Cached audio output devices
    audio_outputs: Vec<String>,
    /// Cached MIDI input devices
    midi_inputs: Vec<String>,
    /// Current device configuration
    device_config: config::StandaloneConfig,
    /// Whether device lists have been enumerated
    devices_enumerated: bool,
    /// Whether config has been modified (needs restart to apply)
    config_modified: bool,
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            pending_script_path: Arc::new(RwLock::new(None)),
            pending_lib_path: Arc::new(RwLock::new(None)),
            pending_audio_file: Arc::new(RwLock::new(None)),
            preset_manager: PresetManager::new(),
            save_preset_name: String::new(),
            selected_preset: None,
            cached_presets: Vec::new(),
            cached_dsp_name: None,
            audio_inputs: Vec::new(),
            audio_outputs: Vec::new(),
            midi_inputs: Vec::new(),
            device_config: config::StandaloneConfig::load(),
            devices_enumerated: false,
            config_modified: false,
        }
    }
}

pub(crate) fn create_editor(
    arcs: EditorArcs,
    async_executor: AsyncExecutor<crate::NihFaustJit>,
) -> Option<Box<dyn Editor>> {
    nih_plug_egui::create_egui_editor(
        Arc::clone(&arcs.nih_egui_state),
        EditorState::default(),
        |_, _| {},
        move |egui_ctx, _param_setter, ed_state| {
            if arcs.nih_egui_state.is_open() {
                // Handle space bar for play/pause toggle
                if egui_ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                    let playing = arcs.playback_state.playing.load(Ordering::Relaxed);
                    arcs.playback_state.playing.store(!playing, Ordering::Relaxed);
                }

                // Handle CMD-R (macOS) or CTRL-R (other platforms) for DSP reload
                let reload_shortcut = egui_ctx.input(|i| {
                    i.key_pressed(egui::Key::R) && (i.modifiers.command || i.modifiers.ctrl)
                });
                if reload_shortcut && arcs.selected_paths.read().unwrap().dsp_script.is_some() {
                    async_executor.execute_background(crate::Tasks::ReloadDsp);
                }

                // Check for pending file dialog results
                check_pending_dialogs(&arcs, &async_executor, ed_state);

                // Top panel (DSP settings, loading):
                egui::TopBottomPanel::top("DSP loading")
                    .frame(egui::Frame::default().inner_margin(8.0))
                    .show(egui_ctx, |ui| {
                        top_panel_contents(ui, &arcs, &async_executor, ed_state);
                    });

                // Central panel (plugin's GUI):
                egui::CentralPanel::default().show(egui_ctx, |ui| {
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .scroll_bar_visibility(
                            egui::scroll_area::ScrollBarVisibility::AlwaysVisible,
                        )
                        .show(ui, |ui| match &*arcs.dsp_state.read().unwrap() {
                            DspState::NoDspScript => {
                                ui.label("-- No DSP --");
                            }
                            DspState::Failed(faust_err_msg) => {
                                ui.colored_label(egui::Color32::LIGHT_RED, faust_err_msg);
                            }
                            DspState::Loaded(dsp) => {
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                                let margin = egui::Margin {
                                    left: 0,
                                    right: 5,
                                    top: 0,
                                    bottom: 8,
                                };
                                egui::Frame::default().outer_margin(margin).show(ui, |ui| {
                                    dsp.with_widgets_mut(|widgets| {
                                        faust_jit_egui::faust_widgets_ui(ui, widgets);
                                        // Log parameter changes for debugging
                                        let storage = arcs.faust_param_values.read().unwrap();
                                        crate::log_param_changes(widgets, &storage, "");
                                        drop(storage);
                                        // Save widget values for persistence (skip if preset is loading)
                                        if !arcs.preset_loading.load(Ordering::SeqCst) {
                                            let mut storage = arcs.faust_param_values.write().unwrap();
                                            save_widget_values(widgets, &mut storage, "");
                                        }
                                    })
                                });
                            }
                        });
                });
            }
        },
    )
}

fn check_pending_dialogs(
    arcs: &EditorArcs,
    async_executor: &AsyncExecutor<crate::NihFaustJit>,
    ed_state: &mut EditorState,
) {
    // Check for pending script path
    if let Some(path) = ed_state.pending_script_path.write().unwrap().take() {
        arcs.selected_paths.write().unwrap().dsp_script = Some(path);
        async_executor.execute_background(crate::Tasks::ReloadDsp);
    }

    // Check for pending lib path
    if let Some(path) = ed_state.pending_lib_path.write().unwrap().take() {
        arcs.selected_paths.write().unwrap().dsp_lib_path = path;
    }

    // Check for pending audio file
    if let Some(path) = ed_state.pending_audio_file.write().unwrap().take() {
        async_executor.execute_background(crate::Tasks::LoadAudioFile(path));
    }
}

fn enum_combobox<T: strum::IntoEnumIterator + PartialEq + std::fmt::Debug>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash,
    selected: &mut T,
) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(format!("{:?}", selected))
        .show_ui(ui, |ui| {
            for variant in <T as strum::IntoEnumIterator>::iter() {
                let s = format!("{:?}", variant);
                ui.selectable_value(selected, variant, s);
            }
        });
}

fn top_panel_contents(
    ui: &mut egui::Ui,
    arcs: &EditorArcs,
    async_executor: &AsyncExecutor<crate::NihFaustJit>,
    ed_state: &mut EditorState,
) {
    // Setting the DSP type and (if applicable) number of voices:

    let mut nvoices = *arcs.dsp_nvoices.read().unwrap();
    let mut selected_dsp_type = DspType::from_nvoices(nvoices);
    let last_dsp_type = selected_dsp_type;
    ui.horizontal(|ui| {
        ui.label("DSP type:");
        enum_combobox(ui, "dsp-type-combobox", &mut selected_dsp_type);
        match selected_dsp_type {
            DspType::AutoDetect => {
                nvoices = -1;
                ui.label("DSP type and number of voices will be detected from script metadata");
            }
            DspType::Effect => {
                nvoices = 0;
                ui.label("DSP will be loaded as monophonic effect");
            }
            DspType::Instrument => {
                if selected_dsp_type != last_dsp_type {
                    // If we just changed dsp_type to
                    // Instrument, we need to set a default
                    // voice number:
                    nvoices = 1;
                }
                ui.add(egui::Slider::new(&mut nvoices, 1..=32).text("voices"));
            }
        }
    });
    *arcs.dsp_nvoices.write().unwrap() = nvoices;

    let selected_paths = arcs.selected_paths.read().unwrap();

    // Setting the Faust libraries path:

    ui.label(format!(
        "Faust DSP libraries path: {}",
        selected_paths.dsp_lib_path.display()
    ));
    if ui.button("Set Faust libraries path").clicked() {
        let pending = Arc::clone(&ed_state.pending_lib_path);
        let start_path = selected_paths.dsp_lib_path.clone();
        std::thread::spawn(move || {
            if let Some(path) = rfd::FileDialog::new()
                .set_directory(&start_path)
                .pick_folder()
            {
                *pending.write().unwrap() = Some(path);
            }
        });
    }

    // Setting the DSP script and triggering a reload:

    ui.horizontal(|ui| {
        match &selected_paths.dsp_script {
            Some(path) => {
                ui.label(format!("DSP script: {}", path.display()));
                // Edit button to open in system editor
                if ui.button("Edit").clicked() {
                    if let Err(e) = open::that(path) {
                        nih_plug::log::log!(
                            nih_plug::log::Level::Error,
                            "Failed to open editor: {}",
                            e
                        );
                    }
                }
            }
            None => {
                ui.colored_label(egui::Color32::YELLOW, "No DSP script selected");
            }
        };
    });

    drop(selected_paths); // Release the read lock before spawning dialog

    if ui
        .add(egui::Button::new("Set or reload DSP script").fill(egui::Color32::DARK_GRAY))
        .clicked()
    {
        let pending = Arc::clone(&ed_state.pending_script_path);
        let selected_paths = arcs.selected_paths.read().unwrap();
        let start_path = selected_paths
            .dsp_script
            .clone()
            .unwrap_or_else(|| selected_paths.dsp_lib_path.clone());
        drop(selected_paths);

        std::thread::spawn(move || {
            if let Some(path) = rfd::FileDialog::new()
                .set_directory(&start_path)
                .add_filter("Faust DSP", &["dsp"])
                .pick_file()
            {
                *pending.write().unwrap() = Some(path);
            }
        });
    }

    // Reload button (separate from file picker)
    if arcs.selected_paths.read().unwrap().dsp_script.is_some() {
        if ui.button("Reload DSP").clicked() {
            async_executor.execute_background(crate::Tasks::ReloadDsp);
        }
    }

    // Preset section
    let dsp_script = arcs.selected_paths.read().unwrap().dsp_script.clone();
    if let Some(script_path) = dsp_script {
        let dsp_name = script_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown");

        // Refresh preset cache if DSP changed
        if ed_state.cached_dsp_name.as_deref() != Some(dsp_name) {
            ed_state.cached_presets = ed_state.preset_manager.list_presets(dsp_name);
            ed_state.cached_dsp_name = Some(dsp_name.to_string());
            ed_state.selected_preset = None;
        }

        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Presets:");

            // Preset dropdown
            egui::ComboBox::from_id_salt("preset-selector")
                .selected_text(
                    ed_state
                        .selected_preset
                        .clone()
                        .unwrap_or_else(|| "Select preset...".to_string()),
                )
                .show_ui(ui, |ui| {
                    for preset_name in &ed_state.cached_presets {
                        let is_selected = ed_state.selected_preset.as_ref() == Some(preset_name);
                        if ui
                            .selectable_label(is_selected, preset_name)
                            .clicked()
                        {
                            ed_state.selected_preset = Some(preset_name.clone());
                        }
                    }
                });

            // Load button
            if ui
                .add_enabled(ed_state.selected_preset.is_some(), egui::Button::new("Load"))
                .clicked()
            {
                if let Some(preset_name) = &ed_state.selected_preset {
                    match ed_state.preset_manager.load_preset(dsp_name, preset_name) {
                        Ok(preset) => {
                            // Set flag to prevent save_widget_values from overwriting preset
                            arcs.preset_loading.store(true, Ordering::SeqCst);
                            // Store values to be applied
                            *arcs.faust_param_values.write().unwrap() = preset.values;
                            // Trigger reload to apply values
                            async_executor.execute_background(crate::Tasks::ReloadDsp);
                        }
                        Err(e) => {
                            nih_plug::log::log!(nih_plug::log::Level::Error, "Load preset error: {}", e);
                        }
                    }
                }
            }

            // Delete button
            if ui
                .add_enabled(ed_state.selected_preset.is_some(), egui::Button::new("Delete"))
                .clicked()
            {
                if let Some(preset_name) = &ed_state.selected_preset {
                    if let Err(e) = ed_state.preset_manager.delete_preset(dsp_name, preset_name) {
                        nih_plug::log::log!(nih_plug::log::Level::Error, "Delete preset error: {}", e);
                    } else {
                        // Refresh cache
                        ed_state.cached_presets = ed_state.preset_manager.list_presets(dsp_name);
                        ed_state.selected_preset = None;
                    }
                }
            }
        });

        // Save preset row
        ui.horizontal(|ui| {
            ui.label("Save as:");
            ui.text_edit_singleline(&mut ed_state.save_preset_name);
            if ui
                .add_enabled(!ed_state.save_preset_name.is_empty(), egui::Button::new("Save"))
                .clicked()
            {
                let values = arcs.faust_param_values.read().unwrap().clone();
                match ed_state.preset_manager.save_preset(
                    dsp_name,
                    &ed_state.save_preset_name,
                    values,
                ) {
                    Ok(()) => {
                        // Refresh cache and select the new preset
                        ed_state.cached_presets = ed_state.preset_manager.list_presets(dsp_name);
                        ed_state.selected_preset = Some(ed_state.save_preset_name.clone());
                        ed_state.save_preset_name.clear();
                    }
                    Err(e) => {
                        nih_plug::log::log!(nih_plug::log::Level::Error, "Save preset error: {}", e);
                    }
                }
            }
        });
    }

    // Audio file input section
    ui.separator();
    audio_file_panel(ui, arcs, ed_state);

    // Device settings section
    ui.separator();
    device_settings_panel(ui, ed_state);
}

/// Audio file playback panel for standalone mode
fn audio_file_panel(
    ui: &mut egui::Ui,
    arcs: &EditorArcs,
    ed_state: &mut EditorState,
) {
    ui.collapsing("Audio File Input", |ui| {
        // Current file display
        let player = arcs.audio_file_player.read().unwrap();
        let audio_info = player.get_audio_info();
        drop(player);

        let (has_audio, total_frames, sample_rate) = match &audio_info {
            Some(audio) => {
                let filename = audio
                    .file_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Unknown");
                ui.label(format!("File: {}", filename));
                if audio.original_sample_rate != audio.sample_rate {
                    ui.label(format!(
                        "Resampled: {} Hz -> {} Hz",
                        audio.original_sample_rate, audio.sample_rate
                    ));
                }
                (true, audio.total_frames, audio.sample_rate)
            }
            None => {
                ui.label("No audio file loaded");
                (false, 0, 48000)
            }
        };

        // Check if DSP is loaded
        let dsp_loaded = matches!(&*arcs.dsp_state.read().unwrap(), DspState::Loaded(_));
        
        // Load button - disabled if no DSP loaded
        let load_btn = egui::Button::new("Load Audio File");
        let load_response = ui.add_enabled(dsp_loaded, load_btn);
        
        if !dsp_loaded {
            ui.colored_label(egui::Color32::YELLOW, "⚠ Load a DSP script first");
        }
        
        if load_response.clicked() {
            let pending = Arc::clone(&ed_state.pending_audio_file);
            std::thread::spawn(move || {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Audio Files", &["wav", "mp3", "flac", "ogg", "m4a", "aac"])
                    .pick_file()
                {
                    *pending.write().unwrap() = Some(path);
                }
            });
        }

        if has_audio {
            // Transport controls
            ui.horizontal(|ui| {
                let playing = arcs.playback_state.playing.load(Ordering::Relaxed);

                // Play/Pause toggle
                let play_label = if playing { "Pause" } else { "Play" };
                if ui.button(play_label).clicked() {
                    arcs.playback_state.playing.store(!playing, Ordering::Relaxed);
                }

                // Stop (reset to beginning)
                if ui.button("Stop").clicked() {
                    arcs.playback_state.playing.store(false, Ordering::Relaxed);
                    arcs.playback_state.position.store(0, Ordering::Relaxed);
                }

                // Loop toggle
                let mut looping = arcs.playback_state.looping.load(Ordering::Relaxed);
                if ui.checkbox(&mut looping, "Loop").changed() {
                    arcs.playback_state.looping.store(looping, Ordering::Relaxed);
                }
            });

            // Position display and scrubber
            let pos = arcs.playback_state.position.load(Ordering::Relaxed);
            let sr = sample_rate as f64;
            let pos_secs = pos as f64 / sr;
            let total_secs = total_frames as f64 / sr;

            ui.horizontal(|ui| {
                ui.label(format!(
                    "{} / {}",
                    audio_file::format_duration(pos_secs),
                    audio_file::format_duration(total_secs)
                ));
            });

            // Position slider
            let mut pos_f = if total_frames > 0 {
                pos as f32 / total_frames as f32
            } else {
                0.0
            };
            if ui
                .add(egui::Slider::new(&mut pos_f, 0.0..=1.0).show_value(false))
                .changed()
            {
                let new_pos = (pos_f * total_frames as f32) as u64;
                arcs.playback_state.position.store(new_pos, Ordering::Relaxed);
            }
        }
    });
}

/// Device settings panel for standalone mode
fn device_settings_panel(ui: &mut egui::Ui, ed_state: &mut EditorState) {
    ui.collapsing("Audio/MIDI Settings", |ui| {
        // Enumerate devices on first open
        if !ed_state.devices_enumerated {
            let (inputs, outputs) = config::enumerate_audio_devices();
            ed_state.audio_inputs = inputs;
            ed_state.audio_outputs = outputs;
            ed_state.midi_inputs = config::enumerate_midi_inputs();
            ed_state.devices_enumerated = true;
        }

        // Refresh button
        if ui.button("Refresh Devices").clicked() {
            let (inputs, outputs) = config::enumerate_audio_devices();
            ed_state.audio_inputs = inputs;
            ed_state.audio_outputs = outputs;
            ed_state.midi_inputs = config::enumerate_midi_inputs();
        }

        ui.add_space(4.0);

        // Output device selector
        ui.horizontal(|ui| {
            ui.label("Output:");
            let current_output = ed_state
                .device_config
                .output_device
                .clone()
                .unwrap_or_else(|| "(Default)".to_string());

            egui::ComboBox::from_id_salt("output-device")
                .selected_text(&current_output)
                .show_ui(ui, |ui| {
                    // Default option
                    if ui
                        .selectable_label(
                            ed_state.device_config.output_device.is_none(),
                            "(Default)",
                        )
                        .clicked()
                    {
                        ed_state.device_config.output_device = None;
                        ed_state.config_modified = true;
                    }
                    // Available devices
                    for device in &ed_state.audio_outputs {
                        let is_selected = ed_state.device_config.output_device.as_ref() == Some(device);
                        if ui.selectable_label(is_selected, device).clicked() {
                            ed_state.device_config.output_device = Some(device.clone());
                            ed_state.config_modified = true;
                        }
                    }
                });
        });

        // Input device selector
        ui.horizontal(|ui| {
            ui.label("Input:");
            let current_input = ed_state
                .device_config
                .input_device
                .clone()
                .unwrap_or_else(|| "(None)".to_string());

            egui::ComboBox::from_id_salt("input-device")
                .selected_text(&current_input)
                .show_ui(ui, |ui| {
                    // None option
                    if ui
                        .selectable_label(
                            ed_state.device_config.input_device.is_none(),
                            "(None)",
                        )
                        .clicked()
                    {
                        ed_state.device_config.input_device = None;
                        ed_state.config_modified = true;
                    }
                    // Available devices
                    for device in &ed_state.audio_inputs {
                        let is_selected = ed_state.device_config.input_device.as_ref() == Some(device);
                        if ui.selectable_label(is_selected, device).clicked() {
                            ed_state.device_config.input_device = Some(device.clone());
                            ed_state.config_modified = true;
                        }
                    }
                });
        });

        // MIDI input selector
        ui.horizontal(|ui| {
            ui.label("MIDI In:");
            let current_midi = ed_state
                .device_config
                .midi_input
                .clone()
                .unwrap_or_else(|| "(None)".to_string());

            egui::ComboBox::from_id_salt("midi-input")
                .selected_text(&current_midi)
                .show_ui(ui, |ui| {
                    // None option
                    if ui
                        .selectable_label(ed_state.device_config.midi_input.is_none(), "(None)")
                        .clicked()
                    {
                        ed_state.device_config.midi_input = None;
                        ed_state.config_modified = true;
                    }
                    // Available devices
                    for device in &ed_state.midi_inputs {
                        let is_selected = ed_state.device_config.midi_input.as_ref() == Some(device);
                        if ui.selectable_label(is_selected, device).clicked() {
                            ed_state.device_config.midi_input = Some(device.clone());
                            ed_state.config_modified = true;
                        }
                    }
                });
        });

        // Sample rate selector
        ui.horizontal(|ui| {
            ui.label("Sample Rate:");
            let current_sr = ed_state
                .device_config
                .sample_rate
                .map(|sr| format!("{} Hz", sr))
                .unwrap_or_else(|| "(Default 48000)".to_string());

            egui::ComboBox::from_id_salt("sample-rate")
                .selected_text(&current_sr)
                .show_ui(ui, |ui| {
                    // Default option
                    if ui
                        .selectable_label(
                            ed_state.device_config.sample_rate.is_none(),
                            "(Default 48000)",
                        )
                        .clicked()
                    {
                        ed_state.device_config.sample_rate = None;
                        ed_state.config_modified = true;
                    }
                    // Common sample rates (44100 for Bluetooth compatibility)
                    for sr in [44100u32, 48000, 88200, 96000] {
                        let label = format!("{} Hz", sr);
                        let is_selected = ed_state.device_config.sample_rate == Some(sr);
                        if ui.selectable_label(is_selected, &label).clicked() {
                            ed_state.device_config.sample_rate = Some(sr);
                            ed_state.config_modified = true;
                        }
                    }
                });
            ui.label("(Use 44100 for Bluetooth)").on_hover_text(
                "Many Bluetooth devices don't support 48000 Hz.\nIf you hear no audio with Bluetooth, try 44100 Hz."
            );
        });

        ui.add_space(4.0);

        // Save and restart info
        if ed_state.config_modified {
            ui.horizontal(|ui| {
                if ui.button("Save Settings").clicked() {
                    if let Err(e) = ed_state.device_config.save() {
                        nih_plug::log::log!(nih_plug::log::Level::Error, "Failed to save config: {}", e);
                    } else {
                        ed_state.config_modified = false;
                    }
                }
                ui.colored_label(
                    egui::Color32::YELLOW,
                    "Restart app to apply device changes",
                );
            });
        }
    });
}
