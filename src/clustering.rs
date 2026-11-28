//! Weighted communities and Obsidian-style color rules.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use bevy::color::{Color, ColorToComponents, Mix};

use crate::model::*;

#[derive(Clone, Debug, PartialEq)]
pub struct ClusterAssignment {
    pub cluster_id: Option<u32>,
    pub cluster_color: [f32; 4],
    pub resolved_color: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cluster {
    pub id: u32,
    pub name: String,
    pub color: [f32; 4],
    /// Indices into the original graph.
    pub members: Vec<usize>,
}

pub(crate) fn kind_name(kind: &NodeKind) -> &str {
    match kind {
        NodeKind::Note => "Note",
        NodeKind::Tag => "Tag",
        NodeKind::Snapshot => "Snapshot",
        NodeKind::Receipt => "Receipt",
        NodeKind::ChatSession => "Chat",
        NodeKind::Conflict => "Conflict",
        NodeKind::Job => "Job",
        NodeKind::Custom(name) => name,
    }
}

pub fn matches_rule<T: AsRef<str>>(
    node: &GraphNode,
    connected_tags: &[T],
    is_orphan: bool,
    query: &str,
) -> bool {
    RuleQuery::parse(query).matches(node, connected_tags, is_orphan)
}

#[test]
fn shared_node_matches_each_vault_and_group() {
    let mut node = GraphData::sample_temporal_demo().nodes.remove(0);
    node.metadata = vec![
        ("vaults".into(), "work, personal".into()),
        ("groups".into(), "RÉSEARCH, friends".into()),
    ];
    for query in [
        "vault:work",
        "vault:PERSONAL",
        "group:résearch",
        "vault:studio",
    ] {
        assert!(matches_rule(&node, &[] as &[&str], false, query), "{query}");
    }
    assert!(!matches_rule(&node, &[] as &[&str], false, "vault:person"));
}

fn edge_weight(edge: &GraphEdge) -> f64 {
    let kind = match edge.kind {
        EdgeKind::Wikilink => 2.0,
        EdgeKind::Cited => 1.6,
        EdgeKind::Tagged => 1.4,
        EdgeKind::ConflictOn => 1.3,
        EdgeKind::Semantic => 1.25,
        EdgeKind::RevisionOf => 1.2,
        EdgeKind::SessionContext => 1.1,
        EdgeKind::JobFor => 0.8,
        EdgeKind::BatchContains | EdgeKind::Custom(_) => 1.0,
    };
    kind * f64::from(if edge.weight.is_finite() {
        edge.weight.clamp(0.25, 8.0)
    } else {
        1.0
    })
}

/// Undirected Louvain: optimize locally, contract communities, then repeat.
/// Symmetric adjacency stores self-loops twice so row sums are weighted degrees.
fn communities(mut n: usize, mut arcs: Vec<(usize, usize, f64)>) -> Vec<Vec<usize>> {
    let mut members: Vec<_> = (0..n).map(|i| vec![i]).collect();
    let mut links = vec![0.0; n];
    let mut touched = Vec::new();
    for _ in 0..16 {
        arcs.sort_unstable_by(|(a, b, w), (x, y, z)| (a, b).cmp(&(x, y)).then(w.total_cmp(z)));
        arcs.dedup_by(|a, b| {
            if (a.0, a.1) == (b.0, b.1) {
                b.2 += a.2;
                true
            } else {
                false
            }
        });
        let mut offsets = vec![0; n + 1];
        for &(i, _, _) in &arcs {
            offsets[i + 1] += 1;
        }
        for i in 0..n {
            offsets[i + 1] += offsets[i];
        }
        let degree: Vec<f64> = offsets
            .windows(2)
            .map(|r| arcs[r[0]..r[1]].iter().map(|&(_, _, w)| w).sum())
            .collect();
        let total: f64 = degree.iter().sum();
        if total == 0.0 {
            return members;
        }
        let mut labels: Vec<_> = (0..n).collect();
        let mut volumes = degree.clone();
        let mut sizes = vec![1; n];
        let mut empty = BTreeSet::new();
        for _ in 0..32 {
            let mut moved = false;
            for i in 0..n {
                if degree[i] == 0.0 {
                    continue;
                }
                let old = labels[i];
                volumes[old] -= degree[i];
                sizes[old] -= 1;
                if sizes[old] == 0 {
                    volumes[old] = 0.0;
                    empty.insert(old);
                }
                for &(_, j, w) in &arcs[offsets[i]..offsets[i + 1]] {
                    if i != j {
                        let c = labels[j];
                        if links[c] == 0.0 {
                            touched.push(c);
                        }
                        links[c] += w;
                    }
                }
                let score = |c, w| w - volumes[c] * degree[i] / total;
                let mut best = (old, score(old, links[old]));
                touched.sort_unstable();
                for c in touched.drain(..) {
                    let gain = score(c, std::mem::take(&mut links[c]));
                    if gain > best.1 + total * 1e-14 {
                        best = (c, gain);
                    }
                }
                if best.1 < -total * 1e-14
                    && let Some(&c) = empty.first()
                {
                    best = (c, 0.0);
                }
                labels[i] = best.0;
                volumes[best.0] += degree[i];
                sizes[best.0] += 1;
                empty.remove(&best.0);
                moved |= old != best.0;
            }
            if !moved {
                break;
            }
        }
        let mut partition = BTreeMap::<usize, Vec<usize>>::new();
        for (i, c) in labels.into_iter().enumerate() {
            partition.entry(c).or_default().push(i);
        }
        if partition.len() == n {
            return members;
        }
        let mut partition: Vec<_> = partition.into_values().collect();
        partition.sort_by_key(|group| members[group[0]][0]);
        let mut remap = vec![0; n];
        let mut next_members = vec![vec![]; partition.len()];
        for (c, group) in partition.into_iter().enumerate() {
            for i in group {
                remap[i] = c;
                next_members[c].append(&mut members[i]);
            }
            next_members[c].sort_unstable();
        }
        for (i, j, _) in &mut arcs {
            (*i, *j) = (remap[*i], remap[*j]);
        }
        n = next_members.len();
        members = next_members;
    }
    members
}

fn title(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(chars.take(31))
        .collect()
}

#[cfg(test)]
#[test]
fn louvain_partitions_sparse_bridge_cliques_in_stable_id_order() {
    for count in [2, 3] {
        let mut graph = GraphData::sample_temporal_demo();
        graph.nodes.truncate(count * 5);
        for i in 0..200 {
            let mut orphan = graph.nodes[0].clone();
            orphan.id = format!("orphan{i}");
            graph.nodes.push(orphan);
        }
        graph.edges.clear();
        let mut link = |a, b, weight| {
            graph.edges.push(GraphEdge {
                from: format!("n{a}"),
                to: format!("n{b}"),
                kind: EdgeKind::Wikilink,
                provenance: DataProvenance::LiveTopology,
                timestamp: None,
                weight,
                directed: true,
                id: None,
                valid_from: None,
                valid_to: None,
                completeness: None,
                drift: false,
            })
        };
        for c in 0..count {
            for a in 0..5 {
                for b in (a + 1)..5 {
                    link(c * 5 + a, c * 5 + b, 1.5);
                }
            }
            if c > 0 {
                link(c * 5 - 1, c * 5, 0.25);
            }
        }
        let config = ClusterConfig::default();
        let theme = GraphTheme::default();
        let (nodes, clusters) = assign_clusters(&graph, &config, &theme);
        assert_eq!(clusters.len(), count);
        assert!(
            nodes[count * 5..]
                .iter()
                .all(|node| node.cluster_id.is_none())
        );
        let mut layout = crate::layout::Layout::new(graph.clone(), LayoutMode::Force3D);
        for _ in 0..60 {
            layout.step(&PhysicsConfig::default(), 1.0 / 60.0);
        }
        assert!(layout.positions().iter().all(|p| p.is_finite()));
        for (c, nodes) in nodes[..count * 5].as_chunks::<5>().0.iter().enumerate() {
            let id = match (count, c) {
                (3, 1) => 2,
                (3, 2) => 1,
                _ => c as u32,
            };
            assert!(nodes.iter().all(|node| node.cluster_id == Some(id)));
        }
        graph.nodes.reverse();
        graph.edges.reverse();
        let (reversed, _) = assign_clusters(&graph, &config, &theme);
        assert!(nodes.iter().eq(reversed.iter().rev()));
    }
}

#[cfg(test)]
#[test]
fn semantic_strategies_and_demo_communities() {
    let graph = GraphData::sample_temporal_demo();
    for (strategy, count, first_name) in [
        (ClusterStrategy::Community, 4, Some("Architecture")),
        (ClusterStrategy::Folder, 4, Some("Architecture")),
        (ClusterStrategy::Group, 2, Some("Studio")),
        (ClusterStrategy::Kind, 7, Some("Note")),
        (
            ClusterStrategy::TimeEra,
            5,
            Some("Oct 04, 2024 – Oct 25, 2024"),
        ),
        (ClusterStrategy::Off, 0, None),
    ] {
        let config = ClusterConfig {
            strategy,
            ..Default::default()
        };
        let (nodes, clusters) = assign_clusters(&graph, &config, &GraphTheme::default());
        assert_eq!(clusters.len(), count, "{strategy:?}: {clusters:?}");
        assert_eq!(
            nodes[0]
                .cluster_id
                .map(|c| clusters[c as usize].name.as_str()),
            first_name
        );
        assert_eq!(
            clusters.iter().map(|c| c.members.len()).sum::<usize>(),
            if count == 0 { 0 } else { graph.nodes.len() }
        );
    }
}

#[cfg(test)]
#[test]
fn color_rules_match_connected_tags_and_compound_queries() {
    let mut graph = GraphData::sample_temporal_demo();
    let note = &mut graph.nodes[1];
    note.tags.clear();
    note.subtitle = Some("publish / subscribe".into());
    note.metadata.push(("status".into(), "Reviewed".into()));
    note.metadata
        .push(("path".into(), "/Daily Notes/Today.md".into()));
    let terms = "#rust tag:rust path:\"Daily Notes\" -tag:draft -path:archive kind:note|job group:studio orphan:false publish reviewed";
    assert!(matches_rule(note, &["#RUST"], false, terms));
    assert!(!matches_rule(note, &["#RUST"], true, terms));
    assert!(!matches_rule(note, &["#rustic"], false, terms));
    assert!(matches_rule(note, &["#RUST/platform"], false, terms));
    assert!(!matches_rule(note, &["#rust", "#draft"], false, terms));
    assert!(!matches_rule(note, &["rust"], false, "path:Notes"));
    assert!(!matches_rule(
        note,
        &["rust"],
        false,
        "folder:\"Daily Notes\""
    ));
    assert!(matches_rule(
        note,
        &["rust"],
        true,
        "folder:architecture vault:studio orphan:true"
    ));
    assert!(!matches_rule(note, &["rust"], true, "orphan:maybe"));
    assert!(!matches_rule(note, &["rust"], false, "kind:chat"));
    assert!(matches_rule(&graph.nodes[8], &[""], false, "kind:chat"));
    let mut tag = graph.nodes[5].clone();
    tag.label = "#Team/Platform".into();
    tag.tags.clear();
    assert!(RuleQuery::parse("tag:team").matches(&tag, &[] as &[&str], false));
    assert!(!RuleQuery::parse("tag:\"team").matches(&tag, &[] as &[&str], false));
    let rule = ColorGroupRule {
        id: "reviewed".into(),
        label: "Reviewed".into(),
        query: terms.into(),
        color: [0.4, 0.5, 0.8, 1.0],
        enabled: true,
    };
    let config = ClusterConfig {
        color_groups: vec![rule.clone()],
        ..Default::default()
    };
    let (nodes, _) = assign_clusters(&graph, &config, &GraphTheme::default());
    assert_eq!(nodes[1].resolved_color, rule.color);
    assert_ne!(nodes[0].resolved_color, rule.color);
    let mut layout = crate::layout::Layout::new(graph, LayoutMode::Force3D);
    layout.filter(
        &GraphFilter {
            search_query: terms.into(),
            ..Default::default()
        },
        &TimeFilter::default(),
        None,
    );
    assert!(layout.search[1]);
}
fn community_name(
    graph: &GraphData,
    members: &[usize],
    degree: &[usize],
    connected_tags: &[Vec<String>],
) -> String {
    let mut names = BTreeMap::<(bool, String), usize>::new();
    for &i in members {
        let n = &graph.nodes[i];
        let folder = folder_path(n);
        if let Some(folder) = folder {
            *names.entry((true, folder)).or_default() += 1;
        }
        let tags: BTreeSet<_> = n
            .tags
            .iter()
            .chain(&connected_tags[i])
            .chain((n.kind == NodeKind::Tag).then_some(&n.label))
            .map(|s| s.trim_start_matches('#'))
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase)
            .collect();
        for tag in tags {
            *names.entry((false, format!("#{tag}"))).or_default() += 1;
        }
    }
    names
        .into_iter()
        .max_by(|(a, ac), (b, bc)| ac.cmp(bc).then(a.0.cmp(&b.0)).then(b.1.cmp(&a.1)))
        .map(|((folder, s), _)| {
            if folder {
                title(&s)
            } else {
                s.chars().take(32).collect()
            }
        })
        .unwrap_or_else(|| {
            let i = members
                .iter()
                .copied()
                .max_by_key(|&i| {
                    (
                        graph.nodes[i].kind == NodeKind::Note,
                        degree[i],
                        std::cmp::Reverse(&graph.nodes[i].id),
                    )
                })
                .unwrap();
            graph.nodes[i].label.chars().take(32).collect()
        })
}

