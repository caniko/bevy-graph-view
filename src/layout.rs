//! Deterministic seeding, filtering and a CPU-only Barnes–Hut layout.

#[cfg(test)]
#[test]
fn local_graph_limits_visible_hops() {
    let mut graph = GraphData::sample_temporal_demo();
    let template = graph.edges[0].clone();
    graph.nodes.truncate(5);
    graph.edges = (0..4)
        .map(|i| GraphEdge {
            from: format!("n{i}"),
            to: format!("n{}", i + 1),
            kind: EdgeKind::Wikilink,
            provenance: DataProvenance::LiveTopology,
            timestamp: None,
            weight: 1.0,
            directed: true,
            ..template.clone()
        })
        .collect();
    let mut layout = Layout::new(graph, LayoutMode::Force3D);
    for depth in 0..=3 {
        layout.filter(
            &GraphFilter {
                local_depth: Some(depth),
                show_orphans: false,
                ..Default::default()
            },
            &TimeFilter::default(),
            Some("n0"),
        );
        assert_eq!(layout.visible_edges.len(), depth as usize);
        assert_eq!(layout.hop_distances[depth as usize], Some(depth));
        assert!(!layout.visible[depth as usize + 1]);
    }
}

use std::collections::{HashMap, HashSet, VecDeque};

use bevy::math::Vec3;

use crate::{
    clustering::{Cluster, ClusterAssignment, assign_with_tags, connected_tags},
    model::*,
};

#[derive(Clone, Copy, Default)]
pub(crate) struct ClusterBounds {
    pub centroid: Vec3,
    pub radius: f32,
    pub yz_radius: f32,
    pub min_x: f32,
    pub max_x: f32,
    pub visible_count: usize,
}

/// Simulation state in graph node order. Invalid endpoints are ignored.
pub struct Layout {
    pub(crate) graph: GraphData,
    pub(crate) mode: LayoutMode,
    pub(crate) positions: Vec<Vec3>,
    velocities: Vec<Vec3>,
    pub(crate) visible: Vec<bool>,
    pub(crate) visible_edges: Vec<usize>,
    pub(crate) neighbor: Vec<bool>,
    pub(crate) hop_distances: Vec<Option<u8>>,
    pub(crate) assignments: Vec<ClusterAssignment>,
    pub(crate) clusters: Vec<Cluster>,
    pub(crate) cluster_bounds: Vec<ClusterBounds>,
    adjacency: Vec<Vec<usize>>,
    connected_tags: Vec<Vec<String>>,
    search_text: String,
    search_rule: RuleQuery,
    pub(crate) search: Vec<bool>,
    pub(crate) recent: Vec<f32>,
    pub(crate) degree: Vec<usize>,
    pub(crate) endpoints: Vec<Option<(usize, usize)>>,
    pub(crate) timeline_span: f32,
    node_size_scale: f32,
    timeline: Vec<f32>,
    shells: Vec<f32>,
    ids: HashMap<String, usize>,
    pub(crate) heat: f32,
    settled_steps: u8,
    octree: Octree,
    radii: Vec<f32>,
    forces: Vec<Vec3>,
    pushes: Vec<Vec3>,
}

impl Layout {
    pub fn new(graph: GraphData, mode: LayoutMode) -> Self {
        Self::with_clusters(
            graph,
            mode,
            &ClusterConfig::default(),
            &GraphTheme::default(),
        )
    }

