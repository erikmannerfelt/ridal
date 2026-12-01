//! Finding time zero: where the direct wave starts, in the stack or in each
//! trace.
//!
//! Every method except `legacy` works in the same place: a window around
//! the direct wave, located once for the whole radargram. That keeps a
//! strong later reflection, or a trace whose largest lobe is not the first
//! one, from being taken for the direct wave, and it gives the pickers that
//! need one an estimate of the noise before the pulse.
//!
//! None of the pickers depend on the amplitude scale. The noise statistics
//! scale with the data, the AIC is a difference of log-variances, the
//! energy ratio is a ratio, and `amplitude`'s threshold is a fraction of
//! the direct wave; so gain or a different digitiser does not move the
//! pick.

use std::fmt;
use std::str::FromStr;

use ndarray::{Array2, ArrayView1, Axis, Slice};
use rayon::prelude::*;

use crate::gpr::GPR;
use crate::processing::steps::StepReport;

/// How to pick time zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// The first sample where the mean trace jumps by more than half its
    /// standard deviation. The pre-0.7 `zero_corr`, kept as it was.
    Legacy,
    /// The largest absolute value near the direct wave.
    MaxPeak,
    /// The first sample that leaves the pre-signal noise by `sigma` standard
    /// deviations.
    FirstBreak,
    /// The minimum of the Akaike information criterion: the split point
    /// that best divides the record into noise and signal (Maeda, 1985).
    Aic,
    /// The steepest rise of the smoothed energy ratio (modified Coppens;
    /// Sabbione & Velis, 2010).
    Coppens,
    /// The first sample beyond a fraction of the direct wave's largest
    /// value, interpolated between samples.
    Amplitude,
}

impl Method {
    const ALL: [(Method, &'static str); 6] = [
        (Method::Legacy, "legacy"),
        (Method::MaxPeak, "max_peak"),
        (Method::FirstBreak, "first_break"),
        (Method::Aic, "aic"),
        (Method::Coppens, "coppens"),
        (Method::Amplitude, "amplitude"),
    ];

    pub fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(m, _)| *m == self)
            .map(|(_, n)| *n)
            .unwrap_or_default()
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Method {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some((method, _)) = Self::ALL.iter().find(|(_, n)| *n == s) {
            return Ok(*method);
        }
        // `zero_corr(0.9)` was the pre-0.7 way to set the threshold.
        if s.parse::<f32>().is_ok() {
            return Err(format!(
                "the first argument is now the method; for the old threshold \
                 multiplier, use `zero_corr(legacy, factor={s})`"
            ));
        }
        let names: Vec<&str> = Self::ALL.iter().map(|(_, n)| *n).collect();
        Err(format!("expected one of {}", names.join(", ")))
    }
}

/// Whether one time zero is picked for the whole radargram or one per
/// trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Global,
    Trace,
    /// Per trace, then the running median of the picks over
    /// [`Settings::window`] traces: for a time zero that drifts slowly,
    /// where the scatter of single picks is larger than the real
    /// trace-to-trace change.
    Smooth,
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Scope::Global => "global",
            Scope::Trace => "trace",
            Scope::Smooth => "smooth",
        })
    }
}

impl FromStr for Scope {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "global" => Ok(Scope::Global),
            "trace" => Ok(Scope::Trace),
            "smooth" => Ok(Scope::Smooth),
            _ => Err("expected `global`, `trace` or `smooth`".into()),
        }
    }
}

/// How each trace is moved to its time zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shift {
    /// By whole rows: time zero is rounded to a sample per trace, and
    /// lands the same fraction of a sample before the first row in all of
    /// them.
    Rows,
    /// By the exact, fractional time zero, interpolated with a windowed
    /// sinc, so that time zero is on a row in every trace. Only for
    /// `amplitude`, the one method that places time zero between samples.
    /// Rounding leaves steps of up to half a sample where a drifting time
    /// zero crosses from one row to the next, and a running background
    /// removal turns each step into a band of the direct wave.
    Subsample,
}

impl fmt::Display for Shift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Shift::Rows => "rows",
            Shift::Subsample => "subsample",
        })
    }
}

impl FromStr for Shift {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "rows" => Ok(Shift::Rows),
            "subsample" => Ok(Shift::Subsample),
            _ => Err("expected `rows` or `subsample`".into()),
        }
    }
}

/// Traces in the running mean that follows the running median of
/// [`Scope::Smooth`] with [`Shift::Subsample`]. The median moves in steps
/// wherever the middle value changes, and these steps are what the
/// subsample shift is there to avoid.
const SUBSAMPLE_MEAN_WINDOW: usize = 11;

/// Taps on each side of the interpolated position in the subsample shift.
const SINC_HALF_TAPS: usize = 8;

/// Kaiser window shape of the sinc kernel: flat to 0.01 dB up to 0.7 of
/// the Nyquist frequency at a half-sample shift, the worst case, with
/// [`SINC_HALF_TAPS`] taps on each side.
const SINC_KAISER_BETA: f64 = 6.;

/// Fewest noise samples the noise-based pickers accept.
const MIN_NOISE_SAMPLES: usize = 4;

/// Traces on each side that a per-trace pick is compared with.
const OUTLIER_HALF_WINDOW: usize = 25;

/// How much `amplitude`'s fraction is scaled up and down to check how
/// stable its pick is.
pub const SENSITIVITY: f32 = 1.5;

/// How large, relative to the direct wave's rise of the Coppens energy
/// ratio, an earlier rise attached to it must be to count as its start.
const LEADING_LOBE_RISE: f64 = 1. / 3.;

/// Where the direct wave sits. Shared by every picker except `legacy`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// Samples before this are pre-signal noise (exclusive end).
    pub noise_end: usize,
    /// Half the dominant period, in samples: from the direct wave's
    /// largest lobe to the opposite one after it.
    pub half_period: usize,
    /// Pickers look for a trace's direct wave no later than this
    /// (exclusive).
    pub end: usize,
    /// The sign of the direct wave's largest value in most traces, `1.` or
    /// `-1.`. The peak is looked for with this sign in every trace, so that
    /// it cannot jump to an opposite lobe of similar size.
    pub polarity: f32,
}

/// How much of the record to keep above time zero.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Margin {
    /// Back to where the direct wave starts: nothing when time zero is the
    /// onset, and the onset-to-peak distance when it is the peak, so that
    /// the whole wavelet is kept.
    Auto,
    /// A fixed margin in nanoseconds.
    Ns(f32),
}

impl fmt::Display for Margin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Margin::Auto => f.write_str("auto"),
            Margin::Ns(ns) => write!(f, "{ns}"),
        }
    }
}

impl FromStr for Margin {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "auto" {
            return Ok(Margin::Auto);
        }
        match s.parse::<f32>() {
            Ok(ns) if ns >= 0. && ns.is_finite() => Ok(Margin::Ns(ns)),
            _ => Err("expected `auto` or a non-negative number of nanoseconds".into()),
        }
    }
}

/// Which feature of the direct wave time zero is placed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reference {
    /// Where the direct wave starts.
    Onset,
    /// The direct wave's largest value.
    Peak,
}

impl fmt::Display for Reference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Reference::Onset => "onset",
            Reference::Peak => "peak",
        })
    }
}

impl FromStr for Reference {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "onset" => Ok(Reference::Onset),
            "peak" => Ok(Reference::Peak),
            _ => Err("expected `onset` or `peak`".into()),
        }
    }
}

/// How to pick time zero: everything `zero_corr` takes except `legacy`'s
/// factor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub method: Method,
    pub scope: Scope,
    /// `first_break`'s threshold, in noise standard deviations.
    pub sigma: f32,
    /// `amplitude`'s threshold, as a fraction of the direct wave's largest
    /// value.
    pub fraction: f32,
    pub time_zero: Reference,
    pub margin: Margin,
    /// Traces in the running median of [`Scope::Smooth`].
    pub window: usize,
    pub shift: Shift,
}

/// The result of a pick. Every trace keeps the same number of samples
/// above its time zero, so that time zero lands on the same row in all of
/// them and they share one travel-time axis.
#[derive(Debug, Clone, PartialEq)]
pub struct Picks {
    /// Time zero, in samples from the top, one per trace. Equal throughout
    /// for [`Scope::Global`].
    pub time_zero: Vec<usize>,
    /// Samples kept above time zero, the same for every trace.
    pub margin: usize,
    /// The margin asked for, in samples, when a trace had too little
    /// record above its time zero to keep all of it.
    pub margin_wanted: usize,
    /// Per-trace picks that disagreed with their neighbours, or failed --
    /// including traces too weak to have a direct wave -- and were
    /// replaced.
    pub replaced: usize,
    /// Samples from the feature the traces were aligned on to time zero:
    /// the median over the traces of the distance between the two. Zero
    /// when the method picks the requested reference itself.
    pub shift: isize,
    /// Why another method picked instead of the one asked for, when it did.
    pub substituted: Option<String>,
    /// How far time zero lies before the sample [`Picks::time_zero`] names,
    /// in samples, from 0 up to 1. Only `amplitude` places time zero
    /// between samples; the same for every trace, so that they still share
    /// one travel-time axis.
    pub before: f32,
    /// Where `amplitude` put time zero on the mean trace's direct wave.
    pub landed: Option<Landing>,
    /// With [`Shift::Subsample`], time zero per trace in samples from the
    /// top, between samples: what [`Picks::time_zero`] rounds. `before` is
    /// then 0, since every trace is moved so that time zero is on a row.
    pub exact: Option<Vec<f32>>,
}

/// Where `amplitude`'s threshold put time zero on the mean trace, and how
/// much that depends on the threshold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Landing {
    /// Samples from time zero to the direct wave's largest value.
    pub to_peak: f32,
    /// Samples between the onsets at [`SENSITIVITY`] times and one over
    /// [`SENSITIVITY`] times the fraction.
    pub spread: f32,
    /// Whether `spread` is more than a quarter period: the threshold is
    /// close to something before the direct wave, and a slightly different
    /// fraction would put time zero somewhere else.
    pub unstable: bool,
}

impl Picks {
    /// Samples to remove from the top of each trace.
    pub fn crops(&self) -> Vec<usize> {
        self.time_zero.iter().map(|t| t - self.margin).collect()
    }
}

