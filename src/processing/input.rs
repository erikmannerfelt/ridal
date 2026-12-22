//! Finding and reading the raw recordings and their positions.

use std::error::Error;
use std::path::{Path, PathBuf};

use crate::formats::{self, FormatKind, ResolvedInput};
use crate::gpr::{GPRLocation, GPRMeta};
use crate::io;

fn has_glob_chars(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.contains('*') || text.contains('?') || text.contains('[')
}

pub fn expand_input_paths(inputs: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut expanded = Vec::<PathBuf>::new();
    for input in inputs {
        if has_glob_chars(input) {
            let mut matches = glob::glob(&input.to_string_lossy())
                .map_err(|e| format!("Invalid glob pattern {:?}: {e}", input))?
                .filter_map(Result::ok)
                .collect::<Vec<PathBuf>>();
            matches.sort();
            if matches.is_empty() {
                return Err(format!("Glob pattern matched no files: {:?}", input));
            }
            expanded.extend(matches);
        } else {
            expanded.push(input.clone());
        }
    }
    if expanded.is_empty() {
        return Err("No input files were provided.".to_string());
    }
    Ok(expanded)
}

/// A recording's header and its positions, read from the positions file
/// `resolved` names: the format's own, or a Ridal coordinate CSV for any
/// format (#13). Apply `--cor` with [`formats::with_coordinates`] first.
pub(crate) fn load_meta_and_location(
    resolved: &ResolvedInput,
    medium_velocity: f32,
    crs: Option<&String>,
    dem_path: Option<&PathBuf>,
    arguments: &crate::sidecar::Overrides,
) -> Result<(GPRMeta, GPRLocation), Box<dyn Error>> {
    let gpr_meta = load_meta(resolved, medium_velocity, arguments)?;

    let positions = &resolved.coordinates;
    if !positions.is_file() {
        return Err(format!(
            "No positions for {}: {} does not exist. Ridal needs a position for \
             every trace. Give another positions file with --cor (cor= in \
             Python): a {} or a Ridal coordinate CSV of trace, time, lon, \
             lat and alt, or put the CSV beside the recording as \
             <stem>{}.",
            resolved.header.display(),
            positions.display(),
            formats::format_info(resolved.kind).files.coordinates,
            formats::COORDS_CSV_SUFFIX,
        )
        .into());
    }
    let mut gpr_location = load_positions(resolved, positions, crs, arguments)?;

    if let Some(dem_path) = dem_path {
        gpr_location.get_dem_elevations(dem_path)?;
    } else if gpr_location
        .cor_points
        .iter()
        .any(|point| !point.altitude.is_finite())
    {
        return Err(format!(
            "{} gives no altitude. Add an alt column, or give a DEM with --dem \
             (dem= in Python) to take the elevations from.",
            positions.display()
        )
        .into());
    }

    Ok((gpr_meta, gpr_location))
}

/// A recording's header alone, with its sidecar's overrides (#527) where
/// the `arguments` give none.
pub(crate) fn load_meta(
    resolved: &ResolvedInput,
    medium_velocity: f32,
    arguments: &crate::sidecar::Overrides,
) -> Result<GPRMeta, Box<dyn Error>> {
    if !resolved.header.is_file() {
        return Err(format!("File not found: {:?}", resolved.header).into());
    }
    let sidecar = crate::sidecar::overrides_of(resolved)?;
    let override_antenna_mhz = arguments.antenna_mhz.or(sidecar.antenna_mhz);
    let override_antenna_separation = arguments
        .antenna_separation_m
        .or(sidecar.antenna_separation_m);
    let override_date = arguments.date.or(sidecar.date);
    let sampling_mhz = arguments.sampling_mhz.or(sidecar.sampling_mhz);
    let mut meta = match resolved.kind {
        FormatKind::Ramac => io::load_rad(
            &resolved.header,
            medium_velocity,
            override_antenna_mhz,
            override_antenna_separation,
        )?,
        FormatKind::PulseEkko => io::load_pe_hd(
            &resolved.header,
            medium_velocity,
            override_antenna_mhz,
            override_antenna_separation,
        )?,
        FormatKind::Gssi => io::load_gssi_dzt(
            &resolved.header,
            gssi_channel(resolved)?,
            medium_velocity,
            override_antenna_mhz,
            override_antenna_separation,
        )?,
        FormatKind::IceRadar => io::load_iceradar_meta(
            &resolved.header,
            iceradar_line(resolved)?,
            medium_velocity,
            override_antenna_mhz,
            override_antenna_separation,
            override_date,
        )?,
        FormatKind::Virl => io::load_virl_meta(
            &resolved.header,
            medium_velocity,
            override_antenna_mhz,
            override_antenna_separation,
            sampling_mhz,
            override_date,
        )?,
        FormatKind::SkyHub => io::load_skyhub_meta(
            &resolved.header,
            medium_velocity,
            override_antenna_mhz,
            override_antenna_separation,
        )?,
    };
    if let Some(mhz) = sampling_mhz {
        meta.frequency = mhz;
        meta.time_window = 1000. * meta.samples as f32 / mhz;
    }
    Ok(meta)
}