fn folder_path(node: &GraphNode) -> Option<String> {
    node.folder
        .as_deref()
        .map(normalize_path)
        .filter(|p| !p.is_empty())
}

/// Assign cluster IDs in size order, breaking ties by smallest stable node ID.
/// The first enabled matching color rule wins, then the node override, then the color mode.
pub fn assign_clusters(
    graph: &GraphData,
    config: &ClusterConfig,
    theme: &GraphTheme,
) -> (Vec<ClusterAssignment>, Vec<Cluster>) {
    assign_with_tags(graph, config, theme, &connected_tags(graph))
}

pub(crate) fn connected_tags(graph: &GraphData) -> Vec<Vec<String>> {
    let index: HashMap<_, _> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (&n.id, i))
        .collect();
    let mut tags = vec![vec![]; graph.nodes.len()];
    for edge in graph.edges.iter().filter(|e| e.kind == EdgeKind::Tagged) {
        if let (Some(&a), Some(&b)) = (index.get(&edge.from), index.get(&edge.to)) {
            for (u, v) in [(a, b), (b, a)] {
                if graph.nodes[v].kind == NodeKind::Tag {
                    tags[u].push(graph.nodes[v].label.clone());
                }
            }
        }
    }
    for tags in &mut tags {
        tags.sort_unstable();
        tags.dedup();
    }
    tags
}

