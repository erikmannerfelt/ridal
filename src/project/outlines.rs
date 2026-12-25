//! Outlines to interpolate within: polygons with their attributes, uploaded
//! once and kept for the project.
//!
//! ```text
//! ridal_data/outlines/{id}.json   the polygons in WGS84, with where they came from
//! ```
//!
//! Every format becomes the same thing on the way in, so nothing after this
//! module knows what was uploaded:
//!
//! - **GeoJSON** is read here, without any tool.
//! - **GeoPackage** and **zipped Shapefile** go through `ogr2ogr`. The file
//!   is somebody's upload, and GDAL chooses a driver by a file's content, so
//!   only these two contents are handed to it, under names of our own.
//!
//! Every polygon layer is taken, each feature remembering its layer, rather
//! than asking which one was meant. Polygons far from any radargram are left
//! out: a whole region of the Randolph Glacier Inventory is a sensible thing
//! to upload, and not one to keep.

use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::store::{DocumentStore, Expectation, StoreError, Version};
use crate::coords::{Coord, Crs};
use crate::identity::OutlineId;

const DIR: &str = "outlines";
/// The most corners kept. A glacier inventory has some hundreds per glacier.
const MOST_CORNERS: usize = 400_000;
/// The most of one file taken out of a zip.
const MOST_UNZIPPED: u64 = 512 * 1024 * 1024;

/// A position in degrees: longitude, then latitude, as in GeoJSON.
pub type LonLat = [f64; 2];
/// A polygon: its outside, then its holes.
pub type Rings = Vec<Vec<LonLat>>;

/// One feature of the uploaded file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Feature {
    /// The layer of the file it was in.
    pub layer: String,
    pub properties: serde_json::Map<String, serde_json::Value>,
    /// Its polygons. More than one when it is multipart.
    pub parts: Vec<Rings>,
}

/// An uploaded outline file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outline {
    pub id: OutlineId,
    pub name: String,
    /// What the file was called.
    pub file: String,
    pub by: String,
    pub at: String,
    /// How many features the file had, near the radargrams or not.
    pub in_file: usize,
    pub features: Vec<Feature>,
}

fn document(id: &OutlineId) -> PathBuf {
    Path::new(DIR).join(format!("{}.json", id.as_str()))
}

pub fn read(store: &DocumentStore, id: &OutlineId) -> Result<Option<(Outline, Version)>, String> {
    let Some(document) = store.read(&document(id)).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    let outline = serde_json::from_str(&document.text)
        .map_err(|e| format!("the outline '{id}' cannot be read: {e}"))?;
    Ok(Some((outline, document.version)))
}

/// Every outline, by id.
pub fn list(store: &DocumentStore) -> Result<Vec<Outline>, String> {
    let mut stems = store
        .list_stems(Path::new(DIR), ".json")
        .map_err(|e| e.to_string())?;
    stems.sort();
    let mut outlines = Vec::new();
    for stem in stems {
        let id = OutlineId::new(&stem)
            .map_err(|e| format!("an outline is named '{stem}', which is not an id: {e}"))?;
        outlines.extend(read(store, &id)?.map(|(outline, _)| outline));
    }
    Ok(outlines)
}

pub fn write(
    store: &DocumentStore,
    outline: &Outline,
    expected: &Expectation,
) -> Result<Version, StoreError> {
    let text = serde_json::to_string(outline).expect("an outline is plain data");
    store.write(&document(&outline.id), &text, expected)
}

/// Remove an outline. `false` when there was none.
pub fn remove(
    store: &DocumentStore,
    id: &OutlineId,
    expected: &Expectation,
) -> Result<bool, StoreError> {
    store.remove(&document(id), expected)
}

/// What a file held.
#[derive(Debug, Clone, PartialEq)]
pub struct Imported {
    pub features: Vec<Feature>,
    /// How many there were before those far away were left out.
    pub in_file: usize,
}

