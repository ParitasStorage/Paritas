//! Where the web interface gets the array's state and sends its requests:
//! the control socket of `paritas serve`, or the demo.

use paritasd::control::{ArrayStatus, DiskInfo, StoppedStatus};
use paritasd::shares::{ShareConfig, ShareStatus};
use paritasd::system::{SystemInfo, SystemSettings};
use std::path::{Path, PathBuf};

/// The array's state: `None` if it is not being served.
pub type StatusResult = Result<Option<ArrayStatus>, String>;

/// What the web interface can ask of the array.
pub trait Backend: Send + Sync {
    /// The array's state.
    fn status(&self) -> StatusResult;
    /// The disks not in use by the array.
    fn disks(&self) -> Result<Vec<DiskInfo>, String>;
    /// Replaces a missing member with a disk, which must be blank or that
    /// member's own disk (never forced from the web).
    fn replace(&self, member: &str, disk: &Path) -> Result<String, String>;
    /// Stops the array.
    fn stop(&self) -> Result<String, String>;
    /// The array as found on the disks, if the server runs with it
    /// stopped; `None` otherwise.
    fn stopped(&self) -> Result<Option<StoppedStatus>, String> {
        Ok(None)
    }
    /// Starts the stopped array; `force` starts it even with members not
    /// found.
    fn start(&self, _force: bool) -> Result<String, String> {
        Err("starting is not possible here".into())
    }
    /// Spins a disk not in the array down and detaches it, for hot-swapping.
    fn detach(&self, disk: &Path) -> Result<String, String>;
    /// Looks for disks put in since.
    fn rescan(&self) -> Result<String, String>;
    /// Makes a filesystem on a data disk's device, which must have none,
    /// and mounts it.
    fn format(&self, member: &str, filesystem: &str) -> Result<String, String>;
    /// The user shares; `None` if the array is not being served.
    fn shares(&self) -> Result<Option<Vec<ShareStatus>>, String>;
    /// Creates a share or changes its settings.
    fn save_share(&self, config: ShareConfig) -> Result<String, String>;
    /// Removes an empty share.
    fn remove_share(&self, name: &str) -> Result<String, String>;
    /// The users who may use the shares.
    fn users(&self) -> Result<Vec<String>, String>;
    /// Adds a user.
    fn add_user(&self, name: &str, password: &str) -> Result<String, String>;
    /// Changes a user's password.
    fn set_password(&self, name: &str, password: &str) -> Result<String, String>;
    /// Removes a user.
    fn remove_user(&self, name: &str) -> Result<String, String>;
    /// The system's settings.
    fn system(&self) -> Result<SystemInfo, String> {
        Err("needs Linux".into())
    }
    /// Changes the system's settings.
    fn set_system(&self, _settings: SystemSettings) -> Result<String, String> {
        Err("needs Linux".into())
    }
    /// Sets root's password.
    fn set_root_password(&self, _password: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }
}

/// The control socket of `paritas serve`.
#[derive(Clone, Debug)]
pub struct SocketBackend {
    path: PathBuf,
}

impl SocketBackend {
    /// The socket at `path`.
    pub fn new(path: impl Into<PathBuf>) -> SocketBackend {
        SocketBackend { path: path.into() }
    }
}

#[cfg(unix)]
mod socket {
    use super::*;
    use paritasd::control::{ClientError, Request, Response, request};

    const NOT_RUNNING: &str = "the array is not running";

