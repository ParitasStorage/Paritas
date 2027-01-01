//! `paritas docker` and `paritas compose`: Docker, run while the array is
//! started, and its Compose projects.

use crate::human;
use crate::{CmdResult, ask_server, done};
use clap::Subcommand;
use paritasd::control::{Request, Response};
use paritasd::docker::DockerInfo;
use paritasd::docker_images::DockerImages;
use paritasd::usage::{UsageInfo, Use};
use std::path::PathBuf;

#[derive(Subcommand)]
pub enum DockerCommand {
    /// Show whether Docker is on, its disk, the engine, and each project's
    /// containers.
    Show,
    /// Run Docker while the array is started, its images, containers and
    /// volumes on a data disk or the boot stick.
    Enable {
        /// Where Docker's data goes: auto (the data disk with the most free
        /// space, kept while it is there; the default), cache, usb (an
        /// image on the boot stick), a data disk such as disk2, or a pool,
        /// pool:NAME.
        #[arg(long, visible_alias = "disk", value_name = "WHERE")]
        on: Option<String>,
    },
    /// Stop Docker and its containers, and no longer start it.
    Disable,
    /// Look for newer images of the containers now, and list them. Paritas
    /// does so every day, and tells of new ones once.
    Updates {
        /// Look for them every day (the default).
        #[arg(long, conflicts_with = "off")]
        on: bool,
        /// Do not look for them by itself.
        #[arg(long)]
        off: bool,
    },
    /// List the images: what each takes, and the containers using it.
    Images,
    /// Registries of your own, or that want a login.
    Registry {
        #[command(subcommand)]
        action: RegistryCommand,
    },
    /// Remove the images updates left behind, which have no name any more
    /// (Paritas does so after each update it makes), or with --all every
    /// image no container uses.
    Prune {
        /// Those that still have their name too: a stack that is stopped
        /// downloads its images again when it is started.
        #[arg(long)]
        all: bool,
        /// Do not ask first (with --all).
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand)]
pub enum RegistryCommand {
    /// List them.
    List,
    /// Add one, or change it (what is not given is kept). While Docker runs
    /// its login is tried, and nothing is changed if it does not work.
    Set {
        /// Its address, as in its images' names: registry.example.com or
        /// 192.0.2.7:5000; docker.io is Docker Hub.
        address: String,
        /// Log in as this user; '' for no login. The password, or an access
        /// token, is asked for.
        #[arg(long)]
        user: Option<String>,
        /// Read the password from standard input (one line).
        #[arg(long)]
        stdin: bool,
        /// The certificate (PEM) of the authority that signed the
        /// registry's own; none for none.
        #[arg(long, value_name = "FILE|none")]
        ca: Option<String>,
        /// Allow it without HTTPS, or without checking its certificate:
        /// only in a network you trust.
        #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
        insecure: Option<bool>,
        /// Ask it for Docker Hub's images first: it is a mirror of it.
        #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
        mirror: Option<bool>,
    },
    /// Forget one, and its login.
    Remove {
        /// Its address.
        address: String,
    },
}

