//! Notices when the map is too much for this computer or its connection, and what to lower then.
//!
//! How many stars are dots decides most of the cost: each magnitude more draws two to three times as many. Which limit
//! is too much depends on the computer, so [`Strain`] learns it. Until then, it goes by what was measured on 2026-12-30.

/// Where stars get costly, if nothing is known yet: in the night sky with and without dust, and in Data Viz with and
/// without it. From Earth, 1.5 million stars are loaded at the first one. Without dust, the second one needs 5 million.
const USUAL: [f32; 4] = [10.6, 8.9, 12.0, 11.05];
/// Milliseconds per frame. Between them, it is neither slow nor smooth.
const SLOW: f32 = 40.0;
const SMOOTH: f32 = 28.0;
/// For how many seconds frames have to be like that.
const SURE: f64 = 2.5;
/// How many seconds of loading are too many.
const LONG_LOADING: f64 = 10.0;
/// No fewer stars than these: what the eye sees.
const FEWEST: f32 = 6.5;
const LEAST_HAZE: f32 = 1.0;

/// Times of the graphics card per frame in milliseconds, where it can tell.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GpuTimes {
    pub haze: Option<f32>,
    pub stars: Option<f32>,
}

/// Settings that cost time. After a change, everything is measured again.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub is_night: bool,
    pub without_dust: bool,
    /// Magnitude of the faintest dots.
    pub limit: f32,
    /// Quality of the haze, 0 if there is none.
    pub haze: f32,
}

/// One frame.
pub struct Moment {
    pub now: f64,
    pub look: Look,
    /// The last frame that was no pause: when it was recorded, and how many milliseconds it took.
    pub frame: Option<(f64, f32)>,
    pub is_loading: bool,
    /// Frames count only while it moves. In others, just the panel is drawn. Loading counts only while it rests,
    /// because there is always more to load on the way.
    pub camera: [f64; 6],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trouble {
    /// Milliseconds per frame.
    SlowFrames(f32),
    SlowLoading,
    /// Nothing is slow yet, but it probably will be.
    Expected,
}

/// What makes the map faster. A lower resolution is not among it: at half of it, frames took as long as before, and the
/// graphics card needed 0.01 to 0.04 ms less for the stars and the same for the haze (measured on 2026-12-30).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Relief {
    Limit(f32),
    Haze(f32),
}

#[derive(Default)]
pub struct Strain {
    look: Option<Look>,
    camera: [f64; 6],
    has_moved: bool,
    last: f64,
    /// When the last frame was recorded that is counted already.
    counted: f64,
    /// Usual time of slow frames.
    ms: f32,
    slow: f64,
    smooth: f64,
    loading: f64,
    seen: Option<Trouble>,
    /// The brightest limit that was too much, for each kind of [`USUAL`].
    too_much: [Option<f32>; 4],
    /// The faintest limit that went well.
    fine: [Option<f32>; 4],
    /// The last step of [`Self::tune`]: what undoes it, the settings after it, and the time per frame before.
    tried: Option<(Relief, Look, f32)>,
    /// Steps that did not help, by [`Relief::kind`]. Something else is slow then, such as the browser.
    useless: [bool; 2],
    /// The camera of the last frame.
    last_camera: [f64; 6],
    /// Since when it moves and is not smooth.
    jerky_since: Option<f64>,
    /// When that was seen last, with frames per second and the time of slow frames in milliseconds.
    jerky: Option<(f64, f32, f32)>,
}

/// Frames that take longer look jerky, in milliseconds.
pub const JERKY_MS: f32 = 24.0;
/// How long they have to go on. A single hitch is among the frames of the last second for one second.
const JERKY_S: f64 = 1.5;
/// How long to say so afterwards.
const SAY_S: f64 = 5.0;

/// A step helps if frames take less than this share of the time after it.
const HELPS: f32 = 0.93;

impl Relief {
    fn kind(&self) -> usize {
        match self {
            Relief::Limit(_) => 0,
            Relief::Haze(_) => 1,
        }
    }
}

impl Look {
    fn with(self, relief: Relief) -> Look {
        match relief {
            Relief::Limit(limit) => Look { limit, ..self },
            Relief::Haze(haze) => Look { haze, ..self },
        }
    }

    fn kind(&self) -> usize {
        2 * !self.is_night as usize + self.without_dust as usize
    }
}

