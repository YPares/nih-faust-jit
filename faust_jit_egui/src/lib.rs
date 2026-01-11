use egui::{Align, Layout, Sense};
use faust_jit::*;
use std::time::Instant;

// ============================================================================
// Animation Framework
// ============================================================================

/// State for fade-out animations (tooltips, indicators, etc.)
#[derive(Clone, Default)]
struct FadeState {
    last_trigger: Option<Instant>,
}

impl FadeState {
    fn trigger(&mut self) {
        self.last_trigger = Some(Instant::now());
    }

    /// Returns alpha value 0.0-1.0, or None if animation complete
    fn alpha(&self, hold_secs: f32, fade_secs: f32) -> Option<f32> {
        let elapsed = self.last_trigger?.elapsed().as_secs_f32();
        if elapsed < hold_secs {
            Some(1.0)
        } else if elapsed < hold_secs + fade_secs {
            Some(1.0 - (elapsed - hold_secs) / fade_secs)
        } else {
            None
        }
    }
}

// ============================================================================
// Meter State Machine
// ============================================================================

#[derive(Clone, Copy, Default, PartialEq)]
enum MeterColorState {
    #[default]
    Normal, // Green (0-80%)
    Warn,   // Orange (80-100%)
    Clip,   // Red (>100%)
}

#[derive(Clone)]
struct MeterState {
    clip_frames_remaining: u8,
    current_state: MeterColorState,
    peak_hold: f32,      // Peak value with decay
}

impl Default for MeterState {
    fn default() -> Self {
        Self {
            clip_frames_remaining: 0,
            current_state: MeterColorState::Normal,
            peak_hold: 0.0,
        }
    }
}

impl MeterState {
    const WARN_THRESHOLD: f32 = 0.8;
    const CLIP_HOLD_FRAMES: u8 = 10;
    const DECAY_RATE: f32 = 0.95; // Decay multiplier per frame

    fn update(&mut self, normalized_value: f32) -> egui::Color32 {
        // Peak hold with decay
        if normalized_value > self.peak_hold {
            self.peak_hold = normalized_value;
        } else {
            // Gradual decay
            self.peak_hold *= Self::DECAY_RATE;
        }

        // Check for clipping based on peak hold
        if self.peak_hold >= 1.0 {
            self.current_state = MeterColorState::Clip;
            self.clip_frames_remaining = Self::CLIP_HOLD_FRAMES;
        } else if self.peak_hold >= Self::WARN_THRESHOLD {
            if self.current_state != MeterColorState::Clip {
                self.current_state = MeterColorState::Warn;
            }
        }

        // Decay clipping indicator
        if self.clip_frames_remaining > 0 {
            self.clip_frames_remaining -= 1;
        } else if self.current_state == MeterColorState::Clip {
            self.current_state = if self.peak_hold >= Self::WARN_THRESHOLD {
                MeterColorState::Warn
            } else {
                MeterColorState::Normal
            };
        } else if self.current_state == MeterColorState::Warn
            && self.peak_hold < Self::WARN_THRESHOLD
        {
            self.current_state = MeterColorState::Normal;
        }

        match self.current_state {
            MeterColorState::Normal => egui::Color32::from_rgb(0, 180, 0),
            MeterColorState::Warn => egui::Color32::from_rgb(255, 165, 0),
            MeterColorState::Clip => egui::Color32::RED,
        }
    }

    fn get_display_value(&self) -> f32 {
        self.peak_hold
    }
}

// ============================================================================
// Drag Sensitivity
// ============================================================================

/// Returns drag sensitivity multiplier (0.1 when shift held for fine control)
fn drag_sensitivity(ui: &egui::Ui) -> f32 {
    if ui.input(|i| i.modifiers.shift) {
        0.1
    } else {
        1.0
    }
}

///// Full range in pixels for drag (from faustVST: 160px = full range)
const DRAG_FULL_RANGE_PX: f32 = 160.0;

/// Full range in scroll units (about 10 scroll notches for full range)
const SCROLL_FULL_RANGE: f32 = 1200.0;

// ============================================================================
// Arc Drawing Helper
// ============================================================================

