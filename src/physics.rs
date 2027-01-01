use crate::config::MomentumConfig;
use std::f64::consts::PI;
use std::time::Instant;

const OVERFLOW_SPEED_GUARD: f64 = 500_000.0;

#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Bounds {
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
    pub const EMPTY: Self = Self {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
}

pub struct OneEuroFilter1D {
    initialized: bool,
    x_prev: f64,
    dx_prev: f64,
}

impl OneEuroFilter1D {
    pub fn new() -> Self {
        Self {
            initialized: false,
            x_prev: 0.0,
            dx_prev: 0.0,
        }
    }

    pub fn clear(&mut self) {
        self.initialized = false;
        self.dx_prev = 0.0;
    }

    fn alpha(cutoff: f64, dt: f64) -> f64 {
        let tau = 1.0 / (2.0 * PI * cutoff.max(0.05));
        1.0 / (1.0 + tau / dt.max(0.0005))
    }

    pub fn filter(&mut self, x: f64, dt: f64, min_cutoff: f64, beta: f64, d_cutoff: f64) -> f64 {
        if !self.initialized {
            self.x_prev = x;
            self.dx_prev = 0.0;
            self.initialized = true;
            return x;
        }
        let dt = dt.clamp(0.001, 0.1);
        let dx = (x - self.x_prev) / dt;
        let a_d = Self::alpha(d_cutoff, dt);
        let dx_hat = a_d * dx + (1.0 - a_d) * self.dx_prev;
        let cutoff = min_cutoff + beta * dx_hat.abs();
        let a = Self::alpha(cutoff, dt);
        let x_hat = a * x + (1.0 - a) * self.x_prev;
        self.x_prev = x_hat;
        self.dx_prev = dx_hat;
        x_hat
    }
}

pub struct OneEuroFilter2D {
    fx: OneEuroFilter1D,
    fy: OneEuroFilter1D,
}

impl OneEuroFilter2D {
    pub fn new() -> Self {
        Self {
            fx: OneEuroFilter1D::new(),
            fy: OneEuroFilter1D::new(),
        }
    }

    pub fn clear(&mut self) {
        self.fx.clear();
        self.fy.clear();
    }

    pub fn filter_velocity(&mut self, vx: f64, vy: f64, dt_sec: f64, strength: &str) -> (f64, f64) {
        let (min_cutoff, beta) = if strength.eq_ignore_ascii_case("High") {
            (0.9, 0.00012)
        } else if strength.eq_ignore_ascii_case("Medium") {
            (1.6, 0.00025)
        } else {
            (3.0, 0.00045)
        };
        const D_CUTOFF: f64 = 1.0;
        (
            self.fx.filter(vx, dt_sec, min_cutoff, beta, D_CUTOFF),
            self.fy.filter(vy, dt_sec, min_cutoff, beta, D_CUTOFF),
        )
    }
}

pub struct StepResult {
    pub bounced: bool,
    pub wrapped: bool,
    pub bounce_x: i32,
    pub bounce_y: i32,
}

pub struct MomentumPhysics {
    pub pos_x: f64,
    pub pos_y: f64,
    pub vel_x: f64,
    pub vel_y: f64,
    pub is_gliding: bool,
    flick_est_vx: f64,
    flick_est_vy: f64,
    last_input: Option<Instant>,
}

impl MomentumPhysics {
    pub fn new() -> Self {
        Self {
            pos_x: 0.0,
            pos_y: 0.0,
            vel_x: 0.0,
            vel_y: 0.0,
            is_gliding: false,
            flick_est_vx: 0.0,
            flick_est_vy: 0.0,
            last_input: None,
        }
    }

    pub fn current_speed(&self) -> f64 {
        (self.vel_x * self.vel_x + self.vel_y * self.vel_y).sqrt()
    }

    pub fn sync_position(&mut self, x: f64, y: f64) {
        self.pos_x = x;
        self.pos_y = y;
    }

    pub fn stop_immediately(&mut self) {
        self.vel_x = 0.0;
        self.vel_y = 0.0;
        self.flick_est_vx = 0.0;
        self.flick_est_vy = 0.0;
        self.is_gliding = false;
    }

