//! Graph schema, view settings and host messages. Timestamps are UTC epoch seconds.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub enum NodeKind {
    Note,
    Tag,
    Snapshot,
    Receipt,
    ChatSession,
    Conflict,
    Job,
    Custom(String),
}

impl NodeKind {
    pub(crate) fn shape(&self) -> usize {
        match self {
            Self::Note | Self::Custom(_) => 0,
            Self::Tag => 1,
            Self::Snapshot => 2,
            Self::Receipt => 3,
            Self::ChatSession => 4,
            Self::Conflict => 5,
            Self::Job => 6,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub enum EdgeKind {
    Wikilink,
    Tagged,
    RevisionOf,
    BatchContains,
    Cited,
    ConflictOn,
    JobFor,
    SessionContext,
    Semantic,
    Custom(String),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Hash)]
pub enum DataProvenance {
    LiveTopology,
    IndexedMetadata,
    SnapshotHistory,
    SyncConflict,
    RetrievalReceipt,
    ChatHistory,
    JobRecord,
    Custom(String),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GraphNode {
    /// Stable, unique identity independent of the label.
    pub id: String,
    pub label: String,
    pub subtitle: Option<String>,
    pub kind: NodeKind,
    pub provenance: DataProvenance,
    pub group: Option<String>,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub created_ts: Option<i64>,
    pub updated_ts: Option<i64>,
    #[serde(default = "unit_weight")]
    pub weight: f32,
    pub size_hint: Option<f32>,
    /// Color in sRGBA, normalized to 0–1.
    pub color_override: Option<[f32; 4]>,
    #[serde(default)]
    pub metadata: Vec<(String, String)>,
}

impl GraphNode {
    pub fn effective_timestamp(&self) -> Option<i64> {
        self.created_ts.or(self.updated_ts)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    pub provenance: DataProvenance,
    pub timestamp: Option<i64>,
    #[serde(default = "unit_weight")]
    pub weight: f32,
    #[serde(default)]
    pub directed: bool,
}

fn unit_weight() -> f32 {
    1.0
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct GraphData {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

impl GraphData {
    /// Earliest and latest node creation, activity or edge timestamps.
    pub fn time_bounds(&self) -> Option<(i64, i64)> {
        let mut times = self
            .nodes
            .iter()
            .flat_map(|n| [n.created_ts, n.updated_ts])
            .chain(self.edges.iter().map(|e| e.timestamp))
            .flatten();
        let first = times.next()?;
        Some(times.fold((first, first), |(lo, hi), t| (lo.min(t), hi.max(t))))
    }

    /// Incident degree, ignoring edges with dangling endpoints.
    pub fn degrees(&self) -> HashMap<String, usize> {
        let mut degrees: HashMap<_, _> = self.nodes.iter().map(|n| (n.id.clone(), 0)).collect();
        for edge in &self.edges {
            if degrees.contains_key(&edge.from) && degrees.contains_key(&edge.to) {
                *degrees.get_mut(&edge.from).unwrap() += 1;
                *degrees.get_mut(&edge.to).unwrap() += 1;
            }
        }
        degrees
    }

    /// A deterministic graph with several kinds, groups, hubs, and a timeline.
    pub fn sample_temporal_demo() -> Self {
        use DataProvenance as P;
        use NodeKind as N;
        let kinds = [
            (N::Note, P::LiveTopology),
            (N::Tag, P::IndexedMetadata),
            (N::Snapshot, P::SnapshotHistory),
            (N::Receipt, P::RetrievalReceipt),
            (N::ChatSession, P::ChatHistory),
            (N::Conflict, P::SyncConflict),
            (N::Job, P::JobRecord),
        ];
        let themes = [
            (
                "architecture",
                "rust",
                [
                    "System map",
                    "Event bus",
                    "Storage layers",
                    "View contracts",
                    "ADR index",
                    "#rust",
                    "Pre-migration snapshot",
                    "Design citation",
                    "Architecture review",
                    "Schema migration",
                ],
            ),
            (
                "research",
                "retrieval",
                [
                    "Research map",
                    "Embedding benchmark",
                    "Evaluation notes",
                    "Citation index",
                    "Related work",
                    "#retrieval",
                    "Baseline snapshot",
                    "Retrieval receipt",
                    "Literature review chat",
                    "Rebuild vectors",
                ],
            ),
            (
                "journal",
                "reflection",
                [
                    "Weekly review",
                    "Field notes",
                    "Idea garden",
                    "Reading log",
                    "Retrospective",
                    "#reflection",
                    "Journal checkpoint",
                    "Reading receipt",
                    "Morning planning chat",
                    "Archive weekly notes",
                ],
            ),
            (
                "operations",
                "sync",
                [
                    "Operations map",
                    "Backup policy",
                    "Recovery playbook",
                    "Sync topology",
                    "Release checklist",
                    "#sync",
                    "Vault checkpoint",
                    "Incident evidence",
                    "Concurrent vault edit",
                    "Nightly backup",
                ],
            ),
        ];
        let nodes: Vec<_> = themes
            .into_iter()
            .enumerate()
            .flat_map(|(cluster, (folder, tag, labels))| {
                let kinds = &kinds;
                labels.into_iter().enumerate().map(move |(i, label)| {
                    let (kind, provenance) = kinds[match i {
                        0..=4 => 0,
                        8 if cluster == 3 => 5,
                        9 => 6,
                        _ => i - 4,
                    }]
                    .clone();
                    let created = 1_728_000_000 + (cluster * 24 + i * 3) as i64 * 86_400;
                    GraphNode {
                        id: format!("n{}", cluster * 10 + i),
                        label: label.into(),
                        subtitle: None,
                        kind,
                        provenance,
                        group: Some(if cluster < 2 { "Studio" } else { "Notebook" }.into()),
                        folder: Some(folder.into()),
                        tags: vec![tag.into()],
                        created_ts: Some(created),
                        updated_ts: Some(created + 3_600),
                        weight: if i == 0 { 1.7 } else { 0.6 },
                        size_hint: None,
                        color_override: None,
                        metadata: vec![],
                    }
                })
            })
            .collect();
        use EdgeKind as E;
        let mut edges = Vec::new();
        let mut link = |i: usize, j: usize, kind: EdgeKind, weight| {
            edges.push(GraphEdge {
                from: format!("n{i}"),
                to: format!("n{j}"),
                directed: !matches!(kind, E::Tagged | E::Semantic),
                kind,
                provenance: nodes[i].provenance.clone(),
                timestamp: nodes[i].created_ts,
                weight,
            })
        };
        for base in [0, 10, 20, 30] {
            for i in 1..5 {
                link(base + i, base, E::Wikilink, 1.3);
                link(base + i, base + i % 4 + 1, E::Wikilink, 1.0);
                link(base + i, base + 5, E::Tagged, 1.0);
            }
            link(base + 6, base, E::RevisionOf, 1.1);
            link(base + 6, base + 4, E::BatchContains, 0.9);
            link(base + 7, base + 2, E::Cited, 1.0);
            link(base + 7, base, E::Cited, 1.0);
            link(
                base + 8,
                base + 3,
                if base == 30 {
                    E::ConflictOn
                } else {
                    E::SessionContext
                },
                1.0,
            );
            link(base + 8, base, E::SessionContext, 1.0);
            link(base + 9, base + 6, E::JobFor, 1.0);
            link(base + 9, base + 4, E::JobFor, 0.9);
        }
        for (i, j) in [(11, 3), (23, 13), (34, 1), (32, 24)] {
            link(i, j, E::Wikilink, 0.45);
        }
        link(12, 24, E::Semantic, 0.65);
        link(4, 31, E::Semantic, 0.65);
        Self { nodes, edges }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LayoutMode {
    #[default]
    Force3D,
    Timeline3D,
    Radial3D,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct PhysicsConfig {
    pub repulsion: f32,
    pub attraction: f32,
    pub damping: f32,
    pub gravity: f32,
    pub ideal_edge_length: f32,
    pub barnes_hut_theta: f32,
    pub paused: bool,
    pub cluster_strength: f32,
    pub cluster_separation: f32,
}

impl Default for PhysicsConfig {
    fn default() -> Self {
        Self {
            repulsion: 55.0,
            attraction: 3.5,
            damping: 4.0,
            gravity: 0.65,
            ideal_edge_length: 5.5,
            barnes_hut_theta: 0.6,
            paused: false,
            cluster_strength: 0.45,
            cluster_separation: 0.60,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct GraphFilter {
    pub visible_node_kinds: HashSet<NodeKind>,
    pub visible_edge_kinds: HashSet<EdgeKind>,
    pub show_orphans: bool,
    pub group_filter: Option<String>,
    pub search_query: String,
    /// Hide nonmatches for a nonblank search query instead of only highlighting matches.
    #[serde(default)]
    pub filter_search_matches: bool,
    pub isolate_selected_neighborhood: bool,
    #[serde(default)]
    pub local_depth: Option<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct RuleQuery(Option<Vec<(bool, RuleTerm)>>);

#[derive(Clone, Debug)]
enum RuleTerm {
    Text(String),
    Tag(String),
    Path(String, bool),
    Kind(Vec<String>),
    Group(String),
    Orphan(bool),
}

pub(crate) fn normalize_path(value: &str) -> String {
    value.replace('\\', "/").trim_matches('/').to_lowercase()
}

impl RuleQuery {
    /// Compile an AND query. Empty or malformed queries match nothing.
    pub fn parse(query: &str) -> Self {
        let mut terms = Vec::new();
        let mut word = String::new();
        let mut quoted = false;
        for c in query.chars().chain([' ']) {
            if c == '"' {
                quoted = !quoted;
            } else if !quoted && c.is_whitespace() {
                if !word.is_empty() {
                    let (negated, text) = word
                        .strip_prefix('-')
                        .map_or((false, word.as_str()), |s| (true, s));
                    let term = match text.split_once(':') {
                        Some(("path" | "folder", ""))
                        | Some(("tag" | "kind" | "group" | "vault", "")) => return Self::default(),
                        Some(("tag", value)) => {
                            RuleTerm::Tag(normalize_path(value.trim_start_matches('#')))
                        }
                        Some((key @ ("path" | "folder"), value)) => {
                            RuleTerm::Path(normalize_path(value), key == "folder")
                        }
                        Some(("kind", value)) => {
                            RuleTerm::Kind(value.split('|').map(str::to_owned).collect())
                        }
                        Some(("vault" | "group", value)) => RuleTerm::Group(value.into()),
                        Some(("orphan", "true")) => RuleTerm::Orphan(true),
                        Some(("orphan", "false")) => RuleTerm::Orphan(false),
                        Some(("orphan", _)) => return Self::default(),
                        _ if text.starts_with('#') => {
                            RuleTerm::Tag(normalize_path(text.trim_start_matches('#')))
                        }
                        _ if text.is_empty() => return Self::default(),
                        _ => RuleTerm::Text(text.into()),
                    };
                    if matches!(&term, RuleTerm::Tag(s) | RuleTerm::Path(s, _) if s.is_empty()) {
                        return Self::default();
                    }
                    terms.push((negated, term));
                    word.clear();
                }
            } else {
                word.extend(c.to_lowercase());
            }
        }
        Self((!quoted && !terms.is_empty()).then_some(terms))
    }

    pub fn matches(
        &self,
        node: &GraphNode,
        connected_tags: &[impl AsRef<str>],
        is_orphan: bool,
    ) -> bool {
        let prefix = |path: &str, value: &str| {
            !value.is_empty()
                && path
                    .strip_prefix(value)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let tags = || {
            node.tags
                .iter()
                .map(String::as_str)
                .chain(connected_tags.iter().map(AsRef::as_ref))
                .chain((node.kind == NodeKind::Tag).then_some(node.label.as_str()))
        };
        self.0.as_ref().is_some_and(|terms| {
            terms.iter().all(|(negated, term)| {
                let matched = match term {
                    RuleTerm::Tag(value) => tags()
                        .any(|tag| prefix(&normalize_path(tag.trim_start_matches('#')), value)),
                    RuleTerm::Path(value, folder_only) => {
                        let path = (!folder_only)
                            .then(|| {
                                node.metadata
                                    .iter()
                                    .find(|(key, _)| key.eq_ignore_ascii_case("path"))
                                    .map(|(_, path)| path.as_str())
                            })
                            .flatten()
                            .or(node.folder.as_deref());
                        path.is_some_and(|path| {
                            let path = normalize_path(path);
                            prefix(&path, value)
                                || path
                                    .match_indices('/')
                                    .any(|(i, _)| prefix(&path[i + 1..], value))
                        })
                    }
                    RuleTerm::Kind(values) => {
                        let kind = crate::clustering::kind_name(&node.kind).to_lowercase();
                        values.iter().any(|v| {
                            *v == kind || (node.kind == NodeKind::ChatSession && v == "chatsession")
                        })
                    }
                    RuleTerm::Group(value) => {
                        node.group
                            .as_ref()
                            .is_some_and(|g| g.to_lowercase().contains(value))
                            || node.metadata.iter().any(|(key, memberships)| {
                                (key.eq_ignore_ascii_case("vaults")
                                    || key.eq_ignore_ascii_case("groups"))
                                    && memberships
                                        .split(',')
                                        .any(|name| name.trim().to_lowercase() == *value)
                            })
                    }
                    RuleTerm::Orphan(expected) => *expected == is_orphan,
                    RuleTerm::Text(value) => [node.label.as_str(), node.id.as_str()]
                        .into_iter()
                        .chain(node.subtitle.as_deref())
                        .chain(node.folder.as_deref())
                        .chain(tags())
                        .chain(
                            node.metadata
                                .iter()
                                .flat_map(|(k, v)| [k.as_str(), v.as_str()]),
                        )
                        .any(|s| s.to_lowercase().contains(value)),
                };
                matched != *negated
            })
        })
    }
}

impl Default for GraphFilter {
    fn default() -> Self {
        Self {
            visible_node_kinds: HashSet::new(),
            visible_edge_kinds: HashSet::new(),
            show_orphans: true,
            group_filter: None,
            search_query: String::new(),
            filter_search_matches: false,
            isolate_selected_neighborhood: false,
            local_depth: None,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClusterStrategy {
    #[default]
    Community,
    Folder,
    Group,
    Kind,
    TimeEra,
    Off,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorMode {
    #[default]
    ByCluster,
    ByKind,
    ByGroup,
    ByRecency,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ColorGroupRule {
    pub id: String,
    pub label: String,
    pub query: String,
    pub color: [f32; 4],
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct ClusterConfig {
    pub strategy: ClusterStrategy,
    pub color_mode: ColorMode,
    pub show_hulls: bool,
    pub show_labels: bool,
    pub focused_cluster: Option<u32>,
    pub color_groups: Vec<ColorGroupRule>,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        Self {
            strategy: ClusterStrategy::Community,
            color_mode: ColorMode::ByCluster,
            show_hulls: true,
            show_labels: true,
            focused_cluster: None,
            color_groups: vec![],
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct DisplayConfig {
    pub curved_edges: bool,
    pub show_arrows: bool,
    pub bloom: bool,
    pub show_grid: bool,
    pub node_size_scale: f32,
    pub link_opacity: f32,
    /// Apparent node radius in logical pixels at the midpoint of ordinary label fade.
    pub text_fade_threshold: f32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            curved_edges: true,
            show_arrows: true,
            bloom: true,
            show_grid: false,
            node_size_scale: 1.0,
            link_opacity: 1.0,
            text_fade_threshold: 6.5,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct TimeFilter {
    pub playhead_ts: Option<i64>,
    pub window_secs: Option<i64>,
    pub highlight_recent_secs: i64,
}

impl Default for TimeFilter {
    fn default() -> Self {
        Self {
            playhead_ts: None,
            window_secs: None,
            highlight_recent_secs: 86_400,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CameraPreset {
    #[default]
    Perspective,
    Top,
    TimelineSide,
    Front,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GraphTheme {
    pub background: [f32; 4],
    pub node_colors: HashMap<NodeKind, [f32; 4]>,
    pub edge_colors: HashMap<EdgeKind, [f32; 4]>,
    pub hovered: [f32; 4],
    pub selected: [f32; 4],
    pub recent: [f32; 4],
    pub search: [f32; 4],
    pub cluster_palette: [[f32; 4]; 10],
}

impl Default for GraphTheme {
    fn default() -> Self {
        let c = |r, g, b| [r, g, b, 1.0];
        Self {
            background: c(8.0 / 255.0, 10.0 / 255.0, 13.0 / 255.0),
            cluster_palette: [
                [0x7e, 0xb8, 0x92],
                [0xd4, 0xa9, 0x6a],
                [0x67, 0xb7, 0xd1],
                [0xa9, 0x8e, 0xda],
                [0xd8, 0x7a, 0x80],
                [0x5c, 0xb8, 0xa8],
                [0x7e, 0x96, 0xdb],
                [0xd9, 0x93, 0x5b],
                [0xc7, 0x84, 0xb8],
                [0x9c, 0xb8, 0x74],
            ]
            .map(|[r, g, b]| c(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)),
            node_colors: [
                (NodeKind::Note, c(0.45, 0.74, 0.94)),
                (NodeKind::Tag, c(0.43, 0.84, 0.69)),
                (NodeKind::Snapshot, c(0.69, 0.61, 0.96)),
                (NodeKind::Receipt, c(0.94, 0.69, 0.38)),
                (NodeKind::ChatSession, c(0.86, 0.55, 0.85)),
                (NodeKind::Conflict, c(0.99, 0.43, 0.46)),
                (NodeKind::Job, c(0.62, 0.77, 0.48)),
            ]
            .into(),
            edge_colors: [
                (EdgeKind::Wikilink, c(0.44, 0.67, 0.91)),
                (EdgeKind::Tagged, c(0.35, 0.71, 0.57)),
                (EdgeKind::RevisionOf, c(0.56, 0.49, 0.77)),
                (EdgeKind::BatchContains, c(0.74, 0.68, 0.43)),
                (EdgeKind::Cited, c(0.81, 0.60, 0.38)),
                (EdgeKind::ConflictOn, c(0.83, 0.37, 0.43)),
                (EdgeKind::JobFor, c(0.56, 0.66, 0.41)),
                (EdgeKind::SessionContext, c(0.73, 0.44, 0.68)),
                (EdgeKind::Semantic, c(0.48, 0.74, 0.90)),
            ]
            .into(),
            hovered: c(0.78, 0.91, 1.0),
            selected: c(1.0, 0.85, 0.47),
            recent: c(0.39, 0.94, 0.81),
            search: c(0.84, 0.65, 1.0),
        }
    }
}

#[derive(Clone, Debug)]
pub enum GraphCommand {
    SetGraph(GraphData),
    Resize {
        width: u32,
        height: u32,
        scale_factor: f32,
    },
    SetTheme(GraphTheme),
    SetLayoutMode(LayoutMode),
    SetPhysics(PhysicsConfig),
    SetClusterConfig(ClusterConfig),
    SetDisplayConfig(DisplayConfig),
    Reheat,
    SetFilter(GraphFilter),
    SetTimeFilter(TimeFilter),
    CameraOrbit {
        delta_yaw: f32,
        delta_pitch: f32,
    },
    CameraPan {
        delta_x: f32,
        delta_y: f32,
    },
    CameraZoom {
        delta: f32,
    },
    CameraReset,
    CameraPreset(CameraPreset),
    CameraFocusNode(String),
    CameraFocusCluster(u32),
    /// Pointer coordinates in logical pixels, relative to the top-left of the viewport.
    PointerMove {
        x: f32,
        y: f32,
    },
    /// Click coordinates in logical pixels, relative to the top-left of the viewport.
    PointerClick {
        x: f32,
        y: f32,
        double_click: bool,
    },
    SelectNode(Option<String>),
    Shutdown,
}

#[derive(Clone, Debug)]
pub struct ProjectedLabel {
    pub node_id: String,
    pub label: String,
    pub kind: NodeKind,
    /// Viewport-relative logical pixels.
    pub screen_x: f32,
    /// Viewport-relative logical pixels.
    pub screen_y: f32,
    /// Positive camera-space distance along camera forward.
    pub depth: f32,
    /// Apparent node radius in logical pixels.
    pub radius_px: f32,
    pub hovered: bool,
    pub selected: bool,
    pub neighbor: bool,
    pub search_match: bool,
    pub recently_active: bool,
    pub cluster_id: Option<u32>,
    pub color: [f32; 4],
    pub hop_distance: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClusterSummary {
    pub id: u32,
    pub name: String,
    pub color: [f32; 4],
    pub member_count: usize,
    pub visible_count: usize,
    pub centroid: [f32; 3],
    pub radius: f32,
    pub screen_x: Option<f32>,
    pub screen_y: Option<f32>,
    pub focused: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RenderStats {
    pub total_nodes: usize,
    pub visible_nodes: usize,
    pub total_edges: usize,
    pub visible_edges: usize,
    /// Number of visible nodes matching the current search query.
    pub search_match_count: usize,
    pub layout_heat: f32,
    pub frame_index: u64,
    pub fps_estimate: f32,
}

#[derive(Clone, Debug)]
pub struct RenderedFrame {
    pub width: u32,
    pub height: u32,
    pub generation: u64,
    /// Tightly packed, top-to-bottom sRGBA8 rows.
    pub rgba: Vec<u8>,
    pub labels: Vec<ProjectedLabel>,
    pub clusters: Vec<ClusterSummary>,
    pub stats: RenderStats,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphEvent {
    Ready,
    Hovered(Option<String>),
    Selected(Option<String>),
    FocusedCluster(Option<u32>),
    Activated(String),
    Error(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn older_graph_json_and_partial_configs_keep_defaults() {
        let mut node = serde_json::to_value(&GraphData::sample_temporal_demo().nodes[0]).unwrap();
        node.as_object_mut().unwrap().remove("folder");
        node.as_object_mut().unwrap().remove("tags");
        let node: GraphNode = serde_json::from_value(node).unwrap();
        assert!(node.folder.is_none() && node.tags.is_empty());
        let mut filter = serde_json::to_value(GraphFilter::default()).unwrap();
        filter
            .as_object_mut()
            .unwrap()
            .remove("filter_search_matches");
        assert_eq!(
            serde_json::from_value::<GraphFilter>(filter).unwrap(),
            GraphFilter::default()
        );
        assert_eq!(
            serde_json::from_str::<ClusterConfig>("{}").unwrap(),
            ClusterConfig::default()
        );
        assert_eq!(
            serde_json::from_str::<DisplayConfig>("{}").unwrap(),
            DisplayConfig::default()
        );
        assert_eq!(
            serde_json::from_str::<PhysicsConfig>("{}").unwrap(),
            PhysicsConfig::default()
        );
    }
}
