//! Docker's images: which there are, what they take, and removing those no
//! container uses, which nothing in Docker does by itself.
//!
//! An update leaves the image it replaced behind, without a name. Those are
//! of no use to anyone, so they are removed after each update of a stack
//! ([`Docker::clear_replaced`]). An image that still has its name but no
//! container (its stack was stopped, or removed) stays until it is asked
//! for: starting the stack would download it again.
//!
//! Sizes are asked of the engine itself (`/system/df`), as images share
//! layers: what each takes alone is what removing it gives back.

use crate::docker::Docker;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// An image.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageInfo {
    /// Its ID, shortened to 12 characters as Docker shows it.
    pub id: String,
    /// Its names: `jellyfin/jellyfin:10.10`. None once a newer image took
    /// them.
    #[serde(default)]
    pub tags: Vec<String>,
    /// For one without a name: the repository it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub was: Option<String>,
    /// Its size, in bytes, what it shares with other images included.
    pub bytes: u64,
    /// What it takes alone: given back when it is removed.
    pub own_bytes: u64,
    /// When it was made (Unix time).
    pub created: i64,
    /// The containers made from it, running or not.
    #[serde(default)]
    pub containers: Vec<String>,
}

/// Every image, and what they take.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerImages {
    /// The images, by name; those without one last.
    pub images: Vec<ImageInfo>,
    /// What they take together, in bytes.
    pub bytes: u64,
    /// What removing those no container uses gives back, at least.
    pub unused_bytes: u64,
}

/// `sha256:0123456789abcdef…` → `0123456789ab`.
fn short(id: &str) -> String {
    let id = id.strip_prefix("sha256:").unwrap_or(id);
    id.chars().take(12).collect()
}

/// An image ID as this module gives it, or a longer one: nothing else
/// reaches `docker`.
fn check_id(id: &str) -> Result<(), String> {
    let hex = id.chars().all(|c| c.is_ascii_hexdigit());
    if hex && (12..=64).contains(&id.len()) {
        Ok(())
    } else {
        Err(format!("{id:?} is not an image's ID"))
    }
}

/// The images, from the engine's `/system/df` (`usage`), with the
/// containers of each from its `/containers/json`.
pub fn parse_images(usage: &str, containers: &str) -> Result<DockerImages, String> {
    let usage: Value =
        serde_json::from_str(usage).map_err(|e| format!("Docker's answer was not read: {e}"))?;
    let containers: Vec<Value> = serde_json::from_str(containers)
        .map_err(|e| format!("Docker's answer was not read: {e}"))?;
    let mut users: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for c in &containers {
        let name = c["Names"][0].as_str().unwrap_or("").trim_start_matches('/');
        let image = short(c["ImageID"].as_str().unwrap_or(""));
        users.entry(image).or_default().push(name.to_string());
    }
    let words = |v: &Value| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|t| t.as_str())
            .filter(|t| !t.starts_with("<none>"))
            .map(str::to_string)
            .collect()
    };
    let mut images: Vec<ImageInfo> = usage["Images"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|i| {
            let id = short(i["Id"].as_str().unwrap_or(""));
            let mut tags = words(&i["RepoTags"]);
            tags.sort();
            let from = words(&i["RepoDigests"]);
            let was = from
                .first()
                .and_then(|d| d.split('@').next())
                .filter(|_| tags.is_empty())
                .map(str::to_string);
            let bytes = i["Size"].as_u64().unwrap_or(0);
            // -1 when it was not counted.
            let shared = i["SharedSize"].as_u64().unwrap_or(0);
            let mut containers = users.remove(&id).unwrap_or_default();
            containers.sort();
            ImageInfo {
                id,
                tags,
                was,
                bytes,
                own_bytes: bytes.saturating_sub(shared),
                created: i["Created"].as_i64().unwrap_or(0),
                containers,
            }
        })
        .collect();
    images.sort_by(|a, b| {
        (a.tags.is_empty(), &a.tags, &a.was, &a.id).cmp(&(
            b.tags.is_empty(),
            &b.tags,
            &b.was,
            &b.id,
        ))
    });
    let own: u64 = images.iter().map(|i| i.own_bytes).sum();
    let unused_bytes = images
        .iter()
        .filter(|i| i.containers.is_empty())
        .map(|i| i.own_bytes)
        .sum();
    Ok(DockerImages {
        bytes: usage["LayersSize"].as_u64().unwrap_or(own),
        unused_bytes,
        images,
    })
}

