//! Typed visualization configuration (#119, first cut).
//!
//! Only settings the v1 renderer actually supports -- no free-form
//! client-defined profiles (#120 explicitly warns against unbounded
//! client-driven render work). Every field here is part of the render
//! variant identity once that lands in M5: changing any of them must
//! produce a new render ID.

use serde::{Deserialize, Serialize};

use super::colormap::Colormap;

// The doc comments on these types and their variants are the public
// description of a render profile in the HTTP API (#183); the reasoning
// behind them is in `//` comments.

/// How a tile combines the samples a pixel covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub enum ResamplingMethod {
    /// The mean of the samples, weighted by how much of each the pixel
    /// covers.
    // Area-weighted mean over source-pixel footprints (#118).
    // Nearest-neighbor is deliberately excluded per the issue's own
    // guidance for this data.
    Mean,
    /// The largest sample.
    // For a profile that reads *signed* amplitude asymmetrically (see
    // `AmplitudeTransform::Positive`), the mean is the wrong reducer: radar
    // traces oscillate about zero, so averaging a large footprint cancels
    // them toward zero and the asymmetric stretch then clips the result to
    // black. Identical to `Mean` at a 1:1 footprint. See
    // `resample::resample` for the full rationale.
    //
    // Superseded by `LanczosRectified` for `positive` (biases every
    // footprint upward into speckle, which the rectified windowed-sinc
    // filter does not); not currently used by any built-in profile, kept as
    // a documented option.
    Peak,
    /// A windowed-sinc (Lanczos-3) filter of the samples.
    // The principled anti-aliasing choice: `Mean` is a box filter and
    // blurs, `Peak` is an order statistic that biases every footprint
    // upward and turns noise into speckle, while this preserves the shape
    // of the signal around a feature rather than only its average or its
    // maximum. Also reduces to an identity at an aligned 1:1 footprint,
    // where the kernel taps land on integers and `sinc` is zero at all of
    // them but the centre.
    //
    // Plain (unrectified) Lanczos is still a *linear* filter, so on signed
    // oscillating amplitude it cancels toward zero exactly the way `Mean`
    // does -- measured, not assumed: `positive` overviews under this came
    // out nearly black. Not currently used by any built-in profile as a
    // result; kept as a documented option for a profile whose amplitude is
    // not signed and asymmetric.
    Lanczos,
    /// `Lanczos` of the samples' magnitudes, which keeps signed traces from
    /// averaging out; for profiles that do not show the sign.
    // Removes the cancellation plain `Lanczos` suffers on signed
    // oscillating traces while keeping proper anti-aliasing, which `Peak`
    // (an order statistic that biases every footprint upward into speckle)
    // does not provide. Compared against both on real data (see
    // `PHASE1_LOG.md`) and read best of the three; used by
    // `RenderProfile::positive_profile` and `RenderProfile::abslog_profile`.
    //
    // Safe for any profile whose display value is already sign-agnostic
    // (`positive`'s asymmetric stretch, `abslog`'s `log10|amplitude|`).
    // For a plain signed-linear profile it would change what the image
    // means rather than just how it is anti-aliased.
    LanczosRectified,
}

/// How images are encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub enum ImageFormat {
    /// JPEG, at a quality from 1 to 100.
    // Chosen over WebP for v1: `image` 0.25's WebP encoder (`image-webp`
    // 0.2.4) is lossless-only in every released version: its own README
    // states "only supports lossless encoding", and its `EncoderParams` has
    // no `use_lossy` field. JPEG needs no new dependency -- `image` 0.24
    // already encodes it.
    Jpeg { quality: u8 },
    /// PNG, losslessly.
    Png,
}

impl ImageFormat {
    pub fn content_type(&self) -> &'static str {
        match self {
            ImageFormat::Jpeg { .. } => "image/jpeg",
            ImageFormat::Png => "image/png",
        }
    }
}

/// How a value is mapped before it is stretched between the limits.
// Raw amplitude is mapped into the domain that limits and normalization
// operate in, both for percentile estimation (`stats.rs`) and for the pixel
// value that actually gets normalized (`colormap.rs`).
//
// `AbsLog` uses the same domain (`log10|x|`) for both purposes. `Positive`
// does not: PFA_website's `normalize()` estimates percentile bounds from
// `|x|` but stretches the *signed* value against those bounds, which is
// what pushes negative returns toward black while favoring positive ones.
// That asymmetry is why `Positive` needs its own variant rather than
// reusing a single "domain" transform for both stats and display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub enum AmplitudeTransform {
    /// Amplitude as it is.
    Linear,
    /// `log10(|amplitude|)`.
    // Matching svalbard_radar's "Absolute" display mode.
    AbsLog,
    /// Percentile limits estimated from `|amplitude|`, against which the
    /// signed amplitude is stretched: negative returns go dark, positive
    /// ones bright.
    // PFA_website's (mis-named there) "abslog" stretch.
    Positive,
}

/// What is done to each sample before anything is resampled.
// Distinct from `AmplitudeTransform`, which maps the already-resampled
// value to the display domain afterwards. Order matters.
//
// The motivating case is `siglog`: the processing step compresses each
// sample before anything averages traces, so `mean(siglog(raw))` stays
// meaningful at every scale. Folding the compression into the display
// transform instead would leave it until *after* resampling, i.e.
// `siglog(mean(raw))`, and the footprint mean of oscillating signed data
// collapses toward zero, which the log then truncates to a flat overview.
// Doing it here reproduces the processing order at render time and needs
// no special resampler.
//
// Pointwise and `NaN`-preserving, so it can be applied to a read window or
// an overview band without affecting banding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub enum SourceTransform {
    /// The sample unchanged.
    #[default]
    None,
    /// The `siglog` processing step, at the profile's
    /// `siglog_minval_log10`: `(log10(|amplitude|) - strength)`, at least
    /// zero, with the amplitude's sign.
    // The sign-corrected log transform `siglog` processing step
    // applies, defaulting to `crate::processing::steps::siglog::DEFAULT_SIGLOG_MINVAL_LOG10`.
    SigLog,
    /// `SigLog` at a strength set from each radargram's noise floor:
    /// `log10(noise) + siglog_noise_offset`, as the `adaptive_siglog`
    /// processing step does.
    // #254. The strength depends on the data, so a profile carrying this
    // cannot be rendered as-is. The render entry points estimate the noise
    // floor once per radargram, next to the percentile limits, and
    // `RenderProfile::pin_siglog_strength` turns it into a fixed `SigLog`
    // profile that the renderer and the limit estimate share.
    AdaptiveSigLog,
}

/// The amplitudes that map to the two ends of the scale.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub enum AmplitudeLimits {
    /// Fixed amplitudes, in the transformed domain.
    Explicit { min: f32, max: f32 },
    /// Quantiles of the radargram's amplitude, between 0 and 1, estimated
    /// once per radargram from a sample of it.
    // Estimated once per revision+profile via sampled percentiles (#119),
    // then reused for every chunk -- never estimated independently per
    // chunk, which would make adjacent chunks normalize differently and
    // produce visible seams.
    Percentile { low: f32, high: f32 },
}

/// Which vertical arrangement of the radargram a render draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub enum DatasetView {
    /// Time or depth downwards, as recorded.
    Standard,
    /// Corrected for topography: each row is one elevation.
    // A render-time-only vertical topographic correction (#168): traces are
    // sheared so a given output row is one elevation everywhere, resolved
    // from the `elevation`/`depth` axes into a
    // `crate::render::topo::TopoGeometry` and applied by
    // `crate::render::topo::TopoSource`. Never precomputed or stored, and
    // never the coordinate space an interpretation is saved in -- distinct
    // from `correct_topography`'s `data_topocorr`, which writes a
    // NetCDF product. The catalog's own index overviews stay `Standard`;
    // only the viewer offers this.
    Topographic,
}

/// What every personal render profile's name starts with, and so what no
/// built-in or project profile's may (#183). A personal profile and a
/// shared one can then never have the same name, whoever made which first.
pub const PERSONAL_PROFILE_PREFIX: &str = "personal-";