/// Pick time zero with any method but `legacy`, which also changes the
/// data and so lives with the rest of [`crate::gpr::GPR`].
///
/// The method's own picks decide the alignment: each trace moves so that its
/// pick lands on the same row. Time zero is then put on `reference`. When
/// the method picks the other feature -- the peak, for an onset -- time zero
/// is moved by the median distance from each trace's pick to that trace's
/// `reference`, found by the picker the other methods use. So
/// `zero_corr(max_peak)` aligns on the peaks, which survive noisy onsets,
/// but puts time zero where `zero_corr(coppens)` would, on average.
///
/// `data` is `(samples, traces)` with `dt_ns` between samples. `Ok(None)`
/// when every trace is flat: there is no signal whose time zero could be
/// wrong.
pub fn pick(data: &Array2<f32>, settings: &Settings, dt_ns: f32) -> Result<Option<Picks>, String> {
    let Settings {
        method,
        scope,
        sigma,
        fraction,
        time_zero: reference,
        margin,
        window: smooth_window,
        shift: shift_by,
    } = *settings;
    if method == Method::Legacy {
        return Err("the legacy method is not a picker".into());
    }
    if shift_by == Shift::Subsample && method != Method::Amplitude {
        return Err(format!(
            "`shift=subsample` needs a time zero between samples, which only `amplitude` \
             picks, not `{method}`"
        ));
    }
    let subsample = shift_by == Shift::Subsample;
    let Some((window, live)) = find_window(data)? else {
        return Ok(None);
    };
    let has_noise = window.noise_end >= MIN_NOISE_SAMPLES;
    // `coppens` and `first_break` measure the rise out of the noise, so a
    // record that starts on the direct wave gives them nothing to measure.
    // `aic` needs no noise window and picks the same onset where both can
    // run, so it stands in rather than failing a whole batch over one file.
    let substituted =
        (matches!(method, Method::FirstBreak | Method::Coppens) && !has_noise).then(|| {
            format!(
                "`{method}` needs at least {MIN_NOISE_SAMPLES} samples of noise before the \
                 direct wave, but it starts {} samples in; used `aic` instead",
                window.noise_end
            )
        });
    let method = if substituted.is_some() {
        Method::Aic
    } else {
        method
    };
    // How the start of the direct wave is found when the method itself
    // picks something else: the default method where it can run.
    let onset_method = if has_noise {
        Method::Coppens
    } else {
        Method::Aic
    };
    let picks = match method {
        Method::MaxPeak => Reference::Peak,
        _ => Reference::Onset,
    };

    // The other feature of the direct wave: its peak for a method that picks
    // the start, and the start for `max_peak`.
    let other_method = match picks {
        Reference::Onset => Method::MaxPeak,
        Reference::Peak => onset_method,
    };

    // Also returns the distance from each pick to the other feature, as the
    // same pickers see it: one number, the median over the traces for the
    // trace scope. Measuring it on the aligned stack instead found weak
    // early arrivals that stacking brings out and no single trace shows, so
    // `max_peak` put time zero at an onset no onset method would pick.
    let (aligned, replaced, distance, exact) = match scope {
        Scope::Global => {
            let stack = data
                .mean_axis(Axis(1))
                .ok_or("cannot pick time zero in a radargram without traces")?;
            let at = pick_trace(stack.view(), method, &window, sigma, fraction)
                .ok_or_else(|| format!("`{method}` found no direct wave in the mean trace"))?;
            let distance = pick_trace(stack.view(), other_method, &window, sigma, fraction)
                .map(|o| o as isize - at as isize);
            let exact = subsample
                .then(|| amplitude_onset(stack.view(), &window, fraction))
                .flatten()
                .map(|onset| vec![exact_onset(stack.view(), &onset); data.shape()[1]]);
            (vec![at; data.shape()[1]], 0, distance, exact)
        }
        Scope::Trace | Scope::Smooth => {
            let traces: Vec<ArrayView1<f32>> = data.columns().into_iter().collect();
            // Dead traces have no direct wave, and whatever a picker found
            // in them would be noise; they take their neighbours' value.
            let pick_live = |method: Method| -> Vec<Option<usize>> {
                (0..traces.len())
                    .into_par_iter()
                    .map(|j| {
                        live[j]
                            .then(|| pick_trace(traces[j], method, &window, sigma, fraction))
                            .flatten()
                    })
                    .collect()
            };
            let raw = pick_live(method);
            // Also what each pick is checked against.
            let anchors = pick_live(other_method);
            let distances: Vec<f32> = raw
                .iter()
                .zip(&anchors)
                .filter_map(|(p, a)| Some((*a)? as f32 - (*p)? as f32))
                .collect();
            let distance = (!distances.is_empty()).then(|| median(distances).round() as isize);
            // Three quarters of a period: a real trace-to-trace jump can
            // be most of a half period (the Scott Turnerbreen asset has
            // whole traces arriving ~10 samples late, with a half period of
            // 9), while a pick that slipped a cycle is a full period off.
            // A quarter period replaced the late traces' correct picks.
            let tolerance = (1.5 * window.half_period as f32).max(1.);
            let (aligned, replaced) =
                replace_outliers(&raw, &anchors, OUTLIER_HALF_WINDOW, tolerance)
                    .ok_or_else(|| format!("`{method}` found no direct wave in any trace"))?;
            // The same picks between samples. A pick that was replaced
            // takes its replacement, which is on a sample.
            let exact = subsample.then(|| {
                let fine: Vec<f32> = (0..traces.len())
                    .into_par_iter()
                    .map(|j| match raw[j] {
                        Some(at) if at == aligned[j] => {
                            amplitude_onset(traces[j], &window, fraction)
                                .map_or(at as f32, |onset| exact_onset(traces[j], &onset))
                        }
                        _ => aligned[j] as f32,
                    })
                    .collect();
                match scope {
                    Scope::Smooth => running_mean(
                        &running_median_f32(&fine, smooth_window),
                        SUBSAMPLE_MEAN_WINDOW,
                    ),
                    _ => fine,
                }
            });
            let aligned = match scope {
                Scope::Smooth => running_median(&aligned, smooth_window),
                _ => aligned,
            };
            (aligned, replaced, distance, exact)
        }
    };

    // From the picks to each feature.
    let to = |feature: Reference| -> Result<isize, String> {
        if feature == picks {
            return Ok(0);
        }
        distance.ok_or_else(|| {
            format!("`{method}` found no direct-wave {feature} to measure time zero from")
        })
    };
    let onset = to(Reference::Onset)?;
    let shift = to(reference)?;
    // Back to the start of the direct wave.
    let auto = (shift - onset).max(0) as usize;

    let time_zero = aligned
        .iter()
        .map(|&at| usize::try_from(at as isize + shift))
        .collect::<Result<Vec<usize>, _>>()
        .map_err(|_| {
            format!("time zero at the {reference} would be before the first sample in some traces")
        })?;
    let margin_wanted = match margin {
        Margin::Auto => auto,
        Margin::Ns(ns) => (ns / dt_ns).round() as usize,
    };
    let exact = exact
        .map(|exact| {
            let exact: Vec<f32> = exact.into_iter().map(|t| t + shift as f32).collect();
            match exact.iter().any(|&t| t < 0.) {
                true => Err(format!(
                    "time zero at the {reference} would be before the first sample in some traces"
                )),
                false => Ok(exact),
            }
        })
        .transpose()?;
    let earliest = match &exact {
        Some(exact) => exact.iter().copied().fold(f32::INFINITY, f32::min).floor() as usize,
        None => time_zero.iter().copied().min().unwrap_or(0),
    };
    let (before, landed) = match (method, reference) {
        (Method::Amplitude, Reference::Onset) => {
            amplitude_landing(data, scope, &window, &live, fraction)?
        }
        _ => (0., None),
    };
    let before = if exact.is_some() { 0. } else { before };
    Ok(Some(Picks {
        margin: margin_wanted.min(earliest),
        margin_wanted,
        time_zero,
        replaced,
        shift,
        substituted,
        before,
        landed,
        exact,
    }))
}

/// For `amplitude`: how far time zero lies before the sample it was put
/// on, and where it landed on the mean trace.
///
/// The global scope picked on the mean trace, and takes its fraction of a
/// sample. Per trace, it is the median over the live traces, so that every
/// trace keeps the same one and they still share a travel-time axis.
fn amplitude_landing(
    data: &Array2<f32>,
    scope: Scope,
    window: &Window,
    live: &[bool],
    fraction: f32,
) -> Result<(f32, Option<Landing>), String> {
    let stack = data
        .mean_axis(Axis(1))
        .ok_or("cannot pick time zero in a radargram without traces")?;
    let at = |fraction: f32| amplitude_onset(stack.view(), window, fraction);
    let Some(onset) = at(fraction) else {
        return Ok((0., None));
    };
    let before = match scope {
        Scope::Global => onset.before,
        Scope::Trace | Scope::Smooth => {
            let traces: Vec<ArrayView1<f32>> = data
                .columns()
                .into_iter()
                .zip(live)
                .filter(|(_, live)| **live)
                .map(|(trace, _)| trace)
                .collect();
            median(
                traces
                    .par_iter()
                    .filter_map(|trace| amplitude_onset(*trace, window, fraction))
                    .map(|onset| onset.before)
                    .collect(),
            )
        }
    };
    let time = |onset: Option<AmplitudeOnset>| onset.map(|o| o.at as f32 - o.before);
    let spread = match (
        time(at(fraction / SENSITIVITY)),
        time(at(fraction * SENSITIVITY)),
    ) {
        (Some(early), Some(late)) => late - early,
        // The larger fraction is not reached before the peak, or the
        // smaller one only in the noise: as unstable as it gets.
        _ => f32::INFINITY,
    };
    let landed = Landing {
        to_peak: onset.peak as f32 - (onset.at as f32 - onset.before),
        spread,
        unstable: spread > window.half_period as f32 / 2.,
    };
    Ok((before, Some(landed)))
}

