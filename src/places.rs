//! Where an IP address is, approximately: a lookup in a local MMDB file such as DB-IP Lite.
//! No file, no places; the node never asks another service about its peers.

use maxminddb::Reader;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

/// How often the file is checked for a newer version.
const CHECK_INTERVAL: Duration = Duration::from_secs(60);

/// A city, as public answers show it. The position is that of the city.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Place {
    pub city: Option<String>,
    pub country: Option<String>,
    /// ISO 3166 country code.
    pub code: Option<String>,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
}

impl Place {
    /// The same without the city, for a computer that may stand in somebody's home.
    pub fn country_only(self) -> Place {
        Place {
            city: None,
            lat: None,
            lon: None,
            ..self
        }
    }
}

#[derive(Deserialize)]
struct Record {
    city: Option<Named>,
    country: Option<Named>,
    location: Option<Location>,
}

#[derive(Deserialize)]
struct Named {
    iso_code: Option<String>,
    names: Option<Names>,
}

#[derive(Deserialize)]
struct Names {
    en: Option<String>,
}

#[derive(Deserialize)]
struct Location {
    latitude: Option<f64>,
    longitude: Option<f64>,
}

type File = Arc<Reader<Vec<u8>>>;

#[derive(Default)]
struct Loaded {
    checked: Option<Instant>,
    modified: Option<SystemTime>,
    file: Option<File>,
}

pub struct Places {
    path: Option<PathBuf>,
    interval: Duration,
    loaded: Mutex<Loaded>,
}

impl Places {
    pub fn new(path: Option<PathBuf>) -> Places {
        Places {
            path,
            interval: CHECK_INTERVAL,
            loaded: Mutex::default(),
        }
    }

    /// The newest readable version. A replacement that cannot be read leaves the old one in use.
    fn file(&self) -> Option<File> {
        let path = self.path.as_ref()?;
        let mut loaded = self.loaded.lock().unwrap();
        if loaded
            .checked
            .is_none_or(|at| at.elapsed() >= self.interval)
        {
            loaded.checked = Some(Instant::now());
            let modified = std::fs::metadata(path).and_then(|m| m.modified()).ok();
            if modified.is_some() && modified != loaded.modified {
                loaded.modified = modified;
                match Reader::open_readfile(path) {
                    Ok(reader) => {
                        println!("Places are read from {}", path.display());
                        loaded.file = Some(Arc::new(reader));
                    }
                    Err(error) => eprintln!("places: cannot read {}: {error}", path.display()),
                }
            }
        }
        loaded.file.clone()
    }

    pub fn lookup(&self, ip: IpAddr) -> Option<Place> {
        let file = self.file()?;
        let found = file.lookup(ip.to_canonical()).ok()?;
        let record: Record = found.decode().ok()??;
        let name = |named: &Option<Named>| named.as_ref()?.names.as_ref()?.en.clone();
        let degrees = |value: Option<f64>, limit: f64| {
            value
                .filter(|v| v.abs() <= limit)
                .map(|v| (v * 100.0).round() / 100.0)
        };
        let location = record.location.as_ref();
        let place = Place {
            city: name(&record.city).filter(|city| !city.is_empty()),
            country: name(&record.country),
            code: record.country.as_ref().and_then(|c| c.iso_code.clone()),
            lat: degrees(location.and_then(|l| l.latitude), 90.0),
            lon: degrees(location.and_then(|l| l.longitude), 180.0),
        };
        (place.country.is_some() || place.code.is_some()).then_some(place)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Invented places for private addresses, see `scripts/make-places.mjs`.
    pub(crate) fn test_file() -> PathBuf {
        PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/vectors/places.mmdb"
        ))
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn a_known_address_has_a_place() {
        let places = Places::new(Some(test_file()));
        let expected = Place {
            city: Some("São Paulo".into()),
            country: Some("Brazil".into()),
            code: Some("BR".into()),
            lat: Some(-23.56),
            lon: Some(-46.64),
        };
        assert_eq!(places.lookup(ip("10.213.7.12")), Some(expected.clone()));
        assert_eq!(places.lookup(ip("::ffff:10.213.7.12")), Some(expected));
        assert_eq!(places.lookup(ip("10.213.8.1")), None);
        assert_eq!(places.lookup(ip("2001:db8::1")), None);
    }

    #[test]
    fn a_missing_or_damaged_file_gives_no_places() {
        let address = ip("127.0.0.1");
        assert_eq!(Places::new(None).lookup(address), None);
        let path = std::env::temp_dir().join(format!("weya-places-bad-{}", std::process::id()));
        std::fs::remove_file(&path).ok();
        assert_eq!(Places::new(Some(path.clone())).lookup(address), None);
        let good = std::fs::read(test_file()).unwrap();
        let mut noise = good.clone();
        for byte in &mut noise[..good.len() / 2] {
            *byte ^= 0x5a;
        }
        for bytes in [&b"not a database"[..], &good[..good.len() / 2], &noise] {
            std::fs::write(&path, bytes).unwrap();
            assert_eq!(Places::new(Some(path.clone())).lookup(address), None);
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn a_replaced_file_is_read_again() {
        let path = std::env::temp_dir().join(format!("weya-places-new-{}", std::process::id()));
        std::fs::remove_file(&path).ok();
        let mut places = Places::new(Some(path.clone()));
        places.interval = Duration::ZERO;
        assert_eq!(places.lookup(ip("127.0.0.1")), None);
        std::fs::copy(test_file(), &path).unwrap();
        assert!(places.lookup(ip("127.0.0.1")).is_some());
        // a broken download does not take the places away
        std::fs::write(&path, b"half a file").unwrap();
        assert!(places.lookup(ip("127.0.0.1")).is_some());
        std::fs::remove_file(&path).ok();
        assert!(places.lookup(ip("127.0.0.1")).is_some());
    }
}