/// The date to read the positions of `resolved` with: the argument's, or
/// else its sidecar's.
fn date_of(
    resolved: &ResolvedInput,
    override_date: Option<crate::datetime::Date>,
) -> Result<Option<crate::datetime::Date>, Box<dyn Error>> {
    Ok(match override_date {
        Some(date) => Some(date),
        None => crate::sidecar::overrides_of(resolved)?.date,
    })
}

/// The line of an IceRadar recording to read: the one [`formats::with_lines`]
/// chose, or the only one. A file of several lines that was not expanded
/// fails with the list of them.
pub(crate) fn iceradar_line(resolved: &ResolvedInput) -> Result<u32, Box<dyn Error>> {
    if let Some(line) = resolved.part.line {
        return Ok(line);
    }
    // Refuses a file of several lines, listing them.
    formats::with_lines(vec![resolved.clone()], None)?;
    Ok(io::iceradar_lines(&resolved.header)?[0].0)
}

/// The channel of a GSSI recording to read: the one [`formats::with_channel`]
/// chose, or the only one. A file of several channels that was not given
/// one fails with the list of them.
pub(crate) fn gssi_channel(resolved: &ResolvedInput) -> Result<u32, Box<dyn Error>> {
    if let Some(channel) = resolved.part.channel {
        return Ok(channel);
    }
    // Refuses a file of several channels, listing them.
    formats::with_channel(vec![resolved.clone()], None)?;
    Ok(1)
}

/// A whole radargram: the header, the positions and the data, of one
/// recording or of one line of it.
pub(crate) fn load_gpr(
    resolved: &ResolvedInput,
    meta: GPRMeta,
    location: GPRLocation,
    override_date: Option<crate::datetime::Date>,
) -> Result<crate::gpr::GPR, Box<dyn Error>> {
    let override_date = date_of(resolved, override_date)?;
    let gpr = match resolved.kind {
        FormatKind::IceRadar => {
            let data =
                io::load_iceradar_data(&resolved.header, iceradar_line(resolved)?, override_date)?;
            crate::gpr::GPR::from_meta_loc_and_data(location, meta, data)
        }
        FormatKind::Virl => {
            let data = io::load_virl_data(&resolved.header)?;
            crate::gpr::GPR::from_meta_loc_and_data(location, meta, data)
        }
        FormatKind::SkyHub => return load_skyhub_gpr(resolved, meta, location),
        FormatKind::Gssi => {
            let data = io::load_dzt(
                &resolved.data,
                meta.samples as usize,
                gssi_channel(resolved)?,
            )?;
            crate::gpr::GPR::from_meta_loc_and_data(location, meta, data)
        }
        _ => crate::gpr::GPR::from_meta_and_loc(location, meta),
    };
    gpr.map_err(|e| format!("Error loading GPR data from {:?}: {:?}", resolved.data, e).into())
}

