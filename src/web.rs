use std::{cell::RefCell, collections::HashMap, time::Duration};

use bevy::{
    app::AppExit,
    prelude::*,
    render::{
        Render, RenderApp, RenderPlugin, RenderSystems,
        error_handler::{RenderErrorHandler, RenderErrorPolicy},
        settings::{Backends, WgpuSettings, WgpuSettingsPriority},
    },
    window::{ExitCondition, PrimaryWindow, WindowResolution},
    winit::{UpdateMode, WinitSettings},
};
use wasm_bindgen::prelude::*;
use web_sys::{HtmlCanvasElement, WebGl2RenderingContext};
use web_time::Instant;

use crate::{
    scene::{GraphCamera, project},
    *,
};

thread_local! {
    static WIDGET: RefCell<Option<Widget>> = const { RefCell::new(None) };
}

struct Widget {
    canvas: HtmlCanvasElement,
    generation: u32,
    mounted: bool,
    visible: bool,
    reduced_motion: bool,
    size: (u32, u32, f32),
    css_size: Vec2,
    epochs: Vec<EpochMarker>,
    node_bounds: HashMap<String, (Option<u64>, Option<u64>)>,
    commands: Vec<GraphCommand>,
    hud: String,
    ready: bool,
    init_error: Option<String>,
}

#[wasm_bindgen]
pub struct WidgetHandle {
    generation: u32,
    gesture: Option<Gesture>,
    last_click: Option<(Instant, Vec2)>,
}

struct Gesture {
    start: Vec2,
    last: Vec2,
    pan: bool,
    dragged: bool,
}

#[wasm_bindgen]
pub fn start_widget(
    canvas_selector: &str,
    graph_json: &str,
    width: u32,
    height: u32,
    scale_factor: f32,
    dark_mode: bool,
    reduced_motion: bool,
) -> Result<WidgetHandle, JsValue> {
    let canvas = web_sys::window()
        .and_then(|window| window.document())
        .ok_or_else(|| JsValue::from_str("missing document"))?
        .query_selector(canvas_selector)?
        .ok_or_else(|| JsValue::from_str("missing graph canvas"))?
        .dyn_into::<HtmlCanvasElement>()?;
    let graph = parse_graph(graph_json)?;
    let epochs = sorted_epochs(&graph);
    let node_bounds = node_bounds(&graph);
    let size = dimensions(width, height, scale_factor);
    let commands = vec![
        GraphCommand::SetTheme(if dark_mode {
            GraphTheme::default()
        } else {
            GraphTheme::light()
        }),
        GraphCommand::SetPhysics(PhysicsConfig {
            paused: reduced_motion,
            ..default()
        }),
        GraphCommand::SetDisplayConfig(DisplayConfig {
            bloom: false,
            ..default()
        }),
        GraphCommand::SetTimeFilter(TimeFilter::default()),
        GraphCommand::SelectNode(None),
        GraphCommand::PointerLeave,
        GraphCommand::SetLayoutMode(LayoutMode::Radial3D),
        GraphCommand::SetGraph(graph),
        GraphCommand::CameraReset,
    ];
    let (generation, first) = WIDGET.with(|state| {
        let mut state = state.borrow_mut();
        if let Some(old) = state.as_ref()
            && !js_sys::Object::is(old.canvas.as_ref(), canvas.as_ref())
        {
            return Err(JsValue::from_str(
                "reattach the original canvas before restarting the widget",
            ));
        }
        if state
            .as_ref()
            .is_some_and(|old| old.ready || old.init_error.is_some())
            && canvas
                .get_context("webgl2")?
                .and_then(|context| context.dyn_into::<WebGl2RenderingContext>().ok())
                .is_some_and(|gl| gl.is_context_lost())
        {
            return Err(JsValue::from_str("WebGL2 context lost"));
        }
        let first = state.is_none();
        let generation = state
            .as_ref()
            .map_or(1, |old| old.generation.wrapping_add(1));
        *state = Some(Widget {
            canvas,
            generation,
            mounted: true,
            visible: true,
            reduced_motion,
            size,
            css_size: Vec2::new(width.max(1) as f32, height.max(1) as f32),
            epochs,
            node_bounds,
            commands,
            hud: "{}".into(),
            ready: false,
            init_error: None,
        });
        Ok((generation, first))
    })?;
    if first {
        let mut app = App::new();
        app.add_plugins(
            DefaultPlugins
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        canvas: Some(canvas_selector.into()),
                        fit_canvas_to_parent: false,
                        prevent_default_event_handling: false,
                        resolution: WindowResolution::new(size.0, size.1)
                            .with_scale_factor_override(size.2),
                        ..default()
                    }),
                    exit_condition: ExitCondition::DontExit,
                    close_when_requested: false,
                    ..default()
                })
                .set(RenderPlugin {
                    render_creation: WgpuSettings {
                        backends: Some(Backends::GL),
                        priority: WgpuSettingsPriority::WebGL2,
                        ..default()
                    }
                    .into(),
                    ..default()
                }),
        )
        .insert_resource(WinitSettings::continuous())
        .add_plugins(GraphViewPlugin)
        .add_systems(Update, receive.before(GraphViewAdvance))
        .add_systems(PostUpdate, publish.after(project))
        .insert_resource(RenderErrorHandler(|error, world, _| {
            WIDGET.with(|state| {
                if let Some(widget) = state.borrow_mut().as_mut() {
                    widget.init_error = Some(error.description.clone());
                }
            });
            world.write_message(AppExit::error());
            RenderErrorPolicy::StopRendering
        }));
        app.sub_app_mut(RenderApp)
            .add_systems(Render, mark_ready.after(RenderSystems::Cleanup));
        app.run();
    }
    Ok(WidgetHandle {
        generation,
        gesture: None,
        last_click: None,
    })
}

