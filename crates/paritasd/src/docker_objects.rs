//! Docker's own objects, beside the Compose projects (stacks) of
//! [`crate::docker`]: every container, network and volume, what is done to
//! each, and a container's details and logs. The web page's Containers,
//! Networks and Volumes pages show them, as Portainer's do.
//!
//! Each is named by the user's words only after [`check_object_name`],
//! so nothing given reaches `docker` as an option.

use crate::docker::Docker;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::IpAddr;

/// What can be done to a container.
pub const CONTAINER_ACTIONS: [&str; 7] = [
    "start", "stop", "restart", "kill", "pause", "unpause", "remove",
];

/// The networks every engine has, which cannot be removed.
pub const BUILTIN_NETWORKS: [&str; 3] = ["bridge", "host", "none"];

/// The drivers a network can be made with here.
pub const NETWORK_DRIVERS: [&str; 3] = ["bridge", "macvlan", "ipvlan"];

/// The Compose project (stack) label Docker objects carry.
const STACK_LABEL: &str = "com.docker.compose.project";

/// A container, as the Containers page lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerInfo {
    /// Its ID, shortened to 12 characters as Docker shows it.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its image.
    pub image: String,
    /// `running`, `exited`, `restarting`, `created`, `paused`…
    pub state: String,
    /// Docker's words: `Up 2 hours (healthy)`, `Exited (0) 5 minutes ago`.
    pub status: String,
    /// When it was made: `2026-12-21 10:00:00 +0000 UTC`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created: String,
    /// The ports it publishes: `0.0.0.0:8080->80/tcp`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ports: String,
    /// The stack (Compose project) it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    /// Its service in that stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// The networks it is on.
    #[serde(default)]
    pub networks: Vec<String>,
    /// The volumes (by name) and folders (by path) mounted in it.
    #[serde(default)]
    pub mounts: Vec<String>,
}

/// A running container on a network.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attached {
    /// The container.
    pub name: String,
    /// Its address there, without the prefix length; empty on `host`,
    /// where it has the server's own.
    pub address: String,
}

/// A network.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkInfo {
    /// Its ID, shortened to 12 characters.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its driver: `bridge`, `host`, `macvlan`…
    pub driver: String,
    /// `local` or `swarm`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub scope: String,
    /// Its subnets.
    #[serde(default)]
    pub subnets: Vec<String>,
    /// Its gateways.
    #[serde(default)]
    pub gateways: Vec<String>,
    /// Whether it is cut off from outside.
    #[serde(default)]
    pub internal: bool,
    /// One of the engine's own ([`BUILTIN_NETWORKS`]): not removable.
    #[serde(default)]
    pub builtin: bool,
    /// The stack that made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    /// The containers on it.
    #[serde(default)]
    pub containers: Vec<String>,
    /// The running ones among them, with their addresses.
    #[serde(default)]
    pub attached: Vec<Attached>,
    /// For `macvlan` and `ipvlan`: the server's interface it uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// When it was made.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created: String,
}

/// A volume.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeInfo {
    /// Its name.
    pub name: String,
    /// Its driver, `local`.
    pub driver: String,
    /// Where its files are.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mountpoint: String,
    /// The stack that made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
    /// The containers using it, running or not.
    #[serde(default)]
    pub containers: Vec<String>,
    /// When it was made.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub created: String,
}

/// Every container, network and volume.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerObjects {
    /// The containers, by name.
    pub containers: Vec<ContainerInfo>,
    /// The networks, by name.
    pub networks: Vec<NetworkInfo>,
    /// The volumes, by name.
    pub volumes: Vec<VolumeInfo>,
}

/// A port a container publishes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortLink {
    /// The container's port and protocol: `80/tcp`.
    pub container: String,
    /// The host's address and port, if published: `0.0.0.0:8080`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

/// A mount in a container.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MountInfo {
    /// `volume`, `bind` or `tmpfs`.
    pub kind: String,
    /// The volume's name, or the host's folder.
    pub source: String,
    /// Where it is in the container.
    pub destination: String,
    /// Whether the container can only read it.
    pub read_only: bool,
}

