//! Writing one band of numbers as a GeoTIFF.
//!
//! By hand rather than through GDAL, which is an optional tool, or the
//! `tiff` crate, which cannot write tiles. It is tiled and compressed with
//! the directory first, so it can be read piece by piece like a
//! cloud-optimized one; it has no overviews, which a grid of this size does
//! not need.

use std::io::{Read, Write};

use rayon::prelude::*;

use super::interpolate::Grid;

/// What a cell outside the outline holds. A number and not NaN, which some
/// programs show as a value.
pub const NO_DATA: f32 = -9999.0;

const TILE: usize = 256;

const SHORT: u16 = 3;
const LONG: u16 = 4;
const DOUBLE: u16 = 12;
const ASCII: u16 = 2;

/// `values` by row from the north, NaN where there is none, in the
/// projected CRS with this EPSG code. `description` names the band, which is
/// what QGIS shows, and `metadata` is kept with the file.
pub fn write(
    grid: &Grid,
    values: &[f32],
    epsg: u16,
    description: &str,
    metadata: &[(&str, String)],
) -> Vec<u8> {
    let across = grid.columns.div_ceil(TILE);
    let down = grid.rows.div_ceil(TILE);
    let tiles: Vec<Vec<u8>> = (0..across * down)
        .into_par_iter()
        .map(|t| tile(grid, values, t % across, t / across))
        .collect();

    let mut tags: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();
    let mut short = |tag: u16, values: &[u16]| {
        let bytes = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        tags.push((tag, SHORT, values.len() as u32, bytes));
    };
    short(258, &[32]); // bits per sample
    short(259, &[8]); // deflate
    short(262, &[1]); // the least value is black
    short(277, &[1]); // samples per pixel
    short(284, &[1]); // contiguous
    short(322, &[TILE as u16]);
    short(323, &[TILE as u16]);
    short(339, &[3]); // floating point
                      // GeoTIFF keys: projected, cells are areas, this EPSG code, in metres.
    #[rustfmt::skip]
    short(34735, &[
        1, 1, 0, 4,
        1024, 0, 1, 1,
        1025, 0, 1, 1,
        3072, 0, 1, epsg,
        3076, 0, 1, 9001,
    ]);
    let long =
        |values: &[u32]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let double =
        |values: &[f64]| -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let text = |tag: u16, text: &str| {
        let mut bytes = text.replace('\0', " ").into_bytes();
        bytes.push(0);
        (tag, ASCII, bytes.len() as u32, bytes)
    };
    tags.push((256, LONG, 1, long(&[grid.columns as u32])));
    tags.push((257, LONG, 1, long(&[grid.rows as u32])));
    let sizes: Vec<u32> = tiles.iter().map(|t| t.len() as u32).collect();
    tags.push((325, LONG, sizes.len() as u32, long(&sizes)));
    // Filled in below, once it is known where the tiles begin.
    tags.push((324, LONG, sizes.len() as u32, vec![0; 4 * sizes.len()]));
    tags.push((33550, DOUBLE, 3, double(&[grid.cell, grid.cell, 0.0])));
    let corner = [0.0, 0.0, 0.0, grid.west, grid.north, 0.0];
    tags.push((33922, DOUBLE, 6, double(&corner)));
    tags.push(text(42113, &NO_DATA.to_string()));
    tags.push(text(42112, &metadata_xml(description, metadata)));
    tags.sort_by_key(|(tag, ..)| *tag);

    // The header, the directory, what does not fit in it, then the tiles.
    let directory = 8;
    let mut place = directory + 2 + 12 * tags.len() + 4;
    let mut places = Vec::with_capacity(tags.len());
    for (.., bytes) in &tags {
        if bytes.len() > 4 {
            places.push(Some(place));
            place += bytes.len().next_multiple_of(2);
        } else {
            places.push(None);
        }
    }
    let mut offset = place as u32;
    let offsets: Vec<u32> = sizes
        .iter()
        .map(|size| {
            let here = offset;
            offset += size;
            here
        })
        .collect();
    for (tag, _, _, bytes) in &mut tags {
        if *tag == 324 {
            *bytes = long(&offsets);
        }
    }

    let mut out = Vec::with_capacity(offset as usize);
    out.extend(b"II\x2a\x00");
    out.extend((directory as u32).to_le_bytes());
    out.extend((tags.len() as u16).to_le_bytes());
    for ((tag, kind, count, bytes), place) in tags.iter().zip(&places) {
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(count.to_le_bytes());
        match place {
            Some(place) => out.extend((*place as u32).to_le_bytes()),
            None => {
                let mut value = bytes.clone();
                value.resize(4, 0);
                out.extend(value);
            }
        }
    }
    out.extend(0_u32.to_le_bytes());
    for ((.., bytes), place) in tags.iter().zip(&places) {
        if place.is_some() {
            out.extend(bytes);
            if bytes.len() % 2 == 1 {
                out.push(0);
            }
        }
    }
    for tile in tiles {
        out.extend(tile);
    }
    out
}

