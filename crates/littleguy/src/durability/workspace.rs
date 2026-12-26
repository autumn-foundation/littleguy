//! The backup of the workspace snapshots (ADR
//! `the-workspace-ships-to-the-replica`).
//!
//! The engine keeps the files of the workspace as snapshots in `workspace/`,
//! and the runtime names the newest one, its head. [`Shipper`] copies each
//! snapshot to `<tenant key>/workspace/<scope>/<key>`, byte for byte, so an
//! encrypted snapshot stays encrypted. [`Place::pull`] brings them back.
//!
//! The replica can lag the disk, but a runtime there must find its head. So
//! the snapshots ship before the runtime, and an old one leaves only when
//! `littleguy_core::workspace_ship::may_prune` says so.
//!
//! An encrypted snapshot needs the data key of `house-keys.json`. That key
//! ships too, sealed by the ring, at `<tenant key>/workspace-key`. No other
//! house key ships.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::OpenOptions;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail};
use autumn_web::replication::{DestinationError, ReplicaDestination};
use littleguy_core::workspace_ship::may_prune;

use crate::workspace_blobs::kept_generation;

/// The end of the scratch name of a download. The engine lists a key with
/// such an end as a scratch name, so it deletes what a stopped download
/// leaves.
const SCRATCH: &str = ".tmp-00000000000000000000000000000000";

/// Where the workspace of one owner lives, and where it ships.
#[derive(Clone)]
pub(super) struct Place {
    destination: Arc<dyn ReplicaDestination>,
    /// `<tenant key>/workspace/`.
    root: String,
    /// `<tenant key>/workspace-key`.
    key: String,
    /// The folder `workspace/`.
    folder: PathBuf,
    /// The database that the house keys live beside.
    db: PathBuf,
}

/// The length and the time of a file. The upgrade to an encrypted snapshot
/// writes the same name again, so the name alone does not tell the content.
type Stamp = (u64, SystemTime);

/// The files that the disk held at one moment, by `<scope>/<key>`.
#[derive(Debug)]
pub(super) struct OnDisk(BTreeMap<String, Stamp>);

/// Ships the workspace of one owner. It remembers what it shipped, so a
/// pass with nothing new sends no request.
pub(super) struct Shipper {
    place: Place,
    /// What the replica holds. `None` before the first list.
    remote: Option<BTreeSet<String>>,
    shipped: BTreeMap<String, Stamp>,
    /// The sealed data key that shipped last.
    #[cfg(feature = "sealed-keys")]
    sealed: Option<String>,
}

/// The scope folder and the generation of `name`, a `<scope>/<key>`. Each
/// other form is `None`, so a name from the replica never leaves the folder.
fn parts(name: &str) -> Option<(&str, u64)> {
    let (scope, key) = name.split_once('/')?;
    if scope.len() != 64 || !scope.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some((scope, kept_generation(key)?))
}

/// The error of the replica for `key`.
fn refused(what: &str, key: &str, error: &DestinationError) -> anyhow::Error {
    anyhow!("{what} {key}: {error}")
}

impl Place {
    /// The workspace beside `db`, which ships under the replica key
    /// `tenant`.
    pub(super) fn new(destination: Arc<dyn ReplicaDestination>, tenant: &str, db: &Path) -> Self {
        let tenant = tenant.trim_end_matches('/');
        Self {
            destination,
            root: format!("{tenant}/workspace/"),
            key: format!("{tenant}/workspace-key"),
            folder: crate::tools::workspace_for(db),
            db: db.to_path_buf(),
        }
    }

    /// The workspace of a side thread of this owner, which ships under the
    /// replica key `root`. It lives beside `file`, the runtime of the
    /// thread. The data key stays the one of the owner.
    #[cfg(feature = "subthreads")]
    pub(super) fn of_thread(self, root: &str, file: &Path) -> Self {
        Self {
            root: format!("{root}/workspace/"),
            folder: crate::tools::workspace_for(file),
            ..self
        }
    }

    /// The names that the replica holds.
    fn list(&self) -> Result<BTreeSet<String>> {
        let keys = self
            .destination
            .list(&self.root)
            .map_err(|error| refused("listing", &self.root, &error))?;
        Ok(keys
            .iter()
            .filter_map(|key| key.strip_prefix(self.root.as_str()))
            .filter(|name| parts(name).is_some())
            .map(str::to_owned)
            .collect())
    }

