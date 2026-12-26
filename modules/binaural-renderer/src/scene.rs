pub const SAMPLE_RATE_HZ: u32 = 48_000;
pub const MAX_DYNAMIC_OBJECTS: usize = 160;
pub const MAX_BED_CHANNELS: usize = 17;

/// Windows Spatial Audio static bed channel identity (matches Croksor BED_TYPES bitmasks).
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BedChannel {
    FrontLeft = 2,
    FrontRight = 4,
    FrontCenter = 8,
    LowFrequency = 16,
    SideLeft = 32,
    SideRight = 64,
    BackLeft = 128,
    BackRight = 256,
    TopFrontLeft = 512,
    TopFrontRight = 1024,
    TopBackLeft = 2048,
    TopBackRight = 4096,

    FrontLeftOfCenter = 8192,
    FrontRightOfCenter = 16384,
    BackCenter = 32768,
    TopCenter = 65536,
    BottomFrontLeft = 131072,
}

/// Borrowed planar view of one active dynamic 3D object for the current block.
/// Coordinates retain raw Windows ISpatialAudioClient axes [x_right, y_up, z_back] in meters
/// (preserving radius and negative elevation; converted inside `binaural-renderer`).
#[derive(Clone, Copy, Debug)]
pub struct ObjectSlice<'a> {
    pub slot_id: u32,
    pub generation: u64,
    pub raw_xyz_m: [f64; 3],
    /// Multiplier to apply once. Use unity for pre-scaled PCM.
    pub gain: f32,
    pub pcm: &'a [f32],
}

/// Borrowed planar view of one static bed channel (including LFE).
#[derive(Clone, Copy, Debug)]
pub struct BedSlice<'a> {
    pub channel: BedChannel,
    pub pcm: &'a [f32],
}

/// Renderer-agnostic decoded block handed from Croksor `SceneIngest` to `Backend::Binaural`.
pub struct SceneFrame<'a> {
    pub seq: u64,
    pub frames: usize,
    pub discontinuity: bool,
    pub objects: &'a [ObjectSlice<'a>],
    pub beds: &'a [BedSlice<'a>],
    pub lfe: Option<&'a [f32]>,
}

impl BedChannel {
    pub const BED_714: [Self; 12] = [
        Self::FrontLeft,
        Self::FrontRight,
        Self::FrontCenter,
        Self::LowFrequency,
        Self::SideLeft,
        Self::SideRight,
        Self::BackLeft,
        Self::BackRight,
        Self::TopFrontLeft,
        Self::TopFrontRight,
        Self::TopBackLeft,
        Self::TopBackRight,
    ];
    pub fn direction(self) -> [f64; 3] {
        use BedChannel::*;
        let (az, el): (f64, f64) = match self {
            FrontLeft => (30., 0.),
            FrontRight => (-30., 0.),
            FrontCenter | LowFrequency => (0., 0.),
            SideLeft => (90., 0.),
            SideRight => (-90., 0.),
            BackLeft => (135., 0.),
            BackRight => (-135., 0.),
            TopFrontLeft => (45., 45.),
            TopFrontRight => (-45., 45.),
            TopBackLeft => (135., 45.),
            TopBackRight => (-135., 45.),
            FrontLeftOfCenter => (15., 0.),
            FrontRightOfCenter => (-15., 0.),
            BackCenter => (180., 0.),
            TopCenter => (0., 90.),
            BottomFrontLeft => (45., -30.),
        };
        cartesian(az.to_radians(), el.to_radians(), 1.)
    }
}
/// Windows right/up/back to azimuth (left positive), elevation and radius.
pub fn spherical([x, y, z]: [f64; 3]) -> [f64; 3] {
    let h = x.hypot(z);
    [
        if h == 0. { 0. } else { (-x).atan2(-z) },
        y.atan2(h),
        h.hypot(y),
    ]
}
pub fn cartesian(az: f64, el: f64, r: f64) -> [f64; 3] {
    [
        -r * az.sin() * el.cos(),
        r * el.sin(),
        -r * az.cos() * el.cos(),
    ]
}