#[derive(Subcommand)]
pub enum ComposeCommand {
    /// List the projects and their containers.
    List,
    /// Print a project's Compose file.
    Show {
        /// The project.
        name: String,
    },
    /// Print a project's variables (its .env), passwords and all.
    Env {
        /// The project.
        name: String,
    },
    /// Add a project, or replace its Compose file (checked by Compose
    /// first); brought up at once if Docker runs and it starts with Docker.
    Set {
        /// The project: lowercase letters, digits, - and _.
        name: String,
        /// Its Compose file (- reads standard input).
        file: PathBuf,
        /// A file of NAME=value lines for where the Compose file says
        /// ${NAME}, such as its passwords; an empty one removes them.
        /// Kept as they are if not given.
        #[arg(long, value_name = "FILE")]
        env: Option<PathBuf>,
        /// Do not start it with Docker (nor now).
        #[arg(long, conflicts_with = "autostart")]
        manual: bool,
        /// Start it with Docker (the default for a new project).
        #[arg(long)]
        autostart: bool,
    },
    /// Create and start its containers (docker compose up -d).
    Up {
        /// The project.
        name: String,
    },
    /// Stop and remove its containers and networks (its volumes are kept).
    Down {
        /// The project.
        name: String,
    },
    /// Restart its containers.
    Restart {
        /// The project.
        name: String,
    },
    /// Download its images' newest versions, without using them yet.
    Pull {
        /// The project.
        name: String,
    },
    /// Pull, then recreate the containers whose image changed.
    Update {
        /// The project.
        name: String,
    },
    /// Print its containers' logs.
    Logs {
        /// The project.
        name: String,
        /// Lines from the end of each container's log.
        #[arg(long, default_value_t = 200)]
        lines: u32,
    },
    /// Take a project down and remove it (its volumes and folder are kept).
    Remove {
        /// The project.
        name: String,
    },
}

const NOT_RUNNING: &str = "paritas serve is not running: it runs Docker";

fn ask(req: Request) -> Result<Response, Box<dyn std::error::Error>> {
    ask_server(&req)?.ok_or_else(|| NOT_RUNNING.into())
}