    /// The names that the disk holds. A missing folder holds none.
    fn scan(&self) -> Result<OnDisk> {
        let mut found = BTreeMap::new();
        for scope in entries(&self.folder)? {
            let folder = self.folder.join(&scope);
            if !folder.is_dir() {
                continue;
            }
            for key in entries(&folder)? {
                let name = format!("{scope}/{key}");
                if parts(&name).is_none() {
                    continue;
                }
                match std::fs::metadata(folder.join(&key)) {
                    Ok(meta) => {
                        let time = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                        found.insert(name, (meta.len(), time));
                    }
                    // The engine deleted it since the listing.
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(error).with_context(|| format!("reading {name}"));
                    }
                }
            }
        }
        Ok(OnDisk(found))
    }

    /// Brings back each file of the replica that the disk does not have.
    ///
    /// # Errors
    ///
    /// Returns an error when the replica does not answer or a file does not
    /// write. The start then fails and tries again. A start without the
    /// files would clear the workspace for good.
    pub(super) fn pull(&self) -> Result<()> {
        let mut pulled = 0_usize;
        let mut encrypted = false;
        for name in self.list()? {
            let target = self.folder.join(&name);
            if !target.exists() {
                if !self.fetch(&name, &target)? {
                    continue;
                }
                pulled += 1;
            }
            // A file that is there counts too. An earlier start can have
            // stopped between the files and the key.
            encrypted |= is_encrypted(&target)?;
        }
        // The key comes before the house keys open, which would make a new
        // one.
        //
        // A side thread can have files when the main chat has none. Its
        // files come back later, so the key comes back for them too.
        if encrypted || self.ships_key()? {
            self.pull_key()?;
        }
        if pulled > 0 {
            tracing::info!(files = pulled, "the workspace came back from the replica");
        }
        Ok(())
    }

    /// Downloads `name` to `target`. Returns whether the replica still had
    /// it. The rename comes last, so `target` never holds half a file.
    fn fetch(&self, name: &str, target: &Path) -> Result<bool> {
        let folder = target.parent().unwrap_or(&self.folder);
        crate::paths::private_folder(&self.folder)?;
        crate::paths::private_folder(folder)?;
        let mut scratch = target.as_os_str().to_owned();
        scratch.push(SCRATCH);
        let scratch = PathBuf::from(scratch);
        let write = |scratch: &Path| {
            // The file is private before it holds a byte.
            crate::system::private_file(OpenOptions::new().create(true).truncate(true).write(true))
                .open(scratch)
                .with_context(|| format!("making {}", scratch.display()))?;
            let key = format!("{}{name}", self.root);
            match self.destination.get_to_file(&key, scratch) {
                Ok(()) => {}
                Err(DestinationError::NotFound { .. }) => {
                    super::remove_if_present(scratch)?;
                    return Ok(false);
                }
                Err(error) => return Err(refused("downloading", &key, &error)),
            }
            OpenOptions::new()
                .write(true)
                .open(scratch)
                .and_then(|file| file.sync_all())
                .and_then(|()| std::fs::rename(scratch, target))
                .and_then(|()| crate::system::sync_folder(folder))
                .with_context(|| format!("writing {}", target.display()))?;
            Ok(true)
        };
        write(&scratch)
    }

    /// Whether the replica holds the data key of the owner.
    fn ships_key(&self) -> Result<bool> {
        let keys = self
            .destination
            .list(&self.key)
            .map_err(|error| refused("listing", &self.key, &error))?;
        Ok(keys.contains(&self.key))
    }

    /// Brings back the sealed data key of the encrypted snapshots.
    #[cfg(feature = "sealed-keys")]
    fn pull_key(&self) -> Result<()> {
        let keys = crate::house_keys::Store::beside(&self.db);
        let sealed = match self.destination.get(&self.key) {
            Ok(bytes) => String::from_utf8(bytes)
                .map_err(|_| anyhow!("{} in the replica is not text", self.key))?,
            // This disk encrypted its own copy, and the key did not ship yet.
            Err(DestinationError::NotFound { .. }) if keys.sealed_workspace_key()?.is_some() => {
                return Ok(());
            }
            Err(DestinationError::NotFound { .. }) => bail!(
                "the workspace in the replica is encrypted, and its key {} is not there",
                self.key
            ),
            Err(error) => return Err(refused("downloading", &self.key, &error)),
        };
        if !keys.adopt_workspace_key(&sealed)? {
            tracing::warn!(
                "house-keys.json holds another workspace key than the replica: a workspace file \
                 that came back may not open"
            );
        }
        Ok(())
    }

    /// This build has no ring, so it cannot open the files.
    #[cfg(not(feature = "sealed-keys"))]
    fn pull_key(&self) -> Result<()> {
        bail!(crate::features::missing(
            &format!("{} beside {}", self.key, self.db.display()),
            "sealed-keys"
        ))
    }
}

impl Shipper {
    /// A shipper that has shipped nothing yet.
    pub(super) const fn new(place: Place) -> Self {
        Self {
            place,
            remote: None,
            shipped: BTreeMap::new(),
            #[cfg(feature = "sealed-keys")]
            sealed: None,
        }
    }