fn draw_arc(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    start_angle: f32,
    end_angle: f32,
    stroke: egui::Stroke,
) {
    let n_points = 32;
    let angle_range = end_angle - start_angle;
    let points: Vec<egui::Pos2> = (0..=n_points)
        .map(|i| {
            let t = i as f32 / n_points as f32;
            let angle = start_angle + t * angle_range;
            center + egui::vec2(angle.sin() * radius, -angle.cos() * radius)
        })
        .collect();

    for window in points.windows(2) {
        painter.line_segment([window[0], window[1]], stroke);
    }
}

// ============================================================================
// Scale Helpers
// ============================================================================

/// Apply scale transformation for display (bargraphs)
fn apply_display_scale(normalized: f32, scale: &WidgetScale, unit: Option<&str>) -> f32 {
    // dB unit gets special log treatment regardless of scale
    if unit == Some("dB") {
        return (normalized.max(0.0) * 9.0 + 1.0).log10();
    }

    match scale {
        WidgetScale::Log => {
            // Log scale: spread out low values, compress high values
            (normalized.max(0.001) * 999.0 + 1.0).log10() / 3.0
        }
        WidgetScale::Exp => {
            // Exponential: compress low values, spread out high values
            normalized * normalized
        }
        WidgetScale::Lin => normalized,
    }
}

// ============================================================================
// Value Tooltip
// ============================================================================

/// State for value tooltip with fade animation
#[derive(Clone, Default)]
struct TooltipState {
    fade: FadeState,
    last_value: f32,
}

fn show_value_tooltip(
    ui: &mut egui::Ui,
    widget_id: egui::Id,
    value: f32,
    unit: Option<&str>,
    is_interacting: bool,
    widget_rect: egui::Rect,
) {
    const HOLD_SECS: f32 = 0.25;
    const FADE_SECS: f32 = 0.25;

    let tooltip_id = widget_id.with("value_tooltip");

    let mut state = ui
        .ctx()
        .memory_mut(|mem| mem.data.get_temp::<TooltipState>(tooltip_id).unwrap_or_default());

    if is_interacting {
        state.fade.trigger();
        state.last_value = value;
    }

    let alpha = state.fade.alpha(HOLD_SECS, FADE_SECS);

    ui.ctx()
        .memory_mut(|mem| mem.data.insert_temp(tooltip_id, state.clone()));

    if let Some(a) = alpha {
        ui.ctx().request_repaint();

        let text = match unit {
            Some(u) => format!("{:.2} {}", state.last_value, u),
            None => format!("{:.2}", state.last_value),
        };

        let tooltip_pos = widget_rect.center_top() - egui::vec2(0.0, 20.0);
        let text_color = egui::Color32::WHITE.linear_multiply(a);
        let bg_color = egui::Color32::from_rgba_unmultiplied(40, 40, 40, (200.0 * a) as u8);

        let galley =
            ui.painter()
                .layout_no_wrap(text, egui::FontId::default(), text_color);
        let rect = egui::Rect::from_center_size(tooltip_pos, galley.size() + egui::vec2(8.0, 4.0));
        ui.painter().rect_filled(rect, 4.0, bg_color);
        ui.painter()
            .galley(rect.min + egui::vec2(4.0, 2.0), galley, text_color);
    }
}

fn hgroup_header_icon(ui: &mut egui::Ui, openness: f32, response: &egui::Response) {
    let stroke = ui.style().interact(&response).fg_stroke;
    let radius = 3.0;
    if openness == 0.0 {
        ui.painter()
            .circle_filled(response.rect.center(), radius, stroke.color);
    } else {
        ui.painter()
            .circle_stroke(response.rect.center(), radius, stroke);
    }
}

trait DoIf: Sized {
    /// Call a function on self if a condition is met
    fn do_if(self, cond: bool, f: impl FnOnce(Self) -> Self) -> Self;

    /// Call a function on self if an option value is Some
    fn do_if_some<T>(self, cond: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self;
}

impl<T> DoIf for T {
    fn do_if(self, cond: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if cond {
            f(self)
        } else {
            self
        }
    }