fn mark_ready() {
    WIDGET.with(|state| {
        if let Some(widget) = state.borrow_mut().as_mut()
            && widget.mounted
            && widget.visible
        {
            widget.ready = true;
        }
    });
}

fn dimensions(width: u32, height: u32, scale: f32) -> (u32, u32, f32) {
    const MAX_WEBGL_SIZE: f32 = 2048.0;
    let scale = if scale.is_finite() {
        scale.clamp(0.5, 4.0)
    } else {
        1.0
    }
    .min(MAX_WEBGL_SIZE / width.max(height).max(1) as f32);
    let physical = |value: u32| {
        (value.max(1) as f32 * scale)
            .round()
            .clamp(1.0, MAX_WEBGL_SIZE) as u32
    };
    (physical(width), physical(height), scale)
}

#[cfg(test)]
mod tests {
    use super::dimensions;

    #[test]
    fn webgl_dimensions_cap_both_axes_at_a_uniform_scale() {
        assert_eq!(dimensions(1150, 600, 2.0), (2048, 1069, 2048.0 / 1150.0));
        assert_eq!(dimensions(600, 8192, 2.0), (150, 2048, 0.25));
        assert_eq!(dimensions(0, 0, f32::NAN), (1, 1, 1.0));
    }
}

fn parse<T: serde::de::DeserializeOwned>(source: &str) -> Result<T, JsValue> {
    serde_json::from_str(source).map_err(|error| JsValue::from_str(&error.to_string()))
}

fn parse_graph(source: &str) -> Result<GraphData, JsValue> {
    let graph: GraphData = parse(source)?;
    graph.validate_ids().map_err(JsValue::from_str)?;
    Ok(graph)
}

fn sorted_epochs(graph: &GraphData) -> Vec<EpochMarker> {
    let mut epochs = graph
        .metadata
        .as_ref()
        .map_or_else(Vec::new, |metadata| metadata.epochs.clone());
    epochs.sort_by_key(|epoch| epoch.time);
    epochs
}

fn node_bounds(graph: &GraphData) -> HashMap<String, (Option<u64>, Option<u64>)> {
    graph
        .nodes
        .iter()
        .map(|node| (node.id.clone(), (node.valid_from, node.valid_to)))
        .collect()
}