fn info() -> Result<DockerInfo, Box<dyn std::error::Error>> {
    match ask(Request::Docker)? {
        Response::Docker(info) => Ok(info),
        Response::Error(e) => Err(e.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    }
}

fn text(req: Request) -> CmdResult {
    match ask(req)? {
        Response::Text(t) => {
            print!("{t}");
            if !t.is_empty() && !t.ends_with('\n') {
                println!();
            }
            Ok(())
        }
        other => done(other),
    }
}

/// `paritas docker`.
fn registry_cmd(action: RegistryCommand) -> CmdResult {
    match action {
        RegistryCommand::List => {
            let list = info()?.registries;
            if list.is_empty() {
                println!("none (add one with paritas docker registry set ADDRESS)");
            }
            for r in &list {
                let user = if r.user.is_empty() {
                    "no login".to_string()
                } else {
                    format!("logged in as {}", r.user)
                };
                let mut more = String::new();
                if r.own_ca {
                    more.push_str(", a certificate authority of its own");
                }
                if r.insecure {
                    more.push_str(", reached without a check");
                }
                if r.mirror {
                    more.push_str(", a mirror of Docker Hub");
                }
                println!("{}: {user}{more}", r.address);
            }
            Ok(())
        }
        RegistryCommand::Set {
            address,
            user,
            stdin,
            ca,
            insecure,
            mirror,
        } => {
            let password = match &user {
                Some(u) if !u.is_empty() => Some(crate::read_secret(
                    stdin,
                    &format!("Password or token of {u}: "),
                )?),
                _ if stdin => Some(crate::read_secret(true, "")?),
                _ => None,
            };
            let ca = match ca.as_deref() {
                Some("none") => Some(String::new()),
                Some(file) => {
                    Some(std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?)
                }
                None => None,
            };
            done(ask(Request::SetRegistry {
                registry: paritasd::docker_registries::NewRegistry {
                    address,
                    user,
                    password,
                    insecure,
                    ca,
                    mirror,
                },
            })?)
        }
        RegistryCommand::Remove { address } => done(ask(Request::RemoveRegistry { address })?),
    }
}

pub fn docker_cmd(action: DockerCommand) -> CmdResult {
    match action {
        DockerCommand::Show => {
            let info = info()?;
            print_engine(&info);
            print_projects(&info);
            Ok(())
        }
        DockerCommand::Enable { on } => done(ask(Request::SetDocker {
            enabled: Some(true),
            location: on,
            look_for_updates: None,
        })?),
        DockerCommand::Registry { action } => registry_cmd(action),
        DockerCommand::Disable => done(ask(Request::SetDocker {
            enabled: Some(false),
            location: None,
            look_for_updates: None,
        })?),
        DockerCommand::Updates { on, off } if on || off => done(ask(Request::SetDocker {
            enabled: None,
            location: None,
            look_for_updates: Some(on),
        })?),
        DockerCommand::Updates { .. } => {
            done(ask(Request::LookForImages)?)?;
            let updates = info()?.updates;
            for name in &updates.newer {
                println!("  {name}");
            }
            for (name, why) in &updates.unknown {
                println!("  {name}: not looked up: {why}");
            }
            if !updates.newer.is_empty() {
                println!("to use a stack's: paritas compose update NAME");
            }
            Ok(())
        }
        DockerCommand::Images => {
            for line in image_lines(&images()?) {
                println!("{line}");
            }
            Ok(())
        }
        DockerCommand::Prune { all, yes } => {
            if all && !yes {
                use std::io::{BufRead, IsTerminal, Write};
                let found = images()?;
                let unused = found.images.iter().filter(|i| i.containers.is_empty());
                print!(
                    "{} image(s) that no container uses, {}. Remove them? [y/N] ",
                    unused.count(),
                    human(found.unused_bytes)
                );
                if !std::io::stdin().is_terminal() {
                    println!();
                    return Err("not asking without a terminal: pass --yes".into());
                }
                std::io::stdout().flush()?;
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                if !matches!(line.trim(), "y" | "Y" | "yes") {
                    return Err("nothing was removed".into());
                }
            }
            done(ask(Request::PruneImages { all })?)
        }
    }
}

fn images() -> Result<DockerImages, Box<dyn std::error::Error>> {
    match ask(Request::DockerImages)? {
        Response::DockerImages(i) => Ok(i),
        Response::Error(e) => Err(e.into()),
        _ => Err("unexpected answer from paritas serve".into()),
    }
}

/// The images, a line each, then what they take.
fn image_lines(d: &DockerImages) -> Vec<String> {
    let mut out: Vec<String> = d
        .images
        .iter()
        .map(|i| {
            let name = if i.tags.is_empty() {
                format!("(replaced) {}", i.was.as_deref().unwrap_or(&i.id))
            } else {
                i.tags.join(", ")
            };
            let used = if i.containers.is_empty() {
                format!("unused, {} its own", human(i.own_bytes))
            } else {
                format!("used by {}", i.containers.join(", "))
            };
            format!("{name}: {}, {used}", human(i.bytes))
        })
        .collect();
    out.push(format!(
        "{} image(s) take {}; {} of it is of images no container uses",
        d.images.len(),
        human(d.bytes),
        human(d.unused_bytes)
    ));
    out
}

/// `paritas compose`.
pub fn compose_cmd(action: ComposeCommand) -> CmdResult {
    let act = |name: String, action: &str| {
        done(ask(Request::ProjectAction {
            name,
            action: action.into(),
        })?)
    };
    match action {
        ComposeCommand::List => {
            print_projects(&info()?);
            Ok(())
        }
        ComposeCommand::Show { name } => text(Request::ComposeFile { name }),
        ComposeCommand::Env { name } => text(Request::ProjectEnv { name }),
        ComposeCommand::Set {
            name,
            file,
            env,
            manual,
            autostart,
        } => {
            let compose = if file.as_os_str() == "-" {
                std::io::read_to_string(std::io::stdin())?
            } else {
                std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?
            };
            let env = env
                .map(|f| std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display())))
                .transpose()?;
            let autostart = if manual {
                Some(false)
            } else {
                autostart.then_some(true)
            };
            done(ask(Request::SaveProject {
                name,
                compose,
                env,
                autostart,
            })?)
        }
        ComposeCommand::Up { name } => act(name, "up"),
        ComposeCommand::Down { name } => act(name, "down"),
        ComposeCommand::Restart { name } => act(name, "restart"),
        ComposeCommand::Pull { name } => act(name, "pull"),
        ComposeCommand::Update { name } => act(name, "update"),
        ComposeCommand::Logs { name, lines } => text(Request::ProjectLogs {
            name,
            lines: Some(lines),
        }),
        ComposeCommand::Remove { name } => done(ask(Request::RemoveProject { name })?),
    }
}