    fn do_if_some<X>(self, option: Option<X>, f: impl FnOnce(Self, X) -> Self) -> Self {
        match option {
            Some(x) => f(self, x),
            None => self,
        }
    }
}

fn faust_widgets_ui_rec(ui: &mut egui::Ui, widgets: &mut [DspWidget<&mut f32>], in_a_tab: bool) {
    for w in widgets {
        match w {
            DspWidget::Box {
                layout: BoxLayout::Tab { selected },
                label,
                inner,
                ..
            } => {
                let id = ui.make_persistent_id(&label);
                egui::collapsing_header::CollapsingState::load_with_default_open(
                    ui.ctx(),
                    id,
                    true,
                )
                .show_header(ui, |ui| {
                    ui.label(&*label);
                    for (idx, w) in inner.iter().enumerate() {
                        let btn = egui::Button::new(w.label())
                            .do_if(*selected == idx, |s| s.fill(egui::Color32::DARK_BLUE));
                        if ui.add(btn).clicked() {
                            *selected = idx;
                        }
                    }
                })
                .body(|ui| {
                    faust_widgets_ui_rec(ui, &mut inner[*selected..=*selected], true);
                });
            }
            DspWidget::Box {
                layout, // Not a Tab
                label,
                inner,
                ..
            } => {
                let egui_layout = match layout {
                    BoxLayout::Horizontal => Layout::left_to_right(Align::Min),
                    BoxLayout::Vertical => Layout::top_down(Align::Min),
                    _ => panic!("Cannot be Tab here"),
                };
                let mut draw_inner = |ui: &mut egui::Ui| {
                    ui.with_layout(egui_layout, |ui| faust_widgets_ui_rec(ui, inner, false))
                };
                if in_a_tab || label.is_empty() {
                    draw_inner(ui);
                } else {
                    egui::CollapsingHeader::new(&*label)
                        .default_open(true)
                        .do_if(*layout == BoxLayout::Horizontal, |s| {
                            s.icon(hgroup_header_icon)
                        })
                        .show(ui, draw_inner);
                }
            }
            DspWidget::BoolParam {
                layout,
                label,
                zone,
                hidden: false,
                tooltip,
                ..
            } => {
                let resp = match layout {
                    BoolParamLayout::Held => {
                        let button = egui::Button::new(&*label)
                            .sense(Sense::drag().union(Sense::hover()))
                            .do_if(**zone != 0.0, |s| {
                                // If the gate is currently on:
                                s.fill(egui::Color32::from_rgb(115, 115, 50))
                            });
                        let resp = ui.add(button);
                        if resp.drag_started() {
                            // If the button just started to be held:
                            **zone = 1.0;
                        } else if resp.drag_stopped() {
                            // If the button was just released:
                            **zone = 0.0;
                        }
                        resp
                    }
                    BoolParamLayout::Checkbox => {
                        let mut selected = **zone != 0.0;
                        let resp = ui.checkbox(&mut selected, &*label).interact(Sense::hover());
                        **zone = selected as i32 as f32;
                        resp
                    }
                };
                if let Some(txt) = tooltip {
                    resp.on_hover_text(txt.to_owned());
                }
            }
            DspWidget::NumParam {
                layout,
                style,
                label,
                zone,
                min,
                max,
                step,
                init,
                metadata:
                    NumMetadata {
                        unit,
                        scale,
                        hidden: false,
                        tooltip,
                        ..
                    },
            } => {
                let rng = std::ops::RangeInclusive::new(*min, *max);
                ui.vertical(|ui| {
                    if !label.is_empty() {
                        let resp = ui
                            .label(&*label)
                            .interact(Sense::click().union(Sense::hover()))
                            .do_if_some(tooltip.as_deref(), |s, tooltip| {
                                s.on_hover_text(tooltip.to_owned())
                            });
                        if resp.double_clicked() {
                            **zone = *init;
                        }
                    }
                    match (layout, style) {
                        (_, NumParamStyle::Knob) => {
                            // Knob widget: 286-degree arc (-143° to +143°)
                            let knob_radius = 24.0;
                            let (response, painter) = ui.allocate_painter(
                                egui::vec2(knob_radius * 2.0 + 8.0, knob_radius * 2.0 + 8.0),
                                Sense::click_and_drag(),
                            );

                            let center = response.rect.center();
                            let knob_id = ui.make_persistent_id(label);

                            // Normalized value 0-1
                            let t = (**zone - *min) / (*max - *min);

                            // Arc angles: -143° to +143° (286° total)
                            const MAX_ANGLE_DEG: f32 = 143.0;
                            let start_angle_rad = (-MAX_ANGLE_DEG).to_radians();
                            let end_angle_rad = MAX_ANGLE_DEG.to_radians();
                            let value_angle_rad =
                                start_angle_rad + t * (end_angle_rad - start_angle_rad);

                            let stroke_width = 4.0;
                            let arc_radius = knob_radius - stroke_width / 2.0;

                            // Draw background track (full arc)
                            draw_arc(
                                &painter,
                                center,
                                arc_radius,
                                start_angle_rad,
                                end_angle_rad,
                                egui::Stroke::new(stroke_width, egui::Color32::DARK_GRAY),
                            );

                            // Draw value arc
                            let value_color = egui::Color32::from_rgb(100, 150, 255);
                            draw_arc(
                                &painter,
                                center,
                                arc_radius,
                                start_angle_rad,
                                value_angle_rad,
                                egui::Stroke::new(stroke_width, value_color),
                            );

                            // Draw center circle
                            painter.circle_filled(
                                center,
                                arc_radius - stroke_width - 2.0,
                                egui::Color32::from_gray(60),
                            );

                            // Draw pointer line
                            let pointer_length = arc_radius - 4.0;
                            let pointer_end = center
                                + egui::vec2(
                                    value_angle_rad.sin() * pointer_length,
                                    -value_angle_rad.cos() * pointer_length,
                                );
                            painter.line_segment(
                                [center, pointer_end],
                                egui::Stroke::new(2.0, egui::Color32::WHITE),
                            );

                            // Handle drag interaction (vertical drag, 160px = full range)
                            if response.dragged() {
                                let delta = -response.drag_delta().y; // Negative: up increases
                                let sensitivity = drag_sensitivity(ui);
                                let range = *max - *min;
                                let change = (delta * sensitivity * range) / DRAG_FULL_RANGE_PX;
                                **zone = (**zone + change).clamp(*min, *max);
                            }

                            // Handle scroll wheel (when hovering)
                            let mut scrolling = false;
                            if response.hovered() {
                                let scroll_delta = ui.input(|i| i.raw_scroll_delta);
                                if scroll_delta.y != 0.0 {
                                    scrolling = true;
                                    let sensitivity = drag_sensitivity(ui);
                                    let range = *max - *min;
                                    // Scale scroll: ~120 units per notch on most mice
                                    let change =
                                        (scroll_delta.y * sensitivity * range) / SCROLL_FULL_RANGE;
                                    **zone = (**zone + change).clamp(*min, *max);
                                }
                            }

                            // Double-click to reset
                            if response.double_clicked() {
                                **zone = *init;
                            }

                            // Show value tooltip (on drag or scroll)
                            show_value_tooltip(
                                ui,
                                knob_id,
                                **zone,
                                unit.as_deref(),
                                response.dragged() || scrolling,
                                response.rect,
                            );

                            // Hover tooltip with full details
                            if let Some(txt) = tooltip {
                                response.on_hover_text(txt.to_owned());
                            }
                        }
                        (_, NumParamStyle::Menu(vals)) => {
                            egui::ComboBox::from_id_salt(&*label)
                                .selected_text(vals.options[vals.selected].0.clone())
                                .show_ui(ui, |ui| {
                                    for (i, (k, _)) in vals.options.iter().enumerate() {
                                        ui.selectable_value(&mut vals.selected, i, k);
                                    }
                                });
                            **zone = vals.options[vals.selected].1
                        }
                        (layout, NumParamStyle::Radio(vals)) => {
                            let egui_layout = match layout {
                                NumParamLayout::VerticalSlider => Layout::top_down(Align::Min),
                                _ => Layout::left_to_right(Align::Min),
                            };
                            ui.with_layout(egui_layout, |ui| {
                                for (i, (k, _)) in vals.options.iter().enumerate() {
                                    ui.radio_value(&mut vals.selected, i, k);
                                }
                            });
                            **zone = vals.options[vals.selected].1
                        }
                        (NumParamLayout::NumEntry, _) => {
                            ui.add(
                                egui::DragValue::new(*zone)
                                    .range(rng)
                                    .do_if_some(unit.as_deref(), |s, unit| s.suffix(unit)),
                            );
                        }
                        (layout, _) => {
                            ui.add(
                                egui::Slider::new(*zone, rng)
                                    .step_by(*step as f64)
                                    .do_if_some(unit.as_deref(), |s, unit| s.suffix(unit))
                                    .do_if(*layout == NumParamLayout::VerticalSlider, |s| {
                                        s.vertical()
                                    })
                                    .do_if(*scale == WidgetScale::Log, |s| s.logarithmic(true))
                                    .do_if(*scale == WidgetScale::Exp, |s| {
                                        // Exponential scale: use custom formatter
                                        // egui doesn't have native exp, but we can approximate
                                        // by using logarithmic which gives similar perceptual behavior
                                        s.logarithmic(true)
                                    }),
                            );
                        }
                    };
                });
            }
            DspWidget::NumDisplay {
                layout,
                style,
                label,
                zone,
                min,
                max,
                metadata:
                    NumMetadata {
                        unit,
                        scale,
                        hidden: false,
                        tooltip,
                        ..
                    },
            } => {
                let cur_val = **zone;
                let raw_t = (cur_val - *min) / (*max - *min);
                // Apply scale transformation for display
                let display_t = apply_display_scale(raw_t.clamp(0.0, 1.0), scale, unit.as_deref());
                let unit_or_empty = unit.as_deref().unwrap_or("");
                let meter_id = ui.make_persistent_id(&*label);

                ui.vertical(|ui| {
                    let label_width = if !label.is_empty() {
                        let resp = ui
                            .label(&*label)
                            .interact(Sense::hover())
                            .do_if_some(tooltip.as_deref(), |s, tooltip| {
                                s.on_hover_text(tooltip.to_owned())
                            });
                        resp.rect.max.x - resp.rect.min.x
                    } else {
                        30.0
                    };
                    match (layout, style) {
                        (_, NumDisplayStyle::Led) => {
                            // LED widget: circular colored indicator
                            let led_radius = 10.0;
                            let (response, painter) = ui.allocate_painter(
                                egui::vec2(led_radius * 2.0 + 4.0, led_radius * 2.0 + 4.0),
                                Sense::hover(),
                            );

                            let center = response.rect.center();

                            // Get color from meter state machine
                            let color = {
                                let mut state = ui.ctx().memory_mut(|mem| {
                                    mem.data
                                        .get_temp::<MeterState>(meter_id)
                                        .unwrap_or_default()
                                });
                                let c = state.update(raw_t);
                                ui.ctx()
                                    .memory_mut(|mem| mem.data.insert_temp(meter_id, state));
                                c
                            };

                            // Draw LED with glow effect
                            painter.circle_filled(
                                center,
                                led_radius + 2.0,
                                color.linear_multiply(0.3),
                            );
                            painter.circle_filled(center, led_radius, color);
                            painter.circle_stroke(
                                center,
                                led_radius,
                                egui::Stroke::new(1.0, egui::Color32::DARK_GRAY),
                            );

                            // Show value on hover
                            response.on_hover_text(format!("{:.2} {}", cur_val, unit_or_empty));
                        }
                        (_, NumDisplayStyle::Numerical) => {
                            // Get color from meter state machine
                            let color = {
                                let mut state = ui.ctx().memory_mut(|mem| {
                                    mem.data
                                        .get_temp::<MeterState>(meter_id)
                                        .unwrap_or_default()
                                });
                                let c = state.update(raw_t);
                                ui.ctx()
                                    .memory_mut(|mem| mem.data.insert_temp(meter_id, state));
                                c
                            };
                            ui.colored_label(color, format!("{:.2} {}", cur_val, unit_or_empty));
                        }
                        (NumDisplayLayout::Horizontal, _) => {
                            ui.horizontal(|ui| {
                                ui.label(format!("{:.2}", min));
                                draw_bargraph_with_state(
                                    ui,
                                    meter_id,
                                    display_t,
                                    raw_t,
                                    cur_val,
                                    unit_or_empty,
                                    &NumDisplayLayout::Horizontal,
                                );
                                ui.label(format!("{:.2}{}", max, unit_or_empty));
                            });
                        }
                        (NumDisplayLayout::Vertical, _) => {
                            ui.allocate_ui_with_layout(
                                egui::vec2(label_width, 100.0),
                                Layout::top_down(Align::Center),
                                |ui| {
                                    ui.label(format!("{:.2}{}", max, unit_or_empty));
                                    draw_bargraph_with_state(
                                        ui,
                                        meter_id,
                                        display_t,
                                        raw_t,
                                        cur_val,
                                        unit_or_empty,
                                        &NumDisplayLayout::Vertical,
                                    );
                                    ui.label(format!("{:.2}", min));
                                },
                            );
                        }
                    };
                });
            }
            _ => {}
        }
    }
}

// Kept for reference but replaced by MeterState
#[allow(dead_code)]
fn clamp_and_colorize(t: &mut f32) -> egui::Color32 {
    let min_color = egui::Color32::DARK_GREEN;
    let max_color = egui::Color32::YELLOW;

    if *t < 0.0 {
        *t = 0.0;
        min_color
    } else if *t > 1.0 {
        *t = 1.0;
        egui::Color32::RED
    } else {
        lerp_colors(min_color, max_color, *t)
    }
}

/// Draw bargraph with meter state machine for color (green/orange/red with clip hold)
fn draw_bargraph_with_state(
    ui: &mut egui::Ui,
    meter_id: egui::Id,
    display_t: f32, // Scaled value for display (after log/exp transform)
    raw_t: f32,     // Raw normalized value for color state
    cur_val: f32,
    unit: &str,
    layout: &NumDisplayLayout,
) {
    // Update meter state for clip hold indicator and smoothed peak
    let (clip_hold, smoothed_raw) = {
        let mut state = ui
            .ctx()
            .memory_mut(|mem| mem.data.get_temp::<MeterState>(meter_id).unwrap_or_default());
        state.update(raw_t);
        let hold = state.clip_frames_remaining > 0;
        let peak = state.get_display_value();
        ui.ctx()
            .memory_mut(|mem| mem.data.insert_temp(meter_id, state));
        (hold, peak)
    };

    // Use smoothed value - scale it the same way display_t was scaled
    // by interpolating between the original display_t and what it would be with smoothed value
    let t = if raw_t > 0.0 {
        (display_t * smoothed_raw / raw_t).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // VU meter color thresholds
    const GREEN_END: f32 = 0.7;
    const ORANGE_END: f32 = 0.9;

    let green = egui::Color32::from_rgb(80, 200, 120);
    let orange = egui::Color32::from_rgb(255, 180, 0);
    let red = egui::Color32::from_rgb(255, 80, 80);

    let max_size = match layout {
        NumDisplayLayout::Horizontal => egui::vec2(80.0, 20.0),
        NumDisplayLayout::Vertical => egui::vec2(20.0, 80.0),
    };

    let (rsp, painter) = ui.allocate_painter(max_size, Sense::hover());
    let rounding = egui::CornerRadius::same(3);

    // Draw background
    painter.rect_filled(
        rsp.rect,
        rounding,
        ui.style().visuals.extreme_bg_color,
    );

    // Draw filled segments based on level (no rounding on individual segments)
    match layout {
        NumDisplayLayout::Horizontal => {
            let width = rsp.rect.width();
            let min_x = rsp.rect.min.x;

            // Green segment (0 to GREEN_END or t, whichever is smaller)
            if t > 0.0 {
                let green_width = (t.min(GREEN_END) * width).max(0.0);
                if green_width > 0.0 {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            rsp.rect.min,
                            egui::pos2(min_x + green_width, rsp.rect.max.y),
                        ),
                        egui::CornerRadius::ZERO,
                        green,
                    );
                }
            }

            // Orange segment (GREEN_END to ORANGE_END)
            if t > GREEN_END {
                let orange_start = GREEN_END * width;
                let orange_width = ((t.min(ORANGE_END) - GREEN_END) * width).max(0.0);
                if orange_width > 0.0 {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(min_x + orange_start, rsp.rect.min.y),
                            egui::pos2(min_x + orange_start + orange_width, rsp.rect.max.y),
                        ),
                        egui::CornerRadius::ZERO,
                        orange,
                    );
                }
            }

