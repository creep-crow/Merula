//! Late diffuse return shared across room edits. All four decay envelopes
//! run on the same clock, so a newly selected bank has a complete, warm
//! history. The bank only stores its propagation delay and readout gains.
use crate::SAMPLE_RATE_HZ;
mod bridge;
mod scatter;
mod velvet;

type Lane = [f32; LANES];
type Field = scatter::Field;

// Orthogonal first-order injection for [W, front, left, up] in SN3D.
// Each column has squared norm 4. A unit ray therefore has energy 8
// before Network's 1/sqrt(8) scale. Write X as (X-W) so the front ray
// excites all lines equally even after f32 rounding. The remaining
// columns were selected offline for diffuse coherence and even power.
fn project([w, x, y, z]: [f32; 4]) -> [f32; 8] {
    const MATRIX: [[f32; 3]; 8] = [
        [1.001_425_1, -0.319_799_72, 1.481_782_3],
        [-0.268_813_28, -0.358_499_65, 0.041_986_08],
        [1.119_809_6, 0.068_176_37, 0.019_158_53],
        [0.573_430_54, -1.097_091_1, -0.991_603_14],
        [0.685_550_1, 1.066_275_1, -0.577_810_6],
        [-0.189_515_6, -0.262_818_9, 0.492_558_7],
        [0.896_150_23, -0.236_068_6, -0.491_709_3],
        [0.181_963_28, 1.139_826_4, 0.025_637_34],
    ];
    MATRIX.map(|[a, b, c]| w + (x - w) * a + y * b + z * c)
}

const FS: f32 = SAMPLE_RATE_HZ as f32;
const DECAYS: [f32; 4] = [0.1, 0.2, 0.4, 0.8];
const LANES: usize = DECAYS.len();
const MIXING: usize = crate::direct_path::REFERENCE_DELAY + length(50_000);
const fn length(microseconds: usize) -> usize {
    (microseconds * SAMPLE_RATE_HZ as usize + 500_000) / 1_000_000
}

/// Integrated stereo energy including the scattering bridge at the default
/// room size and decay. The post-mixing portion is calibrated separately to
/// 0.026 using the four frontal unit-impulse norms.
pub(super) const POWER: f32 = 0.049;
const TRIM: Lane = [0.034_452_61, 0.024_006_83, 0.017_075_48, 0.012_178_19];

// The latest wall is bounded by the validated 12 m layout. A read cursor has
// space for over 85 ms, including head-centre and jitter offsets.
const HISTORY: usize = 4096;
const MAX_DECAY: usize = length(800_000);
const RELEASE: usize = length(5_000);

pub(super) struct Readout {
    onset: usize,
    wall: usize,
    scatter: f32,
    duration: usize,
    lane: usize,
    gains: [f32; 2],
}

impl Readout {
    pub(super) fn new(rt60_s: f32, wall_last_frame: usize) -> Self {
        let mixing_frame = (wall_last_frame + bridge::WIDTH).max(MIXING);
        debug_assert!(mixing_frame < HISTORY);
        let lane = usize::from(rt60_s > DECAYS[1]) + usize::from(rt60_s > DECAYS[2]);
        let u = ((rt60_s - DECAYS[lane]) / (DECAYS[lane + 1] - DECAYS[lane])).clamp(0., 1.);
        // Equal injection phases make adjacent decays highly correlated.
        // Interpolate pressure, biasing slightly toward the shorter one:
        // a small amount of slow decay otherwise dominates the -25 dB end
        // of a T20 fit. The overlap of two normalized exponential envelopes
        // one octave apart is 2 sqrt(2) / 3.
        let w = u - 0.68 * u * u * (1. - u);
        let scale = (1. - (2. - 4. * std::f32::consts::SQRT_2 / 3.) * w * (1. - w))
            .sqrt()
            .recip();
        Self {
            onset: mixing_frame,
            wall: wall_last_frame,
            scatter: 0.7 * scale * ((1. - w) * TRIM[lane] + w * TRIM[lane + 1]),
            duration: (rt60_s * FS).round() as usize,
            lane,
            gains: [(1. - w) * scale * TRIM[lane], w * scale * TRIM[lane + 1]],
        }
    }