/// Read the polygons of an uploaded file, keeping those that touch `near`
/// (least and greatest corner, in degrees).
pub fn import(
    bytes: &[u8],
    file_name: &str,
    near: Option<[LonLat; 2]>,
) -> Result<Imported, String> {
    let stem = Path::new(file_name)
        .file_stem()
        .map_or_else(|| "outline".into(), |s| s.to_string_lossy().into_owned());
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut features = if bytes.starts_with(b"SQLite format 3\0") {
        geopackage(bytes)?
    } else if bytes.starts_with(b"PK\x03\x04") {
        zipped_shapefiles(bytes)?
    } else if text.trim_ascii_start().starts_with(b"{") {
        geojson(text, &stem)?
    } else {
        return Err(format!(
            "{file_name} is not a GeoPackage, a GeoJSON file or a zipped Shapefile. A Shapefile \
             is several files: put them all (.shp, .shx, .dbf and .prj) in one zip."
        ));
    };
    let in_file = features.len();
    if in_file == 0 {
        return Err(format!("There are no polygons in {file_name}."));
    }
    if let Some([low, high]) = near {
        features.retain(|feature| {
            let corners = || feature.parts.iter().flatten().flatten();
            (0..2).all(|axis| {
                corners().any(|c| c[axis] >= low[axis]) && corners().any(|c| c[axis] <= high[axis])
            })
        });
        if features.is_empty() {
            return Err(format!(
                "None of the {in_file} polygons in {file_name} is near any of this project's \
                 radargrams."
            ));
        }
    }
    let corners: usize = features
        .iter()
        .flat_map(|f| f.parts.iter().flatten())
        .map(Vec::len)
        .sum();
    if corners > MOST_CORNERS {
        return Err(format!(
            "The polygons in {file_name} have {corners} corners, and {MOST_CORNERS} is the most. \
             Keep only the ones that are needed, or simplify them."
        ));
    }
    Ok(Imported { features, in_file })
}

/// Polygons of a GeoJSON text, turned into degrees if it says that they are
/// in something else, as QGIS lets a GeoJSON file be.
fn geojson(text: &[u8], layer: &str) -> Result<Vec<Feature>, String> {
    let value: serde_json::Value =
        serde_json::from_slice(text).map_err(|e| format!("The GeoJSON cannot be read: {e}."))?;
    let crs = match value
        .pointer("/crs/properties/name")
        .and_then(|n| n.as_str())
    {
        None => None,
        Some(name) if name.contains("CRS84") => None,
        Some(name) => {
            // `urn:ogc:def:crs:EPSG::32633`, or `EPSG:32633`.
            let code: u32 = name
                .rsplit(':')
                .next()
                .filter(|_| name.to_ascii_uppercase().contains("EPSG"))
                .and_then(|code| code.parse().ok())
                .ok_or_else(|| {
                    "The GeoJSON is in a coordinate system that has no EPSG code. Save it in \
                     WGS 84 (EPSG:4326)."
                        .to_string()
                })?;
            (code != 4326)
                .then(|| Crs::from_user_input(&format!("EPSG:{code}")))
                .transpose()?
        }
    };
    let nothing = serde_json::Value::Null;
    let items: Vec<(&serde_json::Value, &serde_json::Value)> = match value["type"].as_str() {
        Some("FeatureCollection") => value["features"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| (&f["geometry"], &f["properties"]))
            .collect(),
        Some("Feature") => vec![(&value["geometry"], &value["properties"])],
        _ => vec![(&value, &nothing)],
    };
    let mut features = Vec::new();
    for (geometry, properties) in items {
        let mut parts = Vec::new();
        polygons_of(geometry, &mut parts)?;
        if parts.is_empty() {
            continue;
        }
        if let Some(crs) = &crs {
            for ring in parts.iter_mut().flatten() {
                let coords: Vec<Coord> = ring.iter().map(|c| Coord { x: c[0], y: c[1] }).collect();
                *ring = crate::coords::to_wgs84(&coords, crs)?
                    .iter()
                    .map(|c| [c.x, c.y])
                    .collect();
            }
        }
        if parts
            .iter()
            .flatten()
            .flatten()
            .any(|c| !(c[0].abs() <= 360.0 && c[1].abs() <= 90.0))
        {
            return Err(
                "The coordinates are not in degrees, and the file does not say what they are. \
                 Save it in WGS 84 (EPSG:4326)."
                    .into(),
            );
        }
        features.push(Feature {
            layer: layer.to_string(),
            properties: properties.as_object().cloned().unwrap_or_default(),
            parts,
        });
    }
    Ok(features)
}

