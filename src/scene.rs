//! Bevy scene shared by the standalone viewer and headless renderer.

use std::collections::{HashMap, HashSet, VecDeque};

use bevy::{
    asset::RenderAssetUsages,
    camera::{CameraUpdateSystems, RenderTarget, visibility::NoFrustumCulling},
    color::{ColorToComponents, Mix},
    core_pipeline::tonemapping::Tonemapping,
    mesh::{PrimitiveTopology, VertexAttributeValues},
    pbr::{DistanceFog, FogFalloff},
    post_process::bloom::{Bloom, BloomCompositeMode},
    prelude::*,
    render::render_resource::Face,
    transform::TransformSystems,
};

use crate::{
    camera::{MAX_DISTANCE, OrbitCamera, pick_node, pick_spheres},
    layout::Layout,
    model::*,
};

#[cfg(not(target_arch = "wasm32"))]
use bevy::{camera::Hdr, core_pipeline::tonemapping::DebandDither, light::AmbientLight};

const WEBGL: bool = cfg!(target_arch = "wasm32");

/// A single graph scene. Install after Bevy's standard 3D rendering plugins.
pub struct GraphViewPlugin;

/// Schedule command producers before this set to apply input in the same frame.
#[derive(SystemSet, Hash, Debug, PartialEq, Eq, Clone)]
pub struct GraphViewAdvance;

impl Plugin for GraphViewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<GraphView>()
            .add_systems(Startup, setup)
            .add_systems(
                Update,
                (advance.in_set(GraphViewAdvance), sync_scene).chain(),
            )
            .add_systems(
                PostUpdate,
                project
                    .after(TransformSystems::Propagate)
                    .after(CameraUpdateSystems),
            );
    }
}

/// Command inbox and output for a graph embedded directly in a Bevy app.
#[derive(Resource)]
pub struct GraphView {
    layout: Layout,
    orbit: OrbitCamera,
    theme: GraphTheme,
    physics: PhysicsConfig,
    filter: GraphFilter,
    time: TimeFilter,
    cluster: ClusterConfig,
    display: DisplayConfig,
    commands: VecDeque<GraphCommand>,
    events: VecDeque<GraphEvent>,
    selected: Option<String>,
    hovered: Option<String>,
    pointer: Option<Vec2>,
    viewport: Vec2,
    scale_factor: f32,
    labels: Vec<ProjectedLabel>,
    clusters: Vec<ClusterSummary>,
    node_fades: Vec<[f32; 2]>,
    edge_fades: Vec<f32>,
    cluster_fades: Vec<f32>,
    fading: bool,
    witness: Option<WitnessSpotlight>,
    stats: RenderStats,
    graph_initialized: bool,
    graph_changed: bool,
    theme_changed: bool,
    positions_dirty: bool,
    styles_dirty: bool,
    edges_dirty: bool,
    guides_dirty: bool,
    camera_dirty: bool,
    projections_dirty: bool,
    shutdown: bool,
    pub(crate) pause_when_inactive: bool,
    #[cfg(target_arch = "wasm32")]
    pub(crate) reduced_motion: bool,
}

impl Default for GraphView {
    fn default() -> Self {
        Self {
            layout: Layout::new(GraphData::default(), LayoutMode::default()),
            orbit: default(),
            theme: default(),
            physics: default(),
            filter: default(),
            time: default(),
            cluster: default(),
            display: default(),
            commands: default(),
            events: default(),
            selected: None,
            hovered: None,
            pointer: None,
            viewport: Vec2::new(640.0, 480.0),
            scale_factor: 1.0,
            labels: vec![],
            clusters: vec![],
            node_fades: vec![],
            edge_fades: vec![],
            cluster_fades: vec![],
            fading: false,
            witness: None,
            stats: default(),
            graph_initialized: false,
            graph_changed: true,
            theme_changed: true,
            positions_dirty: true,
            styles_dirty: true,
            edges_dirty: true,
            guides_dirty: true,
            camera_dirty: true,
            projections_dirty: true,
            shutdown: false,
            pause_when_inactive: WEBGL,
            #[cfg(target_arch = "wasm32")]
            reduced_motion: false,
        }
    }
}

impl GraphView {
    /// Commands queued before `Update` execute that frame; later commands execute next frame.
    pub fn push(&mut self, command: GraphCommand) {
        self.commands.push_back(command);
    }

    pub fn pop_event(&mut self) -> Option<GraphEvent> {
        self.events.pop_front()
    }

    pub fn labels(&self) -> &[ProjectedLabel] {
        &self.labels
    }

    pub fn clusters(&self) -> &[ClusterSummary] {
        &self.clusters
    }

    pub fn display(&self) -> &DisplayConfig {
        &self.display
    }

    pub fn stats(&self) -> RenderStats {
        self.stats
    }

    pub fn physics(&self) -> &PhysicsConfig {
        &self.physics
    }

    pub fn cluster_config(&self) -> &ClusterConfig {
        &self.cluster
    }

    pub fn layout_mode(&self) -> LayoutMode {
        self.layout.mode
    }

    #[cfg(any(test, all(target_arch = "wasm32", feature = "web")))]
    pub(crate) fn web_hud(&self, css_size: Vec2) -> serde_json::Value {
        use serde_json::json;
        let graph = &self.layout.graph;
        let to_css = css_size / self.viewport;
        let time = self.time.active_time();
        let epoch = graph.metadata.as_ref().and_then(|m| {
            m.epochs
                .iter()
                .filter(|e| time.is_some_and(|t| e.time <= t))
                .max_by_key(|e| e.time)
        });
        let selected = self.selected.as_deref().and_then(|id| {
            let i = self.layout.index(id).filter(|&i| self.layout.visible[i])?;
            let node = &graph.nodes[i];
            let (completeness, configured, effective, drift) = node.state_at(&self.time);
            let paths: Vec<_> = self
                .witness
                .iter()
                .flat_map(|w| &w.paths)
                .map(|&i| &graph.witness_paths[i])
                .collect();
            Some(json!({
                "id": node.id, "label": node.label, "configured_summary": configured,
                "effective_summary": effective, "completeness": completeness,
                "drift": drift, "control_layer": node.control_layer, "witness_paths": paths,
            }))
        });
        let labels: Vec<_> = self
            .labels
            .iter()
            .take(24)
            .filter_map(|label| {
                let node = &graph.nodes[self.layout.index(&label.node_id)?];
                let (completeness, _, _, drift) = node.state_at(&self.time);
                Some(json!({
                    "id": node.id, "label": node.label,
                    "x": label.screen_x * to_css.x, "y": label.screen_y * to_css.y,
                    "depth": label.depth, "selected": label.selected, "drift": drift,
                    "completeness": completeness, "control_layer": node.control_layer,
                    "opacity": label.color[3],
                }))
            })
            .collect();
        json!({
            "labels": labels, "selected": selected, "time": time, "epoch": epoch,
            "layout_mode": if self.layout.mode == LayoutMode::Timeline3D { "timeline" } else { "orbital" },
        })
    }

