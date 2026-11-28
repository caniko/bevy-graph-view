#![cfg(not(target_arch = "wasm32"))]

use std::{
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

use bevy_graph_view::*;

fn wait_frame(
    renderer: &OffscreenGraphRenderer,
    check: impl Fn(&RenderedFrame) -> bool,
) -> RenderedFrame {
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        while let Some(event) = renderer.try_recv_event() {
            if let GraphEvent::Error(message) = event {
                panic!("{message}");
            }
        }
        if let Some(frame) = renderer.try_recv_frame()
            && check(&frame)
        {
            return frame;
        }
        assert!(Instant::now() < end, "timed out waiting for GPU frame");
        thread::sleep(Duration::from_millis(20));
    }
}

fn dump(path: PathBuf, frame: &RenderedFrame) {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).unwrap();
    }
    image::save_buffer(
        path,
        &frame.rgba,
        frame.width,
        frame.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

fn rgb_difference(a: &RenderedFrame, b: &RenderedFrame) -> usize {
    a.rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.rgba.as_chunks::<4>().0)
        .filter(|(a, b)| (0..3).any(|i| a[i].abs_diff(b[i]) > 3))
        .count()
}

#[test]
fn renders_and_resizes_on_real_gpu() {
    let graph = GraphData::sample_temporal_demo();
    let (start, end) = graph.time_bounds().unwrap();
    let renderer = OffscreenGraphRenderer::spawn(OffscreenConfig {
        width: 1280,
        height: 720,
        graph: graph.clone(),
        ..Default::default()
    })
    .unwrap();
    renderer
        .send(GraphCommand::SetPhysics(PhysicsConfig {
            paused: true,
            ..Default::default()
        }))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match renderer.try_recv_event() {
            Some(GraphEvent::Ready) => break,
            Some(GraphEvent::Error(message)) => panic!("{message}"),
            _ => {}
        }
        assert!(Instant::now() < deadline, "renderer not ready");
        thread::sleep(Duration::from_millis(10));
    }
    let frame = wait_frame(&renderer, |f| {
        f.stats.frame_index >= 10
            && !f.labels.is_empty()
            && f.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[..3].iter().any(|&v| v > 140))
                .take(200)
                .count()
                == 200
    });
    assert_eq!(
        (frame.width, frame.height, frame.rgba.len()),
        (1280, 720, 1280 * 720 * 4)
    );
    assert!(
        frame
            .labels
            .iter()
            .all(|l| { (0.0..1280.0).contains(&l.screen_x) && (0.0..720.0).contains(&l.screen_y) })
    );
    assert_eq!(frame.clusters.len(), 4);
    assert!(frame.clusters.iter().all(|c| c.visible_count == 10
        && c.member_count == 10
        && c.radius > 0.0
        && c.screen_x.is_some()
        && c.screen_y.is_some()));
    if let Some(path) = std::env::var_os("BEVY_GRAPH_DUMP_PNG") {
        dump(PathBuf::from(path), &frame);
    }
    let smoke_dir = std::env::var_os("BEVY_GRAPH_SMOKE_DIR").map(PathBuf::from);
    renderer
        .send(GraphCommand::SelectNode(Some("n0".into())))
        .unwrap();
    let spotlight = wait_frame(&renderer, |f| {
        f.labels
            .iter()
            .any(|l| l.node_id == "n0" && l.selected && l.hop_distance == Some(0))
            && f.labels
                .iter()
                .any(|l| l.hop_distance.is_none() && l.color[3] <= 0.31)
    });
    assert!(spotlight.labels.iter().any(|l| l.hop_distance == Some(1)));
    if let Some(dir) = &smoke_dir {
        dump(dir.join("smoke_obsidian.png"), &spotlight);
    }

    renderer
        .send(GraphCommand::SetDisplayConfig(DisplayConfig {
            bloom: false,
            ..Default::default()
        }))
        .unwrap();
    let no_bloom = wait_frame(&renderer, |f| {
        f.stats.frame_index > spotlight.stats.frame_index && rgb_difference(f, &spotlight) > 50
    });
    renderer
        .send(GraphCommand::SetDisplayConfig(DisplayConfig {
            curved_edges: false,
            bloom: false,
            ..Default::default()
        }))
        .unwrap();
    let straight = wait_frame(&renderer, |f| {
        f.stats.frame_index > no_bloom.stats.frame_index && rgb_difference(f, &no_bloom) > 50
    });
    assert_eq!(straight.stats.visible_edges, spotlight.stats.visible_edges);
    renderer
        .send(GraphCommand::SetDisplayConfig(DisplayConfig::default()))
        .unwrap();
    renderer.send(GraphCommand::SelectNode(None)).unwrap();
    renderer
        .send(GraphCommand::SetFilter(GraphFilter {
            visible_edge_kinds: [EdgeKind::Custom("no edges".into())].into(),
            ..Default::default()
        }))
        .unwrap();
    let no_edges = wait_frame(&renderer, |f| f.stats.visible_edges == 0);
    assert_eq!(no_edges.stats.visible_nodes, frame.stats.visible_nodes);
    assert!(
        no_edges
            .labels
            .iter()
            .any(|l| l.node_id == frame.labels[0].node_id
                && l.screen_x == frame.labels[0].screen_x
                && l.screen_y == frame.labels[0].screen_y)
    );
    assert_ne!(
        no_edges.rgba, frame.rgba,
        "the edge mesh did not contribute pixels"
    );
    let mut search = GraphFilter {
        search_query: "folder:architecture kind:note".into(),
        ..Default::default()
    };
    renderer
        .send(GraphCommand::SetFilter(search.clone()))
        .unwrap();
    let highlighted = wait_frame(&renderer, |f| f.stats.search_match_count == 5);
    assert_eq!(highlighted.stats.visible_nodes, frame.stats.visible_nodes);
    search.filter_search_matches = true;
    renderer.send(GraphCommand::SetFilter(search)).unwrap();
    let filtered = wait_frame(&renderer, |f| f.stats.visible_nodes == 5);
    assert_eq!(filtered.stats.search_match_count, 5);
    assert_eq!(filtered.stats.visible_edges, 8);
    renderer
        .send(GraphCommand::SetFilter(GraphFilter::default()))
        .unwrap();
    let point = &no_edges.labels[0];
    renderer
        .send(GraphCommand::PointerClick {
            x: point.screen_x,
            y: point.screen_y,
            double_click: true,
        })
        .unwrap();
    let picked = wait_frame(&renderer, |f| f.labels.iter().any(|l| l.selected));
    assert!(picked.stats.frame_index > frame.stats.frame_index);
    renderer
        .send(GraphCommand::PointerMove { x: -1.0, y: -1.0 })
        .unwrap();
    renderer.send(GraphCommand::SelectNode(None)).unwrap();
    renderer.send(GraphCommand::CameraFocusCluster(0)).unwrap();
    let focused = wait_frame(&renderer, |f| {
        f.clusters
            .iter()
            .any(|c| c.id == 0 && c.focused && c.screen_x.is_some_and(|x| (x - 640.0).abs() < 35.0))
    });
    assert_eq!(focused.clusters.iter().filter(|c| c.focused).count(), 1);
    renderer
        .send(GraphCommand::SetLayoutMode(LayoutMode::Timeline3D))
        .unwrap();
    renderer.send(GraphCommand::CameraReset).unwrap();
    // Reload in this mode so the smoke view starts fully framed, not in flight.
    renderer.send(GraphCommand::SetGraph(graph)).unwrap();
    let timeline = wait_frame(&renderer, |f| {
        f.stats.frame_index > focused.stats.frame_index
            && f.clusters
                .iter()
                .all(|c| !c.focused && c.visible_count == 10 && c.screen_x.is_some())
            && f.clusters[0].centroid[0] < -10.0
            && f.clusters[0].screen_x.unwrap() < 450.0
            && f.clusters[3].screen_x.unwrap() > 820.0
    });
    if let Some(dir) = &smoke_dir {
        dump(dir.join("smoke_timeline.png"), &timeline);
    }
    for cmd in [
        GraphCommand::CameraOrbit {
            delta_yaw: 0.4,
            delta_pitch: 0.2,
        },
        GraphCommand::SetTimeFilter(TimeFilter {
            playhead_ts: Some(start + (end - start) / 2),
            ..Default::default()
        }),
        GraphCommand::Resize {
            width: 6000,
            height: 375,
            scale_factor: 2.0,
        },
    ] {
        renderer.send(cmd).unwrap();
    }
    let resized = wait_frame(&renderer, |f| {
        f.generation > frame.generation && f.stats.visible_nodes < f.stats.total_nodes
    });
    assert_eq!(
        (resized.width, resized.height, resized.rgba.len()),
        (3840, 240, 3840 * 240 * 4)
    );
    assert!(resized.stats.visible_nodes < resized.stats.total_nodes);
    assert!(resized.labels.iter().all(|label| {
        (0.0..1920.0).contains(&label.screen_x) && (0.0..120.0).contains(&label.screen_y)
    }));
    let shutdown = Instant::now();
    drop(renderer);
    assert!(shutdown.elapsed() < Duration::from_secs(2));
}