fn polygons_of(geometry: &serde_json::Value, out: &mut Vec<Rings>) -> Result<(), String> {
    let read = |value: &serde_json::Value| -> Result<Rings, String> {
        // Any third number is a height.
        let rings: Vec<Vec<Vec<f64>>> = serde_json::from_value(value.clone())
            .map_err(|e| format!("A polygon in the GeoJSON cannot be read: {e}."))?;
        rings
            .into_iter()
            .map(|ring| {
                ring.into_iter()
                    .map(|c| match c[..] {
                        [x, y, ..] => Ok([x, y]),
                        _ => Err("A polygon has a corner without two coordinates.".to_string()),
                    })
                    .collect()
            })
            .collect()
    };
    match geometry["type"].as_str() {
        Some("Polygon") => out.push(read(&geometry["coordinates"])?),
        Some("MultiPolygon") => {
            for polygon in geometry["coordinates"].as_array().into_iter().flatten() {
                out.push(read(polygon)?);
            }
        }
        Some("GeometryCollection") => {
            for part in geometry["geometries"].as_array().into_iter().flatten() {
                polygons_of(part, out)?;
            }
        }
        _ => {}
    }
    out.retain(|rings| !rings.is_empty());
    Ok(())
}

fn scratch() -> Result<Scratch, String> {
    let mut random = [0_u8; 8];
    getrandom::fill(&mut random).map_err(|e| e.to_string())?;
    let dir =
        std::env::temp_dir().join(format!("ridal-outline-{:016x}", u64::from_le_bytes(random)));
    std::fs::create_dir(&dir).map_err(|e| format!("No room to read the file in: {e}."))?;
    Ok(Scratch(dir))
}

/// A directory that goes away with this.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn geopackage(bytes: &[u8]) -> Result<Vec<Feature>, String> {
    // The application id, which tells a GeoPackage from any other SQLite
    // database. Those have drivers that read other files.
    let id = bytes.get(68..72).unwrap_or_default();
    let version = bytes.get(60..64).unwrap_or_default();
    if !(id == b"GPKG" || id == b"GP10" || id == b"GP11") {
        return Err(format!(
            "The file is an SQLite database but not a GeoPackage (id {id:?}, version {version:?})."
        ));
    }
    let dir = scratch()?;
    let path = dir.0.join("outline.gpkg");
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let listing = gdal("ogrinfo", &["-ro", "-q"], &[path.as_os_str()])?;
    let mut features = Vec::new();
    for layer in polygon_layers(&String::from_utf8_lossy(&listing)) {
        features.extend(layer_features(&path, Some(&layer), &layer)?);
    }
    Ok(features)
}

/// The layers of `ogrinfo -q` that may have polygons:
/// `1: glaciers (Multi Polygon)`.
fn polygon_layers(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|line| {
            let (number, rest) = line.split_once(": ")?;
            number.trim().parse::<usize>().ok()?;
            let (name, kind) = rest.rsplit_once(" (").unwrap_or((rest, "Unknown"));
            let kind = kind.to_ascii_lowercase();
            let may = ["polygon", "surface", "unknown", "collection"]
                .iter()
                .any(|k| kind.contains(k));
            // A name with a dash first would be read as an option.
            (may && !name.starts_with('-')).then(|| name.to_string())
        })
        .collect()
}

fn zipped_shapefiles(bytes: &[u8]) -> Result<Vec<Feature>, String> {
    let bad = |e: zip::result::ZipError| format!("The zip file cannot be read: {e}.");
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(bad)?;
    let names: Vec<String> = archive
        .file_names()
        .map(|name| name.map(|n| n.into_owned()))
        .collect::<Result<_, _>>()
        .map_err(bad)?;
    let mut features = Vec::new();
    for name in &names {
        let Some(base) = name
            .to_ascii_lowercase()
            .strip_suffix(".shp")
            .map(|base| base.len())
            .filter(|_| !name.starts_with("__MACOSX"))
        else {
            continue;
        };
        // Taken out under a name of our own, and only the parts of a
        // Shapefile, so that nothing else in the zip is ever opened.
        let dir = scratch()?;
        for other in &names {
            let Some(extension) = other
                .get(..base)
                .filter(|start| *start == &name[..base])
                .and_then(|_| other[base..].strip_prefix('.'))
                .map(str::to_ascii_lowercase)
                .filter(|e| ["shp", "shx", "dbf", "prj", "cpg"].contains(&e.as_str()))
            else {
                continue;
            };
            let file = archive.by_name(other).map_err(bad)?;
            let mut content = Vec::new();
            file.take(MOST_UNZIPPED + 1)
                .read_to_end(&mut content)
                .map_err(|e| format!("{other} in the zip cannot be read: {e}."))?;
            if content.len() as u64 > MOST_UNZIPPED {
                return Err(format!("{other} in the zip is too large."));
            }
            std::fs::write(dir.0.join(format!("outline.{extension}")), content)
                .map_err(|e| e.to_string())?;
        }
        if !dir.0.join("outline.prj").exists() {
            return Err(format!(
                "{name} has no .prj file beside it in the zip, so nobody knows where it is."
            ));
        }
        let layer = Path::new(&name[..base])
            .file_name()
            .map_or_else(|| name.clone(), |n| n.to_string_lossy().into_owned());
        features.extend(layer_features(&dir.0.join("outline.shp"), None, &layer)?);
    }
    if features.is_empty()
        && !names
            .iter()
            .any(|n| n.to_ascii_lowercase().ends_with(".shp"))
    {
        return Err("There is no Shapefile (.shp) in the zip.".into());
    }
    Ok(features)
}

