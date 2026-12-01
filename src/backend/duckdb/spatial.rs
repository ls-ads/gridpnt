//! Geospatial files read with DuckDB's `spatial` extension (`ST_Read`,
//! through GDAL): GeoJSON, FlatGeobuf, GeoPackage and shapefiles. (DB-048)
//!
//! A GeoPackage holds several layers, each a view; gridpnt lists them
//! itself, as it lists a workbook's sheets, since a GeoPackage is an SQLite
//! file. A shapefile is read with its sidecar files, which are allowed one
//! by one, never their whole directory. Geometries show as WKT text.

use std::path::Path;

use super::{Access, Secrets, Source, literal, refuse_globs};
use crate::backend::Result;

const KINDS: &[&str] = &["geojson", "fgb", "gpkg", "shp"];
/// A shapefile's sidecars: its index, attributes, projection and code page.
const SIDECARS: &[&str] = &["shx", "dbf", "prj", "cpg"];

pub(super) fn is_spatial(path: &Path) -> bool {
    extension(path).is_some_and(|e| KINDS.contains(&e.as_str()))
}

fn extension(path: &Path) -> Option<String> {
    path.extension()?.to_str().map(str::to_ascii_lowercase)
}

pub(super) fn source(path: &Path) -> Result<Source> {
    let text = path.to_str().ok_or("DuckDB needs a UTF-8 path")?;
    refuse_globs(text)?;
    let path_literal = literal(text);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or("missing DuckDB view name")?
        .to_string();
    let whole = vec![(stem, format!("ST_Read({path_literal})"))];
    let mut files = vec![path_literal.clone()];
    let views = match extension(path).as_deref() {
        Some("gpkg") => {
            // SQLite's own files beside the package.
            for suffix in ["-wal", "-shm", "-journal"] {
                files.push(literal(&format!("{text}{suffix}")));
            }
            match layers(path) {
                Ok(layers) if !layers.is_empty() => layers
                    .into_iter()
                    .map(|layer| {
                        let call = format!("ST_Read({path_literal}, layer = {})", literal(&layer));
                        (layer, call)
                    })
                    .collect(),
                // A package gridpnt cannot list still shows its first layer.
                _ => whole,
            }
        }
        Some("shp") => {
            for sidecar in SIDECARS {
                for name in [sidecar.to_string(), sidecar.to_ascii_uppercase()] {
                    let file = path.with_extension(name);
                    files.push(literal(file.to_str().ok_or("DuckDB needs a UTF-8 path")?));
                }
            }
            whole
        }
        _ => whole,
    };
    Ok(Source::DataFile {
        views,
        access: Access::Files(files),
        extensions: vec!["spatial"],
        secrets: Secrets::default(),
    })
}

/// A GeoPackage's layers: its feature and attribute tables, as its
/// `gpkg_contents` table lists them.
fn layers(path: &Path) -> Result<Vec<String>> {
    let conn = crate::backend::sqlite::open_read_only(path)?;
    let mut statement = conn
        .prepare(
            "SELECT table_name FROM gpkg_contents WHERE data_type IN ('features', 'attributes') ORDER BY table_name",
        )
        .map_err(|e| e.to_string())?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shapefile_is_allowed_its_sidecars_and_nothing_else() {
        let Source::DataFile {
            views,
            access,
            extensions,
            ..
        } = source(Path::new("/maps/cities.shp")).unwrap()
        else {
            panic!("not a data file")
        };
        assert_eq!(
            views,
            [("cities".to_string(), "ST_Read('/maps/cities.shp')".to_string())]
        );
        assert_eq!(extensions, ["spatial"]);
        let Access::Files(files) = access else {
            panic!("not a file list")
        };
        assert_eq!(files.len(), 1 + 2 * SIDECARS.len());
        assert!(files.contains(&"'/maps/cities.dbf'".to_string()));
        assert!(files.contains(&"'/maps/cities.SHX'".to_string()));
        assert!(files.iter().all(|f| f.starts_with("'/maps/cities.")));
    }

    #[test]
    fn spatial_files_are_known_by_their_extension() {
        for name in ["a.geojson", "a.GeoJSON", "a.fgb", "a.gpkg", "a.SHP"] {
            assert!(is_spatial(Path::new(name)), "{name}");
        }
        for name in ["a.json", "a.shx", "a.dbf", "a.kml"] {
            assert!(!is_spatial(Path::new(name)), "{name}");
        }
    }
}
