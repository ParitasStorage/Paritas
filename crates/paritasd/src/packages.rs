//! Optional packages, installed from the web page or `paritas package`.
//!
//! The Paritas OS runs from an image in memory, so a tool added with apt is
//! gone at the next start. Instead, a release carries a short list of tried
//! tools, each a small image of files under `/usr` built with it (ParitasOS'
//! `os/build-packages.sh`), in `paritas/packages/` on the stick.
//! Installing one copies its image to memory and has `systemd-sysext` lay
//! it over `/usr`; that it is installed is a setting on the stick, so it is
//! laid again at every start.
//!
//! The running image lists each package's SHA-256, and the release's
//! signature covers the image: a file that does not match is not used. An
//! update brings its own build of every package, and a rollback finds the
//! older ones beside the older system: nothing is fetched, and what a
//! package keeps outside `/usr` is never touched.

use crate::docker::Programs;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The packages the running image can use.
pub const CATALOG: &str = "/usr/share/paritas/packages.json";
/// Where the packages installed are kept by default.
pub const DEFAULT_CONFIG: &str = "/etc/paritas/packages.json";
/// A system folder's packages, and their list there.
pub const FOLDER: &str = "packages";
const LIST: &str = "packages.json";
/// Where `systemd-sysext` finds images; ours are named `paritas-<name>`.
const EXTENSIONS: &str = "/var/lib/extensions";
const PREFIX: &str = "paritas-";

/// A package a release has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    /// Its name.
    pub name: String,
    /// Its name as shown.
    pub title: String,
    /// What kind of tool it is.
    pub category: String,
    /// What it is for.
    pub summary: String,
    /// A command to start with.
    #[serde(default)]
    pub usage: String,
    /// Its own web page.
    #[serde(default)]
    pub homepage: String,
    /// The web interface's page that sets it up, and installs it:
    /// `settings/remote`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub page: String,
    /// Its version.
    pub version: String,
    /// Its image's size.
    pub bytes: u64,
    /// Its image's SHA-256.
    pub sha256: String,
}

/// A package as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInfo {
    /// The package.
    #[serde(flatten)]
    pub package: Package,
    /// Whether it is installed.
    pub installed: bool,
    /// Whether it is in use on the running system.
    pub active: bool,
}

/// The packages, as shown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackagesInfo {
    /// Why packages cannot be installed here, if they cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    /// What there is to install, and what is.
    pub packages: Vec<PackageInfo>,
    /// Installed, but not in this version of the system: used again by one
    /// that has them.
    #[serde(default)]
    pub missing: Vec<String>,
    /// Why the installed ones are not all in use, if they are not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Installed {
    #[serde(default)]
    installed: BTreeSet<String>,
}

/// Said where packages are not managed.
pub const NOT_MANAGED: &str =
    "packages are installed by Paritas on the Paritas OS only: on another system, use its own";

/// The packages, for the server.
pub struct Packages {
    /// Where what is installed is kept; `None` where not managed.
    config: Option<PathBuf>,
    programs: Box<dyn Programs>,
    /// One change at a time; holds why the last merge failed.
    state: Mutex<Option<String>>,
}

impl std::fmt::Debug for Packages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Packages")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Default for Packages {
    fn default() -> Packages {
        Packages::new(None)
    }
}

/// The packages listed in `dir`, a system folder of the stick, that are
/// installed but not there: those an update to it would leave out.
pub fn left_out(dir: &Path, config: &Path) -> Vec<String> {
    let installed: Installed = crate::record::load(config).unwrap_or_default();
    let there: Vec<Package> = std::fs::read(dir.join(FOLDER).join(LIST))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    installed
        .installed
        .into_iter()
        .filter(|n| !there.iter().any(|p| &p.name == n))
        .collect()
}

impl Packages {
    /// Packages with those installed kept in `config` (`None`: not managed
    /// here).
    pub fn new(config: Option<PathBuf>) -> Packages {
        Packages::with_programs(config, crate::docker::system_programs())
    }

    /// The same, with the system reached by `programs`.
    pub fn with_programs(config: Option<PathBuf>, programs: Box<dyn Programs>) -> Packages {
        Packages {
            config,
            programs,
            state: Mutex::new(None),
        }
    }