/// A container's place on a network.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkLink {
    /// The network.
    pub name: String,
    /// The container's address on it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
    /// The network's gateway.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gateway: String,
}

/// A container in detail, from `docker container inspect`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerDetail {
    /// Its full ID.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Its image, as asked for.
    pub image: String,
    /// When it was made (RFC 3339).
    pub created: String,
    /// `running`, `exited`…
    pub state: String,
    /// When it last started, if it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
    /// When it last stopped, if it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<String>,
    /// How it last ended, once stopped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    /// Its health check's verdict, if it has one: `healthy`…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub health: Option<String>,
    /// Its restart policy: `no`, `always`, `unless-stopped`, `on-failure`.
    pub restart_policy: String,
    /// How often Docker has restarted it.
    pub restart_count: u64,
    /// What it runs.
    pub command: String,
    /// Its environment, `NAME=value`.
    pub env: Vec<String>,
    /// Its ports.
    pub ports: Vec<PortLink>,
    /// Its mounts.
    pub mounts: Vec<MountInfo>,
    /// Its networks.
    pub networks: Vec<NetworkLink>,
    /// Its labels.
    pub labels: BTreeMap<String, String>,
    /// The stack it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack: Option<String>,
}

/// A network to make.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewNetwork {
    /// Its name.
    pub name: String,
    /// Its driver ([`NETWORK_DRIVERS`]); `bridge` if empty.
    #[serde(default)]
    pub driver: String,
    /// For `macvlan` and `ipvlan`: the host's network interface it uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// For those too: the VLAN on that interface its traffic is tagged for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vlan: Option<u16>,
    /// Its subnet, `172.30.0.0/16`; Docker picks one if `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subnet: Option<String>,
    /// Its gateway, in the subnet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,
    /// The addresses given to containers, a part of the subnet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip_range: Option<String>,
    /// Cut off from outside.
    #[serde(default)]
    pub internal: bool,
}

/// Checks a container's, network's or volume's name (or a container's ID):
/// what Docker takes, a letter or digit then letters, digits, `_`, `.` and
/// `-`, up to 128 characters.
pub fn check_object_name(name: &str) -> Result<(), String> {
    let ok = name.len() <= 128
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{name:?} is not a name Docker takes: a letter or digit, then letters, \
             digits, _, . and -"
        ))
    }
}

/// `a/b` with `a` an address and `b` a prefix length that fits it.
fn check_subnet(words: &str, what: &str) -> Result<(), String> {
    let bad = || format!("{what} {words:?} is not an address range such as 172.30.0.0/16");
    let (address, prefix) = words.split_once('/').ok_or_else(bad)?;
    let address: IpAddr = address.parse().map_err(|_| bad())?;
    let prefix: u8 = prefix.parse().map_err(|_| bad())?;
    let most = if address.is_ipv4() { 32 } else { 128 };
    if prefix > most {
        return Err(bad());
    }
    Ok(())
}

/// The value of `key` in Docker's `a=b,c=d` labels.
fn label(labels: &str, key: &str) -> Option<String> {
    labels
        .split(',')
        .find_map(|kv| kv.strip_prefix(key)?.strip_prefix('='))
        .map(str::to_string)
}

