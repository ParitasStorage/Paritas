//! Virtual machines made from a maker's own disk image: the newest one is
//! found, downloaded, checked and copied to the machine's disk.
//!
//! A new machine whose image is `template:<id>` is made from one of
//! [`TEMPLATES`]. Its image comes from the maker's releases on GitHub, which
//! say each file's SHA-256: what does not match is not used. Not every
//! release has an image for virtual machines (one may be for small boards
//! only), so the newest that has one is taken.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::Path;

/// What an image's name begins with that means a template.
pub const PREFIX: &str = "template:";
/// The largest list of releases taken, and the largest image, packed and
/// unpacked.
pub const MAX_LIST: u64 = 16 << 20;
const MAX_IMAGE: u64 = 4 << 30;
const MAX_UNPACKED: u64 = 64 << 30;

/// A machine that can be made.
#[derive(Clone, Copy, Debug)]
pub struct Template {
    /// Its name in `template:<id>`.
    pub id: &'static str,
    /// Its name for people.
    pub title: &'static str,
    /// What it is.
    pub text: &'static str,
    /// What the machine is called, unless another name is chosen.
    pub name: &'static str,
    /// The processors suggested.
    pub cpus: u32,
    /// The memory suggested, in MiB.
    pub memory_mib: u64,
    /// The least memory it runs with, in MiB.
    pub least_mib: u64,
    /// The least disk, in GiB.
    pub disk_gib: u64,
    /// The port its web page is on, over HTTP.
    pub port: u16,
    /// The maker's repository on GitHub.
    pub repository: &'static str,
    /// How the name of the image's file begins.
    pub begins: &'static str,
    /// And how it ends.
    pub ends: &'static str,
}

/// The templates there are.
pub const TEMPLATES: [Template; 1] = [Template {
    id: "haos",
    title: "Home Assistant",
    text: "Home automation, as Home Assistant OS: with its add-ons and its own backups, which the \
           container does not have. A Zigbee or Z-Wave stick is given to it afterwards, on its page.",
    name: "homeassistant",
    cpus: 2,
    memory_mib: 4096,
    least_mib: 2048,
    disk_gib: 32,
    port: 8123,
    repository: "home-assistant/operating-system",
    begins: "haos_ova-",
    ends: ".vmdk.zip",
}];

/// The template that a machine's image names, if it names one.
pub fn named(image: &str) -> Option<Result<&'static Template, String>> {
    let id = image.strip_prefix(PREFIX)?;
    Some(TEMPLATES.iter().find(|t| t.id == id).ok_or_else(|| {
        let all: Vec<&str> = TEMPLATES.iter().map(|t| t.id).collect();
        format!("there is no template {id:?}: only {}", all.join(", "))
    }))
}

/// A template, as the web page shows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateInfo {
    /// See [`Template::id`].
    pub id: String,
    /// See [`Template::title`].
    pub title: String,
    /// See [`Template::text`].
    pub text: String,
    /// See [`Template::name`].
    pub name: String,
    /// See [`Template::cpus`].
    pub cpus: u32,
    /// See [`Template::memory_mib`].
    pub memory_mib: u64,
    /// See [`Template::least_mib`].
    pub least_mib: u64,
    /// See [`Template::disk_gib`].
    pub disk_gib: u64,
    /// See [`Template::port`].
    pub port: u16,
}

/// Every template, to show.
pub fn all() -> Vec<TemplateInfo> {
    TEMPLATES
        .iter()
        .map(|t| TemplateInfo {
            id: t.id.into(),
            title: t.title.into(),
            text: t.text.into(),
            name: t.name.into(),
            cpus: t.cpus,
            memory_mib: t.memory_mib,
            least_mib: t.least_mib,
            disk_gib: t.disk_gib,
            port: t.port,
        })
        .collect()
}

/// An image to download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    /// The release it is of.
    pub version: String,
    /// Where it is.
    pub url: String,
    /// Its size.
    pub bytes: u64,
    /// Its SHA-256, in hexadecimal.
    pub sha256: String,
}

