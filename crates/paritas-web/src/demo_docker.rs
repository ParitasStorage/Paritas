//! The demo's Docker: two Compose projects, whose containers follow what
//! is done to them, without an engine.

use paritasd::docker::{ACTIONS, Container, DockerInfo, Location, ProjectInfo, check_name};
use paritasd::docker_images::{DockerImages, ImageInfo};
use paritasd::docker_objects::{
    Attached, BUILTIN_NETWORKS, CONTAINER_ACTIONS, ContainerDetail, ContainerInfo, DockerObjects,
    MountInfo, NETWORK_DRIVERS, NetworkInfo, NetworkLink, NewNetwork, PortLink, VolumeInfo,
    check_object_name,
};
use paritasd::docker_registries::{NewRegistry, RegistryInfo};
use std::collections::BTreeSet;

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
      - transcodes:/cache
      - /mnt/user/media:/media:ro
    restart: unless-stopped
volumes:
  transcodes:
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
    env: String,
    autostart: bool,
    up: bool,
    /// The shares it names that there are none of, if not started for that.
    missing: Vec<String>,
}

struct State {
    /// Containers of the projects stopped or paused by hand, by name: their
    /// state.
    held: BTreeMap<String, String>,
    /// Containers of the projects removed by hand, until brought up again.
    removed: BTreeSet<String>,
    /// Containers of no project: their image and state.
    lone: BTreeMap<String, (String, String)>,
    /// Networks made here.
    networks: BTreeMap<String, NewNetwork>,
    /// Volumes of no project.
    volumes: BTreeSet<String>,
    /// Images removed in the demo, by ID.
    no_images: BTreeSet<String>,
    enabled: bool,
    location: Location,
    /// The pool it is on, if it is on one.
    pool: Option<String>,
    /// Whether the array is started: Docker runs with it.
    array: bool,
    projects: BTreeMap<String, Project>,
    /// Whether newer images are looked for, when last, and those there are.
    look: bool,
    looked: u64,
    newer: BTreeSet<String>,
    registries: Vec<RegistryInfo>,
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
            env: String::new(),
            autostart,
            up,
            missing: Vec::new(),
        };
        DemoDocker(Mutex::new(State {
            held: BTreeMap::new(),
            removed: BTreeSet::new(),
            lone: BTreeMap::from([(
                "hello".into(),
                ("hello-world:latest".into(), "exited".into()),
            )]),
            networks: BTreeMap::new(),
            volumes: BTreeSet::from(["old_data".into()]),
            no_images: BTreeSet::new(),
            enabled: true,
            location: Location::Auto,
            pool: None,
            array: true,
            look: true,
            looked: paritasd::record::now() - 5 * 3600,
            newer: BTreeSet::from(["jellyfin/jellyfin:10.10".into()]),
            registries: vec![RegistryInfo {
                address: "registry.example.com".into(),
                user: "nas".into(),
                ..RegistryInfo::default()
            }],
            projects: BTreeMap::from([
                ("media".into(), project(MEDIA, true, true)),
                ("tools".into(), project(TOOLS, false, false)),
            ]),
        }))
    }
}