/// Locate the direct wave from every trace's own first strong lobe, and
/// tell which traces have one.
///
/// Per trace rather than from the stack, because a direct wave that
/// wanders between traces smears out in the stack, and a later reflector
/// that does not wander can then outweigh it. Percentiles over the traces
/// make the window wide enough for the wander without letting a few odd
/// traces stretch it.
///
/// A trace is dead -- `false` in the returned mask -- when it is flat or
/// its amplitude is under a tenth of the typical trace's. Dead traces are
/// left out here, since their noise would drag the window around, and have
/// no pick of their own. `Ok(None)` when every trace is flat.
fn find_window(data: &Array2<f32>) -> Result<Option<(Window, Vec<bool>)>, String> {
    let n = data.shape()[0];
    if n < 5 {
        return Err("too few samples to pick time zero".into());
    }
    let traces: Vec<ArrayView1<f32>> = data.columns().into_iter().collect();
    let waves: Vec<Option<DirectWave>> = traces.par_iter().map(|t| direct_wave(*t)).collect();
    let amplitudes: Vec<f32> = waves.iter().flatten().map(|w| w.amplitude).collect();
    if amplitudes.is_empty() {
        return Ok(None);
    }
    let alive = 0.1 * median(amplitudes);
    let live: Vec<bool> = waves
        .iter()
        .map(|w| w.as_ref().is_some_and(|w| w.amplitude >= alive))
        .collect();
    let features: Vec<&DirectWave> = waves
        .iter()
        .flatten()
        .filter(|w| w.amplitude >= alive)
        .collect();
    let column = |f: fn(&DirectWave) -> usize| -> Vec<f32> {
        features.iter().map(|x| f(x) as f32).collect()
    };
    let onsets = column(|x| x.onset);
    let peaks = column(|x| x.peak);
    let half_period = (median(column(|x| x.half_period)).round() as usize).max(1);
    let peak = median(peaks.clone()).round() as usize;
    let earliest_onset = percentile(onsets, 0.05).round() as usize;
    let latest_peak = percentile(peaks, 0.95).round() as usize;
    let noise_end = earliest_onset.saturating_sub(half_period).min(peak);
    let end = (latest_peak + 2 * half_period + 1).min(n);

    // A vote rather than the mean trace's sign, so that a few traces with
    // a large opposite lobe cannot decide it, and traces that wander do not
    // cancel out.
    let voters: Vec<ArrayView1<f32>> = traces
        .iter()
        .zip(&live)
        .filter(|(_, live)| **live)
        .map(|(t, _)| *t)
        .collect();
    let positive = voters
        .par_iter()
        .filter(|trace| {
            let dc = median(trace.iter().copied().collect());
            let largest = trace
                .slice(ndarray::s![noise_end..end])
                .iter()
                .map(|v| v - dc)
                .fold(0_f32, |a, v| if v.abs() > a.abs() { v } else { a });
            largest > 0.
        })
        .count();
    let window = Window {
        noise_end,
        half_period,
        end,
        polarity: if 2 * positive >= voters.len() {
            1.
        } else {
            -1.
        },
    };
    Ok(Some((window, live)))
}

/// One trace's direct wave, roughly.
struct DirectWave {
    onset: usize,
    /// The first lobe to reach half the trace's maximum.
    peak: usize,
    half_period: usize,
    /// The trace's largest absolute value, above its DC level.
    amplitude: f32,
}

/// A trace's direct wave. `None` for a flat trace.
///
/// The first lobe to reach half the maximum, not the maximum itself: a
/// strong surface or bed return later in the record must not win.
fn direct_wave(trace: ArrayView1<f32>) -> Option<DirectWave> {
    let n = trace.len();
    // Late samples are mostly near the DC level, so the median finds it
    // regardless of how strong the direct wave is.
    let dc = median(trace.iter().copied().collect());
    let centred = trace.mapv(|v| v - dc);
    let max = centred.fold(0_f32, |a, &b| a.max(b.abs()));
    if max <= 0. || !max.is_finite() {
        return None;
    }
    let first = centred.iter().position(|&v| v.abs() >= 0.5 * max)?;
    let mut peak = first;
    while peak + 1 < n && centred[peak + 1].abs() > centred[peak].abs() {
        peak += 1;
    }

    // Half a period: the distance to the opposite lobe, which is the first
    // opposite-signed value at least half the peak's size, climbed to its
    // extreme. Smaller sign flips on the way are not a lobe: on a trace
    // whose samples zig-zag (interleaved sampling gone wrong), taking the
    // first flip would make half a period one or two samples.
    let positive = centred[peak] > 0.;
    let is_opposite = |v: f32| (v > 0.) != positive && v.abs() >= 0.5 * centred[peak].abs();
    let mut opposite = peak;
    if let Some(start) = (peak + 1..n).find(|&i| is_opposite(centred[i])) {
        opposite = start;
        for i in start + 1..n {
            if (centred[i] > 0.) == positive {
                break;
            }
            if centred[i].abs() > centred[opposite].abs() {
                opposite = i;
            }
        }
    }
    let half_period = (opposite - peak).max(1);
    let onset = aic_onset(centred.slice(ndarray::s![..(peak + half_period + 1).min(n)]))
        .unwrap_or(peak)
        .min(peak);
    Some(DirectWave {
        onset,
        peak,
        half_period,
        amplitude: max,
    })
}

/// Pick one trace, or the stack. `None` when the method finds nothing.
fn pick_trace(
    trace: ArrayView1<f32>,
    method: Method,
    window: &Window,
    sigma: f32,
    fraction: f32,
) -> Option<usize> {
    let n = trace.len();
    let noise = trace.slice(ndarray::s![..window.noise_end.min(n)]);
    let (mean, std) = if noise.len() >= MIN_NOISE_SAMPLES {
        (noise.mean().unwrap_or(0.), noise.std(1.))
    } else {
        (median(trace.iter().copied().collect()), 0.)
    };
    let centred = trace.mapv(|v| v - mean);

    // This trace's own direct-wave peak: the largest value with the
    // radargram's polarity, so it cannot jump to an opposite lobe of
    // similar size. `max_by` would return the last of equal values; the
    // first sample of a clipped plateau is the one wanted.
    let start = window.noise_end.min(n);
    let end = window.end.min(n);
    let mut peak = start;
    for i in start..end {
        if centred[i] * window.polarity > centred[peak] * window.polarity {
            peak = i;
        }
    }
    let segment_end = (peak + window.half_period + 1).min(n);
    // A quarter period, at least 3 samples: how long a real onset stays out
    // of the noise at the least.
    let run = (window.half_period / 2).max(3);

    match method {
        Method::Legacy => None,
        Method::MaxPeak => Some(peak),
        Method::Amplitude => amplitude_onset(trace, window, fraction).map(|onset| onset.at),
        Method::FirstBreak => sustained_from(centred.view(), start, peak, sigma * std, run),
        Method::Aic => {
            let split = aic_onset(centred.slice(ndarray::s![..segment_end]))?;
            sustained_from(centred.view(), split, peak, 3. * std, run).or(Some(split))
        }
        Method::Coppens => {
            // Half a period: a longer window moves the steepest rise of
            // the ratio from the onset towards the energy peak.
            let w = window.half_period.max(2);
            // Stabilises the ratio in the noise, where both energies are
            // small; proportional to the noise energy of one window.
            let beta = (w as f32 * std * std).max(f32::MIN_POSITIVE);
            let rise = coppens_onset(
                centred.slice(ndarray::s![..segment_end]),
                w,
                beta,
                start,
                3. * std,
            )?;
            // An isolated blip also makes the ratio jump; move on to where
            // the signal stays out of the noise.
            sustained_from(centred.view(), rise, peak, 3. * std, run).or(Some(rise))
        }
    }
}

/// Where a trace's direct wave rises past a fraction of its largest value.
#[derive(Debug, Clone, Copy, PartialEq)]
struct AmplitudeOnset {
    /// The first sample past the threshold.
    at: usize,
    /// How far before `at` the threshold is crossed, in samples, from the
    /// straight line between `at` and the sample before it: from 0 up to 1.
    before: f32,
    /// The direct wave's largest absolute value.
    peak: usize,
    /// The trace's level before the direct wave, and the threshold above
    /// it, for [`exact_onset`].
    level: f32,
    threshold: f32,
}

/// The first sample where the trace leaves its level before the direct
/// wave by more than `fraction` of the direct wave's largest value, and
/// stays out for most of a quarter period.
///
/// Relative to the wave rather than to the noise, because on a quiet
/// record -- or on the stack, whose noise is smaller than any trace's by
/// the square root of their number -- a precursor of a thousandth of the
/// wave is already many noise standard deviations, and no one would put
/// time zero there by eye. The level is the median of the record before
/// the window, which removes a DC offset without being moved by a few
/// spikes. The threshold is never under three noise standard deviations,
/// so that on a weak trace noise does not start the wave either.
///
/// A clipped wave still works: the threshold is crossed on its rising
/// edge, below the clipping.
fn amplitude_onset(
    trace: ArrayView1<f32>,
    window: &Window,
    fraction: f32,
) -> Option<AmplitudeOnset> {
    let n = trace.len();
    let start = window.noise_end.min(n);
    let end = window.end.min(n);
    let noise = trace.slice(ndarray::s![..start]);
    let (level, std) = if noise.len() >= MIN_NOISE_SAMPLES {
        (median(noise.to_vec()), noise.std(1.))
    } else {
        (median(trace.to_vec()), 0.)
    };
    let centred = trace.mapv(|v| v - level);
    let mut peak = start;
    for i in start..end {
        if centred[i].abs() > centred[peak].abs() {
            peak = i;
        }
    }
    let largest = centred.get(peak)?.abs();
    if largest <= 0. {
        return None;
    }
    let threshold = (fraction * largest).max(3. * std);
    let run = (window.half_period / 2).max(3);
    let at = sustained_from(centred.view(), start, peak, threshold, run)?;
    let before = match at.checked_sub(1).map(|i| centred[i].abs()) {
        // The previous sample is past the threshold when it was an
        // isolated one: the crossing is not between the two.
        Some(previous) if previous < threshold => {
            let current = centred[at].abs();
            (current - threshold) / (current - previous)
        }
        _ => 0.,
    };
    Some(AmplitudeOnset {
        at,
        before,
        peak,
        level,
        threshold,
    })
}

/// Where the threshold of `onset` is crossed, in samples from the top,
/// on the trace interpolated as [`apply_fractional_shifts`] does.
///
/// The straight line of [`AmplitudeOnset::before`] is off by up to a tenth
/// of a sample on a curved rise, by an amount that depends on where the
/// samples fall, so it would bring back a little of the pattern the
/// subsample shift removes.
fn exact_onset(trace: ArrayView1<f32>, onset: &AmplitudeOnset) -> f32 {
    let linear = onset.at as f32 - onset.before;
    if onset.at == 0 || onset.before == 0. {
        return linear;
    }
    let n = trace.len() as isize;
    let value_at = |position: f64| -> f64 {
        let whole = position.floor();
        let kernel = sinc_kernel(position - whole);
        let first = whole as isize + 1 - SINC_HALF_TAPS as isize;
        kernel
            .iter()
            .enumerate()
            .map(|(t, w)| {
                let i = (first + t as isize).clamp(0, n - 1) as usize;
                w * (trace[i] - onset.level) as f64
            })
            .sum::<f64>()
            .abs()
    };
    let threshold = onset.threshold as f64;
    let (mut below, mut above) = ((onset.at - 1) as f64, onset.at as f64);
    // Interpolated, the trace may cross more than once between the two
    // samples; bisection finds one of the crossings, and either is between
    // the samples the straight line used.
    for _ in 0..30 {
        let middle = 0.5 * (below + above);
        if value_at(middle) > threshold {
            above = middle;
        } else {
            below = middle;
        }
    }
    above as f32
}

