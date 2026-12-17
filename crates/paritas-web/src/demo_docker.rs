//! The demo's Docker: two Compose projects, whose containers follow what
//! is done to them, without an engine.

use paritasd::docker::{ACTIONS, Container, DockerInfo, Location, ProjectInfo, check_name};

/// The disk the demo's `auto` chooses: disk 2, the emptiest.
const AUTO_SLOT: usize = 1;
use std::collections::BTreeMap;
use std::sync::Mutex;

const MEDIA: &str = "services:
  jellyfin:
    image: jellyfin/jellyfin:10.10
    ports:
      - 8096:8096
    volumes:
      - ./config:/config
      - /mnt/user/media:/media:ro
    restart: unless-stopped
";

const TOOLS: &str = "services:
  speedtest:
    image: openspeedtest/latest
    ports:
      - 3000:3000
  uptime:
    image: louislam/uptime-kuma:1
    ports:
      - 3001:3001
    volumes:
      - ./data:/app/data
";

struct Project {
    compose: String,
    autostart: bool,
    up: bool,
}

struct State {
    enabled: bool,
    location: Location,
    /// Whether the array is started: Docker runs with it.
    array: bool,
    projects: BTreeMap<String, Project>,
}

/// The demo's Docker.
pub struct DemoDocker(Mutex<State>);

impl std::fmt::Debug for DemoDocker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DemoDocker")
    }
}

impl Default for DemoDocker {
    fn default() -> DemoDocker {
        let project = |compose: &str, autostart, up| Project {
            compose: compose.into(),
            autostart,
            up,
        };
        DemoDocker(Mutex::new(State {
            enabled: true,
            location: Location::Auto,
            array: true,
            projects: BTreeMap::from([
                ("media".into(), project(MEDIA, true, true)),
                ("tools".into(), project(TOOLS, false, false)),
            ]),
        }))
    }
}

/// Each service of a Compose file, with its image and first port: the
/// demo reads them by indentation, as its own files are written.
fn services(compose: &str) -> Vec<(String, String, String)> {
    let mut found = Vec::new();
    let mut inside = false;
    for line in compose.lines() {
        if !line.starts_with(' ') {
            inside = line.trim_end() == "services:";
            continue;
        }
        if !inside {
            continue;
        }
        let trimmed = line.trim();
        if line.starts_with("  ") && !line.starts_with("   ") && trimmed.ends_with(':') {
            found.push((
                trimmed.trim_end_matches(':').to_string(),
                String::new(),
                String::new(),
            ));
        } else if let Some(last) = found.last_mut() {
            if let Some(image) = trimmed.strip_prefix("image:") {
                last.1 = image.trim().to_string();
            } else if let Some(port) = trimmed.strip_prefix("- ").filter(|p| p.contains(':')) {
                if last.2.is_empty() && port.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    let (host, inner) = port.split_once(':').unwrap_or((port, port));
                    last.2 = format!("0.0.0.0:{host}->{inner}/tcp");
                }
            }
        }
    }
    found
}

impl DemoDocker {
    /// The array was started or stopped.
    pub fn set_array(&self, started: bool) {
        let mut s = self.0.lock().unwrap();
        s.array = started;
        let enabled = s.enabled;
        for p in s.projects.values_mut() {
            p.up = started && enabled && p.autostart;
        }
    }

    fn running(s: &State) -> bool {
        s.enabled && s.array
    }

    pub fn info(&self) -> DockerInfo {
        let s = self.0.lock().unwrap();
        let running = Self::running(&s);
        let slot = match s.location {
            Location::Auto => Some(AUTO_SLOT),
            Location::Disk(slot) => Some(slot),
            Location::Stick => None,
        };
        let disk_root = Some(match slot {
            Some(d) => format!("/mnt/disk{}", d + 1),
            None => paritasd::docker::STICK_MOUNT.to_string(),
        });
        DockerInfo {
            unavailable: None,
            enabled: s.enabled,
            location: s.location.value(),
            disk: slot.map(|d| paritasd::names::member_name(paritasd::docker::Member::Data(d))),
            data_dir: disk_root.as_ref().filter(|_| running).map(|r| {
                if slot.is_some() {
                    format!("{r}/{}", paritasd::docker::DATA_DIR)
                } else {
                    format!("{r}/docker")
                }
            }),
            running,
            version: running.then(|| "26.1.5".into()),
            error: None,
            projects: s
                .projects
                .iter()
                .map(|(name, p)| ProjectInfo {
                    name: name.clone(),
                    autostart: p.autostart,
                    folder: disk_root
                        .as_ref()
                        .filter(|_| running)
                        .map(|r| format!("{r}/appdata/{name}")),
                    containers: if running && p.up {
                        services(&p.compose)
                            .into_iter()
                            .map(|(service, image, ports)| Container {
                                name: format!("{name}-{service}-1"),
                                service,
                                image,
                                state: "running".into(),
                                status: "Up 3 hours".into(),
                                ports,
                            })
                            .collect()
                    } else {
                        Vec::new()
                    },
                    busy: None,
                    error: None,
                })
                .collect(),
        }
    }