/// A SkyHub recording, with its first sample, a marker rather than data,
/// cropped off, and a log line saying where its positions came from.
fn load_skyhub_gpr(
    resolved: &ResolvedInput,
    meta: GPRMeta,
    location: GPRLocation,
) -> Result<crate::gpr::GPR, Box<dyn Error>> {
    let start = std::time::Instant::now();
    let data = io::load_skyhub_data(&resolved.header)?;
    let mut gpr = crate::gpr::GPR::from_meta_loc_and_data(location, meta, data)
        .map_err(|e| format!("Error loading GPR data from {:?}: {e}", resolved.data))?;
    let without_marker = gpr.data.slice(ndarray::s![1.., ..]).to_owned();
    gpr.crop_samples(without_marker, &vec![1; gpr.width()])?;
    let positions = match formats::is_coords_csv(&resolved.coordinates) {
        true => "a coordinate CSV".to_string(),
        false => io::skyhub_positions_source(&resolved.header, &resolved.coordinates)?
            .describe()
            .to_string(),
    };
    gpr.log.push(crate::gpr::processing_log::line(
        "read",
        start.elapsed(),
        &format!(
            "Read {:?} without its marker sample, with {positions} from {:?}",
            resolved.header, resolved.coordinates
        ),
    ));
    Ok(gpr)
}

/// The positions in `positions`, for the recording `resolved`: a Ridal
/// coordinate CSV, or the positions file of the recording's format, whose
/// altitudes get the `altitude_offset_m` the `arguments` or the sidecar
/// give (#558).
pub(crate) fn load_positions(
    resolved: &ResolvedInput,
    positions: &Path,
    crs: Option<&String>,
    arguments: &crate::sidecar::Overrides,
) -> Result<GPRLocation, Box<dyn Error>> {
    // A coordinate CSV's altitudes are the user's own, which may have been
    // corrected already, as `ridal coords` writes them with the offset.
    let from_csv = formats::is_coords_csv(positions);
    if from_csv && arguments.altitude_offset_m.is_some() {
        return Err(format!(
            "An altitude offset given for the run (--override altitude_offset_m=, overrides= \
             in Python) applies to the altitudes of a recording's own positions, and {} is a \
             coordinate CSV, whose altitudes are used as they are",
            positions.display()
        )
        .into());
    }
    let offset = match arguments.altitude_offset_m {
        Some(offset) => Some(offset),
        None => crate::sidecar::overrides_of(resolved)?.altitude_offset_m,
    };
    if let (Some(offset), true, Some(sidecar)) = (offset, from_csv, &resolved.sidecar) {
        return Err(format!(
            "{} sets altitude_offset_m = {offset}, which applies to the altitudes of a \
             recording's own positions, and {} is a coordinate CSV, whose altitudes are used as \
             they are. Remove it with ridal override --unset altitude_offset_m, or add it to the \
             CSV's altitudes.",
            sidecar.display(),
            positions.display()
        )
        .into());
    }
    let mut location = native_or_csv_positions(resolved, positions, crs, arguments.date)?;
    if let Some(offset) = offset {
        location.offset_altitudes(offset);
    }
    Ok(location)
}