            // Red segment (ORANGE_END to 1.0)
            if t > ORANGE_END {
                let red_start = ORANGE_END * width;
                let red_width = ((t - ORANGE_END) * width).max(0.0);
                if red_width > 0.0 {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(min_x + red_start, rsp.rect.min.y),
                            egui::pos2(min_x + red_start + red_width, rsp.rect.max.y),
                        ),
                        egui::CornerRadius::ZERO,
                        red,
                    );
                }
            }
        }
        NumDisplayLayout::Vertical => {
            let height = rsp.rect.height();
            let max_y = rsp.rect.max.y;

            // Green segment (0 to GREEN_END or t, whichever is smaller)
            if t > 0.0 {
                let green_height = (t.min(GREEN_END) * height).max(0.0);
                if green_height > 0.0 {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rsp.rect.min.x, max_y - green_height),
                            rsp.rect.max,
                        ),
                        egui::CornerRadius::ZERO,
                        green,
                    );
                }
            }

            // Orange segment (GREEN_END to ORANGE_END)
            if t > GREEN_END {
                let orange_start = GREEN_END * height;
                let orange_height = ((t.min(ORANGE_END) - GREEN_END) * height).max(0.0);
                if orange_height > 0.0 {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rsp.rect.min.x, max_y - orange_start - orange_height),
                            egui::pos2(rsp.rect.max.x, max_y - orange_start),
                        ),
                        egui::CornerRadius::ZERO,
                        orange,
                    );
                }
            }

            // Red segment (ORANGE_END to 1.0)
            if t > ORANGE_END {
                let red_start = ORANGE_END * height;
                let red_height = ((t - ORANGE_END) * height).max(0.0);
                if red_height > 0.0 {
                    painter.rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rsp.rect.min.x, max_y - red_start - red_height),
                            egui::pos2(rsp.rect.max.x, max_y - red_start),
                        ),
                        egui::CornerRadius::ZERO,
                        red,
                    );
                }
            }
        }
    }

    // Draw clip hold indicator at the top
    if clip_hold {
        let clip_rect = match layout {
            NumDisplayLayout::Horizontal => egui::Rect::from_min_max(
                egui::pos2(rsp.rect.max.x - 4.0, rsp.rect.min.y),
                egui::pos2(rsp.rect.max.x, rsp.rect.max.y),
            ),
            NumDisplayLayout::Vertical => egui::Rect::from_min_max(
                rsp.rect.min,
                egui::pos2(rsp.rect.max.x, rsp.rect.min.y + 4.0),
            ),
        };
        painter.rect_filled(clip_rect, rounding, red);
    }

    // Draw border
    painter.rect_stroke(
        rsp.rect,
        rounding,
        egui::Stroke {
            width: 2.0,
            color: ui.style().interact(&rsp).fg_stroke.color,
        },
        egui::StrokeKind::Outside,
    );

    rsp.on_hover_text(format!("{:.2} {}", cur_val, unit));
}

fn lerp_colors(min: egui::Color32, max: egui::Color32, t: f32) -> egui::Color32 {
    let lerp_comps = |x, y| ((1.0 - t) * x as f32 + t * y as f32) as u8;
    egui::Color32::from_rgb(
        lerp_comps(min.r(), max.r()),
        lerp_comps(min.g(), max.g()),
        lerp_comps(min.b(), max.b()),
    )
}

/// Draw and update the faust widgets inside an egui::Ui
pub fn faust_widgets_ui(ui: &mut egui::Ui, widgets: &mut [DspWidget<&mut f32>]) {
    faust_widgets_ui_rec(ui, widgets, false);
}