    #[cfg(test)]
    pub(super) fn working_set_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
    }

    pub(super) fn tail(&self) -> usize {
        self.onset + self.duration
    }

    pub(super) fn mixing_frame(&self) -> usize {
        self.onset
    }

    /// The bridge still spans all ten cells. A fitted transition may end
    /// earlier than the nominal limit only if it fits *after* the last
    /// wall. Large rooms for which that leaves no choice stay unchanged.
    pub(super) fn set_mixing_frame(&mut self, frame: usize) -> bool {
        let first = self.wall + bridge::WIDTH;
        if !(first..=MIXING.max(first)).contains(&frame) {
            return false;
        }
        self.onset = frame;
        true
    }
}

#[derive(Clone, Copy)]
struct Return {
    ears: [Lane; 2],
    silence: u32,
}

impl Return {
    const SILENT: Self = Self {
        ears: [[0.; LANES]; 2],
        silence: (MAX_DECAY + 1) as u32,
    };
}

pub(super) struct Late {
    network: scatter::Network,
    bridge: bridge::Bridge,
    incident: Vec<[f32; 8]>,
    dvn: velvet::Velvet,
    history: Vec<Return>,
    time: usize,
    active: usize,
    silence: usize,
    horizon: usize,
}

impl Late {
    pub(super) fn new() -> Self {
        Self {
            network: scatter::Network::new(),
            bridge: bridge::Bridge::new(),
            incident: vec![[0.; 8]; HISTORY],
            dvn: velvet::Velvet::new(),
            history: vec![Return::SILENT; HISTORY],
            time: 0,
            active: 0,
            silence: MAX_DECAY + 1,
            horizon: MAX_DECAY + HISTORY,
        }
    }

