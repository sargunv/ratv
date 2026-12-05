//! Paired-device config file and the endpoint cache.
//!
//! The config (`config.toml`) holds device identity and HAP credentials, so it
//! is written atomically with mode `0600`. The cache (`endpoints.toml`) holds
//! the last observed address and ports, which change on reboot and DHCP
//! renewal, so commands can skip mDNS when they are still valid.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::{CliError, Result};

/// Contents of `config.toml`.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Alias of the device used when `--device` is not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// Paired devices keyed by alias.
    #[serde(default)]
    pub devices: BTreeMap<String, DeviceEntry>,
}

/// One paired device.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct DeviceEntry {
    /// Bonjour display name, e.g. `Living Room`.
    pub name: String,
    /// Stable AirPlay device id (MAC address).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Advertised `.local` hostname.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Hardware model identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// pyatv-compatible Companion Link credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_credentials: Option<String>,
    /// pyatv-compatible AirPlay credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub airplay_credentials: Option<String>,
}

/// Last observed network endpoints for one device.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Endpoint {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<IpAddr>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub airplay_port: Option<u16>,
}

/// Contents of `endpoints.toml`, keyed by device id (or alias when no id is known).
pub type EndpointCache = BTreeMap<String, Endpoint>;

/// Resolved on-disk locations.
#[derive(Debug, Clone)]
pub struct Paths {
    pub config: PathBuf,
    pub cache: Option<PathBuf>,
}

impl Paths {
    /// `--config`/`RATV_CONFIG`, else `$XDG_CONFIG_HOME/ratv/config.toml`, else
    /// `~/.config/ratv/config.toml`. The cache lives under `$XDG_CACHE_HOME`
    /// or `~/.cache`.
    pub fn resolve(explicit: Option<PathBuf>) -> Result<Self> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let xdg = |var: &str, fallback: &str| {
            std::env::var_os(var)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .or_else(|| home.as_ref().map(|h| h.join(fallback)))
        };
        let config = match explicit {
            Some(path) => path,
            None => xdg("XDG_CONFIG_HOME", ".config")
                .map(|d| d.join("ratv").join("config.toml"))
                .ok_or_else(|| {
                    CliError::Other("cannot locate config: set HOME or RATV_CONFIG".into())
                })?,
        };
        let cache = xdg("XDG_CACHE_HOME", ".cache").map(|d| d.join("ratv").join("endpoints.toml"));
        Ok(Self { config, cache })
    }
}

impl Config {
    /// Load the config, returning an empty one if the file does not exist.
    pub fn load(path: &Path) -> Result<Self> {
        let config: Self = read_toml(path)?.unwrap_or_default();
        warn_if_world_readable(path);
        Ok(config)
    }

    /// Atomically write the config with owner-only permissions.
    pub fn save(&self, path: &Path) -> Result<()> {
        write_toml(path, self)
    }

    /// Find a device by alias, or else by name, id, or hostname
    /// (case-insensitive). Several matches are a usage error.
    pub fn find(&self, query: &str) -> Result<Option<(&String, &DeviceEntry)>> {
        if let Some(found) = self.devices.get_key_value(query) {
            return Ok(Some(found));
        }
        let matches: Vec<_> = self
            .devices
            .iter()
            .filter(|(_, d)| {
                d.name.eq_ignore_ascii_case(query)
                    || d.id
                        .as_deref()
                        .is_some_and(|id| id.eq_ignore_ascii_case(query))
                    || d.host.as_deref().is_some_and(|h| {
                        h.eq_ignore_ascii_case(query)
                            || h.trim_end_matches(".local").eq_ignore_ascii_case(query)
                    })
            })
            .collect();
        match matches.as_slice() {
            [] => Ok(None),
            [only] => Ok(Some(*only)),
            several => {
                let aliases: Vec<_> = several.iter().map(|(a, _)| a.as_str()).collect();
                Err(CliError::Usage(format!(
                    "{query:?} matches several devices ({}); use an alias",
                    aliases.join(", ")
                )))
            }
        }
    }

    /// Find the alias of a device with the given stable id.
    pub fn alias_for_id(&self, id: &str) -> Option<&String> {
        self.devices
            .iter()
            .find(|(_, d)| d.id.as_deref().is_some_and(|d| d.eq_ignore_ascii_case(id)))
            .map(|(alias, _)| alias)
    }
}