fn split_list(words: &str) -> Vec<String> {
    words
        .split(',')
        .map(str::trim)
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

fn short_id(id: &str) -> String {
    id.trim_start_matches("sha256:").chars().take(12).collect()
}

/// Every container, from `docker ps -a --no-trunc --format json` (one JSON
/// object a line), by name.
pub fn parse_containers(text: &str) -> Vec<ContainerInfo> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Line {
        #[serde(default, rename = "ID")]
        id: String,
        #[serde(default)]
        names: String,
        #[serde(default)]
        image: String,
        #[serde(default)]
        state: String,
        #[serde(default)]
        status: String,
        #[serde(default)]
        created_at: String,
        #[serde(default)]
        ports: String,
        #[serde(default)]
        labels: String,
        #[serde(default)]
        networks: String,
        #[serde(default)]
        mounts: String,
    }
    let mut found: Vec<ContainerInfo> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Line>(l).ok())
        .map(|l| ContainerInfo {
            id: short_id(&l.id),
            stack: label(&l.labels, STACK_LABEL),
            service: label(&l.labels, "com.docker.compose.service"),
            name: l.names,
            image: l.image,
            state: l.state,
            status: l.status,
            created: l.created_at,
            ports: l.ports,
            networks: split_list(&l.networks),
            mounts: split_list(&l.mounts),
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}

fn stack_of(v: &Value) -> Option<String> {
    v["Labels"][STACK_LABEL].as_str().map(str::to_string)
}

/// The networks, from `docker network inspect` (a JSON array), with the
/// containers on each from `containers`.
pub fn parse_networks(text_: &str, containers: &[ContainerInfo]) -> Vec<NetworkInfo> {
    let list: Vec<Value> = serde_json::from_str(text_).unwrap_or_default();
    let mut found: Vec<NetworkInfo> = list
        .iter()
        .map(|n| {
            let name = text(&n["Name"]);
            let configs = n["IPAM"]["Config"].as_array().cloned().unwrap_or_default();
            let pick = |key: &str| {
                configs
                    .iter()
                    .filter_map(|c| c[key].as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            };
            let mut attached: Vec<Attached> = n["Containers"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
                .map(|c| Attached {
                    name: text(&c["Name"]),
                    address: [&c["IPv4Address"], &c["IPv6Address"]]
                        .into_iter()
                        .filter_map(|a| a.as_str()?.split('/').next())
                        .find(|a| !a.is_empty())
                        .unwrap_or_default()
                        .to_string(),
                })
                .filter(|a| !a.name.is_empty())
                .collect();
            attached.sort_by(|a, b| a.name.cmp(&b.name));
            NetworkInfo {
                attached,
                parent: n["Options"]["parent"].as_str().map(str::to_string),
                id: short_id(&text(&n["Id"])),
                driver: text(&n["Driver"]),
                scope: text(&n["Scope"]),
                subnets: pick("Subnet"),
                gateways: pick("Gateway"),
                internal: n["Internal"].as_bool().unwrap_or(false),
                builtin: BUILTIN_NETWORKS.contains(&name.as_str()),
                stack: stack_of(n),
                containers: containers
                    .iter()
                    .filter(|c| c.networks.contains(&name))
                    .map(|c| c.name.clone())
                    .collect(),
                created: text(&n["Created"]),
                name,
            }
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// The volumes, from `docker volume inspect` (a JSON array), with the
/// containers using each from `containers`.
pub fn parse_volumes(text_: &str, containers: &[ContainerInfo]) -> Vec<VolumeInfo> {
    let list: Vec<Value> = serde_json::from_str(text_).unwrap_or_default();
    let mut found: Vec<VolumeInfo> = list
        .iter()
        .map(|v| {
            let name = text(&v["Name"]);
            VolumeInfo {
                driver: text(&v["Driver"]),
                mountpoint: text(&v["Mountpoint"]),
                stack: stack_of(v),
                containers: containers
                    .iter()
                    .filter(|c| c.mounts.contains(&name))
                    .map(|c| c.name.clone())
                    .collect(),
                created: text(&v["CreatedAt"]),
                name,
            }
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// A container in detail, from `docker container inspect` (a JSON array of
/// one).
pub fn parse_detail(text_: &str) -> Result<ContainerDetail, String> {
    let list: Vec<Value> =
        serde_json::from_str(text_).map_err(|e| format!("cannot read docker inspect: {e}"))?;
    let c = list.first().ok_or("docker inspect found nothing")?;
    let state = &c["State"];
    let time = |v: &Value| {
        v.as_str()
            .filter(|t| !t.starts_with("0001-"))
            .map(str::to_string)
    };
    let words = |v: &Value| -> Vec<String> {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut command = words(&c["Config"]["Entrypoint"]);
    command.extend(words(&c["Config"]["Cmd"]));
    let mut ports = Vec::new();
    if let Some(map) = c["NetworkSettings"]["Ports"].as_object() {
        for (port, bound) in map {
            let hosts: Vec<String> = bound
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|b| format!("{}:{}", text(&b["HostIp"]), text(&b["HostPort"])))
                        .collect()
                })
                .unwrap_or_default();
            if hosts.is_empty() {
                ports.push(PortLink {
                    container: port.clone(),
                    host: None,
                });
            }
            for host in hosts {
                ports.push(PortLink {
                    container: port.clone(),
                    host: Some(host),
                });
            }
        }
    }
    let mounts = c["Mounts"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|m| {
                    let kind = text(&m["Type"]);
                    MountInfo {
                        source: if kind == "volume" {
                            text(&m["Name"])
                        } else {
                            text(&m["Source"])
                        },
                        destination: text(&m["Destination"]),
                        read_only: !m["RW"].as_bool().unwrap_or(true),
                        kind,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let networks = c["NetworkSettings"]["Networks"]
        .as_object()
        .map(|m| {
            m.iter()
                .map(|(name, n)| NetworkLink {
                    name: name.clone(),
                    address: text(&n["IPAddress"]),
                    gateway: text(&n["Gateway"]),
                })
                .collect()
        })
        .unwrap_or_default();
    let labels: BTreeMap<String, String> = c["Config"]["Labels"]
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), text(v))).collect())
        .unwrap_or_default();
    let status = text(&state["Status"]);
    Ok(ContainerDetail {
        id: text(&c["Id"]),
        name: text(&c["Name"]).trim_start_matches('/').to_string(),
        image: text(&c["Config"]["Image"]),
        created: text(&c["Created"]),
        started: time(&state["StartedAt"]),
        finished: if status == "running" {
            None
        } else {
            time(&state["FinishedAt"])
        },
        exit_code: (status == "exited")
            .then(|| state["ExitCode"].as_i64())
            .flatten(),
        health: state["Health"]["Status"].as_str().map(str::to_string),
        state: status,
        restart_policy: c["HostConfig"]["RestartPolicy"]["Name"]
            .as_str()
            .filter(|p| !p.is_empty())
            .unwrap_or("no")
            .to_string(),
        restart_count: c["RestartCount"].as_u64().unwrap_or(0),
        command: command.join(" "),
        env: words(&c["Config"]["Env"]),
        ports,
        mounts,
        networks,
        stack: labels.get(STACK_LABEL).cloned(),
        labels,
    })
}

impl Docker {
    /// Every container, network and volume.
    pub fn objects(&self) -> Result<DockerObjects, String> {
        self.need_engine()?;
        let containers =
            parse_containers(&self.docker(&["ps", "-a", "--no-trunc", "--format", "json"])?);
        let ids = self.docker(&["network", "ls", "-q"])?;
        let mut args = vec!["network", "inspect"];
        args.extend(ids.split_whitespace());
        let networks = if args.len() > 2 {
            parse_networks(&self.docker(&args)?, &containers)
        } else {
            Vec::new()
        };
        let names = self.docker(&["volume", "ls", "-q"])?;
        let mut args = vec!["volume", "inspect"];
        args.extend(names.split_whitespace());
        let volumes = if args.len() > 2 {
            parse_volumes(&self.docker(&args)?, &containers)
        } else {
            Vec::new()
        };
        Ok(DockerObjects {
            containers,
            networks,
            volumes,
        })
    }

    /// Container `name` in detail.
    pub fn container_detail(&self, name: &str) -> Result<ContainerDetail, String> {
        check_object_name(name)?;
        self.need_engine()?;
        parse_detail(&self.docker(&["container", "inspect", name])?)
    }

    /// Whether container `name` runs, so that a shell can be started in it.
    pub fn need_running(&self, name: &str) -> Result<(), String> {
        let detail = self.container_detail(name)?;
        match detail.state.as_str() {
            "running" => Ok(()),
            state => Err(format!("{name} is not running ({state}): start it first")),
        }
    }

    /// Does `action` ([`CONTAINER_ACTIONS`]) to container `name`; `remove`
    /// stops it first, and keeps its volumes.
    pub fn container_action(&self, name: &str, action: &str) -> Result<String, String> {
        check_object_name(name)?;
        if !CONTAINER_ACTIONS.contains(&action) {
            return Err(format!(
                "{action}: not one of {}",
                CONTAINER_ACTIONS.join(", ")
            ));
        }
        self.need_engine()?;
        let args: &[&str] = match action {
            "remove" => &["rm", "--force", name],
            "stop" => &["stop", "--time", "10", name],
            "restart" => &["restart", "--time", "10", name],
            other => &[other, name],
        };
        self.docker(args)
            .map_err(|e| format!("{name} was not {}: {e}", past(action)))?;
        Ok(format!("{name} {}", past(action)))
    }

    /// The last `lines` lines of container `name`'s log.
    pub fn container_logs(&self, name: &str, lines: u32) -> Result<String, String> {
        check_object_name(name)?;
        self.need_engine()?;
        let lines = lines.clamp(1, 10_000).to_string();
        self.docker(&["logs", "--timestamps", "--tail", &lines, name])
    }

    /// Makes a network.
    pub fn create_network(&self, network: &NewNetwork) -> Result<String, String> {
        check_object_name(&network.name)?;
        let driver = if network.driver.is_empty() {
            "bridge"
        } else {
            network.driver.as_str()
        };
        if !NETWORK_DRIVERS.contains(&driver) {
            return Err(format!(
                "{driver}: not one of {}",
                NETWORK_DRIVERS.join(", ")
            ));
        }
        fn given(v: &Option<String>) -> Option<&str> {
            v.as_deref().map(str::trim).filter(|s| !s.is_empty())
        }
        let subnet = given(&network.subnet);
        let gateway = given(&network.gateway);
        let ip_range = given(&network.ip_range);
        let parent = given(&network.parent);
        if let Some(s) = subnet {
            check_subnet(s, "the subnet")?;
        }
        if let Some(r) = ip_range {
            check_subnet(r, "the address range")?;
        }
        if let Some(g) = gateway {
            g.parse::<IpAddr>()
                .map_err(|_| format!("the gateway {g:?} is not an address"))?;
        }
        if subnet.is_none() && (gateway.is_some() || ip_range.is_some()) {
            return Err("give the subnet the gateway and address range are in".into());
        }
        if driver != "bridge" && subnet.is_none() {
            return Err(format!(
                "a {driver} network needs its subnet: the one of the host's network"
            ));
        }
        if let Some(p) = parent {
            check_object_name(p)?;
        }
        // Docker makes the VLAN's interface itself, by its name, unless it
        // is there, and again whenever it starts.
        let tagged = match (network.vlan, parent) {
            (None, _) => None,
            (Some(_), _) if driver == "bridge" => {
                return Err("a bridge network is on no VLAN: use macvlan or ipvlan".into());
            }
            (Some(_), None) => return Err("give the interface the VLAN is on".into()),
            (Some(id), Some(p)) => {
                crate::system::check_vlan_id(id)?;
                let name = format!("{p}.{id}");
                if name.len() > 15 {
                    return Err(format!(
                        "{name} is too long for an interface's name: add the VLAN under \
                         Settings › Network, and choose its interface here"
                    ));
                }
                Some(name)
            }
        };
        let parent = tagged.as_deref().or(parent);
        self.need_engine()?;
        let mut args: Vec<String> = vec!["network".into(), "create".into(), "--driver".into()];
        args.push(driver.into());
        for (flag, value) in [
            ("--subnet", subnet),
            ("--gateway", gateway),
            ("--ip-range", ip_range),
        ] {
            if let Some(v) = value {
                args.extend([flag.to_string(), v.to_string()]);
            }
        }
        if let (Some(p), true) = (parent, driver != "bridge") {
            args.extend(["--opt".into(), format!("parent={p}")]);
        }
        if network.internal {
            args.push("--internal".into());
        }
        args.push(network.name.clone());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        self.docker(&args)
            .map_err(|e| format!("the network {} was not made: {e}", network.name))?;
        Ok(format!("network {} made", network.name))
    }

    /// Removes network `name`, if no container is on it.
    pub fn remove_network(&self, name: &str) -> Result<String, String> {
        check_object_name(name)?;
        if BUILTIN_NETWORKS.contains(&name) {
            return Err(format!("{name} is one of Docker's own networks: it stays"));
        }
        self.need_engine()?;
        self.docker(&["network", "rm", name])
            .map_err(|e| format!("the network {name} was not removed: {e}"))?;
        Ok(format!("network {name} removed"))
    }

    /// Makes a volume, with the `local` driver.
    pub fn create_volume(&self, name: &str) -> Result<String, String> {
        check_object_name(name)?;
        self.need_engine()?;
        self.docker(&["volume", "create", "--driver", "local", name])
            .map_err(|e| format!("the volume {name} was not made: {e}"))?;
        Ok(format!("volume {name} made"))
    }

    /// Removes volume `name`, and its files, if no container uses it.
    pub fn remove_volume(&self, name: &str) -> Result<String, String> {
        check_object_name(name)?;
        self.need_engine()?;
        self.docker(&["volume", "rm", name])
            .map_err(|e| format!("the volume {name} was not removed: {e}"))?;
        Ok(format!("volume {name} removed, with its files"))
    }
}

/// `start` → `started`.
fn past(action: &str) -> &'static str {
    match action {
        "start" => "started",
        "stop" => "stopped",
        "restart" => "restarted",
        "kill" => "killed",
        "pause" => "paused",
        "unpause" => "resumed",
        _ => "removed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PS: &str = r#"{"ID":"0123456789abcdef0123","Names":"media-jellyfin-1","Image":"jellyfin/jellyfin","State":"running","Status":"Up 1 hour","CreatedAt":"2026-12-21 10:00:00 +0000 UTC","Ports":"0.0.0.0:8096->8096/tcp","Labels":"com.docker.compose.project=media,com.docker.compose.service=jellyfin","Networks":"media_default","Mounts":"media_cache,/mnt/user/media"}
{"ID":"fedcba9876543210","Names":"lone","Image":"alpine","State":"exited","Status":"Exited (0) 2 days ago","Labels":"","Networks":"bridge","Mounts":""}
"#;

    #[test]
    fn containers_from_ps() {
        let c = parse_containers(PS);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].name, "lone");
        assert_eq!(c[0].stack, None);
        assert_eq!(c[0].networks, ["bridge"]);
        assert!(c[0].mounts.is_empty());
        let j = &c[1];
        assert_eq!(j.id, "0123456789ab");
        assert_eq!(j.stack.as_deref(), Some("media"));
        assert_eq!(j.service.as_deref(), Some("jellyfin"));
        assert_eq!(j.mounts, ["media_cache", "/mnt/user/media"]);
        assert_eq!(parse_containers("not json\n"), Vec::new());
    }

    #[test]
    fn networks_and_volumes_with_their_users() {
        let containers = parse_containers(PS);
        let nets = parse_networks(
            r#"[{"Name":"media_default","Id":"abcdefabcdefabcdef","Driver":"bridge","Scope":"local","Internal":false,
                 "IPAM":{"Config":[{"Subnet":"172.18.0.0/16","Gateway":"172.18.0.1"}]},
                 "Options":{"parent":"eth0"},
                 "Containers":{"0123":{"Name":"media-jellyfin-1","IPv4Address":"172.18.0.2/16","IPv6Address":""}},
                 "Labels":{"com.docker.compose.project":"media"}},
                {"Name":"bridge","Id":"1","Driver":"bridge","IPAM":{"Config":[]},"Labels":{}}]"#,
            &containers,
        );
        assert_eq!(nets[0].name, "bridge");
        assert!(nets[0].builtin && nets[0].stack.is_none());
        assert_eq!(nets[0].containers, ["lone"]);
        assert_eq!(nets[1].subnets, ["172.18.0.0/16"]);
        assert_eq!(nets[1].gateways, ["172.18.0.1"]);
        assert_eq!(nets[1].stack.as_deref(), Some("media"));
        assert_eq!(nets[1].containers, ["media-jellyfin-1"]);
        assert!(!nets[1].builtin);
        assert_eq!(nets[1].parent.as_deref(), Some("eth0"));
        assert_eq!(
            nets[1].attached,
            [Attached {
                name: "media-jellyfin-1".into(),
                address: "172.18.0.2".into()
            }]
        );
        assert!(nets[0].attached.is_empty());
        let vols = parse_volumes(
            r#"[{"Name":"media_cache","Driver":"local","Mountpoint":"/x","Labels":{"com.docker.compose.project":"media"}},
                {"Name":"spare","Driver":"local","Mountpoint":"/y","Labels":null}]"#,
            &containers,
        );
        assert_eq!(vols[0].containers, ["media-jellyfin-1"]);
        assert_eq!(vols[0].stack.as_deref(), Some("media"));
        assert!(vols[1].containers.is_empty() && vols[1].stack.is_none());
    }

    #[test]
    fn container_detail() {
        let d = parse_detail(
            r#"[{"Id":"0123","Name":"/web","Created":"2026-12-21T10:00:00Z",
                 "State":{"Status":"exited","StartedAt":"2026-12-21T10:00:01Z","FinishedAt":"2026-12-21T11:00:00Z","ExitCode":137},
                 "RestartCount":2,
                 "Config":{"Image":"nginx:1","Env":["A=1"],"Entrypoint":["/docker-entrypoint.sh"],"Cmd":["nginx","-g","daemon off;"],
                           "Labels":{"com.docker.compose.project":"site"}},
                 "HostConfig":{"RestartPolicy":{"Name":"unless-stopped"}},
                 "Mounts":[{"Type":"volume","Name":"site_data","Source":"/var/lib/docker/volumes/site_data/_data","Destination":"/data","RW":true},
                           {"Type":"bind","Source":"/mnt/user/www","Destination":"/www","RW":false}],
                 "NetworkSettings":{"Ports":{"80/tcp":[{"HostIp":"0.0.0.0","HostPort":"8080"}],"443/tcp":null},
                                    "Networks":{"site_default":{"IPAddress":"172.18.0.2","Gateway":"172.18.0.1"}}}}]"#,
        )
        .unwrap();
        assert_eq!(d.name, "web");
        assert_eq!(d.exit_code, Some(137));
        assert_eq!(d.finished.as_deref(), Some("2026-12-21T11:00:00Z"));
        assert_eq!(d.restart_policy, "unless-stopped");
        assert_eq!(d.command, "/docker-entrypoint.sh nginx -g daemon off;");
        assert_eq!(d.stack.as_deref(), Some("site"));
        assert_eq!(d.mounts[0].source, "site_data");
        assert!(d.mounts[1].read_only && !d.mounts[0].read_only);
        assert_eq!(d.ports.len(), 2);
        assert!(
            d.ports
                .iter()
                .any(|p| p.host.as_deref() == Some("0.0.0.0:8080"))
        );
        assert!(
            d.ports
                .iter()
                .any(|p| p.container == "443/tcp" && p.host.is_none())
        );
        assert_eq!(d.networks[0].address, "172.18.0.2");
        assert!(parse_detail("[]").is_err());
    }

    #[test]
    fn names_docker_takes() {
        for good in ["web", "media-jellyfin-1", "a.b_c", "0123456789ab"] {
            assert!(check_object_name(good).is_ok(), "{good}");
        }
        for bad in ["", "-rf", "--force", "a b", "a/b", "é", &"x".repeat(129)] {
            assert!(check_object_name(bad).is_err(), "{bad}");
        }
        assert!(check_subnet("172.30.0.0/16", "s").is_ok());
        assert!(check_subnet("fd00::/64", "s").is_ok());
        for bad in ["172.30.0.0", "172.30.0.0/33", "x/16", "/16"] {
            assert!(check_subnet(bad, "s").is_err(), "{bad}");
        }
    }
}