/// The values of a file that [`write`] made, as they were given to it: by row
/// from the north, NaN where there is none. Only for those, so that a map that
/// was kept is one file and not also a copy to draw it from.
pub fn read(bytes: &[u8]) -> Option<(usize, usize, Vec<f32>)> {
    let u16_at = |at: usize| -> Option<u16> {
        Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
    };
    let u32_at = |at: usize| -> Option<usize> {
        Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    if bytes.get(..4)? != b"II\x2a\x00" {
        return None;
    }
    let directory = u32_at(4)?;
    // How many numbers a tag has, and where the first is.
    let find = |wanted: u16| -> Option<(usize, usize)> {
        (0..usize::from(u16_at(directory)?))
            .map(|i| directory + 2 + 12 * i)
            .find(|at| u16_at(*at) == Some(wanted))
            .and_then(|at| {
                let count = u32_at(at + 4)?;
                Some((count, if count > 1 { u32_at(at + 8)? } else { at + 8 }))
            })
    };
    let (columns, rows) = (u32_at(find(256)?.1)?, u32_at(find(257)?.1)?);
    if columns.checked_mul(rows)? > super::interpolate::MOST_CELLS {
        return None;
    }
    let ((tiles, offsets), (_, sizes)) = (find(324)?, find(325)?);
    let across = columns.div_ceil(TILE);
    if tiles != across * rows.div_ceil(TILE) {
        return None;
    }
    let mut values = vec![f32::NAN; columns * rows];
    let mut tile = Vec::with_capacity(TILE * TILE * 4);
    for t in 0..tiles {
        let from = u32_at(offsets + 4 * t)?;
        let packed = bytes.get(from..from.checked_add(u32_at(sizes + 4 * t)?)?)?;
        tile.clear();
        // One byte more than there should be is enough to know it is wrong.
        flate2::read::ZlibDecoder::new(packed)
            .take((TILE * TILE * 4 + 1) as u64)
            .read_to_end(&mut tile)
            .ok()?;
        if tile.len() != TILE * TILE * 4 {
            return None;
        }
        for (i, value) in tile.as_chunks::<4>().0.iter().enumerate() {
            let (x, y) = (t % across * TILE + i % TILE, t / across * TILE + i / TILE);
            let value = f32::from_le_bytes(*value);
            if x < columns && y < rows && value != NO_DATA {
                values[y * columns + x] = value;
            }
        }
    }
    Some((columns, rows, values))
}

/// One tile, compressed. Past the edges of the grid it has no data.
fn tile(grid: &Grid, values: &[f32], column: usize, row: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(TILE * TILE * 4);
    for y in row * TILE..(row + 1) * TILE {
        for x in column * TILE..(column + 1) * TILE {
            let value = if x < grid.columns && y < grid.rows {
                values[y * grid.columns + x]
            } else {
                f32::NAN
            };
            let value = if value.is_nan() { NO_DATA } else { value };
            bytes.extend(value.to_le_bytes());
        }
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&bytes).expect("writing to memory");
    encoder.finish().expect("writing to memory")
}

/// GDAL's own metadata tag.
fn metadata_xml(description: &str, metadata: &[(&str, String)]) -> String {
    let once = |text: &str| {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    // Twice, as GDAL does when it writes one: it also reads it twice.
    let escape = |text: &str| once(&once(text));
    let mut xml = String::from("<GDALMetadata>\n");
    xml.push_str(&format!(
        "  <Item name=\"DESCRIPTION\" sample=\"0\" role=\"description\">{}</Item>\n",
        escape(description)
    ));
    for (name, value) in metadata {
        xml.push_str(&format!(
            "  <Item name=\"{}\">{}</Item>\n",
            escape(name),
            escape(value)
        ));
    }
    xml.push_str("</GDALMetadata>");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read back by GDAL, which is what QGIS opens it with.
    #[test]
    fn gdal_reads_what_is_written() {
        // Wider than a tile, and with a cell without a value.
        let grid = Grid {
            west: 500_000.0,
            north: 8_600_000.0,
            cell: 20.0,
            columns: 300,
            rows: 40,
        };
        let mut values: Vec<f32> = (0..300 * 40).map(|i| i as f32 / 10.0).collect();
        values[5] = f32::NAN;
        let metadata = [("RIDAL_METHOD", "kriging & <more>".to_string())];
        let bytes = write(&grid, &values, 32633, "Tykkelse på isen", &metadata);
        let (columns, rows, back) = read(&bytes).unwrap();
        assert_eq!((columns, rows), (300, 40));
        assert!(back[5].is_nan());
        assert!((0..300 * 40).all(|i| i == 5 || back[i] == values[i]));
        // Cut short, or something else: nothing rather than a panic.
        for end in [0, 3, 8, 100, bytes.len() / 2, bytes.len() - 1] {
            assert!(read(&bytes[..end]).is_none(), "{end}");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("surface.tif");
        std::fs::write(&path, bytes).unwrap();

        let run = |command: &mut std::process::Command| {
            let child = crate::tools::spawn_tool(
                command
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped()),
            )
            .unwrap();
            let output = child.wait_with_output().unwrap();
            let error = String::from_utf8_lossy(&output.stderr).into_owned();
            assert!(output.status.success() && error.is_empty(), "{error}");
            String::from_utf8(output.stdout).unwrap()
        };
        let info = run(std::process::Command::new("gdalinfo")
            .args(["-json", "-stats", "--config", "GDAL_PAM_ENABLED", "NO"])
            .arg(&path));
        let info: serde_json::Value = serde_json::from_str(&info).unwrap();
        assert_eq!(info["size"], serde_json::json!([300, 40]));
        assert_eq!(
            info["geoTransform"],
            serde_json::json!([500_000.0, 20.0, 0.0, 8_600_000.0, 0.0, -20.0])
        );
        assert!(info["coordinateSystem"]["wkt"]
            .as_str()
            .unwrap()
            .contains("UTM zone 33N"));
        assert_eq!(info["metadata"][""]["RIDAL_METHOD"], "kriging & <more>");
        let band = &info["bands"][0];
        assert_eq!(band["type"], "Float32");
        assert_eq!(band["description"], "Tykkelse på isen");
        assert_eq!(band["noDataValue"], -9999.0);
        assert_eq!(band["minimum"], 0.0);
        // The last cell, in the second tile.
        let value = run(std::process::Command::new("gdallocationinfo")
            .arg("-valonly")
            .arg(&path)
            .args(["299", "39"]));
        assert!((value.trim().parse::<f32>().unwrap() - 1199.9).abs() < 1e-3);
    }
}