pub(crate) fn assign_with_tags(
    graph: &GraphData,
    config: &ClusterConfig,
    theme: &GraphTheme,
    connected_tags: &[Vec<String>],
) -> (Vec<ClusterAssignment>, Vec<Cluster>) {
    let n = graph.nodes.len();
    let mut order: Vec<_> = (0..n).collect();
    order.sort_unstable_by_key(|&i| &graph.nodes[i].id);
    let index: HashMap<_, _> = order
        .iter()
        .enumerate()
        .map(|(rank, &i)| (&graph.nodes[i].id, rank))
        .collect();
    let mut degree = vec![0; n];
    let mut weighted = vec![];
    for edge in &graph.edges {
        let (Some(&a), Some(&b)) = (index.get(&edge.from), index.get(&edge.to)) else {
            continue;
        };
        if config.strategy == ClusterStrategy::Community {
            weighted.extend([(a, b, edge_weight(edge)), (b, a, edge_weight(edge))]);
        }
        degree[order[a]] += 1;
        degree[order[b]] += 1;
    }
    let (lo, hi) = graph.time_bounds().unwrap_or_default();
    let ratio = |t: i64| {
        (i128::from(t) - i128::from(lo)) as f64 / (i128::from(hi) - i128::from(lo)).max(1) as f64
    };
    let mut groups: Vec<(String, Vec<usize>)> = match config.strategy {
        ClusterStrategy::Off => vec![],
        ClusterStrategy::Community => communities(n, weighted)
            .into_iter()
            .filter(|group| group.len() >= 2)
            .map(|group| {
                let members: Vec<_> = group.into_iter().map(|rank| order[rank]).collect();
                (
                    community_name(graph, &members, &degree, connected_tags),
                    members,
                )
            })
            .collect(),
        ClusterStrategy::TimeEra => time_eras(graph, &order),
        strategy => {
            let mut groups = BTreeMap::<(Option<String>, String), Vec<usize>>::new();
            for &i in &order {
                let node = &graph.nodes[i];
                let (key, name) = match strategy {
                    ClusterStrategy::Folder => {
                        let path = folder_path(node);
                        let name = title(path.as_deref().unwrap_or("No folder"));
                        (path, name)
                    }
                    ClusterStrategy::Group => (
                        node.group.clone(),
                        node.group.as_deref().unwrap_or("No group").into(),
                    ),
                    ClusterStrategy::Kind => (
                        if let NodeKind::Custom(name) = &node.kind {
                            Some(name.clone())
                        } else {
                            None
                        },
                        kind_name(&node.kind).into(),
                    ),
                    ClusterStrategy::TimeEra
                    | ClusterStrategy::Community
                    | ClusterStrategy::Off => unreachable!(),
                };
                groups.entry((key, name)).or_default().push(i);
            }
            groups
                .into_iter()
                .map(|((_, name), members)| (name, members))
                .collect()
        }
    };
    groups.sort_unstable_by(|(_, a), (_, b)| {
        b.len()
            .cmp(&a.len())
            .then(graph.nodes[a[0]].id.cmp(&graph.nodes[b[0]].id))
    });
    let palette = |i: usize| theme.cluster_palette[i % theme.cluster_palette.len()];
    let mut labels = vec![None; n];
    let mut names = BTreeSet::new();
    let clusters: Vec<_> = groups
        .into_iter()
        .enumerate()
        .map(|(i, (base, members))| {
            let mut name = base.clone();
            let mut serial = 2;
            while !names.insert(name.to_lowercase()) {
                name = format!("{base} ({serial})");
                serial += 1;
            }
            let id = i as u32;
            for &j in &members {
                labels[j] = Some(id);
            }
            Cluster {
                id,
                name,
                color: palette(i),
                members,
            }
        })
        .collect();
    let mut vaults: Vec<_> = graph
        .nodes
        .iter()
        .filter_map(|n| n.group.as_deref())
        .collect();
    vaults.sort_unstable();
    vaults.dedup();
    let rules: Vec<_> = config
        .color_groups
        .iter()
        .filter(|rule| rule.enabled)
        .map(|rule| (RuleQuery::parse(&rule.query), rule.color))
        .collect();
    let linear = |[r, g, b, a]: [f32; 4]| Color::srgba(r, g, b, a).to_linear();
    let recency: [_; 40] = std::array::from_fn(|i| {
        Color::from(linear(palette(3)).mix(&linear(palette(1)), i as f32 / 39.0))
            .to_srgba()
            .to_f32_array()
    });
    let assignments = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            let kind = theme
                .node_colors
                .get(&node.kind)
                .copied()
                .unwrap_or([0.59, 0.68, 0.76, 1.0]);
            let cluster_id = labels[i];
            let cluster_color = cluster_id.map_or(kind, |c| palette(c as usize));
            let resolved_color = rules
                .iter()
                .find(|(rule, _)| rule.matches(node, &connected_tags[i], degree[i] == 0))
                .map(|(_, color)| *color)
                .or(node.color_override)
                .unwrap_or_else(|| match config.color_mode {
                    ColorMode::ByCluster => cluster_color,
                    ColorMode::ByKind => kind,
                    ColorMode::ByGroup => node
                        .group
                        .as_deref()
                        .and_then(|g| vaults.binary_search(&g).ok())
                        .map_or(kind, palette),
                    ColorMode::ByRecency => node.updated_ts.or(node.created_ts).map_or(kind, |t| {
                        recency[(ratio(t).clamp(0.0, 1.0) * 39.0).round() as usize]
                    }),
                });
            ClusterAssignment {
                cluster_id,
                cluster_color,
                resolved_color,
            }
        })
        .collect();
    (assignments, clusters)
}