fn receive(
    mut view: ResMut<GraphView>,
    mut camera: Single<&mut Camera, With<GraphCamera>>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
    mut settings: ResMut<WinitSettings>,
) {
    WIDGET.with(|state| {
        let mut state = state.borrow_mut();
        let Some(widget) = state.as_mut() else { return };
        let visible = widget.mounted && widget.visible;
        camera.is_active = visible;
        let mode = if visible {
            UpdateMode::Continuous
        } else {
            UpdateMode::reactive_low_power(Duration::from_millis(250))
        };
        settings.focused_mode = mode;
        settings.unfocused_mode = mode;
        view.reduced_motion = widget.reduced_motion;
        let (width, height, scale_factor) = widget.size;
        // Winit can overwrite the physical size with the CSS size times the browser DPR.
        if window.physical_width() != width
            || window.physical_height() != height
            || window.resolution.scale_factor() != scale_factor
        {
            window
                .resolution
                .set_scale_factor_override(Some(scale_factor));
            window.resolution.set_physical_resolution(width, height);
        }
        view.set_viewport(width, height, scale_factor);
        while view.pop_event().is_some() {}
        for command in widget.commands.drain(..) {
            view.push(command);
        }
    });
}

fn publish(view: Res<GraphView>, mut last: Local<Option<Instant>>) {
    let now = Instant::now();
    if last.is_some_and(|t| now.duration_since(t) < Duration::from_millis(50)) {
        return;
    }
    WIDGET.with(|state| {
        if let Some(widget) = state.borrow_mut().as_mut()
            && widget.mounted
            && widget.visible
        {
            widget.hud = view.web_hud(widget.css_size).to_string();
            *last = Some(now);
        }
    });
}

impl WidgetHandle {
    fn with_widget<T>(&self, f: impl FnOnce(&mut Widget) -> T) -> Option<T> {
        WIDGET.with(|state| {
            state
                .borrow_mut()
                .as_mut()
                .filter(|widget| widget.generation == self.generation && widget.mounted)
                .map(f)
        })
    }

    fn send(&self, command: GraphCommand) {
        self.with_widget(|widget| widget.commands.push(command));
    }

    fn logical_point(&self, point: Vec2) -> Option<Vec2> {
        self.with_widget(|widget| {
            let (width, height, scale) = widget.size;
            point / widget.css_size * (Vec2::new(width as f32, height as f32) / scale)
        })
    }
}

#[wasm_bindgen]
impl WidgetHandle {
    pub fn is_ready(&self) -> bool {
        self.with_widget(|widget| widget.ready && widget.init_error.is_none())
            .unwrap_or(false)
    }

    pub fn init_error(&self) -> Option<String> {
        self.with_widget(|widget| widget.init_error.clone())
            .flatten()
    }

    pub fn load_graph_json(&self, graph_json: &str) -> Result<(), JsValue> {
        let graph = parse_graph(graph_json)?;
        self.with_widget(|widget| {
            widget.epochs = sorted_epochs(&graph);
            widget.node_bounds = node_bounds(&graph);
            widget.commands.push(GraphCommand::SetGraph(graph));
        });
        Ok(())
    }

    pub fn epochs_json(&self) -> String {
        self.with_widget(|widget| serde_json::json!(widget.epochs).to_string())
            .unwrap_or_else(|| "[]".into())
    }

    pub fn set_epoch(&self, epoch_id: &str) {
        self.with_widget(|widget| {
            if let Some(time) = TimeFilter::for_epoch(&widget.epochs, epoch_id) {
                widget.commands.push(GraphCommand::SetTimeFilter(time));
            }
        });
    }

    pub fn node_active_at_epoch(&self, node_id: &str, epoch_id: &str) -> bool {
        self.with_widget(|widget| {
            let Some(&(from, to)) = widget.node_bounds.get(node_id) else {
                return false;
            };
            TimeFilter::for_epoch(&widget.epochs, epoch_id)
                .is_some_and(|time| time.interval_active(from, to))
        })
        .unwrap_or(false)
    }

    pub fn set_layout_mode(&self, mode: &str) -> Result<(), JsValue> {
        let mode = match mode {
            "orbital" => LayoutMode::Radial3D,
            "timeline" => LayoutMode::Timeline3D,
            _ => return Err(JsValue::from_str("expected orbital or timeline")),
        };
        self.send(GraphCommand::SetLayoutMode(mode));
        Ok(())
    }