    /// Ships each file that is new or changed. Returns what the disk held.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder does not read, or the replica
    /// refuses a file.
    pub(super) fn upload(&mut self) -> Result<OnDisk> {
        let mut on_disk = self.place.scan()?;
        if on_disk.0.is_empty() {
            return Ok(on_disk);
        }
        let mut remote = match self.remote.take() {
            Some(remote) => remote,
            None => self.place.list()?,
        };
        let done = self.send(&mut on_disk, &mut remote);
        self.remote = Some(remote);
        done.map(|()| on_disk)
    }

    /// Sends the new files of `on_disk`. A file that the engine deletes
    /// first leaves `on_disk`.
    fn send(&mut self, on_disk: &mut OnDisk, remote: &mut BTreeSet<String>) -> Result<()> {
        // The key goes first, so no encrypted file waits for its key.
        #[cfg(feature = "sealed-keys")]
        self.send_key()?;
        let new: Vec<(String, Stamp)> = on_disk
            .0
            .iter()
            .filter(|(name, stamp)| self.shipped.get(*name) != Some(stamp))
            .map(|(name, stamp)| (name.clone(), *stamp))
            .collect();
        for (name, stamp) in new {
            let file = self.place.folder.join(&name);
            let key = format!("{}{name}", self.place.root);
            // A put that fails can still leave the object.
            remote.insert(name.clone());
            match self.place.destination.put_file(&key, &file) {
                Ok(()) => {
                    self.shipped.insert(name, stamp);
                }
                Err(_) if !file.exists() => {
                    on_disk.0.remove(&name);
                }
                Err(error) => return Err(refused("shipping", &key, &error)),
            }
        }
        Ok(())
    }

    /// Ships the sealed data key, when it is new. A rotation of the ring
    /// seals it again.
    #[cfg(feature = "sealed-keys")]
    fn send_key(&mut self) -> Result<()> {
        let sealed = crate::house_keys::Store::beside(&self.place.db).sealed_workspace_key()?;
        if let Some(sealed) = sealed
            && self.sealed.as_ref() != Some(&sealed)
        {
            self.place
                .destination
                .put(&self.place.key, sealed.as_bytes())
                .map_err(|error| refused("shipping", &self.place.key, &error))?;
            self.sealed = Some(sealed);
        }
        Ok(())
    }

    /// Deletes the files of the replica that the disk dropped before
    /// `on_disk`, the list of an upload that shipped each file. The runtime
    /// ticked after that upload, and `caught_up` says that it shipped to its
    /// end.
    ///
    /// # Errors
    ///
    /// Returns an error when the replica refuses a delete.
    pub(super) fn prune(&mut self, on_disk: &OnDisk, caught_up: bool) -> Result<()> {
        let Some(remote) = &mut self.remote else {
            return Ok(());
        };
        let mut newest: BTreeMap<&str, u64> = BTreeMap::new();
        for (scope, generation) in on_disk.0.keys().filter_map(|name| parts(name)) {
            let top = newest.entry(scope).or_insert(generation);
            *top = generation.max(*top);
        }
        let old: Vec<String> = remote
            .iter()
            .filter(|name| {
                parts(name).is_some_and(|(scope, generation)| {
                    may_prune(
                        on_disk.0.contains_key(*name),
                        caught_up,
                        generation,
                        newest.get(scope).copied(),
                    )
                })
            })
            .cloned()
            .collect();
        for name in old {
            let key = format!("{}{name}", self.place.root);
            self.place
                .destination
                .delete(&key)
                .map_err(|error| refused("deleting", &key, &error))?;
            remote.remove(&name);
            self.shipped.remove(&name);
        }
        Ok(())
    }
}

/// The names in `folder`. A missing folder has none, and a name that is no
/// text is not ours.
fn entries(folder: &Path) -> Result<Vec<String>> {
    let read = match std::fs::read_dir(folder) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error).with_context(|| format!("reading {}", folder.display())),
    };
    let mut names = Vec::new();
    for entry in read {
        let entry = entry.with_context(|| format!("reading {}", folder.display()))?;
        names.extend(entry.file_name().into_string());
    }
    Ok(names)
}

/// Whether `file` is a codec envelope. The engine writes a plain snapshot
/// as one JSON string and an envelope as a JSON object. A reset marker is
/// empty.
fn is_encrypted(file: &Path) -> Result<bool> {
    let mut first = Vec::with_capacity(1);
    std::fs::File::open(file)
        .and_then(|file| file.take(1).read_to_end(&mut first))
        .with_context(|| format!("reading {}", file.display()))?;
    Ok(first == b"{")
}

#[cfg(test)]
mod tests;
