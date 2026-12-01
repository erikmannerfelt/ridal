<!-- Generated from src/processing/steps/mod.rs; edit the doc comments there,
     then run UPDATE_STEPS_MD=1 cargo test --no-default-features -F cli steps_md -->

# Processing steps

Every processing step, generated from Ridal itself. `ridal steps --describe-all` prints the same text.

A step is written as its name, optionally followed by its arguments in parentheses. Arguments can be given in order, separated by spaces, or by name: `bandpass(0.1 0.9)` and `bandpass(low=0.1, high=0.9)` are the same step. Arguments that are left out take the defaults shown.

```{step} subset(min_trace=0, max_trace=-1, min_sample=0, max_sample=-1)
Subset the data in x (traces) and/or y (samples).

Indices are zero-based and the end is exclusive; `-1` means "to the end". Clip to the first 500 samples: `subset(0 -1 0 500)`. Clip to the first 300 traces: `subset(0 300)`. At least one argument is required; the rest keep their defaults, so `subset(max_sample=1000)` crops the height on its own.

**Arguments**

- `min_trace` (default `0`): First trace to keep
- `max_trace` (default `-1`): Trace to stop before, or -1 for the last one
- `min_sample` (default `0`): First sample to keep
- `max_sample` (default `-1`): Sample to stop before, or -1 for the last one
```

```{step} remove_traces(traces…)
Manually remove trace indices, for example in case they are visually deemed bad.

Remove the first two traces: `remove_traces(0 1)`. Inclusive ranges are allowed too: `remove_traces(0 5-9)`.

**Arguments**

- `traces` (required): Trace indices or inclusive ranges (`5-9`) to remove
```

```{step} remove_empty_traces(strength=1)
Remove all traces that appear empty.

Recommended to be run as the first filter if required! The strength threshold (mean absolute trace value) can be tweaked. Example: `remove_empty_traces(2)`.

**Arguments**

- `strength` (default `1`): Mean absolute trace value below which a trace counts as empty
```

```{step} remove_standstills(strength=8, min_duration=5s, [gps_uncertainty])
Replace each stretch recorded while the radar stood still with its median trace.

A time-triggered radar keeps recording when it stops, and in a standstill each trace repeats the one before it. By default this is found from the radar data alone, by how coherent neighbouring traces are below the direct wave. Each stretch is scored as a robust z against the rest of the profile, and a stretch is a standstill when it reaches `strength` and lasts at least `min_duration`, given in seconds of recording (`5s`) or traces (`25`). Seconds use the trace interval in the file header, which `average_traces` keeps up to date.

The log lists every standstill with its traces, duration and strength, and the highest strength elsewhere, so the threshold can be judged against both. Each median trace keeps the time and position of the middle of its stretch, or of the first or last trace for a standstill at the start or end of the profile, so that interpretations made before this step still carry over.

Run it early, before the filters. After a running `background_removal` it missed the longest standstills and found false ones, and after `dewow` it missed a weak one on 100 MHz data. Run it before `equidistant_traces` too, which it can replace when the positions are poor. Standstills that together make up more than half the profile are not found.

The radar data alone also take driving for a standstill where the signal is lost or weak, and miss standstills that are only a little more coherent than the moving traces. With `gps_uncertainty`, the positions are used too, given how far off they may be in m: a stretch they show moving is not a standstill, however coherent, and one they show standing still is, even below `strength`, if it is more coherent than the moving traces. Each stretch is judged from its own fixes, so the worse the positions, the longer it has to be: a stretch has to last 3 s at 1 m and 30 s at 10 m (twice that to be kept below `strength`), and the log says so. A larger uncertainty than the real one makes the result more like the radar alone; a smaller one makes jumps and drift in the positions look like movement. Where a stretch has too few fixes, the radar decides. The log lists what the positions ruled out. Examples: `remove_standstills`, `remove_standstills(6)`, `remove_standstills(min_duration=20)`, `remove_standstills(gps_uncertainty=2)`.

So far this has only been tested on Malå data (25, 100 and 800 MHz). With the defaults it found every standstill identified by eye there except one weak 100 MHz one, which `remove_standstills(7)` found. On 34 Austfonna radargrams (800 MHz, 2005 to 2026) with 27 stretches of driving that the radar alone took for standstills, `gps_uncertainty=1` ruled out 24 and the true parts of two others, kept every true standstill, and found seven that the radar alone missed. Check the result before relying on it for other instruments.

**Arguments**

- `strength` (default `8`): How far a standstill must stand out from the rest of the profile, as a robust z. Lower finds more
- `min_duration` (default `5s`): The shortest standstill: seconds (`5s`) or traces (`25`)
- `gps_uncertainty`: Use the positions too, which may be this far off, in m. Left out, only the radar data are used
```

