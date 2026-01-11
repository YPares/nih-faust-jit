use nih_plug::prelude::*;
use nih_plug_egui::egui;
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, RwLock},
};

use crate::{presets::PresetManager, save_widget_values, DspState, DspType};

/// Data shared between the plugin and the GUI thread
pub(crate) struct EditorArcs {
    pub(crate) nih_egui_state: Arc<nih_plug_egui::EguiState>,
    pub(crate) selected_paths: Arc<RwLock<crate::SelectedPaths>>,
    pub(crate) dsp_state: Arc<RwLock<DspState>>,
    pub(crate) dsp_nvoices: Arc<RwLock<i32>>,
    pub(crate) faust_param_values: Arc<RwLock<HashMap<String, f32>>>,
}

/// Data owned only by the GUI thread
struct EditorState {
    /// Pending file dialog result for script
    pending_script_path: Arc<RwLock<Option<PathBuf>>>,
    /// Pending file dialog result for lib path
    pending_lib_path: Arc<RwLock<Option<PathBuf>>>,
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
}

impl Default for EditorState {
    fn default() -> Self {
        Self {
            pending_script_path: Arc::new(RwLock::new(None)),
            pending_lib_path: Arc::new(RwLock::new(None)),
            preset_manager: PresetManager::new(),
            save_preset_name: String::new(),
            selected_preset: None,
            cached_presets: Vec::new(),
            cached_dsp_name: None,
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
                    egui::ScrollArea::both().auto_shrink([false, false]).show(
                        ui,
                        |ui| match &*arcs.dsp_state.read().unwrap() {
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
                                        // Save widget values for persistence
                                        let mut storage = arcs.faust_param_values.write().unwrap();
                                        save_widget_values(widgets, &mut storage, "");
                                    })
                                });
                            }
                        },
                    );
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
}