/// Largest [`RenderProfile::contrast`] [`RenderProfile::validate`] accepts.
/// Already far past anything useful: at 10 the stretch saturates all but
/// the middle tenth of the limit window.
const MAX_CONTRAST: f32 = 10.0;

/// Largest magnitude [`RenderProfile::validate`] accepts for either siglog
/// field, in log10 units: twenty decades either way of any amplitude scale
/// a radargram is stored in.
const MAX_SIGLOG_LOG10: f32 = 20.0;

/// Serde default for [`RenderProfile::siglog_minval_log10`]: the shared
/// `siglog` step default.
fn default_siglog_minval_log10() -> f32 {
    crate::processing::steps::siglog::DEFAULT_SIGLOG_MINVAL_LOG10
}

/// Serde default for [`RenderProfile::siglog_noise_offset`]: the shared
/// `adaptive_siglog` step default.
fn default_siglog_noise_offset() -> f32 {
    crate::processing::steps::siglog::DEFAULT_ADAPTIVE_SIGLOG_OFFSET
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "server", derive(utoipa::ToSchema))]
pub struct RenderProfile {
    // The doc comments on these fields are the public description of a
    // render profile in the HTTP API (#183); rationale is in `//` comments.
    // Fields with a serde default are still `required` in the schema: the
    // server always sends them, and a client reading one should not have to
    // treat it as missing. A request may still leave them out.
    /// What the profile is called.
    pub name: String,
    /// Which vertical arrangement of the radargram it draws.
    pub view: DatasetView,
    /// Applied to each sample before anything is resampled. Unset is
    /// `None`.
    // `#[serde(default)]` so profile files written before this field
    // existed keep loading.
    #[cfg_attr(feature = "server", schema(required = true))]
    #[serde(default)]
    pub source_transform: SourceTransform,
    /// The strength of a `SigLog` source transform: the log10 magnitude
    /// below which samples truncate to zero. Only for `SigLog`; unset is
    /// the `siglog` processing step's default.
    // The same default the `siglog` processing step uses
    // (`crate::processing::steps::siglog::DEFAULT_SIGLOG_MINVAL_LOG10`), so a profile
    // reproduces the step without stating a strength. A profile can
    // override it for its data's scale. `#[serde(default = ...)]` so
    // profile files written before the field existed keep loading at the
    // default strength.
    #[cfg_attr(feature = "server", schema(required = true))]
    #[serde(default = "default_siglog_minval_log10")]
    pub siglog_minval_log10: f32,
    /// The offset of an `AdaptiveSigLog` source transform from the
    /// radargram's noise floor, in log10 units: the strength is
    /// `log10(noise) + offset`. Only for `AdaptiveSigLog`; unset is the
    /// `adaptive_siglog` processing step's default.
    // `crate::processing::steps::siglog::DEFAULT_ADAPTIVE_SIGLOG_OFFSET`, the
    // grayscale profiles' value; `siglog-seismic` overrides it with
    // `DIVERGING_ADAPTIVE_SIGLOG_OFFSET`. `#[serde(default = ...)]` so
    // profile files written before the field existed keep loading.
    #[cfg_attr(feature = "server", schema(required = true))]
    #[serde(default = "default_siglog_noise_offset")]
    pub siglog_noise_offset: f32,
    /// How a resampled value is mapped before it is stretched between the
    /// limits.
    pub transform: AmplitudeTransform,
    /// The amplitudes that map to the two ends of the scale.
    pub limits: AmplitudeLimits,
    /// How samples are combined where a pixel covers several (tiles only;
    /// overviews and figures average colours).
    pub resampling: ResamplingMethod,
    /// How images are encoded.
    pub format: ImageFormat,
    /// Multiplies the stretched value, after `black_level` is subtracted.
    /// `1` leaves the stretch between the limits as it is.
    pub contrast: f32,
    /// Subtracted from the stretched value (0 to 1) before `contrast`. `0`
    /// leaves the stretch as it is.
    pub black_level: f32,
    /// A colour scale. Unset is grey, from black at the low limit to white
    /// at the high one.
    // `None` renders through the original single-channel path,
    // byte-identical to before #246 added the field; `Some` maps the
    // normalized byte through the colormap's 256-entry RGB LUT.
    // `#[serde(default)]` so profile files written before the field
    // existed keep loading, and omitting it can only mean "grayscale".
    #[cfg_attr(feature = "server", schema(required = true))]
    #[serde(default)]
    pub colormap: Option<Colormap>,
    /// Make the limits symmetric about zero, `(-max, max)` with the larger
    /// of the two magnitudes, so that a diverging colour scale's middle is
    /// zero amplitude. Unset is `false`.
    // See `super::colormap::resolve_limits` for why this composes with
    // both limit kinds. `false` for every grayscale profile, which is also
    // what a file without the field means.
    #[cfg_attr(feature = "server", schema(required = true))]
    #[serde(default)]
    pub symmetric_limits: bool,
    /// Samples left out at the top of every trace when estimating
    /// percentile limits, to keep the direct wave out of the estimate.
    // `stats.rs` reads it. `0` (the default profile's value) samples whole
    // traces, unchanged from before this field existed.
    pub stats_skip_first_samples: usize,
    /// The colour, as `[red, green, blue]` from 0 to 255, of a tile or
    /// overview pixel with no data under it. Unset is mid-grey. Figures
    /// leave such pixels transparent instead.
    // #183. A grey profile with a colour here renders as RGB; see
    // `Self::rgb_lut`. Figures leave it transparent so their background
    // shows through.
    #[cfg_attr(feature = "server", schema(required = true))]
    #[serde(default)]
    pub nodata_color: Option<[u8; 3]>,
}

impl RenderProfile {
    /// `default`: 1-99% quantile, linear amplitude.
    pub fn default_profile() -> Self {
        Self {
            name: "default".to_string(),
            view: DatasetView::Standard,
            source_transform: SourceTransform::None,
            siglog_minval_log10: default_siglog_minval_log10(),
            siglog_noise_offset: default_siglog_noise_offset(),
            transform: AmplitudeTransform::Linear,
            limits: AmplitudeLimits::Percentile {
                low: 0.01,
                high: 0.99,
            },
            resampling: ResamplingMethod::Mean,
            format: ImageFormat::Jpeg { quality: 85 },
            contrast: 1.0,
            black_level: 0.0,
            colormap: None,
            symmetric_limits: false,
            stats_skip_first_samples: 0,
            nodata_color: None,
        }
    }

    /// `abslog`: `log10|amplitude|`, same percentile window as default.
    pub fn abslog_profile() -> Self {
        Self {
            name: "abslog".to_string(),
            transform: AmplitudeTransform::AbsLog,
            // Unlike `default`, rectifying before filtering doesn't change
            // what this profile's image means: its display value is
            // already `log10|amplitude|`, sign-agnostic by construction.
            // Compared against Mean/Peak/Lanczos on real data and read
            // best of the four.
            resampling: ResamplingMethod::LanczosRectified,
            ..Self::default_profile()
        }
    }

    /// `positive`: PFA_website's asymmetric stretch (mis-named "abslog"
    /// there, and not a log transform at all -- see `AmplitudeTransform`).
    /// Biases the display heavily toward positive returns, clipping
    /// negative ones toward black; deliberately not the default, useful in
    /// specific cases rather than as a general-purpose view.
    pub fn positive_profile() -> Self {
        Self {
            name: "positive".to_string(),
            transform: AmplitudeTransform::Positive,
            contrast: 0.9,
            black_level: 0.1,
            // Excludes the direct-wave band (the source wavelet's own very
            // high amplitude near the top of the radargram) from the
            // percentile estimate, matching PFA_website's
            // `normalize()`, which skips the first 50 sample rows.
            stats_skip_first_samples: 50,
            // Settled after comparing Peak, Lanczos and LanczosRectified
            // against real data (see PHASE1_LOG.md): plain `Mean` or
            // `Lanczos` cancel signed, oscillating amplitude toward zero
            // over a downsampled footprint, which this profile's black
            // level then clips to black -- the reason `positive` overviews
            // once rendered almost entirely dark. `Peak` fixed that but
            // biases every footprint upward into speckle. `LanczosRectified`
            // (filtering `|amplitude|`) removes the cancellation while
            // keeping proper anti-aliasing, and read best of the three on
            // real data.
            resampling: ResamplingMethod::LanczosRectified,
            ..Self::default_profile()
        }
    }