fn layer_features(path: &Path, layer: Option<&str>, name: &str) -> Result<Vec<Feature>, String> {
    #[rustfmt::skip]
    let options = [
        "-f", "GeoJSON", "-t_srs", "EPSG:4326", "-dim", "XY",
        "-lco", "COORDINATE_PRECISION=9", "/vsistdout/",
    ];
    let mut files = vec![path.as_os_str()];
    files.extend(layer.map(std::ffi::OsStr::new));
    let text = gdal("ogr2ogr", &options, &files)?;
    // It is in degrees whatever it says about itself.
    geojson(&text, name)
}

/// Run a GDAL tool on a file, and return what it prints.
fn gdal(tool: &str, options: &[&str], files: &[&std::ffi::OsStr]) -> Result<Vec<u8>, String> {
    let child = crate::tools::spawn_tool(
        std::process::Command::new(tool)
            .args(options)
            .args(files)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped()),
    )
    .map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "This server has no GDAL, which reading a GeoPackage or a Shapefile takes. Save the \
             outline as GeoJSON instead."
                .to_string()
        } else {
            format!("Could not run {tool}: {e}.")
        }
    })?;
    let output = child
        .wait_with_output()
        .map_err(|e| format!("Could not run {tool}: {e}."))?;
    if !output.status.success() {
        // Without the path, which is ours and means nothing to anyone.
        let error = String::from_utf8_lossy(&output.stderr);
        let error = error.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
        let path = files
            .first()
            .map(|f| f.to_string_lossy())
            .unwrap_or_default();
        return Err(format!(
            "GDAL cannot read the file: {}",
            error.replace(&*path, "it")
        ));
    }
    Ok(output.stdout)
}