/// Load the endpoint cache; a missing or unreadable cache is treated as empty.
pub fn load_cache(paths: &Paths) -> EndpointCache {
    paths
        .cache
        .as_deref()
        .and_then(|p| read_toml(p).ok().flatten())
        .unwrap_or_default()
}

/// Update one cache entry, ignoring failures (the cache is only an optimization).
pub fn store_endpoint(paths: &Paths, key: &str, endpoint: &Endpoint) {
    let Some(path) = paths.cache.as_deref() else {
        return;
    };
    let mut cache = load_cache(paths);
    if cache.get(key) == Some(endpoint) {
        return;
    }
    cache.insert(key.to_string(), endpoint.clone());
    if let Err(err) = write_toml(path, &cache) {
        tracing::debug!(error = %err, "could not update endpoint cache");
    }
}

/// Derive a config alias from a display name: `Living Room` -> `living-room`.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    for ch in name.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-').to_string();
    if out.is_empty() {
        "apple-tv".into()
    } else {
        out
    }
}

fn read_toml<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(CliError::Other(format!(
                "cannot read {}: {err}",
                path.display()
            )));
        }
    };
    toml::from_str(&text)
        .map(Some)
        .map_err(|e| CliError::Other(format!("invalid {}: {e}", path.display())))
}

fn write_toml<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let text = toml::to_string_pretty(value)
        .map_err(|e| CliError::Other(format!("cannot encode {}: {e}", path.display())))?;
    let fail = |e: io::Error| CliError::Other(format!("cannot write {}: {e}", path.display()));
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    create_private_dir(dir).map_err(fail)?;
    // Replace the file a symlinked config points to, not the link itself.
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let dir = path.parent().unwrap_or(dir);
    let file_name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(".{file_name}.{}.tmp", std::process::id()));
    // A leftover temp file from a crashed run might have looser permissions.
    let _ = fs::remove_file(&tmp);
    let result = (|| {
        let mut file = open_private(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.map_err(fail)
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(unix)]
fn open_private(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

#[cfg(not(unix))]
fn open_private(path: &Path) -> io::Result<fs::File> {
    fs::File::create_new(path)
}

#[cfg(unix)]
fn warn_if_world_readable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = fs::metadata(path) {
        if meta.permissions().mode() & 0o077 != 0 {
            eprintln!(
                "ratv: warning: {} contains pairing secrets but is readable by other users; run `chmod 600` on it",
                path.display()
            );
        }
    }
}

#[cfg(not(unix))]
fn warn_if_world_readable(_path: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugify_names() {
        assert_eq!(slugify("Living Room"), "living-room");
        assert_eq!(slugify("  Kid's TV (2) "), "kid-s-tv-2");
        assert_eq!(slugify("???"), "apple-tv");
    }

    #[test]
    fn config_round_trip_and_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        let mut config = Config {
            default: Some("living-room".into()),
            ..Default::default()
        };
        config.devices.insert(
            "living-room".into(),
            DeviceEntry {
                name: "Living Room".into(),
                id: Some("AA:BB:CC:DD:EE:FF".into()),
                host: Some("living-room.local".into()),
                companion_credentials: Some("00:11:22:33".into()),
                ..Default::default()
            },
        );
        config.save(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let loaded = Config::load(&path).unwrap();

        assert_eq!(loaded.default.as_deref(), Some("living-room"));
        for query in [
            "living-room",
            "LIVING ROOM",
            "aa:bb:cc:dd:ee:ff",
            "living-room.local",
        ] {
            assert_eq!(
                loaded.find(query).unwrap().map(|(a, _)| a.as_str()),
                Some("living-room")
            );
        }
        assert!(loaded.find("bedroom").unwrap().is_none());

        let mut twins = loaded.clone();
        let mut other = twins.devices["living-room"].clone();
        other.id = None;
        twins.devices.insert("living-room-2".into(), other);
        assert!(twins.find("Living Room").is_err());
        assert!(twins.find("living-room-2").unwrap().is_some());
        assert_eq!(
            loaded.alias_for_id("aa:bb:cc:dd:ee:ff").map(String::as_str),
            Some("living-room")
        );
    }
}
