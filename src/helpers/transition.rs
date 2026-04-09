use std::time::Instant;

pub struct Transition {
    pub grab_time: Instant,
    pub rising: bool,
    pub value: f32,
    duration: f32,
    pub done: bool,
}

impl Transition {
    pub fn new(rising: bool, duration: f32) -> Transition {
        // println!("Transition new!!!!!!");
        Transition {
            grab_time: Instant::now(),
            rising: rising,
            value: 0.0,
            duration: duration,
            done: false,
        }
    }

    pub fn update(&mut self) {
        if self.done {
            return;
        }

        let now = Instant::now();
        let inc_duration = now.duration_since(self.grab_time).as_secs_f32();

        self.value = inc_duration / self.duration;

        if self.value > 1.0 {
            self.value = 1.0;
            self.done = true;
        }
    }

    pub fn value(&self) -> f32 {
        let t = if self.rising {
            self.value
        } else {
            1.0 - self.value
        };

        // Apply cubic ease-in-out
        let eased = if t < 0.5 {
            4.0 * t * t * t
        } else {
            1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
        };

        eased.clamp(0.0, 1.0)
    }

    pub fn alpha(&self) -> u8 {
        (self.value() * 255.0).round().clamp(0.0, 255.0) as u8
    }
}