    pub(crate) fn with_clusters(
        graph: GraphData,
        mode: LayoutMode,
        config: &ClusterConfig,
        theme: &GraphTheme,
    ) -> Self {
        let n = graph.nodes.len();
        let degree = graph.degrees();
        let degree: Vec<_> = graph.nodes.iter().map(|n| degree[&n.id]).collect();
        let ids: HashMap<_, _> = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.clone(), i))
            .collect();
        let endpoints = graph
            .edges
            .iter()
            .map(|e| Some((*ids.get(&e.from)?, *ids.get(&e.to)?)))
            .collect();
        let mut times = graph.nodes.iter().filter_map(GraphNode::timeline_timestamp);
        let (lo, hi) = times.next().map_or((0, 0), |t| {
            times.fold((t, t), |(lo, hi), t| (lo.min(t), hi.max(t)))
        });
        let span = ((n as f32).sqrt() * 2.7).max(7.0);
        let timeline = graph
            .nodes
            .iter()
            .map(|node| match node.timeline_timestamp() {
                Some(t) if hi > lo => {
                    let ratio = (i128::from(t) - i128::from(lo)) as f64
                        / (i128::from(hi) - i128::from(lo)) as f64;
                    (ratio as f32 * 2.0 - 1.0) * span
                }
                _ => 0.0,
            })
            .collect();
        let base = ((n as f32).cbrt() * 2.65).max(3.0);
        let shells: Vec<_> = graph
            .nodes
            .iter()
            .zip(&degree)
            .map(|(node, &d)| {
                base * (1.40 - 0.15 * (d as f32).log2().clamp(0.0, 4.0)
                    + node.kind.shape() as f32 * 0.06)
            })
            .collect();
        let connected_tags = connected_tags(&graph);
        let (assignments, clusters) = assign_with_tags(&graph, config, theme, &connected_tags);
        let mut layout = Self {
            graph,
            mode,
            positions: Vec::new(),
            velocities: vec![Vec3::ZERO; n],
            visible: vec![true; n],
            visible_edges: vec![],
            neighbor: vec![false; n],
            hop_distances: vec![None; n],
            adjacency: vec![vec![]; n],
            connected_tags,
            search_text: String::new(),
            search_rule: RuleQuery::default(),
            assignments,
            cluster_bounds: vec![ClusterBounds::default(); clusters.len()],
            clusters,
            search: vec![false; n],
            recent: vec![0.0; n],
            degree,
            endpoints,
            timeline_span: span,
            node_size_scale: 1.0,
            timeline,
            shells,
            ids,
            heat: 0.0,
            settled_steps: 0,
            octree: Octree::default(),
            radii: vec![0.0; n],
            forces: vec![Vec3::ZERO; n],
            pushes: Vec::new(),
        };
        layout.set_mode(mode);
        layout.filter(&GraphFilter::default(), &TimeFilter::default(), None);
        layout
    }

    pub fn positions(&self) -> &[Vec3] {
        &self.positions
    }

    /// IDs matching the current search and visibility filters, in graph order.
    pub fn visible_search_matches(&self) -> impl Iterator<Item = &str> {
        self.graph
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, node)| (self.visible[i] && self.search[i]).then_some(node.id.as_str()))
    }

    pub fn heat(&self) -> f32 {
        self.heat
    }

    pub(crate) fn index(&self, id: &str) -> Option<usize> {
        self.ids.get(id).copied()
    }

    pub(crate) fn radius(&self, i: usize) -> f32 {
        let node = &self.graph.nodes[i];
        node.size_hint
            .filter(|x| x.is_finite() && *x > 0.0)
            .unwrap_or_else(|| {
                0.27 + 0.10 * weight(node.weight) + 0.12 * (self.degree[i] as f32).ln_1p()
            })
            .clamp(0.12, 5.0)
            * self.node_size_scale
    }

    pub(crate) fn set_node_size_scale(&mut self, scale: f32) {
        if self.node_size_scale != scale {
            self.node_size_scale = scale;
            self.update_cluster_bounds();
        }
    }

    pub fn set_mode(&mut self, mode: LayoutMode) {
        self.mode = mode;
        let n = self.graph.nodes.len();
        self.positions = (0..n)
            .map(|i| {
                let dir = fibonacci(i, n);
                match mode {
                    LayoutMode::Force3D => dir * self.shells[i] * 0.67,
                    LayoutMode::Timeline3D => Vec3::new(self.timeline[i], dir.y * 3.0, dir.z * 3.0),
                    LayoutMode::Radial3D => dir * self.shells[i],
                }
            })
            .collect();
        if mode != LayoutMode::Radial3D {
            let count = self.clusters.len();
            let spacing = (n as f32).cbrt() * 2.95;
            for (c, cluster) in self.clusters.iter().enumerate() {
                let center = if count == 1 {
                    Vec3::ZERO
                } else {
                    fibonacci(c, count) * spacing
                };
                let mean_radius = cluster.members.iter().map(|&i| self.radius(i)).sum::<f32>()
                    / cluster.members.len() as f32;
                let spread = (cluster.members.len() as f32).cbrt() * (1.9 + mean_radius * 1.4);
                for (j, &i) in cluster.members.iter().enumerate() {
                    let radial = ((j as f32 + 0.75) / cluster.members.len() as f32).cbrt();
                    let local = fibonacci(j, cluster.members.len()) * (spread * radial);
                    // Stable rotation avoids correlating the sorted IDs with the vertical seed axis.
                    let local = Vec3::new(local.y, local.z, local.x);
                    self.positions[i] = if mode == LayoutMode::Timeline3D {
                        Vec3::new(
                            self.timeline[i],
                            local.y * 0.85 + center.y * 0.18,
                            local.z * 0.85 + center.z * 0.18,
                        )
                    } else {
                        center + local
                    };
                }
            }
        }
        self.update_cluster_bounds();
        self.reheat();
    }

    pub(crate) fn set_clusters(
        &mut self,
        config: &ClusterConfig,
        theme: &GraphTheme,
        reseed: bool,
    ) {
        (self.assignments, self.clusters) =
            assign_with_tags(&self.graph, config, theme, &self.connected_tags);
        if reseed {
            self.set_mode(self.mode);
        } else {
            self.update_cluster_bounds();
        }
    }

    fn update_cluster_bounds(&mut self) {
        self.cluster_bounds
            .resize(self.clusters.len(), ClusterBounds::default());
        for (c, cluster) in self.clusters.iter().enumerate() {
            let visible = || cluster.members.iter().copied().filter(|&i| self.visible[i]);
            let (sum, visible_count) = visible().fold((Vec3::ZERO, 0), |(sum, count), i| {
                (sum + self.positions[i], count + 1)
            });
            let centroid = sum / visible_count.max(1) as f32;
            let mut bounds = ClusterBounds {
                centroid,
                visible_count,
                min_x: f32::INFINITY,
                max_x: f32::NEG_INFINITY,
                ..Default::default()
            };
            for i in visible() {
                let p = self.positions[i];
                let r = self.radius(i);
                bounds.radius = bounds.radius.max(p.distance(centroid) + r);
                bounds.yz_radius = bounds
                    .yz_radius
                    .max((p - centroid).with_x(0.0).length() + r);
                bounds.min_x = bounds.min_x.min(p.x - r);
                bounds.max_x = bounds.max_x.max(p.x + r);
            }
            self.cluster_bounds[c] = bounds;
        }
    }

    pub(crate) fn spotlight(&mut self, id: Option<&str>) {
        let focus = id.and_then(|s| self.index(s)).filter(|&i| self.visible[i]);
        distances(&self.adjacency, focus, 3, &mut self.hop_distances);
    }

    fn build_adjacency(&mut self) {
        for neighbors in &mut self.adjacency {
            neighbors.clear();
        }
        for &edge in &self.visible_edges {
            if let Some((a, b)) = self.endpoints[edge] {
                self.adjacency[a].push(b);
                self.adjacency[b].push(a);
            }
        }
    }

    pub fn reheat(&mut self) {
        self.velocities.fill(Vec3::ZERO);
        self.heat = if self.positions.is_empty() { 0.0 } else { 1.0 };
        self.settled_steps = 0;
    }

    pub(crate) fn active(&self, physics: &PhysicsConfig) -> bool {
        !physics.paused && self.settled_steps < 45 && self.visible.contains(&true)
    }

    /// Search highlights matches by default. Neighborhoods use the current
    /// time/kind/group filters and optional search filter, before isolation and orphan removal.
    pub fn filter(&mut self, filter: &GraphFilter, time: &TimeFilter, selected: Option<&str>) {
        let previous_visible = self.visible.clone();
        let previous_edges = std::mem::take(&mut self.visible_edges);
        self.neighbor.fill(false);
        let selected = selected.and_then(|s| self.index(s));
        let query = filter.search_query.trim();
        if self.search_text != query {
            self.search_text = query.into();
            self.search_rule = RuleQuery::parse(query);
        }
        let layer = |node: &GraphNode| {
            allows(&filter.visible_node_kinds, &node.kind)
                && filter
                    .group_filter
                    .as_ref()
                    .is_none_or(|g| node.group.as_ref() == Some(g))
        };
        let trail = time.window_secs.is_some() && time.playhead_ts.is_some();
        let node_active = |node: &GraphNode| time.interval_active(node.valid_from, node.valid_to);
        let edge_active = |edge: &GraphEdge| time.interval_active(edge.valid_from, edge.valid_to);
        for (i, node) in self.graph.nodes.iter().enumerate() {
            let timestamp = node.effective_timestamp();
            self.visible[i] = layer(node)
                && node_active(node)
                && (node.valid_from.is_some()
                    || node.valid_to.is_some()
                    || in_time(timestamp, time)
                    || (trail && in_time(node.updated_ts, time)));
            self.search[i] =
                self.search_rule
                    .matches(node, &self.connected_tags[i], self.degree[i] == 0);
            self.recent[i] = [timestamp, node.updated_ts]
                .into_iter()
                .flatten()
                .map(|ts| recency(ts, time))
                .fold(0.0, f32::max);
        }
        if trail {
            for (i, edge) in self.graph.edges.iter().enumerate() {
                if let Some((a, b)) = self.endpoints[i]
                    && (matches!(
                        edge.provenance,
                        DataProvenance::SnapshotHistory
                            | DataProvenance::SyncConflict
                            | DataProvenance::RetrievalReceipt
                            | DataProvenance::ChatHistory
                            | DataProvenance::JobRecord
                    ) || matches!(
                        edge.kind,
                        EdgeKind::RevisionOf
                            | EdgeKind::ConflictOn
                            | EdgeKind::Cited
                            | EdgeKind::BatchContains
                    ))
                    && edge_active(edge)
                    && (edge.valid_from.is_some()
                        || edge.valid_to.is_some()
                        || in_time(edge.timestamp, time))
                    && allows(&filter.visible_edge_kinds, &edge.kind)
                    && layer(&self.graph.nodes[a])
                    && layer(&self.graph.nodes[b])
                    && node_active(&self.graph.nodes[a])
                    && node_active(&self.graph.nodes[b])
                {
                    self.visible[a] = true;
                    self.visible[b] = true;
                }
            }
        }
        if filter.filter_search_matches && !query.is_empty() {
            for (visible, &matched) in self.visible.iter_mut().zip(&self.search) {
                *visible &= matched;
            }
        }
        for (i, edge) in self.graph.edges.iter().enumerate() {
            if let Some((a, b)) = self.endpoints[i]
                && self.visible[a]
                && self.visible[b]
                && allows(&filter.visible_edge_kinds, &edge.kind)
                && edge_active(edge)
                && (edge.valid_from.is_some()
                    || edge.valid_to.is_some()
                    || edge.timestamp.is_none()
                    || in_time(edge.timestamp, time))
            {
                self.visible_edges.push(i);
                if selected == Some(a) && a != b {
                    self.neighbor[b] = true;
                }
                if selected == Some(b) && a != b {
                    self.neighbor[a] = true;
                }
            }
        }
        let local = filter
            .local_depth
            .or(filter.isolate_selected_neighborhood.then_some(1))
            .zip(selected.filter(|&i| self.visible[i]));
        if let Some((depth, center)) = local {
            self.build_adjacency();
            distances(
                &self.adjacency,
                Some(center),
                depth,
                &mut self.hop_distances,
            );
            for (i, visible) in self.visible.iter_mut().enumerate() {
                *visible &= self.hop_distances[i].is_some();
            }
            self.visible_edges.retain(|&e| {
                self.endpoints[e].is_some_and(|(a, b)| self.visible[a] && self.visible[b])
            });
        }
        if !filter.show_orphans {
            self.visible.fill(false);
            for &i in &self.visible_edges {
                if let Some((a, b)) = self.endpoints[i] {
                    self.visible[a] = true;
                    self.visible[b] = true;
                }
            }
            if let Some((_, center)) = local {
                self.visible[center] = true;
            }
        }
        self.build_adjacency();
        let focus = selected.filter(|&i| self.visible[i]);
        distances(&self.adjacency, focus, 3, &mut self.hop_distances);
        self.update_cluster_bounds();
        if !self.visible.contains(&true) {
            self.heat = 0.0;
        } else if self.visible != previous_visible || self.visible_edges != previous_edges {
            for (i, (&visible, was_visible)) in
                self.visible.iter().zip(previous_visible).enumerate()
            {
                if visible && !was_visible {
                    self.velocities[i] = Vec3::ZERO;
                }
            }
            self.heat = self.heat.max(0.35);
            self.settled_steps = 0;
        }
    }

    /// Integrate one step; elapsed seconds are capped to keep the solver stable.
    pub fn step(&mut self, config: &PhysicsConfig, dt: f32) {
        if !self.active(config) || !dt.is_finite() || dt <= 0.0 {
            return;
        }
        let dt = dt.min(1.0 / 30.0);
        let p = &self.positions;
        for i in 0..p.len() {
            self.radii[i] = self.radius(i);
        }
        self.octree.rebuild(p, &self.radii, &self.visible);
        let tuning = |v: f32, fallback: f32, max: f32| {
            if v.is_finite() {
                v.clamp(0.0, max)
            } else {
                fallback
            }
        };
        let repel_strength = tuning(config.repulsion, 55.0, 10_000.0);
        let theta = tuning(config.barnes_hut_theta, 0.6, 1.2);
        let gravity = tuning(config.gravity, 0.65, 100.0);
        let spring = tuning(config.attraction, 3.5, 100.0);
        let rest = tuning(config.ideal_edge_length, 5.5, 200.0);
        let drag = (-tuning(config.damping, 4.0, 100.0) * dt).exp();
        let cohesion = tuning(config.cluster_strength, 0.45, 10.0);
        let separation = tuning(config.cluster_separation, 0.60, 10.0);
        self.pushes.resize(self.clusters.len(), Vec3::ZERO);
        self.pushes.fill(Vec3::ZERO);
        if self.mode != LayoutMode::Radial3D && separation > 0.0 {
            // ponytail: pairwise over occupied clusters; use an interval sweep/tree if cluster counts dominate.
            for (i, a) in self
                .cluster_bounds
                .iter()
                .enumerate()
                .filter(|(_, c)| c.visible_count >= 2)
            {
                for (j, b) in self
                    .cluster_bounds
                    .iter()
                    .enumerate()
                    .skip(i + 1)
                    .filter(|(_, c)| c.visible_count >= 2)
                {
                    if self.mode == LayoutMode::Timeline3D
                        && (a.max_x < b.min_x || b.max_x < a.min_x)
                    {
                        continue;
                    }
                    let push = repel(a.centroid - b.centroid, i, j, 0.0) * (separation * 160.0);
                    self.pushes[i] += push * (b.visible_count as f32).sqrt();
                    self.pushes[j] -= push * (a.visible_count as f32).sqrt();
                }
            }
        }
        let forces = &mut self.forces;
        for (i, _) in self.visible.iter().enumerate().filter(|&(_, &v)| v) {
            forces[i] =
                self.octree.force(p, &self.radii, i, theta, repel_strength) - p[i] * gravity;
            if self.mode != LayoutMode::Radial3D
                && let Some(c) = self.assignments[i].cluster_id.map(|c| c as usize)
                && self.cluster_bounds[c].visible_count >= 2
            {
                forces[i] +=
                    (self.cluster_bounds[c].centroid - p[i]) * (cohesion * 4.0) + self.pushes[c];
            }
        }
        for &e in &self.visible_edges {
            if let Some((a, b)) = self.endpoints[e] {
                let mut delta = p[b] - p[a];
                if self.mode == LayoutMode::Timeline3D {
                    delta.x = 0.0;
                }
                let len = delta.length();
                let stiffness = spring / (self.degree[a].min(self.degree[b]).max(1) as f32).sqrt();
                let force = delta.normalize_or_zero()
                    * ((len - rest) * stiffness * weight(self.graph.edges[e].weight));
                forces[a] += force;
                forces[b] -= force;
            }
        }
        let mut energy = 0.0;
        for (i, force) in forces
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| self.visible[*i])
        {
            let pos = &mut self.positions[i];
            let vel = &mut self.velocities[i];
            match self.mode {
                LayoutMode::Force3D => {}
                LayoutMode::Timeline3D => force.x = (self.timeline[i] - pos.x) * 20.0,
                LayoutMode::Radial3D => {
                    let normal = pos.normalize_or(fibonacci(i, self.visible.len()));
                    *force -= normal * force.dot(normal);
                }
            }
            *vel = ((*vel + force.clamp_length_max(300.0) * dt) * drag).clamp_length_max(22.0);
            *pos += *vel * dt;
            if self.mode == LayoutMode::Radial3D {
                let normal = pos.normalize_or(fibonacci(i, self.visible.len()));
                *pos = normal * self.shells[i];
                *vel -= normal * vel.dot(normal);
            }
            energy += vel.length_squared();
        }
        self.heat = (energy / self.octree.indices.len() as f32).sqrt() / 22.0;
        self.update_cluster_bounds();
        self.settled_steps = if self.heat < 0.0025 {
            self.settled_steps + 1
        } else {
            0
        };
    }
}