```{step} average_traces(window)
Average traces in a given window.

The coordinate information is picked from the middle averaged trace. Example: `average_traces(3)`.

**Arguments**

- `window` (required): Number of traces to average
```

```{step} zero_corr(method=coppens, scope=global, time_zero=onset, margin=auto, factor=1, sigma=5, fraction=0.01, window=51, [shift])
Move time zero to where the direct wave starts, and crop what came before it.

`method` decides how each trace's direct wave is found, and so what the traces are aligned on. `coppens` takes the steepest rise of the smoothed energy ratio, or the rise of a weaker leading lobe that runs into it out of the noise. `first_break` takes the first sample more than `sigma` noise standard deviations out of the noise, and mostly agrees with `coppens`. `aic` splits the record where it best divides into noise and signal, which puts it at the start of a gradual rise, often a sample earlier. `max_peak` takes the direct wave's largest value with the sign that most traces' largest value has, and survives noisy or corrupted first samples best. `amplitude` takes where the record first leaves its level by more than `fraction` of the direct wave's largest value, between samples, and so ignores a precursor smaller than that however quiet the record is; the others measure against the noise, and on a quiet record or on the mean trace can start the wave at such a precursor. `legacy` is the pre-0.7 threshold on the mean trace, and also subtracts the mean of what it crops. All but `legacy` look for the direct wave around the first strong arrival, and none of them depend on the amplitude scale. `amplitude` reports how far time zero moves at a slightly smaller and larger fraction, and warns when it is more than a quarter period. The onset methods only accept an onset where the signal stays out of the noise for most of the next quarter period, so isolated early samples do not start the direct wave.

`time_zero` says which feature of the direct wave time zero goes on, `onset` or `peak`, whichever method aligned the traces. When the method finds the other feature, time zero moves by the median distance between the two over the traces, so every method means the same time zero by default.

`scope` is `global`, one time zero from the mean trace; `trace`, one per trace; or `smooth`, one per trace from the running median of the per-trace picks over `window` traces, for a time zero that drifts slowly and would otherwise gain the scatter of single picks. Per-trace picks that stray from their neighbours by more than three quarters of a period, and whose distance to the other end of their own direct wave is also unusual, are replaced, and the bottom is trimmed so that no trace is zero-padded.

`shift=subsample`, with `amplitude` only, moves each trace by its time zero between samples rather than by whole rows, interpolated with a windowed sinc, so that time zero is exactly on a row in every trace; `smooth` then follows the running median with a running mean over 11 traces. Rounding to rows leaves steps of up to half a sample in the direct wave where a drifting time zero crosses from one row to the next, and a running `background_removal` turns each step into a band.

`margin` keeps some record above time zero, the same amount in every trace, and the travel times of those samples are negative. `auto` keeps back to where the direct wave starts: nothing with `time_zero=onset`, and the start of the wavelet with `time_zero=peak`. Examples: `zero_corr(coppens, trace)`, `zero_corr(max_peak, trace)`, `zero_corr(coppens, smooth, window=101)`, `zero_corr(amplitude, smooth, shift=subsample)`, `zero_corr(max_peak, trace, peak)`, `zero_corr(coppens, margin=5)`, `zero_corr(first_break, sigma=4)`, `zero_corr(amplitude, fraction=0.02)`, `zero_corr(legacy, factor=0.9)`.

**Arguments**

- `method` (default `coppens`): `coppens`, `first_break`, `aic`, `max_peak`, `amplitude` or `legacy`
- `scope` (default `global`): `global`, `trace` or `smooth`
- `time_zero` (default `onset`): Where on the direct wave time zero goes: `onset` or `peak`
- `margin` (default `auto`): How much record to keep above time zero: `auto`, back to where the direct wave starts, or a number of nanoseconds
- `factor` (default `1`): `legacy` only: multiplier on the first-rise threshold; lower picks earlier
- `sigma` (default `5`): `first_break` only: how many noise standard deviations count as signal
- `fraction` (default `0.01`): `amplitude` only: how large a fraction of the direct wave's largest value counts as signal, above 0 and below 1
- `window` (default `51`): `smooth` only: how many traces the running median of the picks spans
- `shift`: `amplitude` only: `subsample` moves each trace by its time zero between samples; left out, or `rows`, by whole rows
```