impl Strain {
    /// `fps` and the time of slow frames `slow_ms` are about the last second. They count only while the camera moves:
    /// other frames can be late because the map is starting.
    pub fn note_motion(&mut self, now: f64, camera: [f64; 6], fps: f32, slow_ms: f32) {
        if std::mem::replace(&mut self.last_camera, camera) == camera {
            self.jerky_since = None;
        } else if slow_ms <= JERKY_MS {
            (self.jerky_since, self.jerky) = (None, None);
        } else if now - *self.jerky_since.get_or_insert(now) > JERKY_S {
            self.jerky = Some((now, fps, slow_ms));
        }
    }

    /// Whether the camera has not moved smoothly just now: for how many seconds to say so, and what `note_motion` got.
    pub fn jerky(&self, now: f64) -> Option<(f64, f32, f32)> {
        self.jerky.map(|(at, fps, ms)| (at + SAY_S - now, fps, ms)).filter(|j| j.0 > 0.0)
    }

    pub fn watch(&mut self, moment: &Moment, gpu: GpuTimes) {
        let Moment { now, look, frame, is_loading, camera } = *moment;
        let passed = (now - std::mem::replace(&mut self.last, now)).clamp(0.0, 1.0);
        if self.look != Some(look) {
            (self.look, self.seen) = (Some(look), None);
            (self.slow, self.smooth, self.loading) = (0.0, 0.0, 0.0);
            return;
        }
        let has_moved = std::mem::replace(&mut self.camera, camera) != camera;
        let is_moving = std::mem::replace(&mut self.has_moved, has_moved) && has_moved;
        let frame = frame.filter(|(at, _)| std::mem::replace(&mut self.counted, *at) != *at && is_moving);
        self.loading = if is_loading && !has_moved { self.loading + passed } else { 0.0 };
        if let Some((_, ms)) = frame {
            // A single hitch is not enough.
            let time = (ms as f64 / 1000.0).min(0.25);
            if ms > SLOW {
                self.ms = if self.slow == 0.0 { ms } else { self.ms + 0.2 * (ms - self.ms) };
                (self.slow, self.smooth) = ((self.slow + time).min(SURE + 0.5), 0.0);
            } else if ms < SMOOTH {
                (self.slow, self.smooth) = ((self.slow - time).max(0.0), self.smooth + time);
            }
        }
        let kind = look.kind();
        if self.slow > SURE {
            self.seen = Some(Trouble::SlowFrames(self.ms));
            // Otherwise, other limits would be as slow.
            if matches!(self.relief(gpu), Some(Relief::Limit(_))) {
                self.learn_too_much(kind, look.limit);
            }
        } else if self.loading > LONG_LOADING {
            self.seen = Some(Trouble::SlowLoading);
            self.learn_too_much(kind, look.limit);
        } else if self.smooth > SURE && !is_loading {
            (self.seen, self.tried, self.useless) = (None, None, [false; 2]);
            self.fine[kind] = Some(self.fine[kind].map_or(look.limit, |m| m.max(look.limit)));
            self.too_much[kind] = self.too_much[kind].filter(|m| *m > look.limit);
        }
    }

    fn learn_too_much(&mut self, kind: usize, limit: f32) {
        self.too_much[kind] = Some(self.too_much[kind].map_or(limit, |m| m.min(limit)));
        self.fine[kind] = self.fine[kind].filter(|m| *m < limit);
    }

    /// From which limit on the map is probably too slow.
    pub fn costly_from(&self) -> f32 {
        let Some(kind) = self.look.map(|l| l.kind()) else { return f32::INFINITY };
        let known = self.fine[kind].map_or(USUAL[kind], |m| USUAL[kind].max(m + 0.4));
        self.too_much[kind].map_or(known, |m| known.min(m - 0.1))
    }

    pub fn trouble(&self) -> Option<Trouble> {
        let look = self.look?;
        self.seen.or((look.limit > self.costly_from() + 0.01).then_some(Trouble::Expected))
    }

    /// The next thing to lower, which is what takes the most time.
    pub fn relief(&self, gpu: GpuTimes) -> Option<Relief> {
        let (look, trouble) = (self.look?, self.trouble()?);
        let round = |limit: f32| (limit * 10.0 + 0.001).floor() / 10.0;
        let fewer = |limit: f32| (look.limit > FEWEST + 0.05).then_some(Relief::Limit(round(limit).max(FEWEST)));
        let is_slow = matches!(trouble, Trouble::SlowFrames(_));
        if !is_slow {
            let limit = if trouble == Trouble::Expected { self.costly_from() } else { look.limit - 1.0 };
            return fewer(limit);
        }
        let helps = |relief: &Relief| !self.useless[relief.kind()];
        let stars = fewer(look.limit - 1.0).filter(helps);
        if !look.is_night {
            return stars;
        }
        let haze = (look.haze > LEAST_HAZE).then_some(Relief::Haze((look.haze - 1.0).max(LEAST_HAZE))).filter(helps);
        let is_haze = match gpu {
            GpuTimes { haze: Some(haze), stars: Some(stars) } => haze > stars,
            _ => look.limit <= USUAL[look.kind()],
        };
        // The rest is mostly work of the processor, which depends on the number of stars.
        let known = gpu.haze.unwrap_or(0.0) + gpu.stars.unwrap_or(0.0);
        let is_other = matches!((gpu.stars, trouble), (Some(_), Trouble::SlowFrames(ms)) if known < 0.25 * ms);
        if is_haze && !is_other { haze.or(stars) } else { stars.or(haze) }
    }