    pub fn set_playhead(&self, time: f64) {
        if time.is_finite() {
            self.send(GraphCommand::SetTimeFilter(TimeFilter {
                playhead_ts: Some(time.floor() as i64),
                ..default()
            }));
        }
    }

    pub fn set_highlight_drift(&self, highlight_drift: bool) {
        self.send(GraphCommand::SetDisplayConfig(DisplayConfig {
            highlight_drift,
            bloom: false,
            ..default()
        }));
    }

    pub fn select_node(&self, id: Option<String>) {
        self.send(GraphCommand::SelectNode(id));
    }
    pub fn focus_node(&self, id: &str) {
        self.send(GraphCommand::CameraFocusNode(id.into()));
    }
    pub fn fit_camera(&self) {
        self.send(GraphCommand::CameraReset);
    }

    pub fn set_theme_json(&self, theme_json: &str) -> Result<(), JsValue> {
        self.send(GraphCommand::SetTheme(parse(theme_json)?));
        Ok(())
    }

    pub fn set_visible(&mut self, visible: bool) {
        if !visible {
            self.pointer_leave();
        }
        self.with_widget(|widget| widget.visible = visible);
    }

    pub fn pointer_down(&mut self, x: f32, y: f32, pan: bool) {
        let point = Vec2::new(x, y);
        if point.is_finite() {
            self.gesture = Some(Gesture {
                start: point,
                last: point,
                pan,
                dragged: false,
            });
        }
    }

    pub fn pointer_move(&mut self, x: f32, y: f32) {
        let point = Vec2::new(x, y);
        if !point.is_finite() {
            return;
        }
        if let Some(gesture) = &mut self.gesture {
            gesture.dragged |= point.distance_squared(gesture.start) >= 16.0;
            if gesture.dragged {
                let delta = point - gesture.last;
                gesture.last = point;
                let command = if gesture.pan {
                    GraphCommand::CameraPan {
                        delta_x: delta.x,
                        delta_y: delta.y,
                    }
                } else {
                    GraphCommand::CameraOrbit {
                        delta_yaw: -delta.x * 0.009,
                        delta_pitch: -delta.y * 0.009,
                    }
                };
                self.send(command);
                return;
            }
        }
        if let Some(Vec2 { x, y }) = self.logical_point(point) {
            self.send(GraphCommand::PointerMove { x, y });
        }
    }

    pub fn pointer_up(&mut self, x: f32, y: f32) {
        self.pointer_move(x, y);
        let point = Vec2::new(x, y);
        if self.gesture.take().is_some_and(|g| !g.dragged && !g.pan) && point.is_finite() {
            let now = Instant::now();
            let double_click = self.last_click.is_some_and(|(t, p)| {
                now.duration_since(t) <= Duration::from_millis(350)
                    && p.distance_squared(point) <= 100.0
            });
            self.last_click = (!double_click).then_some((now, point));
            if let Some(Vec2 { x, y }) = self.logical_point(point) {
                self.send(GraphCommand::PointerClick { x, y, double_click });
            }
        } else {
            self.last_click = None;
        }
    }

    pub fn pointer_leave(&mut self) {
        self.gesture = None;
        self.last_click = None;
        self.send(GraphCommand::PointerLeave);
    }

    pub fn wheel_zoom(&self, delta: f32) {
        self.send(GraphCommand::CameraZoom { delta });
    }

    pub fn resize(&self, width: u32, height: u32, scale_factor: f32) {
        self.with_widget(|widget| {
            widget.size = dimensions(width, height, scale_factor);
            widget.css_size = Vec2::new(width.max(1) as f32, height.max(1) as f32);
        });
    }

    pub fn poll_hud_state(&self) -> String {
        self.with_widget(|widget| widget.hud.clone())
            .unwrap_or_else(|| "{}".into())
    }

    pub fn unmount(&mut self) {
        self.pointer_leave();
        self.with_widget(|widget| {
            widget.mounted = false;
            widget.visible = false;
            widget.hud.clear();
            widget.commands = vec![
                GraphCommand::PointerLeave,
                GraphCommand::SetGraph(GraphData::default()),
            ];
        });
    }
}