    pub fn feed_continuous_impulse(&mut self, dx: f64, dy: f64, dpi_scale: f64, cfg: &MomentumConfig) {
        let s_dpi = dpi_scale.max(1.0);
        let max_delta = 380.0 * s_dpi;
        let dx = dx.clamp(-max_delta, max_delta);
        let dy = dy.clamp(-max_delta, max_delta);

        let gain = (16.0 * cfg.impulse.max(0.0)) / cfg.mass.max(0.01);
        self.vel_x += dx * gain;
        self.vel_y += dy * gain;

        let max_speed = OVERFLOW_SPEED_GUARD * s_dpi;
        let spd = self.current_speed();
        if spd > max_speed {
            let s = max_speed / spd;
            self.vel_x *= s;
            self.vel_y *= s;
        }
        self.last_input = Some(Instant::now());
        self.is_gliding = self.current_speed() > 0.5;
    }

    pub fn feed_flick_input(&mut self, dx: f64, dy: f64, dt_sec: f64, dpi_scale: f64) {
        let dt = dt_sec.clamp(0.002, 0.08);
        let alpha = 0.35;
        self.flick_est_vx = self.flick_est_vx * (1.0 - alpha) + (dx / dt) * alpha;
        self.flick_est_vy = self.flick_est_vy * (1.0 - alpha) + (dy / dt) * alpha;

        let max_speed = OVERFLOW_SPEED_GUARD * dpi_scale.max(1.0);
        let est_spd = (self.flick_est_vx * self.flick_est_vx + self.flick_est_vy * self.flick_est_vy).sqrt();
        if est_spd > max_speed {
            let s = max_speed / est_spd;
            self.flick_est_vx *= s;
            self.flick_est_vy *= s;
        }
        self.last_input = Some(Instant::now());
        self.is_gliding = false;
        self.vel_x = 0.0;
        self.vel_y = 0.0;
    }

    pub fn try_promote_flick_to_glide(&mut self, dpi_scale: f64, cfg: &MomentumConfig) -> bool {
        if self.is_gliding {
            return true;
        }
        let Some(last) = self.last_input else {
            return false;
        };
        let idle_ms = last.elapsed().as_secs_f64() * 1000.0;
        if (14.0..=160.0).contains(&idle_ms) {
            let s_dpi = dpi_scale.max(1.0);
            let est_spd = (self.flick_est_vx * self.flick_est_vx + self.flick_est_vy * self.flick_est_vy).sqrt();
            if est_spd >= 200.0 * s_dpi {
                let scale = 0.85 * cfg.impulse.max(0.0) / (cfg.mass * 0.7).max(0.01);
                self.vel_x = self.flick_est_vx * scale;
                self.vel_y = self.flick_est_vy * scale;
                let max_speed = OVERFLOW_SPEED_GUARD * s_dpi;
                let spd = self.current_speed();
                if spd > max_speed {
                    let s = max_speed / spd;
                    self.vel_x *= s;
                    self.vel_y *= s;
                }
                self.flick_est_vx = 0.0;
                self.flick_est_vy = 0.0;
                self.is_gliding = true;
                return true;
            }
            self.flick_est_vx = 0.0;
            self.flick_est_vy = 0.0;
        }
        false
    }

