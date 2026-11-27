//! Smooth orbit controls and perspective ray–sphere picking.

#[cfg(test)]
#[test]
fn orbit_pan_zoom_and_focus_settle() {
    let mut camera = OrbitCamera::default();
    camera.orbit(0.4, 900.0);
    camera.zoom(1000.0);
    camera.pan(30.0, -20.0, 400.0);
    assert_ne!(camera.target_focus, camera.focus);
    camera.target_focus = Vec3::new(1.0, 2.0, 3.0);
    for _ in 0..150 {
        camera.step(1.0 / 60.0);
    }
    assert_eq!(camera.focus, camera.target_focus);
    assert_eq!(camera.pitch, 1.52);
    assert_eq!(camera.distance, 2.0);
    assert!((camera.transform().translation.distance(camera.focus) - 2.0).abs() < 0.001);
    camera.fit_bounds([Vec3::splat(-10.0), Vec3::splat(15.0)], 0.7);
    assert_eq!(camera.target_focus, Vec3::splat(2.5));
    assert!(camera.target_distance > 24.0);
}

#[cfg(test)]
#[test]
fn picking_prefers_front_sphere_and_tolerates_small_misses() {
    let pose = Transform::from_xyz(0.0, 0.0, 12.0);
    let size = Vec2::new(800.0, 600.0);
    let lens = PerspectiveProjection::default();
    let nodes = || {
        [
            (1, Vec3::ZERO, 0.5),
            (2, Vec3::Z * 3.0, 0.02),
            (3, Vec3::Z * 20.0, 0.5),
        ]
    };
    assert_eq!(
        pick_node(size / 2.0, size, 1.0, &pose, &lens, nodes()),
        Some(2)
    );
    assert_eq!(
        pick_node(
            size / 2.0 + Vec2::X * 4.0,
            size,
            1.0,
            &pose,
            &lens,
            [(2, Vec3::Z * 3.0, 0.02)]
        ),
        Some(2)
    );
    assert_eq!(
        pick_node(Vec2::new(200.0, 400.0), size, 1.0, &pose, &lens, nodes()),
        None
    );
}
use bevy::prelude::{PerspectiveProjection, Quat, Transform, Vec2, Vec3};

use crate::model::CameraPreset;

pub(crate) const MAX_DISTANCE: f32 = 2400.0;

fn wrap_yaw(yaw: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    if (-PI..PI).contains(&yaw) {
        yaw
    } else {
        (yaw + PI).rem_euclid(TAU) - PI
    }
}

#[test]
fn padded_pick_prefers_cursor_proximity() {
    let size = Vec2::new(800.0, 600.0);
    assert_eq!(
        pick_node(
            size * 0.5,
            size,
            1.0,
            &Transform::IDENTITY,
            &PerspectiveProjection::default(),
            [
                (1, Vec3::new(0.05, 0.0, -4.0), 0.005),
                (2, Vec3::new(0.04, 0.0, -8.0), 0.005)
            ],
        ),
        Some(2),
    );
}

#[derive(Clone, Debug)]
pub struct OrbitCamera {
    pub focus: Vec3,
    pub target_focus: Vec3,
    pub yaw: f32,
    pub target_yaw: f32,
    pub pitch: f32,
    pub target_pitch: f32,
    pub distance: f32,
    pub target_distance: f32,
    pub fov_y_radians: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            focus: Vec3::ZERO,
            target_focus: Vec3::ZERO,
            yaw: 1.05,
            target_yaw: 1.05,
            pitch: 0.15,
            target_pitch: 0.15,
            distance: 24.0,
            target_distance: 24.0,
            fov_y_radians: 43.0_f32.to_radians(),
        }
    }
}

impl OrbitCamera {
    pub fn orbit(&mut self, yaw: f32, pitch: f32) {
        if yaw.is_finite() && pitch.is_finite() {
            self.target_yaw = wrap_yaw(self.target_yaw + yaw);
            self.target_pitch = (self.target_pitch + pitch).clamp(-1.52, 1.52);
        }
    }