```{step} bandpass(low=0.1, high=0.9, q=0.707)
Apply a zero-phase bandpass filter to each trace individually.

The given frequencies are normalized (0: 0Hz, 1: Nyquist). Example (with default values): `bandpass(0.1 0.9)`.

A high-pass and a low-pass section (Butterworth at the default `q`) are run forward and then backward along the trace, so reflections keep their shape and position. The two passes square the response: each cutoff is where the amplitude has fallen to half (-6 dB).

**Arguments**

- `low` (default `0.1`): Lower cutoff, as a fraction of the Nyquist frequency
- `high` (default `0.9`): Upper cutoff, as a fraction of the Nyquist frequency
- `q` (default `0.707`): Filter strength (quality factor). Must be above 0
```

```{step} bandpass_mhz(low, high, q=0.707)
Apply a zero-phase bandpass filter to each trace individually, with the frequencies in MHz.

Example: `bandpass_mhz(100 800)`. Filters as `bandpass` does, so each cutoff is at -6 dB.

**Arguments**

- `low` (required): Lower cutoff, in MHz
- `high` (required): Upper cutoff, in MHz
- `q` (default `0.707`): Filter strength (quality factor). Must be above 0
```

```{step} equidistant_traces([step])
Make all traces equidistant by resampling them in a fixed horizontal grid.

Unless provided, the step size is determined from the median moving velocity. Other step sizes in m can be given, e.g. `equidistant_traces(2.)` for 2 m.

A step may make at most four times as many traces as there were, so the smallest is about a quarter of the spacing they were recorded at; a smaller one is refused, and the error gives the smallest allowed. If a survey's speed varied so much that this is too restrictive, split the line into its slower and faster stretches and resample each on its own. A profile with no track to resample along, such as one recorded standing still, is left as it is, with a warning.

**Arguments**

- `step`: Distance between traces, in m. Determined from the data if left out
```

```{step} shift_coordinates(along_track, altitude=0, cross_track=0)
Shift trace coordinates along the track.

Useful if the location data were collected away from the GPR antenna. Edge coordinates are clamped to the min/max bounds of the original data. Example for moving the location data (along-track) forward 3 m (if the GPR is ahead of the GNSS), down 2 m (GNSS mounted on a pole) and (cross-track) right 1 m (GNSS mounted on the left): `shift_coordinates(3 -2 1)`

**Arguments**

- `along_track` (required): Along-track shift in m; positive is forward
- `altitude` (default `0`): Vertical shift in m; positive is up
- `cross_track` (default `0`): Cross-track shift in m; positive is right
```

```{step} dewow(window=auto, method=median)
Remove slow drift ("wow") from each trace by subtracting the running median or mean of the samples around each sample.

This is a zero-phase high-pass that works on each trace separately. `auto` makes the window two periods of the antenna's nominal frequency, which removes drift slower than that and keeps the wavelet. A window much shorter than a period removes the signal itself. The median is the default because the mean is pulled by the strong direct wave and leaves an artefact below it, and a median over only one period distorts the wavelet. Examples: `dewow`, `dewow(10)` for a 10 ns window, `dewow(method=mean)`.

**Arguments**

- `window` (default `auto`): `auto`, two periods of the antenna frequency, or a window in nanoseconds
- `method` (default `median`): `median` or `mean`
```

```{step} background_removal(traces=all, method=median)
Remove what the traces share at the same sample, such as antenna ringing and horizontal banding, by subtracting the median or mean trace.

`traces` is `all`, one background for the whole radargram, or an odd number of traces for a running background centred on each trace, which follows ringing that changes along the profile. Anything horizontal and as long as the window is removed too, including a flat bed or the direct wave, so a running window should be much longer than any flat reflector worth keeping. The median keeps a reflector found in fewer than half the traces of the window intact; the mean spreads a fraction of it into every trace. Examples: `background_removal`, `background_removal(501)`, `background_removal(all, mean)`.

**Arguments**

- `traces` (default `all`): `all`, or an odd number of traces for a running background
- `method` (default `median`): `median` or `mean`
```

