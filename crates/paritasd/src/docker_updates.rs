//! Telling of newer images for the containers there are.
//!
//! A tag such as `latest` or `10` names another image now and then. Once a
//! day, while Docker runs, the engine asks each image's registry what its
//! tag names now, and compares that with what the containers were made of.
//! Nothing is downloaded, and nothing is changed: *Update* on the stack does
//! that. It can be turned off with Docker's settings.
//!
//! Not told of: images built here or named by their digest, which have no
//! newer one, and a new version under another tag (`11` for a container of
//! `10`): that is a change for a person to make.

use crate::docker::Docker;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

/// How often the registries are asked, and how soon again when none
/// answered.
const EVERY: u64 = 24 * 3600;
const AGAIN: u64 = 3600;

/// What was found, kept so that a restart neither asks nor tells again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    /// When the registries last answered, in seconds since 1970.
    #[serde(default)]
    pub asked: u64,
    /// When they were last tried.
    #[serde(default)]
    pub tried: u64,
    /// The images, as the containers name them, whose tag names a newer one:
    /// its digest.
    #[serde(default)]
    pub newer: BTreeMap<String, String>,
    /// The containers made of the older ones, and what each names its image:
    /// Docker lists them by their image's ID once the name is another's.
    #[serde(default)]
    pub containers: BTreeMap<String, String>,
    /// What was told of already.
    #[serde(default)]
    pub told: BTreeMap<String, String>,
    /// Those whose registry did not answer, and why.
    #[serde(default)]
    pub unknown: BTreeMap<String, String>,
}

/// What is known of newer images.
#[derive(Debug, Default)]
pub struct Updates {
    file: Mutex<Option<PathBuf>>,
    found: Mutex<Found>,
}

impl Updates {
    /// Has it kept in `file`, and reads what is there.
    pub fn keep_in(&self, file: PathBuf) {
        *self.found.lock().unwrap() = crate::record::load(&file).unwrap_or_default();
        *self.file.lock().unwrap() = Some(file);
    }

    /// What is known.
    pub fn found(&self) -> Found {
        self.found.lock().unwrap().clone()
    }

    fn change(&self, f: impl FnOnce(&mut Found)) {
        let mut found = self.found.lock().unwrap();
        let before = found.clone();
        f(&mut found);
        if *found == before {
            return;
        }
        if let Some(file) = &*self.file.lock().unwrap() {
            let bytes = serde_json::to_vec_pretty(&*found).expect("serialises");
            if let Err(e) = crate::record::save(file, &bytes) {
                eprintln!("paritasd: {}: {e}", file.display());
            }
        }
    }

    /// Whether the registries should be asked, `now`.
    pub fn due(&self, now: u64) -> bool {
        let f = self.found.lock().unwrap();
        // A clock set back would otherwise put it off.
        let since = |t: u64| now.checked_sub(t).unwrap_or(u64::MAX);
        since(f.asked) >= EVERY && since(f.tried) >= AGAIN
    }
}

/// A container, as far as its image goes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Made {
    /// Its name.
    container: String,
    /// The image as the container names it.
    image: String,
    /// The digests that its image was downloaded as.
    digests: Vec<String>,
}

/// Whether `image` is a name that its registry may give another image to,
/// and safe to ask the engine about.
fn asked_about(image: &str) -> bool {
    !image.contains('@')
        && !image.starts_with("sha256:")
        && !image.is_empty()
        && !image.contains("..")
        && image
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-/:".contains(c))
}

/// The repository an image's name means, without its tag, as Docker writes
/// it: `docker.io/library/nginx:1` is `nginx`.
fn repository(name: &str) -> &str {
    let name = match name.rsplit_once(':') {
        Some((repo, tag)) if !tag.contains('/') => repo,
        _ => name,
    };
    let name = name
        .strip_prefix("docker.io/")
        .or_else(|| name.strip_prefix("index.docker.io/"))
        .unwrap_or(name);
    name.strip_prefix("library/").unwrap_or(name)
}