/// The first sample in `from..=to` that starts a sustained excursion beyond
/// `threshold`: it and at least two thirds of the `run` samples from it
/// exceed it. A few isolated samples before the real arrival -- noise
/// spikes, or a mistimed interleaved sampling series -- then do not count
/// as the onset.
fn sustained_from(
    centred: ArrayView1<f32>,
    from: usize,
    to: usize,
    threshold: f32,
    run: usize,
) -> Option<usize> {
    let n = centred.len();
    let beyond = |i: usize| centred[i].abs() > threshold;
    (from..=to.min(n.saturating_sub(1))).find(|&i| {
        let end = (i + run).min(n);
        beyond(i) && 3 * (i..end).filter(|&j| beyond(j)).count() >= 2 * (end - i)
    })
}

/// The first sample of the second segment in the split that minimises
///
/// `AIC(k) = k ln var(x[..k]) + (n - k - 1) ln var(x[k..])`
///
/// Scale-free: multiplying `x` adds the same constant to every `k`.
fn aic_onset(x: ArrayView1<f32>) -> Option<usize> {
    let n = x.len();
    if n < 5 {
        return None;
    }
    let x: Vec<f64> = x.iter().map(|&v| v as f64).collect();
    let mut sum = vec![0_f64; n + 1];
    let mut sum2 = vec![0_f64; n + 1];
    for i in 0..n {
        sum[i + 1] = sum[i] + x[i];
        sum2[i + 1] = sum2[i] + x[i] * x[i];
    }
    let variance = |a: usize, b: usize| {
        let len = (b - a) as f64;
        let mean = (sum[b] - sum[a]) / len;
        ((sum2[b] - sum2[a]) / len - mean * mean).max(0.)
    };
    // A floor relative to the whole segment: constant (e.g. zero-padded)
    // noise would otherwise be ln 0, and a fixed floor would not scale.
    let floor = (variance(0, n) * 1e-12).max(f64::MIN_POSITIVE);
    (2..n - 1)
        .map(|k| {
            let aic = k as f64 * (variance(0, k) + floor).ln()
                + (n - k - 1) as f64 * (variance(k, n) + floor).ln();
            (k, aic)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k)
}

/// Where the edge-preserving-smoothed energy ratio `E1 / (E2 + beta)`
/// rises into the direct wave, with `E1` the energy of the last `w`
/// samples and `E2` the energy since the start.
///
/// The ratio rises in steps, each a run of consecutive increases placed at
/// its steepest sample. The largest is the direct wave. An earlier step is
/// where the wave starts instead when it is at least [`LEADING_LOBE_RISE`]
/// of the largest, and the signal from it to the largest stays beyond
/// `threshold` for two thirds of the samples. On a quiet record a weak
/// leading lobe lifts the ratio about as much as the wave does, and the
/// steepest rise then took the lobe on some traces and the wave on others.
/// A noise bump after a short quiet stretch can lift it as much too, but
/// falls back into the noise before the wave.
///
/// Only steps from `from` on count: the start of the noise window. Before
/// it `E2` is so small that one sample makes the ratio leap.
fn coppens_onset(
    x: ArrayView1<f32>,
    w: usize,
    beta: f32,
    from: usize,
    threshold: f32,
) -> Option<usize> {
    let n = x.len();
    if n < w + 2 {
        return None;
    }
    let energy: Vec<f64> = x.iter().map(|&v| (v as f64).powi(2)).collect();
    let mut cumulative = vec![0_f64; n + 1];
    for i in 0..n {
        cumulative[i + 1] = cumulative[i] + energy[i];
    }
    let ratio: Vec<f64> = (0..n)
        .map(|i| {
            let e1 = cumulative[i + 1] - cumulative[(i + 1).saturating_sub(w)];
            let e2 = cumulative[i + 1];
            e1 / (e2 + beta as f64)
        })
        .collect();
    let smooth = edge_preserving_smooth(&ratio, w);

    struct Step {
        at: usize,
        steepest: f64,
        size: f64,
    }
    let mut steps: Vec<Step> = Vec::new();
    let mut rising = false;
    for i in from.max(1)..n {
        let rise = smooth[i] - smooth[i - 1];
        if rise <= 0. {
            rising = false;
            continue;
        }
        if !rising {
            steps.push(Step {
                at: i,
                steepest: rise,
                size: 0.,
            });
            rising = true;
        }
        let step = steps.last_mut()?;
        step.size += rise;
        if rise > step.steepest {
            step.at = i;
            step.steepest = rise;
        }
    }
    let wave = steps
        .iter()
        .max_by(|a, b| a.size.total_cmp(&b.size).then(b.at.cmp(&a.at)))?;
    let beyond = |i: usize| x[i].abs() > threshold;
    let attached =
        |at: usize| 3 * (at..wave.at).filter(|&i| beyond(i)).count() >= 2 * (wave.at - at);
    let lobe = steps
        .iter()
        .take_while(|s| s.at < wave.at)
        .find(|s| s.size >= LEADING_LOBE_RISE * wave.size && attached(s.at));
    Some(lobe.unwrap_or(wave).at)
}

/// For each sample, the mean of the least variable `w`-long window that
/// contains it. Smooths noise without rounding off a step.
fn edge_preserving_smooth(x: &[f64], w: usize) -> Vec<f64> {
    let n = x.len();
    let w = w.min(n).max(1);
    let stats: Vec<(f64, f64)> = (0..=n - w)
        .map(|start| {
            let window = &x[start..start + w];
            let mean = window.iter().sum::<f64>() / w as f64;
            let var = window.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / w as f64;
            (mean, var)
        })
        .collect();
    (0..n)
        .map(|i| {
            let first = i.saturating_sub(w - 1);
            let last = i.min(n - w);
            (first..=last)
                .map(|s| stats[s])
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(mean, _)| mean)
                .unwrap_or(x[i])
        })
        .collect()
}

/// The median of the values within `half_window` traces of `i`, and how
/// far from it a value may be: `tolerance`, or three robust standard
/// deviations if more. Widens until there is something to compare with, so
/// a long run of failed picks still gets a value; `None` when nothing is.
fn neighbourhood(
    values: &[Option<f32>],
    i: usize,
    half_window: usize,
    tolerance: f32,
) -> Option<(f32, f32)> {
    let mut half = half_window;
    loop {
        let near: Vec<f32> = values[i.saturating_sub(half)..(i + half + 1).min(values.len())]
            .iter()
            .flatten()
            .copied()
            .collect();
        if !near.is_empty() {
            let centre = median(near.clone());
            let mad = median(near.iter().map(|v| (v - centre).abs()).collect());
            return Some((centre, (3. * 1.4826 * mad).max(tolerance)));
        }
        if half >= values.len() {
            return None;
        }
        half *= 2;
    }
}

/// Replace the per-trace picks that failed or went wrong.
///
/// `anchors` is a second feature of the same trace's direct wave -- its
/// peak for a pick of the start, its start for a pick of the peak. The
/// timing of the direct wave may jump from trace to trace, which is what a
/// per-trace correction is for, but its shape does not, so the distance
/// between the two features stays put. A pick is wrong when it is far from
/// its neighbours' picks *and* its distance to its own anchor is unlike
/// theirs; far from its neighbours alone is the jump being corrected. A
/// wrong or missing pick is rebuilt from its own anchor and the
/// neighbours' distance, which keeps the trace's jitter, or from the
/// neighbours' picks when the anchor failed too.
///
/// Returns the picks and how many were replaced, or `None` if every pick
/// is missing.
fn replace_outliers(
    picks: &[Option<usize>],
    anchors: &[Option<usize>],
    half_window: usize,
    tolerance: f32,
) -> Option<(Vec<usize>, usize)> {
    if picks.iter().all(Option::is_none) {
        return None;
    }
    let as_f32 = |v: &Option<usize>| v.map(|p| p as f32);
    let times: Vec<Option<f32>> = picks.iter().map(as_f32).collect();
    let distances: Vec<Option<f32>> = picks
        .iter()
        .zip(anchors)
        .map(|(p, a)| Some(as_f32(p)? - as_f32(a)?))
        .collect();

    let mut replaced = 0;
    let out = (0..picks.len())
        .map(|i| {
            let (time_centre, time_limit) =
                neighbourhood(&times, i, half_window, tolerance).unwrap_or_default();
            let distance = neighbourhood(&distances, i, half_window, tolerance);
            let shape_is_off = match (distances[i], distance) {
                (Some(d), Some((centre, limit))) => (d - centre).abs() > limit,
                _ => true,
            };
            match picks[i] {
                Some(p) if (p as f32 - time_centre).abs() <= time_limit || !shape_is_off => p,
                _ => {
                    replaced += 1;
                    match (anchors[i], distance) {
                        (Some(anchor), Some((centre, _))) => {
                            (anchor as f32 + centre).round().max(0.) as usize
                        }
                        _ => time_centre.round() as usize,
                    }
                }
            }
        })
        .collect();
    Some((out, replaced))
}

/// The median of the `window` values centred on each one (fewer at the
/// ends), rounded to a sample.
fn running_median(values: &[usize], window: usize) -> Vec<usize> {
    let half = window / 2;
    (0..values.len())
        .map(|i| {
            let near = &values[i.saturating_sub(half)..(i + half + 1).min(values.len())];
            median(near.iter().map(|&v| v as f32).collect()).round() as usize
        })
        .collect()
}

/// [`running_median`] without the rounding.
fn running_median_f32(values: &[f32], window: usize) -> Vec<f32> {
    let half = window / 2;
    (0..values.len())
        .map(|i| median(values[i.saturating_sub(half)..(i + half + 1).min(values.len())].to_vec()))
        .collect()
}

/// The mean of the `window` values centred on each one (fewer at the
/// ends).
fn running_mean(values: &[f32], window: usize) -> Vec<f32> {
    let half = window / 2;
    (0..values.len())
        .map(|i| {
            let near = &values[i.saturating_sub(half)..(i + half + 1).min(values.len())];
            near.iter().sum::<f32>() / near.len() as f32
        })
        .collect()
}

