//! The demo's deleted files: a disk was looked through already.

use std::sync::Mutex;

use paritasd::undelete::{Act, Deleted, UndeleteInfo, UndeletePage};

/// What was found, and what became of it.
#[derive(Debug)]
pub struct DemoUndelete(Mutex<UndeleteInfo>);

impl Default for DemoUndelete {
    fn default() -> DemoUndelete {
        DemoUndelete(Mutex::new(found("disk 1".into(), false)))
    }
}

fn found(disk: String, thorough: bool) -> UndeleteInfo {
    let files = files();
    UndeleteInfo {
        disk: Some(disk),
        thorough,
        percent: 100,
        found: files.len() as u64,
        whole: files.iter().filter(|f| f.overwritten == 0).count() as u64,
        bytes: files.iter().map(|f| f.bytes).sum(),
        ..UndeleteInfo::default()
    }
}

fn files() -> Vec<Deleted> {
    let file = |inode, path: Option<&str>, kind: &str, mib: u64, over: u64| Deleted {
        inode,
        path: path.map(str::to_owned),
        kind: Some(kind.into()),
        size: None,
        bytes: mib << 20,
        overwritten: over << 20,
        cut: false,
        pieces: Vec::new(),
    };
    vec![
        file(134, Some("media/kids/first steps.mp4"), "mp4", 412, 0),
        file(135, Some("media/kids/first words.mp4"), "mp4", 268, 0),
        file(
            2071,
            Some("media/movies/Sintel (2010).mkv"),
            "mkv",
            1_126,
            340,
        ),
        file(5190, None, "jpg", 6, 0),
    ]
}

impl DemoUndelete {
    pub fn page(&self, filter: &str) -> UndeletePage {
        let info = self.0.lock().unwrap().clone();
        let words = filter.to_lowercase();
        let mut files = if info.disk.is_some() {
            files()
        } else {
            Vec::new()
        };
        files.retain(|f| {
            let shown = f.shown().to_lowercase();
            words.split_whitespace().all(|w| shown.contains(w))
        });
        UndeletePage {
            info,
            matching: files.len() as u64,
            files,
        }
    }

    pub fn act(&self, act: Act) -> Result<String, String> {
        let mut info = self.0.lock().unwrap();
        match act {
            Act::Find { disk, thorough } => {
                *info = found(disk, thorough);
                Ok("it is being looked for deleted files, in the background".into())
            }
            Act::Restore {
                inodes,
                filter,
                share,
                damaged,
            } => {
                drop(info);
                let mut files = self.page(&filter).files;
                files.retain(|f| inodes.is_empty() || inodes.contains(&f.inode));
                files.retain(|f| damaged || f.overwritten == 0);
                let mut info = self.0.lock().unwrap();
                info.restored = files.len() as u64;
                info.to = Some(format!("{share}/Recovered Files"));
                Ok("the files are being brought back, in the background".into())
            }
            Act::Stop => Err("nothing is being looked for".into()),
            Act::Forget => {
                *info = UndeleteInfo::default();
                Ok("what was found is forgotten: the files stay as they are".into())
            }
        }
    }
}
