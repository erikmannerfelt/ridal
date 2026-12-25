//! Interpolated maps that somebody kept.
//!
//! ```text
//! ridal_data/maps/{id}/map.json         what it is, and the settings it was made with
//! ridal_data/maps/{id}/surface.json     what the page shows beside the map
//! ridal_data/maps/{id}/values.tif       the map, as it is downloaded
//! ridal_data/maps/{id}/uncertainty.tif  its uncertainty
//! ```
//!
//! The result is kept and not only the settings, because the picks behind it
//! change: a map that was handed in has to stay what it was. The two GeoTIFFs
//! are the only copy of the numbers, and the page is drawn from them.
//!
//! How much room each takes is measured from its files whenever it is asked,
//! like the size of the project. `map.json` is written last and removed first,
//! so a directory without one is what an interrupted save left behind, and
//! [`create`] clears those away.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::store::{DocumentStore, Expectation, StoreError};
use crate::identity::MapId;

const DIR: &str = "maps";
const MAP: &str = "map.json";
const SURFACE: &str = "surface.json";

/// A map that was kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedMap {
    pub id: MapId,
    pub name: String,
    /// The account that saved it.
    pub by: String,
    pub at: String,
    /// Whether everyone in the project sees it, or only `by` and operators.
    pub shared: bool,
    /// The version of Ridal that made it.
    pub version: String,
    /// What was interpolated, by name.
    pub what: String,
    /// Whether that was a released consensus, which is the same for everyone.
    pub released: bool,
    /// Whether it is of everyone's picks though that was not released, as an
    /// operator sees it. Otherwise it is of `by`'s own.
    pub everyones: bool,
    /// The unit of the values, as it is written: empty when they have none.
    pub unit: String,
    /// The outline, by name.
    pub outline: String,
    pub crs: String,
    pub west: f64,
    pub north: f64,
    pub cell: f64,
    pub columns: usize,
    pub rows: usize,
    /// The mean of the values, and the area they cover in square metres.
    pub mean: f64,
    pub area: f64,
    /// A hash of the picks and outlines it was made from.
    pub inputs: String,
    /// The settings, as the interpolation takes them.
    pub settings: serde_json::Value,
}

/// The two files of numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Band {
    Values,
    Uncertainty,
}

impl Band {
    fn file(self) -> &'static str {
        match self {
            Band::Values => "values.tif",
            Band::Uncertainty => "uncertainty.tif",
        }
    }
}

/// What is written beside the [`SavedMap`].
pub struct Files {
    pub surface: String,
    pub values: Vec<u8>,
    pub uncertainty: Vec<u8>,
}

impl Files {
    pub fn bytes(&self) -> u64 {
        (self.surface.len() + self.values.len() + self.uncertainty.len()) as u64
    }
}

fn dir(id: &MapId) -> PathBuf {
    Path::new(DIR).join(id.as_str())
}

/// An id for a map called `name` that no other map has.
pub fn free_id(store: &DocumentStore, name: &str) -> Result<MapId, StoreError> {
    let taken = store.list_subdirectories(Path::new(DIR))?;
    let short: String = name.chars().take(60).collect();
    let base = MapId::from_fallback(&short)
        .or_else(|_| MapId::from_fallback(&format!("map {short}")))
        .unwrap_or_else(|_| MapId::new("map").expect("a slug"));
    if !taken.iter().any(|t| t == base.as_str()) {
        return Ok(base);
    }
    Ok((2..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !taken.contains(id))
        .and_then(|id| MapId::new(id).ok())
        .expect("a slug of 60 characters has room for a number"))
}

/// Keep a map under an id that [`free_id`] gave. The caller sees to it that
/// only one is being saved at a time.
pub fn create(store: &DocumentStore, map: &SavedMap, files: &Files) -> Result<(), StoreError> {
    let write = |name: &str, bytes: &[u8]| {
        store
            .write_bytes(&dir(&map.id).join(name), bytes, &Expectation::Absent)
            .map(|_| ())
    };
    let text = serde_json::to_string_pretty(map).expect("a saved map is plain data");
    let written = write(SURFACE, files.surface.as_bytes())
        .and_then(|()| write(Band::Values.file(), &files.values))
        .and_then(|()| write(Band::Uncertainty.file(), &files.uncertainty))
        .and_then(|()| write(MAP, text.as_bytes()));
    if written.is_err() {
        // Most likely the disk is full, so nothing may be left on it.
        let _ = std::fs::remove_dir_all(store.root().join(dir(&map.id)));
    }
    written
}

/// Remove what interrupted saves left. Not while one is going on.
pub fn clear_leftovers(store: &DocumentStore) -> Result<(), StoreError> {
    for name in store.list_subdirectories(Path::new(DIR))? {
        let dir = store.root().join(DIR).join(&name);
        if !dir.join(MAP).exists() {
            std::fs::remove_dir_all(&dir).map_err(|source| StoreError::Io { path: dir, source })?;
        }
    }
    Ok(())
}

