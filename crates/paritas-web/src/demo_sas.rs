//! The demo's SAS card: it is updated in a few seconds, with files that are
//! not there.

use paritasd::sas::{SasCard, SasFile, SasInfo, Update, What};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Default)]
struct State {
    files: Vec<SasFile>,
    updating: Option<Instant>,
}

/// The demo's SAS card.
#[derive(Default)]
pub struct DemoSas(Mutex<State>);

impl std::fmt::Debug for DemoSas {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DemoSas")
    }
}

const SLOT: &str = "0000:01:00.0";

impl DemoSas {
    pub fn info(&self, array_started: bool) -> SasInfo {
        let s = self.0.lock().unwrap();
        let took = s.updating.map(|t| t.elapsed());
        let over = took.is_some_and(|t| t > Duration::from_secs(3));
        SasInfo {
            cards: vec![SasCard {
                slot: SLOT.into(),
                model: "SAS9211-8i".into(),
                chip: "SAS2008".into(),
                generation: Some(2),
                firmware: if over { "20.00.07.00" } else { "19.00.00.00" }.into(),
                bios: Some("07.39.02.00".into()),
                address: "500605b001234567".into(),
                assembly: "H3-25250-02B".into(),
                serial: "SP00000001".into(),
                disks: ["sdb", "sdc", "sdd", "sdf", "sdg", "sdn"]
                    .map(str::to_owned)
                    .into(),
            }],
            files: s.files.clone(),
            saved: if over {
                vec!["500605b001234567-19.00.00.00.bin".into()]
            } else {
                Vec::new()
            },
            array_started,
            update: took.map(|_| Update {
                slot: SLOT.into(),
                step: if over {
                    "Checking"
                } else {
                    "Updating: do not turn the server off"
                }
                .into(),
                running: !over,
                done: over.then(|| {
                    "the card has firmware 20.00.07.00 now (it had 19.00.00.00, which is saved on \
                     the stick). Restart the server before you start the array"
                        .into()
                }),
                log: "> -s -c 0 -f new.bin\nFirmware Flash Successful.\n".into(),
                ..Update::default()
            }),
            ..SasInfo::default()
        }
    }

    pub fn take(&self, folder: &str) -> Result<String, String> {
        if !folder.starts_with("/mnt/") {
            return Err(
                "give a folder in a share or on a disk, such as /mnt/user/media/sas".into(),
            );
        }
        let file = |name: &str, bytes, what| SasFile {
            name: name.into(),
            bytes,
            what,
        };
        self.0.lock().unwrap().files = vec![
            file(
                "2118it.bin",
                722_708,
                What::Firmware {
                    chips: "SAS2004, SAS2008, SAS2108 or SAS2116".into(),
                    mode: "IT".into(),
                    version: "20.00.07.00".into(),
                    family: 0x13,
                },
            ),
            file("mptsas2.rom", 341_504, What::Bios),
            file("sas2flash", 2_153_344, What::Program { generation: 2 }),
        ];
        Ok("taken: 2118it.bin, mptsas2.rom, sas2flash".into())
    }

    pub fn remove(&self, name: &str) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        let before = s.files.len();
        s.files.retain(|f| f.name != name);
        if s.files.len() == before {
            return Err(format!("there is no file {name}"));
        }
        Ok(format!("{name} is removed"))
    }

    pub fn update(
        &self,
        array_started: bool,
        slot: &str,
        firmware: &str,
    ) -> Result<String, String> {
        let mut s = self.0.lock().unwrap();
        if slot != SLOT {
            return Err(format!("there is no SAS card at {slot}"));
        }
        if !s.files.iter().any(|f| f.name == firmware) {
            return Err(format!("there is no file {firmware}"));
        }
        if array_started {
            return Err("the array is started: stop it first (Storage › Array)".into());
        }
        s.updating = Some(Instant::now());
        Ok("the card is being updated: do not turn the server off".into())
    }
}
