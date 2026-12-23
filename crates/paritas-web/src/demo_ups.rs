//! The demo's UPS: on mains, half loaded.

use paritasd::ups::{Reading, Source, UpsInfo, UpsSettings};
use std::sync::Mutex;

/// The demo's UPS.
#[derive(Debug, Default)]
pub struct DemoUps(Mutex<UpsSettings>);

impl DemoUps {
    pub fn info(&self) -> UpsInfo {
        let settings = self.0.lock().unwrap().clone();
        let on = settings.enabled;
        UpsInfo {
            state: if on { "mains" } else { "off" }.into(),
            reading: on.then(|| Reading {
                model: "Example Back-UPS 900".into(),
                charge: Some(100),
                seconds_left: Some(27 * 60),
                load: Some(21),
                watts: Some(113),
                volts: Some(231),
                ..Reading::default()
            }),
            settings,
            ..UpsInfo::default()
        }
    }

    pub fn set(&self, mut settings: UpsSettings) -> Result<String, String> {
        settings.check()?;
        if settings.enabled && settings.source == Source::Network && settings.host != "nas.lan" {
            return Err(format!("there is no computer named {}", settings.host));
        }
        let on = settings.enabled;
        *self.0.lock().unwrap() = settings;
        Ok(if on {
            "Example Back-UPS 900 is watched: the server shuts down before its battery is empty"
        } else {
            "the UPS is not watched: a power cut longer than its battery lasts stops the server hard"
        }
        .into())
    }
}