/// Move each trace up by `starts[i]` samples, a fraction of a sample
/// included: row `k` of trace `i` is the trace at `starts[i] + k`.
///
/// Between samples, the trace is interpolated with a Kaiser-windowed sinc
/// of [`SINC_HALF_TAPS`] taps on each side, which keeps the amplitude of
/// everything up to well past the band of any antenna. Not linearly: a
/// linear interpolation is a low-pass filter whose strength depends on the
/// fraction, so the amplitude would change from trace to trace with it and
/// make bands of its own. A whole-sample shift is copied as it is.
///
/// The output is as long as the shortest trace leaves, less the taps the
/// last row needs below it, so that no trace is padded at the bottom.
/// Above the first sample, a trace is continued with its first value;
/// only a margin that reaches within the taps of the top of the record
/// uses it.
pub fn apply_fractional_shifts(data: &Array2<f32>, starts: &[f32]) -> Array2<f32> {
    let n = data.shape()[0];
    let latest = starts.iter().copied().fold(0., f32::max);
    let height = (n as f32 - latest).floor() as isize - SINC_HALF_TAPS as isize;
    let height = height.max(1) as usize;
    let columns: Vec<Vec<f32>> = data
        .columns()
        .into_iter()
        .collect::<Vec<_>>()
        .into_par_iter()
        .zip(starts)
        .map(|(trace, &start)| {
            let whole = start.floor();
            let fraction = (start - whole) as f64;
            let whole = whole as isize;
            let at = |i: isize| trace[i.clamp(0, n as isize - 1) as usize];
            if fraction == 0. {
                return (0..height as isize).map(|k| at(whole + k)).collect();
            }
            let kernel = sinc_kernel(fraction);
            let first = 1 - SINC_HALF_TAPS as isize;
            (0..height as isize)
                .map(|k| {
                    kernel
                        .iter()
                        .enumerate()
                        .map(|(t, w)| w * at(whole + k + first + t as isize) as f64)
                        .sum::<f64>() as f32
                })
                .collect()
        })
        .collect();
    let mut out = Array2::<f32>::zeros((height, data.shape()[1]));
    for (mut column, values) in out.columns_mut().into_iter().zip(columns) {
        column.assign(&ndarray::Array1::from(values));
    }
    out
}

/// The weights of the samples `1 - SINC_HALF_TAPS ..= SINC_HALF_TAPS`
/// around a position `fraction` (0 to 1) past a sample, normalised to sum
/// to one so that a constant stays constant.
fn sinc_kernel(fraction: f64) -> Vec<f64> {
    let half = SINC_HALF_TAPS as f64;
    let weights: Vec<f64> = (1 - SINC_HALF_TAPS as isize..=SINC_HALF_TAPS as isize)
        .map(|i| {
            let x = i as f64 - fraction;
            let sinc = if x == 0. {
                1.
            } else {
                (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
            };
            let r = (1. - (x / half).powi(2)).max(0.);
            sinc * bessel_i0(SINC_KAISER_BETA * r.sqrt()) / bessel_i0(SINC_KAISER_BETA)
        })
        .collect();
    let sum: f64 = weights.iter().sum();
    weights.into_iter().map(|w| w / sum).collect()
}

/// The modified Bessel function of the first kind, order zero, by its
/// power series; to double precision within 30 terms for the arguments of
/// a Kaiser window.
fn bessel_i0(x: f64) -> f64 {
    let mut term = 1.;
    let mut sum = 1.;
    for k in 1..30 {
        term *= (x / (2. * k as f64)).powi(2);
        sum += term;
    }
    sum
}

/// The `q` quantile (0 to 1) by the nearest rank.
fn percentile(mut values: Vec<f32>, q: f32) -> f32 {
    if values.is_empty() {
        return 0.;
    }
    values.sort_by(f32::total_cmp);
    values[((values.len() - 1) as f32 * q).round() as usize]
}

fn median(mut values: Vec<f32>) -> f32 {
    if values.is_empty() {
        return 0.;
    }
    values.sort_by(f32::total_cmp);
    let mid = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[mid - 1] + values[mid]) / 2.
    } else {
        values[mid]
    }
}

/// Shift each trace up by its pick and trim the bottom to the shortest
/// result, so that no trace is padded with zeros (#6).
pub fn apply_shifts(data: &Array2<f32>, shifts: &[usize]) -> Array2<f32> {
    let max_shift = shifts.iter().copied().max().unwrap_or(0);
    let height = data.shape()[0].saturating_sub(max_shift);
    let mut out = Array2::<f32>::zeros((height, data.shape()[1]));
    for ((mut column, trace), &shift) in out
        .columns_mut()
        .into_iter()
        .zip(data.columns())
        .zip(shifts)
    {
        column.assign(&trace.slice(ndarray::s![shift..shift + height]));
    }
    out
}

/// Pick time zero with `method` and crop each trace to it.
///
/// With [`Scope::Trace`] each trace is cropped by its own
/// pick, and the bottom is trimmed to the shortest trace so that none
/// is padded with zeros (#6). `legacy` goes to
/// [`run_zero_corr_legacy`] and supports only the global scope.
pub(crate) fn run_zero_corr(
    gpr: &mut GPR,
    settings: &Settings,
    factor: f32,
) -> Result<StepReport, String> {
    let Settings {
        method,
        scope,
        time_zero: reference,
        margin,
        window,
        ..
    } = *settings;
    if method == Method::Legacy {
        if scope != Scope::Global {
            return Err("the legacy method only has a global scope".into());
        }
        return run_zero_corr_legacy(gpr, factor);
    }
    let name = format!("zero_corr({method}, {scope})");
    let step_ns = gpr.metadata.time_window / gpr.height() as f32;
    let Some(picks) = pick(&gpr.data, settings, step_ns)? else {
        return Ok(StepReport::new(
            name,
            "Every trace is flat; nothing was cropped",
        ));
    };
    let crops = picks.crops();

    // On the recording clock, from the crop before this one, because the
    // picks index the data as it is now. Time zero is a position and is
    // assigned; the crop accumulates, since a pipeline may crop more
    // than once.
    let removed = match &picks.exact {
        Some(exact) => {
            let time_zero_ns: Vec<f32> = gpr
                .twtt_crop_ns()
                .iter()
                .zip(exact)
                .map(|(crop, t0)| crop + t0 * step_ns)
                .collect();
            let starts: Vec<f32> = exact.iter().map(|t0| t0 - picks.margin as f32).collect();
            let height = gpr.height();
            gpr.crop_samples_between(apply_fractional_shifts(&gpr.data, &starts), &starts)?;
            gpr.set_time_zero_ns(time_zero_ns)?;
            let (min, max) = starts
                .iter()
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &s| {
                    (lo.min(s), hi.max(s))
                });
            format!(
                "moved each trace up by {min:.2}-{max:.2} samples, between samples with a \
                 windowed sinc so that time zero is on a row in every trace, and trimmed the \
                 bottom by up to {} rows so that no trace is zero-padded",
                (height as f32 - gpr.height() as f32 - min).floor()
            )
        }
        None => {
            let time_zero_ns: Vec<f32> = gpr
                .twtt_crop_ns()
                .iter()
                .zip(&picks.time_zero)
                .map(|(crop, t0)| crop + (*t0 as f32 - picks.before) * step_ns)
                .collect();
            gpr.crop_samples(apply_shifts(&gpr.data, &crops), &crops)?;
            gpr.set_time_zero_ns(time_zero_ns)?;
            removed_rows(&crops)
        }
    };
    let placed = if picks.shift == 0 {
        String::new()
    } else {
        format!(
            "; time zero is at the {reference}, {} samples ({:.2} ns) from the traces' \
             aligned picks (the median distance over the traces)",
            picks.shift,
            picks.shift as f32 * step_ns
        )
    };
    let mut kept = format!(
        "; kept {} rows ({:.2} ns) above time zero (margin={margin})",
        picks.margin,
        picks.margin as f32 * step_ns
    );
    if picks.margin < picks.margin_wanted {
        kept += &format!(
            ", not {}, because a trace has no more record above its time zero",
            picks.margin_wanted
        );
    }
    let smoothed = match scope {
        Scope::Smooth if picks.exact.is_some() => format!(
            "; picks smoothed by a running median over {window} traces and then a running mean \
             over {SUBSAMPLE_MEAN_WINDOW}"
        ),
        Scope::Smooth => {
            format!("; picks smoothed by a running median over {window} traces")
        }
        _ => String::new(),
    };
    let outliers = match scope {
        Scope::Global => String::new(),
        Scope::Trace | Scope::Smooth => format!(
            "; {} of {} picks were outliers or failed and were replaced by their neighbours' \
             median",
            picks.replaced,
            picks.time_zero.len()
        ),
    };
    let on_row = match picks.exact {
        Some(_) => format!("on row {} in every trace", picks.margin),
        None => format!("{:.2} samples before the first row it kept", picks.before),
    };
    let landed = match picks.landed {
        Some(landed) => format!(
            "; time zero is {on_row}, and {:.2} ns before \
             the mean trace's largest value; at {:.2} and {:.2} times the fraction, it moves by \
             {:.2} ns",
            landed.to_peak * step_ns,
            1. / SENSITIVITY,
            SENSITIVITY,
            landed.spread * step_ns,
        ),
        None => String::new(),
    };
    let event = format!("Picked time zero and {removed}{placed}{kept}{outliers}{smoothed}{landed}");
    let unstable = picks
        .landed
        .is_some_and(|landed| landed.unstable)
        .then_some(
            "Time zero depends on the fraction: something before the direct wave is close to the \
         threshold, and the onset moves by more than a quarter period between a fraction \
         slightly smaller and slightly larger. Check where time zero landed",
        );
    Ok(match (&picks.substituted, unstable) {
        (Some(why), _) => StepReport::warning(name, format!("{why}. {event}")),
        (None, Some(why)) => StepReport::warning(name, format!("{why}. {event}")),
        (None, None) => StepReport::new(name, event),
    })
}

/// What a crop by whole rows removed, for the log.
fn removed_rows(crops: &[usize]) -> String {
    let (min, max) = (
        crops.iter().copied().min().unwrap_or(0),
        crops.iter().copied().max().unwrap_or(0),
    );
    if min == max {
        format!("removed the first {min} rows")
    } else {
        format!(
            "removed the first {min}-{max} rows per trace and trimmed the bottom by up to {} \
             rows so that no trace is zero-padded",
            max - min
        )
    }
}