```{step} remove_tones(start, max_tones=5, traces=201, prominence=6)
Remove narrowband interference ("tones") that is measured below the deepest reflection and subtracted from the whole trace.

A continuous interferer can appear in every trace as a sinusoid of constant amplitude from top to bottom, whose frequency drifts slowly along the profile and whose phase jumps from trace to trace. It draws stacks of hyperbola-like stripes where neighbouring traces happen to agree in phase, and averaging traces turns it into a slow, regular rise and fall of power along the profile.

`start` is the travel time in ns below which the record is taken to be only noise. There, each trace's spectrum is averaged over `traces` neighbouring traces, and up to `max_tones` peaks that stand `prominence` dB above the median of the spectrum within 50 MHz of them (wider for a short noise window) are taken as tones. Their amplitudes and phases are then fitted in each trace on its own, and only those sinusoids are subtracted, from every sample. Anything above `start` that is not at a picked frequency is left as it was.

The tones are sinusoids in the samples as recorded, so run this first: before `average_traces`, which blurs a tone whose phase jumps between traces, and before `correct_antenna_separation`, which resamples the traces. If the record is too short below `start`, nothing is removed and the log says so. Examples: `remove_tones(150)`, `remove_tones(150, max_tones=2)`.

So far this has only been tested on Malå ProEx 800 MHz data. Check the result before relying on it for other instruments or antennas.

**Arguments**

- `start` (required): Travel time in ns below which the record is only noise
- `max_tones` (default `5`): Most tones to remove from each trace. At least 1
- `traces` (default `201`): How many traces the spectra are averaged over to find the tones
- `prominence` (default `6`): How far a tone must stand above the surrounding spectrum, in dB
```

```{step} balance_traces(deep, shallow_start=10, shallow_end=40, traces=10s, reference=400s)
Even out slow rises and falls of amplitude along the profile, such as bright vertical bands ("godrays"), without evening out real bright or dark zones.

The gain is measured in two windows: a shallow one from `shallow_start` to `shallow_end`, where the layering should look the same along the profile, and from `deep` to the bottom, where the record should be only noise. In each, a trace's power averaged over `traces` neighbouring traces is compared with its running median over `reference` traces, and the trace is scaled towards that median. Between the two windows the gain changes smoothly with depth, and it is constant above and below them. Nothing between the windows is measured, so a reflector there keeps its brightness. All times are travel times in ns.

Changes shorter than `traces` are too short to be measured, and changes longer than `reference` are kept. Both are seconds of recording, with an `s` (`10s`), or a number of traces (`51`). Seconds use the trace interval in the file header, which `average_traces` keeps up to date and GPS timestamps do not affect; give traces if that interval is missing or wrong, or after `equidistant_traces`, after which a trace is a distance and not a time. On a profile shorter than `reference`, the reference is the median of the whole profile.

Amplitudes are no longer comparable along the profile afterwards, only within each stretch of it. If a window is outside the record, or seconds cannot be converted to traces, nothing is changed and the log says so. Examples: `balance_traces(150)`, `balance_traces(150, shallow_start=5, shallow_end=30)`, `balance_traces(150, traces=51, reference=2001)`.

So far this has only been tested on Malå ProEx 800 MHz data. Check the result before relying on it for other instruments or antennas.

**Arguments**

- `deep` (required): Travel time in ns below which the record is only noise
- `shallow_start` (default `10`): Start of the shallow window, in ns
- `shallow_end` (default `40`): End of the shallow window, in ns
- `traces` (default `10s`): How much of the profile the power is averaged over before it is compared: seconds (`10s`) or traces (`51`)
- `reference` (default `400s`): How much of the profile the reference (running median) spans: seconds (`400s`) or traces (`2001`)
```

```{step} auto_gain(n_bins=100)
Measure the gain that levels the amplitude below the direct wave, and apply it with `gain`.

The samples are split into bins from top to bottom, and each bin's level is the median absolute amplitude over all its samples and traces. The direct wave's ring-down is skipped, and the gain is the median decrease in level between neighbouring bins below it, in dB/ns. This is a display gain, not an attenuation estimate. If the amplitude grows with time, or no gain can be measured (e.g. too short a record), no gain is applied and the log says why. The number of bins can be given, e.g. `auto_gain(100)`.

**Arguments**

- `n_bins` (default `100`): Number of vertical bins. At least 2
```

```{step} gain(factor)
Multiply the magnitude as a function of depth.

This is most often used to correct for signal attenuation with time/distance. Gain is applied as: '10 ^(gain * twtt / 20)' (dB / ns) where gain is the given gain factor and twtt is the two-way travel time of the signal. Example: `gain(0.002)`.

**Arguments**

- `factor` (required): Gain factor, in dB/ns
```