    fn catalog(&self) -> Vec<Package> {
        std::fs::read(self.programs.host(Path::new(CATALOG)))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn installed(&self) -> BTreeSet<String> {
        self.config
            .as_deref()
            .and_then(crate::record::load::<Installed>)
            .unwrap_or_default()
            .installed
    }

    fn keep(&self, installed: BTreeSet<String>) -> Result<(), String> {
        let file = self.config.as_deref().ok_or(NOT_MANAGED)?;
        let text = serde_json::to_vec_pretty(&Installed { installed }).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }

    fn image(&self, name: &str) -> PathBuf {
        self.programs
            .host(&Path::new(EXTENSIONS).join(format!("{PREFIX}{name}.raw")))
    }

    fn active(&self, name: &str) -> bool {
        self.programs
            .host(Path::new("/usr/lib/extension-release.d"))
            .join(format!("extension-release.{PREFIX}{name}"))
            .is_file()
    }

    /// The packages.
    pub fn info(&self) -> PackagesInfo {
        let catalog = self.catalog();
        let installed = self.installed();
        PackagesInfo {
            unavailable: (self.config.is_none() || catalog.is_empty())
                .then(|| NOT_MANAGED.to_string()),
            missing: installed
                .iter()
                .filter(|n| !catalog.iter().any(|p| &p.name == *n))
                .cloned()
                .collect(),
            packages: catalog
                .into_iter()
                .map(|package| PackageInfo {
                    installed: installed.contains(&package.name),
                    active: self.active(&package.name),
                    package,
                })
                .collect(),
            error: self.state.lock().unwrap().clone(),
        }
    }

    /// Copies `p`'s image from the stick to memory, unless it is there.
    /// The running system's folder may have been renamed since the start
    /// (an update puts it aside), so it is known by its SHA-256.
    fn fetch(&self, p: &Package) -> Result<(), String> {
        let to = self.image(&p.name);
        let matches = |path: &Path| crate::update::sha256_file(path).is_ok_and(|h| h == p.sha256);
        if matches(&to) {
            return Ok(());
        }
        let stick = self.programs.host(Path::new(crate::update::STICK_ROOT));
        let from = [
            crate::update::SYSTEM,
            crate::update::PREVIOUS,
            crate::update::NEW,
        ]
        .iter()
        .map(|s| stick.join(s).join(FOLDER).join(format!("{}.raw", p.name)))
        .find(|f| matches(f))
        .ok_or_else(|| {
            format!(
                "{}: its file is not on the stick, or is damaged: write this release to the \
                 stick again, keeping its settings",
                p.title
            )
        })?;
        let fail = |e: std::io::Error| format!("{}: {e}", to.display());
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        let tmp = to.with_extension("new");
        std::fs::copy(&from, &tmp).map_err(fail)?;
        if !matches(&tmp) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("{}: its file changed while it was read", p.title));
        }
        std::fs::File::open(&tmp)
            .and_then(|f| f.sync_all())
            .and_then(|()| crate::record::rename(&tmp, &to))
            .map_err(fail)
    }

    /// Lays the installed packages over the system, and takes off others.
    fn apply(&self, wanted: &BTreeSet<String>) -> Result<(), String> {
        let catalog = self.catalog();
        let mut problems = Vec::new();
        let mut changed = false;
        let mut used = Vec::new();
        for p in catalog.iter().filter(|p| wanted.contains(&p.name)) {
            match self.fetch(p) {
                Ok(()) => {
                    changed |= !self.active(&p.name);
                    used.push(p);
                }
                Err(e) => problems.push(e),
            }
        }
        let folder = self.programs.host(Path::new(EXTENSIONS));
        for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
            let file = entry.file_name().to_string_lossy().into_owned();
            let ours = file
                .strip_prefix(PREFIX)
                .and_then(|f| f.strip_suffix(".raw"));
            if ours.is_some_and(|n| !used.iter().any(|p| p.name == n)) {
                std::fs::remove_file(entry.path()).map_err(|e| format!("{file}: {e}"))?;
                changed = true;
            }
        }
        if changed {
            self.programs.run("systemd-sysext", &["refresh"])?;
            for p in used.iter().filter(|p| !self.active(&p.name)) {
                problems.push(format!("{} was not laid over the system", p.title));
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems.join("; "))
        }
    }

    /// At the server's start: puts the installed packages in use. Returns
    /// what to tell the user, if something did not work.
    pub fn start(&self) -> Option<String> {
        self.config.as_ref()?;
        let mut state = self.state.lock().unwrap();
        *state = self.apply(&self.installed()).err();
        let missing = {
            let catalog = self.catalog();
            let mut gone = self.installed();
            gone.retain(|n| !catalog.iter().any(|p| &p.name == n));
            gone.into_iter().collect::<Vec<_>>()
        };
        match (&*state, missing.is_empty()) {
            (Some(e), _) => Some(e.clone()),
            (None, false) => Some(format!(
                "this version of Paritas does not have {}: installed again by one that does",
                missing.join(", ")
            )),
            (None, true) => None,
        }
    }

    /// Installs package `name`.
    pub fn install(&self, name: &str) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let p = self
            .catalog()
            .into_iter()
            .find(|p| p.name == name)
            .ok_or_else(|| format!("there is no package {name} to install"))?;
        let mut state = self.state.lock().unwrap();
        let mut wanted = self.installed();
        if !wanted.insert(name.to_string()) && self.active(name) {
            return Err(format!("{} is installed already", p.title));
        }
        // Alone first, so that what is wrong with it is not kept.
        self.fetch(&p)?;
        let applied = self.apply(&wanted);
        if !self.active(name) {
            wanted.remove(name);
            let _ = self.apply(&wanted);
            return Err(applied
                .err()
                .unwrap_or_else(|| format!("{} was not installed", p.title)));
        }
        *state = applied.err();
        self.keep(wanted)?;
        Ok(format!("{} {} is installed", p.title, p.version))
    }

    /// Removes package `name`; what it kept elsewhere stays.
    pub fn remove(&self, name: &str) -> Result<String, String> {
        self.config.as_ref().ok_or(NOT_MANAGED)?;
        let mut state = self.state.lock().unwrap();
        let mut wanted = self.installed();
        if !wanted.remove(name) {
            return Err(format!("{name} is not installed"));
        }
        *state = self.apply(&wanted).err();
        self.keep(wanted)?;
        Ok(format!("{name} is removed"))
    }
}