impl Template {
    /// Where the maker's releases are listed.
    pub fn releases(&self) -> String {
        format!(
            "https://api.github.com/repos/{}/releases?per_page=40",
            self.repository
        )
    }

    /// The image of the newest finished release that has one, from GitHub's
    /// list, which is newest first.
    pub fn newest(&self, list: &str) -> Result<Image, String> {
        let list: Value =
            serde_json::from_str(list).map_err(|e| format!("the list of releases: {e}"))?;
        let from = format!("https://github.com/{}/", self.repository);
        let finished = list
            .as_array()
            .ok_or("the list of releases is not a list")?
            .iter()
            .filter(|r| r["draft"] != true && r["prerelease"] != true);
        for r in finished {
            let image = r["assets"].as_array().into_iter().flatten().find(|a| {
                a["name"]
                    .as_str()
                    .is_some_and(|n| n.starts_with(self.begins) && n.ends_with(self.ends))
            });
            let Some(a) = image else { continue };
            let url = a["browser_download_url"].as_str().unwrap_or_default();
            let sha256 = a["digest"]
                .as_str()
                .and_then(|d| d.strip_prefix("sha256:"))
                .filter(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()));
            let bytes = a["size"].as_u64().unwrap_or(0);
            let (Some(sha256), true) = (sha256, url.starts_with(&from)) else {
                return Err("its maker's list does not say what the image has to be".into());
            };
            if bytes == 0 || bytes > MAX_IMAGE {
                return Err(format!(
                    "its image is of {bytes} bytes, which cannot be right"
                ));
            }
            return Ok(Image {
                version: r["tag_name"].as_str().unwrap_or_default().into(),
                url: url.into(),
                bytes,
                sha256: sha256.to_ascii_lowercase(),
            });
        }
        Err("no release of its maker has an image for virtual machines now".into())
    }
}