    #[cfg(test)]
    pub(super) fn working_set_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.incident.capacity() * std::mem::size_of::<[f32; 8]>()
            + self.history.capacity() * std::mem::size_of::<Return>()
            + self.network.working_set_bytes()
            + self.dvn.working_set_bytes()
    }

    pub(super) fn reset(&mut self) {
        // Both the FDN and the velvet pickup ignore lags predating active.
        self.network.reset();
        self.time = 0;
        self.active = 0;
        self.silence = MAX_DECAY + 1;
    }

    /// Keep every bank warm through its last audible frame, including the
    /// propagation delay. Once the *longest* active tail has drained, a
    /// future switch to a longer decay must not revive the hidden lanes.
    pub(super) fn set_horizon(&mut self, frames: usize) {
        if self.time != 0 && self.silence >= self.horizon.min(frames) {
            self.reset();
        }
        self.horizon = frames;
    }

    #[inline]
    pub(super) fn push(&mut self, source: [f32; 4]) {
        let silent = source == [0.; 4];
        if self.time != 0 && self.silence >= self.horizon {
            self.reset();
        }
        if self.time == 0 && silent {
            return;
        }
        self.silence = if silent { self.silence + 1 } else { 0 };
        let slot = &mut self.history[self.time & (HISTORY - 1)];
        let sample = project(source);
        self.incident[self.time & (HISTORY - 1)] = sample;
        if self.silence > MAX_DECAY {
            if self.active != 0 {
                self.network.reset();
                self.active = 0;
            }
            *slot = Return::SILENT;
        } else {
            let field = self.network.step(self.active, sample);
            *slot = Return {
                ears: self.dvn.pickup(self.active, sample, field),
                silence: self.silence as u32,
            };
            self.active = self.active.wrapping_add(1);
        }
        self.time = self.time.wrapping_add(1);
    }

    #[inline]
    pub(super) fn sample(&self, read: &Readout) -> [f32; 2] {
        if self.time <= read.wall {
            return [0.; 2];
        }
        self.bridge
            .sample(self.time, &self.history, &self.incident, read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitted_mixing_keeps_the_full_bridge_after_the_last_wall() {
        let mut room = Readout::new(0.25, 796);
        assert_eq!(room.mixing_frame(), 2448);
        assert!(!room.set_mixing_frame(796 + 319));
        assert!(!room.set_mixing_frame(2449));
        assert_eq!(room.mixing_frame(), 2448);
        assert!(room.set_mixing_frame(796 + 320));
        assert_eq!(room.tail(), 796 + 320 + 12_000);
        assert!(room.set_mixing_frame(2448));
        let mut large = Readout::new(0.8, 2600);
        assert_eq!(large.mixing_frame(), 2920);
        for frame in [0, 2448, 2919, 2921, usize::MAX] {
            assert!(!large.set_mixing_frame(frame));
            assert_eq!(large.mixing_frame(), 2920);
        }
    }

    #[test]
    fn all_first_order_components_reach_independent_lines_at_equal_power() {
        let columns: [_; 4] = std::array::from_fn(|i| {
            let mut basis = [0.; 4];
            basis[i] = 1.;
            project(basis)
        });
        for (i, a) in columns.iter().enumerate() {
            for (j, b) in columns.iter().enumerate() {
                let dot: f64 = a
                    .iter()
                    .zip(b)
                    .map(|(&x, &y)| f64::from(x) * f64::from(y))
                    .sum();
                let expected = if i == j { 4. } else { 0. };
                assert!((dot - expected).abs() < 1e-6, "columns {i},{j}: {dot}");
            }
        }
        assert_eq!(project([1., 1., 0., 0.]), [1.; 8]);
    }

    #[test]
    fn an_overlapping_onset_never_fades_an_older_return() {
        let mut a = Late::new();
        let mut b = Late::new();
        let mut mixed = Late::new();
        let read = Readout::new(0.28, 796);
        // The second field arrives while the first passes its mixing point.
        // Compare the rendered pressure with two independent clocks.
        for t in 0..12_000 {
            let x = if t == 0 { [1., 1., 0., 0.] } else { [0.; 4] };
            let y = if t == 1472 {
                [-0.7, 0., -0.7, 0.]
            } else {
                [0.; 4]
            };
            a.push(x);
            b.push(y);
            mixed.push(std::array::from_fn(|i| x[i] + y[i]));
            let (p, q, combined) = (a.sample(&read), b.sample(&read), mixed.sample(&read));
            for ear in 0..2 {
                assert!((p[ear] + q[ear] - combined[ear]).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn extending_the_decay_cannot_replay_a_fully_drained_event() {
        let short = Readout::new(0.1, 796);
        let long = Readout::new(0.8, 2600);
        for remain in [0, 1, 3200] {
            let mut stream = Late::new();
            stream.set_horizon(short.tail());
            stream.push([1., 1., 0., 0.]);
            for _ in 0..short.tail() {
                stream.push([0.; 4]);
            }
            assert_ne!(stream.sample(&short), [0.; 2]);
            for _ in 0..remain {
                stream.push([0.; 4]);
                assert_eq!(stream.sample(&short), [0.; 2]);
            }
            stream.set_horizon(long.tail());
            let mut fresh = Late::new();
            for j in 0..8500 {
                let x = if j == 10 { 0.01 } else { 0. };
                stream.push([x, x, 0., 0.]);
                fresh.push([x, x, 0., 0.]);
                assert_eq!(stream.sample(&long), fresh.sample(&long));
            }
        }
    }

    #[test]
    fn decay_edits_read_warm_history_and_reset_clears_every_lag() {
        let mut late = Late::new();
        let r = Readout::new(0.8, 2600);
        let q = Readout::new(0.1, 796);
        let mut fresh = Late::new();
        for t in 0..12000 {
            let x = if t == 0 { 1. } else { 0. };
            late.push([x, x, 0., 0.]);
            fresh.push([x, x, 0., 0.]);
            if t < 6500 {
                let _ = late.sample(&q);
            } else {
                assert_eq!(late.sample(&r), fresh.sample(&r));
            }
        }
        assert_ne!(late.sample(&r), [0.; 2]);
        late.reset();
        let mut empty = Late::new();
        for t in 0..r.tail() + 2 {
            let x = if t == 31 { 1. } else { 0. };
            late.push([x, x, 0., 0.]);
            empty.push([x, x, 0., 0.]);
            for read in [&r, &q] {
                assert_eq!(late.sample(read), empty.sample(read));
            }
        }
    }
}
