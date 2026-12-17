use crate::trajectory::Well;
use rand::Rng;

// sqrt(2,000,000 * aspect) and sqrt(2,000,000 / aspect), at 16:9.
pub(crate) const SIZE: [f64; 2] = [1885.6180831641268, 1060.6601717798212];
const WIDTH: usize = 160;
const HEIGHT: usize = 120;

pub(crate) struct Layout {
    pub wells: Vec<Well>,
    pub min_potential: f64,
}

impl Layout {
    pub fn new(rng: &mut impl Rng) -> Self {
        loop {
            let mut wells: Vec<Well> = Vec::with_capacity(24);
            while wells.len() < 24 {
                let radius = rng.random_range(20.0..=40.0);
                let position = SIZE.map(|side| rng.random_range(radius..=side - radius));
                if wells
                    .iter()
                    .all(|w| distance(position, w.position) > radius + w.radius)
                {
                    wells.push(Well { position, radius });
                }
            }

            // The potential grid extends 20 samples beyond each edge.
            let mut grid = Vec::with_capacity(WIDTH * HEIGHT);
            let mut sum = 0.0;
            let mut count = 0;
            for x in 0..WIDTH {
                for y in 0..HEIGHT {
                    let point = [
                        (x as f64 - 20.0) * SIZE[0] / 120.0,
                        (y as f64 - 20.0) * SIZE[1] / 80.0,
                    ];
                    let field = potential(&wells, point, 0.0).unwrap_or(0.0);
                    grid.push(field);
                    if field > 0.1 {
                        sum += field;
                        count += 1;
                    }
                }
            }
            let min_potential = 0.9 * sum / f64::from(count);
            if connected(&grid, min_potential) {
                return Self {
                    wells,
                    min_potential,
                };
            }
        }
    }

    pub fn spawn(&self, rng: &mut impl Rng, others: &[[f64; 2]]) -> [f64; 2] {
        let band = self.min_potential..=self.min_potential + 40.0;
        let field = |point| {
            if others.iter().any(|&p| distance(p, point) <= 208.0) {
                return None;
            }
            potential(&self.wells, point, 4.0)
        };
        for _ in 0..4096 {
            let point = SIZE.map(|side| rng.random_range(0.0..=side));
            if field(point).is_some_and(|value| band.contains(&value)) {
                return point;
            }
        }

        // Crowded maps must never stall the simulation. Search at one player
        // diameter intervals, relaxing only the potential band as a last resort.
        let mut closest = None;
        let mut error = f64::INFINITY;
        for x in (0..SIZE[0] as usize).step_by(8) {
            for y in (0..SIZE[1] as usize).step_by(8) {
                let point = [x as f64, y as f64];
                if let Some(value) = field(point) {
                    if band.contains(&value) {
                        return point;
                    }
                    let delta = (value - (self.min_potential + 20.0)).abs();
                    if delta < error {
                        error = delta;
                        closest = Some(point);
                    }
                }
            }
        }
        // Even inflated by an 8x8 cell diagonal, 11 player and 24 planet
        // exclusion disks cover less than the board's two million units.
        closest.expect("a safe spawn exists at arena capacity")
    }
}

pub(crate) fn distance([x, y]: [f64; 2], [u, v]: [f64; 2]) -> f64 {
    ((x - u).powi(2) + (y - v).powi(2)).sqrt()
}

fn potential(wells: &[Well], point: [f64; 2], clearance: f64) -> Option<f64> {
    let mut field = 0.0;
    for well in wells {
        let d = distance(point, well.position);
        if d <= well.radius + clearance {
            return None;
        }
        field += well.mass() / d;
    }
    Some(field)
}

fn connected(grid: &[f64], threshold: f64) -> bool {
    let mut open: Vec<_> = grid.iter().map(|&field| field > threshold).collect();
    let Some(first) = open.iter().position(|&cell| cell) else {
        return false;
    };
    // Both reference search loops increment before starting the flood fill.
    if first / HEIGHT + 1 == WIDTH || first % HEIGHT + 1 == HEIGHT {
        return false;
    }
    let mut stack = vec![first + HEIGHT + 1];
    while let Some(i) = stack.pop() {
        if !open[i] {
            continue;
        }
        open[i] = false;
        if i >= HEIGHT {
            stack.push(i - HEIGHT);
        }
        if i + HEIGHT < grid.len() {
            stack.push(i + HEIGHT);
        }
        if i % HEIGHT != 0 {
            stack.push(i - 1);
        }
        if i % HEIGHT + 1 < HEIGHT {
            stack.push(i + 1);
        }
    }
    !open.contains(&true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn twelve_players_fit_without_overlaps_at_comparable_potentials() {
        let layout = Layout::new(&mut rand::rng());
        assert_eq!(layout.wells.len(), 24);
        for (index, well) in layout.wells.iter().enumerate() {
            assert!((20.0..=40.0).contains(&well.radius));
            for (p, side) in well.position.into_iter().zip(SIZE) {
                assert!((well.radius..=side - well.radius).contains(&p));
            }
            for other in &layout.wells[..index] {
                assert!(distance(well.position, other.position) > well.radius + other.radius);
            }
        }

        let mut players = Vec::new();
        for _ in 0..12 {
            let point = layout.spawn(&mut rand::rng(), &players);
            for (p, side) in point.into_iter().zip(SIZE) {
                assert!((0.0..=side).contains(&p));
            }
            assert!(players.iter().all(|&other| distance(point, other) > 208.0));
            let mut field = 0.0;
            for well in &layout.wells {
                let d = distance(point, well.position);
                assert!(d > well.radius + 4.0);
                field += well.radius.powi(3) / (10.0 * d);
            }
            assert!((layout.min_potential..=layout.min_potential + 40.0).contains(&field));
            players.push(point);
        }
    }

    #[test]
    fn an_unreachable_potential_band_never_relaxes_clearance() {
        let layout = Layout {
            wells: vec![Well {
                position: [20.0, 20.0],
                radius: 20.0,
            }],
            min_potential: 1000.0,
        };
        let other = [208.0, 0.0];
        let point = layout.spawn(&mut rand::rng(), &[other]);
        assert!(distance(point, other) > 208.0);
        assert!(distance(point, [20.0, 20.0]) > 24.0);
    }

    #[test]
    fn a_diagonal_gap_separates_two_potential_regions() {
        let mut grid = vec![0.0; WIDTH * HEIGHT];
        grid[0] = 4.0;
        grid[HEIGHT + 1] = 3.0;
        grid[HEIGHT] = 2.0;
        assert!(!connected(&grid, 2.0));
        assert!(connected(&grid, 1.99));
    }
}
