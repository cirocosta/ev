//! Stable, strict image identities. A recipe does not assert asset availability.

use crate::Error;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_RECIPE_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Content {
    pub sha256: String,
    pub bytes: u64,
}
impl Content {
    pub fn validate(&self) -> Result<(), Error> {
        if !digest(&self.sha256) || self.bytes == 0 || self.bytes > 64 << 30 {
            return Err(Error::Invalid(
                "asset requires bounded size and lowercase SHA-256",
            ));
        }
        Ok(())
    }
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Self {
            sha256: hash(bytes),
            bytes: bytes.len() as u64,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub schema: u32,
    pub platform: String,
    pub boot_api: u32,
    pub vmm_version: String,
    pub vmm: Content,
    pub kernel: Content,
    pub root: Content,
    pub guest_build: String,
    pub guest_api: u32,
}
impl Recipe {
    pub fn canonical(&self) -> Result<Vec<u8>, Error> {
        if self.schema != 1
            || self.platform != "linux/amd64"
            || self.boot_api != 1
            || self.vmm_version != crate::runtime::VERSION
        {
            return Err(Error::Invalid("unsupported image recipe"));
        }
        for content in [&self.vmm, &self.kernel, &self.root] {
            content.validate()?;
        }
        if self.guest_build.is_empty()
            || self.guest_build.len() > 128
            || self.guest_build.chars().any(char::is_control)
            || self.guest_api == 0
        {
            return Err(Error::Invalid("image requires exact guest build and API"));
        }
        let mut data = serde_json::to_vec(self)?;
        data.push(b'\n');
        if data.len() > MAX_RECIPE_BYTES {
            return Err(Error::Invalid("recipe exceeds 4 KiB"));
        }
        Ok(data)
    }
    pub fn id(&self) -> Result<String, Error> {
        Ok(hash(&self.canonical()?))
    }
    pub fn decode(data: &[u8], id: &str) -> Result<Self, Error> {
        if data.len() > MAX_RECIPE_BYTES || !digest(id) || hash(data) != id {
            return Err(Error::Invalid("recipe size or SHA-256 mismatch"));
        }
        let recipe: Self = serde_json::from_slice(data)?;
        if recipe.canonical()? != data {
            return Err(Error::Invalid("recipe must use canonical encoding"));
        }
        Ok(recipe)
    }
}
pub(crate) fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
pub(crate) fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

#[cfg(target_os = "linux")]
mod disk {
    use super::{Error, MAX_RECIPE_BYTES, Recipe, digest, hash};
    use crate::fsutil::{self, Directory};
    use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};
    use std::io::{Read, Write};
    use std::path::Path;

    /// Opened private directory; methods never replace a published winner.
    pub struct Recipes {
        directory: Directory,
    }
    impl Recipes {
        pub fn open(path: &Path) -> Result<Self, Error> {
            Ok(Self {
                directory: Directory::open(path)?,
            })
        }
        #[cfg(target_arch = "x86_64")]
        pub(crate) fn from_directory(directory: Directory) -> Self {
            Self { directory }
        }
        #[cfg(target_arch = "x86_64")]
        pub(crate) fn check_path(&self) -> Result<(), Error> {
            Ok(self.directory.check_path()?)
        }
        pub fn read(&self, id: &str) -> Result<Recipe, Error> {
            self.load(id, false)
        }
        fn load(&self, id: &str, durable: bool) -> Result<Recipe, Error> {
            if !digest(id) {
                return Err(Error::Invalid("invalid recipe digest"));
            }
            let mut file = fsutil::openat(&self.directory.file, id, OFlags::RDONLY, Mode::empty())?;
            fsutil::private_file(&file)?;
            let size = file.metadata()?.len();
            if size == 0 || size > MAX_RECIPE_BYTES as u64 {
                return Err(Error::Invalid("recipe size exceeds bounds"));
            }
            let mut data = Vec::new();
            (&mut file)
                .take(MAX_RECIPE_BYTES as u64 + 1)
                .read_to_end(&mut data)?;
            if data.len() as u64 != size {
                return Err(Error::Invalid("recipe changed while reading"));
            }
            let recipe = Recipe::decode(&data, id)?;
            if durable {
                file.sync_all()?;
                self.directory.file.sync_all()?;
            }
            Ok(recipe)
        }
        pub fn publish(&self, recipe: &Recipe) -> Result<String, Error> {
            let data = recipe.canonical()?;
            let id = hash(&data);
            let (name, mut file) = super::super::assets::stage(&self.directory.file)?;
            let result = (|| {
                file.write_all(&data)?;
                file.sync_all()?;
                match rustix::fs::renameat_with(
                    &self.directory.file,
                    &name,
                    &self.directory.file,
                    &id,
                    RenameFlags::NOREPLACE,
                ) {
                    Ok(()) => {}
                    Err(rustix::io::Errno::EXIST) => {
                        rustix::fs::unlinkat(&self.directory.file, &name, AtFlags::empty())
                            .map_err(std::io::Error::from)?;
                    }
                    Err(e) => return Err(Error::Io(e.into())),
                }
                self.load(&id, true)?;
                Ok(id)
            })();
            let _ = rustix::fs::unlinkat(&self.directory.file, &name, AtFlags::empty());
            result
        }
    }
}
#[cfg(target_os = "linux")]
pub use disk::Recipes;

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn recipe() -> Recipe {
        Recipe {
            schema: 1,
            platform: "linux/amd64".into(),
            boot_api: 1,
            vmm_version: crate::runtime::VERSION.into(),
            vmm: Content::of_bytes(b"vmm"),
            kernel: Content::of_bytes(b"kernel"),
            root: Content::of_bytes(b"root"),
            guest_build: "fixture-v1".into(),
            guest_api: 1,
        }
    }
    #[test]
    fn strict_canonical_codec() {
        let recipe = recipe();
        let data = recipe.canonical().unwrap();
        let id = hash(&data);
        assert_eq!(Recipe::decode(&data, &id).unwrap(), recipe);
        for text in [
            String::from_utf8(data.clone())
                .unwrap()
                .replace("\"schema\":1", "\"schema\":1,\"schema\":1"),
            format!(" {}", String::from_utf8(data.clone()).unwrap()),
            String::from_utf8(data.clone())
                .unwrap()
                .replace("\"schema\":1", "\"schema\":1,\"unknown\":1"),
            format!("{}{{}}", String::from_utf8(data).unwrap()),
        ] {
            assert!(Recipe::decode(text.as_bytes(), &hash(text.as_bytes())).is_err());
        }
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn concurrent_publication_retains_corrupt_winner() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let recipe = recipe();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    Recipes::open(dir.path()).unwrap().publish(&recipe).unwrap();
                });
            }
        });
        let store = Recipes::open(dir.path()).unwrap();
        let id = recipe.id().unwrap();
        assert_eq!(store.read(&id).unwrap(), recipe);
        std::fs::write(dir.path().join(&id), "corrupt").unwrap();
        assert!(store.publish(&recipe).is_err());
        assert_eq!(std::fs::read(dir.path().join(id)).unwrap(), b"corrupt");
    }
}