fn print_engine(info: &DockerInfo) {
    if let Some(why) = &info.unavailable {
        println!("docker     {why}");
        return;
    }
    let state = match (info.enabled, info.running) {
        (false, _) => "off".to_string(),
        (true, true) => format!(
            "running{}",
            info.version
                .as_deref()
                .map(|v| format!(", version {v}"))
                .unwrap_or_default()
        ),
        (true, false) => "on: starts with the array".to_string(),
    };
    println!("docker     {state}");
    println!("data on    {}", location_words(info));
    if let Some(e) = &info.error {
        println!("error      {e}");
    }
}

/// What containers and machines take now. Nothing if it cannot be told: the
/// lists it goes in say enough without.
pub fn usage() -> UsageInfo {
    match ask(Request::Usage) {
        Ok(Response::Usage(u)) => u,
        _ => UsageInfo::default(),
    }
}

/// What one takes, in words: "3.4% of the processor, 512.0 MiB".
pub fn use_words(takes: &Use) -> String {
    let cpu = takes
        .cpu
        .map(|t| format!("{}.{}% of the processor", t / 10, t % 10));
    let words: Vec<String> = cpu.into_iter().chain(takes.memory.map(human)).collect();
    words.join(", ")
}

/// Where Docker's data is, in words: "auto: disk 2 (/mnt/disk2/.paritas/docker)".
pub fn location_words(info: &DockerInfo) -> String {
    let at = info
        .data_dir
        .as_deref()
        .map(|d| format!(" ({d})"))
        .unwrap_or_default();
    match (info.location.as_str(), &info.disk) {
        ("auto", Some(disk)) => format!("auto: {disk}{at}"),
        ("auto", None) => {
            "auto: the data disk with the most free space, chosen at the start".to_string()
        }
        ("usb", _) => format!("the boot stick, in an image of its own{at}"),
        ("cache", _) => format!("the cache{at}"),
        (_, Some(disk)) => format!("{disk}{at}"),
        (other, None) => other.to_string(),
    }
}

fn print_projects(info: &DockerInfo) {
    if info.projects.is_empty() {
        println!("no Compose projects (add one with paritas compose set NAME FILE)");
        return;
    }
    let up = |c: &paritasd::docker::Container| c.state == "running";
    let used = if info.projects.iter().any(|p| p.containers.iter().any(up)) {
        usage().containers
    } else {
        Default::default()
    };
    for p in &info.projects {
        let running = p.containers.iter().filter(|c| c.state == "running").count();
        let mut line = format!(
            "{}: {running} of {} container(s) running",
            p.name,
            p.containers.len()
        );
        if !p.autostart {
            line.push_str(", started by hand");
        }
        if let Some(b) = &p.busy {
            line.push_str(&format!(", {b} under way"));
            if let Some(how_far) = &p.progress {
                line.push_str(&format!(": {how_far}"));
            }
        }
        if !p.newer.is_empty() {
            line.push_str(", newer images are there");
        }
        println!("{line}");
        if let Some(e) = &p.error {
            println!("  failed: {e}");
        }
        for c in &p.containers {
            let ports = if c.ports.is_empty() {
                String::new()
            } else {
                format!("  {}", c.ports)
            };
            let takes = match used.get(&c.id).map(use_words) {
                Some(words) if !words.is_empty() => format!("  {words}"),
                _ => String::new(),
            };
            println!(
                "  {:<16} {:<28} {}{takes}{ports}",
                c.service, c.image, c.status
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_one_takes() {
        let words = |cpu, memory| use_words(&Use { cpu, memory });
        assert_eq!(
            words(Some(34), Some(512 << 20)),
            "3.4% of the processor, 512.0 MiB"
        );
        assert_eq!(words(None, Some(1 << 30)), "1.0 GiB");
        assert_eq!(words(None, None), "");
    }
}