/// Unpacks the one disk image in the zip `from` to `to`. `go_on` is told
/// what is done of how much, and says whether to go on.
pub fn unpack(from: &Path, to: &Path, go_on: &dyn Fn(u64, u64) -> bool) -> Result<(), String> {
    use std::io::Read;
    let bad = |e: String| format!("the image cannot be unpacked: {e}");
    let file = std::fs::File::open(from).map_err(|e| bad(e.to_string()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| bad(e.to_string()))?;
    let mut found = None;
    for i in 0..zip.len() {
        let f = zip.by_index(i).map_err(|e| bad(e.to_string()))?;
        let disk = f
            .name()
            .is_ok_and(|n| n.to_ascii_lowercase().ends_with(".vmdk"));
        if f.is_dir() || !disk {
            continue;
        }
        if found.replace((i, f.size())).is_some() {
            return Err(bad("there is more than one disk in it".into()));
        }
    }
    let (i, bytes) = found.ok_or_else(|| bad("there is no disk in it".into()))?;
    if bytes > MAX_UNPACKED {
        return Err(bad(format!("it would be of {bytes} bytes")));
    }
    let mut disk = zip.by_index(i).map_err(|e| bad(e.to_string()))?;
    let mut out = std::fs::File::create(to).map_err(|e| bad(e.to_string()))?;
    let mut buf = vec![0; 1 << 20];
    let mut done = 0;
    loop {
        if !go_on(done, bytes) {
            return Err("it was stopped".into());
        }
        let n = disk.read(&mut buf).map_err(|e| bad(e.to_string()))?;
        if n == 0 {
            break;
        }
        done += n as u64;
        // What the zip says of itself need not be so.
        if done > bytes {
            return Err(bad("there is more in it than it says".into()));
        }
        out.write_all(&buf[..n]).map_err(|e| bad(e.to_string()))?;
    }
    if done != bytes {
        return Err(bad("there is less in it than it says".into()));
    }
    out.sync_all().map_err(|e| bad(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str, digest: &str) -> String {
        format!(
            r#"{{"name":"{name}","size":1000,"digest":"{digest}","browser_download_url":"https://github.com/home-assistant/operating-system/releases/download/1/{name}"}}"#
        )
    }

    #[test]
    fn the_newest_release_with_an_image() {
        let t = &TEMPLATES[0];
        let good = format!("sha256:{}", "ab".repeat(32));
        let ova = |v: &str| asset(&format!("haos_ova-{v}.vmdk.zip"), &good);
        // One to be tried only, one for small boards only, and then one.
        let list = format!(
            r#"[{{"tag_name":"19.0.rc1","prerelease":true,"assets":[{}]}},
                {{"tag_name":"18.5","prerelease":false,"assets":[{}]}},
                {{"tag_name":"18.4","prerelease":false,"assets":[{},{}]}},
                {{"tag_name":"18.3","prerelease":false,"assets":[{}]}}]"#,
            ova("19.0.rc1"),
            asset("haos_rpi5-64-18.5.img.xz", &good),
            asset("haos_ova-18.4.qcow2.xz", &good),
            ova("18.4"),
            ova("18.3"),
        );
        let found = t.newest(&list).unwrap();
        assert_eq!(found.version, "18.4");
        assert!(found.url.ends_with("/haos_ova-18.4.vmdk.zip"));
        assert_eq!(found.sha256, "ab".repeat(32));
        // Without its sum, or from elsewhere, it is not taken.
        let bare = format!(
            r#"[{{"tag_name":"1","assets":[{}]}}]"#,
            asset("haos_ova-1.vmdk.zip", "")
        );
        assert!(t.newest(&bare).is_err());
        let list = list.replace("github.com/home-assistant", "github.com/someone");
        assert!(t.newest(&list).is_err());
        assert!(t.newest("[]").unwrap_err().contains("no release"));
        assert!(t.newest("{}").is_err() && t.newest("x").is_err());
    }

    #[test]
    fn names() {
        assert!(named("/mnt/user/isos/a.qcow2").is_none());
        assert_eq!(named("template:haos").unwrap().unwrap().port, 8123);
        assert!(named("template:x").unwrap().unwrap_err().contains("haos"));
    }

    #[test]
    fn one_disk_is_unpacked() {
        let dir = std::env::temp_dir().join(format!("paritas-template-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (from, to) = (dir.join("a.zip"), dir.join("a.vmdk"));
        let make = |files: &[(&str, &[u8])]| {
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&from).unwrap());
            for (name, bytes) in files {
                zip.start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(bytes).unwrap();
            }
            zip.finish().unwrap();
        };
        make(&[("README", b"x"), ("haos.vmdk", b"a disk")]);
        unpack(&from, &to, &|_, _| true).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"a disk");
        assert!(unpack(&from, &to, &|_, _| false).is_err(), "stopped");
        make(&[("a.vmdk", b"1"), ("b.vmdk", b"2")]);
        assert!(
            unpack(&from, &to, &|_, _| true)
                .unwrap_err()
                .contains("more than one")
        );
        make(&[("README", b"x")]);
        assert!(
            unpack(&from, &to, &|_, _| true)
                .unwrap_err()
                .contains("no disk")
        );
        std::fs::write(&from, b"not a zip").unwrap();
        assert!(unpack(&from, &to, &|_, _| true).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// With the maker's real list and image, over the internet, into
    /// `PARITAS_TEMPLATE_TO`: `cargo test the_real_image -- --ignored`.
    #[test]
    #[ignore]
    fn the_real_image() {
        let dir = std::path::PathBuf::from(std::env::var("PARITAS_TEMPLATE_TO").unwrap());
        for t in &TEMPLATES {
            let (list, zip) = (dir.join("list.json"), dir.join("image.zip"));
            crate::download::to_file(&t.releases(), &list, MAX_LIST, &|_, _| true).unwrap();
            let image = t.newest(&std::fs::read_to_string(&list).unwrap()).unwrap();
            println!("{} {}: {} bytes", t.id, image.version, image.bytes);
            crate::download::to_file(&image.url, &zip, image.bytes, &|_, _| true).unwrap();
            assert_eq!(crate::update::sha256_file(&zip).unwrap(), image.sha256);
            unpack(&zip, &dir.join(format!("{}.vmdk", t.id)), &|_, _| true).unwrap();
        }
    }
}