/// Change what is said about a map: its name, and who sees it.
pub fn update(store: &DocumentStore, map: &SavedMap) -> Result<(), StoreError> {
    let text = serde_json::to_string_pretty(map).expect("a saved map is plain data");
    store
        .write(&dir(&map.id).join(MAP), &text, &Expectation::Present)
        .map(|_| ())
}

pub fn read(store: &DocumentStore, id: &MapId) -> Result<Option<SavedMap>, String> {
    let path = dir(id).join(MAP);
    let Some(document) = store.read(&path).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    serde_json::from_str(&document.text)
        .map(Some)
        .map_err(|e| format!("{} could not be read: {e}", path.display()))
}

/// Every map and how many bytes it takes, by id.
pub fn list(store: &DocumentStore) -> Result<Vec<(SavedMap, u64)>, String> {
    let names = store
        .list_subdirectories(Path::new(DIR))
        .map_err(|e| e.to_string())?;
    let mut maps = Vec::with_capacity(names.len());
    for name in names {
        let id = MapId::new(&name)
            .map_err(|e| format!("a saved map is named '{name}', which is not an id: {e}"))?;
        if let Some(map) = read(store, &id)? {
            maps.push((map, bytes(store, &id)));
        }
    }
    Ok(maps)
}

/// How many bytes a map takes.
pub fn bytes(store: &DocumentStore, id: &MapId) -> u64 {
    super::directory_size(&store.root().join(dir(id)))
}

/// One of its GeoTIFFs.
pub fn file(store: &DocumentStore, id: &MapId, band: Band) -> Result<Option<Vec<u8>>, StoreError> {
    let read = store.read_bytes(&dir(id).join(band.file()))?;
    Ok(read.map(|(bytes, _)| bytes))
}

/// What the page shows beside the map.
pub fn surface(store: &DocumentStore, id: &MapId) -> Result<Option<String>, StoreError> {
    Ok(store.read(&dir(id).join(SURFACE))?.map(|d| d.text))
}

/// Remove a map and its files. `false` when there was none.
pub fn remove(store: &DocumentStore, id: &MapId) -> Result<bool, StoreError> {
    if !store.remove(&dir(id).join(MAP), &Expectation::Any)? {
        return Ok(false);
    }
    let path = store.root().join(dir(id));
    std::fs::remove_dir_all(&path).map_err(|source| StoreError::Io { path, source })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(id: MapId) -> SavedMap {
        SavedMap {
            name: id.to_string(),
            id,
            by: "alice".into(),
            at: "2026-12-25T12:00:00Z".into(),
            shared: false,
            version: "1".into(),
            what: "Thickness".into(),
            released: false,
            everyones: false,
            unit: "m".into(),
            outline: "Glacier".into(),
            crs: "EPSG:32633".into(),
            west: 0.0,
            north: 0.0,
            cell: 10.0,
            columns: 2,
            rows: 1,
            mean: 1.0,
            area: 200.0,
            inputs: String::new(),
            settings: serde_json::json!({}),
        }
    }

    #[test]
    fn a_map_is_kept_measured_and_removed_whole() {
        let root = tempfile::tempdir().unwrap();
        let store = DocumentStore::new(root.path().to_path_buf());
        let files = Files {
            surface: "{}".into(),
            values: vec![1; 1000],
            uncertainty: vec![2; 500],
        };
        let id = free_id(&store, "Ice thickness, Drønbreen!").unwrap();
        create(&store, &map(id.clone()), &files).unwrap();
        // The same name again, and one with nothing to make an id of.
        let second = free_id(&store, "Ice thickness, Drønbreen!").unwrap();
        assert_eq!(second.as_str(), format!("{id}-2"));
        assert_eq!(free_id(&store, "冰").unwrap().as_str(), "map");
        assert!(free_id(&store, &"x".repeat(500)).is_ok());

        let listed = list(&store).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].1 > files.bytes(), "{}", listed[0].1);
        let values = file(&store, &id, Band::Values).unwrap().unwrap();
        assert_eq!(values, files.values);

        // What an interrupted save leaves takes room and is not a map.
        let left = root.path().join("maps/left");
        std::fs::create_dir(&left).unwrap();
        std::fs::write(left.join("values.tif"), [0; 10]).unwrap();
        assert_eq!(list(&store).unwrap().len(), 1);
        clear_leftovers(&store).unwrap();
        assert!(!left.exists());

        assert!(remove(&store, &id).unwrap());
        assert!(!remove(&store, &id).unwrap());
        assert_eq!(store.list_subdirectories(Path::new(DIR)).unwrap().len(), 0);
    }
}
