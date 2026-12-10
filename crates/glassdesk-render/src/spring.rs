//! Deterministic Spring Physics animation driver for On-Demand Rendering.
//!
//! 100% Safe Rust. Automatically settles to idle (`velocity < 0.01`, `distance < 0.1`)
//! so GlassDesk drops to `~0% GPU` once animations complete.

use glassdesk_core::RectF32;

/// Maximum single integration step in seconds (`50 ms`) to prevent explosion during frame hitches.
const MAX_DT_SECS: f32 = 0.05;

/// Substep ceiling (`8 ms`, ~125 Hz) ensuring unconditional numerical stability across 60–144 FPS.
const SUBSTEP_DT_SECS: f32 = 0.008;

/// Tunable spring physics parameters for UI motion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringConfig {
    /// Spring stiffness constant (`k`).
    pub stiffness: f32,
    /// Viscous damping constant (`c`).
    pub damping: f32,
    /// Simulated mass (`m > 0.0`).
    pub mass: f32,
    /// Velocity threshold below which the spring is considered at rest (`0.01`).
    pub rest_velocity: f32,
    /// Distance threshold below which the spring snaps cleanly to `target` (`0.1`).
    pub rest_delta: f32,
}

impl SpringConfig {
    /// Snappy preset tuned for hover lift, drag snapping, and card repositioning.
    #[must_use]
    pub const fn interactive_card() -> Self {
        Self {
            stiffness: 380.0,
            damping: 32.0,
            mass: 1.0,
            rest_velocity: 0.01,
            rest_delta: 0.1,
        }
    }

    /// Smooth 220–280 ms preset tuned for iOS-style folder expansion and collapse morphing.
    #[must_use]
    pub const fn folder_morph() -> Self {
        Self {
            stiffness: 260.0,
            damping: 28.0,
            mass: 1.0,
            rest_velocity: 0.01,
            rest_delta: 0.1,
        }
    }
}

/// 1D spring-animated scalar value with automatic idle convergence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringValue {
    value: f32,
    target: f32,
    velocity: f32,
    config: SpringConfig,
}

impl SpringValue {
    /// Creates a settled [`SpringValue`] starting at `initial`.
    #[must_use]
    pub const fn new_at(initial: f32, config: SpringConfig) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
            config,
        }
    }

    /// Sets a new animation target without resetting current velocity.
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    /// Immediately snaps value and target to `value` with zero velocity.
    pub fn snap_to(&mut self, value: f32) {
        if value.is_finite() {
            self.value = value;
            self.target = value;
            self.velocity = 0.0;
        }
    }

    /// Returns the current interpolated value.
    #[must_use]
    pub const fn value(&self) -> f32 {
        self.value
    }

    /// Returns the target value.
    #[must_use]
    pub const fn target(&self) -> f32 {
        self.target
    }

    /// Returns the current velocity in units per second.
    #[must_use]
    pub const fn velocity(&self) -> f32 {
        self.velocity
    }

    /// Returns `true` if the spring is still in motion (not yet settled at `target`).
    #[must_use]
    pub fn is_animating(&self) -> bool {
        self.velocity.abs() >= self.config.rest_velocity
            || (self.target - self.value).abs() >= self.config.rest_delta
    }

    /// Advances the spring by `dt_secs` (clamped to `<= 0.05`s) and returns `true` if still animating.
    ///
    /// Once converged (`|velocity| < rest_velocity` and `|target - value| < rest_delta`),
    /// snaps `value = target` and `velocity = 0.0`, returning `false`.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if !self.is_animating() {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return true;
        }

        let mut remaining = dt_secs.min(MAX_DT_SECS);
        let mass = self.config.mass.max(0.01);

        while remaining > 0.0 {
            let dt = remaining.min(SUBSTEP_DT_SECS);
            let displacement = self.value - self.target;
            let spring_force = -self.config.stiffness * displacement;
            let damping_force = -self.config.damping * self.velocity;
            let accel = (spring_force + damping_force) / mass;

            // Semi-implicit Euler integration.
            self.velocity += accel * dt;
            self.value += self.velocity * dt;
            remaining -= dt;
        }

        if !self.is_animating() {
            self.value = self.target;
            self.velocity = 0.0;
            false
        } else {
            true
        }
    }
}

/// Spring-animated [`RectF32`] plus `corner_radius` for card lift, snapping, and folder morphing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringRect {
    x: SpringValue,
    y: SpringValue,
    width: SpringValue,
    height: SpringValue,
    corner_radius: SpringValue,
}

impl SpringRect {
    /// Creates a settled [`SpringRect`] at `initial` with `initial_corner_radius`.
    #[must_use]
    pub const fn new_at(
        initial: RectF32,
        initial_corner_radius: f32,
        config: SpringConfig,
    ) -> Self {
        Self {
            x: SpringValue::new_at(initial.x, config),
            y: SpringValue::new_at(initial.y, config),
            width: SpringValue::new_at(initial.width, config),
            height: SpringValue::new_at(initial.height, config),
            corner_radius: SpringValue::new_at(initial_corner_radius, config),
        }
    }

    /// Sets new target bounds and corner radius.
    pub fn set_target(&mut self, target: RectF32, target_corner_radius: f32) {
        self.x.set_target(target.x);
        self.y.set_target(target.y);
        self.width.set_target(target.width);
        self.height.set_target(target.height);
        self.corner_radius.set_target(target_corner_radius);
    }

    /// Immediately snaps all fields to `rect` and `corner_radius` with zero velocity.
    pub fn snap_to(&mut self, rect: RectF32, corner_radius: f32) {
        self.x.snap_to(rect.x);
        self.y.snap_to(rect.y);
        self.width.snap_to(rect.width);
        self.height.snap_to(rect.height);
        self.corner_radius.snap_to(corner_radius);
    }

    /// Returns the current interpolated [`RectF32`].
    #[must_use]
    pub const fn rect(&self) -> RectF32 {
        RectF32 {
            x: self.x.value(),
            y: self.y.value(),
            width: self.width.value(),
            height: self.height.value(),
        }
    }

    /// Returns the current interpolated corner radius in pixels.
    #[must_use]
    pub const fn corner_radius(&self) -> f32 {
        self.corner_radius.value()
    }

    /// Advances all 5 spring channels by `dt_secs` and returns `true` if any channel is still animating.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        let a = self.x.step(dt_secs);
        let b = self.y.step(dt_secs);
        let c = self.width.step(dt_secs);
        let d = self.height.step(dt_secs);
        let e = self.corner_radius.step(dt_secs);
        a || b || c || d || e
    }
}