```{step} kirchhoff_migration2d()
Migrate sample magnitudes in the horizontal and vertical distance dimension to correct hyperbolae in the data.

The correction is needed because the GPR does not observe only what is directly below it, but rather in a cone that is determined by the dominant antenna frequency. Thus, without migration, each trace is the sum of a cone beneath it. Topographic Kirchhoff migration (in 2D) corrects for this in two dimensions.
```

```{step} abslog()
Run a log10 operation on the absolute values (log10(abs(data))), converting it to a logarithmic scale.

This is useful for visualization. Before conversion, the data are added with the 1st percentile (absolute) value in the dataset to avoid log10(0) == inf.
```

```{step} siglog(minval_log10=0)
Run a log10 operation on absolute values and then account for the sign.

Values smaller than the set minimum magnitude are truncated to zero. E.g. with an exponent offset of 0: 1000 -> 3, -1000 -> -3, 0.001 -> 0. The argument specifies the exponent offset to apply to allow for values smaller than +-1 (e.g. 10e-1).

**Arguments**

- `minval_log10` (default `0`): Exponent offset (log10 of the smallest magnitude kept)
```

```{step} adaptive_siglog(offset=-1.7)
Run `siglog` at a strength set from the data's own noise floor instead of a fixed one.

The strength is `log10(noise) + offset`, where the noise floor is the median `log10|value|` over the whole radargram (zeros excluded). The same offset therefore gives the same result regardless of the recording's amplitude scale, which a fixed `siglog` strength cannot. More negative offsets keep more weak signal (and noise). The resolved strength is written to the processing log. Example: `adaptive_siglog(-1.7)`.

**Arguments**

- `offset` (default `-1.7`): Offset from the noise floor, in log10 units
```

```{step} correct_topography()
Store a topographically corrected copy of the data in the file. Rarely needed: the viewer and `--render-topo` correct while drawing.

The viewer's topographic correction, `ridal render --topo`, `ridal process --render-topo` and figures all draw the corrected view from `data` and the file's elevation and depth axes, so they do not need this step. It is for tools outside Ridal that should read a corrected array directly. The copy is taller than `data`, since it spans the whole elevation range, so the step more than doubles the size of the file.

In the output, the corrected data are the variable `data_topocorr`, on the `y2` dimension, with its own `elevation_topocorr` axis. Note that the copying means any step run after this would not be reflected in `data_topocorr`, so it must be the last step, and a list with it anywhere else is refused.
```

```{step} correct_antenna_separation(method=slant, direct_velocity=0.2997)
Correct for the separation between the antenna transmitter and receiver.

With the transmitter and receiver apart, a reflection travels two slant legs, and time zero (the air wave's arrival at the receiver) comes after the pulse left the transmitter. Depth is therefore not linear in travel time, least of all near the surface. This step resamples each trace so that each sample represents a consistent depth interval.

The `slant` grid keeps the sample interval: one sample is `v * dt / 2` deep, starting from the depth of the first sample's travel time, so the output's `depth` coordinate is the depth of each sample exactly. Up to 0.8.1 its spacing was taken from the data and came out slightly larger, and `depth` fell short by a fraction of a percent.

Afterwards, `twtt` is the travel time a coincident transmitter and receiver would have recorded rather than the travel time between the pair, and the output declares that with `twtt:anchor_name = "twtt_normal_incidence"` and `antenna_separation_effective = 0`.

`legacy` is the conversion before 0.7, which used the full separation where the geometry needs half and, after a zero correction, no separation at all. It exists to regenerate data processed with it, and picks made on its grid, exactly. Its grid is a little coarser than `v * dt / 2`, but the output keeps the recorded sample interval (time window, sampling frequency), so `twtt`, `depth` and `bandpass_mhz` read that interval and are off by the difference, about 2 % (#508). The grid's real spacing is in the processing log.

`direct_velocity` is the velocity of the wave that time zero was picked on. The default is the speed of light in air, because the air wave arrives first. Pass the medium velocity to time it from the ground wave, as ImpDAR's `nmo` does. Only this step reads it: the depth axis of an uncorrected radargram always assumes air. Examples: `correct_antenna_separation(legacy)`, `correct_antenna_separation(slant, 0.168)`.

**Arguments**

- `method` (default `slant`): `slant` or `legacy`
- `direct_velocity` (default `0.2997`): `slant` only: the direct wave's velocity, in m/ns
```

```{step} multiply(factor)
Multiply all values by a constant factor.

This is useful e.g. for standardizing data between sensors and antenna frequencies. Example: `multiply(5)`.

**Arguments**

- `factor` (required): Factor to multiply by. Must be finite and non-zero
```
