# bevy-graph-view

Interactive 3D temporal graphs for Bevy 0.20.1 or a host GUI. The default
library does not start a window, install winit, or take over the host event
loop. It needs a working GPU adapter and graphics driver through wgpu.

```rust,no_run
use bevy_graph_view::{GraphData, OffscreenConfig, OffscreenGraphRenderer};

let renderer = OffscreenGraphRenderer::spawn(OffscreenConfig {
    graph: GraphData::sample_temporal_demo(),
    ..Default::default()
})?;

// On each host UI tick, drain renderer.try_recv_event(), then present the
// latest renderer.try_recv_frame() if one is available.
# Ok::<(), bevy_graph_view::GraphRendererError>(())
```

`spawn` returns before device initialization; handle `GraphEvent::Ready` and
`GraphEvent::Error`. Upload each frame as tightly packed, top-to-bottom **sRGBA8**
and draw its projected labels in an overlay. Frame dimensions are physical
pixels; label positions, label radii, and pointer commands use logical pixels
relative to the graph viewport. Subtract any letterboxing or offset and map
the displayed image to `frame dimensions / scale_factor` before sending
`PointerMove` or `PointerClick`. Supply the DPI scale in `OffscreenConfig` and
`GraphCommand::Resize`. Oversized render targets are scaled down proportionally.
Drop the renderer to stop it; a
driver stuck in native code can outlive the two-second join deadline.
When the inbox is full, the renderer coalesces continuous input where possible
and otherwise returns `Busy`. Drain events regularly; the bounded event queue
drops stale hover events first.

For native Bevy integration, add `GraphViewPlugin` after the 3D plugins, use the
`GraphView` resource to queue commands, and consume `labels()`, `clusters()`, `stats()`, and
`pop_event()`. The plugin uses the primary window unless the application
provides a `scene::GraphRenderTarget` resource. Events include hover, selection,
cluster focus, and activation on double-click. Schedule input producers before
`GraphViewAdvance` to apply commands in the same frame.

## Native viewer

```sh
cargo run --features windowed -- --demo
cargo run --features windowed -- --input graph.json
```

Right-drag orbits, middle-drag pans, wheel zooms, and left-click selects.
Double-click focuses. Keys **1 / 2 / 3** select force / timeline / radial
layouts, **R** resets the camera, and **Space** pauses or resumes physics.
**K** cycles cluster strategies, **M** cycles color modes, and **F1–F4** select
perspective, top, timeline-side, and front views. **H**, **A**, **C**, **B**, and
**G** toggle hulls, arrows, curved edges, bloom, and the grid.

JSON uses the [`GraphData`](src/model.rs) schema, for example:

```json
{
  "nodes": [
    {
      "id": "experiment",
      "label": "Experiment notes",
      "kind": "Note",
      "provenance": "LiveTopology",
      "created_ts": 1728000000
    }
  ],
  "edges": []
}
```

Use unique node IDs; dangling edges are ignored. Timestamps are Unix seconds.
Cumulative views use creation time, falling back to update time, and include
undated nodes. A finite trail shows nodes created or edited in the window and
endpoints of eligible timestamped activity edges. Recency only considers
activity at or before the playhead. Search dims nonmatches without hiding them.

## Clusters and local views

The default view finds weighted communities and leaves singletons unclustered.
Time and other
filters update visible counts and bounds without changing community IDs. Use
`SetClusterConfig` to group by folder, vault (`group`), node kind, or time era
instead, or to turn clustering off. `CameraFocusCluster(id)` flies to a visible
cluster, as does clicking a visible hull when no node is hit. The optional
`screen_x` and `screen_y` in `RenderedFrame::clusters` are logical-pixel anchors
for the host overlay.

Search and color groups share the same case-insensitive query syntax. Terms
are ANDed, quotes keep spaces together, and `-` negates a term. For example,
`#team path:"Daily Notes" -tag:draft kind:note orphan:false` matches linked
notes under Daily Notes tagged `team` or a nested tag such as `team/platform`,
but not drafts. `path:` uses path metadata and falls back to the folder;
`folder:` matches only the folder. Both match whole path segments.
`vault:` is an alias for `group:`. The first enabled matching color rule wins.

Set `GraphFilter::local_depth` to a hop limit around the selected node (`0`
shows only that node). If another filter hides the selection, the view falls
back to the remaining graph. Hover changes the spotlight but not the local view. Projected
node labels include hop distance and an sRGBA tint with fade in its alpha.

## Development

Use Rust 1.98.1 (available via `nix develop` on Linux). `cargo test` includes a real
offscreen GPU smoke test; a Vulkan software adapter works if hardware is unavailable.

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test
BEVY_GRAPH_SMOKE_DIR=target cargo test --test offscreen_render
```

Dual licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE).