    fn dirty(&self) -> bool {
        self.positions_dirty
            || self.styles_dirty
            || self.edges_dirty
            || self.guides_dirty
            || self.camera_dirty
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn needs_frame(&self) -> bool {
        self.dirty() || self.fading || self.orbit.moving() || self.layout.active(&self.physics)
    }

    pub(crate) fn process_commands(&mut self) {
        if self.commands.is_empty() {
            return;
        }
        let mut pointer_changed = false;
        while let Some(command) = self.commands.pop_front() {
            pointer_changed |= matches!(
                command,
                GraphCommand::PointerMove { .. } | GraphCommand::PointerClick { .. }
            );
            self.command(command);
        }
        if pointer_changed {
            self.update_hover();
        }
    }

    fn update_hover(&mut self) {
        let hit = self.pointer.and_then(|p| self.pick(p));
        self.hover(hit);
    }

    pub fn shutdown_requested(&self) -> bool {
        self.shutdown
    }

    pub(crate) fn set_viewport(&mut self, width: u32, height: u32, scale_factor: f32) {
        let scale_factor = if WEBGL && scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else if scale_factor.is_nan() {
            1.0
        } else {
            scale_factor.clamp(0.5, 4.0)
        };
        let viewport = Vec2::new(width.max(1) as f32, height.max(1) as f32) / scale_factor;
        self.camera_dirty |= self.viewport != viewport || self.scale_factor != scale_factor;
        self.viewport = viewport;
        self.scale_factor = scale_factor;
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    fn fit(&mut self) {
        let aspect = self.viewport.x / self.viewport.y;
        self.orbit.fit_bounds(
            self.layout
                .positions
                .iter()
                .zip(&self.layout.visible)
                .filter_map(|(&p, &v)| v.then_some(p)),
            aspect,
        );
        if self.layout.mode == LayoutMode::Timeline3D {
            // The timeline is a shallow slab, not a sphere. On wide canvases
            // give its long axis room to read without excessive vertical space.
            let widescreen = ((aspect - 1.15) / 0.55).clamp(0.0, 1.0);
            self.orbit.target_distance =
                (self.orbit.target_distance * (1.0 - 0.22 * widescreen)).max(2.0);
        }
    }

    fn select(&mut self, selected: Option<String>) {
        if selected != self.selected {
            self.selected = selected;
            self.events
                .push_back(GraphEvent::Selected(self.selected.clone()));
            self.refilter();
        }
    }

    fn hover(&mut self, hovered: Option<String>) {
        if hovered != self.hovered {
            self.hovered = hovered;
            self.events
                .push_back(GraphEvent::Hovered(self.hovered.clone()));
            self.update_spotlight();
            self.styles_dirty = true;
        }
    }

    fn refilter(&mut self) {
        self.layout
            .filter(&self.filter, &self.time, self.selected.as_deref());
        self.update_spotlight();
        self.positions_dirty = true;
        self.styles_dirty = true;
    }

    fn update_spotlight(&mut self) {
        self.witness = self.selected.as_deref().and_then(|id| {
            let layout = &self.layout;
            let selected = layout.index(id).filter(|&i| layout.visible[i])?;
            let active =
                |path: &&WitnessPath| self.time.interval_active(path.valid_from, path.valid_to);
            let paths = &layout.graph.witness_paths;
            let source = paths
                .iter()
                .filter(active)
                .any(|path| path.source_node == id);
            let incident_edges: HashSet<_> = if source {
                HashSet::new()
            } else {
                layout
                    .visible_edges
                    .iter()
                    .filter_map(|&i| {
                        let (a, b) = layout.endpoints[i]?;
                        if a == selected || b == selected {
                            layout.graph.edges[i].id.as_deref()
                        } else {
                            None
                        }
                    })
                    .collect()
            };
            let mut witness = WitnessSpotlight::default();
            let mut edge_ids = HashSet::new();
            for (i, path) in paths.iter().enumerate().filter(|(_, path)| {
                active(path)
                    && if source {
                        path.source_node == id
                    } else {
                        path.target_nodes.iter().any(|target| target == id)
                            || path
                                .edge_ids
                                .iter()
                                .any(|edge| incident_edges.contains(edge.as_str()))
                    }
            }) {
                witness.paths.push(i);
                witness.nodes.extend(
                    std::iter::once(&path.source_node)
                        .chain(&path.target_nodes)
                        .filter_map(|node| layout.index(node)),
                );
                edge_ids.extend(path.edge_ids.iter().map(String::as_str));
            }
            if witness.paths.is_empty() {
                return None;
            }
            witness.nodes.insert(selected);
            for &i in &layout.visible_edges {
                if layout.graph.edges[i]
                    .id
                    .as_deref()
                    .is_some_and(|id| edge_ids.contains(id))
                    && let Some((a, b)) = layout.endpoints[i]
                {
                    witness.edges.insert(i);
                    witness.nodes.extend([a, b]);
                }
            }
            Some(witness)
        });
        self.layout.spotlight(
            self.hovered
                .as_deref()
                .filter(|id| {
                    self.layout
                        .index(id)
                        .is_some_and(|i| self.layout.visible[i])
                })
                .or(self.selected.as_deref()),
        );
    }

    fn step_fades(&mut self, dt: f32) {
        if !self.styles_dirty && !self.edges_dirty && !self.guides_dirty && !self.fading {
            return;
        }
        self.fading = false;
        let spot = spotlighted(self);
        let focused = focused_cluster(self);
        let amount = 1.0 - (-24.0 * dt.clamp(0.0, 0.05)).exp();
        let snap = self.graph_changed;
        #[cfg(target_arch = "wasm32")]
        let snap = snap || self.reduced_motion;
        let approach = |old: f32, goal: f32, epsilon: f32| {
            if snap || (goal - old).abs() < epsilon {
                goal
            } else {
                old + (goal - old) * amount
            }
        };
        self.node_fades
            .resize(self.layout.positions.len(), [100.0, 8.0]);
        for i in 0..self.node_fades.len() {
            let goal = node_style(self, i, spot, focused);
            let previous = self.node_fades[i];
            let next = std::array::from_fn(|j| approach(previous[j], goal[j], 0.48));
            self.fading |= next != goal;
            self.styles_dirty |= next != previous;
            self.node_fades[i] = next;
        }
        self.edge_fades.resize(self.layout.graph.edges.len(), 0.0);
        for &i in &self.layout.visible_edges {
            let goal = edge_alpha(self, i, spot, focused);
            let previous = self.edge_fades[i];
            let next = approach(previous, goal, 0.002);
            self.fading |= next != goal;
            self.edges_dirty |= next != previous;
            self.edge_fades[i] = next;
        }
        self.cluster_fades.resize(self.layout.clusters.len(), 1.0);
        for i in 0..self.cluster_fades.len() {
            let local = focused == Some(i as u32)
                || self.layout.clusters[i]
                    .members
                    .iter()
                    .any(|&i| self.layout.hop_distances[i] == Some(0));
            let goal = if local {
                1.8
            } else if spot {
                0.32
            } else {
                1.0
            };
            let previous = self.cluster_fades[i];
            let next = approach(previous, goal, 0.006);
            self.fading |= next != goal;
            self.guides_dirty |= next != previous;
            self.cluster_fades[i] = next;
        }
    }

    fn projection(&self) -> PerspectiveProjection {
        PerspectiveProjection {
            fov: self.orbit.fov_y_radians,
            far: (self.orbit.distance * 4.0).max(2000.0),
            ..default()
        }
    }

    fn pick(&self, point: Vec2) -> Option<String> {
        pick_node(
            point,
            self.viewport,
            1.0,
            &self.orbit.transform(),
            &self.projection(),
            self.layout
                .positions
                .iter()
                .enumerate()
                .filter(|(i, _)| self.layout.visible[*i])
                .map(|(i, &p)| (i, p, self.layout.radius(i))),
        )
        .map(|i| self.layout.graph.nodes[i].id.clone())
    }

    fn focus(&mut self, id: &str) {
        if let Some(i) = self.layout.index(id) {
            self.orbit.target_focus = self.layout.positions[i];
            self.orbit.target_distance = (self.layout.radius(i) * 10.0)
                .clamp(4.0, 26.0)
                .min(self.orbit.target_distance)
                .max((self.layout.radius(i) * 3.0).max(2.0));
        }
    }

    fn set_cluster_focus(&mut self, focus: Option<u32>) {
        if self.cluster.focused_cluster != focus {
            self.cluster.focused_cluster = focus;
            self.events.push_back(GraphEvent::FocusedCluster(focus));
            self.styles_dirty = true;
        }
    }

    fn pick_cluster(&self, point: Vec2) -> Option<u32> {
        if !self.cluster.show_hulls {
            return None;
        }
        pick_spheres(
            point,
            self.viewport,
            &self.orbit.transform(),
            &self.projection(),
            self.layout
                .cluster_bounds
                .iter()
                .enumerate()
                .filter(|(_, b)| b.visible_count >= 2)
                .map(|(i, b)| (i as u32, b.centroid, b.radius * 1.15)),
            0.0,
        )
    }

    fn command(&mut self, command: GraphCommand) {
        match command {
            GraphCommand::SetGraph(graph) => {
                if let Err(error) = graph.validate_ids() {
                    self.events.push_back(GraphEvent::Error(error.into()));
                    return;
                }
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|id| !graph.nodes.iter().any(|node| &node.id == id))
                {
                    self.select(None);
                }
                self.hover(None);
                self.set_cluster_focus(None);
                self.layout =
                    Layout::with_clusters(graph, self.layout.mode, &self.cluster, &self.theme);
                self.layout
                    .set_node_size_scale(self.display.node_size_scale);
                self.refilter();
                if !self.graph_initialized && !self.layout.graph.nodes.is_empty() {
                    self.fit();
                    self.orbit.snap();
                    self.graph_initialized = true;
                }
                self.graph_changed = true;
            }
            GraphCommand::Resize {
                width,
                height,
                scale_factor,
            } => self.set_viewport(width, height, scale_factor),
            GraphCommand::SetTheme(theme) => {
                self.theme = theme;
                self.layout.set_clusters(&self.cluster, &self.theme, false);
                self.theme_changed = true;
                self.styles_dirty = true;
                self.edges_dirty = true;
                self.guides_dirty = true;
            }
            GraphCommand::SetLayoutMode(mode) => {
                if self.layout.mode != mode {
                    self.layout.set_mode(mode);
                    if mode == LayoutMode::Timeline3D {
                        self.orbit.preset(CameraPreset::TimelineSide);
                    }
                    self.fit();
                    self.positions_dirty = true;
                }
            }
            GraphCommand::SetPhysics(physics) => {
                self.camera_dirty |= self.physics.paused != physics.paused;
                self.physics = physics;
                if !self.physics.paused {
                    self.layout.reheat();
                }
            }
            GraphCommand::SetClusterConfig(config) => {
                let reseed = self.cluster.strategy != config.strategy;
                let recolor = reseed
                    || self.cluster.color_mode != config.color_mode
                    || self.cluster.color_groups != config.color_groups;
                self.cluster = config;
                if recolor {
                    self.layout.set_clusters(&self.cluster, &self.theme, reseed);
                }
                if reseed {
                    self.fit();
                    self.positions_dirty = true;
                }
                self.theme_changed |= recolor;
                self.styles_dirty = true;
                self.edges_dirty |= recolor;
                self.guides_dirty = true;
            }
            GraphCommand::SetDisplayConfig(mut display) => {
                let bounded = |v: f32, fallback, min, max| {
                    if v.is_finite() {
                        v.clamp(min, max)
                    } else {
                        fallback
                    }
                };
                display.node_size_scale = bounded(display.node_size_scale, 1.0, 0.1, 4.0);
                display.link_opacity = bounded(display.link_opacity, 1.0, 0.0, 1.0);
                display.text_fade_threshold = bounded(display.text_fade_threshold, 6.5, 0.0, 100.0);
                self.layout.set_node_size_scale(display.node_size_scale);
                let drift_changed = self.display.highlight_drift != display.highlight_drift;
                self.styles_dirty |= drift_changed;
                self.positions_dirty |= self.display.node_size_scale != display.node_size_scale;
                self.edges_dirty |= drift_changed
                    || self.display.curved_edges != display.curved_edges
                    || self.display.show_arrows != display.show_arrows
                    || self.display.link_opacity != display.link_opacity;
                self.guides_dirty |= self.display.show_grid != display.show_grid;
                self.camera_dirty |= self.display.bloom != display.bloom
                    || self.display.text_fade_threshold != display.text_fade_threshold;
                self.display = display;
            }
            GraphCommand::Reheat => self.layout.reheat(),
            GraphCommand::SetFilter(filter) => {
                self.filter = filter;
                self.refilter();
            }
            GraphCommand::SetTimeFilter(time) => {
                self.time = time;
                self.refilter();
            }
            GraphCommand::CameraOrbit {
                delta_yaw,
                delta_pitch,
            } => self.orbit.orbit(delta_yaw, delta_pitch),
            GraphCommand::CameraPan { delta_x, delta_y } => {
                self.orbit.pan(delta_x, delta_y, self.viewport.y)
            }
            GraphCommand::CameraZoom { delta } => self.orbit.zoom(delta),
            GraphCommand::CameraReset => {
                self.set_cluster_focus(None);
                self.orbit
                    .preset(if self.layout.mode == LayoutMode::Timeline3D {
                        CameraPreset::TimelineSide
                    } else {
                        CameraPreset::Perspective
                    });
                self.fit();
            }
            GraphCommand::CameraPreset(preset) => self.orbit.preset(preset),
            GraphCommand::CameraFocusNode(id) => self.focus(&id),
            GraphCommand::CameraFocusCluster(id) => {
                if let Some(bounds) = self.layout.cluster_bounds.get(id as usize)
                    && bounds.visible_count > 0
                {
                    let aspect = (self.viewport.x / self.viewport.y).clamp(0.05, 1.0);
                    let half_angle = ((self.orbit.fov_y_radians * 0.5).tan() * aspect).atan();
                    self.orbit.target_focus = bounds.centroid;
                    self.orbit.target_distance =
                        ((bounds.radius * 1.15 + 0.5) / half_angle.sin()).clamp(2.0, MAX_DISTANCE);
                    if self.cluster.focused_cluster == Some(id) {
                        self.events.push_back(GraphEvent::FocusedCluster(Some(id)));
                    } else {
                        self.set_cluster_focus(Some(id));
                    }
                }
            }
            GraphCommand::PointerMove { x, y } => self.pointer = Some(Vec2::new(x, y)),
            GraphCommand::PointerLeave => {
                self.pointer = None;
                self.hover(None);
            }
            GraphCommand::PointerClick { x, y, double_click } => {
                let point = Vec2::new(x, y);
                self.pointer = Some(point);
                let picked = self.pick(point);
                if picked.is_none()
                    && let Some(id) = self.pick_cluster(point)
                {
                    self.select(None);
                    self.command(GraphCommand::CameraFocusCluster(id));
                    return;
                }
                if double_click && let Some(id) = &picked {
                    self.focus(id);
                    self.events.push_back(GraphEvent::Activated(id.clone()));
                }
                if picked.is_none() && self.selected.is_none() {
                    self.events.push_back(GraphEvent::Selected(None));
                } else {
                    self.select(picked);
                }
            }
            GraphCommand::SelectNode(id) => {
                self.select(id.filter(|id| self.layout.index(id).is_some()))
            }
            GraphCommand::Shutdown => self.shutdown = true,
        }
    }
}

#[derive(Component)]
pub(crate) struct GraphCamera;

/// If provided, the graph camera uses this target rather than the primary window.
#[derive(Resource, Clone)]
pub struct GraphRenderTarget(pub RenderTarget);

type MaterialEntity = (Entity, Handle<StandardMaterial>);

#[derive(Resource)]
struct SceneAssets {
    shapes: [Handle<Mesh>; 7],
    nodes: Vec<Entity>,
    edges: Handle<Mesh>,
    guides: Handle<Mesh>,
    shell: Handle<Mesh>,
    ring: Handle<Mesh>,
    halos: [MaterialEntity; 2],
    hulls: Vec<Option<[MaterialEntity; 2]>>,
    materials: HashMap<([u8; 4], u8, u8), Handle<StandardMaterial>>,
    material_order: VecDeque<([u8; 4], u8, u8)>,
}

fn bloom() -> Bloom {
    Bloom {
        intensity: 0.13,
        low_frequency_boost: 0.5,
        high_pass_frequency: 0.9,
        composite_mode: BloomCompositeMode::EnergyConserving,
        ..Bloom::NATURAL
    }
}

fn fog(view: &GraphView) -> DistanceFog {
    DistanceFog {
        color: backdrop(view.theme.background),
        falloff: FogFalloff::Linear {
            start: view.orbit.distance * 1.15,
            end: view.orbit.distance * 2.8,
        },
        ..default()
    }
}

fn backdrop(rgba: [f32; 4]) -> Color {
    // ACES compresses the near-black toe. Lift only nonzero dark channels before
    // tonemapping so the obsidian backdrop doesn't disappear into pure black.
    let mut c = color(rgba).to_linear();
    let lift = |x: f32| x + (x * 220.0).min(1.0) * (1.0 - x * 8.0).max(0.0) * 0.0115;
    (c.red, c.green, c.blue) = (lift(c.red), lift(c.green), lift(c.blue));
    c.into()
}

fn setup(
    mut commands: Commands,
    view: Res<GraphView>,
    target: Option<Res<GraphRenderTarget>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mut camera = commands.spawn((
        GraphCamera,
        Camera3d::default(),
        Camera {
            clear_color: ClearColorConfig::Custom(backdrop(view.theme.background)),
            ..default()
        },
        target.map_or_else(RenderTarget::default, |target| target.0.clone()),
        Projection::Perspective(view.projection()),
        view.orbit.transform(),
        fog(&view),
    ));
    #[cfg(target_arch = "wasm32")]
    camera.insert((Msaa::Off, Tonemapping::None));
    #[cfg(not(target_arch = "wasm32"))]
    camera.insert((
        Hdr,
        Msaa::Sample4,
        Tonemapping::AcesFitted,
        DebandDither::Enabled,
        bloom(),
        AmbientLight {
            color: Color::srgb(1.0, 0.87, 0.74),
            brightness: 65.0,
            ..default()
        },
    ));
    #[cfg(not(target_arch = "wasm32"))]
    for (xyz, illuminance, color) in [
        (
            Vec3::new(3.0, 7.0, 6.0),
            3_400.0,
            Color::srgb(1.0, 0.92, 0.83),
        ),
        (
            Vec3::new(-5.0, 2.0, -5.0),
            1_800.0,
            Color::srgb(0.58, 0.74, 1.0),
        ),
    ] {
        commands.spawn((
            DirectionalLight {
                color,
                illuminance,
                ..default()
            },
            Transform::from_translation(xyz).looking_at(Vec3::ZERO, Vec3::Y),
        ));
    }
    let sphere = Sphere::new(1.0)
        .mesh()
        .ico(3)
        .expect("valid sphere subdivision");
    let mut shell = sphere.clone();
    let Some(VertexAttributeValues::Float32x3(points)) = shell.attribute(Mesh::ATTRIBUTE_POSITION)
    else {
        unreachable!("sphere positions are Float32x3");
    };
    let haze: Vec<_> = points
        .iter()
        .map(|p| [1.0, 1.0, 1.0, p[2].max(0.0).powi(3) * 0.74])
        .collect();
    shell.insert_attribute(Mesh::ATTRIBUTE_COLOR, haze);
    let shell = meshes.add(shell);
    let shapes = [
        meshes.add(sphere),
        meshes.add(diamond(1.14, 0.72)),
        meshes.add(Cuboid::from_size(Vec3::splat(1.42))),
        meshes.add(Cone {
            radius: 0.78,
            height: 1.72,
        }),
        meshes.add(
            Torus::new(0.37, 0.95)
                .mesh()
                .minor_resolution(12)
                .major_resolution(24),
        ),
        meshes.add(diamond(1.37, 0.58)),
        meshes.add(Cuboid::new(1.58, 0.86, 1.08)),
    ];
    let material = materials.add(StandardMaterial {
        unlit: true,
        // Use the same additive blend as cluster accents: overlapping lines and
        // hulls then look the same regardless of their camera-relative sort order.
        alpha_mode: if WEBGL {
            AlphaMode::Blend
        } else {
            AlphaMode::Add
        },
        ..default()
    });
    let edges = meshes.add(lines(vec![], vec![]));
    let guides = meshes.add(lines(vec![], vec![]));
    for mesh in [&edges, &guides] {
        commands.spawn((
            Mesh3d(mesh.clone()),
            MeshMaterial3d(material.clone()),
            NoFrustumCulling,
        ));
    }
    let halo_mesh = meshes.add(Torus {
        minor_radius: 0.045,
        major_radius: 1.65,
    });
    let halos = [view.theme.selected, view.theme.hovered].map(|tint| {
        let base = color(tint).to_linear();
        let material = materials.add(StandardMaterial {
            base_color: if WEBGL { color(tint) } else { Color::BLACK },
            unlit: WEBGL,
            emissive: base * 1.35,
            alpha_mode: if WEBGL {
                AlphaMode::Blend
            } else {
                AlphaMode::Add
            },
            ..default()
        });
        let entity = commands
            .spawn((
                Mesh3d(halo_mesh.clone()),
                MeshMaterial3d(material.clone()),
                Visibility::Hidden,
            ))
            .id();
        (entity, material)
    });
    let mut ring = LineBatch::default();
    ring.ring(48, Vec4::ONE, |s, c| Vec3::new(c, 0.0, s));
    commands.insert_resource(SceneAssets {
        shapes,
        edges,
        guides,
        shell,
        ring: meshes.add(ring.mesh()),
        halos,
        hulls: vec![],
        nodes: vec![],
        materials: HashMap::new(),
        material_order: VecDeque::new(),
    });
}

fn diamond(height: f32, width: f32) -> Mesh {
    let ring = [
        Vec3::X * width,
        Vec3::NEG_Z * width,
        Vec3::NEG_X * width,
        Vec3::Z * width,
    ];
    let positions: Vec<_> = (0..4)
        .flat_map(|i| {
            let (a, b) = (ring[i], ring[(i + 1) % 4]);
            [Vec3::Y * height, a, b, Vec3::NEG_Y * height, b, a].map(|p| p.to_array())
        })
        .collect();
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    )
    .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.compute_flat_normals();
    mesh
}

