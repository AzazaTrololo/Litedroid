//! Profiles to choose from: those shipped with the program and one's own.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use litedroid_profiles::{Profile, builtin};

use crate::{CoreError, store};

/// Own profiles are files that people may also edit or copy by hand.
pub struct Shelf {
    folder: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub profile: Profile,
    /// Added by the user, not shipped with the program.
    pub own: bool,
}

impl Shelf {
    pub(crate) fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    /// The shipped ones first. A file that is not a profile is left out.
    pub fn list(&self) -> Result<Vec<Known>, CoreError> {
        let shipped = builtin().into_iter().map(|profile| Known { profile, own: false });
        let mut known: Vec<Known> = shipped.collect();
        let files = match fs::read_dir(&self.folder) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(known),
            other => other.map_err(store::at(&self.folder))?,
        };
        let mut ids: Vec<String> = files
            .flatten()
            .filter_map(|file| Some(file.file_name().to_str()?.strip_suffix(".toml")?.to_string()))
            .collect();
        ids.sort();
        let own = ids.iter().filter(|id| !is_builtin(id)).filter_map(|id| self.find(id).ok());
        known.extend(own.map(|profile| Known { profile, own: true }));
        Ok(known)
    }

    pub fn find(&self, id: &str) -> Result<Profile, CoreError> {
        if let Some(profile) = builtin().into_iter().find(|profile| profile.device.id == id) {
            return Ok(profile);
        }
        let mut profile = Profile::parse(&self.read(id)?)?;
        // The file may have been renamed by hand; its name is what is unique.
        profile.device.id = id.to_string();
        Ok(profile)
    }

    /// The profile as a file.
    pub fn text(&self, id: &str) -> Result<String, CoreError> {
        match builtin().into_iter().find(|profile| profile.device.id == id) {
            Some(profile) => Ok(profile.to_toml()?),
            None => self.read(id),
        }
    }

    /// Add a profile, or replace the own one with the same id.
    pub fn keep(&self, text: &str) -> Result<Profile, CoreError> {
        let profile = Profile::parse(text)?;
        let id = &profile.device.id;
        if is_builtin(id) {
            return Err(CoreError::BuiltinProfile(id.clone()));
        }
        if !is_file_name(id) {
            return Err(CoreError::BadProfileId(id.clone()));
        }
        fs::create_dir_all(&self.folder).map_err(store::at(&self.folder))?;
        store::replace(&self.path(id), text.as_bytes())?;
        Ok(profile)
    }

    /// Phones made from it have a copy and are not changed.
    pub fn remove(&self, id: &str) -> Result<(), CoreError> {
        if is_builtin(id) {
            return Err(CoreError::BuiltinProfile(id.to_string()));
        }
        self.read(id)?;
        let path = self.path(id);
        fs::remove_file(&path).map_err(store::at(&path))
    }

    fn read(&self, id: &str) -> Result<String, CoreError> {
        let unknown = || CoreError::UnknownProfile(id.to_string());
        if !is_file_name(id) {
            return Err(unknown());
        }
        let path = self.path(id);
        match fs::read_to_string(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => Err(unknown()),
            other => other.map_err(store::at(&path)),
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.folder.join(format!("{id}.toml"))
    }
}

pub(crate) fn is_builtin(id: &str) -> bool {
    builtin().iter().any(|profile| profile.device.id == id)
}

fn is_file_name(id: &str) -> bool {
    let allowed = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    (1..=64).contains(&id.len()) && id.chars().all(allowed) && !store::reserved(id)
}
