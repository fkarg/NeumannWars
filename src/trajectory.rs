use serde::Serialize;

pub(crate) const SUBSTEPS_PER_TICK: usize = 25;
const DT: f64 = 1.0 / SUBSTEPS_PER_TICK as f64;
const WELL_STRENGTH: f64 = 22_000.0;
const SOFTENING_SQUARED: f64 = 400.0;

#[derive(Clone, Copy, Serialize)]
pub struct Well {
    pub position: [f32; 2],
    pub radius: f32,
}

pub(crate) struct Motion {
    position: [f64; 2],
    velocity: [f64; 2],
    acceleration: [f64; 2],
}

impl Motion {
    pub fn new(position: [f32; 2], velocity: [f64; 2], wells: &[Well; 2]) -> Self {
        let position = position.map(f64::from);
        Self {
            position,
            velocity,
            acceleration: acceleration(position, wells),
        }
    }

    pub fn position(&self) -> [f64; 2] {
        self.position
    }

    /// The wells are fixed for the lifetime of a shot, so the end of one
    /// Velocity Verlet step supplies the acceleration for the next.
    pub fn advance(&mut self, wells: &[Well; 2]) -> [f64; 2] {
        let position = std::array::from_fn(|axis| {
            self.position[axis]
                + DT * self.velocity[axis]
                + (0.5 * DT * DT) * self.acceleration[axis]
        });
        let next_acceleration = acceleration(position, wells);
        for (axis, next) in next_acceleration.iter().enumerate() {
            self.velocity[axis] += (0.5 * DT) * (self.acceleration[axis] + next);
        }
        self.position = position;
        self.acceleration = next_acceleration;
        position
    }
}

fn acceleration(position: [f64; 2], wells: &[Well; 2]) -> [f64; 2] {
    let mut field = [0.0, 0.0];
    for well in wells {
        let dx = f64::from(well.position[0]) - position[0];
        let dy = f64::from(well.position[1]) - position[1];
        let distance_squared = dx * dx + dy * dy + SOFTENING_SQUARED;
        let strength = WELL_STRENGTH / (distance_squared * distance_squared.sqrt());
        field[0] += dx * strength;
        field[1] += dy * strength;
    }
    field
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verlet_substep_matches_newtonwars_with_the_same_forces() {
        // NewtonWars stepIntegrate used 25 substeps per tick for this fixture.
        // Seed the initial acceleration directly. The endpoint is the midpoint
        // of equal wells, where both gravity formulas produce exactly zero.
        let wells = [56.0, 72.0].map(|x| Well {
            position: [x, 128.0],
            radius: 1.0,
        });
        let mut motion = Motion {
            position: [63.0, 128.0],
            velocity: [f64::from_bits(0x4038_ff5c_28f5_c28f), 0.0],
            acceleration: [0.125, 0.0],
        };

        motion.advance(&wells);

        assert_eq!(
            motion.position.map(f64::to_bits),
            [64.0, 128.0].map(f64::to_bits)
        );
        assert_eq!(
            motion.velocity.map(f64::to_bits),
            [25.0, 0.0].map(f64::to_bits)
        );
        assert_eq!(motion.acceleration.map(f64::to_bits), [0, 0]);
    }
}