fn time_eras(graph: &GraphData, order: &[usize]) -> Vec<(String, Vec<usize>)> {
    let mut stamped = Vec::new();
    let mut undated = Vec::new();
    for &i in order {
        if let Some(t) = graph.nodes[i].timeline_timestamp() {
            stamped.push((t, i));
        } else {
            undated.push(i);
        }
    }
    stamped.sort_by_key(|&(t, _)| t);
    let date = |t| {
        chrono::DateTime::from_timestamp(t, 0).map_or_else(
            || t.to_string(),
            |date| date.format("%b %d, %Y").to_string(),
        )
    };
    let mut groups = Vec::new();
    let mut start = 0;
    for i in 1..=5 {
        let mut end = (stamped.len() * i).div_ceil(5);
        while end > 0 && end < stamped.len() && stamped[end - 1].0 == stamped[end].0 {
            end += 1;
        }
        if end > start {
            let (lo, hi) = (stamped[start].0, stamped[end - 1].0);
            let name = if lo == hi {
                date(lo)
            } else {
                format!("{} – {}", date(lo), date(hi))
            };
            let mut members: Vec<_> = stamped[start..end].iter().map(|&(_, j)| j).collect();
            members.sort_unstable_by_key(|&j| &graph.nodes[j].id);
            groups.push((name, members));
            start = end;
        }
    }
    if !undated.is_empty() {
        groups.push(("Undated".into(), undated));
    }
    groups
}