/// [`load_positions`], before any altitude offset.
fn native_or_csv_positions(
    resolved: &ResolvedInput,
    positions: &Path,
    crs: Option<&String>,
    override_date: Option<crate::datetime::Date>,
) -> Result<GPRLocation, Box<dyn Error>> {
    let dated_by_override =
        !formats::is_coords_csv(positions) && formats::takes_date(resolved.kind);
    if override_date.is_some() && !dated_by_override {
        return Err(format!(
            "A date given for the run (--override date=, overrides= in Python) applies to \
             positions read from IceRadar, pulseEKKO and VIRL files; {} gives its own dates",
            positions.display()
        )
        .into());
    }
    let override_date = date_of(resolved, override_date)?;
    if let (Some(date), false, Some(sidecar)) =
        (override_date, dated_by_override, &resolved.sidecar)
    {
        return Err(format!(
            "{} sets date = {date}, which applies to positions read from IceRadar, \
             pulseEKKO and VIRL files; {} gives its own dates. Remove it with ridal override --unset date.",
            sidecar.display(),
            positions.display()
        )
        .into());
    }
    if formats::is_coords_csv(positions) {
        let part = match resolved.kind {
            // One CSV holds every line of the file, as the file does.
            FormatKind::IceRadar => io::CsvPart::Line {
                line: iceradar_line(resolved)?,
                several: io::iceradar_lines(&resolved.header)?.len() > 1,
            },
            _ => io::CsvPart::Whole,
        };
        return io::load_coords_csv(positions, part, crs);
    }
    if resolved.kind == FormatKind::IceRadar && positions == resolved.header {
        return io::load_iceradar_positions(
            &resolved.header,
            iceradar_line(resolved)?,
            override_date,
            crs,
        );
    }
    if resolved.kind == FormatKind::Virl && positions == resolved.header {
        return io::load_virl_positions(&resolved.header, override_date, crs);
    }
    // Its own positions are one of three files, each told by its name.
    if resolved.kind == FormatKind::SkyHub {
        return Ok(io::load_skyhub_positions(&resolved.header, positions, crs)?.0);
    }
    let native = formats::format_info(resolved.kind).files.coordinates;
    let is_native = positions
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(native.trim_start_matches('.')));
    if !is_native {
        return Err(format!(
            "{} cannot hold the positions of {}: a {} recording's positions \
             are a {native} or a Ridal coordinate CSV (.csv).",
            positions.display(),
            resolved.header.display(),
            formats::format_info(resolved.kind).name,
        )
        .into());
    }
    match resolved.kind {
        FormatKind::Ramac => io::load_cor(positions, crs),
        FormatKind::PulseEkko => io::load_pe_gp2(positions, crs, override_date),
        FormatKind::Gssi => {
            io::load_gssi_dzg(positions, crs, io::gssi_recorded_date(&resolved.header)?)
        }
        FormatKind::IceRadar | FormatKind::Virl | FormatKind::SkyHub => Err(format!(
            "{} cannot hold the positions of {}: {} recording's positions are in \
             the file itself, or in a Ridal coordinate CSV (.csv).",
            positions.display(),
            resolved.header.display(),
            match resolved.kind {
                FormatKind::IceRadar => "an IceRadar",
                _ => "a VIRL",
            },
        )
        .into()),
    }
}

/// Whether `path` is a NetCDF file, which `info` reads as Ridal output
/// rather than as a raw recording.
pub(crate) fn is_netcdf(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("nc"))
}

