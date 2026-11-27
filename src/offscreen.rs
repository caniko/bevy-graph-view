//! Windowless Bevy renderer with a bounded command inbox and a latest-frame mailbox.

use std::{
    any::Any,
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use bevy::{
    app::PluginsState,
    camera::{CameraPlugin, ImageRenderTarget, RenderTarget},
    core_pipeline::CorePipelinePlugin,
    light::LightPlugin,
    mesh::MeshPlugin,
    pbr::PbrPlugin,
    prelude::*,
    render::{
        RenderApp, RenderPlugin,
        error_handler::{RenderErrorHandler, RenderErrorPolicy},
        gpu_readback::{Readback, ReadbackComplete},
        render_asset::RenderAssets,
        render_resource::{PollType, TextureFormat, TextureUsages},
        renderer::RenderDevice,
        texture::GpuImage,
    },
    scene::ScenePlugin,
    window::{ExitCondition, WindowPlugin},
};
use crossbeam_channel::{Receiver, Sender, bounded};
use thiserror::Error;

use crate::{
    model::*,
    scene::{GraphCamera, GraphRenderTarget, GraphView, GraphViewPlugin},
};

#[derive(Clone, Debug)]
pub struct OffscreenConfig {
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
    pub graph: GraphData,
}

impl Default for OffscreenConfig {
    fn default() -> Self {
        Self {
            width: 640,
            height: 480,
            scale_factor: 1.0,
            graph: GraphData::default(),
        }
    }
}

#[derive(Debug, Error)]
pub enum GraphRendererError {
    #[error("could not start graph renderer thread: {0}")]
    Thread(#[from] std::io::Error),
    #[error("renderer command queue is full; try again on the next UI tick")]
    Busy,
    #[error("graph renderer is no longer running")]
    Disconnected,
}

pub struct OffscreenGraphRenderer {
    commands: Arc<Mutex<VecDeque<GraphCommand>>>,
    frames: Receiver<RenderedFrame>,
    events: Arc<Mutex<VecDeque<GraphEvent>>>,
    stop: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    done: Receiver<()>,
    worker: Option<JoinHandle<()>>,
}

impl OffscreenGraphRenderer {
    /// Starts the worker without blocking on GPU initialization. Wait for
    /// [`GraphEvent::Ready`] or [`GraphEvent::Error`] before presenting its output.
    pub fn spawn(config: OffscreenConfig) -> Result<Self, GraphRendererError> {
        let commands = Arc::new(Mutex::new(VecDeque::new()));
        let inbox = commands.clone();
        let (frame_tx, frames) = bounded(1);
        let events = Arc::new(Mutex::new(VecDeque::new()));
        let (done_tx, done) = bounded(1);
        let stop = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let cancel = stop.clone();
        let output = Output {
            frames: frame_tx,
            stale: frames.clone(),
            events: events.clone(),
            generation: generation.clone(),
        };
        let worker = thread::Builder::new()
            .name("bevy-graph-view".into())
            .spawn(move || {
                let result =
                    catch_unwind(AssertUnwindSafe(|| run(config, inbox, &output, &cancel)));
                if let Err(error) = result.map_err(panic_message).and_then(|r| r) {
                    output.event(GraphEvent::Error(error));
                }
                let _ = done_tx.send(());
            })?;
        Ok(Self {
            commands,
            frames,
            events,
            stop,
            generation,
            done,
            worker: Some(worker),
        })
    }

    /// Enqueues without waiting for a render. A full inbox coalesces continuous
    /// input when possible, otherwise returns [`GraphRendererError::Busy`].
    pub fn send(&self, cmd: GraphCommand) -> Result<(), GraphRendererError> {
        let worker = self
            .worker
            .as_ref()
            .filter(|w| !w.is_finished())
            .ok_or(GraphRendererError::Disconnected)?;
        let mut queue = self.commands.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() < 256 {
            queue.push_back(cmd);
        } else if !coalesce(&mut queue, cmd) {
            return Err(GraphRendererError::Busy);
        }
        drop(queue);
        worker.thread().unpark();
        Ok(())
    }

    /// Returns only the latest available frame, discarding previous target generations.
    pub fn try_recv_frame(&self) -> Option<RenderedFrame> {
        self.frames
            .try_recv()
            .ok()
            .filter(|f| f.generation == self.generation.load(Ordering::Acquire))
    }

    pub fn try_recv_event(&self) -> Option<GraphEvent> {
        self.events
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
    }
}

impl Drop for OffscreenGraphRenderer {
    fn drop(&mut self) {
        let _ = self.send(GraphCommand::Shutdown);
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            // A driver blocked in native code cannot be interrupted safely.
            if self.done.recv_timeout(Duration::from_secs(2)).is_ok() {
                let _ = worker.join();
            }
        }
    }
}

struct Output {
    frames: Sender<RenderedFrame>,
    stale: Receiver<RenderedFrame>,
    events: Arc<Mutex<VecDeque<GraphEvent>>>,
    generation: Arc<AtomicU64>,
}

impl Output {
    fn event(&self, event: GraphEvent) {
        let mut queue = self.events.lock().unwrap_or_else(|e| e.into_inner());
        if queue.len() >= 128 {
            if let Some(index) = queue
                .iter()
                .position(|e| matches!(e, GraphEvent::Hovered(_)))
            {
                queue.remove(index);
            } else if matches!(event, GraphEvent::Hovered(_)) {
                return;
            } else if let Some(index) = queue
                .iter()
                .position(|e| !matches!(e, GraphEvent::Ready | GraphEvent::Error(_)))
            {
                queue.remove(index);
            } else {
                queue.pop_front();
            }
        }
        queue.push_back(event);
    }

    fn frame(&self, frame: RenderedFrame) {
        // Drop the unread frame (and its RGBA allocation) before publishing its replacement.
        let _ = self.stale.try_recv();
        let _ = self.frames.try_send(frame);
    }
}

fn coalesce(queue: &mut VecDeque<GraphCommand>, command: GraphCommand) -> bool {
    use GraphCommand::*;
    // Discrete commands (especially Click/SetGraph) are ordering barriers.
    for queued in queue.iter_mut().rev() {
        match (&command, queued) {
            (PointerMove { .. }, other @ PointerMove { .. })
            | (Resize { .. }, other @ Resize { .. }) => {
                *other = command;
                return true;
            }
            (
                CameraOrbit {
                    delta_yaw,
                    delta_pitch,
                },
                CameraOrbit {
                    delta_yaw: yaw,
                    delta_pitch: pitch,
                },
            ) => {
                if !delta_yaw.is_finite() || !delta_pitch.is_finite() {
                    return true;
                }
                if !yaw.is_finite() || !pitch.is_finite() {
                    (*yaw, *pitch) = (*delta_yaw, *delta_pitch);
                } else if *pitch == 0.0
                    || *delta_pitch == 0.0
                    || pitch.signum() == delta_pitch.signum()
                {
                    *yaw = (*yaw % std::f32::consts::TAU + *delta_yaw % std::f32::consts::TAU)
                        % std::f32::consts::TAU;
                    *pitch = (*pitch + *delta_pitch).clamp(-3.04, 3.04);
                } else {
                    // Opposite deltas do not commute across the pitch limit.
                    return false;
                }
                return true;
            }
            (_, PointerMove { .. } | Resize { .. } | CameraOrbit { .. }) => {}
            _ => break,
        }
    }
    false
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("unknown panic");
    format!("Bevy renderer failed: {message}")
}

fn app() -> App {
    let mut app = App::new();
    app.add_plugins((
        MinimalPlugins,
        bevy::transform::TransformPlugin,
        bevy::diagnostic::DiagnosticsPlugin,
        WindowPlugin {
            primary_window: None,
            exit_condition: ExitCondition::DontExit,
            ..default()
        },
        AssetPlugin::default(),
        RenderPlugin {
            synchronous_pipeline_compilation: true,
            ..default()
        },
        ImagePlugin::default(),
        MeshPlugin,
        CameraPlugin,
        LightPlugin,
        CorePipelinePlugin,
        bevy::post_process::PostProcessPlugin,
        PbrPlugin::default(),
        ScenePlugin,
        GraphViewPlugin,
    ));
    app.init_resource::<RenderFailure>()
        .insert_resource(RenderErrorHandler(|error, world, _| {
            world.resource_mut::<RenderFailure>().0 =
                Some(format!("wgpu {:?}: {}", error.ty, error.description));
            RenderErrorPolicy::StopRendering
        }));
    app
}

#[derive(Resource, Default)]
struct RenderFailure(Option<String>);

fn create_target(world: &mut World, (width, height): (u32, u32)) -> Handle<Image> {
    let mut image = Image::new_target_texture(width, height, TextureFormat::Rgba8UnormSrgb, None);
    image.texture_descriptor.usage |= TextureUsages::COPY_SRC;
    world.resource_mut::<Assets<Image>>().add(image)
}

fn image_target(handle: &Handle<Image>, scale_factor: f32) -> RenderTarget {
    RenderTarget::Image(ImageRenderTarget {
        handle: handle.clone(),
        scale_factor,
    })
}

/// Per-request metadata ties projections to the same render submission as the pixels.
#[derive(Component, Default)]
struct Capture(Option<RenderedFrame>);

fn run(
    config: OffscreenConfig,
    inbox: Arc<Mutex<VecDeque<GraphCommand>>>,
    output: &Output,
    stop: &AtomicBool,
) -> Result<(), String> {
    let mut app = app();
    let start = Instant::now();
    while app.plugins_state() == PluginsState::Adding {
        if stop.load(Ordering::Acquire) {
            return Ok(());
        }
        if start.elapsed() >= Duration::from_secs(15) {
            return Err("Bevy GPU initialization timed out".into());
        }
        thread::park_timeout(Duration::from_millis(10));
    }
    app.finish();
    app.cleanup();
    let device = app
        .world()
        .get_resource::<RenderDevice>()
        .ok_or("Bevy did not initialize a render device")?;
    let device = device.clone();
    let limit = device.limits().max_texture_dimension_2d.clamp(64, 3840);
    let dimensions = |width: u32, height: u32| {
        let largest = u64::from(width.max(height).max(limit));
        let scaled = |axis| ((u64::from(axis) * u64::from(limit) / largest) as u32).max(1);
        (scaled(width), scaled(height))
    };
    let mut size = dimensions(config.width, config.height);
    let mut target = create_target(app.world_mut(), size);
    let mut view = app.world_mut().resource_mut::<GraphView>();
    view.set_viewport(size.0, size.1, config.scale_factor);
    let mut scale = view.scale_factor();
    view.push(GraphCommand::SetGraph(config.graph));
    app.insert_resource(GraphRenderTarget(image_target(&target, scale)));
    output.event(GraphEvent::Ready);

    let (captured, results) = bounded(4);
    let mut commands = VecDeque::new();
    let mut pending: Vec<(Entity, Instant)> = Vec::new();
    let mut generation = 0;
    let mut last_frame = 0;
    let mut warmup = 12u8;
    let mut needs_frame = false;
    while !stop.load(Ordering::Acquire) {
        let tick = Instant::now();
        let mut next_size = size;
        {
            let mut view = app.world_mut().resource_mut::<GraphView>();
            std::mem::swap(
                &mut commands,
                &mut *inbox.lock().unwrap_or_else(|e| e.into_inner()),
            );
            for command in commands.drain(..) {
                match command {
                    GraphCommand::Shutdown => return Ok(()),
                    GraphCommand::Resize {
                        width,
                        height,
                        scale_factor,
                    } => {
                        next_size = dimensions(width, height);
                        view.push(GraphCommand::Resize {
                            width: next_size.0,
                            height: next_size.1,
                            scale_factor,
                        });
                    }
                    other => view.push(other),
                }
            }
            view.process_commands();
            while let Some(event) = view.pop_event() {
                output.event(event);
            }
        }
        let resized = next_size != size;
        let next_scale = app.world().resource::<GraphView>().scale_factor();
        let target_changed = resized || next_scale != scale;
        if target_changed {
            generation += 1;
            output.generation.store(generation, Ordering::Release);
            let _ = output.stale.try_recv();
            let world = app.world_mut();
            for (entity, _) in pending.drain(..) {
                world.despawn(entity);
            }
            if resized {
                size = next_size;
                target = create_target(world, size);
            }
            warmup = 2;
            scale = next_scale;
            let next_target = image_target(&target, scale);
            let mut query = world.query_filtered::<&mut RenderTarget, With<GraphCamera>>();
            if let Ok(mut camera_target) = query.single_mut(world) {
                *camera_target = next_target.clone();
            }
            world.resource_mut::<GraphRenderTarget>().0 = next_target;
        }
        needs_frame |=
            target_changed || warmup > 0 || app.world().resource::<GraphView>().needs_frame();
        if !needs_frame && pending.is_empty() {
            thread::park_timeout(Duration::from_millis(75));
            continue;
        }
        let render = needs_frame && pending.len() < 2;
        if render {
            warmup = warmup.saturating_sub(1);
            needs_frame = false;
            let captured = captured.clone();
            let entity = app
                .world_mut()
                .spawn((Readback::texture(target.clone()), Capture::default()))
                .observe(
                    move |mut result: On<ReadbackComplete>, mut captures: Query<&mut Capture>| {
                        if let Ok(mut capture) = captures.get_mut(result.entity)
                            && let Some(mut frame) = capture.0.take()
                        {
                            let bytes = std::mem::take(&mut result.event_mut().data);
                            let result_frame =
                                strip_padding(bytes, frame.width, frame.height).map(|rgba| {
                                    frame.rgba = rgba;
                                    frame
                                });
                            let _ = captured.try_send((result.entity, result_frame));
                        }
                    },
                )
                .id();
            pending.push((entity, tick));
        }
        // Extraction still delivers completed readbacks, but must not render the camera
        // just to drain them (or while both readback slots are occupied).
        let world = app.world_mut();
        let mut query = world.query_filtered::<&mut Camera, With<GraphCamera>>();
        if let Ok(mut camera) = query.single_mut(world)
            && camera.is_active != render
        {
            camera.is_active = render;
        }
        // Unlike a presented window, an image target never polls the swapchain.
        // Drive wgpu's mapping callbacks explicitly without waiting on the GPU.
        if !pending.is_empty() {
            device
                .poll(PollType::Poll)
                .map_err(|err| format!("wgpu poll failed: {err}"))?;
        }
        app.update();
        if let Some(error) = app.world_mut().resource_mut::<RenderFailure>().0.take() {
            return Err(error);
        }
        if app
            .sub_app(RenderApp)
            .world()
            .resource::<RenderAssets<GpuImage>>()
            .get(&target)
            .is_some()
        {
            for &(entity, _) in &pending {
                if app.world().get::<Readback>(entity).is_none() {
                    continue;
                }
                let view = app.world().resource::<GraphView>();
                let frame = RenderedFrame {
                    width: size.0,
                    height: size.1,
                    generation,
                    rgba: Vec::new(),
                    labels: view.labels().to_vec(),
                    clusters: view.clusters().to_vec(),
                    stats: view.stats(),
                };
                // `ReadbackOnce` may be cleared in `First` before a request
                // inserted outside the schedule ever reaches extraction.
                app.world_mut()
                    .entity_mut(entity)
                    .insert(Capture(Some(frame)))
                    .remove::<Readback>();
            }
        }
        for (entity, frame) in results.try_iter() {
            if let Some(i) = pending.iter().position(|&(e, _)| e == entity) {
                pending.swap_remove(i);
                app.world_mut().despawn(entity);
                let frame: RenderedFrame = frame.ok_or("unexpected GPU readback row size")?;
                if frame.generation == generation && frame.stats.frame_index > last_frame {
                    last_frame = frame.stats.frame_index;
                    output.frame(frame);
                }
            }
        }
        if pending
            .iter()
            .any(|&(_, started)| started.elapsed() >= Duration::from_secs(15))
        {
            return Err("Bevy GPU readback timed out".into());
        }
        let mut view = app.world_mut().resource_mut::<GraphView>();
        while let Some(event) = view.pop_event() {
            output.event(event);
        }
        if let Some(delay) = Duration::from_millis(17).checked_sub(tick.elapsed()) {
            thread::park_timeout(delay);
        }
    }
    Ok(())
}

/// Compact Bevy's owned readback buffer in place and move it into the frame without a second allocation.
fn strip_padding(mut rgba: Vec<u8>, width: u32, height: u32) -> Option<Vec<u8>> {
    let row = (width as usize).checked_mul(4)?;
    let height = height as usize;
    let length = row.checked_mul(height)?;
    if rgba.len() == length {
        return Some(rgba);
    }
    let aligned = row.checked_next_multiple_of(256)?;
    if rgba.len() != aligned.checked_mul(height)? {
        return None;
    }
    for y in 1..height {
        rgba.copy_within(y * aligned..y * aligned + row, y * row);
    }
    rgba.truncate(length);
    Some(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuous_commands_coalesce_without_crossing_clicks() {
        use GraphCommand::*;
        let mut queue = VecDeque::from([
            PointerMove { x: 1.0, y: 1.0 },
            PointerClick {
                x: 1.0,
                y: 1.0,
                double_click: false,
            },
            CameraOrbit {
                delta_yaw: 0.1,
                delta_pitch: 0.2,
            },
            Resize {
                width: 100,
                height: 80,
                scale_factor: 1.0,
            },
        ]);
        assert!(!coalesce(&mut queue, PointerMove { x: 20.0, y: 10.0 }));
        assert!(coalesce(
            &mut queue,
            CameraOrbit {
                delta_yaw: 0.1,
                delta_pitch: 0.4
            }
        ));
        assert!(coalesce(
            &mut queue,
            Resize {
                width: 200,
                height: 160,
                scale_factor: 2.0
            }
        ));
        assert!(
            matches!(queue[2], CameraOrbit { delta_yaw: 0.2, delta_pitch: p } if (p - 0.6).abs() < 1e-6)
        );
        assert!(matches!(queue[3], Resize { width: 200, .. }));
    }

    #[test]
    fn full_event_queue_evicts_hover_before_selection() {
        let (frames, stale) = bounded(1);
        let output = Output {
            frames,
            stale,
            events: Default::default(),
            generation: Default::default(),
        };
        output.event(GraphEvent::Ready);
        output.event(GraphEvent::Hovered(Some("stale".into())));
        for _ in 0..126 {
            output.event(GraphEvent::Selected(None));
        }
        output.event(GraphEvent::FocusedCluster(Some(3)));
        let events = output.events.lock().unwrap();
        assert_eq!(events.len(), 128);
        assert_eq!(events.front(), Some(&GraphEvent::Ready));
        assert_eq!(events.back(), Some(&GraphEvent::FocusedCluster(Some(3))));
        assert!(!events.iter().any(|e| matches!(e, GraphEvent::Hovered(_))));
    }

    #[test]
    fn accepts_tight_rows_and_compacts_aligned_gpu_rows() {
        let packed = vec![1; 3 * 65 * 4];
        assert_eq!(strip_padding(packed.clone(), 65, 3), Some(packed));
        let mut bytes = vec![255; 512 * 3];
        for row in 0..3 {
            bytes[row * 512..row * 512 + 260].fill(row as u8);
        }
        let allocation = bytes.as_ptr();
        let output = strip_padding(bytes, 65, 3).unwrap();
        assert_eq!(output.as_ptr(), allocation);
        assert_eq!(output.len(), 780);
        for (row, pixels) in output.as_chunks::<260>().0.iter().enumerate() {
            assert!(pixels.iter().all(|&p| p == row as u8));
        }
        assert_eq!(strip_padding(vec![0; 900], 65, 3), None);
    }

    #[test]
    fn unread_frames_are_replaced_not_queued() {
        let (frames, stale) = bounded(1);
        let output = Output {
            frames,
            stale,
            events: Default::default(),
            generation: Default::default(),
        };
        for pixel in 0..3 {
            output.frame(RenderedFrame {
                width: 1,
                height: 1,
                generation: 0,
                rgba: vec![pixel; 4],
                labels: vec![],
                clusters: vec![],
                stats: RenderStats::default(),
            });
        }
        assert_eq!(output.stale.try_recv().unwrap().rgba, [2; 4]);
        assert!(output.stale.is_empty());
    }
}
