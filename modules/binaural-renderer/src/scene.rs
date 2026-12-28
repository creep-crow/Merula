pub const SAMPLE_RATE_HZ: u32 = 48_000;
pub const MAX_DYNAMIC_OBJECTS: usize = 160;
/// 17 native spatial positions and five more WAVEFORMATEXTENSIBLE positions
/// may coexist when a PCM stream is mixed with a spatial capture.
pub const MAX_BED_CHANNELS: usize = 22;
/// Aggregate native HOA input budget, counted in mono planes per block.
/// It is independent of the object slots in the same scene.
pub const MAX_HOA_INPUT_PLANES: usize = crate::MAX_SCENE_OBJECTS;

/// Static bed identity. Bits 1 through 17 match Windows AudioObjectType.
/// StereoLeft and StereoRight (18 and 19) mix into FrontLeft and FrontRight.
/// Bits 20 through 24 are internal identifiers for PCM-only speaker positions.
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

    BottomFrontLeft = 8192,
    BottomFrontRight = 16384,
    BottomBackLeft = 32768,
    BottomBackRight = 65536,
    BackCenter = 131072,

    FrontLeftOfCenter = 1 << 20,
    FrontRightOfCenter = 1 << 21,
    TopCenter = 1 << 22,
    TopFrontCenter = 1 << 23,
    TopBackCenter = 1 << 24,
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

/// Borrowed, pre-decoded world-space AmbiX field for one block.
///
/// Supply (order + 1)² ACN/SN3D planes, from W through at most
/// ACN 24. The first four are pressure, left, up and front. Each plane
/// contains exactly the same number of samples as the accompanying scene.
/// Gain is applied once, before rotation and decoder history. Discrete LFE
/// belongs in the accompanying scene, never in an extra HOA plane.
#[derive(Clone, Copy, Debug)]
pub struct HoaSceneSlice<'a> {
    pub order: u8,
    pub gain: f32,
    pub channels: &'a [&'a [f32]],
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
    pub const BED_714: [Self; 12] = *Self::ALL.first_chunk().unwrap();
    pub const BED_8144: [Self; 17] = *Self::ALL.first_chunk().unwrap();
    pub const ALL: [Self; MAX_BED_CHANNELS] = [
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
        Self::BottomFrontLeft,
        Self::BottomFrontRight,
        Self::BottomBackLeft,
        Self::BottomBackRight,
        Self::BackCenter,
        Self::FrontLeftOfCenter,
        Self::FrontRightOfCenter,
        Self::TopCenter,
        Self::TopFrontCenter,
        Self::TopBackCenter,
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
            TopFrontCenter => (0., 45.),
            TopBackCenter => (180., 45.),
            BottomFrontLeft => (45., -30.),
            BottomFrontRight => (-45., -30.),
            BottomBackLeft => (135., -30.),
            BottomBackRight => (-135., -30.),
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
