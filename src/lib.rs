//! Render and interact with domain-agnostic temporal graphs in Bevy or a host UI.

pub mod camera;
pub mod clustering;
pub mod layout;
pub mod model;
#[cfg(not(target_arch = "wasm32"))]
pub mod offscreen;
pub mod scene;
#[cfg(all(target_arch = "wasm32", feature = "web"))]
mod web;

pub use model::*;
#[cfg(not(target_arch = "wasm32"))]
pub use offscreen::{GraphRendererError, OffscreenConfig, OffscreenGraphRenderer};
pub use scene::{GraphView, GraphViewAdvance, GraphViewPlugin};