fn lines(positions: Vec<[f32; 3]>, colors: Vec<[f32; 4]>) -> Mesh {
    Mesh::new(PrimitiveTopology::LineList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_COLOR, colors)
}

type GraphCameraState = (
    Entity,
    &'static mut Camera,
    &'static mut Transform,
    &'static mut DistanceFog,
    &'static mut Projection,
    Has<Bloom>,
);

fn advance(
    time: Res<Time<Real>>,
    mut view: ResMut<GraphView>,
    camera: Single<GraphCameraState, With<GraphCamera>>,
    mut commands: Commands,
) {
    let (entity, mut camera, mut transform, mut distance_fog, mut projection, has_bloom) =
        camera.into_inner();
    view.process_commands();
    if view.theme_changed {
        camera.clear_color = ClearColorConfig::Custom(backdrop(view.theme.background));
        *distance_fog = fog(&view);
    }
    if view.pause_when_inactive && !camera.is_active {
        return;
    }
    let dt = time.delta_secs();
    let view = view.as_mut();
    let was_hot = view.layout.active(&view.physics);
    view.layout.step(&view.physics, dt);
    view.orbit.step(dt.min(0.1));
    #[cfg(target_arch = "wasm32")]
    if view.reduced_motion {
        view.orbit.snap();
    }
    view.positions_dirty |= was_hot && dt > 0.0;
    view.step_fades(dt);
    if !WEBGL && has_bloom != view.display.bloom {
        if view.display.bloom {
            commands.entity(entity).insert(bloom());
        } else {
            commands.entity(entity).remove::<Bloom>();
        }
    }
    let pose = view.orbit.transform();
    view.camera_dirty |= *transform != pose;
    if *transform != pose {
        *transform = pose;
        *distance_fog = fog(view);
        if let Projection::Perspective(lens) = &mut *projection {
            lens.far = view.projection().far;
        }
    }
    if camera.is_active {
        view.stats.frame_index += 1;
    }
    view.stats.layout_heat = if view.layout.active(&view.physics) {
        view.layout.heat
    } else {
        0.0
    };
    if dt > 0.0 {
        let fps = 1.0 / dt;
        view.stats.fps_estimate = if view.stats.fps_estimate == 0.0 {
            fps
        } else {
            view.stats.fps_estimate * 0.9 + fps * 0.1
        };
    }
}