fn distances(adjacency: &[Vec<usize>], focus: Option<usize>, depth: u8, output: &mut [Option<u8>]) {
    output.fill(None);
    let Some(focus) = focus else { return };
    let mut queue = VecDeque::from([(focus, 0)]);
    output[focus] = Some(0);
    while let Some((node, hop)) = queue.pop_front() {
        if hop == depth {
            continue;
        }
        for &other in &adjacency[node] {
            if output[other].is_none() {
                output[other] = Some(hop + 1);
                queue.push_back((other, hop + 1));
            }
        }
    }
}

fn allows<T: Eq + std::hash::Hash>(set: &HashSet<T>, item: &T) -> bool {
    set.is_empty() || set.contains(item)
}

fn weight(w: f32) -> f32 {
    if w.is_finite() {
        w.clamp(0.0, 8.0)
    } else {
        1.0
    }
}

fn in_time(timestamp: Option<i64>, time: &TimeFilter) -> bool {
    match (timestamp, time.playhead_ts) {
        (_, None) => true,
        (Some(ts), Some(end)) => {
            ts <= end
                && time
                    .window_secs
                    .is_none_or(|w| ts >= end.saturating_sub(w.max(0)))
        }
        (None, Some(_)) => time.window_secs.is_none(),
    }
}