/// What `docker image prune` says it gave back: `Total reclaimed space:
/// 1.2GB`.
fn reclaimed(said: &str) -> Option<&str> {
    said.lines()
        .find_map(|l| l.strip_prefix("Total reclaimed space:"))
        .map(str::trim)
}

impl Docker {
    /// Every image, and what they take.
    pub fn images(&self) -> Result<DockerImages, String> {
        self.need_engine()?;
        parse_images(
            &self.engine("/system/df?type=image")?,
            &self.engine("/containers/json?all=1")?,
        )
    }

    /// Removes the image `id`, with all its names, if no container was made
    /// from it.
    pub fn remove_image(&self, id: &str) -> Result<String, String> {
        check_id(id)?;
        let all = self.images()?.images;
        let Some(image) = all.iter().find(|i| id.starts_with(&i.id)) else {
            return Err(format!("there is no image {id}"));
        };
        let name = image.tags.first().unwrap_or(&image.id).clone();
        if !image.containers.is_empty() {
            return Err(format!(
                "{name} is used by {}: remove that first",
                crate::names::list(&image.containers)
            ));
        }
        let mut args = vec!["image", "rm"];
        if image.tags.is_empty() {
            args.push(&image.id);
        }
        args.extend(image.tags.iter().map(String::as_str));
        self.docker(&args)
            .map_err(|e| format!("{name} was not removed: {e}"))?;
        Ok(format!("{name} removed"))
    }

    /// Removes the images no container uses: those without a name, left by
    /// updates, or with `all` every one.
    pub fn prune_images(&self, all: bool) -> Result<String, String> {
        self.need_engine()?;
        let mut args = vec!["image", "prune", "--force"];
        if all {
            args.push("--all");
        }
        let said = self
            .docker(&args)
            .map_err(|e| format!("the images were not removed: {e}"))?;
        Ok(match reclaimed(&said) {
            None | Some("0B") => "there was nothing to remove".into(),
            Some(space) => format!("unused images removed: {space} given back"),
        })
    }

    /// After a stack's update: removes the images it replaced.
    pub(crate) fn clear_replaced(&self) {
        match self.prune_images(false) {
            Ok(said) => eprintln!("paritasd: Docker: after an update, {said}"),
            Err(e) => eprintln!("paritasd: Docker: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USAGE: &str = r#"{"LayersSize":900,"Images":[
        {"Id":"sha256:aaaaaaaaaaaaaaaaaaaaaaaa","RepoTags":["web:2","web:latest"],"RepoDigests":["web@sha256:1"],"Created":20,"Size":500,"SharedSize":100,"Containers":1},
        {"Id":"sha256:bbbbbbbbbbbbbbbbbbbbbbbb","RepoTags":["<none>:<none>"],"RepoDigests":["web@sha256:0"],"Created":10,"Size":400,"SharedSize":100,"Containers":0},
        {"Id":"sha256:cccccccccccccccccccccccc","RepoTags":["app:1"],"RepoDigests":null,"Created":5,"Size":100,"SharedSize":-1,"Containers":0}]}"#;
    const CONTAINERS: &str =
        r#"[{"Names":["/web-1"],"ImageID":"sha256:aaaaaaaaaaaaaaaaaaaaaaaa"}]"#;

    #[test]
    fn images_and_what_they_take() {
        let d = parse_images(USAGE, CONTAINERS).unwrap();
        assert_eq!((d.bytes, d.unused_bytes), (900, 400));
        let names: Vec<_> = d.images.iter().map(|i| i.tags.join(" ")).collect();
        assert_eq!(names, ["app:1", "web:2 web:latest", ""]);
        assert_eq!(d.images[1].containers, ["web-1"]);
        assert_eq!(d.images[1].own_bytes, 400);
        assert_eq!(d.images[0].own_bytes, 100, "not counted: all its own");
        let old = &d.images[2];
        assert_eq!(
            (old.was.as_deref(), old.id.as_str()),
            (Some("web"), "bbbbbbbbbbbb")
        );
        assert!(parse_images("no", "[]").is_err());
        let none = parse_images(r#"{"LayersSize":0,"Images":null}"#, "[]").unwrap();
        assert_eq!(none, DockerImages::default());
    }

    #[test]
    fn only_ids_reach_docker() {
        for bad in ["--all", "web", "", "aaaaaaaaaaag", "aaaa"] {
            assert!(check_id(bad).is_err(), "{bad}");
        }
        assert!(check_id("aaaaaaaaaaaa").is_ok());
        assert_eq!(
            reclaimed("Deleted Images:\nuntagged: x\n\nTotal reclaimed space: 1.2GB\n"),
            Some("1.2GB")
        );
        assert_eq!(reclaimed(""), None);
    }
}