/// Answers a request about packages, or gives it back.
pub fn answer(
    packages: &Packages,
    req: crate::control::Request,
) -> Result<crate::control::Response, Box<crate::control::Request>> {
    use crate::control::{Request, Response};
    let done = |r: Result<String, String>| match r {
        Ok(m) => Response::Done(m),
        Err(e) => Response::Error(e),
    };
    Ok(match req {
        Request::Packages => Response::Packages(packages.info()),
        Request::InstallPackage { name } => done(packages.install(&name)),
        Request::RemovePackage { name } => done(packages.remove(&name)),
        other => return Err(Box::new(other)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A pretend system in a folder, whose `systemd-sysext refresh` shows
    /// what is in the extensions folder.
    struct Fake(PathBuf, Arc<Mutex<Vec<String>>>);

    impl Programs for Fake {
        fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
            self.1
                .lock()
                .unwrap()
                .push(format!("{program} {}", args.join(" ")));
            let shown = self.host(Path::new("/usr/lib/extension-release.d"));
            let _ = std::fs::remove_dir_all(&shown);
            std::fs::create_dir_all(&shown).unwrap();
            for e in std::fs::read_dir(self.host(Path::new(EXTENSIONS))).unwrap() {
                let name = e.unwrap().file_name().to_string_lossy().into_owned();
                let name = name.trim_end_matches(".raw");
                std::fs::write(shown.join(format!("extension-release.{name}")), "").unwrap();
            }
            Ok(String::new())
        }
        fn write(&self, _: &Path, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn host(&self, path: &Path) -> PathBuf {
            self.0.join(path.strip_prefix("/").unwrap_or(path))
        }
        fn mounted(&self, _: &Path) -> bool {
            true
        }
        fn free(&self, _: &Path) -> Option<u64> {
            None
        }
    }

    fn sha(bytes: &[u8]) -> String {
        ring::digest::digest(&ring::digest::SHA256, bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Puts a system with `tool` (its file holding `content`) in folder
    /// `system` of the stick, and as the running image if `running`.
    fn release(dir: &Path, system: &str, tool: &str, content: &str, running: bool) {
        let list = format!(
            r#"[{{"name":"{tool}","title":"Tool","category":"Network","summary":"s",
                "version":"1","bytes":3,"sha256":"{}"}}]"#,
            sha(content.as_bytes())
        );
        let folder = dir.join("boot").join(system).join(FOLDER);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(LIST), &list).unwrap();
        std::fs::write(folder.join(format!("{tool}.raw")), content).unwrap();
        if running {
            let catalog = dir.join(CATALOG.trim_start_matches('/'));
            std::fs::create_dir_all(catalog.parent().unwrap()).unwrap();
            std::fs::write(catalog, &list).unwrap();
        }
    }

    #[test]
    fn installed_kept_updated_and_rolled_back() {
        let dir = std::env::temp_dir().join(format!("paritas-packages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("var/lib/extensions")).unwrap();
        // Another's extension is left alone.
        std::fs::write(dir.join("var/lib/extensions/theirs.raw"), "x").unwrap();
        let ran = Arc::new(Mutex::new(Vec::new()));
        let config = dir.join("packages.json");
        let packages = || {
            Packages::with_programs(
                Some(config.clone()),
                Box::new(Fake(dir.clone(), ran.clone())),
            )
        };
        assert!(Packages::default().install("tool").is_err());
        release(&dir, "paritas", "tool", "one", true);
        let p = packages();
        assert_eq!(p.start(), None);
        assert!(p.install("other").unwrap_err().contains("no package"));
        assert_eq!(p.install("tool").unwrap(), "Tool 1 is installed");
        let info = p.info();
        assert!(info.packages[0].installed && info.packages[0].active);
        assert!(p.install("tool").is_err(), "already");
        let image = dir.join("var/lib/extensions/paritas-tool.raw");
        assert_eq!(std::fs::read(&image).unwrap(), b"one");
        // The server starting again changes nothing.
        let before = ran.lock().unwrap().len();
        assert_eq!(packages().start(), None);
        assert_eq!(ran.lock().unwrap().len(), before);

        // An update's build of it is used once that version runs; the
        // older system, put aside, is known by its checksum.
        std::fs::rename(dir.join("boot/paritas"), dir.join("boot/paritas.previous")).unwrap();
        release(&dir, "paritas", "tool", "two", false);
        assert!(left_out(&dir.join("boot/paritas"), &config).is_empty());
        std::fs::remove_file(&image).unwrap();
        assert_eq!(packages().start(), None);
        assert_eq!(std::fs::read(&image).unwrap(), b"one", "still the old one");
        release(&dir, "paritas", "tool", "two", true);
        assert_eq!(packages().start(), None);
        assert_eq!(std::fs::read(&image).unwrap(), b"two");

        // A damaged file is not used.
        std::fs::remove_file(&image).unwrap();
        std::fs::remove_dir_all(dir.join("usr/lib/extension-release.d")).unwrap();
        std::fs::write(dir.join("boot/paritas/packages/tool.raw"), "bad").unwrap();
        assert!(packages().start().unwrap().contains("damaged"));
        assert!(!image.exists());

        // A version without it: said, and still installed.
        release(&dir, "paritas", "another", "x", true);
        let _ = std::fs::remove_file(dir.join("boot/paritas/packages/tool.raw"));
        assert_eq!(left_out(&dir.join("boot/paritas"), &config), ["tool"]);
        let p = packages();
        assert!(p.start().unwrap().contains("does not have tool"));
        assert_eq!(p.info().missing, ["tool"]);
        assert_eq!(p.remove("tool").unwrap(), "tool is removed");
        assert!(p.remove("tool").is_err());
        assert!(dir.join("var/lib/extensions/theirs.raw").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