    pub fn step(&mut self, dt_sec: f64, bounds: Bounds, dpi_scale: f64, cfg: &MomentumConfig) -> StepResult {
        let mut res = StepResult {
            bounced: false,
            wrapped: false,
            bounce_x: 0,
            bounce_y: 0,
        };
        if dt_sec <= 0.0 {
            return res;
        }
        let dt = dt_sec.min(0.05);
        let spd_before = self.current_speed();
        if spd_before < 0.5 {
            self.stop_immediately();
            return res;
        }

        let s_dpi = dpi_scale.max(1.0);
        let mut eff_friction = cfg.friction.max(0.0);
        if cfg.micro_precision_braking && cfg.micro_precision_speed > 0.0 {
            let threshold = cfg.micro_precision_speed * s_dpi;
            if spd_before < threshold {
                let t = 1.0 - (spd_before / threshold);
                let boost = (1.0 + (cfg.micro_precision_boost - 1.0) * t * t).max(0.0);
                eff_friction *= boost;
            }
        }

        let decay = (-eff_friction * dt).max(-50.0).exp();
        self.vel_x *= decay;
        self.vel_y *= decay;

        self.pos_x += self.vel_x * dt;
        self.pos_y += self.vel_y * dt;

        let min_x = bounds.left as f64;
        let max_x = (bounds.right - 1) as f64;
        let min_y = bounds.top as f64;
        let max_y = (bounds.bottom - 1) as f64;

        if cfg.edge_mode.eq_ignore_ascii_case("Wrap") {
            if self.pos_x < min_x {
                self.pos_x = max_x - 2.0;
                res.wrapped = true;
            } else if self.pos_x > max_x {
                self.pos_x = min_x + 2.0;
                res.wrapped = true;
            }
            if self.pos_y < min_y {
                self.pos_y = max_y - 2.0;
                res.wrapped = true;
            } else if self.pos_y > max_y {
                self.pos_y = min_y + 2.0;
                res.wrapped = true;
            }
        } else if cfg.edge_mode.eq_ignore_ascii_case("Bounce") {
            let rest = cfg.bounce_restitution.max(0.0);
            let mut hit = false;
            if self.pos_x < min_x {
                self.pos_x = min_x;
                if self.vel_x.abs() > 160.0 {
                    self.vel_x = self.vel_x.abs() * rest;
                    hit = true;
                } else {
                    self.vel_x = 0.0;
                }
            } else if self.pos_x > max_x {
                self.pos_x = max_x;
                if self.vel_x.abs() > 160.0 {
                    self.vel_x = -self.vel_x.abs() * rest;
                    hit = true;
                } else {
                    self.vel_x = 0.0;
                }
            }
            if self.pos_y < min_y {
                self.pos_y = min_y;
                if self.vel_y.abs() > 160.0 {
                    self.vel_y = self.vel_y.abs() * rest;
                    hit = true;
                } else {
                    self.vel_y = 0.0;
                }
            } else if self.pos_y > max_y {
                self.pos_y = max_y;
                if self.vel_y.abs() > 160.0 {
                    self.vel_y = -self.vel_y.abs() * rest;
                    hit = true;
                } else {
                    self.vel_y = 0.0;
                }
            }
            if hit {
                let max_speed = OVERFLOW_SPEED_GUARD * s_dpi;
                let spd = self.current_speed();
                if spd > max_speed {
                    let s = max_speed / spd;
                    self.vel_x *= s;
                    self.vel_y *= s;
                }
                res.bounced = true;
                res.bounce_x = self.pos_x.round() as i32;
                res.bounce_y = self.pos_y.round() as i32;
            }
        } else {
            if self.pos_x < min_x {
                self.pos_x = min_x;
                self.vel_x = 0.0;
            } else if self.pos_x > max_x {
                self.pos_x = max_x;
                self.vel_x = 0.0;
            }
            if self.pos_y < min_y {
                self.pos_y = min_y;
                self.vel_y = 0.0;
            } else if self.pos_y > max_y {
                self.pos_y = max_y;
                self.vel_y = 0.0;
            }
        }

        let stop_threshold = if cfg.friction <= 0.0 { 0.5 } else { 2.0 * s_dpi };
        if self.current_speed() < stop_threshold {
            self.stop_immediately();
        } else {
            self.is_gliding = true;
        }
        res
    }
}

pub struct ScrollMomentum {
    vel: f64,
    accum: f64,
}

impl ScrollMomentum {
    pub fn new() -> Self {
        Self { vel: 0.0, accum: 0.0 }
    }

    pub fn is_active(&self) -> bool {
        self.vel.abs() >= 6.0 || self.accum.abs() >= 1.0
    }

    pub fn stop_immediately(&mut self) {
        self.vel = 0.0;
        self.accum = 0.0;
    }

    pub fn add_wheel_impulse(&mut self, raw_delta: i32, strength: f64) {
        if raw_delta == 0 {
            return;
        }
        if (self.vel > 0.0 && raw_delta < 0) || (self.vel < 0.0 && raw_delta > 0) {
            self.vel = 0.0;
            self.accum = 0.0;
        }
        let gain = 7.2 * strength.max(0.0);
        self.vel += raw_delta as f64 * gain;
        self.vel = self.vel.clamp(-OVERFLOW_SPEED_GUARD, OVERFLOW_SPEED_GUARD);
    }

    pub fn step(&mut self, dt_sec: f64, friction: f64) -> i32 {
        if dt_sec <= 0.0 || !self.is_active() {
            if !self.is_active() {
                self.stop_immediately();
            }
            return 0;
        }
        let dt = dt_sec.min(0.05);
        let decay = (-friction.max(0.0) * dt).max(-50.0).exp();
        self.vel *= decay;
        self.accum += self.vel * dt;

        let mut emit = 0;
        if self.accum.abs() >= 1.0 {
            emit = self.accum.trunc() as i32;
            self.accum -= emit as f64;
        }
        if self.vel.abs() < 6.0 && self.accum.abs() < 1.0 {
            self.stop_immediately();
        }
        emit
    }
}