pub(crate) fn expand_cli_inputs(inputs: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::<PathBuf>::new();

    for input in inputs {
        let text = input.to_string_lossy();
        let looks_like_glob = text.contains('*') || text.contains('?') || text.contains('[');

        if looks_like_glob {
            let mut matched_any = false;
            let pattern =
                glob::glob(&text).map_err(|e| format!("Invalid glob pattern '{}': {e}", text))?;
            for entry in pattern {
                let path = entry.map_err(|e| format!("Error expanding glob '{}': {e}", text))?;
                matched_any = true;
                out.push(path);
            }
            if !matched_any {
                return Err(format!("Glob did not match any files: {text}"));
            }
        } else {
            out.push(input.clone());
        }
    }

    if out.is_empty() {
        return Err("No input files were provided".to_string());
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(kind: FormatKind, header: &str) -> ResolvedInput {
        ResolvedInput {
            input: header.into(),
            kind,
            header: header.into(),
            data: header.into(),
            coordinates: header.into(),
            part: formats::Part::default(),
            sidecar: None,
        }
    }

    // Each refusal comes before anything is read, so no file exists.
    #[test]
    fn the_date_is_overridden_only_for_positions_without_their_own() {
        let date = crate::datetime::ymd(2024, 8, 15);
        let refused = |resolved: &ResolvedInput, positions: &str| {
            let given = crate::sidecar::Overrides {
                date,
                ..Default::default()
            };
            load_positions(resolved, Path::new(positions), None, &given)
                .unwrap_err()
                .to_string()
        };

        let error = refused(&resolved(FormatKind::Ramac, "a.rad"), "a.cor");
        assert!(error.contains("--override date="), "{error}");
        assert!(error.contains("a.cor gives its own dates"), "{error}");

        // Formats the date applies to, but not to positions from a CSV.
        for kind in [FormatKind::IceRadar, FormatKind::PulseEkko] {
            let error = refused(&resolved(kind, "a.h5"), "a.coords.csv");
            assert!(
                error.contains("a.coords.csv gives its own dates"),
                "{error}"
            );
        }
    }

    #[test]
    fn a_sidecar_date_is_refused_for_positions_with_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("a.ridal.toml");
        std::fs::write(&sidecar, "[overrides]\ndate = 2024-08-15\n").unwrap();
        for (kind, header, positions) in [
            (FormatKind::Ramac, "a.rad", "a.cor"),
            (FormatKind::PulseEkko, "a.HD", "a.coords.csv"),
        ] {
            let resolved = ResolvedInput {
                sidecar: Some(sidecar.clone()),
                ..resolved(kind, header)
            };
            let error = load_positions(
                &resolved,
                Path::new(positions),
                None,
                &crate::sidecar::Overrides::default(),
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.contains("a.ridal.toml sets date = 2024-08-15"),
                "{error}"
            );
            assert!(
                error.contains(&format!("{positions} gives its own dates")),
                "{error}"
            );
        }
    }

    #[test]
    fn an_altitude_offset_is_refused_for_a_coordinate_csv() {
        let given = crate::sidecar::Overrides {
            altitude_offset_m: Some(100.),
            ..Default::default()
        };
        let csv = Path::new("a.coords.csv");
        let error = load_positions(&resolved(FormatKind::Ramac, "a.rad"), csv, None, &given)
            .unwrap_err()
            .to_string();
        assert!(error.contains("--override altitude_offset_m="), "{error}");
        assert!(
            error.contains("a.coords.csv is a coordinate CSV"),
            "{error}"
        );

        let dir = tempfile::tempdir().unwrap();
        let sidecar = dir.path().join("a.ridal.toml");
        std::fs::write(&sidecar, "[overrides]\naltitude_offset_m = -1.5\n").unwrap();
        let resolved = ResolvedInput {
            sidecar: Some(sidecar),
            ..resolved(FormatKind::Ramac, "a.rad")
        };
        let error = load_positions(&resolved, csv, None, &Default::default())
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("a.ridal.toml sets altitude_offset_m = -1.5"),
            "{error}"
        );
        assert!(error.contains("--unset altitude_offset_m"), "{error}");
    }

    #[test]
    #[cfg(not(target_os = "windows"))] // PROJ, for the .cor.
    fn an_altitude_offset_is_added_to_the_recorded_altitudes() {
        let dir = tempfile::tempdir().unwrap();
        let line = "dronbreen-20250327-DAT_0066_A1";
        for ext in ["rad", "rd3", "cor"] {
            std::fs::copy(
                format!("assets/mala/{line}.{ext}"),
                dir.path().join(format!("{line}.{ext}")),
            )
            .unwrap();
        }
        let rad = dir.path().join(format!("{line}.rad"));
        let read = |given: &crate::sidecar::Overrides| {
            let resolved = formats::resolve_input(&rad).unwrap();
            load_meta_and_location(&resolved, 0.168, None, None, given)
                .unwrap()
                .1
        };
        let altitudes = |location: &GPRLocation| {
            location
                .cor_points
                .iter()
                .map(|p| p.altitude)
                .collect::<Vec<_>>()
        };
        let bare = read(&Default::default());
        assert!(matches!(
            bare.correction,
            crate::gpr::LocationCorrection::None
        ));

        // From the sidecar.
        std::fs::write(
            rad.with_extension("ridal.toml"),
            "[overrides]\naltitude_offset_m = 1234.5\n",
        )
        .unwrap();
        let offset = read(&Default::default());
        for (a, b) in altitudes(&bare).iter().zip(altitudes(&offset)) {
            assert!((b - a - 1234.5).abs() < 1e-9, "{a} -> {b}");
        }
        assert!(matches!(
            &offset.correction,
            crate::gpr::LocationCorrection::AltitudeOffset { metres } if metres == &[1234.5]
        ));
        // An argument takes precedence over it.
        let given = read(&crate::sidecar::Overrides {
            altitude_offset_m: Some(-2.),
            ..Default::default()
        });
        for (a, b) in altitudes(&bare).iter().zip(altitudes(&given)) {
            assert!((b - a + 2.).abs() < 1e-9, "{a} -> {b}");
        }
    }

    #[test]
    fn iceradar_positions_are_in_the_file_itself_or_a_csv() {
        let error = load_positions(
            &resolved(FormatKind::IceRadar, "a.h5"),
            Path::new("b.h5"),
            None,
            &crate::sidecar::Overrides::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("b.h5 cannot hold the positions of a.h5"),
            "{error}"
        );
    }
}
