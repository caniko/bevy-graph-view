use bevy::{
    input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit},
    prelude::*,
};
use bevy_graph_view::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let graph = match args.as_slice() {
        [] => GraphData::sample_temporal_demo(),
        [demo] if demo == "--demo" => GraphData::sample_temporal_demo(),
        [input, path] if input == "--input" => serde_json::from_reader(std::fs::File::open(path)?)?,
        _ => return Err("usage: bevy-graph-view [--demo | --input <path.json>]".into()),
    };
    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(WindowPlugin {
        primary_window: Some(Window {
            title: "Temporal graph view".into(),
            ..default()
        }),
        ..default()
    }))
    .add_plugins(GraphViewPlugin)
    .add_systems(Update, input.before(GraphViewAdvance));
    app.world_mut()
        .resource_mut::<GraphView>()
        .push(GraphCommand::SetGraph(graph));
    app.run();
    Ok(())
}

fn input(
    keys: Res<ButtonInput<KeyCode>>,
    buttons: Res<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    window: Single<Ref<Window>, With<bevy::window::PrimaryWindow>>,
    mut view: ResMut<GraphView>,
    mut last_click: Local<Option<(std::time::Instant, Vec2)>>,
) {
    while let Some(event) = view.pop_event() {
        if let GraphEvent::Error(message) = event {
            eprintln!("bevy-graph-view: {message}");
        }
    }
    for (key, mode) in [
        (KeyCode::Digit1, LayoutMode::Force3D),
        (KeyCode::Digit2, LayoutMode::Timeline3D),
        (KeyCode::Digit3, LayoutMode::Radial3D),
    ] {
        if keys.just_pressed(key) {
            view.push(GraphCommand::SetLayoutMode(mode));
        }
    }
    if keys.just_pressed(KeyCode::KeyR) {
        view.push(GraphCommand::CameraReset);
    }
    for (key, preset) in [
        (KeyCode::F1, CameraPreset::Perspective),
        (KeyCode::F2, CameraPreset::Top),
        (KeyCode::F3, CameraPreset::TimelineSide),
        (KeyCode::F4, CameraPreset::Front),
    ] {
        if keys.just_pressed(key) {
            view.push(GraphCommand::CameraPreset(preset));
        }
    }
    let [cycle_clusters, cycle_colors, hulls] =
        [KeyCode::KeyK, KeyCode::KeyM, KeyCode::KeyH].map(|key| keys.just_pressed(key));
    if cycle_clusters || cycle_colors || hulls {
        let mut config = view.cluster_config().clone();
        if cycle_clusters {
            use ClusterStrategy::*;
            config.strategy = match config.strategy {
                Community => Folder,
                Folder => Group,
                Group => Kind,
                Kind => TimeEra,
                TimeEra => Off,
                Off => Community,
            };
            config.focused_cluster = None;
        }
        if cycle_colors {
            use ColorMode::*;
            config.color_mode = match config.color_mode {
                ByCluster => ByKind,
                ByKind => ByGroup,
                ByGroup => ByRecency,
                ByRecency => ByCluster,
            };
        }
        config.show_hulls ^= hulls;
        view.push(GraphCommand::SetClusterConfig(config));
    }
    let [bloom, curves, grid, arrows] =
        [KeyCode::KeyB, KeyCode::KeyC, KeyCode::KeyG, KeyCode::KeyA]
            .map(|key| keys.just_pressed(key));
    if bloom || curves || grid || arrows {
        let mut display = view.display().clone();
        display.bloom ^= bloom;
        display.curved_edges ^= curves;
        display.show_grid ^= grid;
        display.show_arrows ^= arrows;
        view.push(GraphCommand::SetDisplayConfig(display));
    }
    if keys.just_pressed(KeyCode::Space) {
        let mut physics = view.physics().clone();
        physics.paused = !physics.paused;
        view.push(GraphCommand::SetPhysics(physics));
    }
    let Vec2 { x, y } = motion.delta;
    if motion.delta != Vec2::ZERO {
        if buttons.pressed(MouseButton::Right) {
            view.push(GraphCommand::CameraOrbit {
                delta_yaw: -x * 0.008,
                delta_pitch: y * 0.008,
            });
        }
        if buttons.pressed(MouseButton::Middle) {
            view.push(GraphCommand::CameraPan {
                delta_x: x,
                delta_y: y,
            });
        }
    }
    if scroll.delta.y != 0.0 {
        view.push(GraphCommand::CameraZoom {
            delta: match scroll.unit {
                MouseScrollUnit::Line => scroll.delta.y,
                MouseScrollUnit::Pixel => scroll.delta.y / 40.0,
            },
        });
    }
    if window.is_changed() {
        view.push(GraphCommand::Resize {
            width: window.physical_width(),
            height: window.physical_height(),
            scale_factor: window.scale_factor(),
        });
    }
    if window.is_changed() || buttons.just_pressed(MouseButton::Left) {
        let point = window.cursor_position().unwrap_or(Vec2::splat(-1.0));
        view.push(GraphCommand::PointerMove {
            x: point.x,
            y: point.y,
        });
        if window.cursor_position().is_some() && buttons.just_pressed(MouseButton::Left) {
            let now = std::time::Instant::now();
            let double_click = last_click.is_some_and(|(time, previous)| {
                now.duration_since(time).as_millis() < 350 && previous.distance(point) < 8.0
            });
            *last_click = (!double_click).then_some((now, point));
            view.push(GraphCommand::PointerClick {
                x: point.x,
                y: point.y,
                double_click,
            });
        }
    }
}
