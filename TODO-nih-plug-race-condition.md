# TODO: nih-plug Standalone GUI Close Race Condition

## Issue
When closing the nih-plug standalone app via the GUI window (clicking X or using Cmd+Q on macOS), 
the app crashes with an error like:
```
fatal runtime error: Rust cannot catch foreign exceptions, aborting
```

Or shows macOS "app quit unexpectedly" dialog.

## Root Cause
Race condition during cleanup - the audio thread is still accessing the DSP when the window 
closes and resources are being dropped. The cleanup order between:
- Audio thread shutdown
- DSP resource cleanup  
- Window/UI cleanup
is not properly synchronized.

## Workaround
Use Ctrl+C in the terminal to close cleanly (ctrlc handler added in standalone.rs).

## Proposed Fix
Need to investigate nih-plug's standalone wrapper and baseview integration to ensure:
1. Audio thread is stopped/joined BEFORE DSP resources are dropped
2. Window close event waits for audio thread to finish
3. Proper Drop implementations with cleanup ordering

## Files to Investigate
- nih-plug: `src/wrapper/standalone.rs`
- baseview integration
- timed_dsp cleanup in faust_jit wrapper

## Action
- [ ] Create minimal reproduction case
- [ ] Open issue on nih-plug GitHub
- [ ] Propose PR if fix is identified