    /// `light`: `log10|amplitude|` as dark on near-white, for overviews.
    ///
    /// What the profiles that go grey at overview size are drawn with
    /// there ([`Self::overview_name`]). Rectifying before filtering keeps an
    /// echo visible when a hundred traces share a pixel, and the wide lower
    /// tail leaves everything but the echoes light. The first samples are
    /// left out of the limits because the direct wave would otherwise set
    /// the dark end.
    pub fn light_profile() -> Self {
        Self {
            name: "light".to_string(),
            transform: AmplitudeTransform::AbsLog,
            limits: AmplitudeLimits::Percentile {
                low: 0.5,
                high: 0.998,
            },
            resampling: ResamplingMethod::LanczosRectified,
            colormap: Some(Colormap::light()),
            stats_skip_first_samples: 60,
            ..Self::default_profile()
        }
    }

    /// The built-in profile an overview is drawn with when the built-in
    /// `name` is chosen for the viewer. `None` for a name that is not a
    /// built-in's.
    ///
    /// A signed, grey profile that averages its samples has nothing left at
    /// overview size: a pixel covers many cycles, whose mean is mid-grey.
    /// Those four become `light`; the rest draw their own.
    pub fn overview_name(name: &str) -> Option<&'static str> {
        Some(match name {
            "default" | "siglog-default" | "high-contrast" | "siglog-high-contrast" | "light" => {
                "light"
            }
            "positive" => "positive",
            "siglog-positive" => "siglog-positive",
            "abslog" => "abslog",
            "seismic" => "seismic",
            "siglog-seismic" => "siglog-seismic",
            _ => return None,
        })
    }

    /// `high-contrast`: 5-95% quantile, linear amplitude.
    pub fn high_contrast_profile() -> Self {
        Self {
            name: "high-contrast".to_string(),
            limits: AmplitudeLimits::Percentile {
                low: 0.05,
                high: 0.95,
            },
            ..Self::default_profile()
        }
    }

    /// `siglog-default`: the `default` profile with the `adaptive_siglog`
    /// source preprocessing step in front of it, at the default offset
    /// from the noise floor. The siglog version of a plain linear
    /// radargram.
    ///
    /// The compression is a [`SourceTransform`], applied to every sample
    /// *before* resampling, exactly as the processing step is. That is the
    /// whole point: `Mean` then computes `mean(siglog(raw))`, which stays
    /// meaningful at overview scale, whereas leaving the compression to a
    /// post-resample display transform would compute `siglog(mean(raw))`
    /// and flatten the overview (a downsampled footprint of oscillating
    /// signed data averages toward zero, which the log then truncates).
    ///
    /// Resampling is inherited from `default` (`Mean`) rather than set
    /// here: every `siglog-*` is exactly its base profile plus the source
    /// step, so it uses whatever reducer the base profile already settled
    /// on.
    pub fn siglog_default_profile() -> Self {
        Self {
            name: "siglog-default".to_string(),
            source_transform: SourceTransform::AdaptiveSigLog,
            ..Self::default_profile()
        }
    }

    /// `siglog-positive`: the `positive` profile with the `siglog` source
    /// preprocessing step in front of it.
    ///
    /// The display transform stays [`AmplitudeTransform::Positive`], so
    /// limits are estimated from `|siglog(raw)|` and the *signed* siglog
    /// value is stretched against them -- the faithful "positive view of
    /// siglog". Resampling is inherited from `positive`
    /// ([`ResamplingMethod::LanczosRectified`]), and that is load-bearing:
    /// `positive` displays the *rectified* envelope, so filtering
    /// `|siglog(raw)|` is the right reducer and exactly reproduces "run the
    /// `siglog` step, then render with `positive`". Using `Mean` here would
    /// average the signed siglog values back toward zero, and `Positive`'s
    /// black level would clip that to an almost entirely black overview.
    pub fn siglog_positive_profile() -> Self {
        Self {
            name: "siglog-positive".to_string(),
            source_transform: SourceTransform::AdaptiveSigLog,
            ..Self::positive_profile()
        }
    }

    /// `siglog-high-contrast`: the `high-contrast` profile's 5-95%
    /// quantile with the `siglog` source preprocessing step in front of it.
    pub fn siglog_high_contrast_profile() -> Self {
        Self {
            name: "siglog-high-contrast".to_string(),
            source_transform: SourceTransform::AdaptiveSigLog,
            ..Self::high_contrast_profile()
        }
    }

    /// `seismic`: the diverging blue--white--red ramp, for signed
    /// amplitude. The white midpoint is only meaningful at zero
    /// amplitude, so `symmetric_limits` forces it there.
    ///
    /// Three couplings exist so the *sign* reaching the colormap is the
    /// sign of the data, and none is inherited by accident:
    ///
    /// - Resampling stays [`ResamplingMethod::Mean`] (the `default`
    ///   profile's). `LanczosRectified`, which `positive` uses, filters
    ///   `|amplitude|` and destroys the sign the ramp is meant to show.
    ///   `Mean` averages amplitude before colormapping, so `+` and `-`
    ///   average toward zero -- correctly white -- rather than blending
    ///   into purple.
    /// - `transform` is [`AmplitudeTransform::Linear`], not `AbsLog` or
    ///   `Positive`, both of which have already discarded or folded the
    ///   sign.
    /// - `contrast` and `black_level` stay neutral (1.0 / 0.0);
    ///   `black_level` shifts the normalized value and would walk the
    ///   white point off centre.
    pub fn seismic_profile() -> Self {
        Self {
            name: "seismic".to_string(),
            colormap: Some(Colormap::seismic()),
            symmetric_limits: true,
            ..Self::default_profile()
        }
    }

    /// `siglog-seismic`: the `seismic` ramp on `siglog`-compressed
    /// source. The pairing is not a box-ticking variant: `siglog`
    /// compresses magnitude while *preserving* sign, which is precisely
    /// what the diverging ramp needs, so weak and strong returns on both
    /// sides of zero stay on their own side of the white midpoint.
    /// Resampling is inherited from `seismic` (`Mean`), as
    /// `siglog-default` inherits from `default`.
    ///
    /// **Its own offset from the noise floor, not the grayscale one.** A
    /// grayscale `siglog-*` view reads fine with a strength far below the
    /// noise because it shows noise as neutral texture, but a diverging
    /// ramp encodes magnitude as distance from white, so any noise left
    /// above the truncation fills the image with saturated red/blue
    /// speckle and leaves no white at all. Widening the limits does not
    /// help: it rescales noise and signal alike. The strength therefore
    /// sits just below the noise floor
    /// ([`crate::processing::steps::siglog::DIVERGING_ADAPTIVE_SIGLOG_OFFSET`]),
    /// adaptively, because the fixed strength 1 this profile first used
    /// suited one radargram's amplitude scale and not the next (#251,
    /// #254).
    pub fn siglog_seismic_profile() -> Self {
        Self {
            name: "siglog-seismic".to_string(),
            source_transform: SourceTransform::AdaptiveSigLog,
            siglog_noise_offset: crate::processing::steps::siglog::DIVERGING_ADAPTIVE_SIGLOG_OFFSET,
            ..Self::seismic_profile()
        }
    }

    /// The server-defined profiles (#121's dropdown; #246 added the
    /// colormapped pair).
    ///
    /// Each `siglog-*` sits next to the profile it is the log view of.
    /// There is deliberately no `siglog-abslog` (#182): `abslog` is
    /// already a log transform, so the siglog view of it would be a log
    /// of a log, not a distinct useful picture.
    pub fn built_in_profiles() -> Vec<Self> {
        vec![
            Self::default_profile(),
            Self::siglog_default_profile(),
            Self::positive_profile(),
            Self::siglog_positive_profile(),
            Self::high_contrast_profile(),
            Self::siglog_high_contrast_profile(),
            Self::abslog_profile(),
            Self::light_profile(),
            Self::seismic_profile(),
            Self::siglog_seismic_profile(),
        ]
    }

    pub fn by_name(name: &str) -> Option<Self> {
        Self::built_in_profiles()
            .into_iter()
            .find(|p| p.name == name)
    }

    /// Resolve what a user typed after `--render-profile`: either the name
    /// of a built-in profile, or a path to a TOML file describing one.
    ///
    /// The two are told apart by *looking at the filesystem*, not by
    /// pattern-matching the string. A name that happens to contain a dot
    /// or a slash is not automatically a path, and a file called `default`
    /// in the working directory does not shadow the built-in of that name
    /// -- built-ins win, so a project cannot silently change what
    /// `--render-profile default` means by adding a file.
    ///
    /// Anything that is neither is an error naming both possibilities,
    /// since "no such profile" and "no such file" are the same mistake
    /// from the user's side and they will not know which one they made.
    pub fn resolve(spec: &str) -> Result<Self, String> {
        if let Some(profile) = Self::by_name(spec) {
            return Ok(profile);
        }
        let path = std::path::Path::new(spec);
        if path.is_file() {
            return Self::from_toml_file(path);
        }
        let names: Vec<String> = Self::built_in_profiles()
            .into_iter()
            .map(|p| p.name)
            .collect();
        Err(format!(
            "'{spec}' is neither a built-in render profile ({}) nor a readable file.",
            names.join(", ")
        ))
    }

    /// Read a profile from a TOML file.
    ///
    /// Every field is required except `source_transform`, `colormap`,
    /// `symmetric_limits`, `siglog_minval_log10` and `siglog_noise_offset`,
    /// which `#[serde(default)]` so profile files written before each field
    /// existed keep loading unchanged; omitting them can only mean "no
    /// source preprocessing", "grayscale", "asymmetric" and the shared
    /// siglog defaults, which is what those files did; `nodata_color`
    /// likewise defaults to the pad grey. The parsed profile is checked by
    /// [`Self::validate`].
    /// Profiles that inherit from a built-in and override a field or two
    /// are the obvious next step and deliberately not guessed at here -- whether
    /// that is a `base = "default"` key, a separate
    /// `--render-profile-override`, or a broader set of serde defaults
    /// changes what a file means, and getting it wrong later would
    /// silently re-interpret files people had already written.
    pub fn from_toml_file(path: &std::path::Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("Could not read render profile {}: {e}", path.display()))?;
        let profile: Self = toml::from_str(&text)
            .map_err(|e| format!("Could not parse render profile {}: {e}", path.display()))?;
        profile
            .validate()
            .map_err(|e| format!("Could not use render profile {}: {e}", path.display()))?;
        Ok(profile)
    }

    /// Check what the types cannot express, for a profile that did not come
    /// from [`Self::built_in_profiles`]: a TOML file, or a project's profile
    /// sent over HTTP (#183). The built-ins are constructed valid.
    ///
    /// Rejected rather than clamped, because each of these would otherwise
    /// render something other than what the profile says, or nothing at
    /// all, without a word: a NaN limit normalizes every pixel to NaN, a
    /// colormap without stops panics in its LUT, and a siglog field without
    /// its transform does nothing.
    ///
    /// The ranges are generous on purpose. They exist to refuse values that
    /// cannot be meant (a contrast of 1e9, a percentile window of 0.5-0.5),
    /// not to second-guess a choice; an odd-looking picture is for the
    /// person tuning the profile to judge.
    pub fn validate(&self) -> Result<(), String> {
        // The colormap is the one part of a profile with structural
        // invariants, so a malformed one is rejected here rather than
        // panicking in the render path.
        if let Some(colormap) = &self.colormap {
            colormap.validate()?;
        }
        match self.limits {
            AmplitudeLimits::Percentile { low, high } => {
                if !(low.is_finite() && high.is_finite() && 0.0 <= low && low < high && high <= 1.0)
                {
                    return Err(format!(
                        "the percentile limits must satisfy 0 <= low < high <= 1, \
                         not low = {low}, high = {high}"
                    ));
                }
            }
            AmplitudeLimits::Explicit { min, max } => {
                if !(min.is_finite() && max.is_finite() && min < max) {
                    return Err(format!(
                        "the explicit limits must be finite with min < max, \
                         not min = {min}, max = {max}"
                    ));
                }
            }
        }
        if !(self.contrast.is_finite() && self.contrast > 0.0 && self.contrast <= MAX_CONTRAST) {
            return Err(format!(
                "contrast must be above 0 and at most {MAX_CONTRAST}, not {}",
                self.contrast
            ));
        }
        if !(self.black_level.is_finite() && (-1.0..1.0).contains(&self.black_level)) {
            return Err(format!(
                "black_level must be at least -1 and below 1, not {}",
                self.black_level
            ));
        }
        if let ImageFormat::Jpeg { quality } = self.format {
            if !(1..=100).contains(&quality) {
                return Err(format!("JPEG quality must be 1 to 100, not {quality}"));
            }
        }
        if !(self.siglog_minval_log10.is_finite()
            && self.siglog_minval_log10.abs() <= MAX_SIGLOG_LOG10)
        {
            return Err(format!(
                "siglog_minval_log10 must be between -{MAX_SIGLOG_LOG10} and \
                 {MAX_SIGLOG_LOG10}, not {}",
                self.siglog_minval_log10
            ));
        }
        if !(self.siglog_noise_offset.is_finite()
            && self.siglog_noise_offset.abs() <= MAX_SIGLOG_LOG10)
        {
            return Err(format!(
                "siglog_noise_offset must be between -{MAX_SIGLOG_LOG10} and \
                 {MAX_SIGLOG_LOG10}, not {}",
                self.siglog_noise_offset
            ));
        }
        // The strength is inert without the transform it is the strength
        // *of*, so a file setting one and not the other renders at no
        // compression and says nothing. Two fields that must agree is the
        // cost of keeping `source_transform = "SigLog"` parsing as it
        // always has; refusing the disagreement is what stops that cost
        // being paid silently by whoever wrote the file.
        // The same holds for the adaptive offset, and each of the two
        // fields belongs to exactly one of the two siglog transforms.
        if self.source_transform != SourceTransform::SigLog
            && self.siglog_minval_log10 != default_siglog_minval_log10()
        {
            return Err(format!(
                "siglog_minval_log10 is set to {} but source_transform is not SigLog, \
                 so the strength would do nothing.",
                self.siglog_minval_log10
            ));
        }
        if self.source_transform != SourceTransform::AdaptiveSigLog
            && self.siglog_noise_offset != default_siglog_noise_offset()
        {
            return Err(format!(
                "siglog_noise_offset is set to {} but source_transform is not \
                 AdaptiveSigLog, so the offset would do nothing.",
                self.siglog_noise_offset
            ));
        }
        Ok(())
    }

    /// Whether this is someone's personal profile (#183), by its name.
    pub fn is_personal(&self) -> bool {
        self.name.starts_with(PERSONAL_PROFILE_PREFIX)
    }

    /// The 256-entry LUT an RGB render maps the normalized byte through,
    /// or `None` for the single-channel grey path.
    ///
    /// A grey profile goes RGB only when it has a [`nodata_color`]
    /// (#183): the pad must be that colour, which one channel cannot hold.
    /// Its LUT is then the identity grey ramp, so its data pixels are the
    /// same greys the single-channel path gives.
    ///
    /// [`nodata_color`]: Self::nodata_color
    pub fn rgb_lut(&self) -> Option<[[u8; 3]; 256]> {
        match (&self.colormap, self.nodata_color) {
            (Some(colormap), _) => Some(colormap.lut()),
            (None, Some(_)) => Some(std::array::from_fn(|i| [i as u8; 3])),
            (None, None) => None,
        }
    }

    /// A stable string identifying everything about this profile that
    /// affects rendered pixels, for folding into the render variant ID
    /// (M5). Deliberately excludes nothing display-affecting and includes
    /// nothing identity-affecting (e.g. no display name).
    ///
    /// The colormap and symmetric-limit fields are appended only when
    /// set, so every grayscale profile's fragment stays byte-identical to
    /// what it was before #246 and no cached render is mass-invalidated.
    ///
    /// The siglog strength is appended for every `SigLog` profile,
    /// default included, so a change to
    /// [`crate::processing::steps::siglog::DEFAULT_SIGLOG_MINVAL_LOG10`] re-keys those
    /// profiles rather than serving renders of the old strength from
    /// cache. Grayscale profiles still carry no siglog fragment.
    pub fn cache_key_fragment(&self) -> String {
        let limits = match self.limits {
            AmplitudeLimits::Explicit { min, max } => format!("explicit:{min}:{max}"),
            AmplitudeLimits::Percentile { low, high } => format!("pct:{low}:{high}"),
        };
        let format = match self.format {
            ImageFormat::Jpeg { quality } => format!("jpeg:{quality}"),
            ImageFormat::Png => "png".to_string(),
        };
        let mut fragment = format!(
            "{:?}|{:?}|{:?}|{}|{:?}|{}|{}|{}|{}",
            self.view,
            self.source_transform,
            self.transform,
            limits,
            self.resampling,
            format,
            self.contrast,
            self.black_level,
            self.stats_skip_first_samples
        );
        if let Some(colormap) = &self.colormap {
            fragment.push('|');
            fragment.push_str(&colormap.cache_key_fragment());
        }
        if self.symmetric_limits {
            fragment.push_str("|sym");
        }
        match self.source_transform {
            SourceTransform::None => {}
            SourceTransform::SigLog => {
                fragment.push_str(&format!("|siglog:{}", self.siglog_minval_log10));
            }
            // The strength this resolves to is a function of the revision's
            // data, which the render variant ID already keys on, so the
            // offset is all that identifies the pixels.
            SourceTransform::AdaptiveSigLog => {
                fragment.push_str(&format!("|siglog-adaptive:{}", self.siglog_noise_offset));
            }
        }
        // Last and only when set, on the same terms as the colormap: every
        // profile without one keeps the fragment it had before #183.
        if let Some([r, g, b]) = self.nodata_color {
            fragment.push_str(&format!("|nodata:{r},{g},{b}"));
        }
        fragment
    }

    /// A stable string identifying everything about this profile that
    /// changes its resolved amplitude limits, and nothing else: the key the
    /// render service keeps limits under (#183).
    ///
    /// Narrower than [`Self::cache_key_fragment`] on purpose. Tuning a
    /// profile's colours, contrast, black level, resampling or no-data
    /// colour does not move its limits, and keying them on the whole
    /// profile re-sampled the radargram for every such change.
    ///
    /// Meant for a profile already pinned
    /// ([`Self::pin_siglog_strength`]), whose fixed strength is part of
    /// what the samples are estimated from.
    pub fn limits_key_fragment(&self) -> String {
        let limits = match self.limits {
            AmplitudeLimits::Explicit { min, max } => format!("explicit:{min}:{max}"),
            AmplitudeLimits::Percentile { low, high } => format!("pct:{low}:{high}"),
        };
        let siglog = match self.source_transform {
            SourceTransform::None => String::new(),
            SourceTransform::SigLog => self.siglog_minval_log10.to_string(),
            SourceTransform::AdaptiveSigLog => self.siglog_noise_offset.to_string(),
        };
        format!(
            "{:?}:{siglog}|{:?}|{limits}|{}|{}",
            self.source_transform,
            self.transform,
            self.symmetric_limits,
            self.stats_skip_first_samples
        )
    }

    /// Pin an [`AdaptiveSigLog`](SourceTransform::AdaptiveSigLog) profile
    /// to the fixed [`SigLog`](SourceTransform::SigLog) strength
    /// `noise_floor_log10 + siglog_noise_offset`, which is what the
    /// renderer and the limit estimate then both use. Any other profile is
    /// returned unchanged.
    ///
    /// The result is for rendering only. Keys and cache entries are always
    /// computed from the profile as requested, so its pinned strength never
    /// becomes part of a render's identity.
    pub fn pin_siglog_strength(&self, noise_floor_log10: f32) -> Self {
        if self.source_transform != SourceTransform::AdaptiveSigLog {
            return self.clone();
        }
        Self {
            source_transform: SourceTransform::SigLog,
            siglog_minval_log10: crate::processing::steps::siglog::adaptive_strength(
                noise_floor_log10,
                self.siglog_noise_offset,
            ),
            ..self.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_built_in_profile_round_trips_through_toml() {
        // Also the answer to "what does a profile file look like": every
        // built-in serialises to a complete, re-readable one.
        for original in RenderProfile::built_in_profiles() {
            let text = toml::to_string(&original).unwrap();
            let parsed: RenderProfile = toml::from_str(&text).unwrap();
            assert_eq!(parsed, original, "{}:\n{text}", original.name);
        }
    }

    #[test]
    // Changes the process-wide working directory, so it must not overlap
    // any test that reads a relative path. Same hazard as the tests that
    // unset PATH.
    #[serial_test::serial(current_dir)]
    fn resolve_prefers_a_built_in_name_over_a_file_of_that_name() {
        let dir = tempfile::tempdir().unwrap();
        let decoy = dir.path().join("default");
        std::fs::write(&decoy, "name = 'not this one'").unwrap();
        let previous = std::env::current_dir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let resolved = RenderProfile::resolve("default");
        std::env::set_current_dir(previous).unwrap();
        // A file cannot silently redefine what a built-in name means.
        assert_eq!(resolved.unwrap().name, "default");
    }

    #[test]
    fn resolve_reads_a_profile_from_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mine.toml");
        let mut source = RenderProfile::default_profile();
        source.name = "mine".to_string();
        source.contrast = 1.75;
        std::fs::write(&path, toml::to_string(&source).unwrap()).unwrap();

        let resolved = RenderProfile::resolve(path.to_str().unwrap()).unwrap();
        assert_eq!(resolved, source);
    }

    #[test]
    fn a_profile_file_with_a_malformed_colormap_is_rejected() {
        // A hand-written file is the only way an invalid gradient can
        // enter, and it must fail here rather than panic in `sample` when
        // the render reaches the LUT.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.toml");
        let text = r#"
name = "broken"
view = "Standard"
transform = "Linear"
limits = { Percentile = { low = 0.01, high = 0.99 } }
resampling = "Mean"
format = "Png"
contrast = 1.0
black_level = 0.0
stats_skip_first_samples = 0
colormap = { name = "none", stops = [] }
"#;
        std::fs::write(&path, text).unwrap();
        let error = RenderProfile::resolve(path.to_str().unwrap()).unwrap_err();
        assert!(error.contains("no stops"), "{error}");
        assert!(
            error.contains("broken.toml"),
            "should name the file: {error}"
        );
    }

    #[test]
    fn a_profile_file_setting_an_inert_siglog_strength_is_rejected() {
        // The strength only means something with the transform it belongs
        // to, and the two are separate fields, so the disagreement has to
        // be caught rather than rendered at the default strength in
        // silence.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("inert.toml");
        let text = r#"
name = "inert"
view = "Standard"
transform = "Linear"
limits = { Percentile = { low = 0.01, high = 0.99 } }
resampling = "Mean"
format = "Png"
contrast = 1.0
black_level = 0.0
stats_skip_first_samples = 0
siglog_minval_log10 = 2.0
"#;
        std::fs::write(&path, text).unwrap();
        let error = RenderProfile::resolve(path.to_str().unwrap()).unwrap_err();
        assert!(error.contains("source_transform is not SigLog"), "{error}");
        assert!(
            error.contains("inert.toml"),
            "should name the file: {error}"
        );

        // The same strength with the transform present is fine, and so is
        // the default strength on its own -- that is every file written
        // before the field existed.
        let with_transform = text.replace(
            "view = \"Standard\"",
            "view = \"Standard\"\nsource_transform = \"SigLog\"",
        );
        std::fs::write(&path, &with_transform).unwrap();
        assert_eq!(
            RenderProfile::resolve(path.to_str().unwrap())
                .unwrap()
                .siglog_minval_log10,
            2.0
        );
        std::fs::write(&path, text.replace("siglog_minval_log10 = 2.0", "")).unwrap();
        assert!(RenderProfile::resolve(path.to_str().unwrap()).is_ok());
    }

    #[test]
    fn a_profile_file_mixing_up_the_two_siglog_fields_is_rejected() {
        // Each siglog field belongs to one transform: an adaptive offset
        // under a fixed `SigLog`, or a fixed strength under
        // `AdaptiveSigLog`, would do nothing in silence.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.toml");
        let base = r#"
name = "mixed"
view = "Standard"
transform = "Linear"
limits = { Percentile = { low = 0.01, high = 0.99 } }
resampling = "Mean"
format = "Png"
contrast = 1.0
black_level = 0.0
stats_skip_first_samples = 0
"#;
        let write = |extra: &str| std::fs::write(&path, format!("{base}{extra}\n")).unwrap();
        let resolve = || RenderProfile::resolve(path.to_str().unwrap());

        write("source_transform = \"SigLog\"\nsiglog_noise_offset = -0.5");
        let error = resolve().unwrap_err();
        assert!(
            error.contains("source_transform is not AdaptiveSigLog"),
            "{error}"
        );

        write("source_transform = \"AdaptiveSigLog\"\nsiglog_minval_log10 = 2.0");
        let error = resolve().unwrap_err();
        assert!(error.contains("source_transform is not SigLog"), "{error}");

        write("source_transform = \"AdaptiveSigLog\"\nsiglog_noise_offset = -0.5");
        let profile = resolve().unwrap();
        assert_eq!(profile.source_transform, SourceTransform::AdaptiveSigLog);
        assert_eq!(profile.siglog_noise_offset, -0.5);
    }

    #[test]
    fn pinning_fixes_an_adaptive_strength_and_leaves_others_alone() {
        let pinned = RenderProfile::siglog_seismic_profile().pin_siglog_strength(1.5);
        assert_eq!(pinned.source_transform, SourceTransform::SigLog);
        assert!(
            (pinned.siglog_minval_log10
                - (1.5 + crate::processing::steps::siglog::DIVERGING_ADAPTIVE_SIGLOG_OFFSET))
                .abs()
                < 1e-6
        );
        // Everything but the transform and its strength is untouched.
        assert_eq!(
            pinned.colormap,
            RenderProfile::siglog_seismic_profile().colormap
        );
        for profile in [
            RenderProfile::default_profile(),
            RenderProfile {
                source_transform: SourceTransform::SigLog,
                siglog_minval_log10: 2.0,
                ..RenderProfile::default_profile()
            },
        ] {
            assert_eq!(profile.pin_siglog_strength(1.5), profile);
        }
    }

    #[test]
    fn resolve_says_both_things_it_looked_for() {
        // "No such profile" and "no such file" are the same mistake from
        // the user's side, and they will not know which one they made.
        let error = RenderProfile::resolve("noideawhatthisis").unwrap_err();
        assert!(error.contains("built-in render profile"), "{error}");
        assert!(error.contains("readable file"), "{error}");
        assert!(
            error.contains("abslog"),
            "should list the real ones: {error}"
        );
    }

    #[test]
    fn built_in_profiles_have_distinct_names_and_cache_keys() {
        let profiles = RenderProfile::built_in_profiles();
        let names: std::collections::HashSet<&str> =
            profiles.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names.len(), profiles.len(), "profile names must be unique");

        let keys: std::collections::HashSet<String> =
            profiles.iter().map(|p| p.cache_key_fragment()).collect();
        assert_eq!(
            keys.len(),
            profiles.len(),
            "distinct profiles must produce distinct cache keys"
        );
    }

    #[test]
    fn by_name_finds_built_ins_and_rejects_unknown() {
        assert!(RenderProfile::by_name("default").is_some());
        assert!(RenderProfile::by_name("positive").is_some());
        assert!(RenderProfile::by_name("abslog").is_some());
        assert!(RenderProfile::by_name("high-contrast").is_some());
        assert!(RenderProfile::by_name("siglog-default").is_some());
        assert!(RenderProfile::by_name("siglog-positive").is_some());
        assert!(RenderProfile::by_name("siglog-high-contrast").is_some());
        assert!(RenderProfile::by_name("seismic").is_some());
        assert!(RenderProfile::by_name("siglog-seismic").is_some());
        // A siglog view of abslog would be a log of a log (#182).
        assert!(RenderProfile::by_name("siglog-abslog").is_none());
        assert!(RenderProfile::by_name("nonexistent").is_none());
        // The comparison profiles this settled from no longer exist.
        assert!(RenderProfile::by_name("positive-lanczos").is_none());
        assert!(RenderProfile::by_name("positive-lanczos-rect").is_none());
        assert!(RenderProfile::by_name("default-lanczos").is_none());
        assert!(RenderProfile::by_name("default-lanczos-rect").is_none());
    }

    #[test]
    fn siglog_profiles_are_their_base_profile_plus_the_source_step() {
        // Each `siglog-*` is exactly the base profile with the `siglog`
        // *source* preprocessing step in front of it (#182): same display
        // transform (so `siglog-positive` keeps the asymmetric positive
        // stretch on signed siglog values) and same resampler, which is
        // load-bearing -- `positive` displays the rectified envelope, so
        // it must keep `LanczosRectified`, not fall back to `Mean`.
        let cases: &[(&str, RenderProfile)] = &[
            ("siglog-default", RenderProfile::default_profile()),
            ("siglog-positive", RenderProfile::positive_profile()),
            (
                "siglog-high-contrast",
                RenderProfile::high_contrast_profile(),
            ),
            ("siglog-seismic", RenderProfile::seismic_profile()),
        ];
        for (name, base) in cases {
            let siglog = RenderProfile::by_name(name).unwrap();
            assert_eq!(
                siglog.source_transform,
                SourceTransform::AdaptiveSigLog,
                "{name} source transform"
            );
            assert_eq!(siglog.transform, base.transform, "{name} transform");
            assert_eq!(siglog.resampling, base.resampling, "{name} resampling");
            assert_eq!(siglog.limits, base.limits, "{name} limits");
            assert_eq!(siglog.contrast, base.contrast, "{name} contrast");
            assert_eq!(siglog.black_level, base.black_level, "{name} black level");
            assert_eq!(siglog.colormap, base.colormap, "{name} colormap");
            assert_eq!(
                siglog.symmetric_limits, base.symmetric_limits,
                "{name} symmetric limits"
            );
            assert_eq!(
                siglog.stats_skip_first_samples, base.stats_skip_first_samples,
                "{name} stats skip"
            );
        }
        // `siglog-positive` specifically must keep the rectified reducer:
        // `Mean` averages the signed siglog values back toward zero and
        // `Positive`'s black level clips that to a black overview.
        assert_eq!(
            RenderProfile::siglog_positive_profile().resampling,
            ResamplingMethod::LanczosRectified
        );
        // The three grayscale `siglog-*` profiles use the shared default
        // offset, which is what keeps them the exact preview of a default
        // `adaptive_siglog` step. `siglog-seismic` is the deliberate
        // exception and is pinned by its own test.
        for name in ["siglog-default", "siglog-positive", "siglog-high-contrast"] {
            assert_eq!(
                RenderProfile::by_name(name).unwrap().siglog_noise_offset,
                crate::processing::steps::siglog::DEFAULT_ADAPTIVE_SIGLOG_OFFSET,
                "{name} should use the shared default adaptive offset"
            );
        }
        // And the base profiles keep no source preprocessing of their own.
        for name in ["default", "positive", "abslog", "high-contrast"] {
            assert_eq!(
                RenderProfile::by_name(name).unwrap().source_transform,
                SourceTransform::None,
                "{name} should not preprocess the source"
            );
        }
    }

    #[test]
    fn seismic_profiles_keep_the_sign_and_neutral_tuning() {
        // The couplings from #246, pinned so a later edit cannot quietly
        // give `seismic` the `positive` tuning: sign must survive
        // resampling (`Mean`, not `LanczosRectified`), the display
        // transform must not have discarded the sign (`Linear`), and
        // contrast/black level must stay neutral or `black_level` walks
        // the white point off centre. `symmetric_limits` is what puts the
        // midpoint at zero at all.
        for name in ["seismic", "siglog-seismic"] {
            let profile = RenderProfile::by_name(name).unwrap();
            assert_eq!(profile.colormap, Some(Colormap::seismic()), "{name}");
            assert!(profile.symmetric_limits, "{name}");
            assert_eq!(profile.transform, AmplitudeTransform::Linear, "{name}");
            assert_eq!(profile.resampling, ResamplingMethod::Mean, "{name}");
            assert_eq!(profile.contrast, 1.0, "{name}");
            assert_eq!(profile.black_level, 0.0, "{name}");
        }
        assert_eq!(
            RenderProfile::seismic_profile().source_transform,
            SourceTransform::None
        );
        assert_eq!(
            RenderProfile::siglog_seismic_profile().source_transform,
            SourceTransform::AdaptiveSigLog
        );
        // `siglog-seismic` is the one built-in that overrides the shared
        // adaptive offset: a diverging ramp needs the noise floor near
        // white, which the grayscale offset leaves far above the
        // truncation. See the constructor for why.
        assert_eq!(
            RenderProfile::siglog_seismic_profile().siglog_noise_offset,
            crate::processing::steps::siglog::DIVERGING_ADAPTIVE_SIGLOG_OFFSET
        );
        assert_eq!(
            RenderProfile::seismic_profile().siglog_noise_offset,
            crate::processing::steps::siglog::DEFAULT_ADAPTIVE_SIGLOG_OFFSET,
            "the plain seismic profile should not state an offset of its own"
        );
        // The base profile itself stays grayscale and asymmetric.
        assert_eq!(RenderProfile::default_profile().colormap, None);
        assert!(!RenderProfile::default_profile().symmetric_limits);
    }

    #[test]
    fn a_profile_file_without_source_transform_still_loads_as_none() {
        // Files written before the field existed must keep working, and
        // omitting it can only mean "no preprocessing".
        let text = r#"
name = "legacy"
view = "Standard"
transform = "Linear"
limits = { Percentile = { low = 0.01, high = 0.99 } }
resampling = "Mean"
format = "Png"
contrast = 1.0
black_level = 0.0
stats_skip_first_samples = 0
"#;
        let profile: RenderProfile = toml::from_str(text).unwrap();
        assert_eq!(profile.source_transform, SourceTransform::None);
        // Same for the later fields: absent means grayscale, asymmetric and
        // the shared siglog strength.
        assert_eq!(profile.colormap, None);
        assert!(!profile.symmetric_limits);
        assert_eq!(
            profile.siglog_minval_log10,
            crate::processing::steps::siglog::DEFAULT_SIGLOG_MINVAL_LOG10
        );
        // A file that does set them round-trips.
        let text = text.replace(
            "view = \"Standard\"",
            "view = \"Standard\"\nsource_transform = \"SigLog\"\nsymmetric_limits = true\n\
             siglog_minval_log10 = 1.0\n\
             colormap = { name = \"seismic\", stops = [\
             { position = 0.0, color = [0, 0, 76] },\
             { position = 1.0, color = [128, 0, 0] }] }",
        );
        let profile: RenderProfile = toml::from_str(&text).unwrap();
        assert_eq!(profile.source_transform, SourceTransform::SigLog);
        assert!(profile.symmetric_limits);
        assert_eq!(profile.siglog_minval_log10, 1.0);
        assert_eq!(profile.colormap.unwrap().stops.len(), 2);
    }

    #[test]
    fn changing_only_the_source_transform_changes_the_cache_key() {
        // Two views that draw different pixels must not share a cached
        // render: `default` on raw data and `default` on siglog'd data.
        let mut a = RenderProfile::default_profile();
        let b = a.clone();
        a.source_transform = SourceTransform::SigLog;
        assert_ne!(a.cache_key_fragment(), b.cache_key_fragment());
    }

    #[test]
    fn built_in_resampling_methods_are_the_settled_choice() {
        // Pins the outcome of the Peak/Lanczos/LanczosRectified comparison
        // (PHASE1_LOG.md) so a change here is a deliberate edit, not a
        // silent side effect of something else.
        let expected: &[(&str, ResamplingMethod)] = &[
            ("default", ResamplingMethod::Mean),
            ("positive", ResamplingMethod::LanczosRectified),
            ("abslog", ResamplingMethod::LanczosRectified),
            ("high-contrast", ResamplingMethod::Mean),
            // The `siglog-*` profiles preprocess the source, so they use
            // their base profile's reducer: `Mean` for the linear views,
            // the rectified envelope filter for `positive` (whose display
            // is already rectified).
            ("siglog-default", ResamplingMethod::Mean),
            ("siglog-positive", ResamplingMethod::LanczosRectified),
            ("siglog-high-contrast", ResamplingMethod::Mean),
            // `seismic` displays *signed* amplitude (that is what the
            // diverging ramp shows) and `siglog-seismic` its
            // sign-preserving compression, so both must keep the plain
            // area-weighted mean -- rectifying would destroy the sign.
            ("seismic", ResamplingMethod::Mean),
            ("siglog-seismic", ResamplingMethod::Mean),
        ];
        for (name, method) in expected {
            let profile = RenderProfile::by_name(name).unwrap();
            assert_eq!(
                profile.resampling, *method,
                "profile '{name}' resampling method changed"
            );
        }
    }

    #[test]
    fn positive_profile_is_not_the_default() {
        assert_ne!(
            RenderProfile::positive_profile(),
            RenderProfile::default_profile()
        );
        assert_eq!(RenderProfile::default_profile().contrast, 1.0);
        assert_eq!(RenderProfile::default_profile().black_level, 0.0);
        assert_eq!(RenderProfile::default_profile().stats_skip_first_samples, 0);
    }

    #[test]
    fn identical_profiles_produce_identical_cache_keys() {
        let a = RenderProfile::default_profile();
        let b = RenderProfile::default_profile();
        assert_eq!(a.cache_key_fragment(), b.cache_key_fragment());
    }

    #[test]
    fn changing_quality_changes_the_cache_key() {
        let mut a = RenderProfile::default_profile();
        let b = a.clone();
        a.format = ImageFormat::Jpeg { quality: 50 };
        assert_ne!(a.cache_key_fragment(), b.cache_key_fragment());
    }

    #[test]
    fn grayscale_profiles_keep_their_pre_colormap_cache_key_fragment() {
        // #246 appends the colormap and symmetric-limit fields only when
        // set, so the seven grayscale profiles carry neither and `default`
        // is byte-identical to before the change. Pinned literally: the
        // format machinery is shared, so this pins it for all seven.
        assert_eq!(
            RenderProfile::default_profile().cache_key_fragment(),
            "Standard|None|Linear|pct:0.01:0.99|Mean|jpeg:85|1|0|0"
        );
        for name in [
            "default",
            "positive",
            "abslog",
            "high-contrast",
            "siglog-default",
            "siglog-positive",
            "siglog-high-contrast",
        ] {
            let fragment = RenderProfile::by_name(name).unwrap().cache_key_fragment();
            assert!(
                !fragment.contains("|cm:") && !fragment.contains("|sym"),
                "{name}'s fragment gained a colormap field: {fragment}"
            );
        }
        // An adaptive profile's fragment always states its offset, the
        // shared default included, so changing that default re-keys those
        // profiles rather than serving stale pixels from cache.
        let default_offset = format!(
            "|siglog-adaptive:{}",
            crate::processing::steps::siglog::DEFAULT_ADAPTIVE_SIGLOG_OFFSET
        );
        for name in ["siglog-default", "siglog-positive", "siglog-high-contrast"] {
            let fragment = RenderProfile::by_name(name).unwrap().cache_key_fragment();
            assert!(
                fragment.contains(&default_offset),
                "{name}'s fragment lost its offset: {fragment}"
            );
        }
        assert!(
            RenderProfile::siglog_seismic_profile()
                .cache_key_fragment()
                .contains(&format!(
                    "|siglog-adaptive:{}",
                    crate::processing::steps::siglog::DIVERGING_ADAPTIVE_SIGLOG_OFFSET
                )),
            "siglog-seismic's override must be part of its key"
        );
    }

    #[test]
    fn changing_the_siglog_strength_changes_the_cache_key() {
        let a = RenderProfile {
            source_transform: SourceTransform::SigLog,
            ..RenderProfile::siglog_default_profile()
        };
        let b = RenderProfile {
            siglog_minval_log10: a.siglog_minval_log10 + 1.0,
            ..a.clone()
        };
        assert_ne!(a.cache_key_fragment(), b.cache_key_fragment());

        // Likewise the adaptive offset, and each field is inert under the
        // other transform.
        let adaptive = RenderProfile::siglog_default_profile();
        let other_offset = RenderProfile {
            siglog_noise_offset: adaptive.siglog_noise_offset + 1.0,
            ..adaptive.clone()
        };
        assert_ne!(
            adaptive.cache_key_fragment(),
            other_offset.cache_key_fragment()
        );
        let adaptive_with_strength = RenderProfile {
            siglog_minval_log10: 5.0,
            ..adaptive.clone()
        };
        assert_eq!(
            adaptive.cache_key_fragment(),
            adaptive_with_strength.cache_key_fragment()
        );

        // The strength is inert for a profile that does not use SigLog, so
        // it must not fragment the key.
        let plain = RenderProfile::default_profile();
        let with_strength = RenderProfile {
            siglog_minval_log10: 5.0,
            ..plain.clone()
        };
        assert_eq!(
            plain.cache_key_fragment(),
            with_strength.cache_key_fragment()
        );
    }

    #[test]
    fn adding_a_colormap_or_symmetry_changes_the_cache_key() {
        let plain = RenderProfile::default_profile();

        let mut colormapped = plain.clone();
        colormapped.colormap = Some(Colormap::seismic());
        assert_ne!(plain.cache_key_fragment(), colormapped.cache_key_fragment());

        let mut symmetric = plain.clone();
        symmetric.symmetric_limits = true;
        assert_ne!(plain.cache_key_fragment(), symmetric.cache_key_fragment());

        // The two new fields are independent, so a symmetric grayscale
        // profile cannot collide with the colormapped one.
        let mut symmetric_colormapped = colormapped.clone();
        symmetric_colormapped.symmetric_limits = true;
        assert_ne!(
            colormapped.cache_key_fragment(),
            symmetric_colormapped.cache_key_fragment()
        );
    }

    #[test]
    fn every_built_in_is_valid() {
        for profile in RenderProfile::built_in_profiles() {
            assert_eq!(profile.validate(), Ok(()), "{}", profile.name);
        }
    }

    #[test]
    fn validate_refuses_what_a_profile_cannot_mean() {
        let base = RenderProfile::default_profile;
        let cases = [
            (
                RenderProfile {
                    limits: AmplitudeLimits::Percentile {
                        low: 0.5,
                        high: 0.5,
                    },
                    ..base()
                },
                "percentile",
            ),
            (
                RenderProfile {
                    limits: AmplitudeLimits::Percentile {
                        low: f32::NAN,
                        high: 0.9,
                    },
                    ..base()
                },
                "percentile",
            ),
            (
                RenderProfile {
                    limits: AmplitudeLimits::Explicit {
                        min: 3.0,
                        max: -3.0,
                    },
                    ..base()
                },
                "explicit",
            ),
            (
                RenderProfile {
                    contrast: 0.0,
                    ..base()
                },
                "contrast",
            ),
            (
                RenderProfile {
                    contrast: 1e9,
                    ..base()
                },
                "contrast",
            ),
            (
                RenderProfile {
                    black_level: 1.0,
                    ..base()
                },
                "black_level",
            ),
            (
                RenderProfile {
                    format: ImageFormat::Jpeg { quality: 0 },
                    ..base()
                },
                "quality",
            ),
            (
                RenderProfile {
                    source_transform: SourceTransform::SigLog,
                    siglog_minval_log10: f32::INFINITY,
                    ..base()
                },
                "siglog_minval_log10",
            ),
            (
                RenderProfile {
                    colormap: Some(Colormap {
                        name: "many".to_string(),
                        stops: (0..=super::super::colormap::MAX_COLOR_STOPS)
                            .map(|i| super::super::colormap::ColorStop {
                                position: i as f32 / 100.0,
                                color: [0, 0, 0],
                            })
                            .collect(),
                    }),
                    ..base()
                },
                "stops",
            ),
        ];
        for (profile, expect) in cases {
            let error = profile.validate().unwrap_err();
            assert!(error.contains(expect), "expected '{expect}': {error}");
        }
    }

    #[test]
    fn a_no_data_colour_is_part_of_the_key_only_when_set() {
        // Every profile without one keeps the fragment it had, so no cached
        // render is invalidated by the field existing.
        let plain = RenderProfile::default_profile();
        assert!(!plain.cache_key_fragment().contains("nodata"));
        let coloured = RenderProfile {
            nodata_color: Some([255, 0, 255]),
            ..plain.clone()
        };
        assert_ne!(coloured.cache_key_fragment(), plain.cache_key_fragment());
        assert!(coloured.cache_key_fragment().ends_with("|nodata:255,0,255"));
    }

    #[test]
    fn a_grey_profile_goes_rgb_only_with_a_no_data_colour() {
        assert!(RenderProfile::default_profile().rgb_lut().is_none());
        let lut = RenderProfile {
            nodata_color: Some([1, 2, 3]),
            ..RenderProfile::default_profile()
        }
        .rgb_lut()
        .unwrap();
        // The identity grey ramp: the same greys the one-channel path gives.
        assert!(lut.iter().enumerate().all(|(i, c)| *c == [i as u8; 3]));
        assert_eq!(
            RenderProfile::seismic_profile().rgb_lut(),
            Some(Colormap::seismic().lut())
        );
    }

    #[test]
    fn the_limits_key_ignores_what_does_not_move_the_limits() {
        let base = RenderProfile::seismic_profile();
        let looks_different = RenderProfile {
            name: "other".to_string(),
            colormap: None,
            contrast: 2.0,
            black_level: 0.2,
            resampling: ResamplingMethod::Lanczos,
            format: ImageFormat::Png,
            nodata_color: Some([0, 0, 0]),
            ..base.clone()
        };
        assert_eq!(
            looks_different.limits_key_fragment(),
            base.limits_key_fragment()
        );
        for moves in [
            RenderProfile {
                limits: AmplitudeLimits::Percentile {
                    low: 0.05,
                    high: 0.95,
                },
                ..base.clone()
            },
            RenderProfile {
                symmetric_limits: false,
                ..base.clone()
            },
            RenderProfile {
                transform: AmplitudeTransform::AbsLog,
                ..base.clone()
            },
            RenderProfile {
                stats_skip_first_samples: 50,
                ..base.clone()
            },
            RenderProfile {
                source_transform: SourceTransform::SigLog,
                siglog_minval_log10: 1.0,
                ..base.clone()
            },
            RenderProfile {
                source_transform: SourceTransform::SigLog,
                siglog_minval_log10: 2.0,
                ..base.clone()
            },
        ] {
            assert_ne!(moves.limits_key_fragment(), base.limits_key_fragment());
        }
    }
}