/// Which features an expression is true for.
///
/// The same language as derived items, over each feature's attributes:
/// `name == "Drønbreen"`, `area_km2 > 5 && glac_name.contains("breen")`.
/// `areas` are in square kilometres and are what `area_km2` is, and `layer`
/// is the layer of the file. An attribute whose name is no identifier is
/// reached as `attributes["Glacier name"]`.
pub fn matching(features: &[Feature], areas: &[f64], filter: &str) -> Result<Vec<usize>, String> {
    let mut engine = rhai::Engine::new();
    engine.set_max_operations(20_000);
    engine.set_max_expr_depths(32, 32);
    engine.set_max_string_size(10_000);
    engine.set_max_array_size(1_000);
    engine.set_max_map_size(2_000);
    engine.disable_symbol("eval");
    let ast = engine.compile_expression(filter).map_err(|e| {
        // What SQL and QGIS write.
        let hint = if filter.contains('=') && !filter.contains("==") {
            " Compare with ==, as in name == \"Drønbreen\"."
        } else if filter.contains('\'') {
            " Text goes in double quotes."
        } else {
            ""
        };
        format!("The filter cannot be read: {e}.{hint}")
    })?;
    let names: std::collections::BTreeSet<&String> =
        features.iter().flat_map(|f| f.properties.keys()).collect();
    let mut found = Vec::new();
    for (i, (feature, area)) in features.iter().zip(areas).enumerate() {
        let mut scope = rhai::Scope::new();
        let mut attributes = rhai::Map::new();
        for name in &names {
            let value = match feature.properties.get(*name) {
                Some(serde_json::Value::String(text)) => text.clone().into(),
                Some(serde_json::Value::Bool(value)) => (*value).into(),
                Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN).into(),
                _ => rhai::Dynamic::UNIT,
            };
            attributes.insert(name.as_str().into(), value.clone());
            scope.push_constant_dynamic(name.as_str(), value);
        }
        scope.push_constant("attributes", attributes);
        scope.push_constant("layer", feature.layer.clone());
        scope.push_constant("area_km2", *area);
        match engine.eval_ast_with_scope::<rhai::Dynamic>(&mut scope, &ast) {
            Ok(value) => match value.as_bool() {
                Ok(true) => found.push(i),
                Ok(false) => {}
                Err(kind) => {
                    return Err(format!(
                        "The filter has to be true or false for each polygon, and it is a {kind}."
                    ))
                }
            },
            Err(e) => match *e {
                rhai::EvalAltResult::ErrorVariableNotFound(name, _) => {
                    return Err(format!(
                        "The polygons have no attribute '{name}'. They have: {}, layer, area_km2.",
                        names
                            .iter()
                            .map(|n| n.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ))
                }
                // Something like `.contains` on an attribute this one lacks.
                rhai::EvalAltResult::ErrorFunctionNotFound(..)
                    if feature.properties.len() < names.len()
                        || feature.properties.values().any(serde_json::Value::is_null) => {}
                other => return Err(format!("The filter cannot be worked out: {other}.")),
            },
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO: &str = r#"{"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"name": "Drønbreen", "n": 3, "Long name": "x"},
         "geometry": {"type": "MultiPolygon", "coordinates": [
            [[[16.0, 78.0, 5], [16.1, 78.0, 5], [16.1, 78.1, 5], [16.0, 78.0, 5]],
             [[16.05, 78.02], [16.06, 78.02], [16.06, 78.03], [16.05, 78.02]]],
            [[[16.2, 78.0], [16.3, 78.0], [16.3, 78.1], [16.2, 78.0]]]]}},
        {"type": "Feature", "properties": {"name": null, "n": 9},
         "geometry": {"type": "Polygon", "coordinates":
            [[[20.0, 70.0], [20.1, 70.0], [20.1, 70.1], [20.0, 70.0]]]}},
        {"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1, 2]}}
    ]}"#;

    #[test]
    fn geojson_keeps_parts_holes_and_attributes() {
        let read = import(TWO.as_bytes(), "glaciers.geojson", None).unwrap();
        assert_eq!((read.in_file, read.features.len()), (2, 2));
        let first = &read.features[0];
        assert_eq!(first.layer, "glaciers");
        assert_eq!(first.properties["name"], "Drønbreen");
        let rings: Vec<usize> = first.parts.iter().map(Vec::len).collect();
        assert_eq!(rings, [2, 1]);
        assert_eq!(first.parts[0][0][0], [16.0, 78.0]);
    }

    #[test]
    fn only_what_is_near_the_radargrams_is_kept() {
        let near = Some([[15.0, 77.5], [16.05, 78.5]]);
        let read = import(TWO.as_bytes(), "glaciers.geojson", near).unwrap();
        assert_eq!((read.in_file, read.features.len()), (2, 1));
        let far = Some([[0.0, 0.0], [1.0, 1.0]]);
        let error = import(TWO.as_bytes(), "glaciers.geojson", far).unwrap_err();
        assert!(error.contains("None of the 2 polygons"), "{error}");
    }

    #[test]
    fn projected_geojson_is_turned_into_degrees_if_it_says_so() {
        let square = |crs: &str| {
            format!(
                r#"{{"type": "FeatureCollection", {crs} "features": [{{"type": "Feature",
                "properties": {{}}, "geometry": {{"type": "Polygon", "coordinates":
                [[[500000, 8600000], [501000, 8600000], [501000, 8601000], [500000, 8600000]]]}}}}]}}"#
            )
        };
        let crs =
            r#""crs": {"type": "name", "properties": {"name": "urn:ogc:def:crs:EPSG::32633"}},"#;
        let read = import(square(crs).as_bytes(), "a.geojson", None).unwrap();
        let corner = read.features[0].parts[0][0][0];
        assert!((corner[0] - 15.0).abs() < 1e-6 && (corner[1] - 77.5).abs() < 0.1);
        let error = import(square("").as_bytes(), "a.geojson", None).unwrap_err();
        assert!(error.contains("not in degrees"), "{error}");
    }

    #[test]
    fn geopackages_and_zipped_shapefiles_are_read_as_geojson_is() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("glaciers.geojson");
        std::fs::write(&source, TWO).unwrap();
        let convert = |format: &str, target: &Path, layer: &str| {
            #[rustfmt::skip]
            let options = ["-f", format, "-t_srs", "EPSG:32633", "-nln", layer,
                "-nlt", "MULTIPOLYGON", "-where", "n > 0"];
            gdal(
                "ogr2ogr",
                &options,
                &[target.as_os_str(), source.as_os_str()],
            )
            .unwrap();
        };
        let package = dir.path().join("a.gpkg");
        convert("GPKG", &package, "tåkebreen 2010 (new)");
        let shape = dir.path().join("inventory.shp");
        convert("ESRI Shapefile", &shape, "inventory");

        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for extension in ["shp", "shx", "dbf", "prj", "cpg"] {
            use std::io::Write;
            // Not every version of GDAL writes the `.cpg`, nor does every
            // inventory come with one.
            let Ok(bytes) = std::fs::read(shape.with_extension(extension)) else {
                assert_eq!(extension, "cpg");
                continue;
            };
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(format!("region 07/Inventory.{extension}"), options)
                .unwrap();
            zip.write_all(&bytes).unwrap();
        }
        let zipped = zip.finish().unwrap().into_inner();

        let wanted = import(TWO.as_bytes(), "glaciers.geojson", None).unwrap();
        for (bytes, name, layer) in [
            (
                std::fs::read(&package).unwrap(),
                "a.gpkg",
                "tåkebreen 2010 (new)",
            ),
            (zipped, "a.zip", "Inventory"),
        ] {
            let read = import(&bytes, name, None).unwrap();
            assert_eq!(read.features.len(), 2, "{name}");
            assert_eq!(read.features[0].layer, layer);
            assert_eq!(read.features[0].properties["name"], "Drønbreen");
            assert_eq!(read.features[0].parts.len(), 2);
            let sum = |f: &Feature| f.parts.iter().flatten().map(Vec::len).sum::<usize>();
            assert_eq!(sum(&read.features[0]), sum(&wanted.features[0]));
        }
    }

    #[test]
    fn what_is_no_outline_is_refused_with_a_reason() {
        let error = |bytes: &[u8]| import(bytes, "x.shp", None).unwrap_err();
        assert!(error(b"\x00\x00\x27\x0a").contains("in one zip"));
        assert!(error(b"SQLite format 3\0 and then some").contains("not a GeoPackage"));
        assert!(error(br#"{"type": "Point", "coordinates": [1, 2]}"#).contains("no polygons"));
        assert!(error(b"PK\x03\x04").contains("zip"));
        crate::tools::without_tools(|| {
            let mut package = b"SQLite format 3\0".to_vec();
            package.resize(68, 0);
            package.extend(b"GPKG");
            assert!(error(&package).contains("GeoJSON instead"));
        });
    }

    #[test]
    fn a_filter_chooses_by_attribute() {
        let features = import(TWO.as_bytes(), "glaciers.geojson", None)
            .unwrap()
            .features;
        let areas = [12.0, 0.5];
        let run = |filter: &str| matching(&features, &areas, filter);
        assert_eq!(run("name == \"Drønbreen\"").unwrap(), [0]);
        assert_eq!(run("name.contains(\"breen\")").unwrap(), [0]);
        assert_eq!(run("n >= 9").unwrap(), [1]);
        assert_eq!(
            run("area_km2 > 0.1 && layer == \"glaciers\"").unwrap(),
            [0, 1]
        );
        assert_eq!(run("attributes[\"Long name\"] == \"x\"").unwrap(), [0]);
        for (filter, says) in [
            ("name = \"Drønbreen\"", "Compare with =="),
            ("title == \"Drønbreen\"", "no attribute 'title'"),
            ("n", "true or false"),
            ("loop { }", "cannot be read"),
        ] {
            let error = run(filter).unwrap_err();
            assert!(error.contains(says), "{filter}: {error}");
        }
    }
}
