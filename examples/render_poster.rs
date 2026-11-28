#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{
        env, fs, thread,
        time::{Duration, Instant},
    };

    use bevy_graph_view::*;

    const USAGE: &str = "usage: render_poster <graph.json> --out <poster.png> \
        [--at-time <seconds>] [--select <node_id>] [--drift] \
        [--mode orbital|timeline] [--theme light|dark]";
    let mut args = env::args().skip(1);
    let input = args.next().ok_or(USAGE)?;
    if input == "--help" {
        println!("{USAGE}");
        return Ok(());
    }
    let (mut out, mut selection, mut at_time) = (None, None, None);
    let mut display = DisplayConfig::default();
    let mut theme = GraphTheme::default();
    let mut mode = LayoutMode::Radial3D;
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--out" => out = Some(args.next().ok_or(USAGE)?),
            "--at-time" => at_time = Some(args.next().ok_or(USAGE)?.parse()?),
            "--select" => selection = Some(args.next().ok_or(USAGE)?),
            "--drift" => display.highlight_drift = true,
            "--theme" => {
                theme = match args.next().as_deref() {
                    Some("light") => GraphTheme::light(),
                    Some("dark") => GraphTheme::default(),
                    _ => return Err(USAGE.into()),
                }
            }
            "--mode" => {
                mode = match args.next().as_deref() {
                    Some("orbital") => LayoutMode::Radial3D,
                    Some("timeline") => LayoutMode::Timeline3D,
                    _ => return Err(USAGE.into()),
                }
            }
            _ => return Err(format!("unknown argument {flag}\n{USAGE}").into()),
        }
    }
    let out = out.ok_or(USAGE)?;
    let graph: GraphData = serde_json::from_slice(&fs::read(input)?)?;
    if let Some(id) = &selection
        && !graph.nodes.iter().any(|node| &node.id == id)
    {
        return Err(format!("unknown node: {id}").into());
    }
    let renderer = OffscreenGraphRenderer::spawn(OffscreenConfig {
        width: 1600,
        height: 900,
        scale_factor: 1.0,
        graph,
    })?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if Instant::now() >= deadline {
            return Err("renderer initialization timed out".into());
        }
        match renderer.try_recv_event() {
            Some(GraphEvent::Ready) => break,
            Some(GraphEvent::Error(error)) => return Err(error.into()),
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    let frame_before = renderer
        .try_recv_frame()
        .map_or(0, |frame| frame.stats.frame_index);
    for command in [
        GraphCommand::SetTheme(theme),
        GraphCommand::SetLayoutMode(mode),
        GraphCommand::SetDisplayConfig(display),
        GraphCommand::SetTimeFilter(TimeFilter {
            playhead_ts: at_time,
            ..Default::default()
        }),
        GraphCommand::SelectNode(selection),
        GraphCommand::CameraReset,
    ] {
        renderer.send(command)?;
    }
    let rendered = Instant::now();
    let mut latest = None;
    while rendered.elapsed() < Duration::from_secs(15) {
        if let Some(GraphEvent::Error(error)) = renderer.try_recv_event() {
            return Err(error.into());
        }
        if let Some(frame) = renderer.try_recv_frame()
            && frame.stats.frame_index > frame_before
        {
            latest = Some(frame);
        }
        if rendered.elapsed() >= Duration::from_millis(600)
            && latest
                .as_ref()
                .is_some_and(|frame| frame.stats.layout_heat == 0.0)
        {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let frame = latest.ok_or("timed out waiting for a complete frame")?;
    image::save_buffer_with_format(
        out,
        &frame.rgba,
        frame.width,
        frame.height,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )?;
    Ok(())
}

#[cfg(target_arch = "wasm32")]
fn main() {}