    pub fn set(&self, enabled: Option<bool>, disk: Option<String>) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        if let Some(words) = disk {
            match Location::parse(&words)? {
                Location::Disk(slot) if slot >= 4 => {
                    return Err(format!("{words} is not in the array"));
                }
                location => s.location = location,
            }
        }
        if let Some(enabled) = enabled {
            s.enabled = enabled;
        }
        let array = s.array;
        let enabled = s.enabled;
        for p in s.projects.values_mut() {
            p.up = array && enabled && p.autostart;
        }
        Ok(match (enabled, array) {
            (false, _) => "Docker is off: it and its containers are stopped".into(),
            (true, false) => "Docker is on: it starts with the array".into(),
            (true, true) => "Docker is started, with its projects".into(),
        })
    }

    pub fn compose(&self, name: &str) -> Result<String, String> {
        let s = self.0.lock().unwrap();
        s.projects
            .get(name)
            .map(|p| p.compose.clone())
            .ok_or_else(|| format!("there is no project {name}"))
    }

    pub fn save(
        &self,
        name: &str,
        compose: &str,
        autostart: Option<bool>,
    ) -> Result<String, String> {
        check_name(name)?;
        if !compose.lines().any(|l| l.trim_end() == "services:") || services(compose).is_empty() {
            return Err("Compose does not take this file: services must be a mapping".into());
        }
        let mut s = self.0.lock().unwrap();
        let running = Self::running(&s);
        let new = !s.projects.contains_key(name);
        let p = s.projects.entry(name.into()).or_insert(Project {
            compose: String::new(),
            autostart: true,
            up: false,
        });
        p.compose = compose.into();
        if let Some(a) = autostart {
            p.autostart = a;
        }
        let saved = if new { "added" } else { "saved" };
        if running && p.autostart {
            p.up = true;
            return Ok(format!("{name} {saved}; bringing it up"));
        }
        Ok(format!("{name} {saved}"))
    }

    pub fn remove(&self, name: &str) -> Result<String, String> {
        self.0
            .lock()
            .unwrap()
            .projects
            .remove(name)
            .map(|_| format!("{name} removed (its volumes, and its folder in appdata, are kept)"))
            .ok_or_else(|| format!("there is no project {name}"))
    }

    pub fn act(&self, name: &str, action: &str) -> Result<String, String> {
        if !ACTIONS.contains(&action) {
            return Err(format!("{action}: not one of {}", ACTIONS.join(", ")));
        }
        let mut s = self.0.lock().unwrap();
        let running = Self::running(&s);
        let p = s
            .projects
            .get_mut(name)
            .ok_or_else(|| format!("there is no project {name}"))?;
        if !running {
            return Err("Docker is not running: it runs while the array is started".into());
        }
        match action {
            "down" => p.up = false,
            "pull" => {}
            _ => p.up = true,
        }
        Ok(format!("{name}: {action} started"))
    }

    pub fn logs(&self, name: &str, lines: u32) -> Result<String, String> {
        let s = self.0.lock().unwrap();
        let p = s
            .projects
            .get(name)
            .ok_or_else(|| format!("there is no project {name}"))?;
        if !p.up {
            return Ok(String::new());
        }
        let mut out = String::new();
        for (service, image, _) in services(&p.compose) {
            for i in 0..lines.min(3) {
                out.push_str(&format!(
                    "{name}-{service}-1  | 2026-12-17T09:0{i}:00Z [{image}] started, listening\n"
                ));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_projects_follow_actions() {
        let d = DemoDocker::default();
        assert_eq!(services(TOOLS).len(), 2);
        assert_eq!(services(MEDIA)[0].2, "0.0.0.0:8096->8096/tcp");
        let info = d.info();
        assert!(info.running);
        assert_eq!(info.projects[0].containers.len(), 1);
        assert!(info.projects[1].containers.is_empty());
        d.act("tools", "up").unwrap();
        assert_eq!(d.info().projects[1].containers.len(), 2);
        d.set_array(false);
        assert!(d.act("media", "up").is_err());
        assert!(d.info().projects.iter().all(|p| p.containers.is_empty()));
        d.set_array(true);
        assert_eq!(d.info().projects[0].containers.len(), 1, "autostart");
        assert!(d.save("x", "nope", None).is_err());
        assert!(
            d.save("web", "services:\n  app:\n    image: nginx\n", None)
                .unwrap()
                .contains("bringing it up")
        );
        assert!(d.remove("web").is_ok());
    }
}
