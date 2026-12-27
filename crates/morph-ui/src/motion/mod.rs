//! Spring used to animate zoom and page rotation.

/// Spring-damping state tracker for smooth organic motion
#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub value: f32,
    pub target: f32,
    pub velocity: f32,
    pub stiffness: f32,
    pub damping: f32,
}

impl Default for Spring {
    fn default() -> Self {
        Self {
            value: 0.0,
            target: 0.0,
            velocity: 0.0,
            stiffness: 180.0,
            damping: 18.0,
        }
    }
}

impl Spring {
    pub fn new(initial: f32) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
            stiffness: 180.0,
            damping: 18.0,
        }
    }

    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    /// Advances the spring by dt seconds. Returns true only while actively in motion.
    pub fn update(&mut self, dt: f32) -> bool {
        let dt = dt.clamp(0.001, 0.05);
        let displacement = self.value - self.target;

        // Epsilon snapping: cleanly halt repainting when settled
        if displacement.abs() < 0.005 && self.velocity.abs() < 0.005 {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        let spring_force = -self.stiffness * displacement;
        let damping_force = -self.damping * self.velocity;
        let acceleration = spring_force + damping_force;

        self.velocity += acceleration * dt;
        self.value += self.velocity * dt;

        true
    }

    pub fn snap_to_target(&mut self) {
        self.value = self.target;
        self.velocity = 0.0;
    }
}