    pub fn pan(&mut self, x: f32, y: f32, viewport_height: f32) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        let pose = self.transform();
        let scale =
            self.distance * 2.0 * (self.fov_y_radians * 0.5).tan() / viewport_height.max(1.0);
        self.target_focus += pose.rotation
            * Vec3::new(
                -x.clamp(-10_000.0, 10_000.0),
                y.clamp(-10_000.0, 10_000.0),
                0.0,
            )
            * scale;
    }

    pub fn zoom(&mut self, delta: f32) {
        if delta.is_finite() {
            self.target_distance =
                (self.target_distance * (-0.12 * delta).exp()).clamp(2.0, MAX_DISTANCE);
        }
    }

    pub fn preset(&mut self, preset: CameraPreset) {
        (self.target_yaw, self.target_pitch) = match preset {
            CameraPreset::Perspective => {
                let default = Self::default();
                (default.yaw, default.pitch)
            }
            CameraPreset::Top => (0.0, 1.52),
            CameraPreset::TimelineSide => (0.12, 0.18),
            CameraPreset::Front => (0.0, 0.0),
        };
    }

    pub fn fit_bounds(&mut self, points: impl IntoIterator<Item = Vec3>, aspect: f32) {
        let mut points = points.into_iter().filter(|p| p.is_finite());
        let Some(first) = points.next() else {
            self.target_focus = Vec3::ZERO;
            self.target_distance = 24.0;
            return;
        };
        let (lo, hi) = points.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p)));
        self.target_focus = (lo + hi) * 0.5;
        let half_y = (self.fov_y_radians * 0.5).tan();
        let half = (half_y * aspect.clamp(0.05, 1.0)).atan();
        self.target_distance =
            ((0.5 * lo.distance(hi) + 1.0) / half.sin() * 1.04).clamp(2.0, MAX_DISTANCE);
    }

    pub fn moving(&self) -> bool {
        self.focus != self.target_focus
            || self.yaw != self.target_yaw
            || self.pitch != self.target_pitch
            || self.distance != self.target_distance
    }

    pub fn snap(&mut self) {
        self.focus = self.target_focus;
        self.yaw = self.target_yaw;
        self.pitch = self.target_pitch;
        self.distance = self.target_distance;
    }

    pub fn step(&mut self, dt: f32) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.target_pitch = self.target_pitch.clamp(-1.52, 1.52);
        self.target_distance = self.target_distance.clamp(2.0, MAX_DISTANCE);
        let alpha = 1.0 - (-11.0 * dt).exp();
        let approach = |current: f32, target: f32| {
            if (current - target).abs() < 0.0001 {
                target
            } else {
                current + (target - current) * alpha
            }
        };
        self.target_yaw = wrap_yaw(self.target_yaw);
        let delta = wrap_yaw(self.target_yaw - self.yaw);
        self.yaw = if delta.abs() < 0.0001 {
            self.target_yaw
        } else {
            wrap_yaw(self.yaw + delta * alpha)
        };
        self.pitch = approach(self.pitch, self.target_pitch);
        self.distance = approach(self.distance, self.target_distance);
        self.focus = if self.focus.distance(self.target_focus) < 0.001 {
            self.target_focus
        } else {
            self.focus.lerp(self.target_focus, alpha)
        };
    }

    pub fn transform(&self) -> Transform {
        let rotation = Quat::from_rotation_y(self.yaw) * Quat::from_rotation_x(-self.pitch);
        Transform::from_translation(self.focus + rotation * Vec3::Z * self.distance)
            .with_rotation(rotation)
    }
}

/// Pick the nearest ray intersection. Actual sphere hits outrank padded hits.
/// Use physical coordinates with the device scale, or logical coordinates with scale 1.
pub fn pick_node<T>(
    viewport_pos: Vec2,
    viewport_size: Vec2,
    scale_factor: f32,
    camera_transform: &Transform,
    projection: &PerspectiveProjection,
    nodes: impl IntoIterator<Item = (T, Vec3, f32)>,
) -> Option<T> {
    pick_spheres(
        viewport_pos,
        viewport_size,
        camera_transform,
        projection,
        nodes,
        7.0 * scale_factor,
    )
}

pub(crate) fn pick_spheres<T>(
    viewport_pos: Vec2,
    viewport_size: Vec2,
    camera_transform: &Transform,
    projection: &PerspectiveProjection,
    nodes: impl IntoIterator<Item = (T, Vec3, f32)>,
    padding: f32,
) -> Option<T> {
    if !viewport_pos.is_finite()
        || !viewport_size.is_finite()
        || viewport_size.min_element() <= 0.0
        || viewport_pos.min_element() < 0.0
        || viewport_pos.x >= viewport_size.x
        || viewport_pos.y >= viewport_size.y
    {
        return None;
    }
    let ndc = viewport_pos / viewport_size * 2.0 - Vec2::ONE;
    let half = (projection.fov * 0.5).tan();
    let dir = camera_transform.rotation
        * Vec3::new(
            ndc.x * half * viewport_size.x / viewport_size.y,
            -ndc.y * half,
            -1.0,
        )
        .normalize();
    let forward = camera_transform.rotation * Vec3::NEG_Z;
    let mut best: Option<((bool, f32), T)> = None;
    for (id, center, radius) in nodes {
        let offset = center - camera_transform.translation;
        let depth = offset.dot(forward);
        if depth < projection.near || depth > projection.far || !radius.is_finite() || radius <= 0.0
        {
            continue;
        }
        let along = offset.dot(dir);
        let distance2 = (offset - dir * along).length_squared();
        let hit = |r: f32| {
            let chord2 = r * r - distance2;
            (chord2 >= 0.0)
                .then(|| along - chord2.sqrt())
                .map(|entry| {
                    if entry >= 0.0 {
                        entry
                    } else {
                        along + chord2.sqrt()
                    }
                })
                .filter(|&entry| entry >= 0.0)
        };
        let px_per_unit = viewport_size.y / (2.0 * depth * half);
        let projected = offset / depth - dir / dir.dot(forward);
        let miss_px = projected.length() * viewport_size.y / (2.0 * half);
        let pad = padding / px_per_unit;
        let key = if let Some(entry) = hit(radius) {
            (false, entry)
        } else if padding > 0.0
            && hit(radius + pad).is_some()
            && miss_px <= radius * px_per_unit + padding
        {
            (true, miss_px)
        } else {
            continue;
        };
        if best.as_ref().is_none_or(|(previous, _)| key < *previous) {
            best = Some((key, id));
        }
    }
    best.map(|(_, id)| id)
}