/// The pre-0.7 `zero_corr`: crop every trace at the first sample where
/// the mean trace jumps by more than `factor` times half its standard
/// deviation, and subtract the mean of what came before.
pub(crate) fn run_zero_corr_legacy(gpr: &mut GPR, factor: f32) -> Result<StepReport, String> {
    // A rise needs two samples, and the standard deviation below one more
    // than its one degree of freedom.
    if gpr.height() < 2 {
        return Ok(StepReport::warning(
            "zero_corr(legacy, global)",
            "A trace of one sample has no first rise to find; nothing was cropped",
        ));
    }
    let mean_trace = gpr
        .data
        .mean_axis(Axis(1))
        .ok_or("zero_corr(legacy) needs at least one trace")?;

    let threshold = 0.5 * mean_trace.std(1.0) * factor;

    let mut first_rise = 0_isize;

    for i in 1..mean_trace.shape()[0] {
        if (mean_trace[i] - mean_trace[i - 1]).abs() > threshold {
            first_rise = i as isize;
            break;
        };
    }

    if first_rise == 0 {
        return Ok(StepReport::new(
            "zero_corr(legacy, global)",
            "Found no first rise in the mean trace; nothing was cropped",
        ));
    };

    let mean_silent_val = mean_trace
        .slice_axis(Axis(0), Slice::new(0, Some(first_rise), 1))
        .mean()
        .unwrap();

    // Time zero is taken to be the first sample kept.
    gpr.crop_samples(
        gpr.data
            .slice_axis(Axis(0), Slice::new(first_rise, None, 1))
            .to_owned(),
        &vec![first_rise as usize; gpr.width()],
    )?;
    gpr.set_time_zero_ns(gpr.twtt_crop_ns().to_vec())?;
    gpr.data -= mean_silent_val;

    Ok(StepReport::new(
        "zero_corr(legacy, global)",
        format!(
            "Applied a global zero-corr by removing the first {first_rise} rows (factor: \
             {factor})"
        ),
    ))
}

/// A synthetic trace: weak noise, then a decaying sine starting at
/// `onset`. For tests.
#[cfg(test)]
fn synthetic_trace(
    n: usize,
    onset: usize,
    amplitude: f32,
    noise: f32,
    seed: u64,
) -> ndarray::Array1<f32> {
    synthetic_trace_at(n, onset as f32, amplitude, noise, seed)
}

