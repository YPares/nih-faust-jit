//! Custom standalone entry point with device configuration support.
//!
//! Loads saved device preferences and passes them as CLI args to nih_plug's standalone.

use nih_faust_jit::{config, NihFaustJit};
use nih_plug::prelude::nih_export_standalone_with_args;

fn main() {
    // Set up Ctrl+C handler for graceful shutdown
    ctrlc::set_handler(|| {
        std::process::exit(0);
    }).ok();

    // Load saved configuration
    let cfg = config::StandaloneConfig::load();

    // Build command line arguments based on config
    let mut args: Vec<String> = std::env::args().collect();

    // Only add device args if not already specified on command line
    let has_output = args.iter().any(|a| a.starts_with("--output-device"));
    let has_input = args.iter().any(|a| a.starts_with("--input-device"));
    let has_midi = args.iter().any(|a| a.starts_with("--midi-input"));

    // Add output device (default to system default if not configured)
    if !has_output {
        let output = cfg
            .output_device
            .or_else(config::default_output_device);
        if let Some(device) = output {
            args.push("--output-device".to_string());
            args.push(device);
        }
    }

    // Add input device if configured
    if !has_input {
        if let Some(device) = &cfg.input_device {
            args.push("--input-device".to_string());
            args.push(device.clone());
        }
    }

    // Add MIDI input if configured
    if !has_midi {
        if let Some(device) = &cfg.midi_input {
            args.push("--midi-input".to_string());
            args.push(device.clone());
        }
    }

    // Call the nih_plug standalone entry point with our modified args
    nih_export_standalone_with_args::<NihFaustJit, _>(args);
}