fn recency(timestamp: i64, time: &TimeFilter) -> f32 {
    let Some(age) = time
        .playhead_ts
        .filter(|end| timestamp <= *end)
        .map(|end| end.saturating_sub(timestamp))
    else {
        return 0.0;
    };
    let duration = time.highlight_recent_secs;
    if duration > 0 && age < duration {
        1.0 - age as f32 / duration as f32
    } else {
        0.0
    }
}

fn fibonacci(i: usize, n: usize) -> Vec3 {
    let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
    let r = (1.0 - y * y).sqrt();
    let (sin, cos) = (2.399_963_1 * i as f32).sin_cos();
    Vec3::new(r * cos, y, r * sin)
}

fn repel(mut delta: Vec3, i: usize, j: usize, collision: f32) -> Vec3 {
    if delta.length_squared() < 1e-6 && i != j {
        let hash = i.min(j).wrapping_mul(0x9E3779B9) ^ j.max(i).wrapping_mul(0x85EBCA77);
        delta = fibonacci(hash % 1024, 1024) * if i < j { 0.001 } else { -0.001 };
    }
    let softened = delta.length_squared() + 0.75;
    let distance = delta.length();
    delta / (softened * softened.sqrt())
        + delta.normalize_or_zero() * (collision - distance).max(0.0)
}