    impl SocketBackend {
        fn ask(&self, req: &Request) -> Result<Option<Response>, String> {
            match request(&self.path, req) {
                Ok(r) => Ok(Some(r)),
                Err(ClientError::NotRunning) => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        }

        fn done(&self, req: &Request) -> Result<String, String> {
            match self.ask(req)? {
                Some(Response::Done(message)) => Ok(message),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }
    }

    fn unexpected(r: &Response) -> String {
        format!("unexpected answer from paritas serve: {r:?}")
    }

    impl Backend for SocketBackend {
        fn status(&self) -> StatusResult {
            match self.ask(&Request::Status)? {
                Some(Response::Status(s)) => Ok(Some(s)),
                Some(Response::Stopped(_)) => Ok(None),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Ok(None),
            }
        }

        fn stopped(&self) -> Result<Option<StoppedStatus>, String> {
            match self.ask(&Request::Status)? {
                Some(Response::Stopped(s)) => Ok(Some(s)),
                Some(Response::Error(why)) => Err(why),
                _ => Ok(None),
            }
        }

        fn start(&self, force: bool) -> Result<String, String> {
            self.done(&Request::Start { force })
        }

        fn disks(&self) -> Result<Vec<DiskInfo>, String> {
            match self.ask(&Request::Disks)? {
                Some(Response::Disks(d)) => Ok(d),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn replace(&self, member: &str, disk: &Path) -> Result<String, String> {
            self.done(&Request::Replace {
                member: member.into(),
                disk: disk.into(),
                force: false,
            })
        }

        fn stop(&self) -> Result<String, String> {
            self.done(&Request::Stop { exit: false })
        }

        fn detach(&self, disk: &Path) -> Result<String, String> {
            self.done(&Request::Detach { disk: disk.into() })
        }

        fn rescan(&self) -> Result<String, String> {
            self.done(&Request::Rescan)
        }

        fn format(&self, member: &str, filesystem: &str) -> Result<String, String> {
            self.done(&Request::Format {
                member: member.into(),
                filesystem: Some(filesystem.into()),
            })
        }

        fn shares(&self) -> Result<Option<Vec<ShareStatus>>, String> {
            match self.ask(&Request::Shares)? {
                Some(Response::Shares(s)) => Ok(Some(s)),
                Some(Response::Error(why)) if why == paritasd::control::ARRAY_STOPPED => Ok(None),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Ok(None),
            }
        }

        fn save_share(&self, config: ShareConfig) -> Result<String, String> {
            self.done(&Request::SaveShare { config })
        }

        fn remove_share(&self, name: &str) -> Result<String, String> {
            self.done(&Request::RemoveShare { name: name.into() })
        }

        fn users(&self) -> Result<Vec<String>, String> {
            match self.ask(&Request::Users)? {
                Some(Response::Users(u)) => Ok(u),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err(NOT_RUNNING.into()),
            }
        }

        fn add_user(&self, name: &str, password: &str) -> Result<String, String> {
            self.done(&Request::AddUser {
                name: name.into(),
                password: password.into(),
            })
        }

        fn set_password(&self, name: &str, password: &str) -> Result<String, String> {
            self.done(&Request::SetPassword {
                name: name.into(),
                password: password.into(),
            })
        }

        fn remove_user(&self, name: &str) -> Result<String, String> {
            self.done(&Request::RemoveUser { name: name.into() })
        }

        fn system(&self) -> Result<SystemInfo, String> {
            match self.ask(&Request::System)? {
                Some(Response::System(info)) => Ok(info),
                Some(Response::Error(why)) => Err(why),
                Some(other) => Err(unexpected(&other)),
                None => Err("paritas serve is not running".into()),
            }
        }

        fn set_system(&self, settings: SystemSettings) -> Result<String, String> {
            self.done(&Request::SetSystem { settings })
        }

        fn set_root_password(&self, password: &str) -> Result<String, String> {
            self.done(&Request::SetRootPassword {
                password: password.into(),
            })
        }
    }
}

#[cfg(not(unix))]
impl Backend for SocketBackend {
    fn status(&self) -> StatusResult {
        let _ = &self.path;
        Err("reading the array's state needs Linux; try --demo".into())
    }

    fn disks(&self) -> Result<Vec<DiskInfo>, String> {
        Err("needs Linux".into())
    }

    fn replace(&self, _: &str, _: &Path) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn stop(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn detach(&self, _: &Path) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn rescan(&self) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn format(&self, _: &str, _: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn shares(&self) -> Result<Option<Vec<ShareStatus>>, String> {
        Err("needs Linux".into())
    }

    fn save_share(&self, _: ShareConfig) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn remove_share(&self, _: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn users(&self) -> Result<Vec<String>, String> {
        Err("needs Linux".into())
    }

    fn add_user(&self, _: &str, _: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn set_password(&self, _: &str, _: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }

    fn remove_user(&self, _: &str) -> Result<String, String> {
        Err("needs Linux".into())
    }
}