/// What each service of a Compose file mounts: named volumes (`media_transcodes`,
/// as Compose names them for project `project`) and host folders.
fn mounts(project: &str, compose: &str) -> BTreeMap<String, Vec<String>> {
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut service = None;
    let mut inside = false;
    for line in compose.lines() {
        if !line.starts_with(' ') {
            inside = line.trim_end() == "services:";
            continue;
        }
        let trimmed = line.trim();
        if inside && line.starts_with("  ") && !line.starts_with("   ") && trimmed.ends_with(':') {
            service = Some(trimmed.trim_end_matches(':').to_string());
        } else if let (true, Some(svc), Some(item)) = (inside, &service, trimmed.strip_prefix("- "))
        {
            let Some((source, _)) = item.trim_matches('"').split_once(':') else {
                continue;
            };
            if source.starts_with(|c: char| c.is_ascii_digit()) {
                continue;
            }
            let source = if let Some(rel) = source.strip_prefix("./") {
                format!("/mnt/disk2/appdata/{project}/{rel}")
            } else if source.starts_with('/') {
                source.to_string()
            } else {
                format!("{project}_{source}")
            };
            found.entry(svc.clone()).or_default().push(source);
        }
    }
    found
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
            } else if let Some(port) = trimmed
                .strip_prefix("- ")
                .map(|p| p.trim_matches('"'))
                .filter(|p| p.contains(':'))
            {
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
            _ if s.pool.is_some() => None,
            Location::Auto => Some(AUTO_SLOT),
            Location::Disk(slot) => Some(slot),
            Location::Stick | Location::Cache => None,
        };
        let disk_root = Some(match slot {
            Some(d) => format!("/mnt/disk{}", d + 1),
            None if s.pool.is_some() => {
                format!("/mnt/pools/{}", s.pool.as_deref().unwrap_or_default())
            }
            None if s.location == Location::Cache => "/mnt/cache".to_string(),
            None => paritasd::docker::STICK_MOUNT.to_string(),
        });
        DockerInfo {
            registries: s.registries.clone(),
            graphics: true,
            rocm: false,
            unavailable: None,
            enabled: s.enabled,
            location: match &s.pool {
                Some(pool) => format!("{}{pool}", paritasd::pools::WORD),
                None => s.location.value(),
            },
            disk: slot
                .map(|d| paritasd::names::member_name(paritasd::docker::Member::Data(d)))
                .or(s.pool.as_ref().map(|p| format!("the pool {p}"))),
            data_dir: disk_root.as_ref().filter(|_| running).map(|r| {
                if slot.is_some() || s.pool.is_some() || s.location == Location::Cache {
                    format!("{r}/{}", paritasd::docker::DATA_DIR)
                } else {
                    format!("{r}/docker")
                }
            }),
            running,
            timezone: Some("Europe/Amsterdam".into()),
            version: running.then(|| "26.1.5".into()),
            error: None,
            updates: paritasd::docker::UpdatesInfo {
                on: s.look,
                asked: s.looked,
                newer: s.newer.iter().cloned().collect(),
                unknown: BTreeMap::new(),
            },
            projects: s
                .projects
                .iter()
                .map(|(name, p)| ProjectInfo {
                    variables: paritasd::docker::variables(&p.env),
                    newer: services(&p.compose)
                        .into_iter()
                        .map(|(_, image, _)| image)
                        .filter(|i| p.up && s.newer.contains(i))
                        .collect(),
                    name: name.clone(),
                    autostart: p.autostart,
                    folder: disk_root
                        .as_ref()
                        .filter(|_| running)
                        .map(|r| format!("{r}/appdata/{name}")),
                    containers: Self::listed(&s)
                        .into_iter()
                        .filter(|c| c.stack.as_deref() == Some(name))
                        .map(|c| Container {
                            id: c.id,
                            service: c.service.unwrap_or_default(),
                            name: c.name,
                            image: c.image,
                            state: c.state,
                            status: c.status,
                            ports: c.ports,
                        })
                        .collect(),
                    busy: None,
                    progress: None,
                    missing_shares: p.missing.clone(),
                    error: (!p.missing.is_empty())
                        .then(|| format!("up: {}", paritasd::docker::no_such_shares(&p.missing))),
                })
                .collect(),
        }
    }

    /// Adds or changes a registry; the password `wrong` is refused.
    pub fn set_registry(&self, new: &NewRegistry) -> Result<String, String> {
        let address = paritasd::docker_registries::address(&new.address)?;
        let mut s = self.0.lock().unwrap();
        let found = s.registries.iter().position(|r| r.address == address);
        let mut r = found.map_or_else(RegistryInfo::default, |i| s.registries[i].clone());
        let password = new.password.as_deref().unwrap_or_default();
        if let Some(user) = &new.user {
            if !user.is_empty() && password.is_empty() && *user != r.user {
                return Err(format!("give the password, or an access token, of {user}"));
            }
            r.user = user.clone();
        }
        if password == "wrong" {
            return Err(format!(
                "{address}: it does not take that user and password"
            ));
        }
        r.address = address.clone();
        r.insecure = new.insecure.unwrap_or(r.insecure);
        r.mirror = new.mirror.unwrap_or(r.mirror);
        r.own_ca = new.ca.as_ref().map_or(r.own_ca, |c| !c.trim().is_empty());
        let done = match found {
            Some(i) => {
                s.registries[i] = r.clone();
                "changed"
            }
            None => {
                s.registries.push(r.clone());
                "added"
            }
        };
        s.registries.sort_by(|a, b| a.address.cmp(&b.address));
        Ok(if r.user.is_empty() {
            format!("{address} {done}: its images are named {address}/…")
        } else {
            format!("{address} {done}: logged in as {}", r.user)
        })
    }

    /// Forgets a registry.
    pub fn remove_registry(&self, address: &str) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        let before = s.registries.len();
        s.registries.retain(|r| r.address != address);
        if s.registries.len() == before {
            return Err(format!("there is no registry {address} here"));
        }
        Ok(format!("{address} removed, with its login"))
    }

    /// Looks for newer images.
    pub fn look(&self) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        if !Self::running(&s) {
            return Err("Docker is not running: it runs while the array is started".into());
        }
        s.looked = paritasd::record::now();
        Ok(match s.newer.len() {
            0 => "no newer images".into(),
            1 => "1 image has a newer one".into(),
            n => format!("{n} images have a newer one"),
        })
    }

    pub fn env(&self, name: &str) -> Result<String, String> {
        let s = self.0.lock().unwrap();
        s.projects
            .get(name)
            .map(|p| p.env.clone())
            .ok_or_else(|| format!("there is no project {name}"))
    }

    pub fn set(
        &self,
        enabled: Option<bool>,
        disk: Option<String>,
        look: Option<bool>,
    ) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        s.look = look.unwrap_or(s.look);
        if let Some(words) = disk {
            s.pool = words.strip_prefix(paritasd::pools::WORD).map(str::to_owned);
            if s.pool.is_none() {
                match Location::parse(&words)? {
                    Location::Disk(slot) if slot >= 4 => {
                        return Err(format!("{words} is not in the array"));
                    }
                    location => s.location = location,
                }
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
        env: Option<&str>,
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
            env: String::new(),
            autostart: true,
            up: false,
            missing: Vec::new(),
        });
        p.compose = compose.into();
        if let Some(env) = env {
            p.env = env.into();
        }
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

    /// Stops project `name` if it names shares that are not among `there`.
    pub fn check_shares(&self, name: &str, there: &BTreeSet<String>) {
        let mut s = self.0.lock().unwrap();
        let Some(p) = s.projects.get_mut(name) else {
            return;
        };
        let missing: BTreeSet<String> = mounts(name, &p.compose)
            .into_values()
            .flatten()
            .filter_map(|m| Some(m.strip_prefix("/mnt/user/")?.split('/').next()?.to_string()))
            .filter(|share| p.up && !there.contains(share))
            .collect();
        p.up &= missing.is_empty();
        p.missing = missing.into_iter().collect();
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
        if action == "update" {
            let used = services(&p.compose).into_iter().map(|(_, image, _)| image);
            let used: Vec<String> = used.collect();
            s.newer.retain(|i| !used.contains(i));
        }
        let prefix = format!("{name}-");
        s.held.retain(|c, _| !c.starts_with(&prefix));
        s.removed.retain(|c| !c.starts_with(&prefix));
        Ok(format!("{name}: {action} started"))
    }

    /// Every container, as `docker ps -a` would list them.
    fn listed(s: &State) -> Vec<ContainerInfo> {
        let mut found = Vec::new();
        if !Self::running(s) {
            return found;
        }
        for (project, p) in s.projects.iter().filter(|(_, p)| p.up) {
            let mounts = mounts(project, &p.compose);
            for (service, image, ports) in services(&p.compose) {
                let name = format!("{project}-{service}-1");
                if s.removed.contains(&name) {
                    continue;
                }
                let state = s.held.get(&name).cloned().unwrap_or("running".into());
                found.push(ContainerInfo {
                    id: demo_id(&name),
                    status: status_words(&state),
                    ports: if state == "exited" {
                        String::new()
                    } else {
                        ports
                    },
                    state,
                    image,
                    created: "2026-12-21 06:00:00 +0000 UTC".into(),
                    stack: Some(project.clone()),
                    networks: vec![format!("{project}_default")],
                    mounts: mounts.get(&service).cloned().unwrap_or_default(),
                    service: Some(service),
                    name,
                });
            }
        }
        for (name, (image, state)) in &s.lone {
            found.push(ContainerInfo {
                id: demo_id(name),
                name: name.clone(),
                image: image.clone(),
                state: state.clone(),
                status: status_words(state),
                created: "2026-12-19 18:30:00 +0000 UTC".into(),
                networks: vec!["bridge".into()],
                ..ContainerInfo::default()
            });
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        found
    }

    fn need_running(s: &State) -> Result<(), String> {
        if Self::running(s) {
            Ok(())
        } else if s.enabled {
            Err("Docker is not running: it runs while the array is started".into())
        } else {
            Err("Docker is off: turn it on first (paritas docker enable)".into())
        }
    }

    /// Every container, network and volume.
    pub fn objects(&self) -> Result<DockerObjects, String> {
        let s = self.0.lock().unwrap();
        Self::need_running(&s)?;
        let containers = Self::listed(&s);
        let on = |net: &str| -> Vec<String> {
            containers
                .iter()
                .filter(|c| c.networks.iter().any(|n| n == net))
                .map(|c| c.name.clone())
                .collect()
        };
        let mut networks: Vec<NetworkInfo> = BUILTIN_NETWORKS
            .iter()
            .map(|n| NetworkInfo {
                id: demo_id(n),
                name: n.to_string(),
                driver: if *n == "none" {
                    "null".into()
                } else {
                    n.to_string()
                },
                scope: "local".into(),
                subnets: if *n == "bridge" {
                    vec!["172.17.0.0/16".into()]
                } else {
                    Vec::new()
                },
                gateways: if *n == "bridge" {
                    vec!["172.17.0.1".into()]
                } else {
                    Vec::new()
                },
                builtin: true,
                containers: on(n),
                ..NetworkInfo::default()
            })
            .collect();
        for (i, (project, _)) in s.projects.iter().filter(|(_, p)| p.up).enumerate() {
            let name = format!("{project}_default");
            networks.push(NetworkInfo {
                id: demo_id(&name),
                driver: "bridge".into(),
                scope: "local".into(),
                subnets: vec![format!("172.{}.0.0/16", 18 + i)],
                gateways: vec![format!("172.{}.0.1", 18 + i)],
                stack: Some(project.clone()),
                containers: on(&name),
                created: "2026-12-21T06:00:00Z".into(),
                name,
                ..NetworkInfo::default()
            });
        }
        for (name, n) in &s.networks {
            networks.push(NetworkInfo {
                id: demo_id(name),
                name: name.clone(),
                driver: if n.driver.is_empty() {
                    "bridge".into()
                } else {
                    n.driver.clone()
                },
                scope: "local".into(),
                subnets: n.subnet.iter().cloned().collect(),
                gateways: n.gateway.iter().cloned().collect(),
                internal: n.internal,
                parent: n.parent.clone(),
                containers: on(name),
                created: "2026-12-21T08:00:00Z".into(),
                ..NetworkInfo::default()
            });
        }
        for n in &mut networks {
            let base = n.gateways.first().and_then(|g| g.rsplit_once('.'));
            let base = base.map(|(b, _)| b.to_string());
            n.attached = containers
                .iter()
                .filter(|c| c.state == "running" && c.networks.contains(&n.name))
                .enumerate()
                .map(|(i, c)| Attached {
                    name: c.name.clone(),
                    address: base
                        .as_ref()
                        .map_or(String::new(), |b| format!("{b}.{}", i + 2)),
                })
                .collect();
        }
        networks.sort_by(|a, b| a.name.cmp(&b.name));
        let mut volumes: Vec<VolumeInfo> = Vec::new();
        let mut add = |name: String, stack: Option<String>| {
            if volumes.iter().any(|v| v.name == name) {
                return;
            }
            volumes.push(VolumeInfo {
                mountpoint: format!("/mnt/disk2/.paritas/docker/volumes/{name}/_data"),
                driver: "local".into(),
                containers: containers
                    .iter()
                    .filter(|c| c.mounts.contains(&name))
                    .map(|c| c.name.clone())
                    .collect(),
                created: "2026-12-20T12:00:00Z".into(),
                name,
                stack,
            });
        };
        for (project, p) in &s.projects {
            for list in mounts(project, &p.compose).into_values() {
                for m in list.into_iter().filter(|m| !m.starts_with('/')) {
                    add(m, Some(project.clone()));
                }
            }
        }
        for v in &s.volumes {
            add(v.clone(), None);
        }
        volumes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(DockerObjects {
            containers,
            networks,
            volumes,
        })
    }

    /// A container in detail.
    pub fn detail(&self, name: &str) -> Result<ContainerDetail, String> {
        check_object_name(name)?;
        let objects = self.objects()?;
        let (i, c) = objects
            .containers
            .iter()
            .enumerate()
            .find(|(_, c)| c.name == name || c.id == name)
            .ok_or_else(|| format!("Error: No such container: {name}"))?;
        let mut labels = BTreeMap::new();
        if let (Some(stack), Some(service)) = (&c.stack, &c.service) {
            labels.insert("com.docker.compose.project".into(), stack.clone());
            labels.insert("com.docker.compose.service".into(), service.clone());
        }
        let ports = c
            .ports
            .split(',')
            .filter_map(|p| p.trim().split_once("->"))
            .map(|(host, inner)| PortLink {
                container: inner.into(),
                host: Some(host.into()),
            })
            .collect();
        Ok(ContainerDetail {
            id: format!("{}{}", c.id, "0".repeat(52)),
            name: c.name.clone(),
            image: c.image.clone(),
            created: "2026-12-21T06:00:00Z".into(),
            started: Some("2026-12-21T06:00:02Z".into()),
            finished: (c.state == "exited").then(|| "2026-12-21T07:15:00Z".into()),
            exit_code: (c.state == "exited").then_some(0),
            health: None,
            state: c.state.clone(),
            restart_policy: if c.stack.is_some() {
                "unless-stopped"
            } else {
                "no"
            }
            .into(),
            restart_count: 0,
            command: "/init".into(),
            env: vec![
                "TZ=Etc/UTC".into(),
                "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".into(),
            ],
            ports,
            mounts: c
                .mounts
                .iter()
                .map(|m| MountInfo {
                    kind: if m.starts_with('/') { "bind" } else { "volume" }.into(),
                    source: m.clone(),
                    destination: if m.starts_with('/') {
                        "/media".into()
                    } else {
                        "/cache".into()
                    },
                    read_only: m.starts_with("/mnt/user"),
                })
                .collect(),
            networks: c
                .networks
                .iter()
                .map(|n| NetworkLink {
                    name: n.clone(),
                    address: if c.state == "running" {
                        format!("172.18.0.{}", i + 2)
                    } else {
                        String::new()
                    },
                    gateway: "172.18.0.1".into(),
                })
                .collect(),
            stack: c.stack.clone(),
            labels,
        })
    }

    /// Does `action` to a container.
    pub fn container_action(&self, name: &str, action: &str) -> Result<String, String> {
        check_object_name(name)?;
        if !CONTAINER_ACTIONS.contains(&action) {
            return Err(format!(
                "{action}: not one of {}",
                CONTAINER_ACTIONS.join(", ")
            ));
        }
        let mut s = self.0.lock().unwrap();
        Self::need_running(&s)?;
        let found = Self::listed(&s)
            .into_iter()
            .find(|c| c.name == name || c.id == name)
            .ok_or_else(|| format!("Error: No such container: {name}"))?;
        let state = found.state.as_str();
        let new = match action {
            "start" | "restart" if state == "paused" => {
                return Err(format!("{name} is paused: resume it first"));
            }
            "start" | "restart" | "unpause" => "running",
            "stop" | "kill" => "exited",
            "pause" if state != "running" => return Err(format!("{name} is not running")),
            "pause" => "paused",
            _ => "removed",
        };
        let name = found.name;
        if let Some(lone) = s.lone.get_mut(&name) {
            if new == "removed" {
                s.lone.remove(&name);
            } else {
                lone.1 = new.into();
            }
        } else if new == "removed" {
            s.held.remove(&name);
            s.removed.insert(name.clone());
        } else if new == "running" {
            s.held.remove(&name);
        } else {
            s.held.insert(name.clone(), new.into());
        }
        let done = match action {
            "start" => "started",
            "stop" => "stopped",
            "restart" => "restarted",
            "kill" => "killed",
            "pause" => "paused",
            "unpause" => "resumed",
            _ => "removed",
        };
        Ok(format!("{name} {done}"))
    }

    /// A container's log.
    pub fn container_logs(&self, name: &str, lines: u32) -> Result<String, String> {
        let c = self.detail(name)?;
        let mut out = String::new();
        for i in 0..lines.min(5) {
            out.push_str(&format!(
                "2026-12-21T06:0{i}:00.000000000Z [{}] step {i}: ready\n",
                c.image
            ));
        }
        Ok(out)
    }

    /// Makes a network.
    pub fn create_network(&self, n: &NewNetwork) -> Result<String, String> {
        check_object_name(&n.name)?;
        let driver = if n.driver.is_empty() {
            "bridge"
        } else {
            n.driver.as_str()
        };
        if !NETWORK_DRIVERS.contains(&driver) {
            return Err(format!(
                "{driver}: not one of {}",
                NETWORK_DRIVERS.join(", ")
            ));
        }
        if driver != "bridge" && n.subnet.as_deref().unwrap_or("").trim().is_empty() {
            return Err(format!(
                "a {driver} network needs its subnet: the one of the host's network"
            ));
        }
        let objects = self.objects()?;
        if objects.networks.iter().any(|x| x.name == n.name) {
            return Err(format!(
                "the network {} was not made: network with name {} already exists",
                n.name, n.name
            ));
        }
        let mut n = n.clone();
        if n.subnet.as_deref().unwrap_or("").trim().is_empty() {
            n.subnet = Some("172.30.0.0/16".into());
            n.gateway = Some("172.30.0.1".into());
        }
        if let (Some(p), Some(id)) = (&n.parent, n.vlan) {
            n.parent = Some(format!("{p}.{id}"));
        }
        let name = n.name.clone();
        self.0.lock().unwrap().networks.insert(name.clone(), n);
        Ok(format!("network {name} made"))
    }

    /// Removes a network.
    pub fn remove_network(&self, name: &str) -> Result<String, String> {
        check_object_name(name)?;
        if BUILTIN_NETWORKS.contains(&name) {
            return Err(format!("{name} is one of Docker's own networks: it stays"));
        }
        let objects = self.objects()?;
        let n = objects
            .networks
            .iter()
            .find(|n| n.name == name)
            .ok_or_else(|| {
                format!("the network {name} was not removed: network {name} not found")
            })?;
        if !n.containers.is_empty() {
            return Err(format!(
                "the network {name} was not removed: it has active endpoints ({})",
                n.containers.join(", ")
            ));
        }
        if n.stack.is_some() {
            return Err(format!(
                "the network {name} was not removed: its stack is up; stop the stack instead"
            ));
        }
        self.0.lock().unwrap().networks.remove(name);
        Ok(format!("network {name} removed"))
    }

    /// Makes a volume.
    pub fn create_volume(&self, name: &str) -> Result<String, String> {
        check_object_name(name)?;
        Self::need_running(&self.0.lock().unwrap())?;
        self.0.lock().unwrap().volumes.insert(name.into());
        Ok(format!("volume {name} made"))
    }

    /// The images: those of every stack, of the containers by themselves,
    /// and what updates and trials left.
    pub fn images(&self) -> Result<DockerImages, String> {
        let s = self.0.lock().unwrap();
        Self::need_running(&s)?;
        const MB: u64 = 1_000_000;
        let containers = Self::listed(&s);
        let mut names: BTreeSet<String> = s
            .projects
            .values()
            .flat_map(|p| services(&p.compose))
            .map(|(_, image, _)| image)
            .collect();
        names.extend(containers.iter().map(|c| c.image.clone()));
        names.insert("postgres:16".into());
        let mut images: Vec<ImageInfo> = names
            .into_iter()
            .map(|name| {
                let used = containers.iter().filter(|c| c.image == name);
                let bytes = if name.starts_with("hello") {
                    13_000
                } else {
                    (120 + name.len() as u64 * 37) * MB
                };
                ImageInfo {
                    id: demo_id(&format!("image {name}")),
                    containers: used.map(|c| c.name.clone()).collect(),
                    bytes,
                    own_bytes: bytes - bytes / 5,
                    created: 1_796_000_000,
                    tags: vec![name],
                    was: None,
                }
            })
            .collect();
        for (n, was) in [(1, "jellyfin/jellyfin"), (2, "jellyfin/jellyfin")] {
            images.push(ImageInfo {
                id: demo_id(&format!("old {n} {was}")),
                was: Some(was.into()),
                bytes: 1_240 * MB,
                own_bytes: 1_010 * MB,
                created: 1_796_000_000 - n * 30 * 86_400,
                ..ImageInfo::default()
            });
        }
        images.retain(|i| !i.containers.is_empty() || !s.no_images.contains(&i.id));
        let unused = images.iter().filter(|i| i.containers.is_empty());
        Ok(DockerImages {
            unused_bytes: unused.map(|i| i.own_bytes).sum(),
            bytes: images.iter().map(|i| i.own_bytes).sum::<u64>() + 230 * MB,
            images,
        })
    }

    /// Removes an image no container was made from.
    pub fn remove_image(&self, id: &str) -> Result<String, String> {
        let all = self.images()?.images;
        let i = all
            .iter()
            .find(|i| i.id == id)
            .ok_or_else(|| format!("there is no image {id}"))?;
        let name = i.tags.first().unwrap_or(&i.id);
        if !i.containers.is_empty() {
            return Err(format!(
                "{name} is used by {}: remove that first",
                paritasd::names::list(&i.containers)
            ));
        }
        self.0.lock().unwrap().no_images.insert(id.into());
        Ok(format!("{name} removed"))
    }

    /// Removes those no container uses: without a name, or `all`.
    pub fn prune_images(&self, all: bool) -> Result<String, String> {
        let unused: Vec<ImageInfo> = self
            .images()?
            .images
            .into_iter()
            .filter(|i| i.containers.is_empty() && (all || i.tags.is_empty()))
            .collect();
        if unused.is_empty() {
            return Ok("there was nothing to remove".into());
        }
        let bytes = unused.iter().map(|i| i.own_bytes).sum();
        let mut s = self.0.lock().unwrap();
        s.no_images.extend(unused.into_iter().map(|i| i.id));
        Ok(format!(
            "unused images removed: {} given back",
            paritasd::notify::human_bytes(bytes)
        ))
    }

    /// Removes a volume no container uses.
    pub fn remove_volume(&self, name: &str) -> Result<String, String> {
        check_object_name(name)?;
        let objects = self.objects()?;
        let v = objects
            .volumes
            .iter()
            .find(|v| v.name == name)
            .ok_or_else(|| format!("the volume {name} was not removed: no such volume"))?;
        if !v.containers.is_empty() {
            return Err(format!(
                "the volume {name} was not removed: volume is in use - [{}]",
                v.containers.join(", ")
            ));
        }
        if v.stack.is_some() {
            return Err(format!(
                "the volume {name} was not removed: the demo keeps its stacks' volumes"
            ));
        }
        self.0.lock().unwrap().volumes.remove(name);
        Ok(format!("volume {name} removed, with its files"))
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

/// A made-up container or network ID, from its name.
fn demo_id(name: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in name.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
    }
    format!("{h:012x}").chars().take(12).collect()
}

fn status_words(state: &str) -> String {
    match state {
        "running" => "Up 3 hours".into(),
        "paused" => "Up 3 hours (Paused)".into(),
        _ => "Exited (0) 2 minutes ago".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_objects_follow_actions() {
        let d = DemoDocker::default();
        let o = d.objects().unwrap();
        let names: Vec<&str> = o.containers.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["hello", "media-jellyfin-1"]);
        let jelly = &o.containers[1];
        assert_eq!(jelly.mounts[1], "media_transcodes");
        let v = o
            .volumes
            .iter()
            .find(|v| v.name == "media_transcodes")
            .unwrap();
        assert_eq!(v.containers, ["media-jellyfin-1"]);
        assert!(d.remove_volume("media_transcodes").is_err(), "in use");
        assert!(d.remove_volume("old_data").is_ok());
        assert!(
            o.networks
                .iter()
                .any(|n| n.name == "media_default" && n.containers.len() == 1)
        );
        assert!(d.remove_network("bridge").is_err());
        assert!(d.remove_network("media_default").is_err());
        d.container_action("media-jellyfin-1", "stop").unwrap();
        assert_eq!(d.info().projects[0].containers[0].state, "exited");
        assert!(d.container_action("media-jellyfin-1", "pause").is_err());
        d.container_action("media-jellyfin-1", "remove").unwrap();
        assert!(d.info().projects[0].containers.is_empty());
        d.act("media", "up").unwrap();
        assert_eq!(d.info().projects[0].containers[0].state, "running");
        assert!(d.container_action("--all", "stop").is_err());
        assert!(
            d.detail("media-jellyfin-1").unwrap().ports[0]
                .host
                .is_some()
        );
        d.create_network(&NewNetwork {
            name: "lan".into(),
            ..NewNetwork::default()
        })
        .unwrap();
        assert!(
            d.create_network(&NewNetwork {
                name: "lan".into(),
                ..NewNetwork::default()
            })
            .is_err()
        );
        assert!(
            d.create_network(&NewNetwork {
                name: "mv".into(),
                driver: "macvlan".into(),
                ..NewNetwork::default()
            })
            .is_err()
        );
        assert!(d.remove_network("lan").is_ok());
        d.create_volume("new").unwrap();
        assert!(d.objects().unwrap().volumes.iter().any(|v| v.name == "new"));
    }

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
        assert!(d.save("x", "nope", None, None).is_err());
        assert!(
            d.save("web", "services:\n  app:\n    image: nginx\n", None, None)
                .unwrap()
                .contains("bringing it up")
        );
        assert!(d.remove("web").is_ok());
    }
}