#[derive(Clone, Copy)]
struct OctreeCell {
    center: Vec3,
    half: f32,
    mean: Vec3,
    start: usize,
    end: usize,
    max_radius: f32,
    children: [Option<usize>; 8],
}

#[derive(Default)]
struct Octree {
    cells: Vec<OctreeCell>,
    indices: Vec<usize>,
    scratch: Vec<usize>,
}

impl Octree {
    fn octant(p: Vec3, center: Vec3) -> usize {
        usize::from(p.x >= center.x)
            | (usize::from(p.y >= center.y) << 1)
            | (usize::from(p.z >= center.z) << 2)
    }

    fn rebuild(&mut self, points: &[Vec3], radii: &[f32], visible: &[bool]) {
        self.cells.clear();
        self.indices.clear();
        self.indices.extend(
            visible
                .iter()
                .enumerate()
                .filter_map(|(i, &v)| v.then_some(i)),
        );
        let len = self.indices.len();
        if len == 0 {
            return;
        }
        self.scratch.resize(len, 0);
        let (lo, hi) = self.indices.iter().map(|&i| points[i]).fold(
            (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
            |(lo, hi), p| (lo.min(p), hi.max(p)),
        );
        self.split(
            points,
            radii,
            0..len,
            (lo + hi) * 0.5,
            ((hi - lo).max_element() * 0.5).max(0.01),
            0,
        );
    }

    fn split(
        &mut self,
        points: &[Vec3],
        radii: &[f32],
        body: std::ops::Range<usize>,
        center: Vec3,
        half: f32,
        depth: u8,
    ) -> usize {
        let cell = self.cells.len();
        let indices = &self.indices[body.clone()];
        self.cells.push(OctreeCell {
            center,
            half,
            start: body.start,
            end: body.end,
            mean: indices.iter().map(|&i| points[i]).sum::<Vec3>() / body.len() as f32,
            max_radius: indices.iter().map(|&i| radii[i]).fold(0.0, f32::max),
            children: [None; 8],
        });
        // Coincident points otherwise never split.
        if body.len() > 4 && depth < 20 && half > 0.0001 {
            let mut offsets = [0; 9];
            offsets[0] = body.start;
            for &i in indices {
                offsets[Self::octant(points[i], center) + 1] += 1;
            }
            for j in 0..8 {
                offsets[j + 1] += offsets[j];
            }
            let mut next = offsets;
            for &i in indices {
                let oct = Self::octant(points[i], center);
                self.scratch[next[oct]] = i;
                next[oct] += 1;
            }
            self.indices[body.clone()].copy_from_slice(&self.scratch[body]);
            for oct in 0..8 {
                let bin = offsets[oct]..offsets[oct + 1];
                if !bin.is_empty() {
                    let sign = |bit| if oct & bit == 0 { -1.0 } else { 1.0 };
                    self.cells[cell].children[oct] = Some(self.split(
                        points,
                        radii,
                        bin,
                        center + Vec3::new(sign(1), sign(2), sign(4)) * (half * 0.5),
                        half * 0.5,
                        depth + 1,
                    ));
                }
            }
        }
        cell
    }

    fn force(&self, points: &[Vec3], radii: &[f32], i: usize, theta: f32, strength: f32) -> Vec3 {
        self.visit(points, radii, (i, theta, strength), 0, true)
    }

    fn visit(
        &self,
        points: &[Vec3],
        radii: &[f32],
        body: (usize, f32, f32),
        cell: usize,
        contains_body: bool,
    ) -> Vec3 {
        let (i, theta, strength) = body;
        let p = points[i];
        let r = radii[i];
        let c = self.cells[cell];
        let delta = p - c.mean;
        if c.children.iter().all(Option::is_none) {
            self.indices[c.start..c.end]
                .iter()
                .copied()
                .filter(|&j| j != i)
                .map(|j| {
                    let delta = p - points[j];
                    // Keep collisions active even with the long-range repulsion knob at zero.
                    let ordinary = repel(delta, i, j, 0.0);
                    ordinary * strength + (repel(delta, i, j, r + radii[j]) - ordinary) * 180.0
                })
                .sum()
        } else if !contains_body
            && 2.0 * c.half < theta * delta.length()
            && ((p - c.center).abs() - Vec3::splat(c.half))
                .max(Vec3::ZERO)
                .length()
                >= r + c.max_radius
        {
            repel(delta, i, i, 0.0) * ((c.end - c.start) as f32 * strength)
        } else {
            let oct = Self::octant(p, c.center);
            c.children
                .into_iter()
                .enumerate()
                .filter_map(|(j, child)| {
                    child.map(|id| self.visit(points, radii, body, id, contains_body && j == oct))
                })
                .sum()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn governance_intervals_precede_trail_and_adjacency() {
        let mut graph = GraphData::sample_temporal_demo();
        graph.nodes.truncate(3);
        for node in &mut graph.nodes {
            node.created_ts = Some(0);
            node.updated_ts = None;
        }
        graph.nodes[1].valid_from = Some(10);
        graph.nodes[1].valid_to = Some(20);
        graph.edges = vec![
            GraphEdge {
                from: "n1".into(),
                to: "n0".into(),
                valid_from: Some(10),
                valid_to: Some(20),
                timestamp: Some(999),
                kind: EdgeKind::RevisionOf,
                ..graph.edges[0].clone()
            },
            GraphEdge {
                from: "n1".into(),
                to: "n2".into(),
                timestamp: Some(20),
                kind: EdgeKind::RevisionOf,
                ..graph.edges[0].clone()
            },
        ];
        let mut layout = Layout::new(graph, LayoutMode::Timeline3D);
        let filter = GraphFilter::default();
        for (playhead_ts, range, window_secs, nodes, edges) in [
            (None, None, None, [true, true, true], vec![0, 1]),
            (None, Some((0, 9)), None, [true, false, true], vec![]),
            (
                Some(10),
                Some((0, 99)),
                Some(1),
                [true, true, false],
                vec![0],
            ),
            (Some(19), None, Some(1), [true, true, false], vec![0]),
            (Some(20), None, Some(1), [false, false, false], vec![]),
            (Some(-1), None, None, [false, false, false], vec![]),
        ] {
            layout.filter(
                &filter,
                &TimeFilter {
                    playhead_ts,
                    range,
                    window_secs,
                    ..Default::default()
                },
                Some("n1"),
            );
            assert_eq!(layout.visible, nodes);
            assert_eq!(layout.visible_edges, edges);
            assert_eq!(layout.adjacency[1].len(), edges.len());
        }
    }

    #[test]
    fn octree_agrees_with_direct_sum() {
        let points: Vec<_> = (0..400)
            .map(|i| fibonacci(i, 400) * (10.0 + (i % 17) as f32))
            .collect();
        let radii = vec![0.0; points.len()];
        let mut tree = Octree::default();
        tree.rebuild(&points, &radii, &vec![true; points.len()]);
        for (i, &p) in points.iter().enumerate() {
            let exact: Vec3 = points
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(j, &q)| repel(p - q, i, j, 0.0))
                .sum();
            assert!(
                (tree.force(&points, &radii, i, 0.55, 1.0) - exact).length()
                    < 0.08 * exact.length().max(0.02)
            );
        }
    }

    #[test]
    fn layouts_settle_deterministically() {
        let graph = GraphData::sample_temporal_demo();
        let physics = PhysicsConfig::default();
        for mode in [
            LayoutMode::Force3D,
            LayoutMode::Timeline3D,
            LayoutMode::Radial3D,
        ] {
            let simulate = || {
                let mut layout = Layout::new(graph.clone(), mode);
                let seeded = layout.positions.clone();
                for _ in 0..1500 {
                    layout.step(&physics, 1.0 / 60.0);
                }
                assert!(layout.heat < 0.02, "{mode:?} heat {}", layout.heat);
                assert_ne!(layout.positions, seeded);
                for (i, p) in layout.positions.iter().enumerate() {
                    assert!(p.is_finite());
                    if mode == LayoutMode::Timeline3D {
                        assert!((p.x - layout.timeline[i]).abs() < 0.05);
                    }
                    if mode == LayoutMode::Radial3D {
                        assert!((p.length() - layout.shells[i]).abs() < 0.05);
                    }
                }
                assert!(layout.positions[0].distance(layout.positions[1]) > 1.0);
                layout.positions
            };
            assert_eq!(simulate(), simulate());
        }
    }

    #[test]
    fn time_windows_and_activity_do_not_leak_future_edits() {
        let mut graph = GraphData::sample_temporal_demo();
        let t = graph.nodes[2].created_ts.unwrap();
        graph.nodes[0].updated_ts = Some(t + 1);
        graph.nodes[1].updated_ts = Some(t - 50);
        let mut layout = Layout::new(graph, LayoutMode::Force3D);
        let mut time = TimeFilter {
            playhead_ts: Some(t),
            window_secs: None,
            highlight_recent_secs: 100,
            ..Default::default()
        };
        layout.filter(&GraphFilter::default(), &time, None);
        assert_eq!(layout.visible.iter().filter(|&&v| v).count(), 3);
        assert_eq!(layout.recent[..3], [0.0, 0.5, 1.0]);
        time.window_secs = Some(100);
        layout.filter(&GraphFilter::default(), &time, None);
        assert!(!layout.visible[0]);
        assert!(layout.visible[1] && layout.visible[2]);
    }

    #[test]
    fn trail_keeps_activity_endpoints_without_overriding_layer_filters() {
        let mut graph = GraphData::sample_temporal_demo();
        graph.nodes.truncate(7);
        for node in &mut graph.nodes {
            node.created_ts = Some(1);
            node.updated_ts = None;
        }
        graph.edges = vec![GraphEdge {
            from: "n0".into(),
            to: "n6".into(),
            kind: EdgeKind::RevisionOf,
            provenance: DataProvenance::SnapshotHistory,
            timestamp: Some(100),
            directed: true,
            weight: 1.0,
            ..graph.edges[0].clone()
        }];
        let mut layout = Layout::new(graph, LayoutMode::Timeline3D);
        let time = TimeFilter {
            playhead_ts: Some(105),
            window_secs: Some(10),
            ..Default::default()
        };
        layout.filter(&GraphFilter::default(), &time, None);
        assert_eq!(
            layout.visible,
            [true, false, false, false, false, false, true]
        );
        assert_eq!(layout.visible_edges, [0]);
        let filter = GraphFilter {
            visible_node_kinds: [NodeKind::Note].into(),
            ..Default::default()
        };
        layout.filter(&filter, &time, None);
        assert!(!layout.visible.contains(&true));
        assert!(layout.visible_edges.is_empty());
    }

    #[test]
    fn filtering_preserves_momentum_for_still_visible_nodes() {
        let mut layout = Layout::new(GraphData::sample_temporal_demo(), LayoutMode::Force3D);
        let filter = GraphFilter::default();
        let time = TimeFilter::default();
        layout.velocities.fill(Vec3::X);
        layout.heat = 0.1;
        layout.filter(&filter, &time, Some("n0"));
        assert_eq!(layout.heat, 0.1);
        assert_eq!(layout.velocities[0], Vec3::X);

        let cutoff = TimeFilter {
            playhead_ts: layout.graph.nodes[0].created_ts,
            ..time.clone()
        };
        layout.filter(&filter, &cutoff, Some("n0"));
        assert!(!layout.visible[1]);
        assert_eq!(layout.velocities[0], Vec3::X);
        assert!((0.1..1.0).contains(&layout.heat));
        layout.filter(&filter, &time, Some("n0"));
        assert!(layout.visible[1]);
        assert_eq!(layout.velocities[..2], [Vec3::X, Vec3::ZERO]);
    }

    #[test]
    fn filters_apply_to_neighborhood_and_orphans_before_rendering() {
        let mut layout = Layout::new(GraphData::sample_temporal_demo(), LayoutMode::Force3D);
        let mut filter = GraphFilter {
            search_query: " EVENT ".into(),
            visible_edge_kinds: [EdgeKind::Tagged].into(),
            show_orphans: false,
            isolate_selected_neighborhood: true,
            ..Default::default()
        };
        layout.filter(&filter, &TimeFilter::default(), Some("n5"));
        assert_eq!(&layout.visible[..3], &[false, true, true]);
        assert_eq!(&layout.neighbor[..3], &[false, true, true]);
        assert_eq!(layout.visible_edges.len(), 4);
        assert_eq!(layout.search.iter().filter(|&&v| v).count(), 1);
        assert!(layout.search[1]);
        filter.group_filter = Some("Notebook".into());
        layout.filter(&filter, &TimeFilter::default(), Some("n5"));
        assert!(layout.visible[20..].contains(&true));
        assert!(!layout.visible[..20].contains(&true));
        assert!(!layout.visible_edges.is_empty());
    }

    #[test]
    fn search_filter_hides_nonmatches_and_their_edges() {
        let mut layout = Layout::new(GraphData::sample_temporal_demo(), LayoutMode::Force3D);
        let mut filter = GraphFilter {
            search_query: "folder:architecture kind:note".into(),
            ..Default::default()
        };
        let time = TimeFilter::default();
        layout.filter(&filter, &time, None);
        assert_eq!(layout.visible.iter().filter(|&&v| v).count(), 40);
        assert_eq!(layout.search.iter().filter(|&&v| v).count(), 5);

        filter.filter_search_matches = true;
        layout.filter(&filter, &time, None);
        assert_eq!(layout.visible, layout.search);
        assert_eq!(layout.visible_edges.len(), 8);

        filter.search_query = " \t ".into();
        layout.filter(&filter, &time, None);
        assert_eq!(layout.visible.iter().filter(|&&v| v).count(), 40);
        assert!(!layout.search.contains(&true));
    }

    #[test]
    fn cluster_forces_separate_interleaved_groups() {
        let mut graph = GraphData::sample_temporal_demo();
        graph.nodes.truncate(6);
        graph.edges.clear();
        for (i, node) in graph.nodes.iter_mut().enumerate() {
            node.folder = Some(format!("team-{}", i % 2));
        }
        for mode in [LayoutMode::Force3D, LayoutMode::Timeline3D] {
            let mut layout = Layout::with_clusters(
                graph.clone(),
                mode,
                &ClusterConfig {
                    strategy: ClusterStrategy::Folder,
                    ..Default::default()
                },
                &GraphTheme::default(),
            );
            for (i, p) in layout.positions.iter_mut().enumerate() {
                *p = Vec3::new(
                    0.0,
                    (i / 2) as f32 * 2.0 - 2.0,
                    if i % 2 == 0 { 0.5 } else { -0.5 },
                );
            }
            layout.update_cluster_bounds();
            let config = PhysicsConfig {
                repulsion: 0.0,
                gravity: 0.0,
                ..Default::default()
            };
            let before = layout.cluster_bounds[0].centroid.z - layout.cluster_bounds[1].centroid.z;
            for _ in 0..180 {
                layout.step(&config, 1.0 / 60.0);
            }
            let [a, b] = layout.cluster_bounds.as_slice() else {
                panic!("expected two clusters")
            };
            assert!(a.centroid.z - b.centroid.z > before + 2.0);
            assert!(
                layout.positions[0]
                    .with_x(0.0)
                    .distance(layout.positions[2].with_x(0.0))
                    < layout.positions[0]
                        .with_x(0.0)
                        .distance(layout.positions[1].with_x(0.0))
            );
        }
    }
}