#[derive(Default)]
struct WitnessSpotlight {
    paths: Vec<usize>,
    nodes: HashSet<usize>,
    edges: HashSet<usize>,
}

fn spotlighted(view: &GraphView) -> bool {
    view.layout.hop_distances.contains(&Some(0)) || focused_cluster(view).is_some()
}

fn focused_cluster(view: &GraphView) -> Option<u32> {
    view.cluster.focused_cluster.filter(|&id| {
        view.layout
            .cluster_bounds
            .get(id as usize)
            .is_some_and(|c| c.visible_count > 0)
    })
}

fn node_style(view: &GraphView, i: usize, spot: bool, focused: Option<u32>) -> [f32; 2] {
    let layout = &view.layout;
    let node = &layout.graph.nodes[i];
    let (_, _, _, drift) = node.state_at(&view.time);
    let id = &node.id;
    if let Some(witness) = &view.witness {
        return if !witness.nodes.contains(&i) {
            [22.0, 0.0]
        } else if view.selected.as_ref() == Some(id) || (view.display.highlight_drift && drift) {
            [100.0, 100.0]
        } else {
            [100.0, 58.0]
        };
    }
    if view.display.highlight_drift && drift {
        return [100.0, 86.0];
    }
    let active = view.selected.as_ref() == Some(id) || view.hovered.as_ref() == Some(id);
    let local = focused.is_some() && layout.assignments[i].cluster_id == focused;
    match layout.hop_distances[i] {
        _ if active => [100.0, 100.0],
        _ if layout.search[i] => [100.0, 72.0],
        _ if !view.filter.search_query.trim().is_empty() => {
            [if spot && !local { 30.0 } else { 66.0 }, 16.0]
        }
        Some(1) => [100.0, 32.0],
        Some(2) if !local => [58.0, 13.0],
        _ if spot && !local => [30.0, 0.0],
        _ if layout.recent[i] > 0.0 => [100.0, 16.0 + layout.recent[i] * 56.0],
        _ if layout.degree[i] >= 6 => [100.0, 28.0],
        _ => [100.0, 16.0],
    }
}

fn node_tint(view: &GraphView, i: usize, recent: f32) -> Color {
    let base = color(view.layout.assignments[i].resolved_color);
    let base = if view.layout.search[i] {
        base.mix(&color(view.theme.search), 0.72)
    } else {
        base.mix(&color(view.theme.recent), recent * 0.75)
    };
    let (completeness, _, _, drift) = view.layout.graph.nodes[i].state_at(&view.time);
    governance_tint(base, completeness, view.display.highlight_drift && drift)
}

fn governance_tint(base: Color, completeness: Option<Completeness>, drift: bool) -> Color {
    if drift {
        return Color::srgb(1.0, 0.35, 0.17);
    }
    match completeness {
        None => base,
        Some(Completeness::Exact) => base.with_alpha(1.0),
        Some(Completeness::Bounded) => Color::srgb(0.98, 0.69, 0.25),
        Some(Completeness::Unresolved) => Color::srgba(0.61, 0.49, 0.76, 0.58),
        Some(Completeness::ProvenAbsent) => Color::srgba(0.49, 0.61, 0.72, 0.39),
    }
}

#[derive(Default)]
struct LineBatch {
    positions: Vec<[f32; 3]>,
    colors: Vec<[f32; 4]>,
}

impl LineBatch {
    fn segment(&mut self, p: Vec3, q: Vec3, a: Vec4, b: Vec4) {
        self.positions.extend([p.to_array(), q.to_array()]);
        self.colors.extend([a.to_array(), b.to_array()]);
    }

    fn ring(&mut self, n: usize, tint: Vec4, point: impl Fn(f32, f32) -> Vec3) {
        let at = |i| {
            let (s, c) = (i as f32 * std::f32::consts::TAU / n as f32).sin_cos();
            point(s, c)
        };
        for i in 0..n {
            self.segment(at(i), at(i + 1), tint, tint);
        }
    }

    fn mesh(self) -> Mesh {
        lines(self.positions, self.colors)
    }
}

fn curve(from: Vec3, to: Vec3, curved: bool, reverse: bool) -> (Vec3, usize) {
    let delta = to - from;
    let midpoint = from + delta * 0.5;
    if !curved || delta.length_squared() < 1e-8 {
        return (midpoint, 1);
    }
    let sign = if reverse { -1.0 } else { 1.0 };
    let axis = delta.normalize() * sign;
    let sideways = axis.cross(Vec3::Y);
    let t = (sideways.length() / 0.25).clamp(0.0, 1.0);
    let normal = axis
        .cross(Vec3::Z)
        .lerp(sideways.normalize_or_zero(), t * t * (3.0 - 2.0 * t));
    (
        midpoint + normal * sign * (delta.length() * 0.28).min(3.8),
        8,
    )
}

fn edge_alpha(view: &GraphView, i: usize, spot: bool, focused: Option<u32>) -> f32 {
    let layout = &view.layout;
    let Some((a, b)) = layout.endpoints[i] else {
        return 0.0;
    };
    let edge = &layout.graph.edges[i];
    let drift = view.display.highlight_drift && edge.drift;
    let dim = if view.display.highlight_drift && !drift {
        0.66
    } else {
        1.0
    };
    if let Some(witness) = &view.witness {
        return view.display.link_opacity
            * dim
            * if witness.edges.contains(&i) {
                1.0
            } else if drift {
                0.18
            } else {
                0.05
            };
    }
    if drift || edge.completeness == Some(Completeness::Exact) && !spot {
        return view.display.link_opacity * dim;
    }
    let hops = [layout.hop_distances[a], layout.hop_distances[b]];
    let incident = matches!(hops, [Some(0), Some(0 | 1)] | [Some(1), Some(0)]);
    let local = focused.is_some()
        && [a, b]
            .into_iter()
            .all(|i| layout.assignments[i].cluster_id == focused);
    view.display.link_opacity
        * dim
        * if incident {
            0.88
        } else if local {
            0.36
        } else if spot {
            0.08
        } else if layout.graph.edges[i].weight > 1.15 || layout.degree[a].max(layout.degree[b]) >= 7
        {
            0.28
        } else {
            0.20
        }
}