/// Each container's image, from `/containers/json?all=1` and `/images/json`.
/// `named` tells what the container with an ID was told to be made of.
fn made_of(
    containers: &str,
    images: &str,
    named: impl Fn(&str) -> Option<String>,
) -> Result<Vec<Made>, String> {
    let parse = |text: &str| -> Result<Vec<Value>, String> {
        serde_json::from_str(text).map_err(|e| format!("Docker's answer: {e}"))
    };
    // By repository: an image may have been pushed to others.
    let digests: BTreeMap<String, Vec<(String, String)>> = parse(images)?
        .iter()
        .filter_map(|i| {
            let id = i["Id"].as_str()?.to_string();
            let digests = i["RepoDigests"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|d| d.as_str()?.split_once('@'))
                .map(|(repo, digest)| (repository(repo).to_string(), digest.to_string()))
                .collect();
            Some((id, digests))
        })
        .collect();
    Ok(parse(containers)?
        .iter()
        .filter_map(|c| {
            let image = named(c["Id"].as_str()?)?;
            let container = c["Names"][0].as_str()?.trim_start_matches('/');
            let digests = digests
                .get(c["ImageID"].as_str()?)?
                .iter()
                .filter(|(repo, _)| repo == repository(&image))
                .map(|(_, digest)| digest.clone())
                .collect();
            Some(Made {
                container: container.to_string(),
                image,
                digests,
            })
        })
        // One built here was never downloaded: it has none under its name.
        .filter(|m| asked_about(&m.image) && !m.digests.is_empty())
        .collect())
}

/// The containers whose image has a newer one, and its name.
fn behind(made: &[Made], newer: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    made.iter()
        .filter(|m| newer.get(&m.image).is_some_and(|d| !m.digests.contains(d)))
        .map(|m| (m.container.clone(), m.image.clone()))
        .collect()
}

impl Docker {
    fn made(&self) -> Result<Vec<Made>, String> {
        made_of(
            &self.engine("/containers/json?all=1")?,
            &self.engine("/images/json")?,
            |id| {
                let text = self.engine(&format!("/containers/{id}/json")).ok()?;
                let detail: Value = serde_json::from_str(&text).ok()?;
                Some(detail["Config"]["Image"].as_str()?.to_string())
            },
        )
    }

    /// Asks the registries now: how many images have a newer one.
    pub fn look_for_updates(&self, now: u64) -> Result<String, String> {
        self.need_engine()?;
        let made = self.made()?;
        let names: BTreeSet<&String> = made.iter().map(|m| &m.image).collect();
        let (mut newer, mut unknown) = (BTreeMap::new(), BTreeMap::new());
        for name in &names {
            if self.cancelled() {
                return Err("the array is stopping".into());
            }
            let answer = self
                .engine_of(name, &format!("/distribution/{name}/json"))
                .and_then(|text| {
                    serde_json::from_str::<Value>(&text)
                        .ok()
                        .and_then(|v| Some(v["Descriptor"]["digest"].as_str()?.to_string()))
                        .ok_or_else(|| "its registry's answer was not understood".into())
                });
            match answer {
                Ok(digest) => {
                    let old = made
                        .iter()
                        .any(|m| m.image == **name && !m.digests.contains(&digest));
                    if old {
                        newer.insert(name.to_string(), digest);
                    }
                }
                Err(why) => {
                    unknown.insert(name.to_string(), why);
                }
            }
        }
        let (all, silent, count) = (names.len(), unknown.len(), newer.len());
        self.updates.change(|f| {
            f.tried = now;
            // One that does not answer now is as it was.
            for (name, digest) in &f.newer {
                if unknown.contains_key(name) {
                    newer.entry(name.clone()).or_insert(digest.clone());
                }
            }
            if all == 0 || silent < all {
                f.asked = now;
            }
            f.newer = newer;
            f.unknown = unknown;
            f.containers = behind(&made, &f.newer);
        });
        if all > 0 && silent == all {
            return Err("no registry answered: is the server connected to the internet?".into());
        }
        let said = match count {
            0 => "no newer images".to_string(),
            1 => "1 image has a newer one".to_string(),
            n => format!("{n} images have a newer one"),
        };
        Ok(match silent {
            0 => said,
            n => format!("{said}; {n} could not be looked up"),
        })
    }

