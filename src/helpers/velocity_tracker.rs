use skia_safe::Point;
use std::time::Duration;
use std::time::Instant;

const MAX_SAMPLES: usize = 5;
const MAX_AGE: Duration = Duration::from_millis(100); // Keep samples up to 100ms

#[derive(Copy, Clone)]
struct VelocitySample {
    pos: Point,
    time: Instant,
}

pub struct VelocityTracker {
    samples: [Option<VelocitySample>; MAX_SAMPLES],
    next_index: usize,
}

impl VelocityTracker {
    pub fn new() -> Self {
        Self {
            samples: [None; MAX_SAMPLES],
            next_index: 0,
        }
    }

    pub fn add_sample(&mut self, pos: Point) {
        self.samples[self.next_index] = Some(VelocitySample {
            pos,
            time: Instant::now(),
        });
        self.next_index = (self.next_index + 1) % MAX_SAMPLES;
    }

    pub fn compute_velocity(&self) -> Option<Point> {
        let now = Instant::now();

        let mut valid_samples: Vec<_> = self
            .samples
            .iter()
            .filter_map(|s| s.as_ref())
            .filter(|s| now.duration_since(s.time) <= MAX_AGE)
            .collect();

        if valid_samples.len() < 2 {
            return None;
        }

        // Sort by time (not guaranteed with circular buffer)
        valid_samples.sort_by_key(|s| s.time);

        let oldest = valid_samples.first().unwrap();
        let newest = valid_samples.last().unwrap();

        let dt = newest.time.duration_since(oldest.time).as_secs_f32();
        if dt < 1e-4 {
            return None; // Avoid division by near-zero
        }

        let delta = newest.pos - oldest.pos;
        Some(Point::new(delta.x / dt, delta.y / dt))
    }
}