fn edges_for(view: &GraphView) -> Mesh {
    let layout = &view.layout;
    let mut batch = LineBatch::default();
    for &i in &layout.visible_edges {
        let edge = &layout.graph.edges[i];
        let Some((a, b)) = layout.endpoints[i] else {
            continue;
        };
        let (from, to) = (layout.positions[a], layout.positions[b]);
        let alpha = view.edge_fades[i];
        let tint = |node: usize| {
            let base = color(layout.assignments[node].resolved_color).to_linear();
            let mixed = view
                .theme
                .edge_colors
                .get(&edge.kind)
                .map_or(base, |&rgba| {
                    let mix = if edge.kind == EdgeKind::Semantic {
                        0.65
                    } else {
                        0.22
                    };
                    base.mix(&color(rgba).to_linear(), mix)
                });
            let mixed = governance_tint(
                mixed.into(),
                edge.completeness,
                view.display.highlight_drift && edge.drift,
            )
            .to_linear();
            Vec4::from_array(mixed.to_f32_array()).with_w(alpha * mixed.alpha)
        };
        let (ta, tb) = (tint(a), tint(b));
        if a == b || from.distance_squared(to) < 1e-8 {
            let radius = layout.radius(a).max(layout.radius(b)) * 1.75;
            let axis = Vec3::new(0.0, 1.0, 1.0).normalize();
            batch.ring(16, ta.lerp(tb, 0.5), |s, c| {
                from + (Vec3::X * c + axis * s) * radius
            });
            continue;
        }
        let (control, segments) = curve(from, to, view.display.curved_edges, edge.from > edge.to);
        let point = |t: f32| from.lerp(control, t).lerp(control.lerp(to, t), t);
        let mut prev = (from, ta);
        for j in 1..=segments {
            let t = j as f32 / segments as f32;
            let (p, c) = (point(t), ta.lerp(tb, t));
            batch.segment(prev.0, p, prev.1, c);
            prev = (p, c);
        }
        let clearance = layout.radius(b) * 1.70;
        let size = (layout.radius(b) * 0.64).clamp(0.24, 1.4);
        if view.display.show_arrows
            && edge.directed
            && from.distance(to) > layout.radius(a) * 1.65 + clearance + size
        {
            let (mut lo, mut hi) = (0.0, 1.0);
            for _ in 0..10 {
                let mid = (lo + hi) * 0.5;
                if point(mid).distance_squared(to) > clearance * clearance {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            let t = lo;
            let dir = (control - from).lerp(to - control, t).normalize_or_zero();
            let tip = point(t);
            if dir != Vec3::ZERO {
                let side = dir.any_orthonormal_vector() * size * 0.43;
                let tail = tip - dir * size;
                let mut tint = ta.lerp(tb, t);
                if edge.completeness.is_some() || (view.display.highlight_drift && edge.drift) {
                    tint.w = (tint.w * 1.45).min(1.0);
                } else {
                    tint.w = (alpha * 1.45).min(1.0);
                }
                // Two crossed chevrons remain readable at any camera angle.
                for side in [side, dir.cross(side)] {
                    batch.segment(tip, tail + side, tint, tint);
                    batch.segment(tip, tail - side, tint, tint);
                }
            }
        }
    }
    batch.mesh()
}

type NodeComponents = (
    &'static mut Transform,
    &'static mut Visibility,
    &'static mut MeshMaterial3d<StandardMaterial>,
);

fn sync_scene(
    mut commands: Commands,
    mut view: ResMut<GraphView>,
    mut scene: ResMut<SceneAssets>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut nodes: Query<NodeComponents>,
    camera: Single<&Camera, With<GraphCamera>>,
) {
    if (view.pause_when_inactive && !camera.is_active) || !view.dirty() {
        return;
    }
    let view = view.as_mut();
    if view.graph_changed {
        for node in scene.nodes.drain(..) {
            commands.entity(node).despawn();
        }
    }
    if view.graph_changed || view.theme_changed {
        scene.materials.clear();
        scene.material_order.clear();
    }
    let layout = &view.layout;
    if view.positions_dirty || view.styles_dirty {
        for (i, node) in layout.graph.nodes.iter().enumerate() {
            let transform = Transform::from_translation(layout.positions[i])
                .with_scale(Vec3::splat(layout.radius(i)));
            let visibility = if layout.visible[i] {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            if let Some(&entity) = scene.nodes.get(i) {
                if let Ok((mut t, mut v, mut m)) = nodes.get_mut(entity) {
                    if view.positions_dirty {
                        t.set_if_neq(transform);
                        v.set_if_neq(visibility);
                    }
                    if view.styles_dirty {
                        let material = node_material(view, i, &mut scene, &mut materials);
                        m.set_if_neq(MeshMaterial3d(material));
                    }
                }
            } else {
                let shape = scene.shapes[node.kind.shape()].clone();
                let material = node_material(view, i, &mut scene, &mut materials);
                scene.nodes.push(
                    commands
                        .spawn((
                            Mesh3d(shape),
                            MeshMaterial3d(material),
                            transform,
                            visibility,
                        ))
                        .id(),
                );
            }
        }
    }
    let camera = view.orbit.transform();
    let hovered = view
        .hovered
        .as_ref()
        .filter(|id| Some(*id) != view.selected.as_ref());
    if view.camera_dirty || view.positions_dirty || view.styles_dirty {
        for ((entity, material), (id, tint)) in scene.halos.iter().zip([
            (view.selected.as_ref(), view.theme.selected),
            (hovered, view.theme.hovered),
        ]) {
            if view.theme_changed
                && let Some(mut material) = materials.get_mut(material)
            {
                material.emissive = color(tint).to_linear() * 1.35;
                if WEBGL {
                    material.base_color = color(tint);
                }
            }
            let node = id.and_then(|id| layout.index(id)).filter(|&i| {
                layout.visible[i] && view.witness.as_ref().is_none_or(|w| w.nodes.contains(&i))
            });
            let mut entity = commands.entity(*entity);
            if let Some(i) = node {
                let mut transform = Transform::from_translation(layout.positions[i])
                    .with_rotation(camera.rotation)
                    .with_scale(Vec3::splat(layout.radius(i)));
                transform.rotate_local_z(0.34);
                // A 28°-from-face-on tilt leaves room between the ring and the node.
                transform.rotate_local_x(62.0_f32.to_radians());
                entity.insert((transform, Visibility::Visible));
            } else {
                entity.insert(Visibility::Hidden);
            }
        }
    }
    if (view.edges_dirty || view.positions_dirty)
        && let Some(mut mesh) = meshes.get_mut(&scene.edges)
    {
        *mesh = edges_for(view);
    }
    if (view.guides_dirty || view.positions_dirty)
        && let Some(mut mesh) = meshes.get_mut(&scene.guides)
    {
        *mesh = guides_for(view);
    }
    let hull_count = if view.cluster.show_hulls {
        layout.clusters.len()
    } else {
        0
    };
    while scene.hulls.len() > hull_count {
        if let Some(Some(parts)) = scene.hulls.pop() {
            for (entity, _) in parts {
                commands.entity(entity).despawn();
            }
        }
    }
    scene.hulls.resize(hull_count, None);
    if view.guides_dirty || view.positions_dirty || view.camera_dirty {
        for (i, (cluster, bounds)) in layout
            .clusters
            .iter()
            .zip(&layout.cluster_bounds)
            .take(hull_count)
            .enumerate()
        {
            let opacity = view.cluster_fades[i];
            let visibility = if bounds.visible_count >= 2 {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            let shell_pose = Transform::from_translation(bounds.centroid)
                .with_rotation(camera.rotation)
                .with_scale(Vec3::splat(bounds.radius * 1.15));
            let timeline = layout.mode == LayoutMode::Timeline3D;
            let mut ring_pose =
                Transform::from_translation(bounds.centroid).with_scale(Vec3::splat(
                    if timeline {
                        bounds.yz_radius
                    } else {
                        bounds.radius
                    } * 1.15,
                ));
            if timeline {
                ring_pose.rotate_z(std::f32::consts::FRAC_PI_2);
            }
            let dir = (camera.translation - bounds.centroid).normalize_or_zero();
            let t =
                (dir.dot(if timeline { Vec3::X } else { Vec3::Y }).abs() / 0.27).clamp(0.0, 1.0);
            let ring_alpha = (if timeline { 0.13 } else { 0.24 }) * t * t * (3.0 - 2.0 * t);
            let parts = [
                (&scene.shell, shell_pose, 0.045 * opacity, Some(Face::Front)),
                (&scene.ring, ring_pose, ring_alpha * opacity, None),
            ];
            let tint = |alpha| color([cluster.color[0], cluster.color[1], cluster.color[2], alpha]);
            if let Some(entities) = &scene.hulls[i] {
                for (j, ((entity, material), (_, pose, alpha, _))) in
                    entities.iter().zip(parts).enumerate()
                {
                    if (j == 0 || view.positions_dirty || view.guides_dirty)
                        && let Ok((mut t, mut v, _)) = nodes.get_mut(*entity)
                    {
                        t.set_if_neq(pose);
                        v.set_if_neq(visibility);
                    }
                    let tint = tint(alpha);
                    if materials
                        .get(material)
                        .is_some_and(|m| m.base_color != tint)
                        && let Some(mut m) = materials.get_mut(material)
                    {
                        m.base_color = tint;
                    }
                }
            } else if bounds.visible_count >= 2 && (view.guides_dirty || view.positions_dirty) {
                scene.hulls[i] = Some(parts.map(|(mesh, pose, alpha, cull_mode)| {
                    let material = materials.add(StandardMaterial {
                        base_color: tint(alpha),
                        unlit: true,
                        alpha_mode: if WEBGL {
                            AlphaMode::Blend
                        } else {
                            AlphaMode::Add
                        },
                        cull_mode,
                        ..default()
                    });
                    let entity = commands
                        .spawn((
                            Mesh3d(mesh.clone()),
                            MeshMaterial3d(material.clone()),
                            pose,
                            visibility,
                        ))
                        .id();
                    (entity, material)
                }));
            }
        }
    }
    if view.positions_dirty || view.styles_dirty {
        view.stats.visible_nodes = layout.visible.iter().filter(|&&v| v).count();
        view.stats.visible_edges = layout.visible_edges.len();
        view.stats.total_nodes = layout.graph.nodes.len();
        view.stats.total_edges = layout.graph.edges.len();
        view.stats.search_match_count = layout
            .visible
            .iter()
            .zip(&layout.search)
            .filter(|&(&visible, &matched)| visible && matched)
            .count();
    }
    view.projections_dirty = true;
    view.positions_dirty = false;
    view.styles_dirty = false;
    view.edges_dirty = false;
    view.guides_dirty = false;
    view.camera_dirty = false;
    view.graph_changed = false;
    view.theme_changed = false;
}

fn fade_bucket(intensity: f32) -> u8 {
    (intensity * 9.0).round() as u8
}

fn node_material(
    view: &GraphView,
    i: usize,
    scene: &mut SceneAssets,
    materials: &mut Assets<StandardMaterial>,
) -> Handle<StandardMaterial> {
    let recent = f32::from(fade_bucket(view.layout.recent[i])) / 9.0;
    let rgba = node_tint(view, i, recent)
        .to_srgba()
        .to_f32_array()
        .map(|v| (v * 255.0).round() as u8);
    let [shade, glow] = view.node_fades[i].map(|v| fade_bucket(v * 0.01));
    let key = (rgba, shade, glow);
    if let Some(material) = scene.materials.get(&key) {
        return material.clone();
    }
    const CAP: usize = 4096;
    if scene.material_order.len() == CAP
        && let Some(old) = scene.material_order.pop_front()
    {
        scene.materials.remove(&old);
    }
    let base = color(rgba.map(|v| f32::from(v) / 255.0)).to_linear();
    let shade = f32::from(shade) / 9.0;
    let mut tint = base * shade;
    tint.alpha = base.alpha;
    let material = materials.add(StandardMaterial {
        base_color: tint.into(),
        unlit: WEBGL,
        emissive: base * (1.25 * f32::from(glow) / 9.0),
        perceptual_roughness: 0.33,
        metallic: 0.16,
        reflectance: 0.5 * shade,
        alpha_mode: if tint.alpha < 1.0 {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        },
        ..default()
    });
    scene.material_order.push_back(key);
    scene.materials.insert(key, material.clone());
    material
}

fn guides_for(view: &GraphView) -> Mesh {
    let layout = &view.layout;
    let mut batch = LineBatch::default();
    let radius = (layout.graph.nodes.len() as f32).cbrt().max(1.4) * 3.9;
    if !layout.visible.contains(&true) {
        return batch.mesh();
    }
    let guide = Vec4::new(0.10, 0.23, 0.31, 1.0);
    if layout.mode == LayoutMode::Timeline3D {
        let span = layout.timeline_span;
        let spine = guide.with_w(0.72);
        batch.segment(
            Vec3::new(-span, 0.0, 0.0),
            Vec3::new(span, 0.0, 0.0),
            spine,
            spine,
        );
        let extent = layout
            .positions
            .iter()
            .zip(&layout.visible)
            .enumerate()
            .filter(|&(_, (_, &v))| v)
            .map(|(i, (p, _))| p.with_x(0.0).length() + layout.radius(i))
            .fold(0.0, f32::max);
        for i in 0..=8 {
            let x = span * (i as f32 / 4.0 - 1.0);
            batch.ring(
                48,
                guide.with_w(if i % 2 == 0 { 0.17 } else { 0.08 }),
                |s, c| Vec3::new(x, s * extent, c * extent),
            );
            let tick = guide.with_w(if i % 2 == 0 { 0.57 } else { 0.32 });
            batch.segment(
                Vec3::X * x - Vec3::Y * extent * 0.1,
                Vec3::X * x + Vec3::Y * extent * 0.1,
                tick,
                tick,
            );
        }
        for (i, bounds) in layout
            .cluster_bounds
            .iter()
            .enumerate()
            .filter(|(_, c)| c.visible_count >= 2)
        {
            let alpha = guide.with_w(0.3 * view.cluster_fades[i]);
            let y = -extent * 0.3;
            let a = Vec3::new(bounds.min_x, y, 0.0);
            let b = Vec3::new(bounds.max_x, y, 0.0);
            let cap = Vec3::Y * extent * 0.09;
            batch.segment(a, b, alpha, alpha);
            batch.segment(a, a + cap, alpha, alpha);
            batch.segment(b, b + cap, alpha, alpha);
        }
    } else if view.display.show_grid {
        batch.ring(64, guide.with_w(0.15), |s, c| {
            Vec3::new(c * radius, -radius * 0.36, s * radius)
        });
    }
    batch.mesh()
}

fn color([r, g, b, a]: [f32; 4]) -> Color {
    let clamp = |x: f32| {
        if x.is_finite() {
            x.clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    Color::srgba(clamp(r), clamp(g), clamp(b), clamp(a))
}

pub(crate) fn project(
    mut view: ResMut<GraphView>,
    camera: Single<(&Camera, &GlobalTransform), With<GraphCamera>>,
) {
    let (camera, transform) = *camera;
    if view.pause_when_inactive && !camera.is_active {
        return;
    }
    let Some(size) = camera.logical_viewport_size() else {
        view.labels.clear();
        view.clusters.clear();
        view.projections_dirty = true;
        return;
    };
    if !view.projections_dirty && view.viewport == size {
        return;
    }
    view.projections_dirty = false;
    view.viewport = size;
    let layout = &view.layout;
    let focused = focused_cluster(&view);
    view.clusters = layout
        .clusters
        .iter()
        .zip(&layout.cluster_bounds)
        .map(|(cluster, bounds)| {
            let point = (view.cluster.show_labels && bounds.visible_count > 0)
                .then(|| {
                    camera
                        .world_to_viewport(
                            transform,
                            bounds.centroid + *transform.up() * (bounds.radius * 0.72),
                        )
                        .ok()
                })
                .flatten()
                .filter(|p| p.min_element() >= 0.0 && p.x < size.x && p.y < size.y);
            ClusterSummary {
                id: cluster.id,
                name: cluster.name.clone(),
                color: cluster.color,
                member_count: cluster.members.len(),
                visible_count: bounds.visible_count,
                centroid: bounds.centroid.to_array(),
                radius: bounds.radius,
                screen_x: point.map(|p| p.x),
                screen_y: point.map(|p| p.y),
                focused: focused == Some(cluster.id),
            }
        })
        .collect();
    let layout = &view.layout;
    let mut labels = Vec::new();
    for (i, &p) in layout.positions.iter().enumerate() {
        if !layout.visible[i] {
            continue;
        }
        let Ok(point) = camera.world_to_viewport(transform, p) else {
            continue;
        };
        if point.min_element() < 0.0 || point.x >= size.x || point.y >= size.y {
            continue;
        }
        let node = &layout.graph.nodes[i];
        let depth = (p - transform.translation()).dot(*transform.forward());
        let radius_px =
            layout.radius(i) * size.y / (2.0 * depth * (view.orbit.fov_y_radians * 0.5).tan());
        let selected = view.selected.as_ref() == Some(&node.id);
        let witness_member = view.witness.as_ref().is_some_and(|w| w.nodes.contains(&i));
        let hovered =
            view.hovered.as_ref() == Some(&node.id) && (view.witness.is_none() || witness_member);
        let hop_distance = if view.witness.is_none() {
            layout.hop_distances[i]
        } else {
            None
        };
        let mut tint = node_tint(&view, i, layout.recent[i])
            .to_srgba()
            .to_f32_array();
        tint[3] *= view.node_fades[i][0] * 0.01;
        if !(hovered || selected || witness_member || hop_distance == Some(1) || layout.search[i]) {
            let threshold = view.display.text_fade_threshold;
            let fade =
                ((radius_px - threshold * 0.55) / (threshold * 0.9).max(0.001)).clamp(0.0, 1.0);
            if fade == 0.0 {
                continue;
            }
            tint[3] *= fade * fade * (3.0 - 2.0 * fade);
        }
        let label = ProjectedLabel {
            node_id: node.id.clone(),
            label: node.label.clone(),
            kind: node.kind.clone(),
            screen_x: point.x,
            screen_y: point.y,
            depth,
            radius_px,
            hovered,
            selected,
            neighbor: view
                .witness
                .as_ref()
                .map_or(layout.neighbor[i], |_| witness_member && !selected),
            search_match: layout.search[i],
            recently_active: layout.recent[i] > 0.0,
            cluster_id: layout.assignments[i].cluster_id,
            color: tint,
            hop_distance,
        };
        let priority = (
            label.selected,
            label.hovered,
            label.neighbor,
            label.search_match,
        );
        let prominence = radius_px * (1.0 + 0.16 * (layout.degree[i] as f32).ln_1p());
        labels.push((priority, prominence, label));
    }
    labels.sort_unstable_by(|(a, size_a, left), (b, size_b, right)| {
        b.cmp(a)
            .then(size_b.total_cmp(size_a))
            .then(left.depth.total_cmp(&right.depth))
            .then(left.node_id.cmp(&right.node_id))
    });
    view.labels.clear();
    for (_, _, label) in labels {
        if view.labels.len() >= 96 {
            break;
        }
        if label.selected
            || label.hovered
            || view.labels.iter().all(|other| {
                let dx = (label.screen_x - other.screen_x).abs();
                let dy = (label.screen_y - other.screen_y).abs();
                dx >= 45.0 || dy >= 19.0
            })
        {
            view.labels.push(label);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn epoch_changes_update_hud_and_node_material() {
        let mut graph = GraphData::sample_temporal_demo();
        let node = &mut graph.nodes[0];
        let id = node.id.clone();
        node.created_ts = None;
        node.updated_ts = None;
        node.configured_summary = Some("3-of-5 / 48h".into());
        node.effective_summary = Some("2-of-5 / 0s".into());
        node.drift = true;
        node.states = [
            (100, 200, "3-of-5 / 48h", false),
            (200, 500, "2-of-5 / 0s", true),
        ]
        .map(|(from, to, effective, drift)| NodeState {
            valid_from: Some(from),
            valid_to: Some(to),
            completeness: Some(Completeness::Exact),
            configured_summary: node.configured_summary.clone(),
            effective_summary: Some(effective.into()),
            drift,
        })
        .into();
        assert_eq!(node.state_at(&TimeFilter::default()).2, Some("2-of-5 / 0s"));

        let mut world = World::new();
        world.init_resource::<GraphView>();
        world.init_resource::<Time<Real>>();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        world.run_system_once(setup).unwrap();
        {
            let mut view = world.resource_mut::<GraphView>();
            view.command(GraphCommand::SetGraph(graph));
            view.command(GraphCommand::SetDisplayConfig(DisplayConfig {
                highlight_drift: true,
                ..default()
            }));
            view.command(GraphCommand::SelectNode(Some(id)));
        }
        let mut previous = None;
        for (time, effective, drift) in [
            (100, Some("3-of-5 / 48h"), false),
            (200, Some("2-of-5 / 0s"), true),
            (500, None, false),
        ] {
            world
                .resource_mut::<GraphView>()
                .command(GraphCommand::SetTimeFilter(TimeFilter {
                    playhead_ts: Some(time),
                    ..default()
                }));
            world.run_system_once(advance).unwrap();
            world.run_system_once(sync_scene).unwrap();
            let view = world.resource::<GraphView>();
            let hud = view.web_hud(view.viewport);
            assert_eq!(hud["selected"]["configured_summary"], "3-of-5 / 48h");
            assert_eq!(
                hud["selected"]["effective_summary"],
                serde_json::json!(effective)
            );
            assert_eq!(hud["selected"]["drift"], drift);
            assert!(hud.get("stats").is_none());
            let tint = node_tint(view, 0, 0.0).to_srgba();
            assert_eq!(tint.red > 0.9 && tint.green < 0.4, drift);
            let entity = world.resource::<SceneAssets>().nodes[0];
            let material = world
                .get::<MeshMaterial3d<StandardMaterial>>(entity)
                .unwrap()
                .id();
            assert_ne!(previous.replace(material), Some(material));
        }
    }

    #[test]
    fn inactive_camera_applies_theme_before_scene_sync() {
        let mut world = World::new();
        world.init_resource::<GraphView>();
        world.init_resource::<Time<Real>>();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        world.run_system_once(setup).unwrap();
        let entity = world
            .query_filtered::<Entity, With<GraphCamera>>()
            .single(&world)
            .unwrap();
        world.get_mut::<Camera>(entity).unwrap().is_active = false;
        let old_fog = world.get::<DistanceFog>(entity).unwrap().color;
        let theme = GraphTheme::light();
        let clear = backdrop(theme.background);
        world
            .resource_mut::<GraphView>()
            .push(GraphCommand::SetTheme(theme));
        world.run_system_once(advance).unwrap();
        world.run_system_once(sync_scene).unwrap();
        assert!(matches!(
            world.get::<Camera>(entity).unwrap().clear_color,
            ClearColorConfig::Custom(color) if color == clear
        ));
        let fog_color = world.get::<DistanceFog>(entity).unwrap().color;
        assert_ne!(fog_color, old_fog);
        assert_eq!(fog_color, fog(world.resource::<GraphView>()).color);
    }

    #[test]
    fn hidden_first_mount_defers_scene_until_fades_are_ready() {
        let mut app = App::new();
        app.init_resource::<Time<Real>>()
            .init_resource::<Assets<Mesh>>()
            .init_resource::<Assets<StandardMaterial>>()
            .add_plugins(GraphViewPlugin);
        app.add_systems(
            Startup,
            (|mut camera: Single<&mut Camera, With<GraphCamera>>| {
                camera.is_active = false;
            })
            .after(setup),
        );
        let mut larger = GraphData::sample_temporal_demo();
        larger.nodes[1].valid_from = Some(1_750_000_000);
        let mut first = larger.clone();
        first.nodes.truncate(1);
        first.edges.clear();
        let theme = GraphTheme::light();
        let clear = backdrop(theme.background);
        {
            let mut view = app.world_mut().resource_mut::<GraphView>();
            view.pause_when_inactive = true;
            view.push(GraphCommand::SetGraph(first));
            view.push(GraphCommand::SetTheme(theme));
        }
        app.update();
        let world = app.world_mut();
        let camera = world
            .query_filtered::<Entity, With<GraphCamera>>()
            .single(world)
            .unwrap();
        assert!(matches!(
            world.get::<Camera>(camera).unwrap().clear_color,
            ClearColorConfig::Custom(color) if color == clear
        ));
        {
            let mut view = world.resource_mut::<GraphView>();
            assert_eq!(view.layout.graph.nodes.len(), 1);
            assert!(view.node_fades.is_empty());
            assert!(view.theme_changed && view.graph_changed && view.projections_dirty);
            view.push(GraphCommand::SetTimeFilter(TimeFilter {
                playhead_ts: Some(1_740_000_000),
                ..default()
            }));
            view.push(GraphCommand::SetGraph(larger));
        }
        app.update();
        let world = app.world_mut();
        assert!(world.resource::<SceneAssets>().nodes.is_empty());
        assert!(world.resource::<GraphView>().edge_fades.is_empty());
        world.get_mut::<Camera>(camera).unwrap().is_active = true;
        app.update();
        let world = app.world();
        let view = world.resource::<GraphView>();
        let scene = world.resource::<SceneAssets>();
        assert!(scene.nodes.len() > 1);
        assert_eq!(scene.nodes.len(), view.node_fades.len());
        assert_eq!(view.cluster_fades.len(), view.layout.clusters.len());
        assert_eq!(view.time.playhead_ts, Some(1_740_000_000));
        assert_eq!(
            world.get::<Visibility>(scene.nodes[0]),
            Some(&Visibility::Visible)
        );
        assert_eq!(
            world.get::<Visibility>(scene.nodes[1]),
            Some(&Visibility::Hidden)
        );
        assert!(view.node_fades[0][0] > 0.0);
        assert!(view.edge_fades.iter().any(|fade| *fade > 0.0));
        let mesh = world.resource::<Assets<Mesh>>().get(&scene.edges).unwrap();
        assert!(mesh.count_vertices() > 0);
        assert!(!view.theme_changed && !view.graph_changed);
    }

    #[test]
    fn witness_spotlight_uses_only_active_ids_and_prefers_sources() {
        let mut graph = GraphData::sample_temporal_demo();
        graph.nodes.truncate(5);
        for node in &mut graph.nodes {
            node.created_ts = None;
            node.updated_ts = None;
        }
        let edge = |from: &str, to: &str, id: &str| GraphEdge {
            from: from.into(),
            to: to.into(),
            id: Some(id.into()),
            timestamp: None,
            ..graph.edges[0].clone()
        };
        graph.edges = vec![
            edge("n0", "n1", "a"),
            edge("n1", "n2", "b"),
            edge("n0", "n3", "unproven"),
            edge("n0", "n2", "shortcut"),
        ];
        graph.witness_paths = serde_json::from_str(r#"[
            {"id":"out","label":"out","source_node":"n0","target_nodes":["n2"],"edge_ids":["a","b"],"valid_from":10,"valid_to":20},
            {"id":"in","label":"in","source_node":"n4","target_nodes":["n0"],"valid_from":10,"valid_to":20}
        ]"#).unwrap();
        let mut view = GraphView::default();
        view.command(GraphCommand::SetGraph(graph));
        view.command(GraphCommand::SetTimeFilter(TimeFilter {
            playhead_ts: Some(10),
            ..default()
        }));
        view.command(GraphCommand::SelectNode(Some("n0".into())));
        let witness = view.witness.as_ref().unwrap();
        assert_eq!(witness.nodes, HashSet::from([0, 1, 2]));
        assert_eq!(witness.edges, HashSet::from([0, 1]));
        assert!(edge_alpha(&view, 1, true, None) > edge_alpha(&view, 3, true, None));
        assert!(node_style(&view, 2, true, None)[0] > node_style(&view, 3, true, None)[0]);
        view.command(GraphCommand::SelectNode(Some("n2".into())));
        assert_eq!(view.witness.as_ref().unwrap().paths, vec![0]);
        view.command(GraphCommand::SelectNode(Some("n1".into())));
        let witness = view.witness.as_ref().unwrap();
        assert_eq!(witness.nodes, HashSet::from([0, 1, 2]));
        assert_eq!(witness.edges, HashSet::from([0, 1]));
        assert!(edge_alpha(&view, 1, true, None) > edge_alpha(&view, 3, true, None));
        assert!(node_style(&view, 2, true, None)[0] > node_style(&view, 3, true, None)[0]);
        let hud = view.web_hud(view.viewport);
        assert_eq!(hud["selected"]["id"], "n1");
        let paths = hud["selected"]["witness_paths"].as_array().unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0]["id"], "out");
        view.command(GraphCommand::SelectNode(Some("n0".into())));
        view.command(GraphCommand::SetTimeFilter(TimeFilter {
            playhead_ts: Some(20),
            ..default()
        }));
        assert!(view.witness.is_none());
        assert_eq!(view.layout.hop_distances[3], Some(1));
        assert!(edge_alpha(&view, 2, true, None) > edge_alpha(&view, 1, true, None));
        view.command(GraphCommand::SelectNode(Some("n1".into())));
        assert!(view.witness.is_none());
    }

    #[test]
    fn completeness_and_drift_change_node_and_edge_styles() {
        let mut graph = GraphData::sample_temporal_demo();
        graph.nodes[0].completeness = Some(Completeness::Unresolved);
        graph.nodes[0].drift = true;
        graph.edges[0].completeness = Some(Completeness::Bounded);
        graph.edges[0].drift = true;
        let mut view = GraphView::default();
        view.command(GraphCommand::SetGraph(graph));
        let base = Color::srgba(0.2, 0.3, 0.4, 0.5);
        assert_eq!(
            governance_tint(base, Some(Completeness::Exact), false).alpha(),
            1.0
        );
        assert!(
            governance_tint(base, Some(Completeness::ProvenAbsent), false).alpha()
                < node_tint(&view, 0, 0.0).alpha()
        );
        assert!(
            governance_tint(base, Some(Completeness::Bounded), false)
                .to_srgba()
                .green
                > 0.6
        );
        let ordinary = edge_alpha(&view, 1, false, None);
        view.command(GraphCommand::SetDisplayConfig(DisplayConfig {
            highlight_drift: true,
            ..default()
        }));
        let drift = node_tint(&view, 0, 0.0).to_srgba();
        assert!(drift.red > 0.9 && drift.green < 0.4 && drift.alpha == 1.0);
        assert_eq!(edge_alpha(&view, 0, false, None), 1.0);
        assert!(edge_alpha(&view, 1, false, None) < ordinary);
    }

    #[test]
    fn reciprocal_curves_bow_to_opposite_sides() {
        for to in [Vec3::X * 6.0, Vec3::Y * 6.0, Vec3::new(0.01, 6.0, 0.01)] {
            let (ab, _) = curve(Vec3::ZERO, to, true, false);
            let (ba, _) = curve(to, Vec3::ZERO, true, true);
            assert!(ab.distance(ba) > 0.1);
            assert!((ab + ba).abs_diff_eq(to, 1e-5));
        }
    }

    #[test]
    fn camera_only_sync_does_not_touch_nodes_or_meshes() {
        let mut world = World::new();
        world.init_resource::<GraphView>();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        world.run_system_once(setup).unwrap();
        {
            let mut view = world.resource_mut::<GraphView>();
            view.command(GraphCommand::SetGraph(GraphData::sample_temporal_demo()));
            view.step_fades(1.0 / 60.0);
        }
        world.run_system_once(sync_scene).unwrap();
        let entity = world.resource::<SceneAssets>().nodes[0];
        world.clear_trackers();
        world.resource_mut::<GraphView>().camera_dirty = true;
        world.run_system_once(sync_scene).unwrap();
        let node = world.entity(entity);
        assert!(!node.get_ref::<Transform>().unwrap().is_changed());
        assert!(!node.get_ref::<Visibility>().unwrap().is_changed());
        assert!(
            !node
                .get_ref::<MeshMaterial3d<StandardMaterial>>()
                .unwrap()
                .is_changed()
        );
        assert!(!world.is_resource_changed::<Assets<Mesh>>());
    }

    #[test]
    fn empty_click_inside_visible_hull_focuses_the_cluster() {
        let mut graph = GraphData::sample_temporal_demo();
        graph.nodes.truncate(2);
        let mut view = GraphView::default();
        view.command(GraphCommand::SetClusterConfig(ClusterConfig {
            strategy: ClusterStrategy::Folder,
            ..default()
        }));
        view.command(GraphCommand::SetGraph(graph));
        view.orbit.preset(CameraPreset::Front);
        view.orbit.snap();
        view.layout
            .positions
            .copy_from_slice(&[Vec3::NEG_X * 2.0, Vec3::X * 2.0]);
        view.refilter();
        let point = view.viewport * 0.5;
        assert!(view.pick(point).is_none());
        view.command(GraphCommand::PointerClick {
            x: point.x,
            y: point.y,
            double_click: false,
        });
        assert_eq!(view.pop_event(), Some(GraphEvent::FocusedCluster(Some(0))));
    }

    #[test]
    fn scene_camera_uses_hdr_msaa_and_bloom() {
        let mut world = World::new();
        world.init_resource::<GraphView>();
        world.init_resource::<Assets<Mesh>>();
        world.init_resource::<Assets<StandardMaterial>>();
        world.run_system_once(setup).unwrap();
        let (hdr, msaa, tonemapping, dither, bloom) = world
            .query_filtered::<(Has<Hdr>, &Msaa, &Tonemapping, &DebandDither, &Bloom), With<GraphCamera>>()
            .single(&world).unwrap();
        assert!(hdr);
        assert!(matches!(msaa, Msaa::Sample4));
        assert!(matches!(tonemapping, Tonemapping::AcesFitted));
        assert!(matches!(dither, DebandDither::Enabled));
        assert!((bloom.intensity - 0.13).abs() < f32::EPSILON);
    }

    #[test]
    fn self_loop_edge_forms_a_ring_with_governance_tint() {
        let mut graph = GraphData::sample_temporal_demo();
        graph.edges.truncate(1);
        let edge = &mut graph.edges[0];
        edge.to.clone_from(&edge.from);
        edge.completeness = Some(Completeness::Exact);
        edge.drift = true;
        let mut view = GraphView::default();
        view.command(GraphCommand::SetGraph(graph));
        view.display.highlight_drift = true;
        view.step_fades(1.0 / 60.0);
        let mesh = edges_for(&view);
        let Some(VertexAttributeValues::Float32x3(positions)) =
            mesh.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!("ring positions were not batched");
        };
        let node = view.layout.endpoints[0].unwrap().0;
        let center = view.layout.positions[node];
        let radius = view.layout.radius(node) * 1.75;
        assert_eq!(positions.len(), 32);
        for segment in positions.as_chunks::<2>().0 {
            assert_ne!(segment[0], segment[1]);
            for &point in segment {
                assert!((Vec3::from_array(point).distance(center) - radius).abs() < 1e-4);
            }
        }
        let Some(VertexAttributeValues::Float32x4(colors)) = mesh.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("ring colors were not batched");
        };
        assert!(colors.iter().all(|tint| *tint == colors[0]));
        assert!(colors[0][3] > 0.0);
        view.display.highlight_drift = false;
        assert_ne!(
            mesh.attribute(Mesh::ATTRIBUTE_COLOR),
            edges_for(&view).attribute(Mesh::ATTRIBUTE_COLOR)
        );
        view.command(GraphCommand::SelectNode(Some(
            view.layout.graph.nodes[node].id.clone(),
        )));
        assert_eq!(
            edge_alpha(&view, 0, true, None),
            view.display.link_opacity * 0.88
        );
    }

    #[test]
    fn curved_edge_mesh_has_eight_segments_and_mixes_endpoint_colors() {
        let mut graph = GraphData::sample_temporal_demo();
        graph.edges.retain(|e| e.from == "n11" && e.to == "n3");
        let mut view = GraphView::default();
        view.command(GraphCommand::SetClusterConfig(ClusterConfig {
            strategy: ClusterStrategy::Folder,
            ..default()
        }));
        view.command(GraphCommand::SetGraph(graph));
        view.display.show_arrows = false;
        view.step_fades(1.0 / 60.0);
        let curved = edges_for(&view);
        assert_eq!(curved.count_vertices(), 16);
        let Some(VertexAttributeValues::Float32x4(tints)) = curved.attribute(Mesh::ATTRIBUTE_COLOR)
        else {
            panic!("vertex colors were not batched");
        };
        assert_ne!(tints[0], tints[15]);
        assert_eq!(
            tints[7],
            Vec4::from_array(tints[0])
                .lerp(Vec4::from_array(tints[15]), 0.5)
                .to_array()
        );
        view.display.curved_edges = false;
        let straight = edges_for(&view);
        assert_eq!(straight.count_vertices(), 2);
        assert_eq!(
            straight.attribute(Mesh::ATTRIBUTE_COLOR),
            Some(&VertexAttributeValues::Float32x4(vec![tints[0], tints[15]]))
        );
    }

    #[test]
    fn replacing_graph_preserves_camera_and_surviving_selection() {
        let mut view = GraphView::default();
        let mut graph = GraphData::sample_temporal_demo();
        view.command(GraphCommand::SetGraph(graph.clone()));
        view.command(GraphCommand::SelectNode(Some("n3".into())));
        view.command(GraphCommand::CameraZoom { delta: 0.5 });
        view.orbit.snap();
        let pose = view.orbit.transform();
        graph.nodes.retain(|node| node.id == "n3");
        graph.edges.clear();
        view.command(GraphCommand::SetGraph(graph));
        assert_eq!(view.orbit.transform(), pose);
        assert_eq!(view.selected.as_deref(), Some("n3"));
        view.command(GraphCommand::SetGraph(GraphData::default()));
        assert_eq!(view.orbit.transform(), pose);
        assert!(view.selected.is_none());
    }

    #[test]
    fn moving_over_empty_space_does_not_request_a_frame() {
        let mut view = GraphView {
            positions_dirty: false,
            styles_dirty: false,
            edges_dirty: false,
            guides_dirty: false,
            camera_dirty: false,
            ..default()
        };
        view.push(GraphCommand::PointerMove { x: 10.0, y: 10.0 });
        view.process_commands();
        assert!(!view.needs_frame());
        assert!(view.pop_event().is_none());
    }
}
