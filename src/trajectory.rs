use serde::Serialize;

pub(crate) const SUBSTEPS_PER_TICK: usize = 25;
const DT: f64 = 1.0 / SUBSTEPS_PER_TICK as f64;

#[derive(Clone, Copy, Serialize, serde::Deserialize)]
pub struct Well {
    pub position: [f64; 2],
    pub radius: f64,
}

impl Well {
    pub fn mass(&self) -> f64 {
        self.radius * self.radius * self.radius / 10.0
    }
}

pub(crate) struct Motion {
    position: [f64; 2],
    velocity: [f64; 2],
    pub(crate) acceleration: [f64; 2],
}

impl Motion {
    pub fn launch(origin: [f64; 2], angle: f64, speed: f64, wells: &[Well]) -> Self {
        let heading = angle / 180.0 * std::f64::consts::PI;
        Self::new(
            origin,
            [heading.cos() * speed, -heading.sin() * speed],
            wells,
        )
    }

    pub fn new(position: [f64; 2], velocity: [f64; 2], wells: &[Well]) -> Self {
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
    pub fn advance(&mut self, wells: &[Well]) -> [f64; 2] {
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

fn acceleration(position: [f64; 2], wells: &[Well]) -> [f64; 2] {
    let mut field = [0.0, 0.0];
    for well in wells {
        let dx = well.position[0] - position[0];
        let dy = well.position[1] - position[1];
        let distance = (dx * dx + dy * dy).sqrt();
        let strength = well.mass() / (distance * distance);
        // NewtonWars normalizes the displacement before scaling it.
        field[0] += (dx / distance) * strength;
        field[1] += (dy / distance) * strength;
    }
    field
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonzero_gravity_matches_newtonwars_motion_bits() {
        let wells = [
            Well {
                position: [950.0, 565.0],
                radius: 28.0,
            },
            Well {
                position: [1100.0, 300.0],
                radius: 32.0,
            },
        ];
        let mut motion = Motion::new([850.0, 500.0], [22.0, 0.0], &wells);
        // Recorded from NewtonWars da43e8f with -ffp-contract=off. Each checkpoint
        // records position, velocity and acceleration before the next substep.
        let checkpoints = [
            (
                0,
                [0x408a_9000_0000_0000, 0x407f_4000_0000_0000],
                [0x4036_0000_0000_0000, 0],
                [0x3fc3_c1cd_c9fe_75e2, 0x3fb0_6af0_d6e8_b5a1],
            ),
            (
                1,
                [0x408a_970a_7e2e_0d3c, 0x407f_4000_35cc_3244],
                [0x4036_0196_61df_e5b2, 0x3f65_408e_735b_8a0d],
                [0x3fc3_edc1_136f_f6d6, 0x3fb0_c9ed_bd56_5214],
            ),
            (
                25,
                [0x408b_40a9_fd00_30cc, 0x407f_409f_dcab_ea9e],
                [0x4036_2c0d_f129_fcc2, 0x3fb6_10fc_27fa_e4ad],
                [0x3fc8_6641_d222_560f, 0x3fbc_f39e_8f1f_e4f8],
            ),
            (
                500,
                [0x4094_2c20_cc95_9849, 0x4080_a547_f304_c752],
                [0x4035_66d1_df63_1a23, 0x3ffc_f477_cd3f_ab0e],
                [0xbfa5_486f_bdd0_40d2, 0xbf9a_ceb7_60d8_0b9a],
            ),
        ];
        let mut previous_step = 0;
        for (step, position, velocity, acceleration) in checkpoints {
            for _ in previous_step..step {
                motion.advance(&wells);
            }
            assert_eq!(
                motion.position.map(f64::to_bits),
                position,
                "position at {step}"
            );
            assert_eq!(
                motion.velocity.map(f64::to_bits),
                velocity,
                "velocity at {step}"
            );
            assert_eq!(
                motion.acceleration.map(f64::to_bits),
                acceleration,
                "acceleration at {step}"
            );
            previous_step = step;
        }
    }

    #[test]
    fn verlet_substep_matches_newtonwars_with_the_same_forces() {
        // NewtonWars stepIntegrate used 25 substeps per tick for this fixture.
        // Seed the initial acceleration directly. The endpoint is the midpoint
        // of equal wells, where both forces cancel exactly.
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