    /// Asks the registries if it is time to, and tells of newer images not
    /// told of yet.
    pub fn watch_updates(&self, now: u64) {
        if self.config().no_update_checks || self.need_engine().is_err() {
            return;
        }
        if self.updates.due(now) {
            if let Err(e) = self.look_for_updates(now) {
                eprintln!("paritasd: Docker: looking for newer images: {e}");
                self.updates.change(|f| f.tried = now);
            }
        }
        let found = self.updates.found();
        let new: Vec<&String> = found
            .newer
            .iter()
            .filter(|(name, digest)| found.told.get(*name) != Some(digest))
            .map(|(name, _)| name)
            .collect();
        if new.is_empty() {
            return;
        }
        let list: Vec<&str> = new.iter().map(|n| n.as_str()).collect();
        self.tell_info(
            &match list.len() {
                1 => "A container has a newer image".to_string(),
                n => format!("{n} container images have a newer one"),
            },
            &format!(
                "Newer now: {}. To use {}, choose Update on the stack, under Docker › Stacks.",
                list.join(", "),
                if list.len() == 1 { "it" } else { "them" }
            ),
        );
        self.updates.change(|f| f.told = f.newer.clone());
    }

    /// After containers were made anew: forgets the newer images that all of
    /// them use now. Asks no registry.
    pub(crate) fn settle_updates(&self) {
        if self.updates.found().newer.is_empty() {
            return;
        }
        let Ok(made) = self.made() else { return };
        self.updates.change(|f| {
            f.newer.retain(|name, digest| {
                made.iter()
                    .any(|m| m.image == *name && !m.digests.contains(digest))
            });
            f.containers = behind(&made, &f.newer);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::Programs;
    use std::path::Path;
    use std::sync::Arc;

    const IMAGES: &str = r#"[
        {"Id":"sha256:a1","RepoTags":["jellyfin:10"],"RepoDigests":["jellyfin@sha256:old"]},
        {"Id":"sha256:b1","RepoTags":["mine:1"],"RepoDigests":["registry.lan:5000/mine@sha256:pushed"]},
        {"Id":"sha256:c1","RepoTags":["ghcr.io/x/web:latest"],"RepoDigests":["ghcr.io/x/web@sha256:web"]},
        {"Id":"sha256:d1","RepoTags":["jellyfin:next"],"RepoDigests":["jellyfin@sha256:new"]}]"#;

    fn containers(jellyfin: &str) -> String {
        format!(
            r#"[{{"Id":"1","Names":["/film"],"Image":"sha256:{jellyfin}","ImageID":"sha256:{jellyfin}"}},
            {{"Id":"2","Names":["/mine"],"Image":"mine:1","ImageID":"sha256:b1"}},
            {{"Id":"3","Names":["/web"],"Image":"ghcr.io/x/web","ImageID":"sha256:c1"}},
            {{"Id":"4","Names":["/redis"],"Image":"sha256:c1","ImageID":"sha256:c1"}},
            {{"Id":"5","Names":["/odd"],"Image":"sha256:c1","ImageID":"sha256:c1"}}]"#
        )
    }

    /// An engine with these containers, whose registries say these digests.
    #[derive(Clone, Default)]
    struct Fake {
        containers: Arc<Mutex<String>>,
        registry: Arc<Mutex<BTreeMap<String, String>>>,
        asked: Arc<Mutex<Vec<String>>>,
    }

    impl Programs for Fake {
        fn run(&self, _: &str, _: &[&str]) -> Result<String, String> {
            Ok(String::new())
        }
        fn write(&self, _: &Path, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn mounted(&self, _: &Path) -> bool {
            true
        }
        fn free(&self, _: &Path) -> Option<u64> {
            None
        }
        fn engine(&self, path: &str) -> Result<String, String> {
            if let Some(id) = path.strip_prefix("/containers/")
                && let Some(id) = id.strip_suffix("/json")
            {
                let name = [
                    "jellyfin:10",
                    "mine:1",
                    "ghcr.io/x/web",
                    "redis@sha256:123",
                    "a/../b",
                ][id.parse::<usize>().unwrap() - 1];
                return Ok(format!(r#"{{"Config":{{"Image":"{name}"}}}}"#));
            }
            if path.starts_with("/containers") {
                return Ok(self.containers.lock().unwrap().clone());
            }
            if path.starts_with("/images") {
                return Ok(IMAGES.into());
            }
            self.asked.lock().unwrap().push(path.into());
            let registry = self.registry.lock().unwrap();
            let digest = registry.get(path).ok_or("no answer")?;
            Ok(format!(r#"{{"Descriptor":{{"digest":"{digest}"}}}}"#))
        }
    }

    #[test]
    fn names_mean_repositories() {
        for (name, repo) in [
            ("nginx", "nginx"),
            ("docker.io/library/nginx:1.27", "nginx"),
            ("jellyfin/jellyfin:10", "jellyfin/jellyfin"),
            ("registry.lan:5000/app", "registry.lan:5000/app"),
            ("registry.lan:5000/app:1", "registry.lan:5000/app"),
        ] {
            assert_eq!(repository(name), repo, "{name}");
        }
    }

    #[test]
    fn newer_images_are_told_once() {
        let file = std::env::temp_dir().join(format!("paritas-newer-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let fake = Fake::default();
        *fake.containers.lock().unwrap() = containers("a1");
        let docker = Docker::with_programs(None, PathBuf::from("none"), Box::new(fake.clone()));
        docker.updates.keep_in(file.clone());
        docker.run_for_test();
        let told: Arc<Mutex<Vec<String>>> = Arc::default();
        let list = Arc::clone(&told);
        docker.set_tell_info(move |s, b| list.lock().unwrap().push(format!("{s}. {b}")));

        // No registry answers: nothing is known, and it is tried again soon.
        docker.watch_updates(100_000);
        assert!(told.lock().unwrap().is_empty());
        assert_eq!(docker.updates.found().unknown.len(), 2);
        assert!(!docker.updates.due(100_100) && docker.updates.due(104_000));
        // Those built here, or named by digest, are not asked about.
        let asked = fake.asked.lock().unwrap().clone();
        assert_eq!(
            asked,
            [
                "/distribution/ghcr.io/x/web/json",
                "/distribution/jellyfin:10/json"
            ]
        );

        fake.registry.lock().unwrap().extend([
            (asked[0].clone(), "sha256:web".to_string()),
            (asked[1].clone(), "sha256:new".to_string()),
        ]);
        docker.watch_updates(104_000);
        docker.watch_updates(104_001);
        let said = told.lock().unwrap().clone();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("jellyfin:10") && !said[0].contains("web"));
        let behind = docker.updates.found().containers;
        assert_eq!(behind, [("film".into(), "jellyfin:10".into())].into());
        assert!(!docker.updates.due(104_002) && docker.updates.due(200_000));
        // Kept, and not told again after a restart.
        let again = Updates::default();
        again.keep_in(file.clone());
        assert_eq!(again.found(), docker.updates.found());

        // Pulled, but the container is the old one still; then it is not.
        docker.settle_updates();
        assert_eq!(docker.updates.found().newer.len(), 1);
        *fake.containers.lock().unwrap() = containers("d1");
        docker.settle_updates();
        assert!(docker.updates.found().newer.is_empty());
        assert!(docker.updates.found().containers.is_empty());
        let _ = std::fs::remove_file(crate::record::tmp_of(&file));
        std::fs::remove_file(&file).unwrap();
    }
}