    /// The next step of automatic tuning, once something is slow and not only expected to be. A step that did not help
    /// is undone.
    pub fn tune(&mut self, gpu: GpuTimes) -> Option<Relief> {
        let (look, trouble) = (self.look?, self.seen?);
        let Trouble::SlowFrames(ms) = trouble else { return self.relief(gpu) };
        if let Some((undo, after, before)) = self.tried.take() {
            if after == look && ms > HELPS * before {
                self.useless[undo.kind()] = true;
                if matches!(undo, Relief::Limit(_)) {
                    self.too_much[look.kind()] = None;
                }
                return Some(undo);
            }
        }
        let relief = self.relief(gpu)?;
        let undo = match relief {
            Relief::Limit(_) => Relief::Limit(look.limit),
            Relief::Haze(_) => Relief::Haze(look.haze),
        };
        self.tried = Some((undo, look.with(relief), ms));
        Some(relief)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOK: Look = Look { is_night: true, without_dust: false, limit: 8.8, haze: 2.0 };

    /// Watch this for some seconds. The camera moves if there is a time for the frames.
    fn run(strain: &mut Strain, look: Look, frame_ms: Option<f32>, is_loading: bool, gpu: GpuTimes, seconds: f64) {
        let start = strain.last;
        let step = frame_ms.map_or(0.1, |ms| ms as f64 / 1000.0);
        for i in 1..=(seconds / step) as usize {
            let now = start + i as f64 * step;
            let camera = [if frame_ms.is_some() { now } else { 0.0 }, 0.0, 0.0, 0.0, 0.0, 0.0];
            strain.watch(&Moment { now, look, frame: frame_ms.map(|ms| (now, ms)), is_loading, camera }, gpu);
        }
    }

    #[test]
    fn test_drawing_only_the_panel_says_nothing_about_the_stars() {
        let (mut strain, gpu) = (Strain::default(), GpuTimes { haze: Some(5.0), stars: Some(60.0) });
        run(&mut strain, LOOK, Some(70.0), false, gpu, 4.0);
        let slow = Some(Trouble::SlowFrames(70.0));
        assert_eq!(strain.trouble(), slow);
        let start = strain.last;
        for i in 1..600 {
            let now = start + i as f64 / 60.0;
            let moment = Moment { now, look: LOOK, frame: Some((now, 16.0)), is_loading: false, camera: [0.0; 6] };
            strain.watch(&moment, gpu);
        }
        assert_eq!((strain.trouble(), strain.fine), (slow, [None; 4]));
        run(&mut strain, LOOK, Some(16.0), false, gpu, 6.0);
        assert_eq!(strain.trouble(), None);
    }

    #[test]
    fn test_the_expected_limit_depends_on_dust_and_is_learned() {
        let (mut strain, none) = (Strain::default(), GpuTimes::default());
        run(&mut strain, LOOK, None, false, none, 1.0);
        assert_eq!(strain.trouble(), None);
        let deep = Look { limit: 11.0, ..LOOK };
        run(&mut strain, deep, None, false, none, 1.0);
        assert_eq!((strain.trouble(), strain.relief(none)), (Some(Trouble::Expected), Some(Relief::Limit(10.6))));
        run(&mut strain, Look { without_dust: true, limit: 9.5, ..LOOK }, None, false, none, 1.0);
        assert_eq!(strain.trouble(), Some(Trouble::Expected));

        // It goes well here, so there is no reason to warn any more, also not when coming back.
        run(&mut strain, deep, Some(10.0), false, none, 4.0);
        assert_eq!(strain.trouble(), None);
        run(&mut strain, LOOK, None, false, none, 1.0);
        run(&mut strain, deep, None, false, none, 1.0);
        assert_eq!(strain.trouble(), None);

        // On a slow computer, less is too much already.
        let mut strain = Strain::default();
        let gpu = GpuTimes { haze: Some(5.0), stars: Some(60.0) };
        let look = Look { limit: 9.6, ..LOOK };
        run(&mut strain, look, Some(70.0), false, gpu, 4.0);
        assert_eq!((strain.trouble(), strain.relief(gpu)), (Some(Trouble::SlowFrames(70.0)), Some(Relief::Limit(8.6))));
        run(&mut strain, Look { limit: 9.7, ..LOOK }, None, false, gpu, 1.0);
        assert_eq!(strain.trouble(), Some(Trouble::Expected));
    }

    #[test]
    fn test_what_takes_the_most_time_is_lowered_first() {
        let relief = |haze, stars, look| {
            let (mut strain, gpu) = (Strain::default(), GpuTimes { haze: Some(haze), stars: Some(stars) });
            run(&mut strain, look, Some(60.0), false, gpu, 4.0);
            strain.relief(gpu)
        };
        assert_eq!(relief(40.0, 10.0, LOOK), Some(Relief::Haze(1.0)));
        assert_eq!(relief(10.0, 40.0, LOOK), Some(Relief::Limit(7.8)));
        // The processor is slow.
        assert_eq!(relief(3.0, 2.0, LOOK), Some(Relief::Limit(7.8)));
        assert_eq!(relief(40.0, 10.0, Look { haze: 1.0, ..LOOK }), Some(Relief::Limit(7.8)));
        let least = Look { haze: 1.0, limit: 6.5, ..LOOK };
        assert_eq!(relief(40.0, 10.0, least), None);
    }

    #[test]
    fn test_steps_that_do_not_help_are_undone() {
        // Follow the tuning for a while, and say how it ends.
        let tune = |gpu: GpuTimes, time: fn(Look) -> f32| {
            let (mut strain, mut look) = (Strain::default(), LOOK);
            for _ in 0..12 {
                run(&mut strain, look, Some(time(look)), false, gpu, 5.0);
                if let Some(relief) = strain.tune(gpu) {
                    look = look.with(relief);
                }
            }
            (look, strain.costly_from())
        };
        // The browser is slow.
        let gpu = GpuTimes { haze: Some(1.0), stars: Some(2.0) };
        assert_eq!(tune(gpu, |_| 100.0), (LOOK, USUAL[0]));
        // Only the haze is, and that is enough.
        let gpu = GpuTimes { haze: Some(40.0), stars: Some(2.0) };
        assert_eq!(tune(gpu, |look| 5.0 + 20.0 * look.haze).0, Look { haze: 1.0, ..LOOK });
    }

    #[test]
    fn test_loading_counts_only_while_the_camera_rests() {
        let (mut strain, none) = (Strain::default(), GpuTimes::default());
        for i in 0..200 {
            let camera = [i as f64, 0.0, 0.0, 0.0, 0.0, 0.0];
            strain.watch(&Moment { now: i as f64 * 0.1, look: LOOK, frame: None, is_loading: true, camera }, none);
        }
        assert_eq!(strain.trouble(), None);
        run(&mut strain, LOOK, None, true, none, 12.0);
        assert_eq!((strain.trouble(), strain.relief(none)), (Some(Trouble::SlowLoading), Some(Relief::Limit(7.8))));
    }

    #[test]
    fn test_only_lasting_jerky_motion_is_told_and_not_forever() {
        // The camera moves from `start` on for so many seconds.
        let run = |strain: &mut Strain, start: f64, seconds: f64, ms: f32| {
            for i in 0..(seconds * 60.0) as i32 {
                let now = start + i as f64 / 60.0;
                strain.note_motion(now, [now; 6], 30.0, ms);
            }
        };
        let mut strain = Strain::default();
        for i in 0..200 {
            strain.note_motion(i as f64 / 60.0, [0.0; 6], 4.0, 250.0);
        }
        assert_eq!(strain.jerky(3.4), None, "it stands still");
        run(&mut strain, 10.0, 1.0, 250.0);
        run(&mut strain, 11.0, 1.0, 17.0);
        assert_eq!(strain.jerky(12.0), None, "a single hitch");
        run(&mut strain, 20.0, 2.0, 40.0);
        assert!(strain.jerky(22.0).is_some_and(|j| (j.1, j.2) == (30.0, 40.0)));
        assert_eq!(strain.jerky(28.0), None, "it was a while ago");
        run(&mut strain, 30.0, 2.0, 40.0);
        run(&mut strain, 32.0, 0.1, 17.0);
        assert_eq!(strain.jerky(32.1), None, "it is smooth again");
    }
}