/// [`synthetic_trace`] with its onset between samples.
#[cfg(test)]
fn synthetic_trace_at(
    n: usize,
    onset: f32,
    amplitude: f32,
    noise: f32,
    seed: u64,
) -> ndarray::Array1<f32> {
    let mut state = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    let mut rand = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((state >> 33) as f32 / (1u64 << 31) as f32) - 0.5
    };
    ndarray::Array1::from_iter((0..n).map(|i| {
        let t = i as f32 - onset;
        let pulse = if t < 0. {
            0.
        } else {
            // One and a half cycles of a 12-sample period, decaying.
            let phase = t / 12. * std::f32::consts::TAU;
            -(phase.sin()) * (-t / 18.).exp()
        };
        amplitude * pulse + noise * rand()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpr::test_fixtures::*;

    fn settings(
        method: Method,
        scope: Scope,
        sigma: f32,
        time_zero: Reference,
        margin: Margin,
    ) -> Settings {
        Settings {
            method,
            scope,
            sigma,
            fraction: 0.01,
            time_zero,
            margin,
            window: 51,
            shift: Shift::Rows,
        }
    }
    use ndarray::Array2;

    fn radargram(onsets: &[usize], amplitude: f32) -> Array2<f32> {
        let n = 200;
        let mut data = Array2::<f32>::zeros((n, onsets.len()));
        for (j, &onset) in onsets.iter().enumerate() {
            data.column_mut(j).assign(&synthetic_trace(
                n,
                onset,
                amplitude,
                amplitude * 0.01,
                j as u64,
            ));
        }
        // A DC offset, like the 25 MHz asset has.
        data += 3. * amplitude;
        data
    }

    #[test]
    fn onset_pickers_find_the_synthetic_onset() {
        let data = radargram(&[40; 20], 1000.);
        for method in [
            Method::Aic,
            Method::FirstBreak,
            Method::Coppens,
            Method::Amplitude,
        ] {
            let picks = pick(
                &data,
                &settings(method, Scope::Trace, 5., Reference::Onset, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap();
            for &p in &picks.time_zero {
                assert!((39..=42).contains(&p), "{method}: picked {p}, onset 40");
            }
        }
        // The peak of a sine starting at 40 is a quarter period later.
        for method in [Method::MaxPeak, Method::Coppens] {
            for scope in [Scope::Global, Scope::Trace] {
                let peaks = pick(
                    &data,
                    &settings(method, scope, 5., Reference::Peak, Margin::Auto),
                    1.,
                )
                .unwrap()
                .unwrap();
                for &p in &peaks.time_zero {
                    assert!((42..=46).contains(&p), "{method}, {scope}: peak at {p}");
                }
            }
        }
    }

    #[test]
    fn max_peak_aligns_on_the_peaks_but_puts_time_zero_at_the_onset() {
        // The onsets wander, and the peaks with them.
        let onsets: Vec<usize> = (0..30).map(|i| 40 + (i * 5) % 7).collect();
        let data = radargram(&onsets, 1000.);
        let picks = pick(
            &data,
            &settings(
                Method::MaxPeak,
                Scope::Trace,
                5.,
                Reference::Onset,
                Margin::Auto,
            ),
            1.,
        )
        .unwrap()
        .unwrap();
        assert!((-5..=-2).contains(&picks.shift), "{}", picks.shift);
        for (p, o) in picks.time_zero.iter().zip(&onsets) {
            assert!(p.abs_diff(*o) <= 1, "time zero {p}, onset {o}");
        }
        assert_eq!(picks.margin, 0);
    }

    #[test]
    fn scaling_or_clipping_does_not_move_the_pick() {
        let onsets: Vec<usize> = (0..30).map(|i| 40 + i % 4).collect();
        let data = radargram(&onsets, 1.);
        let scaled = data.mapv(|v| v * 1000.);
        let clipped = data.mapv(|v| v.clamp(2.7, 3.3));
        for method in [
            Method::Aic,
            Method::FirstBreak,
            Method::Coppens,
            Method::Amplitude,
        ] {
            let base = pick(
                &data,
                &settings(method, Scope::Trace, 5., Reference::Onset, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap()
            .time_zero;
            assert_eq!(
                base,
                pick(
                    &scaled,
                    &settings(method, Scope::Trace, 5., Reference::Onset, Margin::Auto),
                    1.
                )
                .unwrap()
                .unwrap()
                .time_zero,
                "{method} moved when scaled"
            );
            let clip = pick(
                &clipped,
                &settings(method, Scope::Trace, 5., Reference::Onset, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap()
            .time_zero;
            for (a, b) in base.iter().zip(&clip) {
                assert!(
                    a.abs_diff(*b) <= 1,
                    "{method} moved from {a} to {b} when clipped"
                );
            }
        }
    }

    #[test]
    fn per_trace_picks_follow_the_traces() {
        let onsets: Vec<usize> = (0..30).map(|i| 40 + i % 4).collect();
        let data = radargram(&onsets, 1000.);
        let picks = pick(
            &data,
            &settings(
                Method::Aic,
                Scope::Trace,
                5.,
                Reference::Onset,
                Margin::Auto,
            ),
            1.,
        )
        .unwrap()
        .unwrap();
        for (p, o) in picks.time_zero.iter().zip(&onsets) {
            assert!(p.abs_diff(*o) <= 1, "picked {p}, onset {o}");
        }
        assert_eq!(picks.replaced, 0);
    }

    #[test]
    fn a_later_stronger_reflection_is_not_the_direct_wave() {
        // A surface return half again as strong as the direct wave, as from
        // an antenna carried above a bright surface. More than twice as
        // strong would win: the window starts at the first lobe to reach
        // half the maximum.
        let mut data = radargram(&[40; 10], 1000.);
        for (j, mut column) in data.columns_mut().into_iter().enumerate() {
            let echo = synthetic_trace(200, 120, 1500., 0., j as u64);
            column += &echo;
        }
        for method in [
            Method::MaxPeak,
            Method::Aic,
            Method::FirstBreak,
            Method::Coppens,
        ] {
            for scope in [Scope::Global, Scope::Trace] {
                let picks = pick(
                    &data,
                    &settings(method, scope, 5., Reference::Onset, Margin::Auto),
                    1.,
                )
                .unwrap()
                .unwrap();
                assert!(
                    picks.time_zero.iter().all(|&p| p < 60),
                    "{method}, {scope}: {:?}",
                    picks.time_zero
                );
            }
        }
    }

    #[test]
    fn outliers_are_replaced_and_jitter_is_kept() {
        // Onsets that jump by up to 8 samples, with the peak 5 after each.
        let onsets: Vec<usize> = (0..40).map(|i| 40 + (i * 7) % 9).collect();
        let peaks: Vec<Option<usize>> = onsets.iter().map(|o| Some(o + 5)).collect();
        let mut picks: Vec<Option<usize>> = onsets.iter().map(|&o| Some(o)).collect();
        picks[10] = Some(70);
        picks[20] = None;
        let (out, replaced) = replace_outliers(&picks, &peaks, 5, 2.).unwrap();
        assert_eq!(replaced, 2);
        // Rebuilt from their own peaks, not from the neighbours.
        assert_eq!(out[10], onsets[10]);
        assert_eq!(out[20], onsets[20]);
        // Every real jump survives.
        for i in (0..40).filter(|i| ![10, 20].contains(i)) {
            assert_eq!(out[i], onsets[i], "trace {i}");
        }
        // Without an anchor, a pick is judged by its neighbours alone.
        let (out, _) = replace_outliers(&picks, &[None; 40], 5, 2.).unwrap();
        assert!((40..=48).contains(&out[10]));
        assert!(replace_outliers(&[None, None], &[None, None], 5, 2.).is_none());
    }

    #[test]
    fn no_trace_is_zero_padded_after_a_per_trace_shift() {
        // #6: the old per-trace correction padded the bottom with zeros.
        let data = Array2::from_shape_fn((10, 3), |(i, j)| (i + 1 + j) as f32);
        let out = apply_shifts(&data, &[0, 2, 1]);
        assert_eq!(out.shape(), &[8, 3]);
        assert!(out.iter().all(|&v| v != 0.));
        assert_eq!(out[[0, 1]], data[[2, 1]]);
    }

    #[test]
    fn an_auto_margin_keeps_the_whole_wavelet_above_the_peak() {
        let onsets: Vec<usize> = (0..30).map(|i| 40 + i % 3).collect();
        let data = radargram(&onsets, 1000.);
        for scope in [Scope::Global, Scope::Trace] {
            let peak = pick(
                &data,
                &settings(Method::MaxPeak, scope, 5., Reference::Peak, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap();
            // A quarter of the 12-sample period between onset and peak.
            assert!((2..=4).contains(&peak.margin), "{scope}: {}", peak.margin);
            for (crop, onset) in peak.crops().iter().zip(&onsets) {
                assert!(
                    *crop <= onset + 1,
                    "{scope}: cropped at {crop}, onset {onset}"
                );
            }
        }
        // Nothing to keep for a method that already picks the start.
        let start = pick(
            &data,
            &settings(
                Method::Coppens,
                Scope::Trace,
                5.,
                Reference::Onset,
                Margin::Auto,
            ),
            1.,
        )
        .unwrap()
        .unwrap();
        assert_eq!(start.margin, 0);
        assert_eq!(start.crops(), start.time_zero);
    }

    #[test]
    fn a_fixed_margin_is_capped_by_the_record_above_time_zero() {
        let data = radargram(&[40; 5], 1000.);
        let picks = pick(
            &data,
            &settings(
                Method::Coppens,
                Scope::Global,
                5.,
                Reference::Onset,
                Margin::Ns(10.),
            ),
            2.,
        )
        .unwrap()
        .unwrap();
        assert_eq!(picks.margin, 5, "10 ns at 2 ns per sample");
        let picks = pick(
            &data,
            &settings(
                Method::Coppens,
                Scope::Global,
                5.,
                Reference::Onset,
                Margin::Ns(1000.),
            ),
            1.,
        )
        .unwrap()
        .unwrap();
        assert_eq!(picks.margin, picks.time_zero[0]);
        assert_eq!(picks.margin_wanted, 1000);
    }

    #[test]
    fn a_small_sign_flip_after_the_peak_is_not_the_opposite_lobe() {
        // A 12-sample period, so half a period is 6, with a small
        // opposite-signed blip just after the peak, as zig-zagging samples
        // give: it used to make half a period 1 or 2 samples.
        let mut trace = synthetic_trace(200, 40, 1000., 1., 0);
        let peak = (40..60)
            .max_by(|&a, &b| trace[a].abs().total_cmp(&trace[b].abs()))
            .unwrap();
        trace[peak + 1] = -0.2 * trace[peak];
        let wave = direct_wave(trace.view()).unwrap();
        assert_eq!(wave.peak, peak);
        assert!((5..=7).contains(&wave.half_period), "{}", wave.half_period);
    }

    #[test]
    fn the_peak_keeps_the_polarity_most_traces_have() {
        // The synthetic wavelet's first lobe is negative and its largest.
        // In three traces the positive lobe after it is doubled, so it is
        // their largest absolute value: the peak must still be negative.
        let mut data = radargram(&[40; 12], 1000.);
        for j in 0..3 {
            data.column_mut(j)
                .slice_mut(ndarray::s![46..53])
                .mapv_inplace(|v| 3000. + 2. * (v - 3000.));
        }
        let picks = pick(
            &data,
            &settings(
                Method::MaxPeak,
                Scope::Trace,
                5.,
                Reference::Peak,
                Margin::Auto,
            ),
            1.,
        )
        .unwrap()
        .unwrap();
        assert_eq!(find_window(&data).unwrap().unwrap().0.polarity, -1.);
        for &p in &picks.time_zero {
            assert!((42..=44).contains(&p), "peak at {p}");
        }
    }

    #[test]
    fn the_polarity_can_be_negative_or_positive() {
        let data = radargram(&[40; 5], 1000.);
        let flipped = data.mapv(|v| 6000. - v);
        let window = |d: &Array2<f32>| find_window(d).unwrap().unwrap().0;
        assert_eq!(window(&data).polarity, -1.);
        assert_eq!(window(&flipped).polarity, 1.);
        let pick_at = |d: &Array2<f32>| {
            pick(
                d,
                &settings(
                    Method::MaxPeak,
                    Scope::Global,
                    5.,
                    Reference::Peak,
                    Margin::Auto,
                ),
                1.,
            )
            .unwrap()
            .unwrap()
            .time_zero[0]
        };
        assert_eq!(pick_at(&data), pick_at(&flipped));
    }

    /// Traces with onsets `onsets` and noise at `noise` of the amplitude.
    fn noisy_radargram(onsets: &[usize], noise: f32) -> Array2<f32> {
        let mut data = Array2::<f32>::zeros((200, onsets.len()));
        for (j, &onset) in onsets.iter().enumerate() {
            data.column_mut(j).assign(&synthetic_trace(
                200,
                onset,
                1000.,
                1000. * noise,
                j as u64 + 7,
            ));
        }
        data
    }

    fn mean_error(picks: &[usize], truth: &[usize]) -> f32 {
        picks
            .iter()
            .zip(truth)
            .map(|(p, t)| p.abs_diff(*t) as f32)
            .sum::<f32>()
            / picks.len() as f32
    }

    /// The standard deviation of `picks - truth`: scatter, not a constant
    /// offset between what a picker calls the onset and the synthetic one.
    fn scatter(picks: &[usize], truth: &[usize]) -> f32 {
        let d: Vec<f32> = picks
            .iter()
            .zip(truth)
            .map(|(p, t)| *p as f32 - *t as f32)
            .collect();
        let mean = d.iter().sum::<f32>() / d.len() as f32;
        (d.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / d.len() as f32).sqrt()
    }

    #[test]
    fn smoothing_follows_a_slow_drift_more_closely_than_single_picks() {
        // Time zero drifts by 8 samples over 400 traces, and the noise makes
        // single picks scatter around it.
        let onsets: Vec<usize> = (0..400).map(|i| 40 + i * 8 / 400).collect();
        let data = noisy_radargram(&onsets, 0.6);
        let error = |scope| {
            let picks = pick(
                &data,
                &settings(Method::Coppens, scope, 5., Reference::Onset, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap();
            scatter(&picks.time_zero, &onsets)
        };
        let (trace, smooth) = (error(Scope::Trace), error(Scope::Smooth));
        assert!(smooth < 0.8 * trace, "smooth {smooth} vs trace {trace}");
    }

    #[test]
    fn smoothing_flattens_real_jumps_between_traces() {
        // The trade-off, pinned: where every third trace really arrives 8
        // samples late, `trace` follows it and `smooth` cannot.
        let onsets: Vec<usize> = (0..120).map(|i| if i % 3 == 2 { 48 } else { 40 }).collect();
        let data = noisy_radargram(&onsets, 0.01);
        let picks = |scope| {
            pick(
                &data,
                &settings(Method::Coppens, scope, 5., Reference::Onset, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap()
            .time_zero
        };
        assert!(mean_error(&picks(Scope::Trace), &onsets) <= 1.);
        let smooth = picks(Scope::Smooth);
        assert!(smooth.iter().all(|&p| p.abs_diff(40) <= 1), "{smooth:?}");
    }

    #[test]
    fn isolated_blips_before_the_onset_are_not_the_onset() {
        // Every third sample from 30 carries a blip of 20 noise standard
        // deviations, as a mistimed interleaved sampling series gives, and
        // the real wavelet starts at 40.
        let mut data = noisy_radargram(&[40; 30], 0.01);
        for mut column in data.columns_mut() {
            for i in (31..40).step_by(3) {
                column[i] += 20. * 1000. * 0.01 * 0.3;
            }
        }
        for method in [
            Method::Coppens,
            Method::Aic,
            Method::FirstBreak,
            Method::Amplitude,
        ] {
            let picks = pick(
                &data,
                &settings(method, Scope::Trace, 5., Reference::Onset, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap();
            for &p in &picks.time_zero {
                assert!((39..=42).contains(&p), "{method}: onset picked at {p}");
            }
        }
    }

    /// A quiet record whose direct wave starts with a weak, growing lobe:
    /// the 12 samples before the wave at 60 of the mean trace of a
    /// pulseEKKO 200 MHz recording, scaled to this noise. It reaches
    /// ~18 noise standard deviations, 1/200 of the wave.
    fn precursor_radargram(traces: usize) -> Array2<f32> {
        const LOBE: [f32; 12] = [
            0.42, 1.0, 1.04, 0.6, -0.28, -1.52, -2.28, -2.2, -0.69, 1.35, 3.9, 5.25,
        ];
        let mut data = noisy_radargram(&vec![60; traces], 0.001);
        for mut column in data.columns_mut() {
            for (i, v) in LOBE.iter().enumerate() {
                column[48 + i] += v;
            }
        }
        data
    }

    #[test]
    fn a_weak_lobe_ahead_of_the_direct_wave_is_where_it_starts() {
        // On a quiet record the lobe lifts the energy ratio about as much
        // as the wave itself, so the steepest rise was the lobe on some
        // traces and the wave on others, and a running median of the two
        // jumped between them.
        let data = precursor_radargram(60);
        let picks = |scope: Scope| {
            pick(
                &data,
                &settings(Method::Coppens, scope, 5., Reference::Onset, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap()
            .time_zero
        };
        // Within the lobe, which is out of the noise from 49; the wave
        // starts at 60. Which of the lobe's rises a trace takes still
        // varies a little, and the running median settles it.
        let trace = picks(Scope::Trace);
        assert!(trace.iter().all(|p| (49..=55).contains(p)), "{trace:?}");
        let smooth = picks(Scope::Smooth);
        assert!(smooth.iter().all(|&p| p == smooth[0]), "{smooth:?}");
    }

    #[test]
    fn a_spike_at_the_start_of_the_record_is_not_the_rise() {
        // A record that starts nearly silent: with almost no energy
        // recorded yet, one small sample lifts the ratio more than the
        // wave does. Searching from the start found such a spike on a
        // quarter of the pulseEKKO traces.
        let mut data = precursor_radargram(1);
        data.slice_mut(ndarray::s![..7, 0]).fill(0.);
        data[[7, 0]] = -1.;
        let trace = data.column(0);
        let std = trace.slice(ndarray::s![10..40]).std(1.);
        let rise = coppens_onset(
            trace.slice(ndarray::s![..80]),
            6,
            6. * std * std,
            40,
            3. * std,
        );
        assert!(matches!(rise, Some(49..=55)), "{rise:?}");
    }

    #[test]
    fn dead_traces_take_their_live_neighbours_time_zero() {
        // The last third of the traces carry only quantisation noise. Left
        // to the pickers, their picks decided the bottom trim for all.
        let mut data = noisy_radargram(&[40; 60], 0.01);
        for j in 40..60 {
            data.column_mut(j)
                .assign(&synthetic_trace(200, 40, 0., 2., j as u64));
        }
        let picks = pick(
            &data,
            &settings(
                Method::Coppens,
                Scope::Trace,
                5.,
                Reference::Onset,
                Margin::Auto,
            ),
            1.,
        )
        .unwrap()
        .unwrap();
        assert!(picks.replaced >= 20, "{}", picks.replaced);
        for &p in &picks.time_zero {
            assert!((39..=42).contains(&p), "{p}");
        }
    }

    #[test]
    fn a_flat_radargram_has_nothing_to_pick() {
        let data = Array2::from_elem((50, 4), 7_f32);
        assert_eq!(
            pick(
                &data,
                &settings(
                    Method::Aic,
                    Scope::Trace,
                    5.,
                    Reference::Onset,
                    Margin::Auto
                ),
                1.
            ),
            Ok(None)
        );
    }

    #[test]
    fn noise_based_methods_fall_back_to_aic_without_noise() {
        // A record that starts on the direct wave gives `coppens` and
        // `first_break` no noise to measure against. They hand over to
        // `aic` and say so, rather than failing a batch over one file.
        let data = radargram(&[1; 5], 1000.);
        let aic = pick(
            &data,
            &settings(
                Method::Aic,
                Scope::Global,
                5.,
                Reference::Onset,
                Margin::Auto,
            ),
            1.,
        )
        .unwrap()
        .unwrap();
        assert_eq!(aic.substituted, None);
        for method in [Method::FirstBreak, Method::Coppens] {
            let picks = pick(
                &data,
                &settings(method, Scope::Global, 5., Reference::Onset, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap();
            assert_eq!(picks.time_zero, aic.time_zero, "{method}");
            let why = picks.substituted.expect("the substitution is reported");
            assert!(why.contains("samples of noise"), "{why}");
            assert!(why.contains("used `aic` instead"), "{why}");
        }
    }

    /// A quiet radargram whose direct wave at 60 has a precursor of
    /// `size` times the wave from 48: one slow lobe, as the 100 MHz Malå
    /// recordings that `amplitude` was made for have, at ~0.15 %.
    fn quiet_precursor_radargram(size: f32) -> Array2<f32> {
        let mut data = noisy_radargram(&[60; 40], 0.0001);
        for mut column in data.columns_mut() {
            for i in 0..12 {
                let phase = i as f32 / 12. * std::f32::consts::PI;
                column[48 + i] -= size * 1000. * phase.sin();
            }
        }
        data
    }

    #[test]
    fn amplitude_starts_the_wave_after_a_precursor_too_small_to_see() {
        // On the mean trace the noise is so small that the precursor is
        // hundreds of standard deviations, and the noise-based methods
        // start the wave there.
        let data = quiet_precursor_radargram(0.002);
        let global = |method: Method| {
            pick(
                &data,
                &settings(method, Scope::Global, 5., Reference::Onset, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap()
        };
        for method in [Method::Coppens, Method::FirstBreak] {
            let at = global(method).time_zero[0];
            assert!(at < 57, "{method}: picked {at}, ahead of the wave at 60");
        }
        let picks = global(Method::Amplitude);
        assert!(
            (60..=61).contains(&picks.time_zero[0]),
            "{:?}",
            picks.time_zero
        );
        let landed = picks.landed.expect("amplitude says where it landed");
        assert!(!landed.unstable, "{landed:?}");
    }

    #[test]
    fn amplitude_puts_time_zero_where_the_threshold_is_crossed() {
        // Noiseless, so the crossing can be checked exactly: on the
        // straight line between the sample before and the first sample
        // past it, time zero is where the threshold is.
        let mut data = Array2::<f32>::from_elem((200, 3), 3000.);
        for mut column in data.columns_mut() {
            column += &synthetic_trace(200, 40, 1000., 0., 0);
        }
        for scope in [Scope::Global, Scope::Trace] {
            let picks = pick(
                &data,
                &settings(Method::Amplitude, scope, 5., Reference::Onset, Margin::Auto),
                1.,
            )
            .unwrap()
            .unwrap();
            let trace = data.column(0).mapv(|v| v - 3000.);
            let at = picks.time_zero[0];
            let largest = trace.iter().fold(0_f32, |a, v| a.max(v.abs()));
            let (previous, current) = (trace[at - 1].abs(), trace[at].abs());
            let crossing = current - picks.before * (current - previous);
            assert!(
                picks.before > 0. && picks.before <= 1.,
                "{scope}: {}",
                picks.before
            );
            assert!(
                (crossing - 0.01 * largest).abs() < 1e-3 * largest,
                "{scope}: {crossing} at the crossing, threshold {}",
                0.01 * largest
            );
        }
    }

    #[test]
    fn a_precursor_near_the_threshold_makes_amplitude_warn() {
        // At 1 % of the wave, the precursor is right at the threshold, and
        // a slightly smaller fraction starts the wave a period earlier.
        let unstable = quiet_precursor_radargram(0.01);
        let quiet = quiet_precursor_radargram(0.);
        for (data, expected) in [(&unstable, true), (&quiet, false)] {
            let landed = pick(
                data,
                &settings(
                    Method::Amplitude,
                    Scope::Global,
                    5.,
                    Reference::Onset,
                    Margin::Auto,
                ),
                1.,
            )
            .unwrap()
            .unwrap()
            .landed
            .unwrap();
            assert_eq!(landed.unstable, expected, "{landed:?}");
        }
    }

    #[test]
    fn a_fractional_time_zero_is_on_the_travel_time_axis() {
        // Time zero falls between two samples, so the first row kept is a
        // fraction of a sample after it, and its travel time is positive.
        let mut gpr = make_exportable_gpr(8, 200);
        gpr.data = radargram(&[40; 8], 1000.);
        let report = run_zero_corr(
            &mut gpr,
            &settings(
                Method::Amplitude,
                Scope::Global,
                5.,
                Reference::Onset,
                Margin::Auto,
            ),
            1.,
        )
        .unwrap();
        let first = gpr.twtt_first_sample_ns();
        let step = gpr.vertical_resolution_ns();
        assert!(first > 0. && first <= step, "{first} ns, step {step} ns");
        assert!(
            format!("{report:?}").contains("before the first row it kept"),
            "{report:?}"
        );
    }

    #[test]
    fn a_threshold_where_the_method_goes_says_how_to_migrate() {
        let err = "0.9".parse::<Method>().unwrap_err();
        assert!(err.contains("zero_corr(legacy, factor=0.9)"), "{err}");
    }

    #[test]
    fn a_per_trace_zero_correction_records_a_per_trace_offset() {
        // The bug this replaced: a per-trace zero correction crops each trace by a
        // different amount and recorded the mean, which is an offset no
        // trace actually received. It is not a rounding error -- it is
        // wrong by the spread of the first breaks, on the axis whose origin
        // re-anchoring depends on.
        let mut gpr = make_gpr_with_a_wandering_first_break(64, 512);
        per_trace_max_peak(&mut gpr);

        let offsets = gpr.twtt_crop_ns();
        assert_eq!(offsets.len(), gpr.width(), "one per trace");
        let min = offsets.iter().cloned().fold(f32::INFINITY, f32::min);
        let max = offsets.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max > min,
            "the fixture's first break has to wander: {offsets:?}"
        );
        assert!(
            gpr.twtt_crop_uniform_ns().is_none(),
            "no single number describes these"
        );

        // A uniform crop still reports one number, which is the common case
        // and what keeps the ordinary file simple.
        let mut uniform = make_gpr_with_first_break(64, 512);
        crate::processing::steps::zero_corr::run_zero_corr_legacy(&mut uniform, 1.).unwrap();
        assert!(uniform.twtt_crop_uniform_ns().is_some());
    }

    /// A smooth pulse centred on `centre`, well inside the band the sinc
    /// keeps.
    fn gaussian_pulse(n: usize, centre: f64) -> Array2<f32> {
        Array2::from_shape_fn((n, 1), |(i, _)| {
            let t = i as f64 - centre;
            ((t / 9. * std::f64::consts::TAU).cos() * (-(t / 8.).powi(2)).exp()) as f32
        })
    }

    #[test]
    fn a_fractional_shift_moves_a_band_limited_trace_by_the_fraction() {
        let data = gaussian_pulse(200, 100.);
        for start in [0.25f32, 0.5, 0.8, 30.37] {
            let out = apply_fractional_shifts(&data, &[start]);
            let expected = gaussian_pulse(out.nrows(), 100. - start as f64);
            let error = (&out - &expected)
                .mapv(f32::abs)
                .fold(0f32, |a, &b| a.max(b));
            assert!(error < 2e-3, "start {start}: largest error {error}");
        }
        // A whole sample is a copy, and a constant stays constant.
        let out = apply_fractional_shifts(&data, &[7.]);
        assert_eq!(
            out.column(0),
            data.slice(ndarray::s![7..7 + out.nrows(), 0])
        );
        let flat = Array2::from_elem((50, 1), 3f32);
        let out = apply_fractional_shifts(&flat, &[0.4]);
        assert!(out.iter().all(|v| (v - 3.).abs() < 1e-5), "{out:?}");
    }

    #[test]
    fn subsample_shifts_put_time_zero_on_one_row_in_every_trace() {
        // Time zero drifts by two samples over the profile. Moved by whole
        // rows, the traces still differ by up to half a sample; moved by
        // the fraction, they are the same trace. The pulse is smooth, so
        // that it is band-limited and the sinc can move it exactly.
        let centres: Vec<f64> = (0..300).map(|i| 60. + 2. * i as f64 / 300.).collect();
        let data = Array2::from_shape_fn((200, centres.len()), |(i, j)| {
            let t = (i as f64 - centres[j]) / 4.;
            (-1000. * t * (-t * t).exp()) as f32
        });
        let run = |shift: Shift| {
            let mut gpr = make_exportable_gpr(centres.len(), 200);
            gpr.data = data.clone();
            let mut settings = settings(
                Method::Amplitude,
                Scope::Trace,
                5.,
                Reference::Onset,
                Margin::Auto,
            );
            settings.shift = shift;
            let report = run_zero_corr(&mut gpr, &settings, 1.).unwrap();
            let first = gpr.data.column(0).to_owned();
            let largest = gpr
                .data
                .columns()
                .into_iter()
                .map(|trace| {
                    (&trace - &first)
                        .mapv(f32::abs)
                        .fold(0f32, |a, &b| a.max(b))
                })
                .fold(0f32, f32::max);
            (
                largest / first.mapv(f32::abs).fold(0f32, |a, &b| a.max(b)),
                report,
                gpr,
            )
        };
        let (rows, _, _) = run(Shift::Rows);
        let (subsample, report, gpr) = run(Shift::Subsample);
        assert!(rows > 0.2, "rows differ by {rows} of the peak");
        assert!(
            subsample < 0.01,
            "subsample differs by {subsample} of the peak"
        );
        assert!(
            format!("{report:?}").contains("time zero is on row 0 in every trace"),
            "{report:?}"
        );

        // Time zero is where each trace was moved from, and follows the
        // drift.
        let step = gpr.vertical_resolution_ns();
        let t0 = gpr.twtt_time_zero_ns();
        for (j, crop) in gpr.twtt_crop_ns().iter().enumerate() {
            assert!(
                (t0[j] - crop).abs() < 1e-3,
                "trace {j}: {} vs {crop}",
                t0[j]
            );
            let drift = (t0[j] - t0[0]) / step - (centres[j] - centres[0]) as f32;
            assert!(drift.abs() < 0.05, "trace {j}: off by {drift} samples");
        }
    }
}
